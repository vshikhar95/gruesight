# SPDX-License-Identifier: MIT
# SPDX-FileCopyrightText: 2025 satelliteoflove/godot-mcp contributors
# Adapted from https://github.com/satelliteoflove/godot-mcp (commit 590017fb75e4bdc70e9508252bb90610c97ea9af,
# godot/addons/godot_mcp/game_bridge/onscreen.gd) under the MIT License.
extends RefCounted

## On-screen / in-frustum detection for blind-mode entity filtering and layout.
##
## Each entity in a perception can carry an `onscreen` bool. The camera is
## always resolved from the NODE'S OWN viewport, so a node that lives inside a
## SubViewport is tested against that SubViewport's camera rather than the main
## window camera.

# Visible world-space Rect2 for a 2D viewport. Maps the viewport's screen rect
# back through the inverse canvas transform, so camera offset, zoom, position
# and drag margins are all accounted for. (Under a rotated camera this is the
# axis-aligned bounds of the visible region, which is the right approximation
# for a coarse on-screen flag.)
static func visible_world_rect_2d(viewport: Viewport) -> Rect2:
	return viewport.get_canvas_transform().affine_inverse() * viewport.get_visible_rect()

# Whether `node` is on screen. Returns a bool when it can be decided, or null
# when it cannot (no camera of the matching dimension, or the node is neither
# 2D nor 3D) so the caller can omit the field rather than report a guess.
static func compute(node: Node) -> Variant:
	var viewport := node.get_viewport()
	if viewport == null:
		return null

	# 3D: the engine's frustum test is authoritative (handles perspective and
	# orthographic projections plus the near/far planes).
	if node is Node3D:
		var cam3d := viewport.get_camera_3d()
		if cam3d == null or not cam3d.is_inside_tree():
			return null
		return cam3d.is_position_in_frustum((node as Node3D).global_position)

	# 2D: an opted-in notifier is the most accurate signal when the game has one.
	if node is VisibleOnScreenNotifier2D:
		return (node as VisibleOnScreenNotifier2D).is_on_screen()

	# 2D fallback: map the node's own canvas position into viewport coordinates so
	# both world Camera2D nodes and separate CanvasLayer HUD nodes test accurately
	# against the viewport's visible rect. Requires an active Camera2D when on the
	# default world canvas; CanvasLayer nodes always have a well-defined viewport rect.
	if node is Node2D:
		var n2d := node as Node2D
		if viewport.get_camera_2d() == null and n2d.get_canvas_transform() == viewport.get_canvas_transform():
			return null
		var vp_pos := n2d.get_global_transform_with_canvas().origin
		return viewport.get_visible_rect().has_point(vp_pos)

	return null
