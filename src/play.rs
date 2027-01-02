//! `gruesight play`: the built-in tool loop. Sends the conversation and the player tools to an LLM
//! (`llm::Client`, on the Rig library), executes its tool calls through `player::Pinned`, feeds the text back.
//! Tool calls are never retried; HTTP retries happen only inside `Client::complete`, before any tool ran.

use crate::llm::{self, Client, Endpoint, LlmError, Opts};
use crate::player::{BindArgs, Pinned, ToolOut};
use crate::remind::Reminder;
use crate::surface;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use rig_core::completion::{
    CompletionRequest, CompletionResponse, FinishReason, Message, ToolDefinition,
};
use rig_core::message::{
    AssistantContent, AssistantMessage, CallId, DocumentSourceKind, Image, ImageMediaType,
    StopReason, ToolCall, ToolName, ToolResult, ToolResultContent, UserContent,
};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

/// The prompt template this loop uses: the step/look/help wording, rendered by `gruesight prompt --template player-2`.
const TEMPLATE_ID: &str = "player-2";

#[derive(clap::Args)]
pub struct PlayArgs {
    #[command(flatten)]
    pub bind: BindArgs,
    #[arg(long, value_parser = ["openrouter", "nvidia", "openai-chat", "gemini", "local", "openai-responses", "anthropic"])]
    pub provider: String,
    /// Override the provider's base URL (local defaults to http://localhost:11434/v1; nvidia to https://integrate.api.nvidia.com/v1; openai-chat to https://api.openai.com/v1).
    #[arg(long)]
    pub base_url: Option<String>,
    /// Override the env var name holding the API key (e.g. DEEPSEEK_API_KEY, LITELLM_API_KEY). Must be a valid env var name, never the key itself.
    #[arg(long, value_name = "VAR")]
    pub api_key_env: Option<String>,
    /// Model id (openrouter: default is the free tool model with the largest context).
    #[arg(long)]
    pub model: Option<String>,
    /// How long the model thinks before it answers, sent as `reasoning_effort` (openrouter, nvidia, openai-chat and local; `none` turns it off where the server can). Default: the server's own.
    #[arg(long, value_parser = ["none", "low", "medium", "high"])]
    pub reasoning: Option<String>,
    /// OpenRouter only: the one host that serves the model (as OpenRouter names it), so that every request of an experiment runs on the same build at the same price.
    #[arg(long)]
    pub host: Option<String>,
    /// Stop after this many requests.
    #[arg(long, default_value_t = 40)]
    pub max_turns: u32,
    /// Stop after this many successful act calls.
    #[arg(long, default_value_t = 10)]
    pub max_acts: u32,
    /// Stop after this many consecutive tool errors.
    #[arg(long, default_value_t = 5)]
    pub max_tool_errors: u32,
    /// Stop when input + output tokens in this invocation exceed this (0 = no cap; stops with `tokens_unknown` if a response omits token counts). Checked after each request.
    #[arg(long, default_value_t = 0)]
    pub max_tokens: u64,
    /// Stop once a step brought this event of the game, e.g. `death` or `room[name=Exit]` (repeatable): the goal is reached, or the game is lost.
    #[arg(long, value_name = "KIND[key=value]")]
    pub stop_on: Vec<String>,
    /// Stop when provider-reported cost in this invocation exceeds this (0 = no cap; needed with --allow-paid). Checked after each request.
    #[arg(long, default_value_t = 0.0)]
    pub max_cost_usd: f64,
    /// openai-chat only, with --max-tokens: a response that omits cost does not stop the play. --max-cost-usd still caps the cost that is reported.
    #[arg(long, requires = "max_tokens")]
    pub allow_unknown_cost: bool,
    /// Permit a paid OpenRouter model (needs --max-cost-usd > 0; stops immediately if a response omits cost).
    #[arg(long)]
    pub allow_paid: bool,
    /// System prompt file (replaces the `player-1` template).
    #[arg(long)]
    pub system: Option<std::path::PathBuf>,
    /// User message (replaces the default).
    #[arg(long)]
    pub prompt: Option<String>,
    /// After the run: continue the player's session (the `session_id` in its `play/config.json`) with --prompt, with the tools the role has now. Needs --record.
    #[arg(long, value_name = "SESSION", requires_all = ["record", "prompt"], conflicts_with_all = ["ask", "system"])]
    pub resume: Option<String>,
    /// A fresh question: only --prompt is sent, with no tools and nothing of the run; stdout is the answer. Needs --record.
    #[arg(long, requires_all = ["record", "prompt"], conflicts_with = "system")]
    pub ask: bool,
    /// Where a --resume or --ask call is recorded: `<run>/cycle/note` or `<run>/cycle/probe` (files as in `play/`).
    #[arg(long, value_name = "DIR")]
    pub record: Option<PathBuf>,
}

impl PlayArgs {
    /// A call made after the run (a note method's or a probe's): it plays nothing, so a reply without a tool call is its end.
    fn after_run(&self) -> bool {
        self.ask || self.resume.is_some()
    }
}

/// One entry of the conversation. A model's turn is kept as Rig read it, so what a provider needs back (a signature on a call, its reasoning)
/// goes back as it came; the transcript gets only the visible part (`msg_json`).
#[derive(Debug, Clone)]
enum Msg {
    System(String),
    User(String),
    Assistant(AssistantMessage),
    Tool {
        call_id: CallId,
        name: ToolName,
        text: String,
        is_error: bool,
    },
    /// The game's screen after the tool result before it (`[store] sees = "picture"`): a PNG in `<run>/private/frames`.
    Picture {
        tick: u64,
        png: Arc<Vec<u8>>,
    },
}

fn text_of(m: &AssistantMessage) -> Option<String> {
    let t: String = m
        .content
        .iter()
        .filter_map(AssistantContent::as_text)
        .collect();
    (!t.is_empty()).then_some(t)
}

/// The reasoning the provider returned as readable text; never what it withheld or only sent encrypted.
fn reasoning_of(content: &[AssistantContent]) -> Option<String> {
    let t: Vec<&str> = content
        .iter()
        .filter_map(|c| {
            if let AssistantContent::Reasoning(r) = c {
                (!r.redacted && !r.text.trim().is_empty()).then_some(r.text.as_str())
            } else {
                None
            }
        })
        .collect();
    (!t.is_empty()).then(|| t.join("\n\n"))
}

fn calls_of(m: &AssistantMessage) -> impl Iterator<Item = &ToolCall> {
    m.content.iter().filter_map(AssistantContent::as_tool_call)
}

/// The conversation as Rig sends it: the results of one turn's calls are one message.
fn to_rig(msgs: &[Msg]) -> Vec<Message> {
    let mut out: Vec<Message> = vec![];
    let mut open = false; // the last message holds tool results of the turn before it
    for m in msgs {
        if let Msg::Tool {
            call_id,
            name,
            text,
            is_error,
        } = m
        {
            let result = UserContent::ToolResult(ToolResult {
                call: call_id.clone(),
                name: name.clone(),
                content: vec![ToolResultContent::text(text)],
                is_error: *is_error,
            });
            match out.last_mut() {
                Some(Message::User { content }) if open => content.push(result),
                _ => out.push(Message::User {
                    content: vec![result],
                }),
            }
            open = true;
            continue;
        }
        if let Msg::Picture { png, .. } = m {
            let part = UserContent::Image(Image {
                data: DocumentSourceKind::Base64(
                    base64::engine::general_purpose::STANDARD.encode(png.as_slice()),
                ),
                media_type: Some(ImageMediaType::PNG),
                ..Default::default()
            });
            match out.last_mut() {
                Some(Message::User { content }) if open => content.push(part), // in the message of the results it belongs to
                _ => out.push(Message::User {
                    content: vec![part],
                }),
            }
            continue;
        }
        open = false;
        out.push(match m {
            Msg::System(t) => Message::system(t),
            Msg::User(t) => Message::user(t),
            Msg::Assistant(a) => Message::Assistant(a.clone()),
            Msg::Tool { .. } | Msg::Picture { .. } => unreachable!("handled above"),
        });
    }
    out
}

/// Why the reply ended, in the words of OpenAI's wire format, or the provider's own word.
fn finish_name(f: FinishReason) -> String {
    match f {
        FinishReason::Stop => "stop".into(),
        FinishReason::Length => "length".into(),
        FinishReason::ToolCalls => "tool_calls".into(),
        FinishReason::ContentFilter => "content_filter".into(),
        FinishReason::Other(o) => o,
        other => format!("{other:?}"),
    }
}

