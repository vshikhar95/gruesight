# SPDX-License-Identifier: Apache-2.0
# Self-tests for sdk/godot/gruesight.gd and sdk/godot/onscreen.gd.
# Run: godot --headless --no-header --path sdk/godot/examples/counter --script sdk/godot/test.gd
extends SceneTree

var passed: int = 0
var failed: int = 0
var _step: int = 0
var _sdk = null
var _onscreen = null
var _cam: Camera2D = null
var _n_in: Node2D = null
var _n_out: Node2D = null
var _n_plain: Node = null
var _hud_layer: CanvasLayer = null
var _hud_node: Node2D = null


func _check(cond: bool, msg: String) -> void:
	if cond:
		passed += 1
	else:
		failed += 1
		printerr("FAIL: %s" % msg)


func _initialize() -> void:
	var my_script: Script = get_script()
	var base_dir: String = my_script.resource_path.get_base_dir()
	_sdk = load(base_dir.path_join("gruesight.gd"))
	_onscreen = load(base_dir.path_join("onscreen.gd"))
	_check(_sdk != null, "loaded gruesight.gd")
	_check(_onscreen != null, "loaded onscreen.gd")

	# Canonical dump: sorted keys, arrays, nested objects, null, bool, int, float, -0.0
	var d1: String = _sdk.canonical_dump({"b": 1, "a": [true, null, -0.0, "hi"], "c": {}, "d": []})
	var d2: String = _sdk.canonical_dump({"d": [], "c": {}, "a": [true, null, 0.0, "hi"], "b": 1})
	_check(d1 == d2, "key order and -0.0 normalize identically:\n%s\nvs\n%s" % [d1, d2])
	_check(d1.contains("a[0]=true"), "array bool leaf")
	_check(d1.contains("a[1]=null"), "array null leaf")
	_check(d1.contains("a[2]=0.0"), "-0.0 normalized to 0.0")
	_check(d1.contains("a[3]=\"hi\""), "array string leaf")
	_check(d1.contains("b=1"), "int leaf has no .0")
	_check(d1.contains("c={}"), "empty dict leaf")
	_check(d1.contains("d=[]"), "empty array leaf")
	_check(d1.sha256_text() == d2.sha256_text(), "SHA-256 hashes match")

	# Full-precision float formatting distinguishes nearby doubles
	var f1: String = _sdk.canonical_dump({"v": 1.00000000000001})
	var f2: String = _sdk.canonical_dump({"v": 1.00000000000002})
	_check(f1 != f2, "nearby floats produce distinct dumps: %s vs %s" % [f1, f2])

	# Unambiguous dictionary keys prevent path collisions
	var k_flat: String = _sdk.canonical_dump({"a.b": 1})
	var k_nested: String = _sdk.canonical_dump({"a": {"b": 1}})
	_check(k_flat != k_nested, "dotted key does not collide with nested dict: %s vs %s" % [k_flat, k_nested])
	var k_bracket: String = _sdk.canonical_dump({"a[0]": 1})
	var k_array: String = _sdk.canonical_dump({"a": [1]})
	_check(k_bracket != k_array, "bracket key does not collide with array index: %s vs %s" % [k_bracket, k_array])

	# Provenance line helpers
	var lg: Dictionary = _sdk.line_game("HP: 35/35")
	_check(lg["source"] == "game" and lg["text"] == "HP: 35/35", "line_game shape")
	var ld: Dictionary = _sdk.line_derived("dist 3", "abs(x1 - x2)")
	_check(ld["source"] == "derived" and ld["rule"] == "abs(x1 - x2)", "line_derived shape")
	var la: Dictionary = _sdk.line_authored("Shop")
	_check(la["source"] == "authored" and la["text"] == "Shop", "line_authored shape")

	# Integer validation (JSON.parse_string returns floats for numbers)
	_check(_sdk._is_nonneg_int(0) and _sdk._is_nonneg_int(42.0), "accepts 0 and integral float")
	_check(not _sdk._is_nonneg_int(-1) and not _sdk._is_nonneg_int(1.5) and not _sdk._is_nonneg_int("1"), "rejects negative, fractional, string")
	_check(_sdk._is_u32(0) and _sdk._is_u32(4294967295.0) and not _sdk._is_u32(4294967296.0), "u32 bounds")


func _process(_delta: float) -> bool:
	_step += 1
	if _step == 1:
		# SceneTree nodes and Input singleton are live during _process.
		_cam = Camera2D.new()
		_cam.position = Vector2(5000, 5000)
		root.add_child(_cam)
		_cam.make_current()
		_n_in = Node2D.new()
		_n_in.position = Vector2(5000, 5000)
		root.add_child(_n_in)
		_n_out = Node2D.new()
		_n_out.position = Vector2(99999, 99999)
		root.add_child(_n_out)
		_n_plain = Node.new()
		root.add_child(_n_plain)

		# HUD node on a separate CanvasLayer stays onscreen even when world camera moves far away.
		_hud_layer = CanvasLayer.new()
		root.add_child(_hud_layer)
		_hud_node = Node2D.new()
		_hud_node.position = Vector2(16, 16)
		_hud_layer.add_child(_hud_node)

		InputMap.add_action("gs_test_jump")
		return false

	if _step == 2:
		_check(_onscreen.compute(_n_in) == true, "onscreen detects node inside camera view")
		_check(_onscreen.compute(_n_out) == false, "onscreen detects node outside camera view")
		_check(_onscreen.compute(_n_plain) == null, "onscreen returns null for non-spatial Node")
		_check(_onscreen.compute(_hud_node) == true, "onscreen keeps CanvasLayer HUD node visible despite moved world camera")

		# Shared Godot action mapped to two logical buttons: releasing only one keeps the action pressed.
		var inst = _sdk.new()
		var bmap := {"jump_a": "gs_test_jump", "jump_b": "gs_test_jump"}
		var held_both: Array[String] = ["jump_a", "jump_b"]
		var held_one: Array[String] = ["jump_b"]
		var empty: Array[String] = []
		inst.dispatch_actions(bmap, held_both, empty)
		_check(Input.is_action_pressed("gs_test_jump"), "dispatch_actions presses action headlessly")
		inst.dispatch_actions(bmap, held_one, held_both)
		_check(Input.is_action_pressed("gs_test_jump"), "releasing one of two buttons mapped to same action keeps action pressed")
		inst.release_all_inputs()
		_check(not Input.is_action_pressed("gs_test_jump"), "release_all_inputs flushes and clears held action immediately")
		inst.free()

		var wpos: Vector2 = _sdk.canvas_to_window(root, Vector2(10, 20))
		_check(wpos == root.get_final_transform() * Vector2(10, 20), "canvas_to_window uses get_final_transform")

		InputMap.erase_action("gs_test_jump")
		_hud_node.free()
		_hud_layer.free()
		_n_in.free()
		_n_out.free()
		_n_plain.free()
		_cam.free()

		print("%d checks passed, %d failed" % [passed, failed])
		quit(0 if failed == 0 else 1)
		return true

	return false
