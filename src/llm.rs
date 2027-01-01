//! The model behind `gruesight play`: Rig (`rig-core`) speaks each provider's wire format and reads its replies;
//! this file picks the provider, repeats a busy or failed request, and names the errors the player acts on.
//! Keys come only from env vars, by name, and never appear in errors.

use anyhow::Result;
use rig_core::completion::{CompletionRequest, CompletionResponse};
use rig_core::driver::DynModel;
use rig_core::error::ProviderError;
use rig_core::operation::Completion;
use rig_core::providers::anthropic::AnthropicConfig;
use rig_core::providers::gemini::GeminiConfig;
use rig_core::providers::openai::{OpenAIConfig, Route};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

// ---------- errors ----------

#[derive(Debug)]
pub enum LlmError {
    /// The model/endpoint does not support tool calling.
    NoTools(String),
    /// Non-retryable (or retries exhausted) HTTP status; body truncated and key-redacted.
    Status { status: u16, body: String },
    /// Any other failure: the connection, a timeout, a reply that is not what the wire format says.
    Failed(String),
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmError::NoTools(m) => write!(f, "model does not support tool calling: {m}"),
            LlmError::Status { status, body } => {
                write!(f, "provider returned HTTP {status}: {body}")
            }
            LlmError::Failed(m) => write!(f, "model call failed: {m}"),
        }
    }
}
impl std::error::Error for LlmError {}

// ---------- providers ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// OpenAI Chat Completions and everything compatible with it (OpenRouter, Ollama, llama.cpp, ...).
    OpenAiChat,
    OpenAiResponses,
    Anthropic,
    Gemini,
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    pub provider: Provider,
    pub base_url: String,
    /// Name of the env var holding the key; None for local servers.
    pub key_env: Option<String>,
    /// Extra top-level request fields (OpenRouter: report the cost).
    pub extra: Option<Value>,
}

impl Endpoint {
    fn new(provider: Provider, base_url: &str, key_env: Option<&str>) -> Self {
        Endpoint {
            provider,
            base_url: base_url.into(),
            key_env: key_env.map(String::from),
            extra: None,
        }
    }
    pub fn openrouter() -> Self {
        Endpoint {
            extra: Some(json!({"usage": {"include": true}})),
            ..Self::new(
                Provider::OpenAiChat,
                "https://openrouter.ai/api/v1",
                Some("OPENROUTER_API_KEY"),
            )
        }
    }
    /// NVIDIA NIM OpenAI-compatible endpoint (`https://integrate.api.nvidia.com/v1`, `NVIDIA_API_KEY`).
    pub fn nvidia() -> Self {
        Self::new(
            Provider::OpenAiChat,
            "https://integrate.api.nvidia.com/v1",
            Some("NVIDIA_API_KEY"),
        )
    }
    /// Generic OpenAI Chat Completions endpoint (OpenAI, DeepSeek, Groq, Together, Fireworks, Z.ai, LiteLLM proxy, ...).
    pub fn openai_chat() -> Self {
        Self::new(
            Provider::OpenAiChat,
            "https://api.openai.com/v1",
            Some("OPENAI_API_KEY"),
        )
    }
    pub fn gemini() -> Self {
        Self::new(
            Provider::Gemini,
            &GeminiConfig::new("").base_url,
            Some("GEMINI_API_KEY"),
        )
    }
    /// Keyless OpenAI-compatible local server, e.g. `http://localhost:11434/v1`.
    pub fn local(base_url: &str) -> Self {
        Self::new(Provider::OpenAiChat, base_url, None)
    }
    pub fn openai_responses() -> Self {
        Self::new(
            Provider::OpenAiResponses,
            "https://api.openai.com/v1",
            Some("OPENAI_API_KEY"),
        )
    }
    pub fn anthropic() -> Self {
        Self::new(
            Provider::Anthropic,
            &AnthropicConfig::new("").base_url,
            Some("ANTHROPIC_API_KEY"),
        )
    }

    fn key(&self) -> Result<String> {
        match &self.key_env {
            Some(name) => {
                std::env::var(name).map_err(|_| anyhow::anyhow!("env var {name} is not set"))
            }
            None => Ok(String::new()),
        }
    }

