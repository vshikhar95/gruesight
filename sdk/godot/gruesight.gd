# SPDX-License-Identifier: Apache-2.0
# Minimal Godot 4 SDK for the gruesight/1 stdio JSON-lines protocol.
# Subclass this SceneTree script in your game adapter and run via sdk/godot/run.sh
# (or `godot --headless --no-header --fixed-fps 60 --path <game> --script <adapter.gd>`).
extends SceneTree

var tick: int = 0
var _delegate: Object = null
var _spec: Dictionary = {}
var _capabilities: Array[String] = []
var _buttons_set: Dictionary = {}
var _ready_for_play: bool = false
var _previous: Array[String] = []
var _held_input_actions: Dictionary = {}
var _wire_tag: String = ""

# In-flight async SceneTree stepping state (reset settling or step ticks).
var _phase: String = "" # "", "reset_settle", "stepping"
var _pending_id: int = 0
var _step_remaining: int = 0
var _step_held: Array[String] = []
var _events: Array[Dictionary] = []
var _settle_frames: int = 0
var _emit_tick: int = 0
var _fatal_error: String = ""


# --- Override these hooks in your adapter (subclass or GRUESIGHT_ADAPTER delegate) ---

func hello() -> Dictionary:
	if _delegate != null and _delegate.has_method("hello"):
		return _delegate.call("hello")
	push_error("gruesight.gd: subclass or delegate must implement hello()")
	return {}


func reset_game(seed_val: int, start: String, settings: Dictionary) -> void:
	if _delegate != null and _delegate.has_method("reset_game"):
		_delegate.call("reset_game", seed_val, start, settings)


func step_tick(held: Array[String], previous_held: Array[String]) -> void:
	if _delegate != null and _delegate.has_method("step_tick"):
		_delegate.call("step_tick", held, previous_held)


func after_tick_settled() -> void:
	if _delegate != null and _delegate.has_method("after_tick_settled"):
		_delegate.call("after_tick_settled")


func after_reset_settled() -> void:
	if _delegate != null and _delegate.has_method("after_reset_settled"):
		_delegate.call("after_reset_settled")


func observe(mode: String) -> Variant:
	if _delegate != null and _delegate.has_method("observe"):
		return _delegate.call("observe", mode)
	return ""


func snapshot() -> Variant:
	if _delegate != null and _delegate.has_method("snapshot"):
		return _delegate.call("snapshot")
	return {}


func layout_data() -> Dictionary:
	if _delegate != null and _delegate.has_method("layout_data"):
		return _delegate.call("layout_data")
	return {}


func has_layout() -> bool:
	if _delegate != null and _delegate.has_method("has_layout"):
		return bool(_delegate.call("has_layout"))
	return false


func allow_second_reset() -> bool:
	if _delegate != null and _delegate.has_method("allow_second_reset"):
		return bool(_delegate.call("allow_second_reset"))
	return true


# Override to return false while tweens / animations / timers for the current tick are still running.
func is_settled() -> bool:
	if _delegate != null and _delegate.has_method("is_settled"):
		return bool(_delegate.call("is_settled"))
	return true


func settle_on_reset() -> bool:
	if _delegate != null and _delegate.has_method("settle_on_reset"):
		return bool(_delegate.call("settle_on_reset"))
	return false


func max_settle_frames() -> int:
	if _delegate != null and _delegate.has_method("max_settle_frames"):
		return int(_delegate.call("max_settle_frames"))
	return 600


func on_quit() -> void:
	if _delegate != null and _delegate.has_method("on_quit"):
		_delegate.call("on_quit")


# --- Helpers for adapters ---

func emit(kind: String, data: Dictionary = {}) -> void:
	_events.append({
		"tick": _emit_tick,
		"kind": kind,
		"data": data,
	})


func pressed(held: Array[String], previous_held: Array[String], button: String) -> bool:
	return held.has(button) and not previous_held.has(button)


func released(held: Array[String], previous_held: Array[String], button: String) -> bool:
	return not held.has(button) and previous_held.has(button)


