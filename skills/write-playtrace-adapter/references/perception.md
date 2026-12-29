# Perception wording

Part of [the adapter skill](../SKILL.md), section 5.

**Rules**

1. **Never restate game data; read it or derive it.** Draw text from the screen (`Capture.draw`, `Capture.words`) or read it from state; derive distances, "touching", "door leads somewhere" by stated rules. Label each line `game`, `derived` (with `rule`) or `authored` (your judgement: place names the game lacks, hint wording). Entities carry `source`/`sources`. Labels are honest declarations, not verification: the `provenance` check catches restated positions (a game-sourced box that drifts from its sprite) and nothing more, and passes trivially when entity and sprite come from the same formula. Compare the view with renderer frames instead. `--strict` hides authored lines, so keep game facts out of authored lines.
2. **Describe what blocks the player.** Closed gates, locked doors, walls versus floor, pits, missing items, "no sword, so an unarmed Prince cannot fight", unreachable ledges, a one-way edge. SDLPoP's text said "plain floor to the room edge" and "left edge -> room 5" while a sighted player sees a closed gate drawn at the edge; Haiku spent about 30 commands on it. Describe the neighbouring room's facing column ("closed gate just past the left edge"). The same goes for a creature you can see but not reach: Brogue's text named a jackal on the next square without saying that a wall's corner kept both from attacking.
3. **Say what changed and why.** "You were hurt by the hippy (50 HP)", "Mario died: pit". Hawkthorne said "touching hippy" every look and never linked it to the damage events that existed; the agent kept walking into combat. Include cause in `fail` `reason` and in the next look.
4. **Name exits and how to use them.** "The door on the right leads somewhere; press up while your feet are at its base." Distinguish a door that leads nowhere (the arrival door). Say which screen edges lead to which rooms. In a game with unexplored ground, list the nearest places where it begins and how many steps away they are on foot, worked out from what the player has seen only; a sighted player sees them at once.
5. **Depth cues for 2.5D.** Ambiguity kills: Hawkthorne's "up walks toward the back wall" did not say that UP moves you into the room and the exit is on the back wall; "on a step a little above you" did not say whether to jump. Write the verb and the consequence: "UP moves you away from the camera (deeper into the room). The exit door is on the back wall; walk up until your feet reach its base."
6. **Grids and positions.** A small ASCII view with a legend (`@` you, `#` solid, `:` pit, `g` goomba) read well for Mari0 and SDLPoP. State grid dimensions and your cell. Keep `Pits:` lines consistent with the grid (columns as grid ranges); "same height" is too coarse to plan a jump, so give rows or tile offsets for threats.
7. **Say what is invisible to the player but still relevant.** The respawn delay (after "dead", `wait-until respawn` or about 480 ticks); running momentum overshoot; that the game over screen needs a button; that a potion's effect is unknown (blind never says what a potion does); that a press only counts after a release (Cave Story's `<NOD` ignores a press on the tick after a page finishes: read the engine's own edge memory and word the line from it).
8. **No hidden-state leaks in blind mode.** No AI state, timers, true potion effect, off-screen enemies, exact RNG seed. If a human cannot read it from the screen, it belongs in assisted.
9. **Keep it short and stable.** The same situation should read the same on every look; agents diff outputs mentally. One line per fact, fixed order (status, view, nearby, blockers, exits). Use units the agent can act on (tiles, columns, seconds, ticks) and put the scale in `hints`.
10. **If the screen shows nothing, the view says nothing about the world.** While faded out, blind hides the map, entities and stance; only the text box is visible. Never let the player glyph overwrite the terrain it stands in; state that terrain (water, ladder, slope) in words (NXEngine's `@` hid `~`, and agents could not climb out of a pool).
11. **Platformers: say what is reachable.** Ledges one jump reaches (from a jump height measured with a script, not guessed), holes along the row with width and depth, headroom over the real hitbox. Measure jump height and run speed before writing hints.
12. **Menus are readable.** Capture draw text for pause and title screens, mark the cursor line (the text next to an arrow image), and translate key names to protocol buttons ("Controls / > Options / Quit"). Never show "Screen: ?".

**Good and bad**

| Bad | Why | Better |
|---|---|---|
| "touching hippy" every look | no link to the damage | "hippy is touching you and hit you (-10 HP, 50 left)" on the tick it happens; afterwards "hippy 2 tiles right, will hit again if you stay" |
| "up walks toward the back wall" | verb without consequence or goal | "UP moves you deeper into the room, not up. The exit door is on the back wall; reach its base with your feet." |
| "on a step a little above you" | jump or not? | "a step 1 tile above you on your right; jump to climb it" |
| "plain floor to the room edge; left edge -> room 5" | hides the closed gate | "closed gate at the left edge; the way left is blocked" |
| "Mario is dead." then nothing happens on short steps | hidden delay | "Mario is dead. Respawn in about 7 s of game time; `wait 480`." |
| "Pits: 1 right, 1 wide" while over the gap | disagrees with the grid | pits as grid column ranges, same coordinates as the map |
| "Dying 3 times restarts the level" | the player sees GAME OVER | state the game-over screen, and show lives in blind (the HUD shows them) |
| a hippy_kill sound with the hippy still listed | no explanation | "hippy hit (takes several hits)" and show remaining hp if the HUD shows it |
