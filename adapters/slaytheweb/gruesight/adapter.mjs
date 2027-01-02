// SPDX-License-Identifier: Apache-2.0
// gruesight adapter for Slay the Web. The rules are the game's own (src/game, src/content); the flow between
// rooms, which upstream keeps in its web page (src/ui/components), is repeated here.
import { serve } from "./gruesight-sdk.mjs";

const range = (prefix, n) => Array.from({ length: n }, (_, i) => `${prefix}${i + 1}`);
const BUTTONS = [...range("card", 10), ...range("enemy", 5), ...range("path", 6), ...range("pick", 40),
  "end_turn", "cancel", "rest", "upgrade", "remove", "leave"];

let runs = 0;
let game; // the game's modules for the current run
let rng = 0;

// mulberry32. The game draws from Math.random only.
function random() {
  rng = (rng + 0x6d2b79f5) | 0;
  let t = Math.imul(rng ^ (rng >>> 15), 1 | rng);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}

async function load() {
  const run = `?run=${++runs}`;
  const mod = path => import(new URL(`../src/${path}${run}`, import.meta.url).href);
  const [newGame, actions, utils, cards, conditions, powers, dungeon] = await Promise.all([
    mod("game/new-game.js"), mod("game/actions.js"), mod("game/utils-state.js"), mod("game/cards.js"),
    mod("game/conditions.js"), mod("game/powers.js"), mod("game/dungeon.js")]);
  return { newGame: newGame.default, a: actions.default, u: utils, cards, canPlay: conditions.canPlay, powers, dungeon };
}

const room = s => game.u.getCurrRoom(s.g);
const lastFloor = s => s.g.dungeon.graph.length - 1;
const enemies = s => room(s).monsters ?? [];
const alive = m => m.currentHealth > 0;

// As the game's own action queue does (new-game.js): an action that throws or returns nothing changes nothing.
function apply(s, name, args) {
  try {
    const next = game.a[name](s.g, args);
    if (next) { s.g = next; return true; }
    console.error(`${name} returned nothing`);
  } catch (error) {
    console.error(`${name} failed: ${error.message}`);
  }
  return false;
}

// What the player can do now.
function phase(s) {
  if (s.g.player.currentHealth < 1) return "dead";
  if (game.u.isDungeonCompleted(s.g)) return "won";
  const r = room(s);
  if (r.type === "monster") return enemies(s).some(alive) ? "combat" : s.left ? "map" : "reward";
  if (r.type === "campfire") return s.left || game.u.isRoomCompleted(r) ? "map" : "campfire";
  return "map";
}

// The nodes the current one leads to, left to right.
function paths(s) {
  const { graph, x, y } = s.g.dungeon;
  const node = graph[y][x];
  return (graph[y + 1] ?? []).map((n, col) => ({ ...n, col })).filter(n => node.edges.includes(n.id));
}

const upgradable = s => s.g.deck.filter(c => !c.upgraded); // the page offers only these, for removal too

const press = {
  card(s, i, emit) {
    const card = s.g.hand[i];
    if (!card || !game.canPlay(s.g, card)) return;
    const living = enemies(s).flatMap((m, j) => (alive(m) ? [j] : []));
    if (card.target === "enemy" && living.length > 1) { s.selected = card.id; return; }
    play(s, card, card.target === "player" ? "player" : `enemy${living[0]}`, emit);
  },
  enemy(s, i, emit) {
    const card = s.g.hand.find(c => c.id === s.selected);
    if (card && enemies(s)[i] && alive(enemies(s)[i])) play(s, card, `enemy${i}`, emit);
  },
};

function play(s, card, target, emit) {
  s.selected = null;
  if (apply(s, "playCard", { card, target })) outcome(s, emit);
}

