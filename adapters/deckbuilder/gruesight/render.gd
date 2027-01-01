# SPDX-License-Identifier: Apache-2.0
# Native Godot 4 frame renderer for Deck Builder Tutorial.
# Loads res://gruesight/adapter.gd dynamically after project autoloads are registered,
# replays inputs.jsonl, verifies every hash in hashes.jsonl, and writes <run-dir>/frames/<tick>.png.
extends "res://gruesight/gruesight.gd"

var _run_dir: String = ""
var _want_ticks: Dictionary = {}
var _want_sheet: bool = false
var _inputs: Array[Dictionary] = []
var _hashes: Dictionary = {}
var _verified_ticks: Dictionary = {}
var _captured: Array[Dictionary] = []

var _r_header: Dictionary = {}
var _r_stage: String = "init" # init, need_reset, settling_reset, stepping, done
var _r_input_idx: int = 0
var _r_frames_left: int = 0
var _r_held: Array[String] = []
var _r_settle: int = 0
var _r_failed: bool = false


func _initialize() -> void:
	var adapter_script := load("res://gruesight/adapter.gd") as Script
	if adapter_script == null:
		printerr("GRUESIGHT RENDER FAILED: could not load res://gruesight/adapter.gd")
		_r_failed = true
		_r_stage = "done"
		return
	_delegate = adapter_script.new()
	_delegate.call("bind_sdk", self)
	_build_spec()

	_run_dir = OS.get_environment("GRUESIGHT_RENDER_RUN")
	var spec_str := OS.get_environment("GRUESIGHT_RENDER_TICKS")
	_want_sheet = OS.get_environment("GRUESIGHT_RENDER_SHEET") == "1"

	if _run_dir == "":
		printerr("GRUESIGHT RENDER FAILED: GRUESIGHT_RENDER_RUN is not set")
		_r_failed = true
		_r_stage = "done"
		return

	var trace_path := _run_dir.path_join("trace.jsonl")
	var inputs_path := _run_dir.path_join("inputs.jsonl")
	var hashes_path := _run_dir.path_join("hashes.jsonl")

	var header := _read_first_json(trace_path)
	if header.is_empty():
		printerr("GRUESIGHT RENDER FAILED: could not read %s" % trace_path)
		_r_failed = true
		_r_stage = "done"
		return

	var inputs_res := _read_jsonl_strict(inputs_path)
	if not inputs_res["ok"]:
		printerr("GRUESIGHT RENDER FAILED: %s" % inputs_res["error"])
		_r_failed = true
		_r_stage = "done"
		return

	var total_ticks := 0
	for row: Dictionary in inputs_res["rows"]:
		if not row.has("frames") or not _is_nonneg_int(row["frames"]) or not (row.get("buttons", []) is Array):
			printerr("GRUESIGHT RENDER FAILED: malformed row in %s" % inputs_path)
			_r_failed = true
			_r_stage = "done"
			return
		var frames := int(row["frames"])
		var btns: Array[String] = []
		for b in row.get("buttons", []):
			btns.append(String(b))
		btns.sort()
		_inputs.append({"frames": frames, "buttons": btns})
		total_ticks += frames

	var hashes_res := _read_jsonl_strict(hashes_path)
	if not hashes_res["ok"]:
		printerr("GRUESIGHT RENDER FAILED: %s" % hashes_res["error"])
		_r_failed = true
		_r_stage = "done"
		return

	for row: Dictionary in hashes_res["rows"]:
		if not row.has("tick") or not _is_nonneg_int(row["tick"]) or not (row.get("hash") is String):
			printerr("GRUESIGHT RENDER FAILED: malformed row in %s" % hashes_path)
			_r_failed = true
			_r_stage = "done"
			return
		_hashes[int(row["tick"])] = String(row["hash"])

	if not _hashes.has(0):
		printerr("GRUESIGHT RENDER FAILED: %s is missing tick-0 hash" % hashes_path)
		_r_failed = true
		_r_stage = "done"
		return

	_want_ticks = _parse_ticks(spec_str, total_ticks)
	DirAccess.make_dir_recursive_absolute(_run_dir.path_join("frames"))

	_r_header = header
	_r_stage = "need_reset"


func _process(_delta: float) -> bool:
	if _r_stage == "done":
		quit(1 if _r_failed else 0)
		return true

	if _r_stage == "need_reset":
		tick = 0
		_previous.clear()
		_events.clear()
		_ready_for_play = true
		reset_game(int(_r_header.get("seed", 0)), String(_r_header.get("start", "warrior")), _r_header.get("settings", {}))
		_r_stage = "settling_reset"
		_r_settle = 0
		return false

	if _r_stage == "settling_reset":
		_r_settle += 1
		if not is_settled():
			if _r_settle < max_settle_frames():
				return false
			printerr("GRUESIGHT RENDER FAILED: reset (tick 0) did not settle within %d frames" % max_settle_frames())
			return _fail_render()
		if not _verify_hash(0):
			return _fail_render()
		if _want_ticks.has(0):
			if not _capture_sync(0):
				return _fail_render()
		return _advance_or_finish()

	if _r_stage == "stepping":
		_r_settle += 1
		if not is_settled():
			if _r_settle < max_settle_frames():
				return false
			printerr("GRUESIGHT RENDER FAILED: tick %d did not settle within %d frames" % [tick, max_settle_frames()])
			return _fail_render()
		after_tick_settled()
		if not _verify_hash(tick):
			return _fail_render()
		if _want_ticks.has(tick):
			if not _capture_sync(tick):
				return _fail_render()
		return _advance_or_finish()

	return false