    fn model(&self, id: &str, key: &str) -> DynModel<Completion> {
        // a keyless local server ignores the key, but Rig sends one
        let key = if key.is_empty() { "none" } else { key };
        let openai = |route| {
            OpenAIConfig::new(key)
                .with_base_url(&self.base_url)
                .with_route(route)
                .client()
                .completion(id)
                .erase()
        };
        match self.provider {
            Provider::OpenAiChat => openai(Route::Chat),
            Provider::OpenAiResponses => openai(Route::Responses),
            Provider::Anthropic => AnthropicConfig::new(key)
                .with_base_url(&self.base_url)
                .client()
                .completion(id)
                .erase(),
            Provider::Gemini => GeminiConfig::new(key)
                .with_base_url(&self.base_url)
                .client()
                .completion(id)
                .erase(),
        }
    }
}

// ---------- the call ----------

#[derive(Clone)]
pub struct Opts {
    pub timeout: Duration,
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            timeout: Duration::from_secs(120),
            max_attempts: 10,
            base_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(120),
        }
    }
}

/// One provider with the runtime its calls run on.
pub struct Client {
    pub endpoint: Endpoint,
    opts: Opts,
    rt: tokio::runtime::Runtime,
}

impl Client {
    pub fn new(endpoint: Endpoint, opts: Opts) -> Result<Self> {
        Ok(Client {
            endpoint,
            opts,
            rt: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?,
        })
    }

    /// One reply and the attempts it took beyond the first. A 429, a 5xx and a failed connection are tried again after a wait
    /// that doubles (`wait`), so ten tries last longer than a limit counted per minute. That is safe: nothing has reached the game before a reply is read.
    /// Errors are `LlmError` inside the `anyhow::Error` (use `downcast_ref`).
    pub fn complete(
        &self,
        model: &str,
        mut req: CompletionRequest,
    ) -> Result<(CompletionResponse, u32)> {
        let key = self.endpoint.key()?;
        let m = self.endpoint.model(model, &key);
        req.additional_params = self.endpoint.extra.clone();
        if self.endpoint.provider == Provider::Anthropic {
            req.max_tokens = Some(8192); // this wire format has no default
        }
        // a finish reason Rig does not know is no failure of the model
        req.accept_unknown_finish_reasons = true;
        let attempts = self.opts.max_attempts.max(1);
        let mut attempt = 0;
        loop {
            let (error, again, asked) = match self.rt.block_on(async {
                tokio::time::timeout(self.opts.timeout, m.call(req.clone())).await
            }) {
                Ok(Ok(r)) => return Ok((r, attempt)),
                Ok(Err(e)) => {
                    let r = e.report();
                    (
                        classify(&e, &key),
                        r.retryable,
                        r.retry_after(SystemTime::now()),
                    )
                }
                Err(_) => (
                    LlmError::Failed(format!("no reply within {} s", self.opts.timeout.as_secs())),
                    true,
                    None,
                ),
            };
            attempt += 1;
            if !again || attempt >= attempts {
                return Err(error.into());
            }
            let wait = wait(&self.opts, attempt, asked, random());
            eprintln!(
                "{error}; try {} of {attempts} in {:.0} s",
                attempt + 1,
                wait.as_secs_f64()
            );
            std::thread::sleep(wait);
        }
    }
}

/// The wait before retry number `retry` (from 1): `base_delay`, doubled each time, or what the provider asked for if that is longer. A short
/// wait it asks for again and again would use up the tries in seconds. Both stop at `max_delay`. Up to a quarter is added at `random` (0 to 1),
/// so that players started together do not all come back together.
fn wait(o: &Opts, retry: u32, asked: Option<Duration>, random: f64) -> Duration {
    let grown = o.base_delay.saturating_mul(1 << (retry - 1).min(16));
    grown
        .max(asked.unwrap_or_default())
        .min(o.max_delay)
        .mul_f64(1.0 + random / 4.0)
}

/// From 0 to 1. The standard library seeds each `RandomState` differently; enough to spread waits, not for secrets.
fn random() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish() as f64 / u64::MAX as f64
}