// Events that follow from a change in combat.
function outcome(s, emit) {
  const now = phase(s);
  if (now === "dead") emit("death", {});
  else if (now === "won") emit("won", { challenge: "clear the dungeon" });
  else if (now === "reward") {
    s.rewards = game.cards.getCardRewards(3);
    emit("combat_won", { floor: s.g.dungeon.y });
  }
}

function act(s, button, emit) {
  const [, word, n] = button.match(/^([a-z_]+?)(\d*)$/);
  const i = Number(n) - 1;
  switch (phase(s)) {
    case "combat":
      if (word === "card") press.card(s, i, emit);
      else if (word === "enemy") press.enemy(s, i, emit);
      else if (word === "cancel") s.selected = null;
      else if (word === "end_turn") {
        s.selected = null;
        apply(s, "endTurn");
        if (phase(s) !== "combat") outcome(s, emit);
      }
      return;
    case "reward":
    case "map":
      if (word === "pick" && phase(s) === "reward" && s.rewards[i]) {
        apply(s, "addCardToDeck", { card: s.rewards[i] });
        s.left = true;
      } else if (word === "leave" && phase(s) === "reward") s.left = true;
      else if (word === "path" && paths(s)[i]) move(s, paths(s)[i].col, emit); // leaving a reward skips it
      return;
    case "campfire":
      if (word === "rest") {
        const amount = Math.floor(s.g.player.maxHealth * 0.3);
        apply(s, "addHealth", { target: "player", amount });
        choose(s, "rest", amount);
      } else if (word === "upgrade" || word === "remove") s.choosing = word;
      else if (word === "cancel") s.choosing = null;
      else if (word === "pick" && s.choosing && upgradable(s)[i]) {
        const card = upgradable(s)[i];
        apply(s, s.choosing === "upgrade" ? "upgradeCard" : "removeCard", { card });
        choose(s, s.choosing === "upgrade" ? "upgradeCard" : "removeCard", card);
      } else if (word === "leave") { s.choosing = null; s.left = true; }
  }
}

function choose(s, choice, reward) {
  apply(s, "makeCampfireChoice", { choice, reward });
  s.choosing = null;
}

function move(s, col, emit) {
  apply(s, "move", { move: { x: col, y: s.g.dungeon.y + 1 } });
  s.left = false;
  s.rewards = [];
  s.choosing = null;
  emit("floor", { floor: s.g.dungeon.y, room: room(s).type });
}

const powerText = p => Object.entries(p).filter(([, v]) => v > 0).map(([k, v]) => `${k} ${v}`).join(", ");

// The next action of a monster as the page shows it: stacks of weak and vulnerable are not told.
function intent(s, m) {
  const next = Object.entries(m.intents[m.nextIntent] ?? {});
  return next.map(([type, amount]) => {
    if (type === "damage") {
      if (m.powers.weak) amount = game.powers.weak.use(amount);
      if (s.g.player.powers.vulnerable) amount = game.powers.vulnerable.use(amount);
      return `deal ${amount} damage`;
    }
    return type === "block" ? `block ${amount}` : `apply ${type}`;
  }).join(", ") || "nothing";
}

const cardText = c => `${c.name} (cost ${c.energy}): ${c.description}`;
const roomName = type => game.dungeon.nodeTypeToName(type) ?? type;

function mapLines(s) {
  const { graph, x, y } = s.g.dungeon;
  const lines = ["Map (floor: rooms by column, with the columns of the next floor each leads to):"];
  for (let f = y; f < graph.length; f++) {
    const rooms = graph[f].map((n, col) => ({ n, col })).filter(r => r.n.edges.length || r.n.type === "boss");
    lines.push(`  floor ${f}: ` + rooms.map(({ n, col }) => {
      const to = (graph[f + 1] ?? []).map((m, i) => (n.edges.includes(m.id) ? i : -1)).filter(i => i >= 0);
      return `[${col}] ${roomName(n.type)}${to.length ? ` -> ${to.join(",")}` : ""}${f === y && col === x ? " (you)" : ""}`;
    }).join("; "));
  }
  return lines;
}

