//! `gruesight mcp`: the player tools of one run as a stdio MCP server. stdout is the protocol channel.

use crate::player::{BindArgs, Pinned};
use crate::surface;
use anyhow::{Context, Result};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CancelledNotificationParam,
    ContentBlock, ErrorData, ListToolsResult, MetaObject, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{NotificationContext, RequestContext, RoleServer};
use rmcp::{ServerHandler, ServiceExt};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(clap::Args)]
pub struct McpArgs {
    #[command(flatten)]
    pub bind: BindArgs,
    /// Recorded only (surface.json): the model id the launcher gave the client.
    #[arg(long)]
    pub client_model: Option<String>,
    /// Recorded only (surface.json): the client's full flag set, as the launcher passes it.
    #[arg(long)]
    pub client_flags: Option<String>,
    /// Recorded only (surface.json): the output of `gruesight prompt --json`.
    #[arg(long)]
    pub prompt_json: Option<PathBuf>,
}

struct Meta {
    run: PathBuf,
    role: String,
    model: Option<String>,
    flags: Option<String>,
    prompt: Option<serde_json::Value>,
    binding: serde_json::Value,
}

/// The third field is true once surface.json has been attempted. It is written lazily by whichever comes first: `initialized` (legacy
/// lifecycle) or the first tool call (stateless lifecycle, which never sends `initialized`). Never blocks on an event that may not come.
struct Server(Arc<Pinned>, Arc<Meta>, tokio::sync::Mutex<bool>);

/// The session of this MCP server's calls: the client is observed, the model only what the launcher declared.
fn open_session(p: &Pinned, m: &Meta, client: &serde_json::Value, help: Option<String>) {
    let mut texts = vec![
        ("instructions", p.instructions()),
        ("tools", crate::player::tools_text(&p.tools())),
    ];
    texts.extend(help.map(|h| ("help", h)));
    if let Some(prompt) = &m.prompt {
        texts.extend(
            ["system", "user"]
                .into_iter()
                .filter_map(|k| Some((k, prompt[k].as_str()?.to_owned()))),
        );
    }
    let name = client["name"].as_str();
    let who = crate::record::Who {
        // any program can speak MCP: only a declared model makes the player one
        kind: if m.model.is_some() {
            crate::record::Kind::Model
        } else {
            crate::record::Kind::Unknown
        },
        driver: "mcp",
        client: name.map(|n| crate::record::Client {
            name: n.into(),
            version: client["version"].as_str().map(str::to_owned),
        }),
        model: m.model.as_ref().map(|asked| crate::record::Model {
            asked: asked.clone(),
            ..Default::default()
        }),
        source: if m.model.is_some() {
            "declared"
        } else {
            "unknown"
        },
        texts,
        game: p.game(),
        limits: Some(serde_json::json!({"binding": m.binding})),
        ..Default::default()
    };
    p.set_session(crate::record::open(&m.run, &who));
}

/// Write <run>/cycle/surface.json for this client; `help` does not advance the game.
fn write_surface(p: &Pinned, m: &Meta, client: serde_json::Value) -> Result<String> {
    let tools = p.tools();
    let mut help = String::new();
    if tools.iter().any(|t| t.name == "help") {
        // a model's own call could hold the connector for a moment: retry the busy refusal
        let mut h = p.call("help", &serde_json::json!({}));
        for _ in 0..20 {
            if !h.is_error || h.envelope["error"]["code"] != "step_busy" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            h = p.call("help", &serde_json::json!({}));
        }
        anyhow::ensure!(!h.is_error, "help failed: {}", h.text);
        help = h.text.into_string();
    }
    let instructions = p.instructions();
    let s = surface::Surface {
        tools: &tools,
        instructions: Some(&instructions),
        knobs: p.knobs(),
        help: &help,
        help_variants: crate::command::help_variants(&m.run),
        transport: "mcp",
        role: &m.role,
        client,
        prompt: m.prompt.as_ref(),
    };
    surface::write(&m.run, &surface::build(&s))?;
    Ok(help)
}

/// The one constructor of a protocol-level error for a tool call: its message is table text.
fn protocol_error(msg: crate::player_text::PlayerText) -> ErrorData {
    ErrorData::invalid_params(msg.into_string(), None)
}

