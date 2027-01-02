# SPDX-License-Identifier: Apache-2.0
# Gruesight adapter for Deck Builder Tutorial (Godot 4).
# Loaded dynamically by res://gruesight/gruesight.gd after project autoloads are registered.
# Additive only: drives the game's own Run scene, UI controls, signals, RNG and tweens.
extends RefCounted

const RUN_SCENE_PATH := "res://scenes/run/run.tscn"
const WARRIOR_PATH := "res://characters/warrior/warrior.tres"

var sdk: SceneTree = null
var root: Window = null
var run_node: Run = null
var selected_card_index: int = -1
var _quiet_frames: int = 0
var _bbcode_re: RegEx = RegEx.new()
var _last_floor_emitted: int = 0
var _emitted_combat_won_floor: int = -1
var _emitted_death: bool = false
var _emitted_win: bool = false


func _init() -> void:
	_bbcode_re.compile("\\[/?[^\\]]+\\]")


func bind_sdk(tree: SceneTree) -> void:
	sdk = tree
	root = tree.root


func emit(kind: String, data: Dictionary = {}) -> void:
	if sdk != null and sdk.has_method("emit"):
		sdk.call("emit", kind, data)


func line_game(text: String) -> Dictionary:
	return {"source": "game", "text": text}


func line_derived(text: String, rule: String) -> Dictionary:
	return {"source": "derived", "text": text, "rule": rule}


func hello() -> Dictionary:
	var buttons: Array[String] = []
	for i in range(1, 11):
		buttons.append("card%d" % i)
	for i in range(1, 6):
		buttons.append("enemy%d" % i)
	for i in range(1, 8):
		buttons.append("path%d" % i)
	for i in range(1, 7):
		buttons.append("pick%d" % i)
	buttons.append_array(["end_turn", "rest", "continue", "cancel", "leave"])
	return {
		"game": "Deck Builder Tutorial",
		"game_version": "91b408b",
		"tick_rate": 10,
		"screen": {"w": 256, "h": 144},
		"buttons": buttons,
		"event_kinds": [
			{
				"kind": "floor",
				"description": "entered a room on the next floor",
				"standard": "scene",
				"fields": {"place": "floor and room label", "floor": "floor number", "room": "room type"},
			},
			{
				"kind": "combat_won",
				"description": "every enemy in the room died",
				"fields": {"floor": "floor number"},
			},
			{
				"kind": "death",
				"description": "the player died",
				"standard": "fail",
				"fields": {"challenge": "run goal", "reason": "cause of death"},
			},
			{
				"kind": "won",
				"description": "beat the boss on floor 15",
				"standard": "success",
				"fields": {"challenge": "clear the spire"},
			},
		],
		"capabilities": ["blind", "assisted", "state_dump"],
		"starts": ["warrior"],
		"continuous_starts": ["warrior"],
		"settings": {},
		"turn_based": true,
		"hints": [
			"Turn-based deck builder: each press (e.g. `press path1` or `press card1`) performs one action and settles animations.",
			"On the map press path1..pathN; in battle press card1..cardN (then enemy1..enemyN when multiple enemies are alive for single-target cards) or end_turn.",
			"After a victory press continue to open rewards, pick1..pickN to take gold/cards/relics/shop/event choices, rest at campfires, or leave to return to the map.",
		],
	}


func allow_second_reset() -> bool:
	return false


func settle_on_reset() -> bool:
	return true


func max_settle_frames() -> int:
	return 1200


func reset_game(seed_val: int, _start: String, _settings: Dictionary) -> void:
	selected_card_index = -1
	_quiet_frames = 0
	_last_floor_emitted = 0
	_emitted_combat_won_floor = -1
	_emitted_death = false
	_emitted_win = false

	# Seed both Godot's global RNG (MapGenerator, BattleStatsPool, EventRoomPool, MapRoom, Shop, Shaker)
	# and the game's RNG autoload (cards, rewards, shop prices/rolls, enemies, events).
	seed(seed_val)
	var rng_node := root.get_node_or_null("RNG")
	if rng_node != null:
		rng_node.instance = RandomNumberGenerator.new()
		rng_node.instance.seed = seed_val

	var run_packed := load(RUN_SCENE_PATH) as PackedScene
	var r := run_packed.instantiate() as Run
	var startup := RunStartup.new()
	startup.type = RunStartup.Type.NEW_RUN
	startup.picked_character = load(WARRIOR_PATH) as CharacterStats
	r.run_startup = startup
	root.add_child(r)
	sdk.current_scene = r
	run_node = r

	var events := root.get_node("Events")
	events.map_exited.connect(_on_map_exited_event)
	events.battle_over_screen_requested.connect(_on_battle_over_event)
	emit("floor", {"place": "map (floor 0)", "floor": 0, "room": "map"})


