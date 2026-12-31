// SPDX-License-Identifier: Apache-2.0
// Run in build.sh's own copy of the game, never in the game folder. Two lines change. The page rolls new reward cards
// each time it draws the victory screen, and it keeps the game in its own action queue: both can be handed to it.
import { readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";

function swap(file, from, to) {
  const source = readFileSync(file, "utf8");
  if (!source.includes(from)) throw new Error(`${file} has changed: update playtrace/patch.mjs`);
  writeFileSync(file, source.replace(from, to));
}
swap("src/ui/components/victory-room.js", "cards=${getCardRewards(3)}", "cards=${window.ptRewards ?? getCardRewards(3)}");
// record.py puts window.ptLive into the page it serves: it takes the place of the game's action queue.
swap("src/ui/components/game-screen.js", "const game = createNewGame()", "const game = window.ptLive ? window.ptLive(createNewGame()) : createNewGame()");

// Only the game's page is needed; other pages (run statistics) call the game's server while being built.
for (const name of readdirSync("src/ui/pages")) if (name !== "index.astro") rmSync(`src/ui/pages/${name}`, { recursive: true });