fn classify(e: &ProviderError, key: &str) -> LlmError {
    let clean = |t: &str| {
        if key.is_empty() {
            t.to_string()
        } else {
            t.replace(key, "[redacted]")
        }
        .chars()
        .take(300)
        .collect::<String>()
    };
    match (e.provider_response_status(), e.provider_response_body()) {
        (status, Some(body))
            if is_no_tools(body) && status.is_none_or(|s| s.is_client_error() && s != 429) =>
        {
            LlmError::NoTools(clean(body))
        }
        (Some(s), body) if !s.is_success() => LlmError::Status {
            status: s.as_u16(),
            body: clean(body.unwrap_or_default()),
        },
        _ => {
            // the reason ("connection refused") is in the last source, not in the error itself
            let r = e.report();
            LlmError::Failed(clean(
                &r.source_chain
                    .last()
                    .map_or(r.message.clone(), |why| format!("{}: {why}", r.message)),
            ))
        }
    }
}

fn is_no_tools(body: &str) -> bool {
    let b = body.to_lowercase();
    b.contains("support tool use")
        || b.contains("does not support tools")
        || b.contains("support tools")
}

/// The HTTP client of the plain GET (OpenRouter's model list); Rig has its own for the model calls. It trusts the system's certificates (on Linux `SSL_CERT_FILE` / `SSL_CERT_DIR` if set), not ureq's
/// built-in list, so it works behind a proxy whose certificate the machine trusts.
pub fn http_agent(timeout: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build()
        .into()
}

// ---------- OpenRouter free tool models ----------

#[derive(Debug, Clone, PartialEq)]
pub struct FreeModel {
    pub id: String,
    pub context_length: u64,
}

/// `:free` models that advertise `tools`, largest context first.
pub fn free_tool_models(models_json: &Value) -> Vec<FreeModel> {
    let mut v: Vec<FreeModel> = models_json
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| {
            m.get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.ends_with(":free"))
                && m.get("supported_parameters")
                    .and_then(Value::as_array)
                    .is_some_and(|p| p.iter().any(|x| x == "tools"))
        })
        .map(|m| FreeModel {
            id: m["id"].as_str().unwrap_or_default().into(),
            context_length: m["context_length"].as_u64().unwrap_or(0),
        })
        .collect();
    v.sort_by(|a, b| {
        b.context_length
            .cmp(&a.context_length)
            .then_with(|| a.id.cmp(&b.id))
    });
    v
}

/// GET the public model list (no key needed).
pub fn fetch_openrouter_models(base_url: &str) -> Result<Value> {
    let mut resp = http_agent(Duration::from_secs(30))
        .get(&format!("{}/models", base_url.trim_end_matches('/')))
        .call()?;
    Ok(resp.body_mut().read_json::<Value>()?)
}