func _on_map_exited_event(room: Room) -> void:
	var rname := _room_type_name(room.type)
	var fl := run_node.map.floors_climbed if run_node != null else 0
	if fl != _last_floor_emitted:
		_last_floor_emitted = fl
		emit("floor", {"place": "floor %d (%s)" % [fl, rname], "floor": fl, "room": rname})


func _on_battle_over_event(_text: String, type: BattleOverPanel.Type) -> void:
	var fl := run_node.map.floors_climbed if run_node != null else 0
	if type == BattleOverPanel.Type.WIN:
		if _emitted_combat_won_floor != fl:
			_emitted_combat_won_floor = fl
			emit("combat_won", {"floor": fl})
	elif type == BattleOverPanel.Type.LOSE:
		if not _emitted_death:
			_emitted_death = true
			emit("death", {"challenge": "clear the spire", "reason": "health reached 0"})


func _current_view_node() -> Node:
	if run_node == null or run_node.current_view == null:
		return null
	for child in run_node.current_view.get_children():
		if is_instance_valid(child) and not child.is_queued_for_deletion():
			return child
	return null


func _battle_over_panel(battle: Battle) -> BattleOverPanel:
	if battle == null:
		return null
	return battle.get_node_or_null("BattleOverLayer/BattleOverPanel") as BattleOverPanel


func _card_rewards_overlay(reward: BattleReward) -> CardRewards:
	if reward == null:
		return null
	for child in reward.get_children():
		if child is CardRewards and is_instance_valid(child) and not child.is_queued_for_deletion() and child.visible:
			return child as CardRewards
	return null


func _phase_name() -> String:
	if run_node == null:
		return "none"
	var view := _current_view_node()
	if view == null:
		return "map"
	if view is WinScreen:
		return "won"
	if view is Battle:
		var panel := _battle_over_panel(view as Battle)
		if panel != null and panel.visible:
			return "battle_won" if panel.continue_button.visible else "dead"
		return "battle"
	if view is BattleReward:
		if _card_rewards_overlay(view as BattleReward) != null:
			return "card_rewards"
		return "reward"
	if view is Campfire:
		return "campfire"
	if view is Treasure:
		return "treasure"
	if view is Shop:
		return "shop"
	if view is EventRoom:
		return "event"
	return "unknown"


func _is_gameplay_idle() -> bool:
	if run_node == null:
		return true
	var view := _current_view_node()
	if view is WinScreen:
		return true
	if view is Battle:
		var battle := view as Battle
		var panel := _battle_over_panel(battle)
		if panel != null and panel.visible:
			return true
		if not sdk.get_processed_tweens().is_empty():
			return false
		if battle.battle_ui == null or battle.battle_ui.end_turn_button.disabled:
			return false
		if not battle.enemy_handler.acting_enemies.is_empty():
			return false
		return true
	if view is Campfire:
		var cf := view as Campfire
		if cf.animation_player != null and cf.animation_player.current_animation == "fade_out":
			return false
		return sdk.get_processed_tweens().is_empty()
	if view is Treasure:
		var tr := view as Treasure
		if tr.animation_player != null and tr.animation_player.current_animation == "open":
			return false
		return sdk.get_processed_tweens().is_empty()
	if view == null:
		if run_node.map != null and run_node.map.rooms != null:
			for mr in run_node.map.rooms.get_children():
				if mr is MapRoom and mr.animation_player != null and mr.animation_player.current_animation == "select":
					return false
		return sdk.get_processed_tweens().is_empty()
	return sdk.get_processed_tweens().is_empty()


func is_settled() -> bool:
	if _is_gameplay_idle():
		_quiet_frames += 1
		return _quiet_frames >= 2
	_quiet_frames = 0
	return false


func after_tick_settled() -> void:
	var view := _current_view_node()
	if view is WinScreen and not _emitted_win:
		_emitted_win = true
		emit("won", {"challenge": "clear the spire"})
	if _phase_name() != "battle":
		selected_card_index = -1
	else:
		var cards := _hand_cards(view as Battle)
		if selected_card_index >= cards.size():
			selected_card_index = -1


