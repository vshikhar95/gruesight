"use strict";
// playtrace view: renders the page from the JSON in #data. Every string that came from a run (commands,
// observations, notes, event data, reports, model ids) goes in through el()/textContent, never as markup.
const D = JSON.parse(document.getElementById("data").textContent);
const NS = "http://www.w3.org/2000/svg";
const RUN_ID = /\d{8}T\d{6}Z-s\d+[-\w]*/g;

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
  return el("div", "foot", `generated ${f.generated_at} - playtrace core ${f.core_sha || "unknown"} - data policy hash ${f.policy_sha || "none recorded"}`);
}

// run ids "game/run" generated into this root, by bare run name
const GEN = new Map((D.generated || []).map((id) => [id.split("/")[1], id]));
const runHref = (id) => (D.generated || []).includes(id) ? `${D.root || ""}runs/${id}/index.html` : null;

function runLink(id, text) {
  const h = runHref(id);
  return h ? at(el("a", null, text || id), { href: h }) : el("span", null, text || id);
}

// text with run ids made into links, built as DOM nodes
function linkified(text) {
  const pre = el("pre");
  let last = 0;
  for (const m of text.matchAll(RUN_ID)) {
    pre.append(text.slice(last, m.index));
    const id = GEN.get(m[0]);
    pre.append(id ? runLink(id, m[0]) : m[0]);
    last = m.index + m[0].length;
  }
  pre.append(text.slice(last));
  return pre;
}

