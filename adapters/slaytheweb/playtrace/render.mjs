// SPDX-License-Identifier: Apache-2.0
// render.mjs <built site> <run-dir> <ticks>: replays the run through the adapter, and for each tick loads that state
// into the game's own page in a headless browser. Writes <run-dir>/frames/<tick>.png. No contact sheet.
import { spawn } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { extname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const [site, run, spec] = process.argv.slice(2);
if (!spec) throw new Error("usage: render.sh <run-dir> <ticks> (no contact sheet)");
const ticks = [...new Set(spec.split(",").map(Number))].sort((a, b) => a - b);

// The adapter's state at each asked tick.
async function states() {
  const child = spawn("sh", [fileURLToPath(new URL("run.sh", import.meta.url))], { stdio: ["pipe", "pipe", "inherit"] });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  let id = 0;
  const call = async request => {
    child.stdin.write(JSON.stringify({ id: ++id, ...request }) + "\n");
    const reply = JSON.parse((await lines.next()).value);
    if (!reply.ok) throw new Error(`adapter: ${JSON.stringify(reply.error)}`);
    return reply.ok;
  };
  const jsonl = name => readFileSync(join(run, name), "utf8").split("\n").filter(Boolean).map(JSON.parse);
  const [head] = jsonl("trace.jsonl");
  await call({ op: "hello" });
  await call({ op: "reset", seed: head.seed, start: head.start, settings: head.settings ?? {} });
  const found = [];
  const want = [...ticks];
  let tick = 0;
  for (const input of [...jsonl("inputs.jsonl"), { buttons: [], frames: 0 }]) {
    let left = input.frames;
    for (;;) {
      while (want[0] === tick) found.push([want.shift(), JSON.parse((await call({ op: "state_dump" })).dump).game]);
      if (!left || !want.length) break;
      const frames = Math.min(left, want[0] - tick);
      await call({ op: "step", buttons: input.buttons, frames });
      tick += frames;
      left -= frames;
    }
  }
  if (want.length) throw new Error(`tick ${want[0]} is past the end of the run`);
  await call({ op: "quit" });
  return found;
}

const types = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png", ".jpg": "image/jpeg", ".woff2": "font/woff2" };
const dist = resolve(site, "dist");
const server = createServer((request, response) => {
  let file = join(dist, decodeURIComponent(new URL(request.url, "http://x").pathname));
  if (file.startsWith(dist) && existsSync(file) && statSync(file).isDirectory()) file = join(file, "index.html");
  if (!file.startsWith(dist) || !existsSync(file)) { response.writeHead(404); response.end(); return; }
  response.writeHead(200, { "content-type": types[extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(response);
});

const { chromium } = createRequire(join(resolve(site), "package.json"))("playwright-core");
const found = await states();
await new Promise(done => server.listen(0, "127.0.0.1", done));
const origin = `http://127.0.0.1:${server.address().port}`;
const executablePath = process.env.PLAYTRACE_CHROMIUM;
const browser = await chromium.launch(executablePath ? { executablePath } : { channel: "chrome" });
mkdirSync(join(run, "frames"), { recursive: true });
try {
  for (const [tick, state] of found) {
    const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
    // nothing but the game itself is loaded
    await page.route(url => url.origin !== origin, route => route.abort());
    await page.addInitScript(rewards => {
      window.ptRewards = rewards;
      let a = 1; // the page picks its flavour lines at random
      Math.random = () => ((a = (a * 48271) % 2147483647) - 1) / 2147483646;
    }, state.rewards.length ? state.rewards : null);
    // as the page's own save format has it: without edges, which it rebuilds from the paths
    for (const node of state.g.dungeon.graph.flat()) delete node.edges;
    await page.goto(`${origin}/#${encodeURIComponent(JSON.stringify(state.g))}`);
    await page.getByRole("button", { name: /continue/i }).first().click();
    await page.locator(".App").waitFor();
    const room = state.g.dungeon.graph[state.g.dungeon.y][state.g.dungeon.x].room;
    const over = state.g.player.currentHealth < 1;
    if (!over && state.choosing) await page.getByRole("button", { name: state.choosing === "upgrade" ? "Upgrade card" : "Remove card" }).click();
    const onMap = !over && !state.g.won && (room.type === "start" || state.left || (room.type === "campfire" && room.choice));
    if (onMap) await page.locator(".App").press("m"); // the game's own key for the map
    await page.waitForTimeout(2000); // cards are dealt with an animation
    await page.screenshot({ path: join(run, "frames", `${tick}.png`) });
    await page.close();
  }
} finally {
  await browser.close();
  server.close();
}
