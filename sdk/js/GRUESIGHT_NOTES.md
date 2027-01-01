# Signal Crossing adapter notes

The platformer has a single fixed-rate update, one small JSON state object and no wall-clock, audio, persistence or RNG dependency during play. Its seed determines the level at reset. Node drives the same simulation and HUD functions that the browser drives at 8 Hz. The browser maps keyboard state to the three buttons. The adapter maps game return values to pickup, fall and victory events. A game-specific adapter uses 23 lines. The shared SDK implements the protocol, button-edge history and state hashing in 101 lines.

The first bring-up found that a Node readline interface could keep a pipe open after answering quit. The SDK now closes its input on quit. Early solo model tests also exposed an ambiguous screen. One model claimed victory without collecting the lantern. The HUD now labels relative directions, the water bounds and whether the beacon is lit for every player. A second exploratory model collected the lantern but failed to return it. Completion is scored by the engine's victory event.

The adapter passed all 11 contract checks and 4,096 ticks of randomized stress across three processes. The final blind playtest's nine hashes matched. The gameplay check produced six passes and ten skips for checks requiring a graphics layout, including sprite placement, overlap, contrast, coverage and layout provenance. Its 110 sampled text lines were game-sourced. This adapter supplies the text screen and objective only. Rich layout and sound need separate game hooks.

Blind play, paired planner results and replay evidence (not published)