// why a text is not shown: the policy forbids it, or it was never there
const why = (g) => (/^(data policy|operator:)/.test(g.hidden_reason || "") ? "hidden by data policy: " : "") + (g.hidden_reason || "hidden by data policy");
// a model-written string after the data-policy gate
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
    const cmd = s.command.text != null ? el("code", "cmd", s.command.text) : el("span", "cmd hidden", "hidden by data policy");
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
    return el("div", null, el("div", null, el("code", null, c.tool.text != null ? c.tool.text : "tool name hidden by data policy"), el("span", c.is_error ? "red" : "mute", made)), c.args ? gatedPre(c.args) : el("div", "mute", "arguments not captured by this player"), c.result ? gatedPre(c.result) : null);
  }
  function turnBlock(t) {
    const who = t.role && t.role !== "player" ? tag(t.role.replace("_", " ")) : null;
    return el("div", "item", el("div", null, t.n != null ? el("b", null, `turn ${t.n} `) : null, who, tag(t.model || "model unknown"),
      el("span", "mute", ` ${num(t.input_tokens)} in / ${num(t.output_tokens)} out tokens - ${usd(t.cost_usd)} - ${t.latency_ms != null ? t.latency_ms + " ms" : "latency n/a"}${t.finish_reason ? " - ended: " + t.finish_reason : ""}`)),
    gatedPre(t.text), ...t.calls.map(callBlock), el("div", "mute", t.reasoning.text != null ? t.reasoning.text : t.reasoning.hidden_reason || "reasoning not returned by provider"));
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

// ---- study page

function studyPage() {
  const S = D.show, root = el("div", "wrap");
  root.append(el("h1", null, S.study), meta(`source: ${S.source === "sealed-experiment" ? "sealed experiment (workspace database)" : "legacy ledger files"}`, `state: ${S.state.status} (${S.state.sessions_done} of ${S.state.sessions_total} sessions)`,
    `spend ${usd(S.spend.total_usd)}${S.spend.cap_usd != null ? " of cap " + usd(S.spend.cap_usd) : " (no cap recorded)"}`));
  if (S.seal) root.append(el("div", null, el("span", "badge", "seal: " + S.seal.label), el("span", "mute", ` ${S.seal.at}${S.seal.records_sha256 ? " - records sha256 " + S.seal.records_sha256.slice(0, 12) : ""}`)));
  for (const w of S.warnings) root.append(el("div", "banner", w));
  if (S.prereg_path) root.append(el("div", "mute", "preregistration named by the report: " + S.prereg_path));

  // metrics: numbers the study's own rows carry, plus the run's counts when its page exists; none derived here
  const stat = (id) => (D.stats[id] ? { steps: D.stats[id].steps, deaths: D.stats[id].deaths, ticks: D.stats[id].end_tick, cost: D.stats[id].cost } : {});
  const rec = (p) => Object.fromEntries(Object.entries((p.values && typeof p.values === "object") ? p.values : {}).filter(([, v]) => typeof v === "number"));
  // the sealed record wins; run-folder stats only fill fields the record lacks
  const valuesOf = (p) => Object.fromEntries(Object.entries({ ...stat(p.run), ...rec(p) }).filter(([, v]) => typeof v === "number"));
  const keys = (f) => [...new Set(S.cells.flatMap((c) => c.per_run.flatMap((p) => Object.keys(f(p)))))].sort();
  const recorded = keys(rec), folderOnly = keys(valuesOf).filter((m) => !recorded.includes(m));
  const metrics = [...recorded, ...folderOnly];
  const pick = el("select");
  for (const m of recorded) pick.append(el("option", null, m));
  for (const m of folderOnly) pick.append(at(el("option", null, m + " (from run folder)"), { value: m }));
  if (metrics.includes("deaths")) pick.value = "deaths";
  const plots = el("div");
  root.append(el("h2", null, "Cells"), el("div", null, "dot plot metric: ", metrics.length ? pick : el("span", "mute", "no numeric per-run values recorded")));
  root.append(plots);

  function draw() {
    plots.replaceChildren();
    for (const st of S.strata.length ? S.strata : [{ id: "", ckrun: "" }]) {
      const cells = S.cells.filter((c) => c.stratum === st.id || !S.strata.length);
      if (!cells.length) continue;
      plots.append(el("h3", null, S.strata.length ? `Stratum ${st.id}${st.cktick ? ` (checkpoint tick ${st.cktick})` : ""} ` : "", st.resolved && runHref(st.ckrun) ? runLink(st.ckrun, "checkpoint run") : null));
      const t = el("table");
      t.append(el("tr", null, ...["arm", "planned", "valid runs", "invalid (by kind)", "cost"].map((h) => el("th", h === "arm" ? "" : "num", h))));
      for (const c of cells) {
        const inv = Object.entries(c.invalid_by_kind).map(([k, n]) => `${n} ${k}`).join(", ");
        t.append(el("tr", null, el("td", null, c.arm), el("td", "num", c.n_planned || "n/a"), el("td", "num", c.n_ok), el("td", "num", inv ? el("span", "red", inv) : "0"), el("td", "num", usd(c.cost_usd))));
      }
      plots.append(el("div", "scroll", t));
      const m = pick.value;
      if (!m) continue;
      const pts = cells.map((c) => c.per_run.map((p) => ({ p, v: valuesOf(p)[m] })).filter((q) => q.v != null));
      const all = pts.flat().map((q) => q.v);
      if (!all.length) continue;
      const lo = Math.min(...all), hi = Math.max(...all), span = hi - lo || 1, W = 900, L = 150, RH = 30, H = cells.length * RH + 24;
      const svg = sv("svg", { class: "strip", viewBox: `0 0 ${W} ${H}`, width: "100%" });
      const X = (v) => L + ((v - lo) / span) * (W - L - 30);
      svg.append(sv("line", { class: "axis", x1: L, x2: W - 30, y1: H - 18, y2: H - 18 }), sv("text", { x: L, y: H - 4 }, String(lo)), sv("text", { x: W - 30, y: H - 4, "text-anchor": "end" }, String(hi)), sv("text", { x: W / 2, y: H - 4, "text-anchor": "middle" }, m));
      cells.forEach((c, i) => {
        const y = i * RH + 14;
        svg.append(sv("text", { x: L - 8, y: y + 4, "text-anchor": "end" }, c.arm));
        pts[i].forEach(({ p, v }, j) => {
          const dot = sv("circle", { class: "dot", cx: X(v), cy: y + ((j % 5) - 2) * 3, r: 4 }, sv("title", {}, `${p.run}${p.k != null ? " (k " + p.k + ")" : ""}: ${m} ${v}`));
          const h = runHref(p.run);
          if (h) { const a = sv("a", { href: h }); a.append(dot); svg.append(a); } else svg.append(dot);
        });
      });
      plots.append(svg);
    }
  }
  pick.onchange = draw;
  draw();

  root.append(el("h2", null, "Runs"));
  const t = el("table");
  t.append(el("tr", null, ...["k", "arm", "run", "status", "steps", "deaths", "end reason", "cost", "model"].map((h) => el("th", null, h))));
  for (const c of S.cells) for (const p of c.per_run) {
    const v = (p.values && typeof p.values === "object") ? p.values : {}, st = D.stats[p.run] || {};
    const pickv = (a, b) => (a != null ? a : b);
    t.append(el("tr", null, el("td", "num", num(p.k)), el("td", null, c.arm), el("td", "mono", runLink(p.run)), el("td", null, v.status != null ? String(v.status) : "n/a"),
      el("td", "num", num(pickv(v.steps, st.steps))), el("td", "num", num(pickv(v.deaths, st.deaths))), el("td", null, v.end_reason != null ? String(v.end_reason) : "n/a"),
      el("td", "num", usd(pickv(v.cost, st.cost))), el("td", null, String(v.model != null ? v.model : (st.models || []).join(", ") || "n/a"))));
  }
  root.append(el("div", "scroll", t));
  if (S.results.length) root.append(el("h2", null, "Results (verbatim)"));
  for (const r of S.results) root.append(el("h3", null, r.name), linkified(r.text));
  root.append(footer());
  document.getElementById("app").append(root);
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
      tr.append(el("td", null, runHref(r.run) ? runLink(r.run, "open") : copyRow("", `playtrace view ${D.runs_rel}/${r.run.split("/")[1]}`)));
      body.append(tr);
    }
  }
  q.oninput = draw;
  draw();
  root.append(footer());
  document.getElementById("app").append(root);
}