func step_tick(held: Array[String], _previous_held: Array[String]) -> void:
	_quiet_frames = 0
	# Each tick is one press (turn-based), so the same button on consecutive ticks presses again.
	# With several held (old recordings only), the first in sorted order acts, as it did when they were made.
	if held.is_empty():
		return
	_perform_button(held[0])


func _left_mouse_press() -> InputEventAction:
	var ev := InputEventAction.new()
	ev.action = "left_mouse"
	ev.pressed = true
	ev.strength = 1.0
	return ev


func _perform_button(btn: String) -> void:
	var ph := _phase_name()
	var view := _current_view_node()
	match ph:
		"map":
			if btn.begins_with("path"):
				var idx := int(btn.substr(4)) - 1
				var avail := _available_map_rooms()
				if idx >= 0 and idx < avail.size():
					avail[idx]._on_input_event(root, _left_mouse_press(), 0)
		"battle":
			var battle := view as Battle
			if btn == "cancel":
				selected_card_index = -1
			elif btn == "end_turn":
				selected_card_index = -1
				if not battle.battle_ui.end_turn_button.disabled:
					battle.battle_ui.end_turn_button.pressed.emit()
			elif btn.begins_with("card"):
				var idx := int(btn.substr(4)) - 1
				var cards := _hand_cards(battle)
				var enemies := _living_enemies(battle)
				if idx >= 0 and idx < cards.size():
					var card_ui := cards[idx]
					if card_ui.card != null and run_node.character.can_play_card(card_ui.card):
						if card_ui.card.is_single_targeted() and enemies.size() > 1:
							selected_card_index = idx
						else:
							selected_card_index = -1
							if card_ui.card.is_single_targeted():
								if enemies.is_empty():
									return
								card_ui.targets = [enemies[0]]
							else:
								card_ui.targets = [battle.player]
							card_ui.play()
			elif btn.begins_with("enemy"):
				var eidx := int(btn.substr(5)) - 1
				var cards := _hand_cards(battle)
				var enemies := _living_enemies(battle)
				if selected_card_index >= 0 and selected_card_index < cards.size() and eidx >= 0 and eidx < enemies.size():
					var card_ui := cards[selected_card_index]
					selected_card_index = -1
					if card_ui.card != null and run_node.character.can_play_card(card_ui.card):
						card_ui.targets = [enemies[eidx]]
						card_ui.play()
		"battle_won":
			if btn == "continue" or btn == "leave":
				var panel := _battle_over_panel(view as Battle)
				if panel != null and panel.continue_button.visible:
					panel.continue_button.pressed.emit()
		"card_rewards":
			var cr := _card_rewards_overlay(view as BattleReward)
			if cr != null:
				if btn == "leave" or btn == "cancel":
					cr.skip_card_reward.pressed.emit()
				elif btn.begins_with("pick"):
					var idx := int(btn.substr(4)) - 1
					if idx >= 0 and idx < cr.rewards.size():
						cr.selected_card = cr.rewards[idx]
						cr.take_button.pressed.emit()
		"reward":
			var reward := view as BattleReward
			if btn == "leave" or btn == "continue":
				reward._on_back_button_pressed()
			elif btn.begins_with("pick"):
				var idx := int(btn.substr(4)) - 1
				var btns := _reward_buttons(reward)
				if idx >= 0 and idx < btns.size():
					btns[idx].pressed.emit()
		"campfire":
			var cf := view as Campfire
			if btn == "rest" or btn == "pick1" or btn == "continue":
				if not cf.rest_button.disabled:
					cf.rest_button.pressed.emit()
		"treasure":
			var tr := view as Treasure
			if btn == "pick1" or btn == "continue":
				tr._on_treasure_chest_gui_input(_left_mouse_press())
		"shop":
			var shop := view as Shop
			if btn == "leave" or btn == "continue":
				shop._on_back_button_pressed()
			elif btn.begins_with("pick"):
				var idx := int(btn.substr(4)) - 1
				var items := _shop_items(shop)
				if idx >= 0 and idx < items.size():
					var item: Dictionary = items[idx]
					var buy_btn: Button = item["button"]
					if is_instance_valid(buy_btn) and not buy_btn.disabled:
						buy_btn.pressed.emit()
		"event":
			var ev := view as EventRoom
			if btn.begins_with("pick"):
				var idx := int(btn.substr(4)) - 1
				var btns := _event_buttons(ev)
				if idx >= 0 and idx < btns.size():
					btns[idx].pressed.emit()


