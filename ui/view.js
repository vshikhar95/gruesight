"use strict";
// gruesight view: renders the page from the JSON in #data. Every string that came from a run (commands,
// observations, notes, event data, reports, model ids) goes in through el()/textContent, never as markup.
const D = JSON.parse(document.getElementById("data").textContent);
const NS = "http://www.w3.org/2000/svg";

function put(e, kids) {
  for (const k of kids) if (k != null && k !== false) e.append(k); // append(string) makes a text node
  return e;
}
// meta line: each item its own span so flex gap separates them (adjacent text nodes would merge)
const meta = (...kids) => el("div", "meta", ...kids.map((k) => (typeof k === "string" ? el("span", null, k) : k)));
function el(tag, cls, ...kids) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  return put(e, kids);
}
function sv(tag, attrs, ...kids) {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
  return put(e, kids);
}
function at(e, attrs) {
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v);
  return e;
}
const usd = (x) => (x == null ? "n/a" : "$" + (x < 1 ? x.toFixed(4) : x.toFixed(2)));
const num = (x) => (x == null ? "n/a" : String(x));
const tag = (t) => el("span", "chip", t);

// ---- shared pieces

function copyRow(label, text) {
  const code = el("code", null, text);
  const b = el("button", null, "copy");
  b.onclick = () => {
    const fallback = () => {
      const r = document.createRange();
      r.selectNodeContents(code);
      const s = getSelection();
      s.removeAllRanges();
      s.addRange(r);
      b.textContent = "selected, press copy";
    };
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(() => (b.textContent = "copied"), fallback);
    } else fallback();
  };
  return el("div", "copy", el("span", "mute", label), code, b);
}

function footer() {
  const f = D.footer;
  return el("div", "foot", `generated ${f.generated_at} - gruesight core ${f.core_sha || "unknown"}`);
}

const runHref = (id) => (D.generated || []).includes(id) ? `${D.root || ""}runs/${id}/index.html` : null;

function runLink(id, text) {
  const h = runHref(id);
  return h ? at(el("a", null, text || id), { href: h }) : el("span", null, text || id);
}

// a string with its author, or why there is none
const why = (g) => g.hidden_reason || "not recorded";
function gated(g, cls) {
  if (g.text != null) {
    return el("span", cls, g.text, g.author ? tag(g.author) : g.author_unknown ? tag("author unknown") : null);
  }
  return el("span", "hidden", why(g), g.author ? tag(g.author) : null);
}
// noAuthor: observations and looks are game text, so no model chip that would read as the model's authorship
const gatedPre = (g, noAuthor) => {
  if (noAuthor) return g.text != null ? el("pre", null, g.text) : el("span", "hidden", why(g));
  return g.text != null ? el("div", null, el("pre", null, g.text), g.author ? tag(g.author) : g.author_unknown ? tag("author unknown") : null) : gated(g);
};

function json(v) {
  return el("pre", null, JSON.stringify(v, null, 1));
}

// ---- run page

const OBS = {
  stored: (o) => `stored: exactly what the agent saw (sha256 ${(o.sha256 || "").slice(0, 12)})`,
  reconstructed: (o) => `reconstructed by replay: rebuilt from the recording, without the NOTES block${o.sha256 ? " (sha256 " + o.sha256.slice(0, 12) + ")" : ""}`,
  identical: () => "identical to what the agent saw",
  differs: () => "DIFFERS from what the agent saw",
  not_reconstructible: () => "not reconstructible for session/autoplay runs",
  replay_failed: () => "replay failed: " + (D.replay_error || "no detail") + "; no observations",
  live: () => "run is still being written (live): no observation",
  not_replayed: () => "not replayed",
};

