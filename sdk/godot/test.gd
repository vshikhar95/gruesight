# SPDX-License-Identifier: Apache-2.0
# Self-tests for sdk/godot/gruesight.gd.
# Run: godot --headless --no-header --script sdk/godot/test.gd
extends SceneTree

var passed: int = 0
var failed: int = 0


func _check(cond: bool, msg: String) -> void:
	if cond:
		passed += 1
	else:
		failed += 1
		printerr("FAIL: %s" % msg)


func _initialize() -> void:
	var my_script: Script = get_script()
	var sdk_path: String = my_script.resource_path.get_base_dir().path_join("gruesight.gd")
	var sdk = load(sdk_path)
	_check(sdk != null, "loaded gruesight.gd from %s" % sdk_path)

	# Canonical dump: sorted keys, arrays, nested objects, null, bool, int, float, -0.0
	var d1: String = sdk.canonical_dump({"b": 1, "a": [true, null, -0.0, "hi"], "c": {}, "d": []})
	var d2: String = sdk.canonical_dump({"d": [], "c": {}, "a": [true, null, 0.0, "hi"], "b": 1})
	_check(d1 == d2, "key order and -0.0 normalize identically:\n%s\nvs\n%s" % [d1, d2])
	_check(d1.contains("a[0]=true"), "array bool leaf")
	_check(d1.contains("a[1]=null"), "array null leaf")
	_check(d1.contains("a[2]=0.0"), "-0.0 normalized to 0.0")
	_check(d1.contains("a[3]=\"hi\""), "array string leaf")
	_check(d1.contains("b=1"), "int leaf has no .0")
	_check(d1.contains("c={}"), "empty dict leaf")
	_check(d1.contains("d=[]"), "empty array leaf")
	_check(d1.sha256_text() == d2.sha256_text(), "SHA-256 hashes match")

	# Provenance line helpers
	var lg: Dictionary = sdk.line_game("HP: 35/35")
	_check(lg["source"] == "game" and lg["text"] == "HP: 35/35", "line_game shape")
	var ld: Dictionary = sdk.line_derived("dist 3", "abs(x1 - x2)")
	_check(ld["source"] == "derived" and ld["rule"] == "abs(x1 - x2)", "line_derived shape")
	var la: Dictionary = sdk.line_authored("Shop")
	_check(la["source"] == "authored" and la["text"] == "Shop", "line_authored shape")

	# Integer validation (JSON.parse_string returns floats for numbers)
	_check(sdk._is_nonneg_int(0) and sdk._is_nonneg_int(42.0), "accepts 0 and integral float")
	_check(not sdk._is_nonneg_int(-1) and not sdk._is_nonneg_int(1.5) and not sdk._is_nonneg_int("1"), "rejects negative, fractional, string")
	_check(sdk._is_u32(0) and sdk._is_u32(4294967295.0) and not sdk._is_u32(4294967296.0), "u32 bounds")

	print("%d checks passed, %d failed" % [passed, failed])


func _process(_delta: float) -> bool:
	quit(0 if failed == 0 else 1)
	return true