# --- Live scene queries ---

func _available_map_rooms() -> Array[MapRoom]:
	var out: Array[MapRoom] = []
	if run_node == null or run_node.map == null or run_node.map.rooms == null:
		return out
	for child in run_node.map.rooms.get_children():
		if child is MapRoom and child.available and child.room != null:
			out.append(child as MapRoom)
	out.sort_custom(func(a: MapRoom, b: MapRoom) -> bool: return a.room.column < b.room.column)
	return out


func _hand_cards(battle: Battle) -> Array[CardUI]:
	var out: Array[CardUI] = []
	if battle == null or battle.battle_ui == null or battle.battle_ui.hand == null:
		return out
	for child in battle.battle_ui.hand.get_children():
		if child is CardUI and is_instance_valid(child) and not child.is_queued_for_deletion():
			out.append(child as CardUI)
	return out


func _living_enemies(battle: Battle) -> Array[Enemy]:
	var out: Array[Enemy] = []
	if battle == null or battle.enemy_handler == null:
		return out
	for child in battle.enemy_handler.get_children():
		if child is Enemy and is_instance_valid(child) and not child.is_queued_for_deletion():
			if child.stats != null and child.stats.health > 0:
				out.append(child as Enemy)
	return out


func _reward_buttons(reward: BattleReward) -> Array[RewardButton]:
	var out: Array[RewardButton] = []
	if reward == null or reward.rewards == null:
		return out
	for child in reward.rewards.get_children():
		if child is RewardButton and is_instance_valid(child) and not child.is_queued_for_deletion():
			out.append(child as RewardButton)
	return out


func _shop_items(shop: Shop) -> Array[Dictionary]:
	var out: Array[Dictionary] = []
	if shop == null:
		return out
	if shop.cards != null:
		for child in shop.cards.get_children():
			if child is ShopCard and is_instance_valid(child) and not child.is_queued_for_deletion():
				var sc := child as ShopCard
				if is_instance_valid(sc.buy_button) and not sc.buy_button.is_queued_for_deletion() and sc.card != null:
					out.append({
						"kind": "card",
						"name": sc.card.id,
						"cost": sc.gold_cost,
						"card_cost": sc.card.cost,
						"desc": _clean_text(sc.card.get_default_tooltip()),
						"affordable": not sc.buy_button.disabled,
						"button": sc.buy_button,
					})
	if shop.relics != null:
		for child in shop.relics.get_children():
			if child is ShopRelic and is_instance_valid(child) and not child.is_queued_for_deletion():
				var sr := child as ShopRelic
				if is_instance_valid(sr.buy_button) and not sr.buy_button.is_queued_for_deletion() and sr.relic != null:
					out.append({
						"kind": "relic",
						"name": sr.relic.relic_name,
						"cost": sr.gold_cost,
						"desc": _clean_text(sr.relic.tooltip),
						"affordable": not sr.buy_button.disabled,
						"button": sr.buy_button,
					})
	return out


func _event_buttons(ev: Node) -> Array[EventRoomButton]:
	var out: Array[EventRoomButton] = []
	_collect_event_buttons(ev, out)
	return out


func _collect_event_buttons(node: Node, out: Array[EventRoomButton]) -> void:
	for child in node.get_children():
		if child is EventRoomButton:
			var b := child as EventRoomButton
			if b.visible and not b.disabled:
				out.append(b)
		_collect_event_buttons(child, out)


func _clean_text(raw: String) -> String:
	return _bbcode_re.sub(raw, "", true).replace("\n", " ").strip_edges()


func _room_type_name(rt: Room.Type) -> String:
	match rt:
		Room.Type.MONSTER:
			return "monster"
		Room.Type.TREASURE:
			return "treasure"
		Room.Type.CAMPFIRE:
			return "campfire"
		Room.Type.SHOP:
			return "shop"
		Room.Type.BOSS:
			return "boss"
		Room.Type.EVENT:
			return "event"
		_:
			return "unknown"