# Dispatch logical Gruesight buttons to Godot InputMap actions via Input.parse_input_event(),
# driving both _input/_unhandled_input and polled Input.is_action_* headlessly.
# Computes active action sets first so two logical buttons mapped to the same action
# keep the action pressed until both are released. Held actions are tracked and released
# automatically on reset and quit so nothing latches.
func dispatch_actions(button_map: Dictionary, held: Array[String], previous_held: Array[String]) -> void:
	var prev_actions: Dictionary = {}
	for b in previous_held:
		if button_map.has(b):
			prev_actions[String(button_map[b])] = true

	var curr_actions: Dictionary = {}
	for b in held:
		if button_map.has(b):
			curr_actions[String(button_map[b])] = true

	var to_release: Array[String] = []
	for action in prev_actions.keys():
		if not curr_actions.has(action):
			to_release.append(String(action))
	to_release.sort()
	for action in to_release:
		_send_action_event(action, false)

	var to_press: Array[String] = []
	for action in curr_actions.keys():
		if not prev_actions.has(action):
			to_press.append(String(action))
	to_press.sort()
	for action in to_press:
		_send_action_event(action, true)

	if not to_release.is_empty() or not to_press.is_empty():
		Input.flush_buffered_events()


func _send_action_event(action: String, is_pressed: bool) -> void:
	var ev := InputEventAction.new()
	ev.action = action
	ev.pressed = is_pressed
	ev.strength = 1.0 if is_pressed else 0.0
	Input.parse_input_event(ev)
	if is_pressed:
		_held_input_actions[action] = true
	else:
		_held_input_actions.erase(action)


func release_all_inputs() -> void:
	if _held_input_actions.is_empty():
		return
	var actions: Array[String] = []
	for a in _held_input_actions.keys():
		actions.append(String(a))
	actions.sort()
	for action in actions:
		_send_action_event(action, false)
	Input.flush_buffered_events()


# Convert a canvas/viewport pixel coordinate into window-client coordinates for
# event-path mouse injection across stretch modes, aspect letterboxing, and content scale.
static func canvas_to_window(viewport: Viewport, canvas_pos: Vector2) -> Vector2:
	return viewport.get_final_transform() * canvas_pos


# Inject an event-path mouse button press or release at `canvas_pos`.
# Note: drives _input/_gui_input events, not polled Viewport.get_mouse_position().
static func inject_click(viewport: Viewport, canvas_pos: Vector2, button_index: MouseButton = MOUSE_BUTTON_LEFT, is_pressed: bool = true) -> void:
	var win_pos := canvas_to_window(viewport, canvas_pos)
	var ev := InputEventMouseButton.new()
	ev.button_index = button_index
	ev.pressed = is_pressed
	ev.position = win_pos
	ev.global_position = win_pos
	Input.parse_input_event(ev)


static func line_game(text: String) -> Dictionary:
	return {"source": "game", "text": text}


static func line_derived(text: String, rule: String) -> Dictionary:
	return {"source": "derived", "text": text, "rule": rule}


static func line_authored(text: String) -> Dictionary:
	return {"source": "authored", "text": text}


# --- Canonical dump and SHA-256 hashing ---

static func canonical_lines(value: Variant, prefix: String = "") -> Array[String]:
	var out: Array[String] = []
	_collect_canonical(value, prefix, out)
	return out


static func canonical_dump(value: Variant) -> String:
	return "\n".join(canonical_lines(value))


