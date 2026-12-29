// SPDX-License-Identifier: Apache-2.0
/** Signal Crossing. The browser and the headless player use this same simulation and display. */
export const width = 19;
export const tickRate = 8;
const jumpHeight = [0, 1, 2, 2, 1];

export function newGame(seed) {
  const beacon = seed % 2 === 0 ? 1 : width - 2;
  return { x: beacon, beacon, lamp: width - 1 - beacon, gap: 6 + (seed % 5), gapWidth: seed % 5 === 3 ? 3 : 2,
    jumpFrame: 0, carrying: false, lit: false, falls: 0 };
}

// A tick receives the same three controller buttons on both front ends.
export function update(s, held, previous) {
  if (s.lit) return;
  const jump = held.has("jump") && !previous.has("jump");
  if (s.jumpFrame || jump) s.jumpFrame = (s.jumpFrame + 1) % jumpHeight.length;
  s.x = Math.max(0, Math.min(width - 1, s.x + Number(held.has("right")) - Number(held.has("left"))));
  if (!s.jumpFrame && s.x >= s.gap && s.x < s.gap + s.gapWidth) {
    s.falls++;
    s.x = s.beacon;
    s.carrying = false;
    return "fall";
  }
  if (!s.jumpFrame && !s.carrying && s.x === s.lamp) {
    s.carrying = true;
    return "collected";
  }
  if (!s.jumpFrame && s.carrying && s.x === s.beacon) {
    s.lit = true;
    return "lit";
  }
}

export function objective(s) {
  if (s.lit) return "Beacon lit. Crossing complete!";
  return s.carrying ? "Return the lantern to the beacon." : "Collect the lantern and bring it back to the beacon.";
}

export function screen(s) {
  const relative = x => x === s.x ? "here" : `${Math.abs(x - s.x)} ${x < s.x ? "left" : "right"}`;
  const rows = Array.from({ length: 3 }, () => Array(width).fill("."));
  if (!s.carrying) rows[2][s.lamp] = "*";
  rows[2][s.beacon] = "B";
  rows[2 - jumpHeight[s.jumpFrame]][s.x] = "@";
  const floor = Array(width).fill("#");
  floor.fill(" ", s.gap, s.gap + s.gapWidth);
  return ["SIGNAL CROSSING", objective(s),
    ...rows.map(r => r.join("")), floor.join(""), "0123456789012345678",
    "@ you   * lantern   B beacon   # ground   blank below = water",
    `Position ${s.x} (${s.jumpFrame ? "airborne" : "on ground"}) | Water ${s.gap}..${s.gap + s.gapWidth - 1} | Falls ${s.falls}`,
    `Lantern: ${s.carrying ? "in hand" : relative(s.lamp)} | Beacon: ${s.lit ? "lit" : "unlit"}, ${relative(s.beacon)}`,
    "Controls: left, right, jump. Hold a direction to move. Press jump to leap."].join("\n");
}
