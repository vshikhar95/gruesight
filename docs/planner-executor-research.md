# Planner and executor research

Playtrace can study how an agent develops the equivalent of controller habits. The executor handles timing, held buttons, and reactions to the local game state. As it gets better at those tasks, the planner should be able to specify broader goals and intervene less often. The initial experiments use engine-derived text.

## What the player sees

An engine SDK or adapter connects the game to Playtrace's common interface. It can inspect live state in memory and translate the relevant parts into observations such as “guard approaching from the left” or “a sound played behind you,” when the game exposes those facts and the observation policy allows them. The player receives text and acts through the controller interface. Record which facts an adapter exposes so comparisons can distinguish a better policy from a richer observation.

## Planner and executor contract

The planner chooses a goal and decides when it needs revision. The executor turns the goal and recent observations into button decisions at a fixed game-tick cadence. A fine-grained goal might specify when to start and release a jump. A broader goal might say “reach the far ledge safely,” leaving the approach and timing to the executor.

`autoplay` already has a fixed-cadence policy plugin, an optional planner triggered by game events or elapsed game time, and goal and decision records. The planner sends a goal and summary. The policy chooses held buttons or a discrete action. The proposed research adds a versioned way to improve the executor between runs and a way to measure how much control the planner delegates. [Autoplay protocol](../PROTOCOL.md#autoplay)

## Approaches to compare

| Approach | What changes | What it tests |
| --- | --- | --- |
| Pretrained model in both roles | The same model serves both roles with separate prompts and cadences. Use a single-role policy as a control. | Whether splitting planning and execution helps with the same model weights. |
| Pretrained models in separate roles | Try hosted or local planners and executors at different sizes. Start with one fixed planner and swap executors, then hold the executor fixed when comparing planners. | How much model capacity each role needs, and where latency or tool reliability matters. |
| Frozen models with a notebook | Give the planner, executor, or both a versioned notebook snapshot. Compare no memory, read-only memory, and eligibility to write after play. | Whether better instructions or retrieval improve play while the executor model and skills stay fixed. |
| Planner-guided practice | The planner identifies a repeated failure, proposes a reusable skill or practice task, and asks the executor to practice it. Use outcomes or demonstrations to update a rule, a skill, or the decision model. | Whether learned reactive skills let the planner delegate more on unfamiliar attempts. |
| Teacher–student imitation | An approved teacher supplies actions or action probabilities for a student to imitate. Human demonstrations are a separate source of supervision. | Whether a smaller policy can reproduce a particular source’s choices and retain gameplay performance. Imitation can also supply examples in the practice loop. |

Record the role, model revision, runtime, and observation and memory settings for each configuration. The same model ID can appear in both roles. Treat execution location and model size as experiment variables. Replay verifies a recorded sequence of inputs. Re-running a model from the same checkpoint measures the variability of the policy itself.

Start practice with a controller rule or a reusable skill as a baseline. Then try fitting a small decision model from successful practice, human input, or planner corrections. An outcome-based variant can choose updates by task success or recovery from failure. Record which supervision each update used so you can compare it with teacher–student imitation and notebook-only learning.

## A first practice experiment

1. **Establish a baseline from fixed checkpoints.** Use a short, timing-sensitive task. Compare a fine-grained goal with a broader goal while holding the planner and executor versions, observation channels, game-tick budget, and controller cadence fixed.
2. **Practice a skill across training checkpoints.** Have the planner identify a failure and propose a reusable correction. Collect observations, held-button transitions, outcomes, and the source of any demonstrations. Update the executor between episodes and record the resulting version. Promote updates based on a validation set and retain the previous version for comparison.
3. **Test delegation on held-out attempts.** Evaluate the original and updated executor under both goal styles at matched checkpoints. Hold the planner and notebook snapshot fixed for this comparison. Score the part after each fork and group train and test data by fork lineage or level family so a copied input prefix cannot leak across splits. Measure transfer on another level before making a general claim.

Measure task success, progress, deaths, action validity, and decision latency. To measure delegation, count low-level instructions per successful attempt, planner interventions per fixed number of game ticks, and the progress made before the next intervention. The two goal styles should differ in how much controller detail they specify. A short goal can still micromanage button timing.

In a follow-up, let a pretrained planner direct training during a long-running task. It can select practice, decide when to update a skill or executor, and adjust the detail in its next goal. Log each proposed update, the evidence and executor versions, the validation outcome, and the first tick at which a new version took effect. Compare this with a frozen executor and with memory updates alone. Improvement across those rounds is a separate result from the fixed-planner comparison.

The existing imitation export provides a starting point for logged action examples. It can be paired with engine outcomes and, where permitted, human or model demonstrations. Keep planner goals, model decisions, applied inputs, and outcome labels identifiable, since each supports a different kind of evaluation. [Imitation export](../PROTOCOL.md#imitation-export)

## Model viability and offline review

Compare hosted and local models on matched long-running tasks, using the same engine-derived text and action budget. Report task completion and sustained progress alongside interventions, invalid inputs, time, and cost. This can identify the smallest local setup that meets a specific playtesting target for a game and observation profile.

Evaluate media review separately. Give a human or appropriately prompted model a still, audio excerpt, replay clip, trace, or permitted transcript, depending on the rubric. For example, a judge could review animation continuity from video or check whether a sound cue is audible at the intended moment. Compare its findings with human judgments on the same evidence and check what it misses.