static func _collect_canonical(value: Variant, prefix: String, out: Array[String]) -> void:
	var t := typeof(value)
	match t:
		TYPE_NIL:
			out.append("%s=null" % prefix)
		TYPE_BOOL:
			out.append("%s=%s" % [prefix, "true" if value else "false"])
		TYPE_INT:
			out.append("%s=%d" % [prefix, int(value)])
		TYPE_FLOAT:
			var f := float(value)
			if is_nan(f) or is_inf(f):
				push_error("gruesight.gd: non-finite float at %s" % prefix)
				out.append("%s=ERROR_NONFINITE" % prefix)
				return
			if f == 0.0:
				f = 0.0
			out.append("%s=%s" % [prefix, JSON.stringify(f, "", true, true)])
		TYPE_STRING, TYPE_STRING_NAME:
			out.append("%s=%s" % [prefix, JSON.stringify(String(value))])
		TYPE_ARRAY, TYPE_PACKED_STRING_ARRAY, TYPE_PACKED_INT32_ARRAY, TYPE_PACKED_INT64_ARRAY, TYPE_PACKED_FLOAT32_ARRAY, TYPE_PACKED_FLOAT64_ARRAY:
			var n: int = value.size()
			if n == 0:
				out.append("%s=[]" % prefix)
				return
			for i in range(n):
				var key := "%s[%d]" % [prefix, i] if prefix != "" else "[%d]" % i
				_collect_canonical(value[i], key, out)
		TYPE_DICTIONARY:
			var d: Dictionary = value
			if d.is_empty():
				out.append("%s={}" % prefix)
				return
			var keys: Array[String] = []
			var key_map: Dictionary = {}
			for k in d.keys():
				var ks := String(k)
				keys.append(ks)
				key_map[ks] = k
			keys.sort()
			for ks in keys:
				var next_prefix := _join_dict_key(prefix, ks)
				_collect_canonical(d[key_map[ks]], next_prefix, out)
		_:
			push_error("gruesight.gd: unsupported value type %d at %s" % [t, prefix])
			out.append("%s=ERROR_TYPE_%d" % [prefix, t])


static func _is_simple_ident(s: String) -> bool:
	if s.is_empty():
		return false
	for i in range(s.length()):
		var c := s.unicode_at(i)
		var is_alpha := (c >= 65 and c <= 90) or (c >= 97 and c <= 122) or c == 95
		var is_digit := c >= 48 and c <= 57
		if i == 0:
			if not is_alpha:
				return false
		elif not (is_alpha or is_digit):
			return false
	return true


static func _join_dict_key(prefix: String, key: String) -> String:
	if _is_simple_ident(key):
		return "%s.%s" % [prefix, key] if prefix != "" else key
	return "%s[%s]" % [prefix, JSON.stringify(key)]


# --- SceneTree lifecycle ---

func _initialize() -> void:
	_wire_tag = OS.get_environment("GRUESIGHT_WIRE_TAG")
	var adapter_path := OS.get_environment("GRUESIGHT_ADAPTER")
	if adapter_path != "":
		var script := load(adapter_path) as Script
		if script == null:
			printerr("gruesight.gd: failed to load GRUESIGHT_ADAPTER=%s" % adapter_path)
			quit(1)
			return
		_delegate = script.new()
		if _delegate.has_method("bind_sdk"):
			_delegate.call("bind_sdk", self)
	_build_spec()


func _build_spec() -> void:
	var raw := hello()
	_spec = raw.duplicate(true)
	_spec["protocol"] = "gruesight/1"
	if not _spec.has("starts"):
		_spec["starts"] = ["default"]
	if not _spec.has("settings"):
		_spec["settings"] = {}
	if not _spec.has("buttons"):
		_spec["buttons"] = []
	if not _spec.has("event_kinds"):
		_spec["event_kinds"] = []
	if _spec.has("tick_rate"):
		_spec["tick_rate"] = int(_spec["tick_rate"])
	if _spec.has("screen") and _spec["screen"] is Dictionary:
		_spec["screen"] = {
			"w": int(_spec["screen"].get("w", 0)),
			"h": int(_spec["screen"].get("h", 0)),
		}
	var caps: Array[String] = []
	var seen: Dictionary = {}
	for c in ["blind", "state_dump"]:
		if not seen.has(c):
			seen[c] = true
			caps.append(c)
	for c in _spec.get("capabilities", []):
		var cs := String(c)
		if not seen.has(cs):
			seen[cs] = true
			caps.append(cs)
	if has_layout() and not seen.has("layout"):
		seen["layout"] = true
		caps.append("layout")
	_capabilities = caps
	_spec["capabilities"] = caps
	_buttons_set.clear()
	for b in _spec["buttons"]:
		_buttons_set[String(b)] = true


