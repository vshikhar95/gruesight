/*
 * SPDX-License-Identifier: GPL-3.0-or-later
 * Copyright (C) 2013-2025 Dávid Nagy (the adapted parts), 2026 The gruesight authors
 *
 * begin_game(), setup_level() and one_frame() are adapted from init_game(), play_level() and
 * play_level_2() in SDLPoP's src/seg003.c (waits and cutscenes removed, 2026), so this file is
 * under SDLPoP's licence, not gruesight's Apache-2.0.
 *
 * gruesight adapter for SDLPoP.
 *
 * Speaks gruesight/1 (JSON lines) on a private copy of stdout. The game is linked in as
 * object files and driven frame by frame: one protocol tick == one iteration of
 * play_level_2()'s main loop (a 12 Hz game tick). Input goes through the game's own
 * replay path (moves[] / do_replay_move), which is also what makes it headless and
 * deterministic: no sound playback, no waits, no cutscenes.
 *
 * Compiled with the game's own headers; seg000.c is compiled with
 *   -Dinit_game=gs_init_game -Dend_replay=gs_end_replay
 * (see run.sh) so that we can take over the main loop. No game source is edited.
 */
#include "common.h"
#include <setjmp.h>
#include <stdarg.h>
#include <ctype.h>
#include <math.h>
#include <fcntl.h>
#include <time.h>
#include <unistd.h>

/* ---- game symbols that data.h / proto.h do not declare ---- */
extern jmp_buf setjmp_buf;     /* seg000.c: target of start_game()'s longjmp */
extern word first_start;       /* seg000.c */
extern byte moves[];           /* replay.c */
extern int quick_process(int (*process_func)(void *data, size_t data_size)); /* seg000.c */
extern word is_blind_mode;

/* ---- protocol output ---- */
static FILE *pout;

static char *ob; static size_t on, ocap;
static void ob_reset(void) { on = 0; if (!ob) { ocap = 1 << 16; ob = malloc(ocap); } ob[0] = 0; }
static void ob_need(size_t n) { while (on + n + 1 > ocap) { ocap *= 2; ob = realloc(ob, ocap); } }
static void ps(const char *s) { size_t n = strlen(s); ob_need(n); memcpy(ob + on, s, n + 1); on += n; }
static void pf(const char *fmt, ...) {
	char tmp[1024]; va_list ap; va_start(ap, fmt);
	int n = vsnprintf(tmp, sizeof tmp, fmt, ap); va_end(ap);
	if (n >= (int)sizeof tmp) { char *big = malloc(n + 1); va_start(ap, fmt); vsnprintf(big, n + 1, fmt, ap); va_end(ap); ps(big); free(big); }
	else ps(tmp);
}
static void pjs(const char *s) { /* JSON string */
	ps("\"");
	for (; *s; s++) {
		unsigned char c = (unsigned char)*s;
		if (c == '"') ps("\\\""); else if (c == '\\') ps("\\\\"); else if (c == '\n') ps("\\n");
		else if (c < 0x20) pf("\\u%04x", c);
		else { char b[2] = {(char)c, 0}; ps(b); }
	}
	ps("\"");
}

/* ---- tiny JSON reader (requests are small) ---- */
typedef struct jv { int t; double n; char *s; struct jv **kid; char **key; int nk; } jv; /* t: 0 null 1 bool 2 num 3 str 4 arr 5 obj */
static const char *jp;
static void jws(void) { while (*jp == ' ' || *jp == '\t' || *jp == '\n' || *jp == '\r') jp++; }
static jv *jnew(int t) { jv *v = calloc(1, sizeof *v); v->t = t; return v; }
static void jadd(jv *a, const char *key, jv *v) {
	a->kid = realloc(a->kid, sizeof(jv *) * (a->nk + 1)); a->key = realloc(a->key, sizeof(char *) * (a->nk + 1));
	a->kid[a->nk] = v; a->key[a->nk] = key ? strdup(key) : NULL; a->nk++;
}
static char *jstr(void) { /* at opening quote */
	size_t cap = 32, n = 0; char *s = malloc(cap); jp++;
	while (*jp && *jp != '"') {
		char c = *jp++;
		if (c == '\\') {
			c = *jp++;
			switch (c) { case 'n': c = '\n'; break; case 't': c = '\t'; break; case 'r': c = '\r'; break; case 'b': c = '\b'; break; case 'f': c = '\f'; break;
				case 'u': { unsigned u = 0; for (int i = 0; i < 4 && isxdigit((unsigned char)*jp); i++, jp++) u = u * 16 + (isdigit((unsigned char)*jp) ? *jp - '0' : (tolower((unsigned char)*jp) - 'a' + 10)); c = u < 128 ? (char)u : '?'; break; }
				default: break; }
		}
		if (n + 2 > cap) { cap *= 2; s = realloc(s, cap); }
		s[n++] = c;
	}
	if (*jp == '"') jp++;
	s[n] = 0; return s;
}
static jv *jval(void) {
	jws();
	if (*jp == '{') {
		jv *o = jnew(5); jp++; jws();
		while (*jp && *jp != '}') { jws(); char *k = jstr(); jws(); if (*jp == ':') jp++; jadd(o, k, jval()); free(k); jws(); if (*jp == ',') jp++; jws(); }
		if (*jp == '}') jp++; return o;
	}
	if (*jp == '[') {
		jv *a = jnew(4); jp++; jws();
		while (*jp && *jp != ']') { jadd(a, NULL, jval()); jws(); if (*jp == ',') jp++; jws(); }
		if (*jp == ']') jp++; return a;
	}
	if (*jp == '"') { jv *v = jnew(3); v->s = jstr(); return v; }
	if (!strncmp(jp, "true", 4)) { jp += 4; jv *v = jnew(1); v->n = 1; return v; }
	if (!strncmp(jp, "false", 5)) { jp += 5; return jnew(1); }
	if (!strncmp(jp, "null", 4)) { jp += 4; return jnew(0); }
	char *end; double d = strtod(jp, &end);
	if (end == jp) { jp++; return jnew(0); }
	jp = end; jv *v = jnew(2); v->n = d; return v;
}
static jv *jget(jv *o, const char *k) { if (o && o->t == 5) for (int i = 0; i < o->nk; i++) if (!strcmp(o->key[i], k)) return o->kid[i]; return NULL; }
static void jfree(jv *v) { if (!v) return; for (int i = 0; i < v->nk; i++) { jfree(v->kid[i]); free(v->key[i]); } free(v->kid); free(v->key); free(v->s); free(v); }

/* ---- adapter state ---- */
#define TICK_RATE 12
enum { BTN_LEFT, BTN_RIGHT, BTN_UP, BTN_DOWN, BTN_SHIFT, NBTN };
static const char *btn_names[NBTN] = {"left", "right", "up", "down", "shift"};

static jmp_buf boot_jb;
static int booted, reset_done, finished;
static long tick;
static int start_n;            /* level the run started on */
static int level_number;       /* what play_level()'s level_number holds */
static unsigned held_prev;     /* buttons held on the previous tick */
static int level_gen;          /* increments on every level (re)load */
static int setup_reason;       /* 0 start, 1 next level, 2 restart, 3 restart after game over */
static unsigned reset_seed;
static long last_airborne = -100;

void gs_init_game(int level) { (void)level; longjmp(boot_jb, 1); }
void gs_end_replay(void) { longjmp(setjmp_buf, 2); }

/* ---- observation snapshot for event diffing ---- */
typedef struct obs {
	int level, gen, room, kalive, hp, hpmax, ghp, ghpmax, feather, upside, sword, gpresent, galive;
	int gcharid, grow, gcol, kcol, krow;
	byte fg[720], bg[720];
} obs;
static obs prev;

static int guard_present(void) {
	return Guard.room == Kid.room && Guard.room != 0 && Guard.direction != dir_56_none && Guard.alive < 0;
}
static void snap(obs *o) {
	o->level = current_level; o->gen = level_gen; o->room = Kid.room; o->kalive = Kid.alive;
	o->hp = hitp_curr; o->hpmax = hitp_max; o->ghp = guardhp_curr; o->ghpmax = guardhp_max;
	o->feather = is_feather_fall != 0; o->upside = upside_down != 0; o->sword = have_sword != 0;
	o->gpresent = guard_present(); o->galive = Guard.alive;
	o->gcharid = Guard.charid; o->grow = Guard.curr_row; o->gcol = Guard.curr_col; o->kcol = Kid.curr_col; o->krow = Kid.curr_row;
	memcpy(o->fg, level.fg, 720); memcpy(o->bg, level.bg, 720);
}

/* ---- events ---- */
typedef struct ev { long tick; char *kind; char *data; } ev;
static ev *evs; static int nev, capev;
static void emit(long t, const char *kind, const char *fmt, ...) {
	char buf[512]; va_list ap; va_start(ap, fmt); vsnprintf(buf, sizeof buf, fmt, ap); va_end(ap);
	if (nev == capev) { capev = capev ? capev * 2 : 64; evs = realloc(evs, capev * sizeof *evs); }
	evs[nev].tick = t; evs[nev].kind = strdup(kind); evs[nev].data = strdup(buf); nev++;
}
static void ev_clear(void) { for (int i = 0; i < nev; i++) { free(evs[i].kind); free(evs[i].data); } nev = 0; }