func _enemy_display_name(enemy: Enemy) -> String:
	if enemy != null and enemy.stats != null and enemy.stats.ai != null:
		var path := enemy.stats.ai.resource_path
		if path != "":
			var base := path.get_file().get_basename()
			for suffix in ["_enemy_ai", "_ai"]:
				if base.ends_with(suffix):
					base = base.substr(0, base.length() - suffix.length())
			var words := base.split("_", false)
			var titled: PackedStringArray = []
			for w in words:
				titled.append(w.capitalize())
			if not titled.is_empty():
				return " ".join(titled)
	return String(enemy.name) if enemy != null else "Enemy"


func _intent_text(enemy: Enemy) -> String:
	if enemy.current_action == null or enemy.current_action.intent == null:
		return "unknown"
	var intent := enemy.current_action.intent
	var icon_path := intent.icon.resource_path if intent.icon != null else ""
	var kind := "action"
	if icon_path.ends_with("attack_negative.png"):
		kind = "attack+debuff"
	elif icon_path.ends_with("tile_0103.png"):
		kind = "attack"
	elif icon_path.ends_with("tile_0101.png") or icon_path.ends_with("tile_0102.png"):
		kind = "block"
	elif icon_path.ends_with("tile_0127.png"):
		kind = "buff"
	var num := str(intent.current_text).strip_edges()
	return "%s %s" % [kind, num] if num != "" else kind


func _statuses_summary(sh: StatusHandler) -> String:
	if sh == null:
		return ""
	var parts: PackedStringArray = []
	for child in sh.get_children():
		if child is StatusUI and is_instance_valid(child) and not child.is_queued_for_deletion():
			var st: Status = child.status
			if st == null:
				continue
			if st.stack_type == Status.StackType.DURATION:
				parts.append("%s(%d)" % [st.id, st.duration])
			elif st.stack_type == Status.StackType.INTENSITY:
				parts.append("%s(%d)" % [st.id, st.stacks])
			else:
				parts.append(st.id)
	return ", ".join(parts)


func _relic_names() -> PackedStringArray:
	var out: PackedStringArray = []
	if run_node == null or run_node.relic_handler == null:
		return out
	for r in run_node.relic_handler.get_all_relics():
		out.append(r.relic_name)
	return out


# --- Perception (blind and assisted) ---

