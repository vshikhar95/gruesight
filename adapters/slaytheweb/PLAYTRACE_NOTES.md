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

## Screen pictures

`playtrace/render.sh` shows a run's moments in the game's own web page: it replays the run, loads the state into the page in a headless browser and takes a 1280x900 picture. It needs Node 22.12 or later and Google Chrome (or `PLAYTRACE_CHROMIUM`). On first use it builds the page from a copy of the game into the playtrace cache, which downloads the game's npm packages and `playwright-core`. Upstream has no npm lock file, so those packages are the newest ones its `package.json` allows. In that copy only, `playtrace/patch.mjs` changes two lines, so the victory screen shows the reward cards the run was offered and the recorder can stand in for the page's action queue, and drops the pages other than the game. The build may send Astro's usual telemetry.

The game's background pictures include film art (one carries a Studio Ghibli watermark), which the code's licence does not cover: keep screenshots out of this repository and anything public.

A card chosen but not yet played on an enemy does not show in the picture. A tall map is shown from the top.

## A person playing

`python3 playtrace/record.py --seed N` opens the game's own page in the browser. Each choice made there is sent as the button a model would press to `playtrace session`, and the page is drawn from the state those buttons led to, so the run is an ordinary one. It is replayed at the end and its hashes compared. Undo and the console do nothing. Ctrl-C stops.

Events: `floor`, `combat_won`, `death`, `won`.

## Behaviour that is the game's own

An action that throws or returns nothing is ignored, as the game's action queue ignores it. Body Slam played with no block does nothing for this reason.

Killing the boss with a card shows no victory screen: the page shows it after one more `end_turn`. The adapter's `won` event comes at the kill.

## Not supported

| Part | Reason | What would unblock it |
|---|---|---|
| Choosing your own starting deck | a separate page of the game | a setting |
| `layout`, `entities` | not written | |

## Checked (2026-12-30, Linux x86-64)

`lint`, `lint --stress` and `lint --probes` pass. 12 whole games with random choices (2 won, 10 died) replayed in a second process with the same events and final hash. On macOS (node 26.12.1), build, fetch, `lint` with the move checks recorded on Linux, a short run, replay and three pictures pass. Node 26 warns that `module.register`, which the adapter uses, is deprecated.

At a campfire the page's "No thanks" opens the map but lets no room be chosen until one of the three choices is made. The adapter has `leave`, which moves on without one.