// ---------- tests ----------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    #[test]
    fn http_agent_trusts_the_system_certificates() {
        let agent = http_agent(Duration::from_secs(1));
        assert!(matches!(
            agent.config().tls_config().root_certs(),
            ureq::tls::RootCerts::PlatformVerifier
        ));
        // An https call loads the verifier, which panics if the `platform-verifier` feature is ever dropped. Nothing answers on this port.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(
            agent
                .get(&format!("https://127.0.0.1:{port}/"))
                .call()
                .is_err()
        );
    }

    #[test]
    fn free_models_filter() {
        let v: Value =
            serde_json::from_str(include_str!("../tests/fixtures/llm/models.json")).unwrap();
        let m = free_tool_models(&v);
        assert_eq!(
            m,
            vec![
                FreeModel {
                    id: "b/big:free".into(),
                    context_length: 128000
                },
                FreeModel {
                    id: "a/small:free".into(),
                    context_length: 8000
                },
            ]
        );
    }

    /// Serve the given raw HTTP responses, one per connection; returns (base_url, the request bodies).
    pub(crate) fn mock(responses: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(vec![]));
        let s = seen.clone();
        std::thread::spawn(move || {
            for resp in responses {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let body = loop {
                    let n = sock.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break vec![];
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let txt = String::from_utf8_lossy(&buf).to_string();
                    if let Some(h) = txt.find("\r\n\r\n") {
                        let len = txt[..h]
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= h + 4 + len {
                            break buf[h + 4..h + 4 + len].to_vec();
                        }
                    }
                };
                s.lock()
                    .unwrap()
                    .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                sock.write_all(resp.as_bytes()).unwrap();
            }
        });
        (base, seen)
    }

    pub(crate) fn http(status: &str, extra: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Tests do not wait.
    pub(crate) fn fast() -> Opts {
        Opts {
            base_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            ..Opts::default()
        }
    }

    fn ask(ep: Endpoint) -> Result<(CompletionResponse, u32)> {
        Client::new(ep, fast())
            .unwrap()
            .complete("m", CompletionRequest::new("hi"))
    }

    #[test]
    fn a_busy_provider_is_asked_again() {
        let ok = include_str!("../tests/fixtures/llm/chat_reply.json").trim();
        let (base, seen) = mock(vec![
            http(
                "429 Too Many Requests",
                "Retry-After: 0\r\n",
                r#"{"error":"slow down"}"#,
            ),
            http("502 Bad Gateway", "", "<html>"),
            http("200 OK", "", ok),
        ]);
        let (r, retries) = ask(Endpoint::local(&base)).unwrap();
        assert_eq!((seen.lock().unwrap().len(), retries), (3, 2));
        assert_eq!(r.tool_calls().next().unwrap().function.name, "act");
        let (base, seen) = mock(
            (0..12)
                .map(|_| http("429 Too Many Requests", "", "{}"))
                .collect(),
        );
        let e = ask(Endpoint::local(&base)).unwrap_err();
        assert!(
            matches!(e.downcast_ref(), Some(LlmError::Status { status: 429, .. })),
            "{e}"
        );
        assert_eq!(seen.lock().unwrap().len(), 10, "and then it gives up");
    }

    #[test]
    fn the_wait_grows_whatever_the_provider_asks_for() {
        let o = Opts::default();
        let secs = |asked: Option<u64>, random: f64| {
            (1..10)
                .map(|n| wait(&o, n, asked.map(Duration::from_secs), random).as_secs_f64())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            secs(None, 0.0),
            [2.0, 4.0, 8.0, 16.0, 32.0, 64.0, 120.0, 120.0, 120.0]
        );
        assert_eq!(
            secs(Some(1), 0.0),
            secs(None, 0.0),
            "a short wait asked for each time does not use up the tries"
        );
        assert_eq!(
            secs(Some(20), 0.0)[..5],
            [20.0, 20.0, 20.0, 20.0, 32.0],
            "never sooner than asked"
        );
        assert_eq!(
            secs(Some(9999), 0.0),
            [120.0; 9],
            "but no longer than the longest wait"
        );
        assert_eq!(secs(None, 1.0)[..2], [2.5, 5.0]);
        let r: Vec<f64> = (0..20).map(|_| random()).collect();
        assert!(
            r.iter().all(|x| (0.0..=1.0).contains(x)) && r.iter().any(|x| *x != r[0]),
            "{r:?}"
        );
    }

    #[test]
    fn a_model_without_tools_is_named() {
        let (base, seen) = mock(vec![http(
            "400 Bad Request",
            "",
            r#"{"error":{"message":"No endpoints found that support tool use. Try disabling \"act\"."}}"#,
        )]);
        let e = ask(Endpoint::local(&base)).unwrap_err();
        assert!(
            matches!(e.downcast_ref(), Some(LlmError::NoTools(_))),
            "{e}"
        );
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_refused_request_is_not_repeated_and_its_error_is_short_and_without_the_key() {
        // SAFETY: no other test reads or writes this variable
        unsafe { std::env::set_var("GRUESIGHT_TEST_KEY", "sk-123") };
        let (base, seen) = mock(vec![http(
            "401 Unauthorized",
            "",
            &format!("bad key sk-123 {}", "x".repeat(1000)),
        )]);
        let e = ask(Endpoint {
            key_env: Some("GRUESIGHT_TEST_KEY".into()),
            ..Endpoint::local(&base)
        })
        .unwrap_err();
        match e.downcast_ref::<LlmError>() {
            Some(LlmError::Status { status: 401, body }) => assert!(
                body.len() == 300 && body.starts_with("bad key [redacted] x"),
                "{body}"
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}