func _process(_delta: float) -> bool:
	if _phase == "reset_settle":
		_settle_frames += 1
		if not is_settled():
			if _settle_frames < max_settle_frames():
				return false
			_send_error(_pending_id, "internal", "reset did not settle within %d frames" % max_settle_frames())
			release_all_inputs()
			_close_wire()
			quit(1)
			return true
		_emit_tick = 0
		after_reset_settled()
		var out_events := _events.duplicate()
		_events.clear()
		_phase = ""
		_send_ok(_pending_id, {"tick": 0, "events": out_events})
	elif _phase == "stepping":
		_settle_frames += 1
		if not is_settled():
			if _settle_frames < max_settle_frames():
				return false
			_send_error(_pending_id, "internal", "tick %d did not settle within %d frames" % [tick, max_settle_frames()])
			release_all_inputs()
			_close_wire()
			quit(1)
			return true
		_emit_tick = tick
		after_tick_settled()
		_step_remaining -= 1
		if _step_remaining > 0:
			_begin_one_tick()
			return false
		var out_events := _events.duplicate()
		_events.clear()
		_phase = ""
		_send_ok(_pending_id, {"tick": tick, "events": out_events})

	# Read and dispatch synchronous commands until one needs frames or quits.
	while true:
		var line := _read_line()
		if line == "":
			_close_wire()
			return true
		var trimmed := line.strip_edges()
		if trimmed == "":
			_send_error(null, "bad_request", "empty request line")
			continue
		var json := JSON.new()
		if json.parse(trimmed) != OK:
			_send_error(null, "bad_request", "invalid JSON: %s" % json.get_error_message())
			continue
		var req = json.data
		if not (req is Dictionary) or not req.has("id") or not _is_nonneg_int(req["id"]) or not (req.get("op") is String):
			_send_error(null, "bad_request", "request requires non-negative integer id and string op")
			continue
		var id := int(req["id"])
		var op: String = req["op"]
		match op:
			"hello":
				_send_ok(id, _spec)
			"quit":
				release_all_inputs()
				on_quit()
				_send_ok(id, {})
				_close_wire()
				return true
			"reset":
				if _handle_reset(id, req):
					return false
			"step":
				if _handle_step(id, req):
					return false
			"perceive":
				_handle_perceive(id, req)
			"state_hash":
				_handle_state(id, false)
			"state_dump":
				_handle_state(id, true)
			"layout":
				_handle_layout(id)
			_:
				_send_error(id, "unknown_op", "unknown operation: %s" % op)
	return false


func _handle_reset(id: int, req: Dictionary) -> bool:
	if _ready_for_play and not allow_second_reset():
		_send_error(id, "bad_request", "second reset is not supported in this process")
		return false
	var start = req.get("start")
	if not (start is String) or not _spec["starts"].has(start):
		_send_error(id, "bad_request", "unknown start")
		return false
	var seed_raw = req.get("seed")
	if not _is_u32(seed_raw):
		_send_error(id, "bad_request", "seed must be an integer in 0..=4294967295")
		return false
	var settings = req.get("settings", {})
	if not (settings is Dictionary):
		_send_error(id, "bad_request", "settings must be an object")
		return false
	tick = 0
	_emit_tick = 0
	release_all_inputs()
	_previous.clear()
	_events.clear()
	_ready_for_play = true
	reset_game(int(seed_raw), start, settings)
	if settle_on_reset():
		_phase = "reset_settle"
		_pending_id = id
		_settle_frames = 0
		return true
	var out_events := _events.duplicate()
	_events.clear()
	_send_ok(id, {"tick": 0, "events": out_events})
	return false