static const char *gs_sound_names[57] = {
	"fell_to_death", "falling", "tile_crashing", "button_pressed", "gate_closing", "gate_opening", "gate_closing_fast", "gate_stop",
	"bumped", "grab", "sword_vs_sword", "sword_moving", "guard_hurt", "kid_hurt", "leveldoor_closing", "leveldoor_sliding",
	"medium_land", "soft_land", "drink", "draw_sword", "loose_shake_1", "loose_shake_2", "loose_shake_3", "footstep",
	"death_regular", "presentation", "embrace", "cutscene", "death_in_fight", "meet_jaffar", "big_potion", "?",
	"shadow_music", "small_potion", "?", "cutscene_8_9", "out_of_time", "victory", "blink", "low_weight",
	"cutscene_12", "end_level_music", "?", "victory_jaffar", "skel_alive", "jump_through_mirror", "chomped", "chomper",
	"spiked", "spikes", "story_2", "princess_door", "story_4", "story_3", "intro_music", "story_1", "ending_music"};

static const char *charname(int id) {
	switch (id) { case charid_1_shadow: return "shadow"; case charid_2_guard: return "guard"; case charid_3: return "fat guard";
		case charid_4_skeleton: return "skeleton"; case charid_5_princess: return "princess"; case charid_6_vizier: return "vizier"; default: return "guard"; }
}

static void level_events(long t, const obs *o, int reason, int prev_level) {
	if (reason == 1) emit(t, "level_clear", "{\"challenge\":\"level %d\"}", prev_level);
	if (reason == 2) emit(t, "level_restart", "{\"challenge\":\"level %d\",\"reason\":\"restart\"}", o->level);
	if (reason == 3) emit(t, "level_restart", "{\"challenge\":\"level %d\",\"reason\":\"back to title, new game\"}", o->level);
	emit(t, "level_start", "{\"challenge\":\"level %d\"}", o->level);
	emit(t, "room_enter", "{\"place\":\"Level %d, room %d\",\"level\":%d,\"room\":%d}", o->level, o->room, o->level, o->room);
}

static void diff_events(long t, const obs *a, const obs *b, int new_level, int reason, int prev_level) {
	if (new_level) { level_events(t, b, reason, prev_level); return; }
	if (b->room != a->room && b->room != 0)
		emit(t, "room_enter", "{\"place\":\"Level %d, room %d\",\"level\":%d,\"room\":%d}", b->level, b->room, b->level, b->room);
	if (b->hp != a->hp || b->hpmax != a->hpmax)
		emit(t, "hp_change", "{\"hp\":%d,\"max\":%d,\"delta\":%d}", b->hp, b->hpmax, b->hp - a->hp);
	if (b->hpmax > a->hpmax) emit(t, "potion", "{\"effect\":\"life\"}");
	if (b->feather && !a->feather) emit(t, "potion", "{\"effect\":\"feather fall\"}");
	if (b->upside != a->upside) emit(t, "potion", "{\"effect\":\"inversion\"}");
	if (b->sword && !a->sword) emit(t, "sword_pickup", "{}");
	if (b->ghp != a->ghp && b->gpresent) emit(t, "guard_hp_change", "{\"hp\":%d,\"max\":%d}", b->ghp, b->ghpmax);
	if (b->gpresent && !a->gpresent) {
		int dx = (Guard.x - 58) * 320 / 140;
		const char *from = Guard.curr_col <= 0 ? "left edge" : Guard.curr_col >= 9 ? "right edge" : NULL;
		(void)dx;
		if (from) emit(t, "guard_enter", "{\"actor\":\"%s\",\"from\":\"%s\",\"hp\":%d}", charname(b->gcharid), from, b->ghp);
		else emit(t, "guard_enter", "{\"actor\":\"%s\",\"hp\":%d}", charname(b->gcharid), b->ghp);
	}
	if (!b->gpresent && a->gpresent) {
		if (b->room != a->room) emit(t, "guard_exit", "{\"actor\":\"%s\",\"to\":\"another room\"}", charname(a->gcharid));
		else emit(t, "guard_exit", "{\"actor\":\"%s\",\"to\":\"%s\"}", charname(a->gcharid), b->galive < 0 ? "out of sight" : "defeated");
	}
	for (int i = 0; i < 720; i++) { /* gates */
		if ((a->fg[i] & 0x1f) == tiles_4_gate && (b->fg[i] & 0x1f) == tiles_4_gate) {
			if (a->bg[i] == 0 && b->bg[i] > 0) emit(t, "gate_open", "{\"room\":%d,\"col\":%d,\"row\":%d}", i / 30 + 1, i % 10, (i % 30) / 10);
			if (a->bg[i] > 0 && b->bg[i] == 0) emit(t, "gate_close", "{\"room\":%d,\"col\":%d,\"row\":%d}", i / 30 + 1, i % 10, (i % 30) / 10);
		}
	}
	if (b->kalive >= 0 && a->kalive < 0) {
		const char *why = "unknown";
		if (Kid.frame == frame_177_spiked) why = "spikes";
		else if (Kid.frame == frame_178_chomped) why = "chomper";
		else if (Kid.room == 0 || tick - last_airborne <= 4) why = "fell";
		else if (a->gpresent || b->gpresent) why = "guard";
		emit(t, "death", "{\"challenge\":\"level %d\",\"reason\":\"%s\"}", b->level, why);
	}
}

/* ---- the game loop, owned by us ---- */
static void begin_game(int level) { /* body of init_game() */
	if (offscreen_surface) { free_surface(offscreen_surface); offscreen_surface = NULL; }
	offscreen_surface = make_offscreen_buffer(&rect_top);
	load_kid_sprite();
	text_time_remaining = 0; text_time_total = 0; is_show_time = 0; checkpoint = 0; upside_down = 0; resurrect_time = 0;
	if (!dont_reset_time) { rem_min = custom->start_minutes_left; rem_tick = custom->start_ticks_left; hitp_beg_lev = custom->start_hitp; }
	need_level1_music = (level == custom->intro_music_level);
	level_number = level;
}

static void setup_level(void) { /* the loop head of play_level(), cutscenes skipped like replays do */
	int n = level_number;
	if (n != current_level) load_lev_spr(n);
	load_level(); pos_guards(); clear_coll_rooms(); clear_saved_ctrl();
	drawn_room = 0; mobs_count = 0; trobs_count = 0; next_sound = -1; holding_sword = 0; grab_timer = 0; can_guard_see_kid = 0;
	united_with_shadow = 0; flash_time = 0; leveldoor_open = 0; demo_index = 0; demo_time = 0; guardhp_curr = 0; hitp_delta = 0;
	Guard.charid = charid_2_guard; Guard.direction = dir_56_none;
	do_startpos();
	have_sword = (n == 0 || n >= custom->have_sword_from_level);
	find_start_level_door();
	stop_sounds();
	draw_level_first();
	show_copyprot(0);
	level_gen++;
}

static unsigned move_bits(unsigned held) {
	int x = (held & (1u << BTN_LEFT)) ? -1 : (held & (1u << BTN_RIGHT)) ? 1 : 0;
	int y = (held & (1u << BTN_UP)) ? -1 : (held & (1u << BTN_DOWN)) ? 1 : 0;
	int shift = (held & (1u << BTN_SHIFT)) != 0;
	unsigned special = 0;
	if (Kid.alive > 6 && rem_min != 0 && shift && current_level != 15) special = MOVE_RESTART_LEVEL; /* Ctrl+A on shift while dead */
	else if (need_level1_music == 2 || is_feather_fall > 225) special = MOVE_EFFECT_END;              /* music stopped */
	return ((unsigned)x & 3) | (((unsigned)y & 3) << 2) | ((unsigned)shift << 4) | (special << 5);
}

static int check_headless(void) { return !check_sound_playing(); }

static void one_frame(int *reason, int *prev_level) {
	*reason = -1;
	if (Kid.sword == sword_2_drawn) set_timer_length(timer_1, custom->fight_speed);
	else set_timer_length(timer_1, custom->base_speed);
	guardhp_delta = 0; hitp_delta = 0;
	timers();
	curr_tick = 1; /* never 0 (that would reseed / restore a savestate) and never grows */
	play_frame();
	if (next_sound >= 0 && next_sound < 57) emit(tick + 1, "sound", "{\"name\":\"%s\",\"id\":%d}", gs_sound_names[next_sound], next_sound);
	if (keep_last_seed == 1) { preserved_seed = random_seed; keep_last_seed = -1; }
	if (is_restart_level) {
		is_restart_level = 0;
		free_peels();
		*prev_level = current_level; level_number = current_level; *reason = 2;
	} else if (next_level == current_level || !check_headless()) {
		draw_game_frame();
		flash_if_hurt();
		remove_flash_if_hurt();
	} else {
		stop_sounds();
		hitp_beg_lev = hitp_max; checkpoint = 0;
		if (keep_last_seed == -1) { random_seed = preserved_seed; keep_last_seed = 0; }
		free_peels();
		*prev_level = current_level; level_number = next_level; *reason = 1;
	}
}

/* Whether the message under the room is the level's name. show_level() and show_time() leave the same
 * timers; only is_show_time tells them apart, and only while the message is new: later it also marks a
 * time that is still waiting to be shown. */
static int message_is_level;
static void note_message(void) {
	if (text_time_remaining > 0 && text_time_remaining >= text_time_total - 1) message_is_level = is_show_time;
}