/// Uppercase env var identifier check (`[A-Z_][A-Z0-9_]*`, max 64 chars): rejects raw API keys
/// including mixed-case underscore prefixes such as `gsk_...` or `hf_...`.
fn is_valid_env_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 {
        return false;
    }
    let mut b = name.bytes();
    matches!(b.next(), Some(c) if c.is_ascii_uppercase() || c == b'_')
        && b.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
}

/// Extract the lowercase host (without port or trailing dot) from an http(s) URL.
fn url_host(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next()?
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

fn is_openrouter_host(url: &str) -> bool {
    url_host(url).is_some_and(|h| h == "openrouter.ai" || h.ends_with(".openrouter.ai"))
}

/// What the log keeps of one reply beside its content.
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    /// The provider's own figure (JSON body `usage.cost`), never one estimated from a price list.
    cost_usd: Option<f64>,
}

impl Usage {
    fn of(r: &CompletionResponse) -> Usage {
        Usage {
            input_tokens: r.usage.input_tokens,
            output_tokens: r.usage.output_tokens,
            cost_usd: r
                .raw
                .pointer("/usage/cost")
                .and_then(Value::as_f64)
                .filter(|c| c.is_finite() && *c >= 0.0),
        }
    }
}

#[derive(Default)]
struct Totals {
    requests: u64,
    acts: u64,
    tool_errors: u64,
    input_tokens: u64,
    output_tokens: u64,
    cost_usd: f64,
    /// Requests whose provider reported no cost: `cost_usd` is then a lower bound, not a total.
    cost_unknown_requests: u64,
    /// Requests missing either input or output token counts: token totals are then incomplete.
    token_unknown_requests: u64,
}

impl Totals {
    fn add_usage(&mut self, u: &Usage) {
        self.requests += 1;
        self.input_tokens += u.input_tokens.unwrap_or(0);
        self.output_tokens += u.output_tokens.unwrap_or(0);
        self.cost_usd += u.cost_usd.unwrap_or(0.0);
        self.cost_unknown_requests += u64::from(u.cost_usd.is_none());
        self.token_unknown_requests +=
            u64::from(u.input_tokens.is_none() || u.output_tokens.is_none());
    }
}

/// The `--stop-on` conditions, checked against the event kinds in the run's header (a misspelt kind would never stop anything).
fn stop_events(run: &Path, conds: &[String]) -> Result<Vec<crate::command::Until>> {
    let known: Vec<String> = crate::settings::header_of(run)
        .map(|h| h.event_kinds.iter().map(|k| k.kind.clone()).collect())
        .unwrap_or_default();
    conds
        .iter()
        .map(|c| {
            let u = crate::command::Until::split(c)?;
            anyhow::ensure!(
                known.contains(&u.kind),
                "--stop-on {c}: this game has no event kind `{}` (it has: {})",
                u.kind,
                known.join(", ")
            );
            Ok(u)
        })
        .collect()
}

/// Did an event after tick `from` meet one of the conditions?
fn event_met(run: &Path, conds: &[crate::command::Until], from: u64) -> Result<bool> {
    if conds.is_empty() {
        return Ok(false);
    }
    Ok(
        crate::run::read_jsonl::<Value>(&run.join(crate::run::TRACE))?
            .iter()
            .any(|e| {
                e["type"] == "event"
                    && e["tick"].as_u64().is_some_and(|t| t > from)
                    && conds
                        .iter()
                        .any(|c| c.matches_data(e["kind"].as_str().unwrap_or_default(), &e["data"]))
            }),
    )
}

/// True when this tool result says the run is over: a step that closed it, or any call on an already closed run.
fn run_ended(envelope: &Value) -> bool {
    envelope["closed"] == true || envelope["error"]["code"] == "run_closed"
}

/// Pick the OpenRouter model from its model list: the largest-context free tool model by default.
pub fn openrouter_model(requested: Option<&str>, allow_paid: bool, list: &Value) -> Result<String> {
    let free = llm::free_tool_models(list);
    match requested {
        None => free
            .first()
            .map(|m| m.id.clone())
            .context("OpenRouter lists no free model that supports tools"),
        Some(m) if free.iter().any(|f| f.id == m) => Ok(m.to_string()),
        Some(m) if allow_paid => Ok(m.to_string()),
        Some(m) => bail!(
            "{m} is not in OpenRouter's free tool-model list; pass --allow-paid with --max-cost-usd to use it"
        ),
    }
}

fn endpoint(a: &PlayArgs) -> Result<Endpoint> {
    let mut ep = match a.provider.as_str() {
        "openrouter" => Endpoint::openrouter(),
        "nvidia" => Endpoint::nvidia(),
        "openai-chat" => Endpoint::openai_chat(),
        "gemini" => Endpoint::gemini(),
        "local" => Endpoint::local(a.base_url.as_deref().unwrap_or("http://localhost:11434/v1")),
        "openai-responses" => Endpoint::openai_responses(),
        _ => Endpoint::anthropic(),
    };
    if let Some(u) = &a.base_url {
        anyhow::ensure!(
            a.provider == "openrouter" || !is_openrouter_host(u),
            "use --provider openrouter for openrouter.ai so OpenRouter's paid-model spend guard applies"
        );
        if matches!(a.provider.as_str(), "openai-chat" | "nvidia") && a.api_key_env.is_none() {
            bail!(
                "--base-url with --provider {} requires --api-key-env VAR so the default key is not sent to another host",
                a.provider
            );
        }
        ep.base_url = u.clone();
    }
    if let Some(k) = &a.api_key_env {
        anyhow::ensure!(
            is_valid_env_name(k),
            "--api-key-env must be an uppercase env var name like DEEPSEEK_API_KEY (never a raw key)"
        );
        ep.key_env = Some(k.clone());
    }
    if let Some(h) = &a.host {
        anyhow::ensure!(
            a.provider == "openrouter",
            "--host works with openrouter only"
        );
        ep.extra.get_or_insert_with(|| json!({}))["provider"] =
            json!({"order": [h], "allow_fallbacks": false});
    }
    if let Some(r) = &a.reasoning {
        anyhow::ensure!(
            ep.provider == llm::Provider::OpenAiChat,
            "--reasoning works with OpenAI Chat providers (openrouter, nvidia, openai-chat, local), not {}",
            a.provider
        );
        ep.extra.get_or_insert_with(|| json!({}))["reasoning_effort"] = json!(r);
    }
    Ok(ep)
}

/// The prompts of this session from the one renderer (`prompt::render`): the notebook line follows the tools the role has.
fn prompts(
    a: &PlayArgs,
    tools: &[ToolDefinition],
    knobs: &crate::player_text::Knobs,
) -> Result<(String, String)> {
    let has = |n: &str| tools.iter().any(|t| t.name == n);
    let args = crate::prompt::PromptArgs {
        role: a.bind.role.clone(),
        transport: "api".into(),
        acts: knobs
            .step_budget
            .and_then(|b| u32::try_from(b).ok())
            .unwrap_or(a.max_acts),
        budget_shown: Some(knobs.budget_shown.clone()),
        run: None,
        continuing: false,
        template: Some(TEMPLATE_ID.into()),
        notebook_read: has("list_notes"),
        notebook_write: has("list_notes") && has("save_note"),
        reflect: false,
        json: false,
        part: None,
        goal: knobs
            .goal_line()
            .map(crate::player_text::PlayerText::into_string),
    };
    let r = crate::prompt::render(&args)?;
    let system = match &a.system {
        Some(f) => {
            std::fs::read_to_string(f).with_context(|| format!("--system {}", f.display()))?
        }
        None => r.system,
    };
    Ok((
        with_start_sentence(system, knobs),
        a.prompt.clone().unwrap_or(r.user),
    ))
}

/// `budget_shown = start`: the sentence the MCP server's instructions carry (`Knobs::instructions`, the one source) follows
/// the system prompt, so a player on the API transport reads what a player on MCP reads. Any other setting adds nothing.
fn with_start_sentence(system: String, knobs: &crate::player_text::Knobs) -> String {
    format!("{system}{}", knobs.instructions(true))
}

/// `why = true`: the sentence that asks the player for the reason, after the system prompt (like the start sentence).
fn with_why_sentence(system: String, why: bool) -> String {
    if why {
        format!("{system} Give the reason for each step in its `why` field.")
    } else {
        system
    }
}

/// `why = true`: the `step` schema this loop sends gets an optional string `why` (`Pinned` never sees it, `take_why` takes it out first).
fn add_why_field(specs: &mut [ToolDefinition]) {
    for t in specs.iter_mut().filter(|t| t.name == "step") {
        t.parameters["properties"]["why"] =
            json!({"type": "string", "description": "one line: why this action"});
    }
}