func observe(mode: String) -> Dictionary:
	var lines: Array[Dictionary] = []
	if run_node == null:
		lines.append(line_game("No active run."))
		return {"lines": lines}

	var ch := run_node.character
	var fl := run_node.map.floors_climbed
	var relics := _relic_names()
	var relic_str := (", relics: " + ", ".join(relics)) if not relics.is_empty() else ""
	lines.append(line_game("Floor %d of %d. %s: %d/%d HP, %d gold%s." % [
		fl, MapGenerator.FLOORS, ch.character_name, maxi(ch.health, 0), ch.max_health, run_node.stats.gold, relic_str
	]))

	var ph := _phase_name()
	var view := _current_view_node()
	match ph:
		"map":
			var avail := _available_map_rooms()
			for i in range(avail.size()):
				var rm := avail[i].room
				lines.append(line_game("path%d: %s (column %d)" % [i + 1, _room_type_name(rm.type), rm.column]))
			lines.append(line_derived("Map (upcoming floors: [col] type -> next cols):", "visible map graph from current floor"))
			var start_row := fl
			for row in range(start_row, mini(start_row + 5, run_node.map.map_data.size())):
				var row_parts: PackedStringArray = []
				for rm: Room in run_node.map.map_data[row]:
					if rm.type == Room.Type.NOT_ASSIGNED:
						continue
					var next_cols: PackedStringArray = []
					var seen_cols: Dictionary = {}
					for nr: Room in rm.next_rooms:
						if not seen_cols.has(nr.column):
							seen_cols[nr.column] = true
							next_cols.append(str(nr.column))
					var arrow := (" -> " + ",".join(next_cols)) if not next_cols.is_empty() else ""
					row_parts.append("[%d] %s%s" % [rm.column, _room_type_name(rm.type), arrow])
				if not row_parts.is_empty():
					lines.append(line_game("  floor %d: %s" % [row + 1, "; ".join(row_parts)]))
		"battle":
			var battle := view as Battle
			var p_statuses := _statuses_summary(battle.player.status_handler) if is_instance_valid(battle.player) else ""
			var p_status_str := (", " + p_statuses) if p_statuses != "" else ""
			lines.append(line_game("Battle: Block %d%s. Mana %d/%d. Draw %d, discard %d." % [
				ch.block, p_status_str, ch.mana, ch.max_mana, ch.draw_pile.cards.size(), ch.discard.cards.size()
			]))
			var enemies := _living_enemies(battle)
			for i in range(enemies.size()):
				var e := enemies[i]
				var est := _statuses_summary(e.status_handler)
				var est_str := (", " + est) if est != "" else ""
				lines.append(line_game("enemy%d: %s, %d/%d HP, %d block%s. Intent: %s." % [
					i + 1, _enemy_display_name(e), e.stats.health, e.stats.max_health, e.stats.block, est_str, _intent_text(e)
				]))
			var cards := _hand_cards(battle)
			for i in range(cards.size()):
				var c := cards[i].card
				var playable := ch.can_play_card(c)
				var tgt := "single enemy" if c.is_single_targeted() else "auto"
				var desc := _clean_text(c.get_updated_tooltip(battle.player.modifier_handler, null))
				lines.append(line_game("card%d: %s (cost %d, %s): %s%s" % [
					i + 1, c.id, c.cost, tgt, desc, "" if playable else " [not enough mana]"
				]))
			if selected_card_index >= 0 and selected_card_index < cards.size():
				lines.append(line_derived("%s is selected: press enemy1..enemy%d to target, or cancel." % [
					cards[selected_card_index].card.id, enemies.size()
				], "selected single-target card awaiting target"))
			else:
				lines.append(line_derived("Play a card (card1..card%d) or end_turn." % cards.size(), "available battle actions"))
		"battle_won":
			lines.append(line_game("Victorious! Press continue to collect rewards."))
		"dead":
			lines.append(line_game("Game Over! You died on floor %d." % fl))
		"won":
			lines.append(line_game("The %s is victorious! You cleared the spire." % ch.character_name))
		"reward":
			var reward := view as BattleReward
			lines.append(line_game("Rewards:"))
			var btns := _reward_buttons(reward)
			for i in range(btns.size()):
				lines.append(line_game("pick%d: %s" % [i + 1, btns[i].reward_text]))
			if btns.is_empty():
				lines.append(line_game("No rewards left. Press leave to return to the map."))
			else:
				lines.append(line_derived("Press pick1..pick%d to claim a reward, or leave to return to the map." % btns.size(), "available reward choices"))
		"card_rewards":
			var cr := _card_rewards_overlay(view as BattleReward)
			lines.append(line_game("Choose a card to add to your deck (or leave to skip):"))
			for i in range(cr.rewards.size()):
				var c := cr.rewards[i]
				lines.append(line_game("pick%d: %s (cost %d): %s" % [
					i + 1, c.id, c.cost, _clean_text(c.get_default_tooltip())
				]))
		"campfire":
			lines.append(line_game("Campfire: press rest to heal +30%% HP (+%d HP)." % ceili(ch.max_health * 0.3)))
		"treasure":
			lines.append(line_game("Treasure room: a closed chest sits before you. Press pick1 (or continue) to open it."))
		"shop":
			var shop := view as Shop
			lines.append(line_game("Shop (gold %d):" % run_node.stats.gold))
			var items := _shop_items(shop)
			for i in range(items.size()):
				var it: Dictionary = items[i]
				var status := "" if it["affordable"] else " [cannot afford]"
				if it["kind"] == "card":
					lines.append(line_game("pick%d: [card] %s (%d gold, cost %d): %s%s" % [
						i + 1, it["name"], it["cost"], it["card_cost"], it["desc"], status
					]))
				else:
					lines.append(line_game("pick%d: [relic] %s (%d gold): %s%s" % [
						i + 1, it["name"], it["cost"], it["desc"], status
					]))
			lines.append(line_derived("Press pick1..pick%d to buy an item, or leave to return to the map." % items.size(), "available shop actions"))
		"event":
			var ev := view as EventRoom
			lines.append(line_game("Event room: %s" % ev.name))
			var btns := _event_buttons(ev)
			for i in range(btns.size()):
				lines.append(line_game("pick%d: %s" % [i + 1, btns[i].text.replace("\n", " ").strip_edges()]))

	if ph != "dead" and ph != "won":
		var deck_names: Array[String] = []
		for c in ch.deck.cards:
			deck_names.append(c.id)
		deck_names.sort()
		lines.append(line_game("Deck (%d): %s." % [deck_names.size(), ", ".join(deck_names)]))

	if mode == "assisted":
		var rng_node := root.get_node_or_null("RNG")
		var rng_state := str(rng_node.instance.state) if rng_node != null and rng_node.instance != null else "none"
		lines.append(line_derived("phase=%s floor=%d rng_state=%s" % [ph, fl, rng_state], "internal adapter state"))

	return {"lines": lines}