/* Advance one tick with the given held buttons. */
static void do_tick(unsigned held) {
	long t = tick + 1;
	if (finished) { tick = t; held_prev = held; return; }
	int reason = -1, prev_level = current_level, landed;
	obs before = prev;
	if (Kid.alive < 0 || 1) before.kalive = prev.kalive;
	if (Kid.action == actions_3_in_midair || Kid.action == actions_4_in_freefall) last_airborne = tick;
	moves[1] = (byte)move_bits(held);
	landed = setjmp(setjmp_buf);
	if (landed == 0) {
		one_frame(&reason, &prev_level);
		if (reason > 0) { setup_reason = reason; setup_level(); }
		else if (reason == 2) { setup_reason = 2; setup_level(); }
	} else {
		/* start_game() (-1) or end_replay() (2) was called from inside the frame */
		int timeout = (landed == 2 && (text_time_total == 288 || text_time_total == 36));
		int win = (landed == 2 && !timeout);
		if (win) {
			emit(t, "level_clear", "{\"challenge\":\"level %d\"}", prev.level);
			emit(t, "game_over", "{\"reason\":\"the end: the game was won\"}");
			finished = 1;
		} else {
			const char *why = timeout ? "did not press a button after dying" : (rem_min == 0 ? "time ran out" : "back to title");
			emit(t, "game_over", "{\"reason\":\"%s\"}", why);
			free_peels();
			begin_game(start_n);
			setup_reason = 3; setup_level();
			reason = 3;
		}
	}
	note_message();
	/* held_prev updates only after the tick so presses are edges */
	held_prev = held;
	tick = t;
	obs now; snap(&now);
	int new_level = now.gen != prev.gen;
	if (reason == 2 && new_level) reason = 2;
	if (!finished) diff_events(t, &before, &now, new_level, new_level ? setup_reason : -1, prev_level);
	else if (now.gen != prev.gen) { /* nothing */ }
	prev = now;
}

/* ---- hash ---- */
static uint64_t fnv;
static void fnv_bytes(const void *d, size_t n) { const unsigned char *p = d; for (size_t i = 0; i < n; i++) { fnv ^= p[i]; fnv *= 1099511628211ULL; } }
static int hash_cb(void *data, size_t size) {
	if (data == (void *)&curr_tick) return 1; /* we pin it, not part of the state */
	fnv_bytes(data, size); return 1;
}
#define H(x) fnv_bytes(&(x), sizeof(x))
static uint64_t state_hash(void) {
	fnv = 14695981039346656037ULL;
	quick_process(hash_cb);
	H(tick); H(level_gen); H(finished); H(held_prev); H(text_time_total); H(text_time_remaining); H(resurrect_time);
	H(exit_room_timer); H(different_room); H(next_room); H(is_restart_level); H(keep_last_seed); H(preserved_seed);
	H(hitp_beg_lev); H(checkpoint); H(is_show_time); H(seamless); H(mobs_count); H(trobs_count);
	return fnv;
}


/* ---- state_dump: the canonical text behind state_hash, one field per line ---- */
static const char *qnames[] = {"level", "checkpoint", "upside_down", "drawn_room", "current_level", "next_level", "mobs_count", "mobs", "trobs_count", "trobs",
	"leveldoor_open", "Kid", "hitp_curr", "hitp_max", "hitp_beg_lev", "grab_timer", "holding_sword", "united_with_shadow", "have_sword", "kid_sword_strike",
	"pickup_obj_type", "offguard", "Guard", "Char", "Opp", "guardhp_curr", "guardhp_max", "demo_index", "demo_time", "curr_guard_color", "guard_notice_timer",
	"guard_skill", "shadow_initialized", "guard_refrac", "justblocked", "droppedout", "curr_row_coll_room", "curr_row_coll_flags", "below_row_coll_room",
	"below_row_coll_flags", "above_row_coll_room", "above_row_coll_flags", "prev_collision_row", "flash_color", "flash_time", "need_level1_music", "is_screaming",
	"is_feather_fall", "last_loose_sound", "random_seed", "rem_min", "rem_tick", "control_x", "control_y", "control_shift", "control_forward", "control_backward",
	"control_up", "control_down", "control_shift2", "ctrl1_forward", "ctrl1_backward", "ctrl1_up", "ctrl1_down", "ctrl1_shift2", "curr_tick(skipped)", "torch_colors",
	"super_jump_fall", "super_jump_timer", "super_jump_room", "super_jump_col", "super_jump_row", "is_guard_notice", "can_guard_see_kid"};
static int dump_idx;
static int dump_cb(void *data, size_t size) {
	int i = dump_idx++; const char *nm = i < (int)(sizeof qnames / sizeof *qnames) ? qnames[i] : "?";
	if (data == (void *)&curr_tick) return 1;
	uint64_t keep = fnv; fnv = 14695981039346656037ULL; fnv_bytes(data, size); uint64_t h = fnv; fnv = keep;
	if (size == 1) pf("q%02d.%s=%d\n", i, nm, *(unsigned char *)data);
	else if (size == 2) pf("q%02d.%s=%d\n", i, nm, *(unsigned short *)data);
	else if (size == 4) pf("q%02d.%s=%u\n", i, nm, *(unsigned *)data);
	else if (size == sizeof(char_type)) { char_type *c = data; pf("q%02d.%s=frame %d x %d y %d dir %d col %d row %d action %d fall %d,%d room %d rep %d id %d sword %d alive %d seq %d\n", i, nm, c->frame, c->x, c->y, c->direction, c->curr_col, c->curr_row, c->action, c->fall_x, c->fall_y, c->room, c->repeat, c->charid, c->sword, c->alive, c->curr_seq); }
	else pf("q%02d.%s=size %zu hash %016llx\n", i, nm, size, (unsigned long long)h);
	return 1;
}
static void state_dump_op(void) {
	char *saved = ob; size_t sn = on, sc = ocap; ob = NULL; ocap = 0; on = 0; ob_reset();
	pf("tick=%ld\nlevel_gen=%d\nfinished=%d\nheld_prev=%u\ntext_time=%d/%d\nresurrect_time=%d\nexit_room_timer=%d\ndifferent_room=%d next_room=%d\n", tick, level_gen, finished,
	   held_prev, text_time_remaining, text_time_total, resurrect_time, exit_room_timer, different_room, next_room);
	pf("keep_last_seed=%d preserved_seed=%u\nhitp_beg_lev=%d checkpoint=%d seamless=%d\n", keep_last_seed, (unsigned)preserved_seed, hitp_beg_lev, checkpoint, seamless);
	dump_idx = 0; quick_process(dump_cb);
	for (int r = 1; r <= 24; r++) { uint64_t keep = fnv; fnv = 14695981039346656037ULL; fnv_bytes(level.fg + (r - 1) * 30, 30); uint64_t a = fnv; fnv = 14695981039346656037ULL; fnv_bytes(level.bg + (r - 1) * 30, 30); uint64_t b = fnv; fnv = keep;
		pf("room%02d.fg=%016llx bg=%016llx\n", r, (unsigned long long)a, (unsigned long long)b); }
	for (int i = 0; i < trobs_count && i < TROBS_MAX; i++) pf("trob[%d]=room %d tilepos %d type %d\n", i, trobs[i].room, trobs[i].tilepos, trobs[i].type);
	for (int i = 0; i < mobs_count && i < 14; i++) pf("mob[%d]=room %d xh %d y %d row %d speed %d type %d\n", i, mobs[i].room, mobs[i].xh, mobs[i].y, mobs[i].row, mobs[i].speed, mobs[i].type);
	char *text = strdup(ob); free(ob); ob = saved; on = sn; ocap = sc;
	ob_reset(); pf("{\"tick\":%ld,\"dump\":", tick); pjs(text); ps("}"); free(text);
}

/* ---- perception ---- */
static int tt(int room, int row, int col) { return level.fg[(room - 1) * 30 + row * 10 + col] & 0x1f; }
static int tm(int room, int row, int col) { return level.bg[(room - 1) * 30 + row * 10 + col]; }

/* What is drawn, not what is there (seg008.c get_tile_to_draw, get_loose_frame): a pressed opener
 * is drawn as plain floor while its door is held, and a loose floor moves only on some of its
 * modifier bits. */
static int opener_down(int t, int m) { return t == tiles_15_opener && get_doorlink_timer(m) > 1; }
static int loose_shaking(int m) { return get_loose_frame((byte)m) != 0; }

/* The game opens and then shuts every level door in the start room when a level loads (find_start_level_door),
 * so a level door there is the way the Prince came in, not an exit. Read from the level's own start room. */
static int is_entry_door(int room, int t) { return t == tiles_16_level_door_left && room == level.start_room; }

static char cell_char(int room, int t, int m) {
	switch (t) {
		case tiles_0_empty: case tiles_9_bigpillar_top: case tiles_12_doortop: case tiles_23_balcony_left: case tiles_24_balcony_right:
		case tiles_26_lattice_down: case tiles_27_lattice_small: case tiles_28_lattice_left: case tiles_29_lattice_right: return '.';
		case tiles_2_spike: return '^'; case tiles_3_pillar: case tiles_8_bigpillar_bottom: case tiles_25_lattice_pillar: return 'p';
		case tiles_4_gate: return m == 0 ? 'g' : m >= 188 ? 'G' : '/';
		case tiles_15_opener: return opener_down(t, m) ? '_' : 'x'; case tiles_6_closer: return 'v';
		case tiles_10_potion: return 'P'; case tiles_11_loose: return loose_shaking(m) ? 'L' : '_'; case tiles_13_mirror: return 'm';
		case tiles_16_level_door_left: case tiles_17_level_door_right: return room == level.start_room ? 'D' : 'E';
		case tiles_18_chomper: return 'C'; case tiles_20_wall: return '#'; case tiles_21_skeleton: return 'k'; case tiles_22_sword: return 'S';
		default: return '_';
	}
}
static const char *potion_name(int m) {
	switch (m >> 3) { case 1: return "small, red"; case 2: return "big, red"; case 3: return "green"; case 4: return "blue"; case 5: return "small, red"; case 6: return "grey"; default: return "empty"; }
}
static const char *potion_effect(int m) {
	switch (m >> 3) { case 1: return "health"; case 2: return "extra life"; case 3: return "feather fall"; case 4: return "inversion"; case 5: return "poison"; case 6: return "opens a door"; default: return "empty"; }
}
static const char *tile_noun(int room, int t, int m) {
	switch (t) {
		case tiles_2_spike: return "spikes";
		case tiles_4_gate: return m == 0 ? "closed gate" : m >= 188 ? "open gate" : "moving gate";
		/* the two plates are drawn differently; what each does has to be found out */
		case tiles_6_closer: return "flat pressure plate"; case tiles_15_opener: return opener_down(t, m) ? NULL : "raised pressure plate";
		case tiles_10_potion: return NULL; /* handled by caller */
		/* a loose floor is drawn exactly like any floor until it starts to shake */
		case tiles_11_loose: return loose_shaking(m) ? "shaking floor" : NULL; case tiles_13_mirror: return "mirror";
		case tiles_16_level_door_left:
			if (is_entry_door(room, t)) return m >= 43 ? "entry door (open, it shuts behind you)" : "entry door (shut)";
			return m >= 43 ? "open level exit door" : "closed level exit door";
		case tiles_18_chomper: return "chomper"; case tiles_20_wall: return "wall"; case tiles_21_skeleton: return "skeleton lying on the floor"; case tiles_22_sword: return "sword on the floor";
		default: return NULL;
	}
}