/// `why = true`: takes the `why` out of each `step` call of a turn (the pinned tool and the history never get it) and returns one entry per
/// call (`None` where it had none, or a null: a missing `why` is not an error).
fn take_why(m: &mut AssistantMessage) -> Vec<Option<String>> {
    m.content
        .iter_mut()
        .filter_map(|c| match c {
            AssistantContent::ToolCall(c) => Some(if c.function.name == "step" {
                c.function
                    .arguments
                    .remove("why")
                    .and_then(|w| w.as_str().map(String::from))
            } else {
                None
            }),
            _ => None,
        })
        .collect()
}

/// The told lines of a `help` result (`hint: told: <text>` lines, already filtered by the run's view), one per line. Empty when the run has none.
fn told_from_help(help: &str) -> String {
    let tag = format!("hint: {}", crate::facts::TOLD);
    help.lines()
        .filter_map(|l| l.strip_prefix(&tag))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `told_placement = system`: the told lines follow the system prompt (and so are in `surface.json` and `system_sha256`).
fn with_told(system: String, placement: &str, told: &str) -> String {
    if placement == "system" && !told.is_empty() {
        format!("{system}\n\n{told}")
    } else {
        system
    }
}

/// The messages of one request, built from the history: with `keep` (`history_steps`) the system prompt, the first user message and only the
/// last `keep` rounds (an assistant message with the tool results after it, and any user message sent just before it), so a tool result is
/// never left without its call; with `told` (`told_placement = every_turn`) the text is appended to a COPY of the last message, so it is
/// never in the history or the transcript.
fn request_msgs(msgs: &[Msg], told: Option<&str>, keep: Option<usize>) -> Vec<Msg> {
    let mut out = msgs.to_vec();
    if let Some(k) = keep {
        let firsts: Vec<usize> = (2..out.len())
            .filter(|&i| matches!(out[i], Msg::Assistant(_)))
            .collect();
        if let Some(&at) = firsts.len().checked_sub(k).and_then(|n| firsts.get(n)) {
            let mut from = at;
            while from > 2 && matches!(out[from - 1], Msg::User(_)) {
                from -= 1;
            }
            out.drain(2..from);
        }
    }
    if let Some(t) = told.filter(|t| !t.is_empty()) {
        match out.iter_mut().rfind(|m| !matches!(m, Msg::Picture { .. })) {
            Some(Msg::User(x)) => *x = format!("{x}\n\n{t}"),
            Some(Msg::Tool { text, .. }) => *text = format!("{text}\n\n{t}"),
            _ => {}
        }
    }
    out
}

fn msg_json(m: &Msg) -> Value {
    match m {
        Msg::System(t) => json!({"role": "system", "text": t}),
        Msg::User(t) => json!({"role": "user", "text": t}),
        Msg::Assistant(a) => {
            json!({"role": "assistant", "text": text_of(a), "calls": calls_of(a).map(|c| json!({"id": c.id.wire(), "name": c.function.name.as_str(), "args": c.function.invalid_arguments.as_ref().map_or_else(|| Value::Object(c.function.arguments.clone()), |raw| json!({"invalid_json": raw}))})).collect::<Vec<_>>()})
        }
        Msg::Tool {
            call_id,
            name,
            text,
            is_error,
        } => {
            json!({"role": "tool", "call_id": call_id.wire(), "name": name.as_str(), "text": text, "is_error": is_error})
        }
        Msg::Picture { tick, png } => {
            json!({"role": "picture", "tick": tick, "file": format!("private/frames/{tick}.png"), "sha256": crate::notebook::sha_hex(png)})
        }
    }
}

fn session_id(run: &Path) -> Result<String> {
    Ok(format!(
        "tool-loop-{}",
        crate::store::runs::read_run_id(run)?.context("the run has no run.id")?
    ))
}

/// The record folders of the player's session so far: the play, the note method's calls when a probe asks after them, and this call's own (a second one).
fn session_folders(run: &Path, record: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![];
    for d in [
        run.join("play"),
        run.join("cycle/note"),
        record.to_path_buf(),
    ] {
        if d.join("transcript.jsonl").is_file() && !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// The conversation of the player's session, read back from its transcripts as the next request would have carried it: no `why`, no empty turn. Every call gets
/// an answer, so one the session ended before is said not to have run. A system message starts a new session, so the last one counts.
fn load_session(folders: &[PathBuf], why: bool) -> Result<Vec<Msg>> {
    fn close(msgs: &mut Vec<Msg>, open: &mut Vec<(CallId, ToolName)>) {
        msgs.extend(open.drain(..).map(|(call_id, name)| Msg::Tool {
            call_id,
            name,
            text: crate::player_text::SESSION_OVER.as_str().into(),
            is_error: true,
        }));
    }
    let (mut msgs, mut open) = (vec![], vec![]);
    for d in folders {
        for m in crate::run::read_jsonl::<Value>(&d.join("transcript.jsonl"))? {
            if m["fresh"] == true {
                continue; // an --ask in the same folder is no part of the session
            }
            if m["role"] == "picture" {
                let run = folders
                    .first()
                    .and_then(|p| p.parent())
                    .context("no run folder")?;
                let png = std::fs::read(run.join(m["file"].as_str().unwrap_or_default()))
                    .context("a picture the player was shown is gone")?;
                msgs.push(Msg::Picture {
                    tick: m["tick"].as_u64().unwrap_or(0),
                    png: Arc::new(png),
                });
                continue;
            }
            let text = m["text"].as_str().unwrap_or_default().to_string();
            if m["role"] == "tool" {
                let at = open
                    .iter()
                    .position(|(id, _): &(CallId, ToolName)| m["call_id"] == *id.wire());
                let (call_id, name) = open.remove(at.with_context(|| format!("{}: a tool result without its call (were the replies not kept?): there is no session to continue", d.display()))?);
                msgs.push(Msg::Tool {
                    call_id,
                    name,
                    text,
                    is_error: m["is_error"] == true,
                });
                continue;
            }
            close(&mut msgs, &mut open);
            match m["role"].as_str() {
                Some("system") => msgs = vec![Msg::System(text)],
                Some("user") => msgs.push(Msg::User(text)),
                _ => {
                    let mut turn = AssistantMessage::new(if text.is_empty() {
                        vec![]
                    } else {
                        vec![AssistantContent::text(text)]
                    });
                    for c in m["calls"].as_array().into_iter().flatten() {
                        let call: ToolCall = serde_json::from_value(
                            json!({"id": CallId::from_wire(c["id"].as_str().unwrap_or_default()), "function": match c["args"].get("invalid_json") {
                                Some(raw) => json!({"name": c["name"], "arguments": {}, "invalid_arguments": raw}),
                                None => json!({"name": c["name"], "arguments": c["args"]}),
                            }}),
                        )?;
                        open.push((call.id.clone(), call.function.name.clone()));
                        turn.content.push(AssistantContent::ToolCall(call));
                    }
                    if !turn.content.is_empty() {
                        if why {
                            take_why(&mut turn);
                        }
                        turn.stop = (!open.is_empty()).then_some(StopReason::ToolUse);
                        msgs.push(Msg::Assistant(turn));
                    }
                }
            }
        }
    }
    close(&mut msgs, &mut open);
    anyhow::ensure!(
        matches!(msgs.first(), Some(Msg::System(_)))
            && msgs.iter().any(|m| matches!(m, Msg::Assistant(_))),
        "the run has no recorded session to continue"
    );
    Ok(msgs)
}

fn append(f: &mut std::fs::File, v: &Value) -> Result<()> {
    writeln!(f, "{v}")?;
    Ok(())
}

fn exec(pinned: &Pinned, c: &ToolCall) -> ToolOut {
    let name = c.function.name.as_str();
    match &c.function.invalid_arguments {
        None => pinned.call(name, &Value::Object(c.function.arguments.clone())),
        Some(raw) => {
            pinned.record_refused(&format!("{name} {raw}"), "the arguments are not JSON");
            let t = pinned.tick().ok();
            let ts = t.map_or("?".into(), |t| t.to_string());
            ToolOut {
                text: crate::player_text::three_lines(
                    "usage",
                    &crate::player_text::fill(crate::player_text::BAD_JSON, &[("tool", name)]),
                    &crate::player_text::fill(crate::player_text::NOTHING_RAN, &[("tick", &ts)]),
                    crate::player_text::BAD_JSON_FIX,
                ),
                is_error: true,
                envelope: json!({"tool": name, "ok": false, "ran": 0, "of": 0, "tick_before": t, "tick_after": t, "closed": false, "error": {"code": "usage"}}),
            }
        }
    }
}

/// OpenRouter's 404 when the account's guardrails/ZDR/training settings leave a model no endpoint.
fn policy_blocked(e: &anyhow::Error) -> Option<&'static str> {
    match e.downcast_ref::<LlmError>() {
        Some(LlmError::Status { status: 404, body })
            if body.contains("guardrail restrictions and data policy") =>
        {
            Some(if body.contains("ZDR") {
                "ZDR"
            } else if body.contains("training") {
                "training"
            } else {
                "policy"
            })
        }
        _ => None,
    }
}

struct Session<'a> {
    a: &'a PlayArgs,
    /// None for an --ask, which has no tools.
    pinned: Option<&'a Pinned>,
    client: &'a Client,
    model: String,
    /// Free tool models to fall back to (in order) when the account's data policy blocks the current one.
    queue: Vec<String>,
    skipped: Vec<(String, &'static str)>,
    run_dir: std::path::PathBuf,
    exhausted: bool,
    specs: &'a [ToolDefinition],
    model_reported: Option<String>,
    /// The host that served the last reply, where the provider names it (OpenRouter's `provider`).
    host_reported: Option<String>,
    totals: Totals,
    /// The reminders sent (`remind`).
    resumes: u64,
    /// `[store] told_placement = every_turn`: the told text each request carries on a copy of its last message.
    told_every_turn: Option<String>,
    /// `[store] why`: take the `why` out of each `step` call.
    why: bool,
    /// `[store] history_steps`: the rounds each request carries.
    history_steps: Option<usize>,
    /// `[store] sees = "picture"`: the game whose renderer draws the screen after each step and look.
    picture: Option<crate::config::Game>,
    stop_on: Vec<crate::command::Until>,
    /// The text of the last reply: what an --ask prints.
    answer: String,
}

impl Session<'_> {
    /// One transcript line. An --ask's lines are marked: they are no part of the player's session (`load_session`).
    fn say(&self, tr: &mut std::fs::File, m: &Msg) -> Result<()> {
        let mut v = msg_json(m);
        if self.a.ask {
            v["fresh"] = json!(true);
        }
        append(tr, &v)
    }
}

/// Sends `new` after `msgs` (the session so far, already in a transcript) and goes on until a limit, the end of the run or a reply that calls nothing.
fn run_loop(
    s: &mut Session,
    mut msgs: Vec<Msg>,
    new: Vec<Msg>,
    log: &mut std::fs::File,
    tr: &mut std::fs::File,
) -> Result<String> {
    for m in new {
        s.say(tr, &m)?;
        msgs.push(m);
    }
    let (mut nudges, mut consecutive) = (0, 0u32);
    for turn in 1..=s.a.max_turns {
        let t0 = Instant::now();
        let (reply, retries) = loop {
            let mut req = CompletionRequest::new("").tools(s.specs.iter().cloned());
            req.chat_history = to_rig(&request_msgs(
                &msgs,
                s.told_every_turn.as_deref(),
                s.history_steps,
            ))
            .into_iter()
            .map(Into::into)
            .collect();
            match s.client.complete(&s.model, req) {
                Ok(r) => break r,
                Err(e) if s.totals.requests == 0 && policy_blocked(&e).is_some() => {
                    let why = policy_blocked(&e).unwrap_or("policy");
                    append(
                        log,
                        &json!({"event": "model_skipped", "model": s.model, "reason": why}),
                    )?;
                    s.skipped.push((s.model.clone(), why));
                    if s.queue.is_empty() {
                        s.exhausted = true;
                        bail!("no free tool model is available under this account's data policy");
                    }
                    s.model = s.queue.remove(0);
                }
                Err(e) => return Err(e),
            }
        };
        let latency_ms = t0.elapsed().as_millis() as u64;
        let usage = Usage::of(&reply);
        s.totals.add_usage(&usage);
        let model = reply.origin.response_model.clone();
        if model.is_some() {
            s.model_reported = model.clone();
        }
        if let Some(h) = reply.raw.get("provider").and_then(Value::as_str) {
            s.host_reported = Some(h.into());
        }
        let finish = reply.finish_reason().map(finish_name);
        let reasoning = reasoning_of(&reply.choice);
        // `error`: the provider says the turn failed (a refusal): there is nothing in it to run
        let mut turn_msg = reply.head();
        turn_msg.content = if reply.error.is_some() {
            vec![]
        } else {
            reply.choice
        };
        if s.client.endpoint.provider == llm::Provider::OpenAiChat {
            // these servers do not need a model's reasoning back, and it would fill the context; the other wire formats sign it and want it
            turn_msg
                .content
                .retain(|c| !matches!(c, AssistantContent::Reasoning(_)));
        }
        if calls_of(&turn_msg).next().is_some() {
            turn_msg.stop = Some(StopReason::ToolUse); // its calls are answered below, however the reply ended
        }
        s.say(tr, &Msg::Assistant(turn_msg.clone()))?; // the transcript keeps `why`, not the reasoning: a later call is built from it
        // the history the next request carries never has it
        let whys = if s.why {
            take_why(&mut turn_msg)
        } else {
            vec![None; calls_of(&turn_msg).count()]
        };
        let calls: Vec<ToolCall> = calls_of(&turn_msg).cloned().collect();
        s.answer = text_of(&turn_msg).unwrap_or_default();
        if !calls.is_empty() || text_of(&turn_msg).is_some() {
            msgs.push(Msg::Assistant(turn_msg)); // a turn that says nothing cannot be sent back
        }

        let mut logged = vec![];
        let mut stop = None;
        let mut picture = None;
        for (c, why) in calls.iter().zip(whys) {
            let out = exec(
                s.pinned
                    .context("the model called a tool, and it was given none")?,
                c,
            );
            let ended = !s.a.after_run() && run_ended(&out.envelope);
            let mut entry = json!({"id": c.id.wire(), "name": c.function.name.as_str(), "is_error": out.is_error, "envelope": out.envelope});
            if let Some(w) = why {
                entry["why"] = json!(w);
            }
            let met = c.function.name == "step"
                && event_met(
                    &s.run_dir,
                    &s.stop_on,
                    out.envelope["tick_before"].as_u64().unwrap_or(0),
                )?;
            if !out.is_error && matches!(c.function.name.as_str(), "step" | "look") {
                picture = out.envelope["tick_after"].as_u64();
            }
            logged.push(entry);
            let m = Msg::Tool {
                call_id: c.id.clone(),
                name: c.function.name.clone(),
                text: out.text.into_string(),
                is_error: out.is_error,
            };
            s.say(tr, &m)?;
            msgs.push(m);
            if out.is_error {
                s.totals.tool_errors += 1;
                consecutive += 1;
            } else {
                consecutive = 0;
                if c.function.name == "step" {
                    s.totals.acts += 1;
                }
            }
            if met {
                stop = Some("event");
            } else if ended {
                stop = Some("run_closed");
            } else if consecutive >= s.a.max_tool_errors {
                stop = Some("max_tool_errors");
            } else if s.totals.acts >= u64::from(s.a.max_acts) {
                stop = Some("max_acts");
            }
            if stop.is_some() {
                break;
            }
        }
        if let (Some(game), Some(tick), None) = (&s.picture, picture, &stop) {
            // after all results of the turn: a provider takes no picture between two of them
            let png = std::fs::read(crate::render::screen(game, &s.run_dir, tick)?)?;
            let m = Msg::Picture {
                tick,
                png: Arc::new(png),
            };
            s.say(tr, &m)?;
            msgs.push(m);
        }
        let mut entry = json!({"turn": turn, "t_wall": humantime::format_rfc3339_millis(SystemTime::now()).to_string(), "model_requested": s.model, "model": model, "usage": {"input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens}, "cost_usd": usage.cost_usd,
                "finish": finish, "latency_ms": latency_ms, "retries": retries, "reasoning": reasoning, "calls": logged}); // null: the provider returned none
        if s.told_every_turn.is_some() {
            entry["told_shown"] = json!(true);
        }
        if let Some(k) = s.history_steps {
            entry["messages_sent"] = json!(request_msgs(&msgs, None, Some(k)).len());
        }
        append(log, &entry)?;
        if let Some(r) = stop {
            return Ok(r.into());
        }
        let strict_cost = s.a.allow_paid
            || (s.a.max_cost_usd > 0.0 && s.a.provider != "local" && !s.a.allow_unknown_cost);
        if strict_cost && s.totals.cost_unknown_requests > 0 {
            return Ok("cost_unknown".into());
        }
        if s.a.max_cost_usd > 0.0 && s.totals.cost_usd > s.a.max_cost_usd {
            return Ok("max_cost".into());
        }
        if s.a.max_tokens > 0 && s.totals.token_unknown_requests > 0 {
            return Ok("tokens_unknown".into());
        }
        if s.a.max_tokens > 0 && s.totals.input_tokens + s.totals.output_tokens > s.a.max_tokens {
            return Ok("max_tokens".into());
        }
        if calls.is_empty() {
            if s.a.after_run() {
                return Ok("model_done".into());
            }
            // It stopped playing: remind it while the run has something to play for (`remind`), else this is its closing sentence.
            match crate::remind::remind(&s.run_dir)? {
                Reminder::Say(t) => {
                    s.resumes += 1;
                    let m = Msg::User(t.as_str().into());
                    s.say(tr, &m)?;
                    msgs.push(m);
                    continue;
                }
                Reminder::Stuck => {
                    return Ok(crate::store::runs::EndReason::PlayerStuck.as_str().into());
                }
                Reminder::None => {}
            }
            if s.totals.acts > 0 || nudges >= 2 {
                return Ok(if s.totals.acts > 0 {
                    "model_done"
                } else {
                    "no_tool_calls"
                }
                .into());
            }
            nudges += 1;
            let m = Msg::User(crate::player_text::NUDGE.into());
            s.say(tr, &m)?;
            msgs.push(m);
        }
    }
    Ok("max_turns".into())
}

fn now() -> String {
    humantime::format_rfc3339_seconds(SystemTime::now()).to_string()
}

pub fn run(a: PlayArgs) -> Result<()> {
    // Refusals first: nothing below touches the network or the run until they pass.
    anyhow::ensure!(
        a.max_cost_usd.is_finite() && a.max_cost_usd >= 0.0,
        "--max-cost-usd must be a non-negative finite number"
    );
    if a.provider == "openrouter" {
        if let Some(m) = a.model.as_deref()
            && !m.ends_with(":free")
            && !a.allow_paid
        {
            bail!("{m} is not a `:free` model; pass --allow-paid with --max-cost-usd to use it");
        }
        if a.allow_paid && a.max_cost_usd <= 0.0 {
            bail!("--allow-paid needs --max-cost-usd > 0");
        }
    } else if a.max_cost_usd > 0.0
        && matches!(
            a.provider.as_str(),
            "gemini" | "anthropic" | "openai-responses" | "nvidia"
        )
    {
        bail!(
            "--max-cost-usd is not supported for provider {} (it does not report request cost); use --max-tokens or openrouter",
            a.provider
        );
    }
    anyhow::ensure!(
        !a.allow_unknown_cost || (a.provider == "openai-chat" && a.max_tokens > 0),
        "--allow-unknown-cost is for --provider openai-chat with --max-tokens above 0, so that something still caps spend"
    );
    let ep = endpoint(&a)?;
    let set = |n: &str| std::env::var_os(n).is_some_and(|v| !v.is_empty());
    if let Some(name) = ep.key_env.clone()
        && !set(&name)
    {
        eprintln!("error: {name} is not set; export it (or pass --api-key-env VAR) and run again");
        std::process::exit(2);
    }
    let (model, queue) = if a.provider == "openrouter" {
        if a.model.is_some() && a.allow_paid {
            (a.model.clone().unwrap(), vec![])
        } else {
            let l = llm::fetch_openrouter_models(&ep.base_url)
                .context("fetching the OpenRouter model list")?;
            resolve_openrouter(a.model.as_deref(), a.allow_paid, &l)?
        }
    } else {
        (
            a.model
                .clone()
                .context("--model is required for this provider")?,
            vec![],
        )
    };

    anyhow::ensure!(
        a.record.is_none() || a.after_run(),
        "--record is for --resume and --ask: a play is recorded in <run>/play"
    );
    let run_dir = a.bind.run.canonicalize()?;
    let dir = match &a.record {
        Some(d) if a.after_run() => {
            std::fs::create_dir_all(d)?;
            d.canonicalize()?
        }
        _ => run_dir.join("play"),
    };
    let ps = crate::settings::play_settings(&run_dir)?;
    let session = session_id(&run_dir).ok();
    let history = match &a.resume {
        Some(want) => {
            // the other wire formats want back what the provider signed, and that is never written to a transcript
            anyhow::ensure!(
                ep.provider == llm::Provider::OpenAiChat,
                "--resume works with providers of the OpenAI Chat format (openrouter, nvidia, openai-chat, local), not {}",
                a.provider
            );
            anyhow::ensure!(
                session.as_ref() == Some(want),
                "{want} is not this run's session"
            );
            load_session(&session_folders(&run_dir, &dir), ps.why)?
        }
        None => vec![],
    };
    let pinned = if a.ask {
        None
    } else {
        Some(Pinned::new(std::env::current_exe()?, clone_bind(&a.bind))?.with_transport("api"))
    };
    let mut specs = pinned
        .iter()
        .flat_map(Pinned::tools)
        .map(|t| {
            Ok(ToolDefinition {
                name: ToolName::new(t.name)?,
                description: t.description,
                parameters: t.schema,
                annotations: Default::default(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // the settings of a player's own session; a call after the run adds nothing to the prompt it was given
    let mut why = ps.why;
    let (mut told_placement, mut told, history_steps) =
        (ps.told_placement, String::new(), ps.history_steps);
    let mut help = None;
    let new = if let (Some(pinned), false) = (&pinned, a.after_run()) {
        let (system, user) = prompts(&a, &specs, pinned.knobs())?;
        if told_placement != "help" && specs.iter().any(|t| t.name == "help") {
            let h = pinned.call("help", &json!({}));
            anyhow::ensure!(!h.is_error, "help failed: {}", h.text);
            told = told_from_help(&h.text.into_string());
        }
        let system = with_told(with_why_sentence(system, why), &told_placement, &told);
        if why {
            add_why_field(&mut specs);
        }
        match write_surface(pinned, &a, &model, &specs, &system, &user) {
            Ok(h) => help = Some(h).filter(|h| !h.is_empty()),
            Err(e) => eprintln!("gruesight play: surface.json not written: {e:#}"),
        }
        vec![Msg::System(system), Msg::User(user)]
    } else {
        (why, told_placement) = (false, "help".into());
        vec![Msg::User(a.prompt.clone().unwrap_or_default())]
    };
    std::fs::create_dir_all(&dir)?;
    let open = |n: &str| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(n))
    };
    let (mut log, mut tr) = (open("log.jsonl")?, open("transcript.jsonl")?);

    let tick = || pinned.as_ref().and_then(|p| p.tick().ok());
    let from_tick = tick();
    let started = now();
    let sha_of = |system: bool| {
        history.iter().chain(&new).rev().find_map(|m| match m {
            Msg::System(t) if system => Some(crate::notebook::sha_hex(t.as_bytes())),
            Msg::User(t) if !system => Some(crate::notebook::sha_hex(t.as_bytes())),
            _ => None,
        })
    };
    let (system_sha, user_sha) = (sha_of(true), sha_of(false));
    let picture = if ps.picture && !a.after_run() {
        Some(crate::config::Game::for_run(
            &run_dir,
            a.bind.game.as_deref(),
        )?)
    } else {
        None
    };
    let stop_on = stop_events(&run_dir, &a.stop_on)?;
    let client = Client::new(ep, Opts::default())?;
    let tools = pinned.as_ref().map(Pinned::tools).unwrap_or_default();
    let mut texts = vec![];
    // what the first request carries: old steps dropped, the told lines appended
    let first = request_msgs(
        &history.iter().chain(&new).cloned().collect::<Vec<_>>(),
        (told_placement == "every_turn").then_some(told.as_str()),
        ps.history_steps,
    );
    for m in &first {
        match m {
            Msg::System(t) => texts.push(("system", t.clone())),
            Msg::User(t) if !texts.iter().any(|(k, _)| *k == "user") => {
                texts.push(("user", t.clone()))
            }
            _ => {}
        }
    }
    // a resumed run's first user message is the inherited one: its own question is the last
    if a.after_run() {
        texts.extend(a.prompt.clone().map(|p| ("prompt", p)));
    }
    if pinned.is_some() {
        // the definitions the requests carry (`why = true` adds a field to `step`)
        let sent: Vec<crate::player::ToolDef> = tools
            .iter()
            .map(|t| crate::player::ToolDef {
                name: t.name,
                description: t.description.clone(),
                schema: specs
                    .iter()
                    .find(|s| s.name.as_str() == t.name)
                    .map_or_else(|| t.schema.clone(), |s| s.parameters.clone()),
            })
            .collect();
        texts.push(("tools", crate::player::tools_text(&sent)));
    }
    texts.extend(help.map(|h| ("help", h)));
    let game_dir = pinned
        .as_ref()
        .and_then(Pinned::game)
        .map(Path::to_path_buf)
        .or_else(|| a.bind.game.clone());
    let recorded = crate::record::open(
        &run_dir,
        &crate::record::Who {
            kind: crate::record::Kind::Model,
            driver: "play",
            client: Some(crate::record::Client {
                name: "gruesight-play".into(),
                version: Some(env!("CARGO_PKG_VERSION").into()),
            }),
            model: Some(crate::record::Model {
                asked: model.clone(),
                provider: Some(a.provider.clone()),
                server: url_host(&client.endpoint.base_url),
                host_pinned: a.host.clone(),
                reasoning: a.reasoning.clone(),
            }),
            source: "observed",
            texts,
            limits: Some(json!({
                "max_turns": a.max_turns, "max_acts": a.max_acts, "max_tool_errors": a.max_tool_errors,
                "max_tokens": a.max_tokens, "max_cost_usd": a.max_cost_usd, "stop_on": a.stop_on,
                "allow_unknown_cost": a.allow_unknown_cost, "allow_paid": a.allow_paid,
                "ask": a.ask, "resume": a.resume.is_some(), "binding": a.bind.record_json(),
            })),
            game: game_dir.as_deref(),
            ..Default::default()
        },
    );
    if let Some(p) = &pinned {
        p.set_session(recorded);
    }
    let mut s = Session {
        a: &a,
        pinned: pinned.as_ref(),
        client: &client,
        model: model.clone(),
        queue,
        skipped: vec![],
        run_dir,
        exhausted: false,
        specs: &specs,
        model_reported: None,
        host_reported: None,
        totals: Totals::default(),
        resumes: 0,
        told_every_turn: (told_placement == "every_turn").then_some(told.clone()),
        why,
        history_steps,
        picture,
        stop_on,
        answer: String::new(),
    };
    let res = run_loop(&mut s, history, new, &mut log, &mut tr);
    let stop_reason = match &res {
        Ok(r) => r.clone(),
        Err(e) => format!("error: {e:#}"),
    };
    let end_tick = tick();
    // the reason only: an error's text can hold a URL or a path
    let (ended, status) = match &res {
        Ok(r) => (r.as_str(), None),
        Err(e) => (
            "error",
            match e.downcast_ref::<LlmError>() {
                Some(LlmError::Status { status, .. }) => Some(*status),
                _ => None,
            },
        ),
    };
    crate::record::end(
        &s.run_dir,
        a.bind.game.as_deref(),
        recorded,
        ended,
        Some(json!({
            "model_used": s.model, "model_served": s.model_reported, "host_served": s.host_reported,
            "provider_status": status, "requests": s.totals.requests,
        })),
    );
    let t = &s.totals;
    let mut seg = json!({
        "from_tick": from_tick, "provider": a.provider, "base_url": client.endpoint.base_url, "api_key_env": client.endpoint.key_env, "reasoning": a.reasoning, "host": a.host, "model_requested": a.model, "model_used": s.model, "models_skipped": s.skipped.iter().map(|(m, r)| json!({"model": m, "reason": r})).collect::<Vec<_>>(), "model_reported": s.model_reported,
        "max_turns": a.max_turns, "max_acts": a.max_acts, "max_tool_errors": a.max_tool_errors, "max_tokens": a.max_tokens, "stop_on": a.stop_on, "max_cost_usd": a.max_cost_usd, "allow_unknown_cost": a.allow_unknown_cost, "allow_paid": a.allow_paid,
        "tools": specs.iter().map(|t| &t.name).collect::<Vec<_>>(), "template_id": TEMPLATE_ID, "system_sha256": system_sha, "user_sha256": user_sha,
        "started": started, "ended": now(), "stop_reason": stop_reason, "resumes": s.resumes, "told_placement": told_placement, "why": why, "sees": if ps.picture { "picture" } else { "text" }, "history_steps": history_steps, "to_tick": end_tick,
        "totals": {"requests": t.requests, "acts": t.acts, "tool_errors": t.tool_errors, "input_tokens": t.input_tokens, "output_tokens": t.output_tokens, "token_unknown_requests": t.token_unknown_requests, "cost_usd": t.cost_usd, "cost_unknown_requests": t.cost_unknown_requests},
    });
    if a.ask {
        seg["fresh"] = json!(true);
    } else {
        seg["session_id"] = json!(session);
    }
    write_config(&dir, seg)?;
    if !a.after_run() {
        crate::turns::ingest_own(&s.run_dir); // the caller of an after-run call stores its turns, once all are made
    }
    let summary = format!(
        "play: model {}; {} acts, {} requests, {} tokens in / {} out, cost ${:.4} ({} requests with no reported cost); stop: {stop_reason}; tick {} -> {}",
        s.model_reported.as_deref().unwrap_or(&s.model),
        t.acts,
        t.requests,
        t.input_tokens,
        t.output_tokens,
        t.cost_usd,
        t.cost_unknown_requests,
        from_tick.map_or("?".into(), |t| t.to_string()),
        end_tick.map_or("?".into(), |t| t.to_string())
    );
    if a.ask {
        eprintln!("{summary}");
        if res.is_ok() {
            println!("{}", s.answer);
        }
    } else {
        println!("{summary}");
    }
    if s.exhausted {
        let n = |r: &str| s.skipped.iter().filter(|(_, x)| *x == r).count();
        eprintln!(
            "error: no free tool model is available under this account's data policy ({} tried: ZDR {}, training {}); use --allow-paid with --max-cost-usd and a paid model",
            s.skipped.len(),
            n("ZDR"),
            n("training")
        );
        std::process::exit(2);
    }
    res.map(|_| ())
}

/// The model to start with, and the free models to fall back to when none was requested.
fn resolve_openrouter(
    requested: Option<&str>,
    allow_paid: bool,
    list: &Value,
) -> Result<(String, Vec<String>)> {
    let first = openrouter_model(requested, allow_paid, list)?;
    let rest = if requested.is_none() {
        llm::free_tool_models(list)
            .into_iter()
            .map(|m| m.id)
            .filter(|id| *id != first)
            .collect()
    } else {
        vec![]
    };
    Ok((first, rest))
}

fn write_config(dir: &Path, seg: Value) -> Result<()> {
    let path = dir.join("config.json");
    let mut segments = match std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        Some(v) => v
            .get("segments")
            .and_then(|s| s.as_array().cloned())
            .unwrap_or_default(),
        None => vec![],
    };
    segments.push(seg);
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&json!({"segments": segments}))?,
    )?;
    Ok(())
}

/// `<run>/cycle/surface.json` for this API session; the isolation check compares the tool names in the request with the role's list.
fn write_surface(
    pinned: &Pinned,
    a: &PlayArgs,
    model: &str,
    specs: &[ToolDefinition],
    system: &str,
    user: &str,
) -> Result<String> {
    let tools = pinned.tools();
    let mut help = String::new();
    if tools.iter().any(|t| t.name == "help") {
        let h = pinned.call("help", &json!({}));
        anyhow::ensure!(!h.is_error, "help failed: {}", h.text);
        help = h.text.into_string();
    }
    let template = if a.system.is_some() {
        "custom"
    } else {
        TEMPLATE_ID
    };
    let prompt = json!({"template_id": template, "system": system, "user": user});
    let client = json!({"name": "gruesight-play", "version": env!("CARGO_PKG_VERSION"), "model": model, "provider": a.provider});
    let s = surface::Surface {
        tools: &tools,
        instructions: None,
        knobs: pinned.knobs(),
        help: &help,
        help_variants: crate::command::help_variants(&a.bind.run),
        transport: "api",
        role: &a.bind.role,
        client,
        prompt: Some(&prompt),
    };
    let mut v = surface::build(&s);
    let sorted = |mut n: Vec<String>| {
        n.sort();
        n
    };
    let seen = sorted(specs.iter().map(|t| t.name.to_string()).collect());
    let expected = sorted(tools.iter().map(|t| t.name.to_string()).collect());
    v["isolation"] = json!(if seen == expected { "pass" } else { "fail" });
    v["tool_names_seen"] = surface::field(json!(seen));
    surface::write(&a.bind.run, &v)?;
    Ok(help)
}

fn clone_bind(b: &BindArgs) -> BindArgs {
    BindArgs {
        role: b.role.clone(),
        memory_write: b.memory_write.clone(),
        run: b.run.clone(),
        game: b.game.clone(),
        notebook: b.notebook.clone(),
        notes_mode: b.notes_mode.clone(),
        experience_since_fork: b.experience_since_fork,
        strict: b.strict,
        facts: b.facts.clone(),
        note_source: b.note_source.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::{fast, http, mock};

    fn call(id: &str, name: &str, args: Value) -> ToolCall {
        serde_json::from_value(
            json!({"id": CallId::from_wire(id), "function": {"name": name, "arguments": args}}),
        )
        .unwrap()
    }

    fn turn(calls: Vec<ToolCall>) -> AssistantMessage {
        AssistantMessage::new(calls.into_iter().map(AssistantContent::ToolCall).collect())
    }

    fn step_spec() -> ToolDefinition {
        ToolDefinition {
            name: ToolName::new("step").unwrap(),
            description: "Advance the game.".into(),
            parameters: json!({"type": "object", "properties": {"action": {"type": "string"}, "note": {"type": "string"}}, "required": ["action"], "additionalProperties": false}),
            annotations: Default::default(),
        }
    }

    /// Each wire format, on the request itself: the prompt and the tool go out as they are, a call comes back whole, and the next request carries
    /// the call, what the provider signed on it, and its result.
    #[test]
    fn every_provider_sends_the_texts_unchanged_and_gets_its_own_turn_back() {
        use crate::llm::Provider;
        let chat = r#"{"model":"m-real","choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":"Going.","reasoning_content":"SECRET","tool_calls":[{"id":"c1","type":"function","function":{"name":"step","arguments":"{\"action\":\"right\"}"}}]}}],"usage":{"prompt_tokens":12,"completion_tokens":3,"cost":0.5}}"#;
        let responses = r#"{"id":"r1","object":"response","created_at":1,"model":"m-real","status":"completed","output":[{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Going.","annotations":[]}]},{"type":"function_call","id":"fc_1","call_id":"c1","name":"step","arguments":"{\"action\":\"right\"}","status":"completed"}],"usage":{"input_tokens":12,"output_tokens":3,"total_tokens":15}}"#;
        let anthropic = r#"{"id":"m1","type":"message","role":"assistant","model":"m-real","content":[{"type":"thinking","thinking":"SECRET","signature":"SIG"},{"type":"text","text":"Going."},{"type":"tool_use","id":"c1","name":"step","input":{"action":"right"}}],"stop_reason":"tool_use","usage":{"input_tokens":12,"output_tokens":3}}"#;
        let gemini = r#"{"modelVersion":"m-real","responseId":"g1","candidates":[{"finishReason":"STOP","content":{"role":"model","parts":[{"text":"Going."},{"functionCall":{"name":"step","args":{"action":"right"}},"thoughtSignature":"U0lH"}]}}],"usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":3,"totalTokenCount":15}}"#;
        for (provider, reply, signed) in [
            (Provider::OpenAiChat, chat, ""),
            (Provider::OpenAiResponses, responses, ""),
            (Provider::Anthropic, anthropic, "SIG"),
            (Provider::Gemini, gemini, "U0lH"),
        ] {
            let (base, seen) = mock(vec![http("200 OK", "", reply), http("200 OK", "", reply)]);
            let client = Client::new(
                Endpoint {
                    provider,
                    ..Endpoint::local(&base)
                },
                fast(),
            )
            .unwrap();
            let ask = |msgs: &[Msg]| {
                let mut req = CompletionRequest::new("").tools([step_spec()]);
                req.chat_history = to_rig(msgs).into_iter().map(Into::into).collect();
                client
                    .complete("m", req)
                    .unwrap_or_else(|e| panic!("{provider:?}: {e}"))
                    .0
            };
            let mut msgs = vec![
                Msg::System("SYSTEM \"text\"\nline 2".into()),
                Msg::User("Play.".into()),
            ];
            let r = ask(&msgs);
            assert_eq!(
                (
                    r.origin.response_model.as_deref(),
                    r.usage.input_tokens,
                    r.usage.output_tokens
                ),
                (Some("m-real"), Some(12), Some(3)),
                "{provider:?}"
            );
            assert_eq!(
                Usage::of(&r).cost_usd,
                (provider == Provider::OpenAiChat).then_some(0.5),
                "only a reported cost counts"
            );
            let mut m = r.head();
            m.content = r.choice.clone();
            let c = calls_of(&m).next().unwrap().clone();
            assert_eq!(
                (
                    text_of(&m).as_deref(),
                    c.function.name.as_str(),
                    Value::Object(c.function.arguments.clone())
                ),
                (Some("Going."), "step", json!({"action": "right"})),
                "{provider:?}"
            );
            let returned =
                matches!(provider, Provider::OpenAiChat | Provider::Anthropic).then_some("SECRET");
            assert_eq!(
                reasoning_of(&m.content).as_deref(),
                returned,
                "{provider:?}: the text only, never a signature"
            );
            let line = msg_json(&Msg::Assistant(m.clone())).to_string();
            assert!(
                line.contains("Going.")
                    && !line.contains("SECRET")
                    && !line.contains("SIG")
                    && !line.contains("U0lH"),
                "the transcript has the visible part only: {line}"
            );
            msgs.push(Msg::Assistant(m));
            msgs.push(Msg::Tool {
                call_id: c.id.clone(),
                name: c.function.name.clone(),
                text: "tick 5".into(),
                is_error: false,
            });
            ask(&msgs);

            let seen = seen.lock().unwrap();
            let sent = seen[0].to_string();
            for part in [
                json!("SYSTEM \"text\"\nline 2"),
                json!("Play."),
                json!("Advance the game."),
                step_spec().parameters["properties"].clone(),
                json!({"required": ["action"]})["required"].clone(),
            ] {
                assert!(
                    sent.contains(&part.to_string()),
                    "{provider:?} lacks {part}: {sent}"
                );
            }
            assert!(!sent.contains("\"strict\":true"), "{provider:?}: {sent}");
            let again = seen[1].to_string();
            assert!(
                again.contains("tick 5") && again.contains(signed) && again.contains("right"),
                "{provider:?}: {again}"
            );
        }
    }

    #[test]
    fn unknown_cost_requests_are_counted() {
        let mut t = Totals::default();
        t.add_usage(&Usage {
            input_tokens: Some(5),
            output_tokens: Some(1),
            cost_usd: Some(0.25),
        });
        t.add_usage(&Usage {
            input_tokens: Some(5),
            output_tokens: None,
            cost_usd: None,
        });
        t.add_usage(&Usage {
            cost_usd: Some(0.0),
            input_tokens: None,
            output_tokens: None,
        });
        assert_eq!(
            (
                t.requests,
                t.cost_unknown_requests,
                t.token_unknown_requests,
                t.cost_usd,
                t.input_tokens
            ),
            (3, 1, 2, 0.25, 10)
        );
    }

    #[test]
    fn env_name_and_host_helpers() {
        assert!(is_valid_env_name("DEEPSEEK_API_KEY"));
        assert!(is_valid_env_name("_CUSTOM_2"));
        for bad in [
            "",
            "1BAD",
            "sk-proj-123",
            "nvapi-abc",
            "gsk_FAKEfake123",
            "hf_abcXYZ123",
            "lowercase_key",
            "A=B",
            "HAS SPACE",
        ] {
            assert!(!is_valid_env_name(bad), "should reject {bad:?}");
        }
        assert!(is_openrouter_host("https://openrouter.ai/api/v1"));
        assert!(is_openrouter_host("https://OPENROUTER.AI./api/v1"));
        assert!(is_openrouter_host("https://api.openrouter.ai:443/v1"));
        assert!(!is_openrouter_host("https://notopenrouter.ai/api/v1"));
        assert!(!is_openrouter_host("http://127.0.0.1:8080/v1"));
    }

    #[test]
    fn a_closed_envelope_or_a_run_closed_error_ends_the_run() {
        assert!(run_ended(&crate::player::envelope(
            "step",
            true,
            3,
            3,
            Some(1),
            Some(4),
            true,
            None
        )));
        assert!(run_ended(&crate::player::envelope(
            "step",
            false,
            0,
            0,
            Some(4),
            Some(4),
            false,
            Some("run_closed")
        )));
        assert!(!run_ended(&crate::player::envelope(
            "step",
            false,
            0,
            0,
            None,
            None,
            false,
            Some("usage")
        )));
        assert!(!run_ended(&crate::player::envelope(
            "look",
            true,
            0,
            0,
            Some(1),
            Some(1),
            false,
            None
        )));
    }

    /// `budget_shown = start` puts the MCP instructions' sentence after the system prompt; `hidden` and `every_step` add nothing.
    #[test]
    fn the_start_sentence_follows_the_setting() {
        let mut k = crate::player_text::Knobs {
            step_budget: Some(7),
            ..Default::default()
        };
        for (mode, want) in [
            ("hidden", ""),
            ("every_step", ""),
            (
                "start",
                " You have 7 steps; the run ends after the last one.",
            ),
        ] {
            k.budget_shown = mode.into();
            assert_eq!(
                with_start_sentence("SYS".into(), &k),
                format!("SYS{want}"),
                "{mode}"
            );
        }
        k.budget_shown = "start".into();
        k.step_budget = None;
        assert_eq!(
            with_start_sentence("SYS".into(), &k),
            "SYS",
            "no budget, nothing to say"
        );
    }

    #[test]
    fn told_text_goes_where_the_setting_says() {
        let help = "hold <button>... <ticks>\nhint: the hero moves 2 px\nhint: told: jumps 15 high\nhint: told: wall at 40\nprimer [x]: p";
        let told = told_from_help(help);
        assert_eq!(told, "jumps 15 high\nwall at 40");
        assert_eq!(told_from_help("no hints"), "");
        assert_eq!(
            with_told("SYS".into(), "system", &told),
            "SYS\n\njumps 15 high\nwall at 40"
        );
        assert_eq!(with_told("SYS".into(), "help", &told), "SYS");
        assert_eq!(with_told("SYS".into(), "every_turn", &told), "SYS");
        assert_eq!(with_told("SYS".into(), "system", ""), "SYS");
        // every_turn: the copy of the last message carries the text, the history does not
        let tool = |t: &str| Msg::Tool {
            call_id: CallId::from_wire("c"),
            name: ToolName::new("step").unwrap(),
            text: t.into(),
            is_error: false,
        };
        let hist = vec![Msg::System("S".into()), Msg::User("U".into()), tool("obs")];
        let req = request_msgs(&hist, Some("TOLD"), None);
        assert!(matches!(&req[2], Msg::Tool { text, .. } if text == "obs\n\nTOLD"));
        assert!(matches!(&hist[2], Msg::Tool { text, .. } if text == "obs"));
        assert!(
            matches!(&request_msgs(&hist[..2], Some("TOLD"), None)[1], Msg::User(t) if t == "U\n\nTOLD")
        );
        assert!(
            matches!(&request_msgs(&hist, None, None)[2], Msg::Tool { text, .. } if text == "obs")
        );
    }

    #[test]
    fn trimming_keeps_whole_rounds_and_never_orphans_a_tool_result() {
        let id = |i: usize| format!("c{i}");
        let asst = |i: usize| {
            Msg::Assistant(turn(vec![
                call(&id(i), "step", json!({})),
                call(&id(i + 100), "step", json!({})),
            ]))
        };
        let tool = |i: usize| Msg::Tool {
            call_id: CallId::from_wire(id(i)),
            name: ToolName::new("step").unwrap(),
            text: format!("obs{i}"),
            is_error: false,
        };
        let mut h = vec![Msg::System("S".into()), Msg::User("U".into())];
        for i in 1..=4 {
            h.push(asst(i));
            h.push(tool(i));
            h.push(tool(i + 100));
        }
        h.push(Msg::User("CONTINUE".into()));
        h.push(asst(5));
        h.push(tool(5));
        let names = |v: &[Msg]| -> Vec<String> {
            v.iter()
                .map(|m| match m {
                    Msg::System(_) => "S".into(),
                    Msg::User(t) => t.clone(),
                    Msg::Picture { tick, .. } => format!("picture {tick}"),
                    Msg::Assistant(a) => format!("a{}", calls_of(a).next().unwrap().id),
                    Msg::Tool { call_id, .. } => call_id.to_string(),
                })
                .collect()
        };
        assert_eq!(
            names(&request_msgs(&h, None, None)).len(),
            h.len(),
            "absent: everything"
        );
        assert_eq!(
            names(&request_msgs(&h, None, Some(9))).len(),
            h.len(),
            "more than there are: everything"
        );
        // the last 2 rounds: round 4 and round 5 with the user message that came before it
        assert_eq!(
            names(&request_msgs(&h, None, Some(2))),
            ["S", "U", "ac4", "c4", "c104", "CONTINUE", "ac5", "c5"]
        );
        assert_eq!(
            names(&request_msgs(&h, None, Some(1))),
            ["S", "U", "CONTINUE", "ac5", "c5"]
        );
        // for every N, every tool result in the request has its call before it
        for k in 1..=6 {
            let r = request_msgs(&h, None, Some(k));
            let mut calls: Vec<String> = vec![];
            for m in &r {
                match m {
                    Msg::Assistant(a) => calls.extend(calls_of(a).map(|c| c.id.to_string())),
                    Msg::Tool { call_id, .. } => assert!(
                        calls.contains(&call_id.to_string()),
                        "k={k}: {call_id} orphaned"
                    ),
                    _ => {}
                }
            }
            assert_eq!(
                r.iter().filter(|m| matches!(m, Msg::Assistant(_))).count(),
                k.min(5)
            );
        }
        // a pending nudge after the last reply stays; the full history is not changed
        let mut h2 = h[..4].to_vec();
        h2.push(Msg::User("NUDGE".into()));
        assert_eq!(
            names(&request_msgs(&h2, None, Some(1))),
            ["S", "U", "ac1", "c1", "NUDGE"]
        );
        assert_eq!(h.len(), 17);
        // with every_turn the told text goes on the last message of the trimmed request
        let r = request_msgs(&h, Some("TOLD"), Some(1));
        assert!(matches!(r.last(), Some(Msg::Tool { text, .. }) if text == "obs5\n\nTOLD"));
    }

    #[test]
    fn why_is_taken_out_of_step_calls_only_and_asked_for_only_when_on() {
        let mut m = turn(vec![
            call(
                "a",
                "step",
                json!({"action": "hold right 5", "why": "to reach the gap"}),
            ),
            call("b", "step", json!({"action": "wait 1", "why": null})),
            call("c", "step", json!({"action": "wait 2"})),
            call("d", "look", json!({"why": "x"})),
        ]);
        assert_eq!(
            take_why(&mut m),
            [Some("to reach the gap".to_string()), None, None, None]
        );
        let args: Vec<Value> = calls_of(&m)
            .map(|c| Value::Object(c.function.arguments.clone()))
            .collect();
        assert_eq!(
            args,
            [
                json!({"action": "hold right 5"}),
                json!({"action": "wait 1"}),
                json!({"action": "wait 2"}),
                json!({"why": "x"})
            ],
            "only step calls are touched"
        );
        assert_eq!(with_why_sentence("SYS".into(), false), "SYS");
        assert!(
            with_why_sentence("SYS".into(), true).starts_with("SYS ")
                && with_why_sentence("SYS".into(), true).contains("`why`")
        );
        let mut specs = vec![
            step_spec(),
            ToolDefinition {
                name: ToolName::new("look").unwrap(),
                ..step_spec()
            },
        ];
        add_why_field(&mut specs);
        assert_eq!(specs[0].parameters["properties"]["why"]["type"], "string");
        assert_eq!(
            specs[0].parameters["required"],
            json!(["action"]),
            "why stays optional"
        );
        assert!(specs[1].parameters["properties"].get("why").is_none());
    }

    #[test]
    fn policy_404_is_classified() {
        let e = |b: &str| {
            anyhow::Error::new(LlmError::Status {
                status: 404,
                body: b.into(),
            })
        };
        assert_eq!(
            policy_blocked(&e(
                "0 endpoints ... guardrail restrictions and data policy ... ZDR violation"
            )),
            Some("ZDR")
        );
        assert_eq!(
            policy_blocked(&e(
                "guardrail restrictions and data policy: Free model training violation"
            )),
            Some("training")
        );
        assert_eq!(policy_blocked(&e("not found")), None);
    }

    #[test]
    fn openrouter_model_choice() {
        let list: Value =
            serde_json::from_str(include_str!("../tests/fixtures/llm/models.json")).unwrap();
        assert_eq!(openrouter_model(None, false, &list).unwrap(), "b/big:free");
        assert_eq!(
            openrouter_model(Some("a/small:free"), false, &list).unwrap(),
            "a/small:free"
        );
        assert!(openrouter_model(Some("c/notools:free"), false, &list).is_err());
        assert!(openrouter_model(Some("d/paid"), false, &list).is_err());
        assert_eq!(
            openrouter_model(Some("d/paid"), true, &list).unwrap(),
            "d/paid"
        );
        assert_eq!(
            openrouter_model(Some("deepseek/deepseek-chat"), true, &list).unwrap(),
            "deepseek/deepseek-chat"
        );
        let (first, rest) = resolve_openrouter(None, false, &list).unwrap();
        assert_eq!(
            (first.as_str(), rest),
            ("b/big:free", vec!["a/small:free".to_string()])
        );
    }
}
