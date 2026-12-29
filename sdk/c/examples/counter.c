/* A toy playtrace adapter on playtrace.h: hold UP / DOWN to count, CONFIRM to reset.
 *   cc -std=c99 -Wall -I sdk/c sdk/c/examples/counter.c -o counter     (playtrace.toml: adapter = ["./counter"]) */
#define PLAYTRACE_IMPLEMENTATION
#include "playtrace.h"
#include <stdio.h>

#define TICK_RATE 60
enum { UP, DOWN, CONFIRM, NBUTTONS };
static const char *const BUTTONS[NBUTTONS] = {"up", "down", "confirm"};

typedef struct { int64_t tick; int count; unsigned prev; int ready; } Game; /* prev: buttons held last tick */

/* "game code": its own logging goes to stdout. pt_protect_stdout() sends that to stderr. */
static int game_tick(Game *g, unsigned held) {
    unsigned pressed = held & ~g->prev; /* a press is held now, not held last tick; prev survives step boundaries */
    int before = g->count;
    g->tick++;
    if (pressed & (1u << UP)) g->count++;
    if (pressed & (1u << DOWN)) g->count--;
    if (pressed & (1u << CONFIRM)) g->count = 0;
    g->prev = held;
    if (g->count != before) printf("[game] tick %lld: count is now %d\n", (long long)g->tick, g->count);
    return g->count != before;
}

static int on_hello(void *gp, pt_w *w) {
    static const char *caps[] = {"blind", "assisted", "state_dump"}, *starts[] = {"zero", "ten"};
    (void)gp;
    pt_w_begin_object(w);
    pt_w_kstr(w, "protocol", "playtrace/1"); pt_w_kstr(w, "game", "counter-c"); pt_w_kstr(w, "game_version", "1");
    pt_w_kint(w, "tick_rate", TICK_RATE);
    pt_w_key(w, "screen"); pt_w_begin_object(w); pt_w_kint(w, "w", 160); pt_w_kint(w, "h", 90); pt_w_end_object(w);
    pt_w_key(w, "buttons"); pt_w_str_array(w, BUTTONS, NBUTTONS);
    pt_w_key(w, "capabilities"); pt_w_str_array(w, caps, 3);
    pt_w_key(w, "starts"); pt_w_str_array(w, starts, 2);
    pt_w_key(w, "event_kinds"); pt_w_begin_array(w);
    pt_w_begin_object(w); pt_w_kstr(w, "kind", "count"); pt_w_kstr(w, "description", "the counter changed");
    pt_w_key(w, "fields"); pt_w_begin_object(w); pt_w_kstr(w, "value", "new value"); pt_w_end_object(w); pt_w_end_object(w);
    pt_w_end_array(w);
    pt_w_end_object(w);
    return pt_ok(w);
}

static int on_reset(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp;
    const char *start = pt_as_str(pt_get(req, "start"));
    /* seed any RNG here from pt_as_int(pt_get(req, "seed"), 0); this game has none */
    memset(g, 0, sizeof *g);
    g->count = start && !strcmp(start, "ten") ? 10 : 0; g->ready = 1;
    pt_w_begin_object(w); pt_w_kint(w, "tick", 0); pt_w_end_object(w);
    return pt_ok(w);
}

static int on_step(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp; int64_t frames, i; unsigned held;
    if (!g->ready) return pt_error(w, PT_BAD_REQUEST, "reset first");
    if (!pt_get_int(req, "frames", &frames) || frames < 1) return pt_error(w, PT_BAD_REQUEST, "frames must be an integer >= 1");
    if (pt_buttons_mask(pt_get(req, "buttons"), BUTTONS, NBUTTONS, &held) < 0) return pt_error(w, PT_BAD_REQUEST, "unknown button");
    pt_w_begin_object(w); pt_w_key(w, "events"); pt_w_begin_array(w);
    for (i = 0; i < frames; i++) {
        if (!game_tick(g, held)) continue;
        pt_w_begin_object(w); pt_w_kint(w, "tick", g->tick); pt_w_kstr(w, "kind", "count");
        pt_w_key(w, "data"); pt_w_begin_object(w); pt_w_kint(w, "value", g->count); pt_w_end_object(w);
        pt_w_end_object(w);
    }
    pt_w_end_array(w); pt_w_kint(w, "tick", g->tick); pt_w_end_object(w);
    return pt_ok(w);
}

static int on_perceive(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp; pt_lines L; const char *mode = pt_as_str(pt_get(req, "mode"));
    if (!g->ready) return pt_error(w, PT_BAD_REQUEST, "reset first");
    pt_lines_init(&L);
    pt_line(&L, PT_GAME, NULL, "The counter shows %d.", g->count);
    pt_line(&L, PT_DERIVED, "count % 2 == 0", "The number is %s.", g->count % 2 == 0 ? "even" : "odd");
    if (mode && !strcmp(mode, "assisted")) pt_line(&L, PT_GAME, NULL, "(tick %lld)", (long long)g->tick);
    pt_w_begin_object(w);
    pt_w_kint(w, "tick", g->tick); pt_w_knum(w, "t_ms", (double)g->tick * 1000.0 / TICK_RATE); pt_w_kstr(w, "mode", mode ? mode : "blind");
    pt_w_lines(w, &L);
    pt_w_end_object(w);
    pt_lines_free(&L);
    return pt_ok(w);
}

/* One dump, fixed order: serves state_hash and state_dump. Include everything later responses depend on. */
static int on_dump(void *gp, pt_dump *d, int64_t *tick) {
    Game *g = (Game *)gp;
    pt_dump_begin(d);
    pt_dump_field_int(d, "tick", g->tick); pt_dump_field_int(d, "count", g->count); pt_dump_field_int(d, "prev_held", g->prev);
    pt_dump_end(d);
    *tick = g->tick;
    return 0;
}

int main(void) {
    static Game game;
    pt_ops ops = {0};
    pt_protect_stdout(); /* first thing, before the game initializes */
    ops.hello = on_hello; ops.reset = on_reset; ops.step = on_step; ops.perceive = on_perceive; ops.dump = on_dump;
    return pt_run(&ops, &game);
}