function screen(s) {
  const p = s.g.player;
  const now = phase(s);
  const out = [`Floor ${s.g.dungeon.y} of ${lastFloor(s)}. You: ${Math.max(p.currentHealth, 0)}/${p.maxHealth} health, ${p.block} block` +
    (powerText(p.powers) ? `, ${powerText(p.powers)}` : "") + "."];
  if (now === "combat") {
    out.push(`Energy ${p.currentEnergy}/${p.maxEnergy}. Draw pile ${s.g.drawPile.length}, discard pile ${s.g.discardPile.length}, exhausted ${s.g.exhaustPile.length}.`);
    enemies(s).forEach((m, i) => out.push(alive(m)
      ? `enemy${i + 1}: ${m.name ?? "Monster"}, ${m.currentHealth}/${m.maxHealth} health, ${m.block} block${powerText(m.powers) ? `, ${powerText(m.powers)}` : ""}. Next: ${intent(s, m)}.`
      : `enemy${i + 1}: ${m.name ?? "Monster"}, dead.`));
    s.g.hand.forEach((c, i) => out.push(`card${i + 1}: ${cardText(c)}${game.canPlay(s.g, c) ? "" : " [cannot be played now]"}`));
    const chosen = s.g.hand.find(c => c.id === s.selected);
    out.push(chosen ? `${chosen.name} is chosen: press the enemy to play it on, or cancel.` : "Play a card, or end_turn.");
  } else if (now === "reward") {
    out.push("Victory. Add one card to your deck, or leave.");
    s.rewards.forEach((c, i) => out.push(`pick${i + 1}: ${cardText(c)}`));
  } else if (now === "campfire") {
    if (s.choosing) {
      out.push(`Campfire: choose a card to ${s.choosing}, or cancel.`);
      upgradable(s).forEach((c, i) => out.push(`pick${i + 1}: ${cardText(c)}`));
    } else out.push("Campfire: rest (heal 30% of max health), upgrade a card, remove a card, or leave. One choice only.");
  } else if (now === "map") {
    paths(s).forEach((n, i) => out.push(`path${i + 1}: ${roomName(n.type)} (column ${n.col})`));
    out.push(...mapLines(s));
  } else out.push(now === "won" ? "You won!" : "You are dead.");
  if (now !== "dead" && now !== "won") out.push(`Deck (${s.g.deck.length}): ${s.g.deck.map(c => c.name).sort().join(", ")}.`);
  return out.join("\n");
}

await serve({
  hello: {
    game: "Slay the Web", game_version: "0.25.0", tick_rate: 10, screen: { w: 1280, h: 800 },
    buttons: BUTTONS, turn_based: true,
    event_kinds: [
      { kind: "floor", description: "entered a room on the next floor", fields: { floor: "floor number", room: "room type" } },
      { kind: "combat_won", description: "every enemy in the room died", fields: { floor: "floor number" } },
      { kind: "death", description: "the player died", standard: "fail", fields: {} },
      { kind: "won", description: "beat the boss", standard: "success", fields: { challenge: "clear the dungeon" } },
    ],
  },
  async reset({ seed }) {
    rng = seed | 0;
    Math.random = random;
    game = await load();
    return { g: game.newGame().state, left: false, rewards: [], selected: null, choosing: null };
  },
  // One tick presses one button, once: the first of the held ones in `buttons` order. No button: nothing happens.
  frame(state, held, previous, emit) {
    const button = BUTTONS.find(b => held.has(b));
    if (button) act(state, button, emit);
  },
  observe: state => screen(state),
  // The game state as plain data, without the two wall-clock times.
  snapshot: ({ g, ...rest }) => JSON.parse(JSON.stringify({ ...rest, rng, g: { ...g, createdAt: 0, endedAt: Boolean(g.endedAt) } })),
});
