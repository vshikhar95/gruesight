# Gruesight

**Gruesight lets AI agents play real games. Record every move and replay the run.**

*Named for the grue that lurks in the dark in Zork.*

A small program for each game, called an **adapter**, describes the screen in words and presses the buttons the player chooses. The game waits while the model thinks. You can use gruesight to:

- **watch how a model plays** a real game and inspect every step afterwards in a self-contained HTML viewer;
- **record deterministic, verifiable runs** with state hashes, replays, forks, and structured event traces;
- **let a model play-test your own game**, with a recording you can replay for every problem it finds.

It works with Claude, Codex, and free or local models. macOS and Linux.

## What it looks like

This is SDLPoP, an open-source port of Prince of Persia. The player holds "right" for 24 ticks, which is 2 seconds:

```text
$ gruesight act <run> hold right 24
tick 24
Level 1, room 1. Time left 59 min 57 s. Prince HP 3/3.
Prince: column 1 (0 = left edge, 9 = right edge), row 1 (0 = top, 2 = bottom), facing right, running.
Right of you (ahead): gap (no floor) 3 columns right, 1 wide, falls to the row below; wall 4 columns right
Map (row 0 top; @ you):
  0123456789
0 ..._____##
1 _@_p.#####
2 ####_pL__#

$ gruesight replay <run>
ok: replayed 24 ticks, verified 2 hashes and every tick's events
```

(Shortened: the player also gets what is behind and above, the sounds, the room's edges and a legend.) The replay presses the same buttons in a fresh copy of the game and checks that the game ends up in the same state each time.

## Try it

You need Rust 1.97.1 or newer, git, and Node 18+ (for the built-in example game).

```bash
cargo build --release
target/release/gruesight init-js /tmp/signal-crossing --example
target/release/gruesight lint /tmp/signal-crossing
target/release/gruesight new /tmp/signal-crossing --seed 17
```

Use the run directory printed by `new` to play a step, verify the replay, and open the run viewer:

```bash
target/release/gruesight act <run-dir> hold right 5
target/release/gruesight replay <run-dir>
target/release/gruesight view <run-dir>
```

`target/release/gruesight doctor` tells you what your computer still needs for real game adapters and optional tools.

Next: [play a real game, or let a model play it](docs/quickstart.md).

## Is text good enough?

In a small Brogue navigation study, the same model had 10 steps to walk to something in plain view: it reached the target in 83 of 98 starts (85%) with gruesight's text and in 47 of 98 (48%) with screenshots. That was one model, one kind of short task, and a game that suits text (and our text computes positions and distances that a screenshot player has to judge); it says nothing about fighting or finishing a game. [The report](https://github.com/vshikhar95/gruesight-experiments/tree/main/reports/brogue-text-vs-screenshot-2026-12-29) has all the limits.

## Good to know

- **It is early.** This is version 0.1. Five games have adapters: SDLPoP, Mari0, Journey to the Center of Hawkthorne, Cave Story and Brogue ([list](adapters/README.md)). The games themselves are not in this repository.
- **The text isn't perfect.** Three of the five adapters still tell the player a few things in text (and four in JSON) that aren't on the screen, such as the distance to Mari0's flagpole. [The list is here](adapters/README.md#facts-that-are-not-on-screen).
- **The code is written by AI agents**, directed by one person who does not read every line. [CONTRIBUTING.md](CONTRIBUTING.md) says what that means for you.

## Read more

| You want to | Read |
|---|---|
| Understand how it works, on one page | [docs/overview.md](docs/overview.md) |
| Play a real game or let a model play | [docs/quickstart.md](docs/quickstart.md) |
| Connect your own game | [Write an adapter](#connect-your-own-game), below |
| Look up a command | [docs/reference.md](docs/reference.md) |
| Review a game from recorded playtests | [judges/README.md](judges/README.md) |
| Understand the codebase architecture | [docs/architecture.md](docs/architecture.md) |
| Work on gruesight itself | [docs/development.md](docs/development.md) |

Multi-run experiment orchestration, preregistered study ledgers, and published study reports live in the companion repository ([gruesight-experiments](https://github.com/vshikhar95/gruesight-experiments)), which drives `gruesight` through its CLI and `--json` outputs.

## Connect your own game

This repository is also a Claude Code plugin that writes an adapter for your game, checks one (`/gruesight:validate`) or improves one (`/gruesight:refine`):

```text
/plugin install gruesight --marketplace vshikhar95/gruesight
```

Then run `/gruesight:adapter <path to your game>`. The plugin downloads the `gruesight` program on first use, so there is nothing to build. Codex finds the same skill in `.agents/skills` inside a clone of this repository. To write an adapter by hand, start with [PROTOCOL.md](PROTOCOL.md) and the JavaScript, Lua and C kits in `sdk/`.

## Licence

Made by Shikhar Varshney ([vshikhar95](https://github.com/vshikhar95)). Apache-2.0: you may use, change and share gruesight, also commercially, if you keep the licence and notices. Two adapter files are under the GPL because they adapt code from their games. [NOTICE](NOTICE) lists every exception.
