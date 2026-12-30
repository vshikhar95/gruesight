# Playtrace adapter: Slay the Web

Drives Slay the Web, a turn-based deck builder, through the playtrace protocol without editing or copying its code. Needs Node 20.6 or later, and `npm` once, to fetch the one package the rules import (`immer`).

## How it works

| Subsystem | Coupling | What the adapter does |
|---|---|---|
| Rules | `src/game` and `src/content`, plain modules with a single state object | calls the game's own actions; no browser |
| Flow between rooms | lives in the web page (`src/ui/components`) | repeated in `playtrace/adapter.mjs`: the order of screens, the three reward cards, resting for 30% of max health, one choice per campfire |
| Input | the page uses a mouse | one button per choice (`card1`, `enemy2`, `path1`, `pick3`, `end_turn`, `rest`, ...). One tick presses the first held button once |
| Randomness | `Math.random` | replaced by a seeded generator whose state is part of the hash |
| Monsters | health and attacks are rolled when the modules load | every reset imports its own copy of the modules (`playtrace/hooks.mjs`) |
| Clock | `createdAt`, `endedAt` in the state | left out of the hash (`endedAt` only as ended or not) |

The text shows what the page shows. A monster's next attack includes its damage after weak and vulnerable, and not how many stacks of a debuff it will apply, as in the game. The pile contents the page can open are given as counts, and the deck as a list of names.

Events: `floor`, `combat_won`, `death`, `won`.

## Behaviour that is the game's own

An action that throws or returns nothing is ignored, as the game's action queue ignores it. Body Slam played with no block does nothing for this reason.

## Not supported

| Part | Reason | What would unblock it |
|---|---|---|
| Screen pictures, playtest reviews | no frame renderer yet: the real screen is a web page | a renderer that loads the page's saved state in a headless browser |
| Choosing your own starting deck | a separate page of the game | a setting |
| `layout`, `entities` | not written | |

## Checked (2026-12-30, Linux x86-64)

`lint`, `lint --stress` and `lint --probes` pass. 12 whole games with random choices (2 won, 10 died) replayed in a second process with the same events and final hash. Not yet checked on macOS.
