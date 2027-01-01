# SPDX-License-Identifier: Apache-2.0
# Minimal runnable Godot 4 adapter example: a deterministic counter with a seeded RNG.
extends "../../gruesight.gd"

var value: int = 0
var rng: RandomNumberGenerator = RandomNumberGenerator.new()


func hello() -> Dictionary:
	return {
		"game": "counter-godot",
		"game_version": "0.1.0",
		"tick_rate": 60,
		"screen": {"w": 320, "h": 180},
		"buttons": ["up", "down", "confirm"],
		"event_kinds": [
			{"kind": "count", "description": "counter value changed", "fields": {"value": "new counter value"}},
		],
		"capabilities": ["blind", "assisted", "state_dump"],
		"starts": ["default"],
		"continuous_starts": ["default"],
		"settings": {},
		"hints": ["up increments, down decrements, confirm resets to zero."],
	}


func reset_game(seed_val: int, _start: String, _settings: Dictionary) -> void:
	value = 0
	rng = RandomNumberGenerator.new()
	rng.seed = seed_val
	# Verify that game print() noise is isolated from the protocol wire.
	print("counter-godot reset seed=%d" % seed_val)


func step_tick(held: Array[String], previous_held: Array[String]) -> void:
	var before := value
	if pressed(held, previous_held, "confirm"):
		value = 0
	else:
		if pressed(held, previous_held, "up"):
			value += 1
		if pressed(held, previous_held, "down"):
			value -= 1
	if value != before:
		emit("count", {"value": value})


func observe(mode: String) -> Dictionary:
	var lines: Array[Dictionary] = [
		line_game("The counter shows %d." % value),
	]
	if mode == "assisted":
		lines.append(line_derived("rng_state=%d" % rng.state, "RNG internal state"))
	return {"lines": lines}


func snapshot() -> Dictionary:
	return {
		"value": value,
		"rng_seed": str(rng.seed),
		"rng_state": str(rng.state),
	}