func _capture_sync(t: int) -> bool:
	_prepare_visual_frame()
	# Draw synchronously without advancing SceneTree/_process/timers so capture
	# selection can never perturb replay timing or RNG state.
	RenderingServer.force_draw(false)
	return _save_frame(t)


func _advance_or_finish() -> bool:
	if _r_frames_left <= 0:
		while _r_input_idx < _inputs.size() and int(_inputs[_r_input_idx]["frames"]) <= 0:
			_r_input_idx += 1
		if _r_input_idx >= _inputs.size():
			for recorded_tick in _hashes.keys():
				if not _verified_ticks.has(recorded_tick):
					printerr("GRUESIGHT RENDER FAILED: recorded hash at tick %d was never reached (final tick %d)" % [int(recorded_tick), tick])
					return _fail_render()
			if _want_sheet and not _captured.is_empty():
				_write_sheet()
			_r_stage = "done"
			quit(0)
			return true
		var entry := _inputs[_r_input_idx]
		_r_input_idx += 1
		_r_frames_left = int(entry["frames"])
		_r_held = entry["buttons"]

	_r_frames_left -= 1
	tick += 1
	_emit_tick = tick
	_r_settle = 0
	var prev_copy := _previous.duplicate()
	step_tick(_r_held, prev_copy)
	_previous = _r_held.duplicate()
	_r_stage = "stepping"
	return false


func _verify_hash(t: int) -> bool:
	if not _hashes.has(t):
		return true
	var dump := canonical_dump({
		"tick": tick,
		"held": _previous,
		"game": snapshot(),
	})
	var got := dump.sha256_text()
	var want: String = _hashes[t]
	if got != want:
		printerr("GRUESIGHT RENDER FAILED: hash mismatch at tick %d (want %s, got %s)" % [t, want, got])
		return false
	_verified_ticks[t] = true
	return true


func _prepare_visual_frame() -> void:
	if _delegate != null and _delegate.has_method("_phase_name") and _delegate.call("_phase_name") == "map":
		var rn = _delegate.get("run_node")
		if rn != null and rn.map != null and rn.map.camera_2d != null:
			var target_y := clampf(-float(rn.map.floors_climbed) * 25.0, -rn.map.camera_edge_y, 0.0)
			rn.map.camera_2d.position.y = target_y


func _save_frame(t: int) -> bool:
	var tex := root.get_texture()
	if tex == null:
		printerr("GRUESIGHT RENDER FAILED: viewport texture is null at tick %d" % t)
		return false
	var img := tex.get_image()
	if img == null:
		printerr("GRUESIGHT RENDER FAILED: viewport image is null at tick %d" % t)
		return false
	var out_path := _run_dir.path_join("frames").path_join("%d.png" % t)
	var err := img.save_png(out_path)
	if err != OK:
		printerr("GRUESIGHT RENDER FAILED: save_png(%s) returned %d" % [out_path, err])
		return false
	print(out_path)
	if _want_sheet:
		_captured.append({"tick": t, "image": img})
	return true


func _write_sheet() -> void:
	var count := _captured.size()
	var cols := mini(4, count)
	var rows := ceili(float(count) / float(cols))
	var first: Image = _captured[0]["image"]
	var w := first.get_width()
	var h := first.get_height()
	var pad := 4
	var sheet := Image.create_empty(cols * w + (cols + 1) * pad, rows * h + (rows + 1) * pad, false, first.get_format())
	sheet.fill(Color(0.1, 0.1, 0.12, 1.0))
	for i in range(count):
		var col := i % cols
		var row := i / cols
		var img: Image = _captured[i]["image"]
		sheet.blit_rect(img, Rect2i(0, 0, w, h), Vector2i(pad + col * (w + pad), pad + row * (h + pad)))
	sheet.save_png(_run_dir.path_join("frames").path_join("sheet.png"))


func _fail_render() -> bool:
	_r_failed = true
	_r_stage = "done"
	quit(1)
	return true


static func _read_first_json(path: String) -> Dictionary:
	var f := FileAccess.open(path, FileAccess.READ)
	if f == null:
		return {}
	var line := f.get_line().strip_edges()
	var parsed = JSON.parse_string(line)
	return parsed if parsed is Dictionary else {}


static func _read_jsonl_strict(path: String) -> Dictionary:
	var f := FileAccess.open(path, FileAccess.READ)
	if f == null:
		return {"ok": false, "error": "could not open %s" % path}
	var out: Array[Dictionary] = []
	var line_no := 0
	while not f.eof_reached():
		var raw := f.get_line()
		line_no += 1
		var line := raw.strip_edges()
		if line == "":
			continue
		var json := JSON.new()
		if json.parse(line) != OK or not (json.data is Dictionary):
			return {"ok": false, "error": "malformed JSON in %s:%d" % [path, line_no]}
		out.append(json.data as Dictionary)
	return {"ok": true, "rows": out}


static func _parse_ticks(spec: String, total: int) -> Dictionary:
	var out: Dictionary = {}
	for raw_item in spec.split(",", false):
		var item := raw_item.strip_edges()
		if item.begins_with("all/"):
			var step := maxi(int(item.substr(4)), 1)
			var t := step
			while t <= total:
				out[t] = true
				t += step
		elif item.contains("-"):
			var step := 1
			var ab := item
			if item.contains("/"):
				var parts := item.split("/")
				ab = parts[0]
				step = maxi(int(parts[1]), 1)
			var bounds := ab.split("-")
			var a := int(bounds[0])
			var b := int(bounds[1])
			var t := a
			while t <= b:
				out[t] = true
				t += step
		elif item != "":
			out[int(item)] = true
	return out