// ---- note labeling page (`playtrace view --label`): the owner's hand-labels for the note judge's calibration (prereg §8)
// labels.jsonl: line 1 {type:"meta",format:1,study,seed,sample_sha256,note_ids,saved_at}, then one {type:"label",note_id,kind,correctness,comment}
// per note in page order. kind null = "unsure / skip" (or not chosen); correctness null = not chosen. No arm, run or notebook name anywhere.
const SKIP = "skip";

function labelPage() {
  const key = `playtrace-label:${D.study}:${D.sample_sha256}`;
  let state = {};
  try { state = JSON.parse(localStorage.getItem(key) || "{}") || {}; } catch (e) { state = {}; }
  const of = (id) => (state[id] = state[id] || { comment: "" });
  const store = () => { try { localStorage.setItem(key, JSON.stringify(state)); } catch (e) { /* private mode: no autosave */ } };
  const done = () => D.note_ids.filter((id) => of(id).kind).length;
  const root = el("div", "wrap");
  const progress = el("span", "badge");
  const refresh = () => { progress.textContent = `${done()} of ${D.note_ids.length} labelled`; };

  const saveLabels = () => {
    const lines = [{ type: "meta", format: 1, study: D.study, seed: D.seed, sample_sha256: D.sample_sha256, note_ids: D.note_ids, saved_at: new Date().toISOString() }];
    for (const id of D.note_ids) {
      const s = of(id);
      lines.push({ type: "label", note_id: id, kind: s.kind && s.kind !== SKIP ? s.kind : null, correctness: s.correctness || null, comment: s.comment || "" });
    }
    const a = at(el("a"), { href: URL.createObjectURL(new Blob([lines.map((l) => JSON.stringify(l)).join("\n") + "\n"], { type: "application/x-ndjson" })), download: "labels.jsonl" });
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(a.href), 10000);
  };
  const saveBtn = () => { const b = el("button", null, "Save labels"); b.onclick = saveLabels; return b; };

  root.append(el("h1", null, `Label notes: ${D.study}`));
  root.append(meta(`seed ${D.seed}`, `${D.note_ids.length} notes`, `sample sha256 ${D.sample_sha256.slice(0, 16)}`, progress));
  root.append(el("div", "banner", "Blind to arm: the notes are in a seeded order. Pick the kind, and whether the evidence excerpt supports the claim. Choices autosave in this browser; Save labels downloads labels.jsonl."));
  root.append(el("div", null, saveBtn()));

  const radios = (id, field, choices, extra) => {
    const box = el("div", "choices");
    for (const [val, help] of choices.concat(extra || [])) {
      const input = at(el("input"), { type: "radio", name: `${field}-${id}`, value: val });
      input.checked = of(id)[field] === val;
      input.onchange = () => { of(id)[field] = val; store(); refresh(); };
      box.append(el("label", "choice", input, el("b", null, ` ${val} `), el("span", "mute", help)));
    }
    return box;
  };

  D.notes.forEach((n, i) => {
    const card = el("div", "item");
    card.append(el("h3", null, `Note ${i + 1} of ${D.notes.length}`), meta(`id ${n.id}`, `level ${num(n.level)}`, `room ${num(n.room)}`, `evidence tick ${n.tick}`));
    card.append(el("pre", null, n.text));
    card.append(el("details", null, el("summary", null, `Evidence excerpt (what the judge sees; deaths within ${D.window} ticks of the evidence tick)`), el("pre", null, n.excerpt)));
    card.append(el("h3", null, "Kind"), radios(n.id, "kind", D.kinds, [[SKIP, "unsure / skip (written as kind null; the judge ignores it)."]]));
    card.append(el("h3", null, "Correctness"), radios(n.id, "correctness", D.correctness));
    const c = el("textarea");
    c.rows = 2;
    c.value = of(n.id).comment || "";
    c.oninput = () => { of(n.id).comment = c.value; store(); };
    card.append(el("h3", null, "Comment (optional)"), c);
    root.append(card);
  });
  root.append(el("div", null, saveBtn()));
  root.append(footer());
  refresh();
  document.getElementById("app").append(root);
}

({ run: runPage, study: studyPage, game: gamePage, label: labelPage })[D.kind]();