/* kept out of tile_noun: that also feeds the entity list */
static int is_pillar(int t) { return t == tiles_3_pillar || t == tiles_8_bigpillar_bottom || t == tiles_25_lattice_pillar; }

static const char *pose(void) {
	int f = Kid.frame, a = Kid.action;
	if (Kid.alive >= 0) return Kid.alive > 6 ? "dead" : "dying";
	if (Kid.sword == sword_2_drawn) return "fighting (sword drawn)";
	if (a == actions_4_in_freefall || (f >= 102 && f <= 106)) return "falling";
	if (a == actions_2_hang_climb || a == actions_6_hang_straight || (f >= 87 && f <= 99)) return "hanging";
	if (a == actions_5_bumped) return "bumped";
	if (a == actions_99_hurt) return "hurt";
	if (f >= 135 && f <= 149) return "climbing up";
	if (f >= 109 && f <= 119) return "crouching";
	if (f == 107 || f == 108) return "landing";
	if (f >= 191 && f <= 205) return "drinking";
	if (f >= 67 && f <= 86) return "jumping up";
	if ((f >= 16 && f <= 44) || a == actions_3_in_midair) return "jumping";
	if (f >= 45 && f <= 65) return "turning";
	if (f >= 1 && f <= 14) return "running";
	if (f >= 121 && f <= 132) return "stepping";
	return "standing";
}

/* The observation, line by line, each with where it comes from (PROTOCOL.md, Provenance). */
static struct { char text[1100]; const char *source, *rule; } obs_line[64];
static int obs_lines;
static void line_add(const char *source, const char *rule, const char *fmt, ...) {
	if (obs_lines >= 64) return;
	va_list ap; va_start(ap, fmt);
	vsnprintf(obs_line[obs_lines].text, sizeof obs_line[0].text, fmt, ap);
	va_end(ap);
	obs_line[obs_lines].source = source; obs_line[obs_lines].rule = rule; obs_lines++;
}
#define DERIVED(rule, ...) line_add("derived", rule, __VA_ARGS__)
#define GAME(...) line_add("game", NULL, __VA_ARGS__)
#define AUTHORED(...) line_add("authored", NULL, __VA_ARGS__)

/* The message the game is showing under the room, or NULL. Worked out from the same state seg008.c
 * and seg006.c draw it from: the level number at the start, the time left now and then, and after a death. */
static const char *bottom_message(void) {
	static char b[48];
	if (text_time_remaining <= 0) return NULL;
	if (text_time_total == 288 || text_time_total == 36) return "Press Button to Continue";
	if (text_time_total != 24 && text_time_total != 12) return NULL;
	if (message_is_level) { /* the time comes after it */
		int n = current_level == 13 ? custom->level_13_level_number : current_level;
		snprintf(b, sizeof b, "LEVEL %d", n);
	} else if (rem_min > 1) snprintf(b, sizeof b, "%d MINUTES LEFT", rem_min);
	else if (rem_min == 1) {
		int sec = (rem_tick + (text_time_total - text_time_remaining) + 1) / 12;
		snprintf(b, sizeof b, "%d SECOND%s LEFT", sec, sec == 1 ? "" : "S");
	} else if (rem_min == 0) return "TIME HAS EXPIRED!";
	else return NULL;
	return b;
}

static const char *dirword(int d, int n) { static char b[48]; snprintf(b, sizeof b, "%d column%s %s", n, n == 1 ? "" : "s", d < 0 ? "left" : "right"); return b; }

static void sx(int col, int row, int *x, int *y, int *w, int *h) { /* screen box of a tile */
	*x = col * 32; *w = 32; int bot = y_land[row + 1]; int top = bot - 63; if (top < 0) top = 0; *y = top; *h = bot - top;
}

static void describe_row(int room, int row, int col, int facing) {
	/* features along the Kid's row, nearest first, ahead then behind */
	for (int pass = 0; pass < 2; pass++) {
		int d = pass == 0 ? facing : -facing; char line[1000]; line[0] = 0; int items = 0; /* a pillar does not count as an item */
		for (int k = 1; k <= 9 && items < 5; k++) {
			int c = col + d * k; if (c < 0 || c > 9) break;
			int t = tt(room, row, c), m = tm(room, row, c); char one[120] = "";
			if (!tile_is_floor(t) && t != tiles_20_wall) {
				int run = 1; while (c + d * run >= 0 && c + d * run <= 9 && !tile_is_floor(tt(room, row, c + d * run)) && tt(room, row, c + d * run) != tiles_20_wall) run++;
				snprintf(one, sizeof one, "gap (no floor) %s, %d wide, falls to %s", dirword(d, k), run, row == 2 ? "off the bottom of the screen" : "the row below");
				k += run - 1;
			} else if (t == tiles_10_potion) snprintf(one, sizeof one, "potion (%s) %s", potion_name(m), dirword(d, k));
			/* adjacent only: a distant pillar gets read as the next tile */
			else if (is_pillar(t) && k == 1) snprintf(one, sizeof one, "pillar %s", dirword(d, k));
			else if (tile_noun(room, t, m)) snprintf(one, sizeof one, "%s %s", tile_noun(room, t, m), dirword(d, k));
			if (one[0]) { if (line[0]) strcat(line, "; "); strcat(line, one); if (!is_pillar(t)) items++; }
			if (t == tiles_20_wall) break;
		}
		if (line[0]) DERIVED("tiles along the Prince's row, nearest first", "%s of you (%s): %s", d > 0 ? "Right" : "Left", pass == 0 ? "ahead" : "behind", line);
		else DERIVED("tiles along the Prince's row, nearest first", "%s of you (%s): plain floor to the edge of the screen", d > 0 ? "Right" : "Left", pass == 0 ? "ahead" : "behind");
	}
}