impl Server {
    /// Write surface.json once, before the first tool call executes (its `help` takes the connector's call lock, so it must not overlap the real call).
    /// Stateless clients carry clientInfo in request `_meta`; if none is available the client is recorded as null.
    async fn ensure_surface(&self, client: Option<(String, String)>) {
        let mut done = self.2.lock().await;
        if *done {
            return;
        }
        *done = true;
        let note = client
            .is_none()
            .then_some("stateless client: no clientInfo");
        let (name, version) = client.unzip();
        let client = serde_json::json!({"name": name, "version": version, "model": self.1.model, "flags": self.1.flags, "note": note});
        let (p, m) = (self.0.clone(), self.1.clone());
        match tokio::task::spawn_blocking(move || {
            // surface first: it reads `help`, and the session records the text it got
            let written = write_surface(&p, &m, client.clone());
            open_session(
                &p,
                &m,
                &client,
                written.as_ref().ok().cloned().filter(|h| !h.is_empty()),
            );
            written
        })
        .await
        {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!("gruesight mcp: surface.json not written: {e:#}"),
            Err(e) => eprintln!("gruesight mcp: surface.json not written: {e}"),
        }
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new(
                "gruesight",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(self.0.instructions())
    }

    async fn on_initialized(&self, ctx: NotificationContext<RoleServer>) {
        let info = ctx.peer.peer_info();
        self.ensure_surface(
            info.as_ref()
                .map(|i| (i.client_info.name.clone(), i.client_info.version.clone())),
        )
        .await;
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let tools = self
            .0
            .tools()
            .into_iter()
            .map(|t| {
                Tool::new(
                    t.name,
                    t.description,
                    Arc::new(t.schema.as_object().cloned().unwrap_or_default()),
                )
            })
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn on_cancelled(
        &self,
        n: CancelledNotificationParam,
        _: NotificationContext<RoleServer>,
    ) {
        // No `.await` and no I/O: the flag is set when this task runs, and tasks run in the order stdio delivered them.
        if let Some(id) = n.request_id {
            self.0.on_cancelled(&id.to_string());
        }
    }

    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        self.ensure_surface(ctx.client_info().map(|c| (c.name, c.version)))
            .await;
        // Yield once before anything reads the connector's flags: a cancellation delivered just before this call has had its turn.
        tokio::task::yield_now().await;
        let names: Vec<&str> = self.0.tools().iter().map(|t| t.name).collect();
        if !names.contains(&&*req.name) {
            self.0.record_refused(&req.name, "unknown tool");
            return Err(protocol_error(crate::player_text::unknown_tool(
                &req.name, &names,
            )));
        }
        let p = self.0.clone();
        let args = req
            .arguments
            .map_or(serde_json::Value::Null, serde_json::Value::Object);
        let ct = ctx.ct.clone();
        // Claude Code names its own call here (measured on 2.1.358); any other client leaves it out
        let tool_use_id = ctx
            .meta
            .0
            .0
            .get("claudecode/toolUseId")
            .and_then(|v| v.as_str())
            .filter(|s| (1..=128).contains(&s.len()))
            .map(str::to_owned);
        let call = crate::connector::Req {
            id: ctx.id.to_string(),
            cancelled: Box::new(move || ct.is_cancelled()),
            tool_use_id,
        };
        let out = tokio::task::spawn_blocking(move || p.call_with(&req.name, &args, &call))
            .await
            .map_err(|e| {
                eprintln!("gruesight mcp: tool call failed: {e}");
                ErrorData::internal_error(crate::player_text::TOOL_CALL_FAILED.as_str(), None)
            })?;
        let content = vec![ContentBlock::text(out.text.into_string())];
        let mut r = if out.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        };
        let mut meta = rmcp::model::JsonObject::new();
        meta.insert("gruesight/envelope".into(), out.envelope);
        r.meta = Some(MetaObject(meta));
        Ok(r.into())
    }
}

/// The server's runtime. It must stay current-thread: the cancel notification's task and the next call's task are spawned
/// in the order stdio delivered them and run in that order, which is what lets `on_cancelled` set its flag before the next
/// call reads it. `cancel_then_next_call_is_ordered` (tests/mcp.rs) and the unit test below hold it to that.
fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// `gruesight mcp-timeouts RUN`: the client's tool timeout for this run, from the one place that computes it.
pub fn print_timeouts(run: &std::path::Path, json: bool) -> Result<()> {
    let run = run
        .canonicalize()
        .with_context(|| format!("run {}", run.display()))?;
    let (deadline, rebuild) = crate::settings::daemon_timing(&run);
    let t = crate::connector::timeouts(deadline, rebuild);
    if json {
        println!("{}", serde_json::to_string(&t)?);
    } else {
        println!("{}", t.client_tool_timeout_ms);
    }
    Ok(())
}

pub fn serve(bin: PathBuf, a: McpArgs) -> Result<()> {
    let prompt = a
        .prompt_json
        .as_ref()
        .map(|f| {
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(f).with_context(|| format!("prompt {}", f.display()))?,
            )
            .context("--prompt-json is not JSON")
        })
        .transpose()?;
    let meta = Meta {
        binding: a.bind.record_json(),
        run: a
            .bind
            .run
            .canonicalize()
            .with_context(|| format!("run {}", a.bind.run.display()))?,
        role: a.bind.role.clone(),
        model: a.client_model,
        flags: a.client_flags,
        prompt,
    };
    anyhow::ensure!(
        !crate::settings::play_settings(&a.bind.run)?.picture,
        "this run shows the player pictures (`[store] sees`), and only `gruesight play` can send them"
    );
    let p = Pinned::new(bin, a.bind)?;
    let rt = runtime()?;
    rt.block_on(async {
        anyhow::ensure!(
            tokio::runtime::Handle::current().runtime_flavor()
                == tokio::runtime::RuntimeFlavor::CurrentThread,
            "the MCP server needs a current-thread runtime"
        );
        let (p, meta) = (Arc::new(p), Arc::new(meta));
        let running = Server(p.clone(), meta.clone(), tokio::sync::Mutex::new(false))
            .serve(rmcp::transport::io::stdio())
            .await?;
        running.waiting().await?;
        crate::record::end(&meta.run, p.game(), p.session(), "client_closed", None);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_runtime_is_current_thread() {
        let rt = super::runtime().unwrap();
        assert_eq!(
            rt.block_on(async { tokio::runtime::Handle::current().runtime_flavor() }),
            tokio::runtime::RuntimeFlavor::CurrentThread
        );
    }
}