func _handle_step(id: int, req: Dictionary) -> bool:
	if not _ready_for_play:
		_send_error(id, "bad_request", "reset first")
		return false
	var frames_raw = req.get("frames")
	if not _is_u32(frames_raw) or int(frames_raw) < 1:
		_send_error(id, "bad_request", "frames must be an integer >= 1")
		return false
	var buttons_raw = req.get("buttons")
	if not (buttons_raw is Array):
		_send_error(id, "bad_request", "buttons must be an array")
		return false
	var held: Array[String] = []
	var seen: Dictionary = {}
	for b in buttons_raw:
		if not (b is String) or not _buttons_set.has(b):
			_send_error(id, "bad_request", "unknown button: %s" % str(b))
			return false
		if not seen.has(b):
			seen[b] = true
			held.append(b)
	held.sort()
	_pending_id = id
	_step_remaining = int(frames_raw)
	_step_held = held
	_events.clear()
	_phase = "stepping"
	_begin_one_tick()
	return true


func _begin_one_tick() -> void:
	tick += 1
	_emit_tick = tick
	_settle_frames = 0
	var prev_copy := _previous.duplicate()
	step_tick(_step_held, prev_copy)
	_previous = _step_held.duplicate()


func _handle_perceive(id: int, req: Dictionary) -> void:
	if not _ready_for_play:
		_send_error(id, "bad_request", "reset first")
		return
	var mode = req.get("mode")
	if not (mode is String) or not _capabilities.has(mode) or (mode != "blind" and mode != "assisted"):
		_send_error(id, "bad_request", "unsupported mode")
		return
	var view = observe(mode)
	var out: Dictionary
	if view is String:
		var lines: Array[Dictionary] = []
		for t in (view as String).split("\n"):
			lines.append(line_game(t))
		out = {"lines": lines, "text": view}
	elif view is Dictionary:
		out = view.duplicate(true)
		if out.has("lines") and out["lines"] is Array:
			var joined: PackedStringArray = []
			for l in out["lines"]:
				if l is Dictionary and l.has("text"):
					joined.append(String(l["text"]))
			out["text"] = "\n".join(joined)
		elif not out.has("text"):
			out["text"] = ""
	else:
		_send_error(id, "internal", "observe() must return String or Dictionary")
		return
	out["tick"] = tick
	out["mode"] = mode
	out["t_ms"] = float(tick) * 1000.0 / float(_spec["tick_rate"])
	_send_ok(id, out)


func _handle_state(id: int, want_dump: bool) -> void:
	if not _ready_for_play:
		_send_error(id, "bad_request", "reset first")
		return
	var dump := canonical_dump({
		"tick": tick,
		"held": _previous,
		"game": snapshot(),
	})
	if want_dump:
		_send_ok(id, {"tick": tick, "dump": dump})
	else:
		_send_ok(id, {"tick": tick, "hash": dump.sha256_text()})


func _handle_layout(id: int) -> void:
	if not _ready_for_play:
		_send_error(id, "bad_request", "reset first")
		return
	if not _capabilities.has("layout"):
		_send_error(id, "unsupported", "layout unavailable")
		return
	var out := layout_data().duplicate(true)
	out["tick"] = tick
	_send_ok(id, out)


# --- Wire I/O ---

func _read_line() -> String:
	return OS.read_string_from_stdin(1048576)


func _send_ok(id: int, payload: Dictionary) -> void:
	_write_line(JSON.stringify({"id": id, "ok": payload}))


func _send_error(id: Variant, code: String, message: String) -> void:
	var obj := {"id": id, "error": {"code": code, "message": message}}
	_write_line(JSON.stringify(obj))


func _write_line(text: String) -> void:
	print(_wire_tag + text)


func _close_wire() -> void:
	pass


static func _is_nonneg_int(v: Variant) -> bool:
	var t := typeof(v)
	if t == TYPE_INT:
		return int(v) >= 0
	if t == TYPE_FLOAT:
		var f := float(v)
		return is_finite(f) and f >= 0.0 and f == floor(f)
	return false


static func _is_u32(v: Variant) -> bool:
	if not _is_nonneg_int(v):
		return false
	return int(v) <= 4294967295