static void perceive_text(int assisted) {
	int room = Kid.room, kc = Kid.curr_col, kr = Kid.curr_row;
	obs_lines = 0;
	if (finished) { DERIVED("the game was won", "The game is over: the Prince reached the princess. THE END."); return; }
	if (room < 1 || room > 24) { DERIVED("no room under the Prince", "Level %d. The Prince has fallen out of the level.", current_level); return; }
	if (kc < 0) kc = 0; if (kc > 9) kc = 9; if (kr < 0) kr = 0; if (kr > 2) kr = 2;
	int facing = Kid.direction == dir_FF_left ? -1 : 1;
	/* the room number is the level file's: it only names the screen, so a player can tell screens apart */
	DERIVED("the level file's room number names this screen; HP is the row of triangles", "Level %d, room %d. Prince HP %d/%d.", current_level, room, hitp_curr, hitp_max);
	DERIVED("the Prince's tile, direction and animation frame", "Prince: column %d (0 = left edge, 9 = right edge), row %d (0 = top, 2 = bottom), facing %s, %s%s.", kc, kr,
	   facing < 0 ? "left" : "right", pose(), have_sword ? ", has a sword" : "");
	if (Kid.alive > 6) { DERIVED("the Prince has no hit points left", "The Prince is dead."); AUTHORED("Hold SHIFT to restart the level."); }
	{ int t = tt(room, kr, kc), m = tm(room, kr, kc);
	  const char *n = t == tiles_10_potion ? NULL : tile_noun(room, t, m);
	  if (is_pillar(t)) n = "pillar";
	  if (t == tiles_10_potion) DERIVED("the tile the Prince is on", "Standing at: potion (%s).", potion_name(m)); else if (n && t != tiles_20_wall) DERIVED("the tile the Prince is on", "Standing at: %s.", n); }
	describe_row(room, kr, kc, facing);
	if (kr > 0) { /* ledges one row up */
		char line[300] = ""; int items = 0;
		if (tile_is_floor(tt(room, kr - 1, kc))) strcat(line, "floor directly above you");
		for (int k = 1; k <= 4; k++) for (int s = -1; s <= 1; s += 2) {
			int c = kc + s * k; if (c < 0 || c > 9) continue;
			int t = tt(room, kr - 1, c); int tn = tt(room, kr - 1, c - s);
			if (tile_is_floor(t) && t != tiles_20_wall && !tile_is_floor(tn) && items < 2) {
				char one[100]; snprintf(one, sizeof one, "%sledge to climb 1 row up, %s", items || line[0] ? "; " : "", dirword(s, k)); strcat(line, one); items++;
			}
		}
		if (items) { strcat(line, "; Prince faces "); strcat(line, facing < 0 ? "left" : "right"); } /* climbing needs facing the ledge */
		if (line[0]) DERIVED("tiles one row up", "Above: %s", line);
	}
	/* guard */
	if (guard_present()) {
		int gc = Guard.curr_col, gr = Guard.curr_row, d = gc - kc;
		/* sword frames from seqtbl.c "strike": 168 151 152 (162 after a parry), then 153 154 are the frames that can hit (seg002.c) */
		int gf = Guard.frame;
		const char *act = gf == frame_153_strike_3 || gf == frame_154_poking ? ", striking" :
			gf == frame_168_back || gf == frame_151_strike_1 || gf == frame_152_strike_2 || gf == frame_162_block_to_strike ? ", winding up a strike" : "";
		DERIVED("the other character on this screen: distance in tiles, direction and animation frame", "%s: %s, %s, %s, HP %d/%d%s%s.", charname(Guard.charid), d == 0 ? "same column" : dirword(d < 0 ? -1 : 1, d < 0 ? -d : d),
		   gr == kr ? "same row" : (gr < kr ? "1 row up" : "1 row down"), Guard.direction == dir_FF_left ? "facing left" : "facing right",
		   guardhp_curr, guardhp_max, Guard.sword == sword_2_drawn ? ", sword drawn" : "", act);
	}
	/* map */
	char map[3][11], drawn[31] = "";
	for (int r = 0; r < 3; r++) {
		char *line = map[r]; for (int c = 0; c < 10; c++) line[c] = cell_char(room, tt(room, r, c), tm(room, r, c));
		line[10] = 0;
		if (r == kr) line[kc] = '@';
		if (guard_present() && Guard.curr_row == r && Guard.curr_col >= 0 && Guard.curr_col <= 9 && !(r == kr && Guard.curr_col == kc)) line[Guard.curr_col] = 'M';
		strcat(drawn, line);
	}
	DERIVED("map header", "Map (row 0 top; @ you%s):", strchr(drawn, 'M') ? ", M guard" : "");
	DERIVED("column numbers", "  0123456789");
	for (int r = 0; r < 3; r++) DERIVED("one character per tile", "%d %s", r, map[r]);
	/* only the symbols drawn above: players read a listed symbol as something on screen */
	static const char *const legend[] = {"_ floor", ". empty (fall)", "# wall", "^ spikes", "L shaking floor", "g closed gate", "G open gate", "/ moving gate",
		"x raised pressure plate", "v flat pressure plate", "P potion", "C chomper", "E exit door", "D entry door", "p pillar", "S sword", "m mirror", "k skeleton"};
	{ char l[600] = "Legend: ";
	  for (int i = 0, n = 0; i < (int)(sizeof legend / sizeof *legend); i++) if (strchr(drawn, legend[i][0])) { if (n++) strcat(l, ", "); strcat(l, legend[i]); }
	  DERIVED("the symbols drawn in this map", "%s", l); }
	{ const char *msg = bottom_message(); if (msg) GAME("Message: \"%s\"", msg); }
	if (assisted) {
		GAME("[assisted] x=%d y=%d frame=%d action=%d seq=%d sword=%d alive=%d fall_y=%d fall_x=%d tick=%ld", Kid.x, Kid.y, Kid.frame, Kid.action, Kid.curr_seq,
		   Kid.sword, Kid.alive, Kid.fall_y, Kid.fall_x, tick);
		GAME("[assisted] rem_min=%d rem_tick=%d feather=%d inverted=%d resurrect=%d grab_timer=%d trobs=%d mobs=%d random_seed=%u", rem_min, rem_tick, is_feather_fall, upside_down,
		   resurrect_time, grab_timer, trobs_count, mobs_count, (unsigned)random_seed);
		link_type lk = level.roomlinks[room - 1];
		GAME("[assisted] room links L%d R%d U%d D%d", lk.left, lk.right, lk.up, lk.down);
		if (guard_present())
			GAME("[assisted] guard x=%d y=%d frame=%d action=%d seq=%d skill=%d refrac=%d notice=%d alive=%d", Guard.x, Guard.y, Guard.frame, Guard.action, Guard.curr_seq,
			   guard_skill, guard_refrac, guard_notice_timer, Guard.alive);
		for (int i = 0; i < 30; i++) {
			int t = level.fg[(room - 1) * 30 + i] & 0x1f, m = level.bg[(room - 1) * 30 + i];
			if (t == tiles_10_potion) GAME("[assisted] potion at row %d col %d: %s", i / 10, i % 10, potion_effect(m));
			if (t == tiles_4_gate) GAME("[assisted] gate at row %d col %d: open amount %d", i / 10, i % 10, m);
		}
	}
}


/* Rooms are placed on a grid by walking the room links from the start room, so world
 * coordinates stay continuous when the Prince walks or falls into a neighbouring room
 * (the game itself shifts Char.x by 140 and Char.y by 189 at the border). */
static int room_gx[25], room_gy[25];
static void room_grid(void) {
	int seen[25] = {0}, q[25], qh = 0, qt = 0; int s = level.start_room; if (s < 1 || s > 24) s = 1;
	room_gx[s] = 0; room_gy[s] = 0; seen[s] = 1; q[qt++] = s;
	while (qh < qt) {
		int r = q[qh++]; link_type l = level.roomlinks[r - 1];
		int nb[4] = {l.left, l.right, l.up, l.down}, dx[4] = {-1, 1, 0, 0}, dy[4] = {0, 0, -1, 1};
		for (int i = 0; i < 4; i++) if (nb[i] >= 1 && nb[i] <= 24 && !seen[nb[i]]) { seen[nb[i]] = 1; room_gx[nb[i]] = room_gx[r] + dx[i]; room_gy[nb[i]] = room_gy[r] + dy[i]; q[qt++] = nb[i]; }
	}
	for (int r = 1; r <= 24; r++) if (!seen[r]) { room_gx[r] = 100 + r; room_gy[r] = 0; }
}

/* Char.y is a byte: a Prince slightly above the room (level 7 entry) reads 248..255 */
static int sy(int y) { return y >= 224 ? y - 256 : y; }

static void perceive_json(int assisted) {
	ob_reset();
	pf("{\"tick\":%ld,\"t_ms\":%ld,\"mode\":\"%s\",\"text\":", tick, tick * 1000 / TICK_RATE, assisted ? "assisted" : "blind");
	perceive_text(assisted);
	{ static char text[64 * 1101]; size_t n = 0; text[0] = 0;
	  /* 64 lines of at most 1099 bytes and their newlines always fit */
	  for (int i = 0; i < obs_lines; i++) {
		size_t len = strlen(obs_line[i].text);
		if (n + len + 2 > sizeof text) break;
		if (i) text[n++] = '\n';
		memcpy(text + n, obs_line[i].text, len + 1); n += len;
	  }
	  pjs(text); }
	ps(",\"lines\":[");
	for (int i = 0; i < obs_lines; i++) {
		pf("%s{\"source\":\"%s\",\"text\":", i ? "," : "", obs_line[i].source); pjs(obs_line[i].text);
		if (obs_line[i].rule) { ps(",\"rule\":"); pjs(obs_line[i].rule); }
		ps("}");
	}
	ps("]");
	ps(",\"ui\":{\"prompts\":[]");
	if (Kid.alive > 6) ps(",\"objective\":\"Press shift to restart\",\"sources\":{\"objective\":\"authored\"}");
	ps("}");
	/* entities */
	ps(",\"entities\":[");
	int first = 1, room = Kid.room;
	static int last_room = 1;
	if (room >= 1 && room <= 24) last_room = room;
	if (!finished) {
		room_grid(); int wx = room_gx[last_room] * 320, wy = room_gy[last_room] * 189;
		int kx = (Kid.x - 58) * 320 / 140, ky = sy(Kid.y) - 45;
		pf("{\"id\":\"prince\",\"kind\":\"player\",\"source\":\"derived\",\"name\":\"Prince\",\"world\":{\"x\":%d,\"y\":%d,\"w\":22,\"h\":45},\"screen\":{\"x\":%d,\"y\":%d,\"w\":22,\"h\":45},\"drawn\":true,\"scale\":1,\"facing\":\"%s\"",
		   wx + kx - 11, wy + ky, kx - 11, ky, Kid.direction == dir_FF_left ? "left" : "right");
		pf(",\"state\":{\"col\":%d,\"row\":%d,\"pose\":\"%s\"", Kid.curr_col, Kid.curr_row, pose());
		if (assisted) pf(",\"x\":%d,\"y\":%d,\"frame\":%d,\"action\":%d,\"seq\":%d,\"alive\":%d,\"hp\":%d", Kid.x, Kid.y, Kid.frame, Kid.action, Kid.curr_seq, Kid.alive, hitp_curr);
		ps("}}"); first = 0;
		if (guard_present()) {
			int gx = (Guard.x - 58) * 320 / 140, gy = sy(Guard.y) - 45;
			pf(",{\"id\":\"guard\",\"kind\":\"character\",\"source\":\"derived\",\"name\":\"%s\",\"world\":{\"x\":%d,\"y\":%d,\"w\":22,\"h\":45},\"screen\":{\"x\":%d,\"y\":%d,\"w\":22,\"h\":45},\"drawn\":true,\"scale\":1,\"facing\":\"%s\"",
			   charname(Guard.charid), wx + gx - 11, wy + gy, gx - 11, gy, Guard.direction == dir_FF_left ? "left" : "right");
			pf(",\"state\":{\"col\":%d,\"row\":%d,\"hp\":%d,\"max\":%d,\"sword_drawn\":%s", Guard.curr_col, Guard.curr_row, guardhp_curr, guardhp_max, Guard.sword == sword_2_drawn ? "true" : "false");
			if (assisted) pf(",\"x\":%d,\"y\":%d,\"frame\":%d,\"action\":%d,\"skill\":%d", Guard.x, Guard.y, Guard.frame, Guard.action, guard_skill);
			ps("}}");
		}
		for (int i = 0; i < 30 && room >= 1 && room <= 24; i++) {
			int t = level.fg[(room - 1) * 30 + i] & 0x1f, m = level.bg[(room - 1) * 30 + i];
			const char *n = t == tiles_10_potion ? "potion" : tile_noun(room, t, m);
			if (!n || t == tiles_20_wall) continue;
			int x, y, w, h; sx(i % 10, i / 10, &x, &y, &w, &h);
			pf("%s{\"id\":\"tile_r%dc%d\",\"kind\":\"prop\",\"source\":\"derived\",\"name\":", first ? "" : ",", i / 10, i % 10); pjs(n);
			pf(",\"world\":{\"x\":%d,\"y\":%d,\"w\":%d,\"h\":%d},\"screen\":{\"x\":%d,\"y\":%d,\"w\":%d,\"h\":%d},\"drawn\":true,\"scale\":1}", wx + x, wy + y, w, h, x, y, w, h);
			first = 0;
		}
	}
	ps("]");
	if (assisted) {
		ps(",\"admissible\":[");
		int n = 0;
#define ADM(b, d) do { pf("%s{\"buttons\":[%s],\"effect\":\"%s\"}", n++ ? "," : "", b, d); } while (0)
		if (Kid.alive > 6) ADM("\"shift\"", "restart the level");
		else if (Kid.alive < 0) {
			const char *p = pose();
			if (!strcmp(p, "hanging")) { ADM("\"up\"", "climb up"); ADM("", "let go (release shift/up)"); }
			else if (!strcmp(p, "falling") || !strcmp(p, "dying")) { }
			else if (Kid.sword == sword_2_drawn) { ADM("\"left\"", "move left"); ADM("\"right\"", "move right"); ADM("\"up\"", "parry"); ADM("\"shift\"", "strike"); ADM("\"down\"", "sheathe sword"); }
			else {
				ADM("\"left\"", "run/turn left"); ADM("\"right\"", "run/turn right"); ADM("\"up\"", "jump up / climb");
				ADM("\"down\"", "crouch / climb down"); ADM("\"left\",\"shift\"", "step left"); ADM("\"right\",\"shift\"", "step right");
				ADM("\"right\",\"up\"", "running jump right"); ADM("\"left\",\"up\"", "running jump left"); ADM("\"shift\"", "pick up / drink / grab ledge");
			}
		}
		ps("]");
	}
	ps("}");
}

