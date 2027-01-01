/* A toy gruesight adapter on gruesight.h: hold UP / DOWN to count, CONFIRM to reset.
 *   cc -std=c99 -Wall -I sdk/c sdk/c/examples/counter.c -o counter     (gruesight.toml: adapter = ["./counter"]) */
#define GRUESIGHT_IMPLEMENTATION
#include "gruesight.h"
#include <stdio.h>

#define TICK_RATE 60
enum { UP, DOWN, CONFIRM, NBUTTONS };
static const char *const BUTTONS[NBUTTONS] = {"up", "down", "confirm"};

typedef struct { int64_t tick; int count; unsigned prev; int ready; } Game; /* prev: buttons held last tick */

/* "game code": its own logging goes to stdout. gs_protect_stdout() sends that to stderr. */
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

static int on_hello(void *gp, gs_w *w) {
    static const char *caps[] = {"blind", "assisted", "state_dump"}, *starts[] = {"zero", "ten"};
    (void)gp;
    gs_w_begin_object(w);
    gs_w_kstr(w, "protocol", "gruesight/1"); gs_w_kstr(w, "game", "counter-c"); gs_w_kstr(w, "game_version", "1");
    gs_w_kint(w, "tick_rate", TICK_RATE);
    gs_w_key(w, "screen"); gs_w_begin_object(w); gs_w_kint(w, "w", 160); gs_w_kint(w, "h", 90); gs_w_end_object(w);
    gs_w_key(w, "buttons"); gs_w_str_array(w, BUTTONS, NBUTTONS);
    gs_w_key(w, "capabilities"); gs_w_str_array(w, caps, 3);
    gs_w_key(w, "starts"); gs_w_str_array(w, starts, 2);
    gs_w_key(w, "event_kinds"); gs_w_begin_array(w);
    gs_w_begin_object(w); gs_w_kstr(w, "kind", "count"); gs_w_kstr(w, "description", "the counter changed");
    gs_w_key(w, "fields"); gs_w_begin_object(w); gs_w_kstr(w, "value", "new value"); gs_w_end_object(w); gs_w_end_object(w);
    gs_w_end_array(w);
    gs_w_end_object(w);
    return gs_ok(w);
}

static int on_reset(void *gp, const gs_val *req, gs_w *w) {
    Game *g = (Game *)gp;
    const char *start = gs_as_str(gs_get(req, "start"));
    /* seed any RNG here from gs_as_int(gs_get(req, "seed"), 0); this game has none */
    memset(g, 0, sizeof *g);
    g->count = start && !strcmp(start, "ten") ? 10 : 0; g->ready = 1;
    gs_w_begin_object(w); gs_w_kint(w, "tick", 0); gs_w_end_object(w);
    return gs_ok(w);
}

static int on_step(void *gp, const gs_val *req, gs_w *w) {
    Game *g = (Game *)gp; int64_t frames, i; unsigned held;
    if (!g->ready) return gs_error(w, GS_BAD_REQUEST, "reset first");
    if (!gs_get_int(req, "frames", &frames) || frames < 1) return gs_error(w, GS_BAD_REQUEST, "frames must be an integer >= 1");
    if (gs_buttons_mask(gs_get(req, "buttons"), BUTTONS, NBUTTONS, &held) < 0) return gs_error(w, GS_BAD_REQUEST, "unknown button");
    gs_w_begin_object(w); gs_w_key(w, "events"); gs_w_begin_array(w);
    for (i = 0; i < frames; i++) {
        if (!game_tick(g, held)) continue;
        gs_w_begin_object(w); gs_w_kint(w, "tick", g->tick); gs_w_kstr(w, "kind", "count");
        gs_w_key(w, "data"); gs_w_begin_object(w); gs_w_kint(w, "value", g->count); gs_w_end_object(w);
        gs_w_end_object(w);
    }
    gs_w_end_array(w); gs_w_kint(w, "tick", g->tick); gs_w_end_object(w);
    return gs_ok(w);
}

static int on_perceive(void *gp, const gs_val *req, gs_w *w) {
    Game *g = (Game *)gp; gs_lines L; const char *mode = gs_as_str(gs_get(req, "mode"));
    if (!g->ready) return gs_error(w, GS_BAD_REQUEST, "reset first");
    gs_lines_init(&L);
    gs_line(&L, GS_GAME, NULL, "The counter shows %d.", g->count);
    gs_line(&L, GS_DERIVED, "count % 2 == 0", "The number is %s.", g->count % 2 == 0 ? "even" : "odd");
    if (mode && !strcmp(mode, "assisted")) gs_line(&L, GS_GAME, NULL, "(tick %lld)", (long long)g->tick);
    gs_w_begin_object(w);
    gs_w_kint(w, "tick", g->tick); gs_w_knum(w, "t_ms", (double)g->tick * 1000.0 / TICK_RATE); gs_w_kstr(w, "mode", mode ? mode : "blind");
    gs_w_lines(w, &L);
    gs_w_end_object(w);
    gs_lines_free(&L);
    return gs_ok(w);
}

/* One dump, fixed order: serves state_hash and state_dump. Include everything later responses depend on. */
static int on_dump(void *gp, gs_dump *d, int64_t *tick) {
    Game *g = (Game *)gp;
    gs_dump_begin(d);
    gs_dump_field_int(d, "tick", g->tick); gs_dump_field_int(d, "count", g->count); gs_dump_field_int(d, "prev_held", g->prev);
    gs_dump_end(d);
    *tick = g->tick;
    return 0;
}

int main(void) {
    static Game game;
    gs_ops ops = {0};
    gs_protect_stdout(); /* first thing, before the game initializes */
    ops.hello = on_hello; ops.reset = on_reset; ops.step = on_step; ops.perceive = on_perceive; ops.dump = on_dump;
    return gs_run(&ops, &game);
}