# --- Canonical state snapshot ---

func snapshot() -> Dictionary:
	if run_node == null:
		return {"active": false}
	var rng_node := root.get_node_or_null("RNG")
	var ch := run_node.character
	var ph := _phase_name()
	var view := _current_view_node()

	var deck_ids: Array[String] = []
	for c in ch.deck.cards:
		deck_ids.append(c.id)
	var relics: Array[String] = []
	for r in run_node.relic_handler.get_all_relics():
		relics.append(r.id)

	var map_rows: Array = []
	for row in run_node.map.map_data:
		var r_out: Array = []
		for rm: Room in row:
			if rm.type == Room.Type.NOT_ASSIGNED:
				continue
			var nexts: Array[int] = []
			for nr: Room in rm.next_rooms:
				nexts.append(nr.column)
			r_out.append({
				"col": rm.column,
				"type": _room_type_name(rm.type),
				"sel": rm.selected,
				"next": nexts,
				"battle": rm.battle_stats.resource_path if rm.battle_stats != null else "",
				"event": rm.event_scene.resource_path if rm.event_scene != null else "",
			})
		map_rows.append(r_out)

	var state: Dictionary = {
		"phase": ph,
		"floor": run_node.map.floors_climbed,
		"hp": ch.health,
		"max_hp": ch.max_health,
		"block": ch.block,
		"mana": ch.mana,
		"gold": run_node.stats.gold,
		"deck": deck_ids,
		"relics": relics,
		"selected_card": selected_card_index,
		"rng_seed": str(rng_node.instance.seed) if rng_node != null and rng_node.instance != null else "",
		"rng_state": str(rng_node.instance.state) if rng_node != null and rng_node.instance != null else "",
		"map": map_rows,
	}

	if ph == "battle" or ph == "battle_won" or ph == "dead":
		var battle := view as Battle
		var hand_arr: Array = []
		for cui in _hand_cards(battle):
			hand_arr.append({"id": cui.card.id, "cost": cui.card.cost})
		var draw_arr: Array[String] = []
		for c in ch.draw_pile.cards:
			draw_arr.append(c.id)
		var disc_arr: Array[String] = []
		for c in ch.discard.cards:
			disc_arr.append(c.id)
		var enemies_arr: Array = []
		for e in _living_enemies(battle):
			enemies_arr.append({
				"name": e.name,
				"hp": e.stats.health,
				"max_hp": e.stats.max_health,
				"block": e.stats.block,
				"statuses": _statuses_summary(e.status_handler),
				"intent": _intent_text(e),
			})
		state["battle"] = {
			"player_statuses": _statuses_summary(battle.player.status_handler) if is_instance_valid(battle.player) else "",
			"hand": hand_arr,
			"draw": draw_arr,
			"discard": disc_arr,
			"enemies": enemies_arr,
		}
	elif ph == "reward" or ph == "card_rewards":
		var reward := view as BattleReward
		var r_btns: Array[String] = []
		for b in _reward_buttons(reward):
			r_btns.append(b.reward_text)
		var cr := _card_rewards_overlay(reward)
		var cr_ids: Array[String] = []
		if cr != null:
			for c in cr.rewards:
				cr_ids.append(c.id)
		state["reward"] = {"buttons": r_btns, "card_choices": cr_ids}
	elif ph == "shop":
		var shop := view as Shop
		var s_items: Array = []
		for it in _shop_items(shop):
			s_items.append({"kind": it["kind"], "name": it["name"], "cost": it["cost"]})
		state["shop"] = s_items
	elif ph == "treasure":
		var tr := view as Treasure
		state["treasure_relic"] = tr.found_relic.id if tr.found_relic != null else ""
	elif ph == "event":
		var ev := view as EventRoom
		var ev_btns: Array[String] = []
		for b in _event_buttons(ev):
			ev_btns.append(b.text)
		state["event"] = {"name": ev.name, "buttons": ev_btns}

	return state
