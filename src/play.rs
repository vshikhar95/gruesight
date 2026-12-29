//! `playtrace play`: the built-in tool loop. Sends the conversation and the player tools to an LLM
//! (`llm::Client`, on the Rig library), executes its tool calls through `player::Pinned`, feeds the text back.
//! Tool calls are never retried; HTTP retries happen only inside `Client::complete`, before any tool ran.

use crate::llm::{self, Client, Endpoint, LlmError, Opts};
use crate::surface;
use crate::player::{BindArgs, Pinned, ToolOut};
use anyhow::{Context, Result, bail};
use rig_core::completion::{CompletionRequest, CompletionResponse, FinishReason, Message, ToolDefinition};
use rig_core::message::{AssistantContent, AssistantMessage, CallId, StopReason, ToolCall, ToolName, ToolResult, ToolResultContent, UserContent};
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::time::{Instant, SystemTime};

/// The prompt template this loop uses: the step/look/help wording, rendered by `playtrace prompt --template player-2`.
const TEMPLATE_ID: &str = "player-2";

#[derive(clap::Args)]
pub struct PlayArgs {
    #[command(flatten)]
    pub bind: BindArgs,
    #[arg(long, value_parser = ["openrouter", "gemini", "local", "openai-responses", "anthropic"])]
    pub provider: String,
    /// Override the provider's base URL (local defaults to http://localhost:11434/v1).
    #[arg(long)]
    pub base_url: Option<String>,
    /// Model id (openrouter: default is the free tool model with the largest context).
    #[arg(long)]
    pub model: Option<String>,
    /// Stop after this many requests.
    #[arg(long, default_value_t = 40)]
    pub max_turns: u32,
    /// Stop after this many successful act calls.
    #[arg(long, default_value_t = 10)]
    pub max_acts: u32,
    /// Stop after this many consecutive tool errors.
    #[arg(long, default_value_t = 5)]
    pub max_tool_errors: u32,
    /// Stop when the provider-reported cumulative cost exceeds this (0 = no cap; needed with --allow-paid). Checked after each request, so it can overshoot by one request.
    #[arg(long, default_value_t = 0.0)]
    pub max_cost_usd: f64,
    /// Permit a paid OpenRouter model; only `deepseek/` ids are allowed (needs --max-cost-usd > 0).
    #[arg(long)]
    pub allow_paid: bool,
    /// System prompt file (replaces the `player-1` template).
    #[arg(long)]
    pub system: Option<std::path::PathBuf>,
    /// User message (replaces the default).
    #[arg(long)]
    pub prompt: Option<String>,
}

/// One entry of the conversation. A model's turn is kept as Rig read it, so what a provider needs back (a signature on a call, its reasoning)
/// goes back as it came; the transcript gets only the visible part (`msg_json`).
#[derive(Debug, Clone)]
enum Msg {
    System(String),
    User(String),
    Assistant(AssistantMessage),
    Tool { call_id: CallId, name: ToolName, text: String, is_error: bool },
}

fn text_of(m: &AssistantMessage) -> Option<String> {
    let t: String = m.content.iter().filter_map(AssistantContent::as_text).collect();
    (!t.is_empty()).then_some(t)
}

fn calls_of(m: &AssistantMessage) -> impl Iterator<Item = &ToolCall> {
    m.content.iter().filter_map(AssistantContent::as_tool_call)
}