/* ---- boot ---- */
static char *g_home;
static void rm_home(void) { if (g_home) rmdir(g_home); }
static int live_mode;          /* --live: real window, human keyboard (see live_main) */
static void boot_game(void) {
	/* a private empty HOME so the user's real ~/.local/share/SDLPoP (cfg, saves) cannot leak in */
	static char home[512]; const char *tmpd = getenv("TMPDIR");
	snprintf(home, sizeof home, "%s/pt-sdlpop-home.XXXXXX", tmpd && *tmpd ? tmpd : "/tmp");
	if (mkdtemp(home)) { setenv("HOME", home, 1); g_home = home; atexit(rm_home); }
	if (!live_mode) setenv("SDL_VIDEODRIVER", "dummy", 1); /* live: a real window, unless the caller picked a driver */
	setenv("SDL_AUDIODRIVER", "dummy", 1);                 /* always: no sound, so no wall-clock check_sound_playing */
	static char *argv0[] = {"./prince", NULL};
	g_argc = 1; g_argv = argv0;
	random_seed = reset_seed; seed_was_init = 1;
	start_level = start_n;
	is_validate_mode = !live_mode; /* validate mode only drops the window; live wants one */
	if (setjmp(boot_jb) == 0) pop_main();
	/* pop_main() got as far as init_game(): everything is loaded. */
	first_start = 0;
	is_validate_mode = 1;
	replaying = 1; skipping_replay = 1; replay_seek_target = replay_seek_2_end;
	num_replay_ticks = 0x7fffffff; g_deprecation_number = 2; saved_random_seed = reset_seed;
	is_joyst_mode = 0; is_keyboard_mode = 1;
	/* sounds are never played (play_sound_from_buffer returns early while skipping), but
	 * play_sound() needs non-NULL buffers to record the id. Give each missing slot an inert one. */
	for (int i = 0; i < 58; i++) if (!sound_pointers[i]) { sound_pointers[i] = calloc(1, sizeof(sound_buffer_type)); sound_pointers[i]->type = sound_digi_converted; }
	begin_game(start_n);
	reset_done = 1;
	if (setjmp(setjmp_buf) == 0) setup_level();
	else { fprintf(stderr, "adapter: game restarted itself during setup\n"); }
	snap(&prev);
	setup_reason = 0;
	/* level_events for the first level are emitted with the first step (tick 1) */
	booted = 1;
}

/* ---- protocol ---- */
static void send_ok(long id) {
	fprintf(pout, "{\"id\":%ld,\"ok\":%s}\n", id, ob); fflush(pout);
}
static void send_err(long id, const char *code, const char *msg) {
	ob_reset(); if (id < 0) ps("{\"id\":null,\"error\":{\"code\":"); else pf("{\"id\":%ld,\"error\":{\"code\":", id);
	pjs(code); ps(",\"message\":"); pjs(msg); ps("}}");
	fprintf(pout, "%s\n", ob); fflush(pout);
}

static void hello_build(void) {
	ob_reset();
	ps("{\"protocol\":\"gruesight/1\",\"game\":\"sdlpop\",\"game_version\":"); pjs(SDLPOP_VERSION);
	pf(",\"tick_rate\":%d,\"screen\":{\"w\":320,\"h\":200},\"buttons\":[\"left\",\"right\",\"up\",\"down\",\"shift\"]", TICK_RATE);
	ps(",\"capabilities\":[\"blind\",\"assisted\",\"state_dump\"]");
	ps(",\"hints\":[\"One tick is one game frame, 12 per second; the Prince moves in animation steps that take several ticks, so give 4..12 ticks per command rather than 1, e.g. `hold right 8` or `wait 8`.\",\"Hold SHIFT while jumping (up) toward a ledge to grab it; while hanging press up to climb, release shift to drop. Shift plus a direction is a careful single step; shift next to a potion or sword picks it up. Press up at an open exit door to leave the level.\",\"After dying hold shift to restart the level.\"]");
	ps(",\"starts\":[\"1\",\"2\",\"3\",\"4\",\"5\",\"6\",\"7\",\"8\",\"9\",\"10\",\"11\",\"12\",\"13\",\"14\"],\"continuous_starts\":[\"1\"]");
	ps(",\"event_kinds\":[");
#define K(kind, desc, fields, std) do { pf("%s{\"kind\":\"%s\",\"description\":\"%s\",\"fields\":{%s}%s}", nk++ ? "," : "", kind, desc, fields, std); } while (0)
	int nk = 0;
	K("room_enter", "The Prince is in a new room (also at the start of every level)", "\"place\":\"Level N, room R\",\"level\":\"level number\",\"room\":\"room number\"", ",\"standard\":\"scene\"");
	K("level_start", "A level begins (or begins again)", "\"challenge\":\"level N\"", ",\"standard\":\"attempt\"");
	K("level_clear", "The Prince left a level through its exit door", "\"challenge\":\"level N\"", ",\"standard\":\"success\"");
	K("death", "The Prince died", "\"challenge\":\"level N\",\"reason\":\"spikes, chomper, fell, guard or unknown\"", ",\"standard\":\"fail\"");
	K("level_restart", "The level was reloaded after a death", "\"challenge\":\"level N\",\"reason\":\"why\"", ",\"standard\":\"retry\"");
	K("guard_enter", "A guard is now in the Prince's room", "\"actor\":\"guard\",\"from\":\"left edge or right edge when known\",\"hp\":\"guard HP\"", ",\"standard\":\"actor_enter\"");
	K("guard_exit", "A guard is no longer in the Prince's room", "\"actor\":\"guard\",\"to\":\"another room, defeated or out of sight\"", ",\"standard\":\"actor_exit\"");
	K("hp_change", "The Prince's HP or maximum HP changed", "\"hp\":\"HP now\",\"max\":\"max HP\",\"delta\":\"change\"", "");
	K("guard_hp_change", "The guard's HP changed", "\"hp\":\"HP now\",\"max\":\"max HP\"", "");
	K("potion", "A potion took effect", "\"effect\":\"life, feather fall or inversion\"", "");
	K("sword_pickup", "The Prince picked up a sword", "", "");
	K("gate_open", "A gate started to open", "\"room\":\"room\",\"col\":\"column\",\"row\":\"row\"", "");
	K("gate_close", "A gate finished closing", "\"room\":\"room\",\"col\":\"column\",\"row\":\"row\"", "");
	K("sound", "A sound effect was triggered by the game", "\"name\":\"sound name\",\"id\":\"sound id\"", "");
	K("game_over", "The game went back to the title screen (or was won); the adapter starts a new game on the start level", "\"reason\":\"why\"", "");
	ps("]}");
}

/* boot the game and put it at tick 0 (shared by the protocol `reset` and --live) */
static void start_run(void) {
	boot_game();
	tick = 0; held_prev = 0;
	ev_clear(); level_events(0, &prev, -1, 0);
}

static long cur_id;
static void reply(void) { send_ok(cur_id); }

