// SPDX-License-Identifier: Apache-2.0
// Run in the renderer's own copy of the game, never in the game folder. The page rolls new reward cards each time it
// draws the victory screen; this lets the renderer show the ones the run was offered.
import { readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";

const file = "src/ui/components/victory-room.js";
const source = readFileSync(file, "utf8");
if (!source.includes("cards=${getCardRewards(3)}")) throw new Error(`${file} has changed: update playtrace/patch.mjs`);
writeFileSync(file, source.replace("cards=${getCardRewards(3)}", "cards=${window.ptRewards ?? getCardRewards(3)}"));

// Only the game's page is needed; other pages (run statistics) call the game's server while being built.
for (const name of readdirSync("src/ui/pages")) if (name !== "index.astro") rmSync(`src/ui/pages/${name}`, { recursive: true });