function runPage() {
  const S = D.show, T = D.timeline, G = D.groups;
  const root = el("div", "wrap");
  const h = S.header;
  if (D.back) root.append(el("div", null, at(el("a", null, "back to " + D.back_title), { href: D.back })));
  root.append(el("h1", null, S.run));
  root.append(meta(`game ${h.game}`, `seed ${h.seed}`, `start ${h.start}`, `mode ${h.mode}${h.strict ? " (strict)" : ""}`, `created ${h.created}`,
    `model ${S.stats.models.join(", ") || "none on record"}`, `${G.length} commands`, `${S.stats.end_tick} ticks`,
    `deaths ${num(S.stats.deaths)}`, `cost ${usd(S.stats.cost)}`));
  root.append(el("div", null, el("span", "badge", S.replay.badge), " ", S.stats.live ? tag("live") : null, " ", h.parent ? tag(`fork of ${h.parent.run} at tick ${h.parent.tick}`) : null,
    " ", el("span", "mute", "This badge only says the recording replays; it is not evidence that a finding recurs.")));
  for (const w of [T.store_warning, D.replay_error && "replay failed: " + D.replay_error]) if (w) root.append(el("div", "banner", w));

  const cfg = el("details");
  cfg.append(el("summary", null, S.legacy ? "Settings (legacy: no config file; header fields and per-call flags)" : "Effective config"));
  const tb = el("table");
  tb.append(el("tr", null, el("th", null, "field"), el("th", null, "value"), el("th", null, "source")));
  for (const f of S.effective_config) tb.append(el("tr", null, el("td", "mono", f.field), el("td", "mono", JSON.stringify(f.value)), el("td", null, f.source)));
  cfg.append(el("div", "scroll", tb), el("div", "mute", `config hash ${S.config_sha256 || "none recorded"}`));
  root.append(cfg);
  const c = S.copy_commands;
  root.append(copyRow("fork", c.fork), copyRow("bundle", c.bundle), copyRow("replay", c.replay));

  // timeline strip
  const end = Math.max(T.end_tick, 1), W = 1000, H = 54, P = 8;
  const x = (t) => P + (t / end) * (W - 2 * P);
  const groupAt = (t) => Math.max(G.findLastIndex((g) => g.summary.tick_from <= t), 0);
  const svg = sv("svg", { class: "tl", viewBox: `0 0 ${W} ${H}` });
  const band = sv("rect", { class: "selband", y: 14, height: H - 14, x: 0, width: 0 });
  G.forEach((g, i) => {
    if (i % 2) svg.append(sv("rect", { class: "band", x: x(g.summary.tick_from), width: Math.max(x(g.summary.tick_to) - x(g.summary.tick_from), 0.5), y: 14, height: H - 14, opacity: 0.5 }));
  });
  svg.append(band);
  const cls = { death: "m-death", setback: "m-death", check_failed: "m-check", fork: "m-fork", place: "m-place" };
  const rowEnd = [-1e9, -1e9, -1e9];
  T.marks.forEach((m, n) => {
    const line = sv("line", { class: cls[m.kind] || "m-other", x1: x(m.tick), x2: x(m.tick), y1: m.kind === "place" ? 14 : 18, y2: H - 2, "stroke-width": m.kind === "death" ? 2 : 1 });
    line.append(sv("title", {}, `${m.kind.replace("_", " ")}${m.label ? ": " + m.label : ""} at tick ${m.tick}`));
    line.onclick = (e) => { e.stopPropagation(); select(groupAt(m.tick), true); };
    svg.append(line);
    if ((m.kind === "place" || m.kind === "check_failed" || m.kind === "fork") && m.label) {
      const r = n % 3, px = x(m.tick), txt = m.label.slice(0, 22);
      if (px > rowEnd[r]) {
        svg.append(sv("text", { x: px + 2, y: 7 + r * 3.5 + 3 }, txt));
        rowEnd[r] = px + txt.length * 5 + 6;
      }
    }
  });
  svg.onclick = (e) => {
    const r = svg.getBoundingClientRect();
    select(groupAt(((e.clientX - r.left) / r.width * W - P) / (W - 2 * P) * end), true);
  };
  root.append(el("h2", null, "Timeline"), svg,
    el("div", "mute", "ticks 0 to " + T.end_tick + ". red: death, amber: check failed, dashed blue: fork point, grey: rooms and scenes. Click to select the command at that tick."));
  if (T.unattributed.requests) root.append(el("div", "mute", `${T.unattributed.requests} model requests (${usd(T.unattributed.cost_usd)}) belong to no command (looks, help, ...).`));

  const split = el("div", "split"), list = el("div", "list"), pane = el("div");
  split.append(list, pane);
  root.append(split);
  const rows = G.map((g, i) => {
    const s = g.summary, cost = s.model_requests.reduce((a, r) => a + (r.cost_usd || 0), 0);
    const died = T.marks.some((m) => (m.kind === "death" || m.kind === "setback") && groupAt(m.tick) === i);
    const cmd = s.command.text != null ? el("code", "cmd", s.command.text) : el("span", "cmd hidden", why(s.command));
    const r = el("div", "grp", el("span", "mute mono", "#" + i), cmd,
      el("span", "sub", `ticks ${s.tick_from}-${s.tick_to} - ${s.steps} step${s.steps === 1 ? "" : "s"}`, s.model_requests.length ? ` - ${usd(cost)}` : "", died ? el("span", "red", " - death") : null));
    r.onclick = () => select(i, false);
    list.append(r);
    return r;
  });
  if (!G.length) list.append(el("div", "grp", el("span", "mute", "no commands recorded")));

  let sel = -1, tab = "Observation";
  function select(i, scroll) {
    if (!G.length) return;
    sel = Math.min(Math.max(i, 0), G.length - 1);
    rows.forEach((r, j) => r.classList.toggle("sel", j === sel));
    const s = G[sel].summary;
    band.setAttribute("x", x(s.tick_from));
    band.setAttribute("width", Math.max(x(s.tick_to) - x(s.tick_from), 2));
    if (scroll) rows[sel].scrollIntoView({ block: "nearest" });
    detail();
  }
  function detail() {
    const g = G[sel], s = g.summary;
    pane.replaceChildren();
    pane.append(meta(el("b", null, `command #${sel}`), `ticks ${s.tick_from}-${s.tick_to}`, `wall ${s.wall_start} to ${s.wall_end}`, s.agent_session ? "session " + s.agent_session : null));
    pane.append(el("div", null, gatedPre(s.command)));
    const frames = g.frames.filter((f) => /^[\w.\-/]+$/.test(f.path) && !f.path.includes(".."));
    for (const f of frames) pane.append(at(el("img"), { src: f.path, alt: `frame at tick ${f.tick}`, width: 320 }));
    const tabs = { Observation: () => obsTab(g), [`Notes shown (${g.notes_shown.length})`]: () => notesTab(g), [`Events (${g.events.length})`]: () => eventsTab(g),
      [`Checks (${g.checks.length})`]: () => checksTab(g), [`Model turns (${g.model_turns.length})`]: () => turnsTab(g) };
    const bar = el("div", "tabs"), body = el("div");
    for (const name of Object.keys(tabs)) {
      const t = el("div", "tab" + (name.split(" (")[0] === tab ? " on" : ""), name);
      t.onclick = () => { tab = name.split(" (")[0]; detail(); };
      bar.append(t);
      if (name.split(" (")[0] === tab) body.append(tabs[name]());
    }
    pane.append(bar, body);
  }
  const lookBlock = (l) => el("div", "item", el("div", "prov", `look #${l.n} at tick ${l.tick}: stored, exactly what the agent saw${l.sha256 ? " (sha256 " + l.sha256.slice(0, 12) + ")" : ""}`), gatedPre(l.text, true));
  function obsTab(g) {
    const o = g.observation, d = el("div");
    d.append(el("div", "prov", OBS[o.status](o)));
    if (o.text) d.append(gatedPre(o.text, true));
    else if (o.status === "replay_failed" || o.status === "not_reconstructible") d.append(el("div", "hidden", "no observation text for this command"));
    if (sel === 0 && T.start_looks.length) d.append(el("h3", null, "Looks before the first command"), ...T.start_looks.map(lookBlock));
    if (g.looks.length) d.append(el("h3", null, "Looks after this command"), ...g.looks.map(lookBlock));
    return d;
  }
  function notesTab(g) {
    const d = el("div", null, el("div", "prov", "notebook: " + g.notes_source + ". Status tags are as of now, not as of that tick."));
    for (const n of g.notes_shown) d.append(el("div", "item", el("div", null, el("code", null, n.id), " ", tag("status as of now: " + n.status_now), n.kind ? tag(n.kind + " (LLM judge, advisory)") : null, el("span", "mute", " " + n.created)), gatedPre(n.fact)));
    if (!g.notes_shown.length) d.append(el("div", "mute", "no notes shown to the agent at this command"));
    return d;
  }
  function eventsTab(g) {
    const d = el("div");
    for (const e of g.events) d.append(el("div", "item", el("b", null, e.kind), el("span", "mute", ` tick ${e.tick}`), json(e.data)));
    if (!g.events.length) d.append(el("div", "mute", "no events"));
    return d;
  }
  function checksTab(g) {
    const d = el("div");
    for (const c of g.checks) d.append(el("div", "item", el("b", "amber", c.check), el("span", "mute", ` ${c.severity || ""} ${c.status || ""} tick ${c.tick}${c.last_tick != null ? "-" + c.last_tick : ""}`), c.reason ? el("pre", null, c.reason) : null, c.evidence ? json(c.evidence) : null));
    if (!g.checks.length) d.append(el("div", "mute", "no check findings cover this command"));
    return d;
  }
  const LINK = { envelope: "", tool_use_id: "", wall_window: ", matched by clock time" };
  function callBlock(c) {
    const made = c.step != null ? ` made step ${c.step}${LINK[c.step_link] || ""}` : c.is_error ? " failed" : "";
    return el("div", null, el("div", null, el("code", null, c.tool.text), el("span", c.is_error ? "red" : "mute", made)), c.args ? gatedPre(c.args) : el("div", "mute", "arguments not captured by this player"), c.result ? gatedPre(c.result) : null);
  }
  function turnBlock(t) {
    const who = t.role && t.role !== "player" ? tag(t.role.replace("_", " ")) : null;
    return el("div", "item", el("div", null, t.n != null ? el("b", null, `turn ${t.n} `) : null, who, tag(t.model || "model unknown"),
      el("span", "mute", ` ${num(t.input_tokens)} in / ${num(t.output_tokens)} out tokens - ${usd(t.cost_usd)} - ${t.latency_ms != null ? t.latency_ms + " ms" : "latency n/a"}${t.finish_reason ? " - ended: " + t.finish_reason : ""}`)),
    t.reasoning.text != null ? el("details", null, el("summary", null, "Reasoning the provider returned"), gatedPre(t.reasoning, true)) : null,
    gatedPre(t.text), ...t.calls.map(callBlock));
  }
  function turnsTab(g) {
    const d = el("div");
    for (const t of g.model_turns) d.append(turnBlock(t));
    if (!g.model_turns.length) d.append(el("div", "mute", "no model requests joined to this command"));
    return d;
  }
  addEventListener("keydown", (e) => {
    if (e.target.closest && e.target.closest("input,select,textarea")) return;
    if (e.key === "ArrowDown" || e.key === "j") { e.preventDefault(); select(sel + 1, true); }
    if (e.key === "ArrowUp" || e.key === "k") { e.preventDefault(); select(sel - 1, true); }
  });
  if (T.other_turns.length) root.append(el("details", null, el("summary", null, `Model turns outside any command (${T.other_turns.length}): looks, closing words, the note writer`), ...T.other_turns.map(turnBlock)));
  root.append(footer());
  document.getElementById("app").append(root);
  select(0, false);
}