static void handle(jv *req) {
	jv *jid = jget(req, "id"), *jop = jget(req, "op");
	cur_id = jid && jid->t == 2 ? (long)jid->n : -1;
	if (!jop || jop->t != 3) { send_err(cur_id, "bad_request", "missing op"); return; }
	const char *op = jop->s;
	if (!strcmp(op, "hello")) { hello_build(); reply(); return; }
	if (!strcmp(op, "reset")) {
		if (reset_done) { send_err(cur_id, "internal", "this adapter supports exactly one reset per process"); return; }
		jv *seed = jget(req, "seed"), *st = jget(req, "start");
		reset_seed = seed && seed->t == 2 ? (unsigned)(uint32_t)seed->n : 0;
		const char *s = st && st->t == 3 ? st->s : "1"; int n = atoi(s);
		if (n < 1 || n > 14) { send_err(cur_id, "bad_request", "start must be a level number 1..14"); return; }
		start_n = n;
		start_run();
		note_message();
		ob_reset(); ps("{\"tick\":0,\"events\":[");
		for (int i = 0; i < nev; i++) { pf("%s{\"tick\":0,\"kind\":", i ? "," : ""); pjs(evs[i].kind); pf(",\"data\":%s}", evs[i].data); }
		ps("]}"); reply(); return;
	}
	if (!reset_done && strcmp(op, "quit")) { send_err(cur_id, "bad_request", "reset first"); return; }
	if (!strcmp(op, "step")) {
		jv *fr = jget(req, "frames"), *bt = jget(req, "buttons");
		if (!fr || fr->t != 2 || fr->n < 1) { send_err(cur_id, "bad_request", "frames must be an integer >= 1"); return; }
		unsigned held = 0;
		if (bt && bt->t == 4) for (int i = 0; i < bt->nk; i++) {
			int found = 0; if (bt->kid[i]->t == 3) for (int b = 0; b < NBTN; b++) if (!strcmp(btn_names[b], bt->kid[i]->s)) { held |= 1u << b; found = 1; }
			if (!found) { send_err(cur_id, "bad_request", "unknown button"); return; }
		}
		long frames = (long)fr->n; long start_tick = tick;
		ev_clear();
		for (long i = 0; i < frames; i++) do_tick(held);
		(void)start_tick;
		ob_reset(); pf("{\"tick\":%ld,\"events\":[", tick);
		for (int i = 0; i < nev; i++) { pf("%s{\"tick\":%ld,\"kind\":", i ? "," : "", evs[i].tick); pjs(evs[i].kind); pf(",\"data\":%s}", evs[i].data); }
		ps("]}"); reply(); return;
	}
	if (!strcmp(op, "perceive")) {
		jv *m = jget(req, "mode"); int assisted = m && m->t == 3 && !strcmp(m->s, "assisted");
		perceive_json(assisted); reply(); return;
	}
	if (!strcmp(op, "state_hash")) { ob_reset(); pf("{\"tick\":%ld,\"hash\":\"%016llx\"}", tick, (unsigned long long)state_hash()); reply(); return; }
	if (!strcmp(op, "state_dump")) { state_dump_op(); reply(); return; }
	if (!strcmp(op, "debug_set")) { /* debug only: {"op":"debug_set","rem_min":1} */
		jv *v = jget(req, "rem_min"); if (v && v->t == 2) rem_min = (short)v->n;
		v = jget(req, "next_level"); if (v && v->t == 2) next_level = (word)v->n;
		v = jget(req, "next_room"); if (v && v->t == 2) next_room = (word)v->n;
		/* debug: carve a tile {tile_room,tile_row,tile_col,tile_type}, place the Kid {kid_x,kid_y,kid_dir(0 right,-1 left)} standing */
		{ jv *a = jget(req, "tile_room"), *b = jget(req, "tile_row"), *c = jget(req, "tile_col"), *d = jget(req, "tile_type");
		  if (a && b && c && d) { int i = ((int)a->n - 1) * 30 + (int)b->n * 10 + (int)c->n; level.fg[i] = (level.fg[i] & ~0x1f) | ((int)d->n & 0x1f); level.bg[i] = 0; } }
		v = jget(req, "kid_x");
		if (v && v->t == 2) {
			jv *y = jget(req, "kid_y"), *dr = jget(req, "kid_dir");
			Kid.x = (byte)v->n; if (y) Kid.y = (byte)y->n; Kid.direction = (dr && dr->n < 0) ? dir_FF_left : dir_0_right;
			Kid.curr_row = y_to_row_mod4(Kid.y); Kid.curr_col = get_tile_div_mod_m7(Kid.x);
			Kid.frame = 15; Kid.action = 0; Kid.fall_x = Kid.fall_y = 0; { char_type sv = Char; Char = Kid; seqtbl_offset_char(seq_2_stand); Kid = Char; Char = sv; }
		}
		ob_reset(); ps("{}"); reply(); return;
	}
	if (!strcmp(op, "render")) { /* adapter-only, not a capability: {"op":"render","path":"x.png"}. Saves the
		finished 320x200 screen (onscreen_surface_, which draw_game_frame has already blitted into). Read-only: it
		touches no game global, so state_hash is unchanged. */
		jv *pa = jget(req, "path");
		if (!pa || pa->t != 3) { send_err(cur_id, "bad_request", "render needs a path"); return; }
		if (!onscreen_surface_ || IMG_SavePNG(onscreen_surface_, pa->s) != 0) { send_err(cur_id, "internal", "IMG_SavePNG failed"); return; }
		ob_reset(); ps("{}"); reply(); return;
	}
	if (!strcmp(op, "quit")) { ob_reset(); ps("{}"); reply(); exit(0); }
	if (!strcmp(op, "layout")) { send_err(cur_id, "unsupported", "layout is not implemented"); return; }
	send_err(cur_id, "unknown_op", op);
}

/* ---- --live: a human plays in a window; the result is an ordinary run ----
 * Usage: adapter --live --start N --seed S --out raw.jsonl [--script F] [--speed X] [--tag TEXT]
 * The per-tick path is do_tick(), the same function a protocol `step` calls: same boot, same replay-path
 * input through moves[1], same synthesised specials, same events and hashes. What differs is only who
 * supplies `held` (SDL keyboard, or a script) and a wall-clock pacer. Wall time is never read by the game:
 * it only decides WHEN we call do_tick, and the buttons we call it with are what gets recorded.
 * A paused tick is neither simulated nor recorded. No sound (audio is the dummy driver): a known gap. */
static struct { int kind, n; unsigned held; char *text; } *scr; static int nscr, scr_i, scr_left;
enum { S_HOLD, S_ESC, S_BLUR, S_WAIT, S_QUIT, S_NOTE };

static void script_load(const char *path) {
	FILE *f = fopen(path, "r"); if (!f) { fprintf(stderr, "live: cannot read script %s\n", path); exit(2); }
	char line[256];
	while (fgets(line, sizeof line, f)) {
		char *c = strchr(line, '#'); if (c) *c = 0;
		char *w = strtok(line, " \t\r\n"); if (!w) continue;
		scr = realloc(scr, (nscr + 1) * sizeof *scr); scr[nscr].n = 0; scr[nscr].held = 0; scr[nscr].text = NULL;
		if (!strcmp(w, "hold")) {
			scr[nscr].kind = S_HOLD; char *a = strtok(NULL, " \t\r\n"); scr[nscr].n = a ? atoi(a) : 0;
			for (char *b; (b = strtok(NULL, " \t\r\n")); ) { int ok = 0; for (int i = 0; i < NBTN; i++) if (!strcmp(b, btn_names[i])) { scr[nscr].held |= 1u << i; ok = 1; } if (!ok) { fprintf(stderr, "live: bad button %s\n", b); exit(2); } }
			if (scr[nscr].n < 1) { fprintf(stderr, "live: hold needs a count\n"); exit(2); }
		}
		else if (!strcmp(w, "esc")) scr[nscr].kind = S_ESC;      /* the Esc key: toggle pause */
		else if (!strcmp(w, "blur")) scr[nscr].kind = S_BLUR;    /* window focus lost: auto-pause */
		else if (!strcmp(w, "wait")) { scr[nscr].kind = S_WAIT; char *a = strtok(NULL, " \t\r\n"); scr[nscr].n = a ? atoi(a) : 1; } /* idle pacer intervals */
		else if (!strcmp(w, "quit")) scr[nscr].kind = S_QUIT;
		else if (!strcmp(w, "note")) { scr[nscr].kind = S_NOTE; char *t = strtok(NULL, "\r\n"); scr[nscr].text = strdup(t ? t + strspn(t, " \t") : ""); } /* a typed pause note */
		else { fprintf(stderr, "live: bad script word %s\n", w); exit(2); }
		nscr++;
	}
	fclose(f);
}

static int paused, want_quit, wait_left = -1;
static void live_note(const char *text);
static unsigned key_latch;   /* keys pressed since the last tick sample: a tap shorter than one tick still counts */
static unsigned keys_now(void) {
	const Uint8 *k = SDL_GetKeyboardState(NULL); unsigned h = 0;
	if (k[SDL_SCANCODE_LEFT]) h |= 1u << BTN_LEFT;
	if (k[SDL_SCANCODE_RIGHT]) h |= 1u << BTN_RIGHT;
	if (k[SDL_SCANCODE_UP]) h |= 1u << BTN_UP;
	if (k[SDL_SCANCODE_DOWN]) h |= 1u << BTN_DOWN;
	if (k[SDL_SCANCODE_LSHIFT] || k[SDL_SCANCODE_RSHIFT]) h |= 1u << BTN_SHIFT;
	return h;
}
static unsigned key_bit(SDL_Scancode c) {
	switch (c) { case SDL_SCANCODE_LEFT: return 1u << BTN_LEFT; case SDL_SCANCODE_RIGHT: return 1u << BTN_RIGHT; case SDL_SCANCODE_UP: return 1u << BTN_UP;
		case SDL_SCANCODE_DOWN: return 1u << BTN_DOWN; case SDL_SCANCODE_LSHIFT: case SDL_SCANCODE_RSHIFT: return 1u << BTN_SHIFT; default: return 0; }
}