/// The conversation as Rig sends it: the results of one turn's calls are one message.
fn to_rig(msgs: &[Msg]) -> Vec<Message> {
    let mut out: Vec<Message> = vec![];
    let mut open = false; // the last message holds tool results of the turn before it
    for m in msgs {
        if let Msg::Tool { call_id, name, text, is_error } = m {
            let result = UserContent::ToolResult(ToolResult { call: call_id.clone(), name: name.clone(), content: vec![ToolResultContent::text(text)], is_error: *is_error });
            match out.last_mut() {
                Some(Message::User { content }) if open => content.push(result),
                _ => out.push(Message::User { content: vec![result] }),
            }
            open = true;
            continue;
        }
        open = false;
        out.push(match m {
            Msg::System(t) => Message::system(t),
            Msg::User(t) => Message::user(t),
            Msg::Assistant(a) => Message::Assistant(a.clone()),
            Msg::Tool { .. } => unreachable!("handled above"),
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

/// What the log keeps of one reply beside its content.
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    /// The provider's own figure (OpenRouter), never one estimated from a price list.
    cost_usd: Option<f64>,
}

impl Usage {
    fn of(r: &CompletionResponse) -> Usage {
        Usage { input_tokens: r.usage.input_tokens, output_tokens: r.usage.output_tokens, cost_usd: r.raw.pointer("/usage/cost").and_then(Value::as_f64) }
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
}

impl Totals {
    fn add_usage(&mut self, u: &Usage) {
        self.requests += 1;
        self.input_tokens += u.input_tokens.unwrap_or(0);
        self.output_tokens += u.output_tokens.unwrap_or(0);
        self.cost_usd += u.cost_usd.unwrap_or(0.0);
        self.cost_unknown_requests += u64::from(u.cost_usd.is_none());
    }
}

/// True when this tool result says the run is over: a step that closed it, or any call on an already closed run.
fn run_ended(envelope: &Value) -> bool {
    envelope["closed"] == true || envelope["error"]["code"] == "run_closed"
}

/// Pick the OpenRouter model from its model list: the largest-context free tool model by default.
pub fn openrouter_model(requested: Option<&str>, allow_paid: bool, list: &Value) -> Result<String> {
    let free = llm::free_tool_models(list);
    match requested {
        None => free.first().map(|m| m.id.clone()).context("OpenRouter lists no free model that supports tools"),
        Some(m) if free.iter().any(|f| f.id == m) => Ok(m.to_string()),
        Some(m) if allow_paid && m.starts_with("deepseek/") => Ok(m.to_string()),
        Some(m) => bail!("{m} is not in OpenRouter's free tool-model list; pass --allow-paid with --max-cost-usd and a deepseek/ model to use it"),
    }
}

fn endpoint(a: &PlayArgs) -> Result<Endpoint> {
    let mut ep = match a.provider.as_str() {
        "openrouter" => Endpoint::openrouter(),
        "gemini" => Endpoint::gemini(),
        "local" => Endpoint::local(a.base_url.as_deref().unwrap_or("http://localhost:11434/v1")),
        "openai-responses" => Endpoint::openai_responses(),
        _ => Endpoint::anthropic(),
    };
    if let Some(u) = &a.base_url {
        ep.base_url = u.clone();
    }
    Ok(ep)
}

/// The prompts of this session from the one renderer (`prompt::render`): the notebook line follows the tools the role has.
fn prompts(a: &PlayArgs, tools: &[ToolDefinition], knobs: &crate::player_text::Knobs) -> Result<(String, String)> {
    let has = |n: &str| tools.iter().any(|t| t.name == n);
    let args = crate::prompt::PromptArgs { role: a.bind.role.clone(), transport: "api".into(), acts: knobs.step_budget.and_then(|b| u32::try_from(b).ok()).unwrap_or(a.max_acts), budget_shown: Some(knobs.budget_shown.clone()), run: None, continuing: false, template: Some(TEMPLATE_ID.into()), notebook_read: has("notes"), notebook_write: has("notes") && has("note"), reflect: false, json: false, part: None };
    let r = crate::prompt::render(&args)?;
    let system = match &a.system {
        Some(f) => std::fs::read_to_string(f).with_context(|| format!("--system {}", f.display()))?,
        None => r.system,
    };
    Ok((with_start_sentence(system, knobs), a.prompt.clone().unwrap_or(r.user)))
}

/// `budget_shown = start`: the sentence the MCP server's instructions carry (`Knobs::instructions_budget`, the one source) follows
/// the system prompt, so a player on the API transport reads what a player on MCP reads. Any other setting adds nothing.
fn with_start_sentence(system: String, knobs: &crate::player_text::Knobs) -> String {
    format!("{system}{}", knobs.instructions_budget().as_deref().unwrap_or_default())
}

/// `why = true`: the sentence that asks the player for the reason, after the system prompt (like the start sentence).
fn with_why_sentence(system: String, why: bool) -> String {
    if why { format!("{system} Give the reason for each step in its `why` field.") } else { system }
}

/// `why = true`: the `step` schema this loop sends gets an optional string `why` (`Pinned` never sees it, `take_why` takes it out first).
fn add_why_field(specs: &mut [ToolDefinition]) {
    for t in specs.iter_mut().filter(|t| t.name == "step") {
        t.parameters["properties"]["why"] = json!({"type": "string", "description": "one line: why this action"});
    }
}

/// `why = true`: takes the `why` out of each `step` call of a turn (the pinned tool and the history never get it) and returns one entry per
/// call (`None` where it had none, or a null: a missing `why` is not an error).
fn take_why(m: &mut AssistantMessage) -> Vec<Option<String>> {
    m.content
        .iter_mut()
        .filter_map(|c| match c {
            AssistantContent::ToolCall(c) => Some(if c.function.name == "step" { c.function.arguments.remove("why").and_then(|w| w.as_str().map(String::from)) } else { None }),
            _ => None,
        })
        .collect()
}

/// The told lines of a `help` result (`hint: told: <text>` lines, already filtered by the run's view), one per line. Empty when the run has none.
fn told_from_help(help: &str) -> String {
    let tag = format!("hint: {}", crate::facts::TOLD);
    help.lines().filter_map(|l| l.strip_prefix(&tag)).collect::<Vec<_>>().join("\n")
}

/// `told_placement = system`: the told lines follow the system prompt (and so are in `surface.json` and `system_sha256`).
fn with_told(system: String, placement: &str, told: &str) -> String {
    if placement == "system" && !told.is_empty() { format!("{system}\n\n{told}") } else { system }
}

/// The messages of one request, built from the history: with `keep` (`history_steps`) the system prompt, the first user message and only the
/// last `keep` rounds (an assistant message with the tool results after it, and any user message sent just before it), so a tool result is
/// never left without its call; with `told` (`told_placement = every_turn`) the text is appended to a COPY of the last message, so it is
/// never in the history or the transcript.
fn request_msgs(msgs: &[Msg], told: Option<&str>, keep: Option<usize>) -> Vec<Msg> {
    let mut out = msgs.to_vec();
    if let Some(k) = keep {
        let firsts: Vec<usize> = (2..out.len()).filter(|&i| matches!(out[i], Msg::Assistant(_))).collect();
        if let Some(&at) = firsts.len().checked_sub(k).and_then(|n| firsts.get(n)) {
            let mut from = at;
            while from > 2 && matches!(out[from - 1], Msg::User(_)) {
                from -= 1;
            }
            out.drain(2..from);
        }
    }
    if let Some(t) = told.filter(|t| !t.is_empty()) {
        match out.last_mut() {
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
        Msg::Assistant(a) => json!({"role": "assistant", "text": text_of(a), "calls": calls_of(a).map(|c| json!({"id": c.id.wire(), "name": c.function.name.as_str(), "args": c.function.invalid_arguments.as_ref().map_or_else(|| Value::Object(c.function.arguments.clone()), |raw| json!({"invalid_json": raw}))})).collect::<Vec<_>>()}),
        Msg::Tool { call_id, name, text, is_error } => json!({"role": "tool", "call_id": call_id.wire(), "name": name.as_str(), "text": text, "is_error": is_error}),
    }
}

fn append(f: &mut std::fs::File, v: &Value) -> Result<()> {
    writeln!(f, "{v}")?;
    Ok(())
}

fn exec(pinned: &Pinned, c: &ToolCall) -> ToolOut {
    let name = c.function.name.as_str();
    match &c.function.invalid_arguments {
        None => pinned.call(name, &Value::Object(c.function.arguments.clone())),
        Some(_) => {
            let t = pinned.tick().ok();
            let ts = t.map_or("?".into(), |t| t.to_string());
            ToolOut {
                text: crate::player_text::three_lines("usage", &crate::player_text::fill(crate::player_text::BAD_JSON, &[("tool", name)]), &crate::player_text::fill(crate::player_text::NOTHING_RAN, &[("tick", &ts)]), crate::player_text::BAD_JSON_FIX),
                is_error: true,
                envelope: json!({"tool": name, "ok": false, "ran": 0, "of": 0, "tick_before": t, "tick_after": t, "closed": false, "error": {"code": "usage"}}),
            }
        }
    }
}

/// OpenRouter's 404 when the account's guardrails/ZDR/training settings leave a model no endpoint.
fn policy_blocked(e: &anyhow::Error) -> Option<&'static str> {
    match e.downcast_ref::<LlmError>() {
        Some(LlmError::Status { status: 404, body }) if body.contains("guardrail restrictions and data policy") => {
            Some(if body.contains("ZDR") { "ZDR" } else if body.contains("training") { "training" } else { "policy" })
        }
        _ => None,
    }
}

struct Session<'a> {
    a: &'a PlayArgs,
    pinned: &'a Pinned,
    client: &'a Client,
    model: String,
    /// Free tool models to fall back to (in order) when the account's data policy blocks the current one.
    queue: Vec<String>,
    skipped: Vec<(String, &'static str)>,
    /// The run: its `[data_policy]` decides, per model in use, whether the model's output is written.
    run_dir: std::path::PathBuf,
    provider: String,
    exhausted: bool,
    specs: &'a [ToolDefinition],
    model_reported: Option<String>,
    totals: Totals,
    /// `[store] continue_until_budget` and `max_resumes` of the run config; `resumes` counts the nudges sent.
    cont: bool,
    max_resumes: u64,
    resumes: u64,
    /// `[store] told_placement = every_turn`: the told text each request carries on a copy of its last message.
    told_every_turn: Option<String>,
    /// `[store] why`: take the `why` out of each `step` call.
    why: bool,
    /// `[store] history_steps`: the rounds each request carries.
    history_steps: Option<usize>,
}

/// Resume a player that stopped (no tool call after acting) while steps are left in the budget: only with a budget,
/// the setting on, and fewer than `max` resumes so far. The budget closing the run (`run_closed`) is what ends it.
fn should_resume(cont: bool, acts: u64, budget: Option<u64>, resumes: u64, max: u64) -> bool {
    cont && resumes < max && budget.is_some_and(|b| acts < b)
}

/// `playtrace resume-prompt RUN --resumes N`: the same rule for a player launched from outside (players/codex/run-child.sh), read from the
/// store and the run's config copy. Prints the `CONTINUE` text when the player should be resumed, else nothing. Works while the daemon holds the run.
pub fn print_resume_prompt(run: &Path, resumes: u64) -> Result<()> {
    let (conn, id) = crate::workspace::open_by_arg(&run.to_string_lossy())?;
    let r = crate::store::runs::read_run(&conn, &id)?.with_context(|| format!("no such run {id}"))?;
    let (cont, max) = crate::settings::resume_settings(run)?;
    let acts = r.head_seq.saturating_sub(r.fork_seq);
    if !r.closed && acts > 0 && should_resume(cont, acts, r.step_budget, resumes, max) {
        let left = r.step_budget.unwrap_or(0) - acts;
        println!("{}", crate::player_text::fill(crate::player_text::CONTINUE, &[("left", &left.to_string())]).as_str());
    }
    Ok(())
}

fn run_loop(s: &mut Session, system: String, user: String, log: &mut std::fs::File, tr: &mut std::fs::File) -> Result<String> {
    let mut msgs = vec![Msg::System(system), Msg::User(user)];
    for m in &msgs {
        append(tr, &msg_json(m))?;
    }
    let (mut nudges, mut consecutive) = (0, 0u32);
    for turn in 1..=s.a.max_turns {
        let t0 = Instant::now();
        let (reply, retries) = loop {
            let mut req = CompletionRequest::new("").tools(s.specs.iter().cloned());
            req.chat_history = to_rig(&request_msgs(&msgs, s.told_every_turn.as_deref(), s.history_steps)).into_iter().map(Into::into).collect();
            match s.client.complete(&s.model, req) {
                Ok(r) => break r,
                Err(e) if s.totals.requests == 0 && policy_blocked(&e).is_some() => {
                    let why = policy_blocked(&e).unwrap_or("policy");
                    append(log, &json!({"event": "model_skipped", "model": s.model, "reason": why}))?;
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
        let finish = reply.finish_reason().map(finish_name);
        // `error`: the provider says the turn failed (a refusal): there is nothing in it to run
        let mut turn_msg = reply.head();
        turn_msg.content = if reply.error.is_some() { vec![] } else { reply.choice };
        if s.client.endpoint.provider == llm::Provider::OpenAiChat {
            // these servers do not need a model's reasoning back, and it would fill the context; the other wire formats sign it and want it
            turn_msg.content.retain(|c| !matches!(c, AssistantContent::Reasoning(_)));
        }
        if calls_of(&turn_msg).next().is_some() {
            turn_msg.stop = Some(StopReason::ToolUse); // its calls are answered below, however the reply ended
        }
        // the producer checks the policy of the model that actually answered (a fallback changes it)
        let store = crate::settings::may_store(&s.run_dir, Some(&s.model))?;
        if store {
            append(tr, &msg_json(&Msg::Assistant(turn_msg.clone())))?; // the transcript keeps `why`; hidden reasoning never gets there
        }
        // the history the next request carries never has it
        let whys = if s.why { take_why(&mut turn_msg) } else { vec![None; calls_of(&turn_msg).count()] };
        let calls: Vec<ToolCall> = calls_of(&turn_msg).cloned().collect();
        if !calls.is_empty() || text_of(&turn_msg).is_some() {
            msgs.push(Msg::Assistant(turn_msg)); // a turn that says nothing cannot be sent back
        }

        let mut logged = vec![];
        let mut stop = None;
        for (c, why) in calls.iter().zip(whys) {
            let out = exec(s.pinned, c);
            let ended = run_ended(&out.envelope);
            let mut entry = json!({"id": c.id.wire(), "name": c.function.name.as_str(), "is_error": out.is_error, "envelope": out.envelope});
            if let (Some(w), true) = (why, store) {
                entry["why"] = json!(w); // model output: written only where the data policy allows storing it
            }
            logged.push(entry);
            let m = Msg::Tool { call_id: c.id.clone(), name: c.function.name.clone(), text: out.text.into_string(), is_error: out.is_error };
            append(tr, &msg_json(&m))?;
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
            if ended {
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
        let mut entry = json!({"turn": turn, "t_wall": humantime::format_rfc3339_millis(SystemTime::now()).to_string(), "model_requested": s.model, "model": model, "usage": {"input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens}, "cost_usd": usage.cost_usd,
                "finish": finish, "latency_ms": latency_ms, "retries": retries, "calls": logged});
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
        if s.a.max_cost_usd > 0.0 && s.totals.cost_usd > s.a.max_cost_usd {
            return Ok("max_cost".into());
        }
        if calls.is_empty() {
            // A reply with no tool call after the model has acted is its closing sentence, unless the run asks to continue.
            let budget = s.pinned.knobs().step_budget;
            if s.totals.acts > 0 && should_resume(s.cont, s.totals.acts, budget, s.resumes, s.max_resumes) {
                s.resumes += 1;
                let left = budget.unwrap_or(0) - s.totals.acts;
                let m = Msg::User(crate::player_text::fill(crate::player_text::CONTINUE, &[("left", &left.to_string())]).as_str().into());
                append(tr, &msg_json(&m))?;
                msgs.push(m);
                continue;
            }
            if s.totals.acts > 0 || nudges >= 2 {
                return Ok(if s.totals.acts > 0 { "model_done" } else { "no_tool_calls" }.into());
            }
            nudges += 1;
            let m = Msg::User(crate::player_text::NUDGE.into());
            append(tr, &msg_json(&m))?;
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
    if a.provider == "openrouter" {
        if let Some(m) = a.model.as_deref()
            && !m.ends_with(":free")
            && !a.allow_paid
        {
            bail!("{m} is not a `:free` model; pass --allow-paid with --max-cost-usd to use it");
        }
        if let Some(m) = a.model.as_deref()
            && a.allow_paid
            && !m.starts_with("deepseek/")
        {
            bail!("--allow-paid only permits deepseek/ models; {m} is refused");
        }
        if a.allow_paid && a.max_cost_usd <= 0.0 {
            bail!("--allow-paid needs --max-cost-usd > 0");
        }
    }
    let mut ep = endpoint(&a)?;
    let set = |n: &str| std::env::var_os(n).is_some_and(|v| !v.is_empty());
    if let Some(name) = ep.key_env.clone()
        && !set(&name)
    {
        // The owner's .env spells the Gemini key GEMINT_API_KEY; accept it as a fallback (read by name only).
        if a.provider == "gemini" && set("GEMINT_API_KEY") {
            ep.key_env = Some("GEMINT_API_KEY".into());
        } else if a.provider == "gemini" {
            eprintln!("error: neither GEMINI_API_KEY nor GEMINT_API_KEY is set; export one and run again");
            std::process::exit(2);
        } else {
            eprintln!("error: {name} is not set; export it and run again");
            std::process::exit(2);
        }
    }
    let mut list = None;
    let (model, queue) = if a.provider == "openrouter" {
        if a.model.is_some() && a.allow_paid {
            (a.model.clone().unwrap(), vec![])
        } else {
            let l = llm::fetch_openrouter_models(&ep.base_url).context("fetching the OpenRouter model list")?;
            let r = resolve_openrouter(a.model.as_deref(), a.allow_paid, &l)?;
            list = Some(l);
            r
        }
    } else {
        (a.model.clone().context("--model is required for this provider")?, vec![])
    };

    let pinned = Pinned::new(std::env::current_exe()?, clone_bind(&a.bind))?.with_transport("api");
    let mut specs = pinned.tools().into_iter().map(|t| Ok(ToolDefinition { name: ToolName::new(t.name)?, description: t.description, parameters: t.schema, annotations: Default::default() })).collect::<Result<Vec<_>>>()?;
    let (system, user) = prompts(&a, &specs, pinned.knobs())?;
    let run_dir = a.bind.run.canonicalize()?;
    let ps = crate::settings::play_settings(&run_dir)?;
    let (told_placement, why, history_steps) = (ps.told_placement, ps.why, ps.history_steps);
    let told = if told_placement == "help" || !specs.iter().any(|t| t.name == "help") {
        String::new()
    } else {
        let h = pinned.call("help", &json!({}));
        anyhow::ensure!(!h.is_error, "help failed: {}", h.text);
        told_from_help(&h.text.into_string())
    };
    let system = with_told(with_why_sentence(system, why), &told_placement, &told);
    if why {
        add_why_field(&mut specs);
    }
    if let Err(e) = write_surface(&pinned, &a, &model, &specs, &system, &user) {
        eprintln!("playtrace play: surface.json not written: {e:#}");
    }
    let dir = a.bind.run.canonicalize()?.join("play");
    std::fs::create_dir_all(&dir)?;
    let open = |n: &str| std::fs::OpenOptions::new().create(true).append(true).open(dir.join(n));
    let (mut log, mut tr) = (open("log.jsonl")?, open("transcript.jsonl")?);

    let entry = list.as_ref().and_then(|l| l.get("data")?.as_array()?.iter().find(|m| m["id"] == model.as_str()).cloned());
    resolve_policy(&run_dir, &a.provider, &model, entry.as_ref())?; // fails early on a bad run config
    let from_tick = pinned.tick()?;
    let started = now();
    let (system_sha, user_sha) = (crate::notebook::sha_hex(system.as_bytes()), crate::notebook::sha_hex(user.as_bytes()));
    let (cont, max_resumes) = crate::settings::resume_settings(&run_dir)?;
    let client = Client::new(ep, Opts::default())?;
    let mut s = Session { a: &a, pinned: &pinned, client: &client, model: model.clone(), queue, skipped: vec![], run_dir, provider: a.provider.clone(), exhausted: false, specs: &specs, model_reported: None, totals: Totals::default(), cont, max_resumes, resumes: 0, told_every_turn: (told_placement == "every_turn").then_some(told.clone()), why, history_steps };
    let res = run_loop(&mut s, system, user, &mut log, &mut tr);
    let stop_reason = match &res {
        Ok(r) => r.clone(),
        Err(e) => format!("error: {e:#}"),
    };
    let end_tick = pinned.tick().ok();
    let t = &s.totals;
    let seg = json!({
        "from_tick": from_tick, "provider": a.provider, "base_url": client.endpoint.base_url, "model_requested": a.model, "model_used": s.model, "models_skipped": s.skipped.iter().map(|(m, r)| json!({"model": m, "reason": r})).collect::<Vec<_>>(), "model_reported": s.model_reported, "data_policy": resolve_policy(&s.run_dir, &s.provider, &s.model, entry.as_ref())?.json(), "provider_facts": provider_facts(&a.provider, &client.endpoint.base_url, &s.model),
        "max_turns": a.max_turns, "max_acts": a.max_acts, "max_tool_errors": a.max_tool_errors, "max_cost_usd": a.max_cost_usd, "allow_paid": a.allow_paid,
        "tools": specs.iter().map(|t| &t.name).collect::<Vec<_>>(), "template_id": TEMPLATE_ID, "system_sha256": system_sha, "user_sha256": user_sha,
        "started": started, "ended": now(), "stop_reason": stop_reason, "resumes": s.resumes, "told_placement": told_placement, "why": why, "history_steps": history_steps, "to_tick": end_tick,
        "totals": {"requests": t.requests, "acts": t.acts, "tool_errors": t.tool_errors, "input_tokens": t.input_tokens, "output_tokens": t.output_tokens, "cost_usd": t.cost_usd, "cost_unknown_requests": t.cost_unknown_requests},
    });
    write_config(&dir, seg)?;
    crate::turns::ingest_own(&s.run_dir);
    println!(
        "play: model {}; {} acts, {} requests, {} tokens in / {} out, cost ${:.4} ({} requests with no reported cost); stop: {stop_reason}; tick {from_tick} -> {}",
        s.model_reported.as_deref().unwrap_or(&s.model),
        t.acts,
        t.requests,
        t.input_tokens,
        t.output_tokens,
        t.cost_usd,
        t.cost_unknown_requests,
        end_tick.map_or("?".into(), |t| t.to_string())
    );
    if s.exhausted {
        let n = |r: &str| s.skipped.iter().filter(|(_, x)| *x == r).count();
        eprintln!(
            "error: no free tool model is available under this account's data policy ({} tried: ZDR {}, training {}); use --allow-paid with a deepseek/ model",
            s.skipped.len(),
            n("ZDR"),
            n("training")
        );
        std::process::exit(2);
    }
    res.map(|_| ())
}

/// The policy for `model`: the run config's `[data_policy]` entry (`derived: "config"`), else the defaults.
fn resolve_policy(run: &std::path::Path, provider: &str, model: &str, entry: Option<&Value>) -> Result<DataPolicy> {
    Ok(match crate::settings::data_policy_of(run, model)? {
        Some(p) => DataPolicy { view: p.view, store: p.store, train: p.train, derived: "config" },
        None => DataPolicy::default_for(provider, model, entry),
    })
}

/// What may be done with a model's VISIBLE output (assistant text and tool calls); hidden reasoning is never kept.
pub struct DataPolicy {
    pub view: bool,
    pub store: bool,
    pub train: bool,
    /// "default-closed" | "default-open" | "config"
    pub derived: &'static str,
}

impl DataPolicy {
    /// Defaults until the core's config loader supplies a policy: view and store on, train off.
    /// `derived` is "default-open" for open-weights models (OpenRouter entry has a non-empty `hugging_face_id`).
    /// `train` stays false in both: the model's licence is not checked here; a config may set it later.
    pub fn default_for(_provider: &str, _model: &str, openrouter_entry: Option<&Value>) -> DataPolicy {
        let open = openrouter_entry.and_then(|e| e.get("hugging_face_id")).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        DataPolicy { view: true, store: true, train: false, derived: if open { "default-open" } else { "default-closed" } }
    }

    fn json(&self) -> Value {
        json!({"view": self.view, "store": self.store, "train": self.train, "derived": self.derived})
    }
}

/// Best-effort data-policy record: OpenRouter's per-endpoint fields for the model; a note for other providers.
fn provider_facts(provider: &str, base_url: &str, model: &str) -> Value {
    if provider != "openrouter" {
        return json!({"provider": provider, "class": null, "note": "not reported"});
    }
    let fetched = llm::http_agent(std::time::Duration::from_secs(30))
        .get(&format!("{}/models/{model}/endpoints", base_url.trim_end_matches('/')))
        .call()
        .map_err(|e| e.to_string())
        .and_then(|mut r| r.body_mut().read_json::<Value>().map_err(|e| e.to_string()));
    match fetched {
        Ok(v) => data_policy_from(&v),
        Err(e) => json!({"provider": "openrouter", "error": e}),
    }
}

/// Keep each endpoint's identity plus every field that looks like a data-policy flag, verbatim.
pub fn data_policy_from(v: &Value) -> Value {
    let keep = |k: &str| {
        let k = k.to_lowercase();
        ["provider_name", "name", "tag", "policy", "training", "retention", "zdr", "data"].iter().any(|w| k.contains(w))
    };
    let eps: Vec<Value> = v
        .pointer("/data/endpoints")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|o| Value::Object(o.iter().filter(|(k, _)| keep(k)).map(|(k, x)| (k.clone(), x.clone())).collect()))
        .collect();
    json!({"provider": "openrouter", "endpoints": eps})
}

/// The model to start with, and the free models to fall back to when none was requested.
fn resolve_openrouter(requested: Option<&str>, allow_paid: bool, list: &Value) -> Result<(String, Vec<String>)> {
    let first = openrouter_model(requested, allow_paid, list)?;
    let rest = if requested.is_none() { llm::free_tool_models(list).into_iter().map(|m| m.id).filter(|id| *id != first).collect() } else { vec![] };
    Ok((first, rest))
}

fn write_config(dir: &Path, seg: Value) -> Result<()> {
    let path = dir.join("config.json");
    let mut segments = match std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        Some(v) => v.get("segments").and_then(|s| s.as_array().cloned()).unwrap_or_default(),
        None => vec![],
    };
    segments.push(seg);
    std::fs::write(&path, serde_json::to_string_pretty(&json!({"segments": segments}))?)?;
    Ok(())
}

/// `<run>/cycle/surface.json` for this API session; the isolation check compares the tool names in the request with the role's list.
fn write_surface(pinned: &Pinned, a: &PlayArgs, model: &str, specs: &[ToolDefinition], system: &str, user: &str) -> Result<()> {
    let tools = pinned.tools();
    let mut help = String::new();
    if tools.iter().any(|t| t.name == "help") {
        let h = pinned.call("help", &json!({}));
        anyhow::ensure!(!h.is_error, "help failed: {}", h.text);
        help = h.text.into_string();
    }
    let template = if a.system.is_some() { "custom" } else { TEMPLATE_ID };
    let prompt = json!({"template_id": template, "system": system, "user": user});
    let client = json!({"name": "playtrace-play", "version": env!("CARGO_PKG_VERSION"), "model": model, "provider": a.provider});
    let s = surface::Surface { tools: &tools, instructions: None, knobs: pinned.knobs(), help: &help, help_variants: crate::command::help_variants(&a.bind.run), transport: "api", role: &a.bind.role, client, prompt: Some(&prompt) };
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
    Ok(())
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
        serde_json::from_value(json!({"id": CallId::from_wire(id), "function": {"name": name, "arguments": args}})).unwrap()
    }

    fn turn(calls: Vec<ToolCall>) -> AssistantMessage {
        AssistantMessage::new(calls.into_iter().map(AssistantContent::ToolCall).collect())
    }

    fn step_spec() -> ToolDefinition {
        ToolDefinition { name: ToolName::new("step").unwrap(), description: "Advance the game.".into(), parameters: json!({"type": "object", "properties": {"action": {"type": "string"}, "note": {"type": "string"}}, "required": ["action"], "additionalProperties": false}), annotations: Default::default() }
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
        for (provider, reply, signed) in [(Provider::OpenAiChat, chat, ""), (Provider::OpenAiResponses, responses, ""), (Provider::Anthropic, anthropic, "SIG"), (Provider::Gemini, gemini, "U0lH")] {
            let (base, seen) = mock(vec![http("200 OK", "", reply), http("200 OK", "", reply)]);
            let client = Client::new(Endpoint { provider, ..Endpoint::local(&base) }, fast()).unwrap();
            let ask = |msgs: &[Msg]| {
                let mut req = CompletionRequest::new("").tools([step_spec()]);
                req.chat_history = to_rig(msgs).into_iter().map(Into::into).collect();
                client.complete("m", req).unwrap_or_else(|e| panic!("{provider:?}: {e}")).0
            };
            let mut msgs = vec![Msg::System("SYSTEM \"text\"\nline 2".into()), Msg::User("Play.".into())];
            let r = ask(&msgs);
            assert_eq!((r.origin.response_model.as_deref(), r.usage.input_tokens, r.usage.output_tokens), (Some("m-real"), Some(12), Some(3)), "{provider:?}");
            assert_eq!(Usage::of(&r).cost_usd, (provider == Provider::OpenAiChat).then_some(0.5), "only a reported cost counts");
            let mut m = r.head();
            m.content = r.choice.clone();
            let c = calls_of(&m).next().unwrap().clone();
            assert_eq!((text_of(&m).as_deref(), c.function.name.as_str(), Value::Object(c.function.arguments.clone())), (Some("Going."), "step", json!({"action": "right"})), "{provider:?}");
            let line = msg_json(&Msg::Assistant(m.clone())).to_string();
            assert!(line.contains("Going.") && !line.contains("SECRET") && !line.contains("SIG") && !line.contains("U0lH"), "the transcript has the visible part only: {line}");
            msgs.push(Msg::Assistant(m));
            msgs.push(Msg::Tool { call_id: c.id.clone(), name: c.function.name.clone(), text: "tick 5".into(), is_error: false });
            ask(&msgs);

            let seen = seen.lock().unwrap();
            let sent = seen[0].to_string();
            for part in [json!("SYSTEM \"text\"\nline 2"), json!("Play."), json!("Advance the game."), step_spec().parameters["properties"].clone(), json!({"required": ["action"]})["required"].clone()] {
                assert!(sent.contains(&part.to_string()), "{provider:?} lacks {part}: {sent}");
            }
            assert!(!sent.contains("\"strict\":true"), "{provider:?}: {sent}");
            let again = seen[1].to_string();
            assert!(again.contains("tick 5") && again.contains(signed) && again.contains("right"), "{provider:?}: {again}");
        }
    }

    #[test]
    fn unknown_cost_requests_are_counted() {
        let mut t = Totals::default();
        t.add_usage(&Usage { input_tokens: Some(5), output_tokens: Some(1), cost_usd: Some(0.25) });
        t.add_usage(&Usage { input_tokens: Some(5), output_tokens: None, cost_usd: None });
        t.add_usage(&Usage { cost_usd: Some(0.0), input_tokens: None, output_tokens: None });
        assert_eq!((t.requests, t.cost_unknown_requests, t.cost_usd, t.input_tokens), (3, 1, 0.25, 10));
    }

    #[test]
    fn a_closed_envelope_or_a_run_closed_error_ends_the_run() {
        assert!(run_ended(&crate::player::envelope("step", true, 3, 3, Some(1), Some(4), true, None)));
        assert!(run_ended(&crate::player::envelope("step", false, 0, 0, Some(4), Some(4), false, Some("run_closed"))));
        assert!(!run_ended(&crate::player::envelope("step", false, 0, 0, None, None, false, Some("usage"))));
        assert!(!run_ended(&crate::player::envelope("look", true, 0, 0, Some(1), Some(1), false, None)));
    }

    /// `budget_shown = start` puts the MCP instructions' sentence after the system prompt; `hidden` and `every_step` add nothing.
    #[test]
    fn the_start_sentence_follows_the_setting() {
        let mut k = crate::player_text::Knobs { step_budget: Some(7), ..Default::default() };
        for (mode, want) in [("hidden", ""), ("every_step", ""), ("start", " You have 7 steps; the run ends after the last one.")] {
            k.budget_shown = mode.into();
            assert_eq!(with_start_sentence("SYS".into(), &k), format!("SYS{want}"), "{mode}");
        }
        k.budget_shown = "start".into();
        k.step_budget = None;
        assert_eq!(with_start_sentence("SYS".into(), &k), "SYS", "no budget, nothing to say");
    }

    #[test]
    fn told_text_goes_where_the_setting_says() {
        let help = "hold <button>... <ticks>\nhint: the hero moves 2 px\nhint: told: jumps 15 high\nhint: told: wall at 40\nprimer [x]: p";
        let told = told_from_help(help);
        assert_eq!(told, "jumps 15 high\nwall at 40");
        assert_eq!(told_from_help("no hints"), "");
        assert_eq!(with_told("SYS".into(), "system", &told), "SYS\n\njumps 15 high\nwall at 40");
        assert_eq!(with_told("SYS".into(), "help", &told), "SYS");
        assert_eq!(with_told("SYS".into(), "every_turn", &told), "SYS");
        assert_eq!(with_told("SYS".into(), "system", ""), "SYS");
        // every_turn: the copy of the last message carries the text, the history does not
        let tool = |t: &str| Msg::Tool { call_id: CallId::from_wire("c"), name: ToolName::new("step").unwrap(), text: t.into(), is_error: false };
        let hist = vec![Msg::System("S".into()), Msg::User("U".into()), tool("obs")];
        let req = request_msgs(&hist, Some("TOLD"), None);
        assert!(matches!(&req[2], Msg::Tool { text, .. } if text == "obs\n\nTOLD"));
        assert!(matches!(&hist[2], Msg::Tool { text, .. } if text == "obs"));
        assert!(matches!(&request_msgs(&hist[..2], Some("TOLD"), None)[1], Msg::User(t) if t == "U\n\nTOLD"));
        assert!(matches!(&request_msgs(&hist, None, None)[2], Msg::Tool { text, .. } if text == "obs"));
    }

    #[test]
    fn trimming_keeps_whole_rounds_and_never_orphans_a_tool_result() {
        let id = |i: usize| format!("c{i}");
        let asst = |i: usize| Msg::Assistant(turn(vec![call(&id(i), "step", json!({})), call(&id(i + 100), "step", json!({}))]));
        let tool = |i: usize| Msg::Tool { call_id: CallId::from_wire(id(i)), name: ToolName::new("step").unwrap(), text: format!("obs{i}"), is_error: false };
        let mut h = vec![Msg::System("S".into()), Msg::User("U".into())];
        for i in 1..=4 {
            h.push(asst(i));
            h.push(tool(i));
            h.push(tool(i + 100));
        }
        h.push(Msg::User("CONTINUE".into()));
        h.push(asst(5));
        h.push(tool(5));
        let names = |v: &[Msg]| -> Vec<String> { v.iter().map(|m| match m { Msg::System(_) => "S".into(), Msg::User(t) => t.clone(), Msg::Assistant(a) => format!("a{}", calls_of(a).next().unwrap().id), Msg::Tool { call_id, .. } => call_id.to_string() }).collect() };
        assert_eq!(names(&request_msgs(&h, None, None)).len(), h.len(), "absent: everything");
        assert_eq!(names(&request_msgs(&h, None, Some(9))).len(), h.len(), "more than there are: everything");
        // the last 2 rounds: round 4 and round 5 with the user message that came before it
        assert_eq!(names(&request_msgs(&h, None, Some(2))), ["S", "U", "ac4", "c4", "c104", "CONTINUE", "ac5", "c5"]);
        assert_eq!(names(&request_msgs(&h, None, Some(1))), ["S", "U", "CONTINUE", "ac5", "c5"]);
        // for every N, every tool result in the request has its call before it
        for k in 1..=6 {
            let r = request_msgs(&h, None, Some(k));
            let mut calls: Vec<String> = vec![];
            for m in &r {
                match m {
                    Msg::Assistant(a) => calls.extend(calls_of(a).map(|c| c.id.to_string())),
                    Msg::Tool { call_id, .. } => assert!(calls.contains(&call_id.to_string()), "k={k}: {call_id} orphaned"),
                    _ => {}
                }
            }
            assert_eq!(r.iter().filter(|m| matches!(m, Msg::Assistant(_))).count(), k.min(5));
        }
        // a pending nudge after the last reply stays; the full history is not changed
        let mut h2 = h[..4].to_vec();
        h2.push(Msg::User("NUDGE".into()));
        assert_eq!(names(&request_msgs(&h2, None, Some(1))), ["S", "U", "ac1", "c1", "NUDGE"]);
        assert_eq!(h.len(), 17);
        // with every_turn the told text goes on the last message of the trimmed request
        let r = request_msgs(&h, Some("TOLD"), Some(1));
        assert!(matches!(r.last(), Some(Msg::Tool { text, .. }) if text == "obs5\n\nTOLD"));
    }

    #[test]
    fn why_is_taken_out_of_step_calls_only_and_asked_for_only_when_on() {
        let mut m = turn(vec![call("a", "step", json!({"action": "hold right 5", "why": "to reach the gap"})), call("b", "step", json!({"action": "wait 1", "why": null})), call("c", "step", json!({"action": "wait 2"})), call("d", "look", json!({"why": "x"}))]);
        assert_eq!(take_why(&mut m), [Some("to reach the gap".to_string()), None, None, None]);
        let args: Vec<Value> = calls_of(&m).map(|c| Value::Object(c.function.arguments.clone())).collect();
        assert_eq!(args, [json!({"action": "hold right 5"}), json!({"action": "wait 1"}), json!({"action": "wait 2"}), json!({"why": "x"})], "only step calls are touched");
        assert_eq!(with_why_sentence("SYS".into(), false), "SYS");
        assert!(with_why_sentence("SYS".into(), true).starts_with("SYS ") && with_why_sentence("SYS".into(), true).contains("`why`"));
        let mut specs = vec![step_spec(), ToolDefinition { name: ToolName::new("look").unwrap(), ..step_spec() }];
        add_why_field(&mut specs);
        assert_eq!(specs[0].parameters["properties"]["why"]["type"], "string");
        assert_eq!(specs[0].parameters["required"], json!(["action"]), "why stays optional");
        assert!(specs[1].parameters["properties"].get("why").is_none());
    }

    #[test]
    fn resume_only_with_setting_budget_and_room() {
        assert!(should_resume(true, 3, Some(10), 0, 20));
        assert!(!should_resume(false, 3, Some(10), 0, 20), "setting off");
        assert!(!should_resume(true, 3, None, 0, 20), "no budget");
        assert!(!should_resume(true, 10, Some(10), 0, 20), "budget used up");
        assert!(!should_resume(true, 3, Some(10), 20, 20), "resume cap reached");
    }

    #[test]
    fn data_policy_subset() {
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/llm/endpoints.json")).unwrap();
        let d = data_policy_from(&v);
        assert_eq!(d["endpoints"][0]["provider_name"], "Acme");
        assert_eq!(d["endpoints"][0]["data_policy"], json!({"training": false, "retains_prompts": true}));
        assert!(d["endpoints"][0].get("context_length").is_none());
        assert_eq!(provider_facts("gemini", "", "m")["note"], "not reported");
    }

    #[test]
    fn default_policy_derivation() {
        let list: Value = serde_json::from_str(include_str!("../tests/fixtures/llm/models.json")).unwrap();
        let get = |id: &str| list["data"].as_array().unwrap().iter().find(|m| m["id"] == id).cloned();
        let open = DataPolicy::default_for("openrouter", "a/small:free", get("a/small:free").as_ref());
        assert_eq!((open.view, open.store, open.train, open.derived), (true, true, false, "default-open"));
        assert_eq!(DataPolicy::default_for("openrouter", "b/big:free", get("b/big:free").as_ref()).derived, "default-closed");
        assert_eq!(DataPolicy::default_for("gemini", "m", None).json()["derived"], "default-closed");
    }

    #[test]
    fn policy_404_is_classified() {
        let e = |b: &str| anyhow::Error::new(LlmError::Status { status: 404, body: b.into() });
        assert_eq!(policy_blocked(&e("0 endpoints ... guardrail restrictions and data policy ... ZDR violation")), Some("ZDR"));
        assert_eq!(policy_blocked(&e("guardrail restrictions and data policy: Free model training violation")), Some("training"));
        assert_eq!(policy_blocked(&e("not found")), None);
    }

    #[test]
    fn openrouter_model_choice() {
        let list: Value = serde_json::from_str(include_str!("../tests/fixtures/llm/models.json")).unwrap();
        assert_eq!(openrouter_model(None, false, &list).unwrap(), "b/big:free");
        assert_eq!(openrouter_model(Some("a/small:free"), false, &list).unwrap(), "a/small:free");
        assert!(openrouter_model(Some("c/notools:free"), false, &list).is_err());
        assert!(openrouter_model(Some("d/paid"), false, &list).is_err());
        assert!(openrouter_model(Some("d/paid"), true, &list).is_err());
        assert_eq!(openrouter_model(Some("deepseek/deepseek-chat"), true, &list).unwrap(), "deepseek/deepseek-chat");
        let (first, rest) = resolve_openrouter(None, false, &list).unwrap();
        assert_eq!((first.as_str(), rest), ("b/big:free", vec!["a/small:free".to_string()]));
    }
}