// ---- game page

function gamePage() {
  const rows = D.rows, root = el("div", "wrap");
  root.append(el("h1", null, D.game), meta(`${rows.length} runs`, D.skipped ? `${D.skipped} run folders skipped (unreadable trace or odd name)` : null));
  const q = at(el("input"), { placeholder: "filter by run, model, preset, mode" });
  root.append(el("div", null, q));
  const cols = [
    ["run", (r) => r.run.split("/")[1], (r) => r.run, false], ["created", (r) => r.created, (r) => r.created, false], ["seed", (r) => r.seed, (r) => r.seed, true], ["start", (r) => r.start, (r) => r.start, false],
    ["mode", (r) => [r.mode, r.strict ? "strict" : null, r.facts ? "facts " + r.facts.join("+") : null, r.preset, r.memory ? "memory" : null, r.who ? "who" : null].filter(Boolean).join(" "), (r) => r.mode, false],
    ["parent", (r) => (r.parent ? `${r.parent.run}@${r.parent.tick}` : ""), (r) => (r.parent ? r.parent.run : ""), false],
    ["models", (r) => r.models.join(", "), (r) => r.models.join(), false], ["wall lines", (r) => r.steps, (r) => r.steps, true], ["end tick", (r) => r.end_tick, (r) => r.end_tick, true],
    ["deaths", (r) => num(r.deaths) + (r.setbacks != null ? ` / ${r.setbacks} setbacks` : ""), (r) => r.deaths ?? -1, true], ["cost", (r) => usd(r.cost), (r) => r.cost ?? -1, true],
    ["replay", (r) => r.replay.status === "ok" ? "ok" : r.replay.status.replace("_", " "), (r) => r.replay.status, false], ["failed checks", (r) => num(r.checks_failed), (r) => r.checks_failed ?? -1, true],
  ];
  let key = 1, dir = -1;
  const table = el("table"), body = el("tbody");
  const head = el("tr");
  cols.forEach(([name, , , numeric], i) => {
    const th = at(el("th", "sort" + (numeric ? " num" : ""), name), name === "wall lines" ? { title: "lines in wall.jsonl; one command can write several" } : {});
    th.onclick = () => { dir = key === i ? -dir : numeric ? -1 : 1; key = i; draw(); };
    head.append(th);
  });
  head.append(el("th", null, "page"));
  table.append(el("thead", null, head), body);
  root.append(el("div", "scroll", table));
  function draw() {
    const f = q.value.toLowerCase();
    const shown = rows.filter((r) => !f || [r.run, r.models.join(), r.preset, r.mode].join(" ").toLowerCase().includes(f));
    const [, , sortv] = cols[key];
    shown.sort((a, b) => (sortv(a) < sortv(b) ? -1 : sortv(a) > sortv(b) ? 1 : 0) * dir);
    body.replaceChildren();
    for (const r of shown) {
      const tr = el("tr");
      cols.forEach(([, show, , numeric], i) => tr.append(el("td", (numeric ? "num " : "") + (i === 0 ? "mono" : "") + (i < 2 ? " nowrap" : ""), i === 0 ? runLink(r.run, show(r)) : String(show(r)))));
      tr.append(el("td", null, runHref(r.run) ? runLink(r.run, "open") : copyRow("", `gruesight view ${D.runs_rel}/${r.run.split("/")[1]}`)));
      body.append(tr);
    }
  }
  q.oninput = draw;
  draw();
  root.append(footer());
  document.getElementById("app").append(root);
}

({ run: runPage, game: gamePage })[D.kind]();