/* window / keyboard events (real input), or the script's directives (--script). Sets paused / want_quit. */
static void live_events(void) {
	if (scr) {
		while (scr_i < nscr && scr[scr_i].kind != S_HOLD) {
			int k = scr[scr_i].kind;
			if (k == S_ESC) paused = !paused;
			else if (k == S_BLUR) paused = 1;
			else if (k == S_QUIT) want_quit = 1;
			else if (k == S_NOTE) { if (!paused) { fprintf(stderr, "live: script notes while running\n"); exit(2); } live_note(scr[scr_i].text); }
			else if (k == S_WAIT) { if (!paused) { fprintf(stderr, "live: script waits while running\n"); exit(2); } if (wait_left < 0) wait_left = scr[scr_i].n; if (wait_left > 0) { wait_left--; return; } wait_left = -1; }
			scr_i++;
			if (k == S_QUIT) return;
		}
		if (scr_i >= nscr) want_quit = 1;
		else if (paused) { fprintf(stderr, "live: script holds while paused\n"); exit(2); }
		return;
	}
	SDL_Event e;
	while (SDL_PollEvent(&e)) {
		if (e.type == SDL_QUIT) want_quit = 1;
		else if (e.type == SDL_WINDOWEVENT && e.window.event == SDL_WINDOWEVENT_CLOSE) want_quit = 1;
		else if (e.type == SDL_WINDOWEVENT && e.window.event == SDL_WINDOWEVENT_FOCUS_LOST) paused = 1;
		else if (e.type == SDL_KEYDOWN && !e.key.repeat) {
			if (e.key.keysym.scancode == SDL_SCANCODE_ESCAPE) { paused = !paused; key_latch = 0; if (paused) fprintf(stderr, "live: paused at tick %ld. Type a note and press Enter here in the terminal (optional); Esc in the window resumes.\n", tick); }
			else if (e.key.keysym.scancode == SDL_SCANCODE_Q) want_quit = 1;
			else key_latch |= key_bit(e.key.keysym.scancode);
		}
	}
}

/* the buttons for the next tick */
static unsigned live_sample(void) {
	if (scr) { unsigned h = scr[scr_i].held; if (++scr_left == scr[scr_i].n) { scr_left = 0; scr_i++; } return h; }
	unsigned h = keys_now() | key_latch; key_latch = 0; return h;
}

static SDL_Texture *live_tex;
static void live_present(void) {
	if (!renderer_ || !onscreen_surface_) return;
	if (!live_tex) live_tex = SDL_CreateTexture(renderer_, SDL_PIXELFORMAT_RGB24, SDL_TEXTUREACCESS_STREAMING, 320, 200);
	if (!live_tex) return;
	Uint8 c = paused ? 90 : 255;
	SDL_UpdateTexture(live_tex, NULL, onscreen_surface_->pixels, onscreen_surface_->pitch);
	SDL_SetTextureColorMod(live_tex, c, c, c);
	SDL_RenderClear(renderer_); SDL_RenderCopy(renderer_, live_tex, NULL, NULL); SDL_RenderPresent(renderer_);
}

static FILE *raw;
/* a free-text note typed while paused: stored beside the inputs, never in the game */
static void live_note(const char *text) {
	if (!*text) return; /* empty = skip */
	time_t t = time(NULL); struct tm g; char ts[32]; gmtime_r(&t, &g); strftime(ts, sizeof ts, "%Y-%m-%dT%H:%M:%SZ", &g);
	ob_reset(); pjs(text);
	fprintf(raw, "{\"note\":%s,\"tick\":%ld,\"time\":\"%s\"}\n", ob, tick, ts); fflush(raw);
}
static int tty_fd = -2; static char tty_buf[1024]; static int tty_n;
static void tty_poll(void) { /* while paused: lines typed in the terminal become notes (never blocks the window) */
	if (tty_fd == -2) tty_fd = open("/dev/tty", O_RDONLY | O_NONBLOCK);
	if (tty_fd < 0) return;
	ssize_t r = read(tty_fd, tty_buf + tty_n, sizeof tty_buf - 1 - tty_n);
	if (r > 0) tty_n += r;
	char *nl; tty_buf[tty_n] = 0;
	while ((nl = strchr(tty_buf, '\n'))) { *nl = 0; live_note(tty_buf + strspn(tty_buf, " \t\r")); tty_n -= (nl - tty_buf) + 1; memmove(tty_buf, nl + 1, tty_n + 1); }
	if (tty_n >= (int)sizeof tty_buf - 1) tty_n = 0;
}
static unsigned run_held; static long run_n;
static void raw_btns(unsigned h) { fputs("[", raw); int f = 0; for (int b = 0; b < NBTN; b++) if (h & (1u << b)) fprintf(raw, "%s\"%s\"", f++ ? "," : "", btn_names[b]); fputs("]", raw); }
static void raw_flush_run(void) { if (run_n) { fputs("{\"buttons\":", raw); raw_btns(run_held); fprintf(raw, ",\"frames\":%ld}\n", run_n); run_n = 0; } }
static long last_hash_tick = -1;
static void raw_hash(void) { raw_flush_run(); if (tick == last_hash_tick) return; last_hash_tick = tick; fprintf(raw, "{\"tick\":%ld,\"hash\":\"%016llx\"}\n", tick, (unsigned long long)state_hash()); fflush(raw); }

static int live_main(int argc, char **argv) {
	const char *out = NULL, *script = NULL, *tag = "human"; double speed = 1; int seed_set = 0;
	reset_seed = 0; start_n = 1;
	for (int i = 2; i < argc; i++) {
		const char *a = argv[i], *v = i + 1 < argc ? argv[i + 1] : NULL;
		if (!strcmp(a, "--start") && v) { start_n = atoi(v); i++; }
		else if (!strcmp(a, "--seed") && v) { reset_seed = (unsigned)strtoul(v, NULL, 10); seed_set = 1; i++; }
		else if (!strcmp(a, "--out") && v) { out = v; i++; }
		else if (!strcmp(a, "--script") && v) { script = v; i++; }
		else if (!strcmp(a, "--tag") && v) { tag = v; i++; }
		else if (!strcmp(a, "--speed") && v) { speed = atof(v); i++; }
		else { fprintf(stderr, "live: bad argument %s\n", a); return 2; }
	}
	if (!out || !seed_set || start_n < 1 || start_n > 14 || speed <= 0) { fprintf(stderr, "usage: --live --start N --seed S --out raw.jsonl [--script F] [--speed X] [--tag TEXT]\n"); return 2; }
	if (script) script_load(script);
	live_mode = 1;
	raw = fopen(out, "w"); if (!raw) { fprintf(stderr, "live: cannot write %s\n", out); return 2; }
	int fd = dup(1); pout = fdopen(fd, "w"); dup2(2, 1); /* game printf to stderr */
	start_run();
	if (window_ && !script) SDL_SetWindowSize(window_, 960, 600); /* 3x */
	if (window_ && start_fullscreen) SDL_SetWindowFullscreen(window_, 0);
	ob_reset(); pjs(tag);
	const char *build = getenv("GS_BUILD");
	fprintf(raw, "{\"seed\":%u,\"start\":\"%d\",\"settings\":{},\"tick_rate\":%d,\"player\":\"human\",\"tag\":%s,\"adapter_build\":\"%s\"}\n", reset_seed, start_n, TICK_RATE, ob, build ? build : "unknown");
	paused = !script; /* a human starts paused: press Esc when the window is ready */
	Uint64 freq = SDL_GetPerformanceFrequency(), step = (Uint64)((double)freq / (TICK_RATE * speed)), deadline = SDL_GetPerformanceCounter() + step;
	char title[96]; int shown = -1;
	live_present();
	fprintf(stderr, "live: level %d, seed %u. Arrows move, Shift (either) is shift, Esc pauses/resumes, Q or closing the window ends the session.\n", start_n, reset_seed);
	for (;;) {
		live_events();
		if (want_quit) break;
		if (paused != shown) { shown = paused; snprintf(title, sizeof title, paused ? "SDLPoP (recording, PAUSED: Esc to play, Q to end)" : "SDLPoP (recording)"); if (window_) SDL_SetWindowTitle(window_, title); live_present(); }
		if (paused) { if (!scr) tty_poll(); SDL_Delay(scr ? (Uint32)(1000.0 / (TICK_RATE * speed)) : 20); deadline = SDL_GetPerformanceCounter() + step; continue; }
		if (SDL_GetPerformanceCounter() < deadline) { SDL_Delay(1); continue; }
		unsigned held = live_sample();                    /* sampled once per tick, right before it runs */
		do_tick(held);                                    /* the same call a protocol step makes */
		ev_clear();
		if (run_n && held != run_held) raw_flush_run();
		run_held = held; run_n++;
		if (tick % 60 == 0) raw_hash();
		live_present();
		Uint64 now = SDL_GetPerformanceCounter(); deadline += step;
		if (now > deadline + 6 * step) deadline = now;    /* fell behind: never burst to catch up */
		if (finished) break;
	}
	raw_hash();                                           /* final hash (also flushes the last run) */
	fclose(raw);
	fprintf(stderr, "live: ended at tick %ld\n", tick);
	return 0;
}

int main(int argc, char **argv) {
	if (argc > 1 && !strcmp(argv[1], "--live")) return live_main(argc, argv);
	int fd = dup(1); pout = fdopen(fd, "w"); dup2(2, 1); /* the game's printf goes to stderr */
	setvbuf(pout, NULL, _IOFBF, 1 << 16);
	char *line = NULL; size_t cap = 0; ssize_t n;
	FILE *in = stdin;
	ob_reset();
	while ((n = getline(&line, &cap, in)) > 0) {
		jp = line; jws(); if (!*jp) continue;
		jv *req = jval(); jws();
		if (req->t != 5) { send_err(-1, "bad_request", "request must be a JSON object"); jfree(req); continue; }
		handle(req); jfree(req);
	}
	return 0;
}
