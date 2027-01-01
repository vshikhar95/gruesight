/* gruesight adapter for Brogue CE. Only calls the game; copies none of its code. See GRUESIGHT_NOTES.md.
 *
 * The game blocks inside its own loop whenever it wants a key. It runs on its own thread, and the two threads take
 * strict turns: the game runs until it asks for the next key, then waits while the adapter answers the harness.
 * One tick is one key the game may take. A tick with no button held passes no time in the game. */
#define GRUESIGHT_IMPLEMENTATION
#include "gruesight.h"
#include <SDL.h>
#include <SDL_image.h>
#include <ctype.h>
#include <ftw.h>
#include <pthread.h>
#include "platform.h"
#include "tiles.h"
#include "Rogue.h"
#include "GlobalsBase.h"
#include "Globals.h"

int brogue_main(int argc, char **argv); /* the game's main(), renamed at compile time (run.sh) */
extern const char *brogueVersion;                /* src/variants/GlobalsBrogue.c */

/* Every command of the game that plays it. Left out: quit, save, load, new game, seed, easy mode, autopilot, and switches that only change colors. */
#define COMMANDS(C) \
    C(UP, "up", UP_ARROW) C(DOWN, "down", DOWN_ARROW) C(LEFT, "left", LEFT_ARROW) C(RIGHT, "right", RIGHT_ARROW) \
    C(UPLEFT, "upleft", NUMPAD_7) C(DOWNLEFT, "downleft", NUMPAD_1) C(UPRIGHT, "upright", NUMPAD_9) C(DOWNRIGHT, "downright", NUMPAD_3) \
    C(REST, "rest", REST_KEY) C(SEARCH, "search", SEARCH_KEY) C(YES, "yes", RETURN_KEY) C(NO, "no", ESCAPE_KEY) \
    C(EXPLORE, "explore", EXPLORE_KEY) C(TRAVEL_DOWN, "travel_down", DESCEND_KEY) C(TRAVEL_UP, "travel_up", ASCEND_KEY) C(REST_LONG, "rest_until_better", AUTO_REST_KEY) \
    C(INVENTORY, "inventory", INVENTORY_KEY) C(EQUIP, "equip", EQUIP_KEY) C(UNEQUIP, "unequip", UNEQUIP_KEY) C(APPLY, "apply", APPLY_KEY) \
    C(THROW, "throw", THROW_KEY) C(THROW_AGAIN, "throw_again", RETHROW_KEY) C(DROP, "drop", DROP_KEY) C(SWAP, "swap", SWAP_KEY) C(CALL, "call", CALL_KEY) C(RELABEL, "relabel", RELABEL_KEY) \
    C(LOOK, "look", RETURN_KEY) C(NEXT_TARGET, "next_target", TAB_KEY) \
    C(HELP, "help", BROGUE_HELP_KEY) C(DISCOVERIES, "discoveries", DISCOVERIES_KEY) C(MESSAGES, "messages", MESSAGE_ARCHIVE_KEY) C(FEATS, "feats", FEATS_KEY) \
    C(PAGE_UP, "page_up", PAGE_UP_KEY) C(PAGE_DOWN, "page_down", PAGE_DOWN_KEY) C(ERASE, "erase", DELETE_KEY)
#define C_ID(id, name, key) B_##id,
#define C_NAME(id, name, key) name,
#define C_KEY(id, name, key) key,
enum { COMMANDS(C_ID) B_LETTER, NBUTTONS = B_LETTER + 26 };
/* the first eight are in the order of the game's nbDirs */
static const char *const BUTTONS[NBUTTONS] = {COMMANDS(C_NAME) "letter_a", "letter_b", "letter_c", "letter_d", "letter_e", "letter_f", "letter_g", "letter_h", "letter_i",
    "letter_j", "letter_k", "letter_l", "letter_m", "letter_n", "letter_o", "letter_p", "letter_q", "letter_r", "letter_s", "letter_t", "letter_u", "letter_v", "letter_w", "letter_x", "letter_y", "letter_z"};
static const signed long KEYS[B_LETTER] = {COMMANDS(C_KEY)};
enum { WIDTH = 1600, HEIGHT = 1000 };

/* ---- the game thread ---- */
static pthread_mutex_t mu = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cv = PTHREAD_COND_INITIALIZER;
static int game_turn, over, started;
static int typing, dancing; /* what the game said when it asked for the key: it takes typed text; the map's colors move (not while you aim) */
static signed long next_key;
static short screen[ROWS][COLS]; /* the glyph the game last plotted in each cell */
static short sidebar[ROWS][COLS]; /* the same, from when no box was open; only the columns left of the map are used */
static char seed_arg[24], tmpdir[] = "/tmp/gruesight-brogue.XXXXXX";

static void hand_over(int to_game) {
    pthread_mutex_lock(&mu);
    game_turn = to_game; pthread_cond_broadcast(&cv);
    while (game_turn == to_game) pthread_cond_wait(&cv, &mu);
    pthread_mutex_unlock(&mu);
}

static FILE *live; /* --live: a person plays in a window, and every key the game takes is written here */
static signed long live_key(void);
static void con_event(rogueEvent *e, boolean text, boolean dance) {
    typing = text; dancing = dance;
    if (live) next_key = live_key(); else hand_over(0);
    e->eventType = KEYSTROKE; e->param1 = next_key; e->param2 = 0; e->controlKey = e->shiftKey = false;
}
static void con_plot(enum displayGlyph g, short x, short y, short fr, short fg, short fb, short br, short bg, short bb) {
    screen[y][x] = g;
    sdlConsole.plotChar(g, x, y, fr, fg, fb, br, bg, bb);
}
/* never "a key interrupted this", also with a person playing: the game must not notice who plays */
static boolean con_pause(short ms, PauseBehavior b) { if (live) sdlConsole.pauseForMilliseconds(ms, b); return false; }
static boolean con_modifier(int m) { (void)m; return false; }
static enum graphicsModes con_graphics(enum graphicsModes m) { return sdlConsole.setGraphicsMode(m); }
static void con_loop(void) {
    if (SDL_Init(SDL_INIT_VIDEO) < 0 || !(IMG_Init(IMG_INIT_PNG) & IMG_INIT_PNG)) { fprintf(stderr, "SDL: %s\n", SDL_GetError()); exit(1); }
    initTiles();
    if (live) { resizeWindow(-1, -1); rogueMain(); exit(0); }
    resizeWindow(800, 500); /* smaller than the dummy display, or the game goes full screen */
    { Uint32 id = 1; while (id < 1000 && !SDL_GetWindowFromID(id)) id++; /* not always 1: Homebrew's SDL2 (on SDL3) counts other objects too */
      SDL_SetWindowSize(SDL_GetWindowFromID(id), WIDTH, HEIGHT); SDL_PumpEvents(); }
    refreshScreen(); updateScreen(); refreshScreen(); /* sdl2-compat's renderer keeps the old size until something is drawn: draw once, then all again */
    rogueMain();
    over = 1; /* not reached: a finished game is never given another key */
    for (;;) hand_over(0);
}
struct brogueConsole pt_console = {con_loop, con_pause, con_event, con_plot, NULL, con_modifier, NULL, NULL, con_graphics};

static void *game_thread(void *unused) {
    char *argv[] = {"brogue", "--no-gpu", "--graphics", "--data-dir", getenv("BROGUE_DATA"), "--seed", seed_arg, "-n", NULL};
    (void)unused;
    pthread_mutex_lock(&mu); while (!game_turn) pthread_cond_wait(&cv, &mu); pthread_mutex_unlock(&mu);
    exit(brogue_main(8, argv)); /* only on a bad start */
}

static int rm_entry(const char *p, const struct stat *s, int t, struct FTW *f) { (void)s; (void)t; (void)f; return remove(p); }
static void cleanup(void) { nftw(tmpdir, rm_entry, 8, FTW_DEPTH | FTW_PHYS); }

/* ---- reading the screen ---- */
/* The printable text of row y, columns x0..x1-1, trimmed. */
static char *text_of(const short grid[ROWS][COLS], int y, int x0, int x1, char *out) {
    int n = 0, x;
    for (x = x0; x < x1; x++) { short g = grid[y][x]; out[n++] = g > 32 && g < 127 ? (char)g : ' '; }
    while (n && out[n - 1] == ' ') n--;
    out[n] = 0;
    while (*out == ' ') out++;
    return out;
}
static char *row_text(int y, int x0, int x1, char *out) { return text_of(screen, y, x0, x1, out); }
enum { MAPX = STAT_BAR_WIDTH + 1 };
/* In tile graphics the map draws no letters, so letters over the map are a text box (a question, a list). */
static int box_text(int y) { int x; for (x = MAPX; x < COLS; x++) if (screen[y][x] < 128 && isalpha(screen[y][x])) return 1; return 0; }
static int has_box(void) { int y; for (y = MESSAGE_LINES; y < MESSAGE_LINES + DROWS; y++) if (box_text(y)) return 1; return 0; }
/* An item's description can start left of the map, over the sidebar: its left edge is where the sidebar has changed. */
static int box_left(void) {
    int x, y, left = MAPX;
    for (y = MESSAGE_LINES; y < MESSAGE_LINES + DROWS; y++) if (box_text(y)) for (x = 0; x < left; x++) if (screen[y][x] != sidebar[y][x] && screen[y][x] > 32) left = x;
    return left;
}
/* A row of a box, with " | " for wide gaps (columns, buttons, a list beside a description). */
static char *box_row(int y, int left, char *out) {
    char b[COLS + 1], *t = row_text(y, left, COLS, b), *o = out; int gap;
    while (*t) {
        for (gap = 0; t[gap] == ' '; gap++) {}
        if (gap > 3) { o += sprintf(o, " | "); t += gap; } else *o++ = *t++;
    }
    *o = 0;
    return out;
}
static int has_more(void) {
    int y; char b[COLS + 1];
    for (y = MESSAGE_LINES - 1; y <= MESSAGE_LINES; y++) if (strstr(row_text(y, MAPX, COLS, b), "--MORE--")) return 1;
    return 0;
}

/* The game's cursor is on the map: while aiming, while looking around, or at the end of a marked route. */
static int reading; /* the last key opened a page to read (help and the like) */
static int has_cursor(void) { return !over && isPosInMap(rogue.cursorLoc) && !typing && !has_more() && !(reading && has_box()); }
static int aiming(void) { return has_cursor() && !rogue.cursorMode && !dancing && !has_box(); }
/* A box beside the cursor only describes what is under it. Any other box waits for an answer. */
static int asks(void) { return has_more() || (has_box() && !has_cursor()); }

/* ---- what the player knows about a cell ---- */
static int known(int x, int y) { return isPosInMap((pos){x, y}) && (pmap[x][y].flags & (DISCOVERED | MAGIC_MAPPED)) != 0; }
static const floorTileType *tile_at(int x, int y) {
    return &tileCatalog[playerCanSee(x, y) ? pmap[x][y].layers[highestPriorityLayer(x, y, true)] : pmap[x][y].rememberedTerrain];
}
static unsigned long flags_at(int x, int y) {
    unsigned long f = 0; int l;
    if (!playerCanSee(x, y)) return pmap[x][y].rememberedTerrainFlags;
    for (l = 0; l < NUMBER_TERRAIN_LAYERS; l++) f |= tileCatalog[pmap[x][y].layers[l]].flags;
    return f;
}
static int solid(int x, int y) { return (flags_at(x, y) & T_OBSTRUCTS_PASSABILITY) != 0; }
/* A solid thing that gives way or acts when you walk into it: a bloodwort pod, a lever, a glass dewar (playerMoves() in Movement.c). */
static int reacts(int x, int y) { return known(x, y) && tile_at(x, y)->flags & T_OBSTRUCTS_PASSABILITY && tile_at(x, y)->mechFlags & TM_PROMOTES_ON_PLAYER_ENTRY; }
static int hazard(int x, int y) { return (flags_at(x, y) & (T_PATHING_BLOCKER & ~T_OBSTRUCTS_PASSABILITY)) != 0; }
static int can_step(int d) {
    int x = player.loc.x + nbDirs[d][0], y = player.loc.y + nbDirs[d][1];
    return known(x, y) && !solid(x, y) && !diagonalBlocked(player.loc.x, player.loc.y, x, y, true);
}
static item *visible_item(int x, int y) {
    item *it;
    if (playerCanSee(x, y)) for (it = floorItems->nextItem; it; it = it->nextItem) if (it->loc.x == x && it->loc.y == y) return it;
    return NULL;
}
static unsigned long item_at(int x, int y) { /* category, 0 for none */
    item *it = visible_item(x, y);
    return playerCanSee(x, y) ? (it ? it->category : 0) : pmap[x][y].rememberedItemCategory;
}
static const struct { unsigned long cat; char glyph; const char *name; } ITEMS[] = {
    {FOOD, ':', "food"}, {WEAPON, ')', "a weapon"}, {ARMOR, '[', "armor"}, {POTION, '!', "a potion"}, {SCROLL, '?', "a scroll"},
    {STAFF, '/', "a staff"}, {WAND, '/', "a wand"}, {RING, '=', "a ring"}, {CHARM, '=', "a charm"}, {GOLD, '$', "gold"},
    {AMULET, '=', "the amulet"}, {GEM, '=', "a gem"}, {KEY, '=', "a key"}};
static int item_kind(unsigned long cat) { int i; for (i = 0; i < (int)(sizeof ITEMS / sizeof *ITEMS); i++) if (cat & ITEMS[i].cat) return i; return -1; }

static creature *seen_monster(int x, int y) {
    for (creatureIterator it = iterateCreatures(monsters); hasNextCreature(it);) {
        creature *m = nextCreature(&it);
        if (m->loc.x == x && m->loc.y == y && canSeeMonster(m)) return m;
    }
    return NULL;
}
static const char *mood(const creature *m) {
    if (m->info.flags & MONST_INANIMATE) return "an object";
    if (m->bookkeepingFlags & MB_CAPTIVE) return "captive";
    switch (m->creatureState) {
        case MONSTER_SLEEPING: return "sleeping";
        case MONSTER_ALLY: return "your ally";
        case MONSTER_FLEEING: return "fleeing";
        case MONSTER_WANDERING: return "wandering";
        default: return "hunting";
    }
}
static const char *monster_name(const creature *m) { return player.status[STATUS_HALLUCINATING] ? "shifting shape" : m->info.monsterName; }

static char map_char(int x, int y) {
    unsigned long f; creature *m; int k; enum displayGlyph g;
    if (x == player.loc.x && y == player.loc.y) return '@';
    if ((m = seen_monster(x, y))) return player.status[STATUS_HALLUCINATING] ? 'X' : (char)toupper((unsigned char)m->info.monsterName[0]);
    if (!known(x, y)) return ' ';
    if ((k = item_kind(item_at(x, y))) >= 0) return ITEMS[k].glyph;
    f = flags_at(x, y); g = tile_at(x, y)->displayChar;
    if (g == G_DOWN_STAIRS) return '>';
    if (g == G_UP_STAIRS || tile_at(x, y) == &tileCatalog[DUNGEON_EXIT]) return '<';
    if (g == G_CLOSED_DOOR) return '+';
    if (g == G_OPEN_DOOR || g == G_DOORWAY) return '\'';
    if (reacts(x, y)) return '*';
    if (f & T_OBSTRUCTS_PASSABILITY) return f & T_OBSTRUCTS_DIAGONAL_MOVEMENT ? '#' : '&';
    if (f & T_IS_DEEP_WATER) return '~';
    if (f & T_AUTO_DESCENT) return '_';
    if (hazard(x, y)) return '^';
    return '.';
}
static const char *offset(int x, int y, char *b) {
    int dx = x - player.loc.x, dy = y - player.loc.y; char h[24] = "", v[24] = "";
    if (dx) sprintf(h, "%d %s", abs(dx), dx > 0 ? "right" : "left");
    if (dy) sprintf(v, "%d %s", abs(dy), dy > 0 ? "down" : "up");
    sprintf(b, "%s%s%s", h, dx && dy ? ", " : "", v);
    return b;
}

/* ---- walking distances over what the player knows ---- */
static int walk[DCOLS][DROWS]; /* steps on foot from the player, -1 where no known safe way leads */
static int walkable(int x, int y) { return known(x, y) && !solid(x, y) && !hazard(x, y); }
static void walk_from_player(void) {
    static short qx[DCOLS * DROWS], qy[DCOLS * DROWS]; int head = 0, tail = 0, d, x, y;
    for (x = 0; x < DCOLS; x++) for (y = 0; y < DROWS; y++) walk[x][y] = -1;
    walk[player.loc.x][player.loc.y] = 0; qx[tail] = player.loc.x; qy[tail++] = player.loc.y;
    while (head < tail) {
        x = qx[head]; y = qy[head++];
        for (d = 0; d < 8; d++) {
            int nx = x + nbDirs[d][0], ny = y + nbDirs[d][1];
            if (!isPosInMap((pos){nx, ny}) || walk[nx][ny] >= 0 || !walkable(nx, ny) || diagonalBlocked(x, y, nx, ny, true)) continue;
            walk[nx][ny] = walk[x][y] + 1; qx[tail] = nx; qy[tail++] = ny;
        }
    }
}
static const char *on_foot(int x, int y, char *b) { /* a square you can't stand on is reached from beside it */
    int d, n = walk[x][y];
    if (n < 0) for (d = 0; d < 4; d++) { int nx = x + nbDirs[d][0], ny = y + nbDirs[d][1]; if (isPosInMap((pos){nx, ny}) && walk[nx][ny] >= 0 && (n < 0 || walk[nx][ny] + 1 < n)) n = walk[nx][ny] + 1; }
    if (n < 0) for (d = 0; d < 8; d++) if (reacts(x + nbDirs[d][0], y + nbDirs[d][1])) return "behind something solid that you can walk into";
    if (n < 0) return "no known way there";
    sprintf(b, "%d step%s on foot", n, n == 1 ? "" : "s");
    return b;
}
static int at_edge(int x, int y) { /* you could walk here, and something beside it is still unseen */
    int d;
    if (walk[x][y] < 0) return 0;
    for (d = 0; d < 8; d++) { int nx = x + nbDirs[d][0], ny = y + nbDirs[d][1]; if (isPosInMap((pos){nx, ny}) && !known(nx, ny)) return 1; }
    return 0;
}

/* ---- protocol ---- */
typedef struct { int64_t tick; int depth, hp, dead; unsigned char seen[NUMBER_MONSTER_KINDS]; } Game; /* all but tick: as last reported in events; seen: how many of each kind of creature were in view */

static int on_hello(void *gp, pt_w *w) {
    static const char *caps[] = {"blind", "assisted", "state_dump"}, *starts[] = {"new"};
    static const char *hints[] = {
        "turn-based: one tick is one key press, and nothing happens while no button is held",
        "a button held for several ticks is pressed once on each of them, so `hold left 3` walks three squares",
        "walk into a creature to attack it, onto an item to pick it up, and onto stairs to take them",
        "yes and no answer a question on the screen; yes also dismisses --MORE--, and no closes a list",
        "some keys take many turns at once: explore walks to unseen places, picks up items and fights what stands next to you, travel_down and travel_up go to stairs you know of, rest_until_better rests until healthy or for 100 turns; each stops when something comes into view. The first press of explore or travel only marks the way, the next one goes",
        "apply uses an item (eat, drink, read, zap), equip wields or wears it, unequip takes it off, throw and drop do what they say: each opens a list, where letter_a picks line a; no key at all is needed for an item you walk onto",
        "inventory lists what you carry; a letter there describes the item and offers what can be done with it",
        "to aim a throw, staff or wand, move the cursor with the direction buttons or next_target, then yes to fire or no to stop",
        "look moves a cursor over the map and describes what is under it; yes walks there, no puts the cursor away",
        "swap puts back the weapon or armor you wore before, throw_again throws the last thing again, call names an item, relabel changes its letter, erase deletes a typed letter",
        "help lists the game's own keyboard keys, discoveries the kinds of items known so far, messages the old messages (page_up and page_down scroll), feats the feats"};
    static const struct { const char *kind, *desc, *std, *field, *fdesc; } EV[] = {
        {"depth", "you arrived on a dungeon level", "scene", "place", "the level, as the screen names it"},
        {"death", "you died", "fail", NULL, NULL},
        {"health", "your health changed", NULL, "percent", "how full the health bar is now"},
        {"creature_seen", "a creature came into view: more of its kind are in view than one key press ago, or than when you arrived", NULL, "creature", "its name, as the text gives it"}};
    int i;
    (void)gp;
    pt_w_begin_object(w);
    pt_w_kstr(w, "protocol", "gruesight/1"); pt_w_kstr(w, "game", "brogue"); pt_w_kstr(w, "game_version", brogueVersion);
    pt_w_kint(w, "tick_rate", 1);
    pt_w_key(w, "screen"); pt_w_begin_object(w); pt_w_kint(w, "w", WIDTH); pt_w_kint(w, "h", HEIGHT); pt_w_end_object(w);
    pt_w_key(w, "buttons"); pt_w_str_array(w, BUTTONS, NBUTTONS);
    pt_w_key(w, "capabilities"); pt_w_str_array(w, caps, 3);
    pt_w_key(w, "starts"); pt_w_str_array(w, starts, 1);
    pt_w_key(w, "continuous_starts"); pt_w_str_array(w, starts, 1);
    pt_w_key(w, "hints"); pt_w_str_array(w, hints, sizeof hints / sizeof *hints);
    pt_w_key(w, "event_kinds"); pt_w_begin_array(w);
    for (i = 0; i < 4; i++) {
        pt_w_begin_object(w); pt_w_kstr(w, "kind", EV[i].kind); pt_w_kstr(w, "description", EV[i].desc);
        if (EV[i].std) pt_w_kstr(w, "standard", EV[i].std);
        pt_w_key(w, "fields"); pt_w_begin_object(w); if (EV[i].field) pt_w_kstr(w, EV[i].field, EV[i].fdesc); pt_w_end_object(w);
        pt_w_end_object(w);
    }
    pt_w_end_array(w);
    pt_w_end_object(w);
    return pt_ok(w);
}

static int percent(int a, int b) { return b > 0 ? (a > 0 ? (100 * a + b - 1) / b : 0) : 0; }
static void events(Game *g, pt_w *w) {
    unsigned char seen[NUMBER_MONSTER_KINDS] = {0};
    int hp = percent(player.currentHP, player.info.maxHP), dead = (player.bookkeepingFlags & MB_IS_DYING) != 0;
#define EVENT(k) pt_w_begin_object(w); pt_w_kint(w, "tick", g->tick); pt_w_kstr(w, "kind", k); pt_w_key(w, "data"); pt_w_begin_object(w)
#define END_EVENT pt_w_end_object(w); pt_w_end_object(w)
    if (rogue.depthLevel != g->depth) { char b[32]; sprintf(b, "Depth %d", rogue.depthLevel); EVENT("depth"); pt_w_kstr(w, "place", b); END_EVENT; }
    if (hp != g->hp) { EVENT("health"); pt_w_kint(w, "percent", hp); END_EVENT; }
    if (dead && !g->dead) { EVENT("death"); END_EVENT; }
    /* counted by kind, not by creature: the game gives a creature no lasting name, and its address differs between processes */
    if (rogue.depthLevel != g->depth) memset(g->seen, 0, sizeof g->seen);
    for (creatureIterator c = iterateCreatures(monsters); hasNextCreature(c);) {
        creature *m = nextCreature(&c); int k = m->info.monsterID;
        if (m->info.flags & MONST_INANIMATE || !canSeeMonster(m) || seen[k] == 255) continue;
        if (++seen[k] > g->seen[k]) { EVENT("creature_seen"); pt_w_kstr(w, "creature", monster_name(m)); END_EVENT; }
    }
    memcpy(g->seen, seen, sizeof seen);
    g->depth = rogue.depthLevel; g->hp = hp; g->dead = dead; over = over || dead;
}

static int on_reset(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp; pthread_t th; pthread_attr_t at;
    if (started) return pt_error(w, PT_INTERNAL, "one reset per process");
    if (!getenv("BROGUE_DATA")) return pt_error(w, PT_INTERNAL, "BROGUE_DATA is not set; start the adapter with gruesight/run.sh");
    if (!mkdtemp(tmpdir) || chdir(tmpdir)) return pt_error(w, PT_INTERNAL, "no private folder");
    atexit(cleanup); /* before the game's own atexit, so it runs after it */
    started = 1;
    /* the game reads seed 0 as "pick one from the clock" */
    sprintf(seed_arg, "%lld", (long long)pt_as_int(pt_get(req, "seed"), 0) + 1);
    setenv("SDL_VIDEODRIVER", "dummy", 1);
    pthread_attr_init(&at); pthread_attr_setstacksize(&at, 64 << 20);
    if (pthread_create(&th, &at, game_thread, NULL)) return pt_error(w, PT_INTERNAL, "no game thread");
    hand_over(1);
    memcpy(sidebar, screen, sizeof sidebar);
    memset(g, 0, sizeof *g); g->hp = 100;
    pt_w_begin_object(w); pt_w_key(w, "events"); pt_w_begin_array(w); events(g, w); pt_w_end_array(w);
    pt_w_kint(w, "tick", 0); pt_w_end_object(w);
    return pt_ok(w);
}

/* The key for a button, or 0 when it means nothing now and the tick passes unused. */
static signed long key_for(int b) {
    int cursor = has_cursor(), box = has_box() && !cursor;
    if (b < 0 || over) return 0;
    if (has_more()) return b == B_YES ? ACKNOWLEDGE_KEY : b == B_NO ? ESCAPE_KEY : 0;
    if (b == B_YES || b == B_NO) return box || typing || cursor ? KEYS[b] : 0;
    if (b >= B_LETTER) return box || typing ? 'a' + b - B_LETTER : 0; /* on the map a letter would be a command */
    if (b == B_PAGE_UP || b == B_PAGE_DOWN) return box ? KEYS[b] : 0;
    if (b == B_ERASE) return typing && !box ? KEYS[b] : 0;
    if (b == B_RELABEL && box) return KEYS[b]; /* a choice beside an item's description; its letter is a capital R */
    if (box || typing) return 0; /* a move or a command never answers a question */
    if (b < 8 || b == B_NEXT_TARGET) return KEYS[b];
    return aiming() || (b == B_LOOK && cursor) ? 0 : KEYS[b];
}
static signed long press(int b) {
    signed long key = key_for(b);
    if (key && b != B_PAGE_UP && b != B_PAGE_DOWN) reading = b == B_HELP || b == B_DISCOVERIES || b == B_MESSAGES || b == B_FEATS;
    return key;
}
/* The held button (the first in the list wins), -1 for none, -2 for an unknown name. */
static int held_button(const pt_val *arr) {
    int best = -1; size_t i;
    if (pt_typeof(arr) == PT_NULL) return -1;
    if (arr->type != PT_ARR) return -2;
    for (i = 0; i < arr->len; i++) {
        const char *n = pt_as_str(arr->kids[i]); int b = 0;
        while (n && b < NBUTTONS && strcmp(n, BUTTONS[b])) b++;
        if (!n || b == NBUTTONS) return -2;
        if (best < 0 || b < best) best = b;
    }
    return best;
}

static int on_step(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp; int64_t frames, i; int held;
    if (!started) return pt_error(w, PT_BAD_REQUEST, "reset first");
    if (!pt_get_int(req, "frames", &frames) || frames < 1) return pt_error(w, PT_BAD_REQUEST, "frames must be an integer >= 1");
    if ((held = held_button(pt_get(req, "buttons"))) == -2) return pt_error(w, PT_BAD_REQUEST, "unknown button");
    pt_w_begin_object(w); pt_w_key(w, "events"); pt_w_begin_array(w);
    for (i = 0; i < frames; i++) {
        g->tick++;
        if (!(next_key = press(held))) continue;
        hand_over(1);
        if (!has_box()) memcpy(sidebar, screen, sizeof sidebar);
        events(g, w);
    }
    pt_w_end_array(w); pt_w_kint(w, "tick", g->tick); pt_w_end_object(w);
    return pt_ok(w);
}

/* The row of buttons at the very bottom is always drawn, so an empty lower right quarter means the game drew at another size. */
static int filled(const SDL_Surface *s) {
    int x, y;
    for (y = s->h / 2; y < s->h; y++) for (x = s->w / 2; x < s->w; x++) if (((const Uint32 *)((const char *)s->pixels + y * s->pitch))[x] & 0xFFFFFF) return 1;
    return 0;
}
static int render(const char *path) {
    SDL_Surface *s; int bad;
    updateScreen();
    if (!(s = captureScreen())) return -1;
    bad = s->w != WIDTH || s->h != HEIGHT ? fprintf(stderr, "the screen is %dx%d, not %dx%d\n", s->w, s->h, WIDTH, HEIGHT)
        : !over && !filled(s) ? fprintf(stderr, "the game filled only part of the screen\n") : IMG_SavePNG(s, path);
    SDL_FreeSurface(s);
    return bad;
}

static void perceive_sidebar(pt_lines *L, int covered) {
    char b[COLS + 1], line[400] = ""; int y;
    for (y = 0; y < ROWS - 1; y++) {
        char *t = text_of(covered ? sidebar : screen, y, y ? 0 : 3, STAT_BAR_WIDTH, b); /* row 0 starts with your picture and a colon */
        if (!*t) break;
        if (*line) strcat(line, "; ");
        /* the label can carry the last change, as in "Health (-26%)" */
        if (!strncmp(t, "Health", 6)) sprintf(line + strlen(line), "health bar %d%% full%s", percent(player.currentHP, player.info.maxHP), t + 6);
        else if (!strcmp(t, "Nutrition")) sprintf(line + strlen(line), "nutrition bar %d%% full", percent(player.status[STATUS_NUTRITION], STOMACH_SIZE));
        else strcat(line, t);
    }
    pt_line(L, PT_GAME, NULL, "%s.", line);
}

/* The ways on: each stretch of edge squares that touch counts once, by its nearest square; the nearest first. */
static void perceive_ways(pt_lines *L) {
    enum { MOST = 8 };
    static char seen[DCOLS][DROWS]; static short qx[DCOLS * DROWS], qy[DCOLS * DROWS]; int x, y, d, n = 0, i, j; struct { int x, y; } best[DCOLS * DROWS / 4]; char at[64], foot[40];
    memset(seen, 0, sizeof seen);
    for (y = 0; y < DROWS; y++) for (x = 0; x < DCOLS; x++) {
        int head = 0, tail = 0, bx = x, by = y;
        if (seen[x][y] || !at_edge(x, y)) continue;
        seen[x][y] = 1; qx[tail] = x; qy[tail++] = y;
        while (head < tail) {
            int cx = qx[head], cy = qy[head++];
            if (walk[cx][cy] < walk[bx][by]) { bx = cx; by = cy; }
            for (d = 0; d < 8; d++) {
                int nx = cx + nbDirs[d][0], ny = cy + nbDirs[d][1];
                if (isPosInMap((pos){nx, ny}) && !seen[nx][ny] && at_edge(nx, ny)) { seen[nx][ny] = 1; qx[tail] = nx; qy[tail++] = ny; }
            }
        }
        for (i = n++; i > 0 && walk[best[i - 1].x][best[i - 1].y] > walk[bx][by]; i--) best[i] = best[i - 1];
        best[i].x = bx; best[i].y = by;
    }
    for (j = 0; j < n && j < MOST; j++) {
        x = best[j].x; y = best[j].y;
        if (walk[x][y]) pt_line(L, PT_DERIVED, "a square you can walk to, next to one you have not seen", "Unexplored beyond: %s, %s of you, at column %d row %d, %s.", tile_at(x, y)->description, offset(x, y, at), x, y, on_foot(x, y, foot));
        else pt_line(L, PT_DERIVED, "a square you can walk to, next to one you have not seen", "Unexplored right next to you.");
    }
    if (n > MOST) pt_line(L, PT_DERIVED, "the same, further away", "Unexplored beyond %d more places, further away.", n - MOST);
    if (!n) pt_line(L, PT_DERIVED, "no such square", "Unexplored: nothing in reach borders on it. There may be a hidden door.");
}

static void perceive_map(pt_lines *L) {
    int x, y, x0 = DCOLS, x1 = -1, y0 = DROWS, y1 = -1; char row[DCOLS + 1], tens[DCOLS + 1], ones[DCOLS + 1];
    for (x = 0; x < DCOLS; x++) for (y = 0; y < DROWS; y++) if (map_char(x, y) != ' ') { x0 = min(x0, x); x1 = max(x1, x); y0 = min(y0, y); y1 = max(y1, y); }
    pt_line(L, PT_AUTHORED, NULL, "Map of what you have seen of this level. Column numbers run across the top (tens, then ones), row numbers down the left. "
            "@ you; # wall; & other solid thing; * solid, but walking into it does something; . floor you can walk on; + closed door (walk into it to open); ' open door; > stairs down; < stairs up or the dungeon exit; "
            "~ deep water; _ chasm or hole; ^ other danger; ! potion; ? scroll; ) weapon; [ armor; / staff or wand; = ring, charm, key or gem; $ gold; : food; "
            "a capital letter is a creature; blank is unexplored.");
    for (x = x0; x <= x1; x++) { tens[x - x0] = x % 10 ? ' ' : (char)('0' + x / 10); ones[x - x0] = (char)('0' + x % 10); }
    tens[x1 - x0 + 1] = ones[x1 - x0 + 1] = 0;
    pt_line(L, PT_DERIVED, "map columns", "   %s", tens);
    pt_line(L, PT_DERIVED, "map columns", "   %s", ones);
    for (y = y0; y <= y1; y++) {
        for (x = x0; x <= x1; x++) row[x - x0] = map_char(x, y);
        row[x1 - x0 + 1] = 0;
        pt_line(L, PT_DERIVED, "one character per square the player knows", "%2d %s", y, row);
    }
}

/* For checks and scoring, never for a blind player: the player's own knowledge as data. */
static void card(pt_w *w) {
    int x, y, d; char row[DCOLS + 1];
    pt_w_begin_object(w);
    pt_w_kint(w, "x", player.loc.x); pt_w_kint(w, "y", player.loc.y); pt_w_kint(w, "hp", player.currentHP); pt_w_kint(w, "max_hp", player.info.maxHP);
    pt_w_kint(w, "depth", rogue.depthLevel); pt_w_kbool(w, "asking", asks());
    pt_w_key(w, "open"); pt_w_begin_object(w); for (d = 0; d < 8; d++) pt_w_kbool(w, BUTTONS[d], can_step(d)); pt_w_end_object(w);
    /* ' ' unknown, '#' solid and blocks diagonals, 'o' solid, 'x' dangerous, '.' walkable */
    pt_w_key(w, "known"); pt_w_begin_array(w);
    for (y = 0; y < DROWS; y++) {
        for (x = 0; x < DCOLS; x++) row[x] = !known(x, y) ? ' ' : solid(x, y) ? (flags_at(x, y) & T_OBSTRUCTS_DIAGONAL_MOVEMENT ? '#' : 'o') : hazard(x, y) ? 'x' : '.';
        row[DCOLS] = 0; pt_w_str(w, row);
    }
    pt_w_end_array(w);
    pt_w_key(w, "things"); pt_w_begin_array(w);
    for (y = 0; y < DROWS; y++) for (x = 0; x < DCOLS; x++) {
        creature *m = seen_monster(x, y); int k = known(x, y) ? item_kind(item_at(x, y)) : -1; enum displayGlyph g = known(x, y) ? tile_at(x, y)->displayChar : 0;
        const char *kind = m ? (m->creatureState == MONSTER_ALLY || m->bookkeepingFlags & MB_CAPTIVE || m->info.flags & MONST_INANIMATE ? "other" : "enemy") : k >= 0 ? "item"
                             : g == G_DOWN_STAIRS ? "down" : g == G_UP_STAIRS || (known(x, y) && tile_at(x, y) == &tileCatalog[DUNGEON_EXIT]) ? "up" : g == G_CLOSED_DOOR || g == G_OPEN_DOOR || g == G_DOORWAY ? "door" : NULL;
        if (!kind || (!m && x == player.loc.x && y == player.loc.y)) continue;
        pt_w_begin_object(w); pt_w_kstr(w, "kind", kind); pt_w_kstr(w, "name", m ? monster_name(m) : k >= 0 ? ITEMS[k].name : tile_at(x, y)->description);
        pt_w_kint(w, "x", x); pt_w_kint(w, "y", y); pt_w_kbool(w, "visible", playerCanSee(x, y) != 0); pt_w_end_object(w);
    }
    pt_w_end_array(w);
    pt_w_end_object(w);
}

static void cursor_line(pt_lines *L, const char *before, const char *after) {
    int x = rogue.cursorLoc.x, y = rogue.cursorLoc.y; char at[64]; creature *m = seen_monster(x, y); int k = known(x, y) ? item_kind(item_at(x, y)) : -1;
    if (x == player.loc.x && y == player.loc.y) pt_line(L, PT_DERIVED, "the game's cursor", "%s yourself. %s", before, after);
    else pt_line(L, PT_DERIVED, "the game's cursor", "%s %s, %s of you, at column %d row %d. %s", before,
                 m ? monster_name(m) : k >= 0 ? ITEMS[k].name : known(x, y) ? tile_at(x, y)->description : "a square you have not seen", offset(x, y, at), x, y, after);
}

static int on_perceive(void *gp, const pt_val *req, pt_w *w) {
    Game *g = (Game *)gp; pt_lines L; const char *mode = pt_as_str(pt_get(req, "mode")), *png = pt_as_str(pt_get(req, "render"));
    int assisted = mode && !strcmp(mode, "assisted"), y, x, d, n, left; char b[COLS + 1], row[3 * COLS + 1], at[64];
    if (!started) return pt_error(w, PT_BAD_REQUEST, "reset first");
    if (png && render(png)) return pt_error(w, PT_INTERNAL, "cannot write %s", png); /* asked for by render.py only */
    pt_lines_init(&L);
    pt_line(&L, PT_GAME, NULL, "Depth %d.", rogue.depthLevel);
    left = asks() ? box_left() : MAPX; /* a box beside the cursor never covers the sidebar */
    perceive_sidebar(&L, left < MAPX);
    for (y = 0; y < MESSAGE_LINES; y++) { char *t = row_text(y, MAPX, COLS, b); if (*t) pt_line(&L, PT_GAME, NULL, "Message: %s", t); }
    for (y = MESSAGE_LINES; y < MESSAGE_LINES + DROWS; y++) if (box_text(y)) pt_line(&L, PT_GAME, NULL, "On screen, over the map: %s", box_row(y, left, row));
    { char *t = row_text(ROWS - 2, MAPX, COLS, b); if (*t) pt_line(&L, PT_GAME, NULL, "Below the map: %s", t); }
    if (over) pt_line(&L, PT_DERIVED, "the game is waiting on its death screen", "The game is over.");
    else if (has_more()) pt_line(&L, PT_DERIVED, "--MORE-- is on the screen", "The game waits for you: press yes to go on.");
    else if (typing && !has_box()) pt_line(&L, PT_DERIVED, "the game takes typed text", "The game waits for typing: letter buttons, then yes, or no to stop.");
    else if (aiming()) cursor_line(&L, "Aiming: the cursor is on", "The direction buttons and next_target move it, yes confirms, no cancels.");
    else if (has_cursor() && rogue.cursorMode) cursor_line(&L, "Looking around: the cursor is on", "The direction buttons and next_target move it, yes walks there, no puts it away.");
    else if (asks()) pt_line(&L, PT_DERIVED, "a text box is on the screen", "The game waits for an answer: yes, no, or the letter button of a choice it shows.");
    else if (has_cursor()) cursor_line(&L, "A route is marked to", "The same key again goes there (explore: explores on the way), no clears it. No time has passed yet.");
    for (n = 0, y = 0; y < DROWS; y++) for (x = 0; x < DCOLS; x++) {
        creature *m = seen_monster(x, y);
        if (!m) continue;
        n++;
        pt_line(&L, PT_DERIVED, "creature position minus yours, in squares", "Creature: %s (%s, health bar %d%% full), %s of you, at column %d row %d.",
                monster_name(m), mood(m), percent(m->currentHP, m->info.maxHP), offset(x, y, at), x, y);
    }
    if (!n) pt_line(&L, PT_DERIVED, "no creature is drawn", "No creatures in view.");
    walk_from_player();
    for (y = 0; y < DROWS; y++) for (x = 0; x < DCOLS; x++) {
        int k; const char *what; enum displayGlyph gl; char full[COLS * 3], foot[40];
        if (!known(x, y) || (x == player.loc.x && y == player.loc.y)) continue;
        k = item_kind(item_at(x, y)); gl = tile_at(x, y)->displayChar;
        if (visible_item(x, y)) { itemName(visible_item(x, y), full, true, true, NULL); what = full; }
        else what = k >= 0 ? ITEMS[k].name : gl == G_DOWN_STAIRS || gl == G_UP_STAIRS || tile_at(x, y)->mechFlags & TM_LIST_IN_SIDEBAR || reacts(x, y) ? tile_at(x, y)->description : NULL;
        if (what) pt_line(&L, PT_DERIVED, "its position minus yours, in squares", "Seen: %s, %s of you, at column %d row %d, %s.", what, offset(x, y, at), x, y, on_foot(x, y, foot));
    }
    {
        char s[1200] = "";
        for (d = 0; d < 8; d++) {
            int nx = player.loc.x + nbDirs[d][0], ny = player.loc.y + nbDirs[d][1]; creature *m = seen_monster(nx, ny);
            sprintf(s + strlen(s), "%s%s: %s%s", d ? "; " : "", BUTTONS[d], m ? monster_name(m) : known(nx, ny) ? tile_at(nx, ny)->description : "unknown",
                    !known(nx, ny) || can_step(d) || (m && solid(nx, ny)) ? "" : !m && reacts(nx, ny) ? " (solid, but walking into it does something)" : m ? " (out of reach round a corner)" : solid(nx, ny) ? " (blocked)" : " (blocked by a corner)");
        }
        pt_line(&L, PT_DERIVED, "the eight squares next to you", "Next to you: %s. You stand on %s, at column %d row %d.", s, tile_at(player.loc.x, player.loc.y)->description, player.loc.x, player.loc.y);
    }
    perceive_ways(&L);
    perceive_map(&L);
    if (assisted) pt_line(&L, PT_GAME, NULL, "Health %d of %d. Turn %lu.", player.currentHP, player.info.maxHP, rogue.playerTurnNumber);
    pt_w_begin_object(w);
    pt_w_kint(w, "tick", g->tick); pt_w_knum(w, "t_ms", (double)g->tick * 1000.0); pt_w_kstr(w, "mode", mode ? mode : "blind");
    pt_w_lines(w, &L);
    if (assisted) { pt_w_key(w, "ui"); pt_w_begin_object(w); pt_w_key(w, "card"); card(w); pt_w_end_object(w); }
    pt_w_end_object(w);
    pt_lines_free(&L);
    return pt_ok(w);
}

static int on_dump(void *gp, pt_dump *d, int64_t *tick) {
    Game *g = (Game *)gp; int i = 0, x, y, l; uint64_t h = PT_FNV_INIT; char k[40]; item *it;
    pt_dump_begin(d);
    pt_dump_field_int(d, "tick", g->tick);
    if (started) {
        /* the generator's state is private to Math.c; the seed and the number of draws fix it */
        pt_dump_field_int(d, "seed", (int64_t)rogue.seed); pt_dump_field_int(d, "draws", (int64_t)randomNumbersGenerated);
        pt_dump_field_int(d, "over", over); pt_dump_field_int(d, "asking", has_more() + 2 * has_box());
        pt_dump_field_int(d, "depth", rogue.depthLevel); pt_dump_field_int(d, "turn", (int64_t)rogue.absoluteTurnNumber);
        pt_dump_field_int(d, "gold", (int64_t)rogue.gold);
        pt_dump_field_int(d, "player.x", player.loc.x); pt_dump_field_int(d, "player.y", player.loc.y); pt_dump_field_int(d, "player.hp", player.currentHP);
        for (i = 0; i < NUMBER_OF_STATUS_EFFECTS; i++) if (player.status[i]) { sprintf(k, "player.status%d", i); pt_dump_field_int(d, k, player.status[i]); }
        i = 0;
        for (creatureIterator c = iterateCreatures(monsters); hasNextCreature(c); i++) {
            creature *m = nextCreature(&c); char v[80];
            sprintf(k, "monster%d", i); sprintf(v, "%s %d,%d hp%d state%d wait%d", m->info.monsterName, m->loc.x, m->loc.y, m->currentHP, m->creatureState, m->ticksUntilTurn);
            pt_dump_field_str(d, k, v);
        }
        for (i = 0, it = floorItems->nextItem; it; it = it->nextItem, i++) {
            char v[80]; sprintf(k, "item%d", i); sprintf(v, "%d/%d x%d %d,%d", (int)it->category, it->kind, it->quantity, it->loc.x, it->loc.y); pt_dump_field_str(d, k, v);
        }
        for (i = 0, it = packItems->nextItem; it; it = it->nextItem, i++) {
            char v[80]; sprintf(k, "pack%d", i); sprintf(v, "%d/%d x%d", (int)it->category, it->kind, it->quantity); pt_dump_field_str(d, k, v);
        }
        for (x = 0; x < DCOLS; x++) for (y = 0; y < DROWS; y++) {
            int32_t c[NUMBER_TERRAIN_LAYERS + 2];
            for (l = 0; l < NUMBER_TERRAIN_LAYERS; l++) c[l] = pmap[x][y].layers[l];
            c[l] = (int32_t)(pmap[x][y].flags & (DISCOVERED | VISIBLE | MAGIC_MAPPED | HAS_ITEM | HAS_MONSTER | HAS_PLAYER)); c[l + 1] = pmap[x][y].volume;
            h = pt_fnv64_update(h, c, sizeof c);
        }
        sprintf(k, "%016" PRIx64, h); pt_dump_field_str(d, "map", k);
    }
    pt_dump_end(d);
    *tick = g->tick;
    return 0;
}

/* ---- --live SEED OUT [KEYS]: a person plays; record.py turns OUT into an ordinary run ----
 * The game gets the same keys through key_for() as in a model's run, on the main thread (macOS opens windows only there).
 * OUT: one line per tick with the key, and the state hash whenever the game waits. KEYS plays these letters instead (tests). */
static Game live_game;
static const char *live_script;
/* the letters the game itself uses, by context */
static int live_button(signed long c) {
    int b;
    if (has_more()) return c == ESCAPE_KEY || c == 'n' ? B_NO : c == ' ' || c == RETURN_KEY || c == '\r' || c == 'y' ? B_YES : -1;
    if (c == '\r') c = RETURN_KEY;
    if (c == ' ') c = ESCAPE_KEY; /* the game takes the space bar as "no, close this" */
    if (asks() || typing) {
        if (c >= 'a' && c <= 'z') return B_LETTER + (int)c - 'a';
        for (b = B_YES; b < B_LETTER; b++) if (c == KEYS[b] && (b == B_YES || b == B_NO || b >= B_PAGE_UP || b == B_RELABEL)) return b;
        return -1;
    }
    if (c == RETURN_KEY) return has_cursor() ? B_YES : B_LOOK;
    { static const signed long also[] = {UP_KEY, DOWN_KEY, LEFT_KEY, RIGHT_KEY, UPLEFT_KEY, DOWNLEFT_KEY, UPRIGHT_KEY, DOWNRIGHT_KEY, NUMPAD_8, NUMPAD_2, NUMPAD_4, NUMPAD_6};
      for (b = 0; b < 12; b++) if (c == also[b]) return b % 8; }
    for (b = 0; b < B_LETTER; b++) if (c == KEYS[b]) return b;
    return -1;
}
static signed long live_key(void) {
    pt_dump d = {0}; char hash[17]; int64_t t; int b; signed long key;
    over = over || (player.bookkeepingFlags & MB_IS_DYING) != 0;
    on_dump(&live_game, &d, &t); pt_dump_hash(&d, hash); pt_buf_free(&d);
    fprintf(live, "{\"tick\":%lld,\"hash\":\"%s\"}\n", (long long)t, hash); fflush(live);
    for (;;) {
        rogueEvent e = {0};
        if (live_script) { if (!*live_script) exit(0); e.eventType = KEYSTROKE; e.param1 = *live_script++; }
        else sdlConsole.nextKeyOrMouseEvent(&e, typing, false); /* closing the window ends the process in here */
        if (e.eventType != KEYSTROKE) continue;
        if (over) exit(0); /* dead: any key closes the window */
        if ((b = live_button(e.param1)) < 0 || !(key = press(b))) continue;
        live_game.tick++;
        fprintf(live, "{\"button\":\"%s\"}\n", BUTTONS[b]); fflush(live);
        return key;
    }
}
static int live_main(int argc, char **argv) {
    static char seed[24];
    char *args[] = {"brogue", "--graphics", "--data-dir", getenv("BROGUE_DATA"), "--seed", seed, "-n", NULL};
    if (argc < 4 || !args[3] || !(live = fopen(argv[3], "w"))) { fprintf(stderr, "usage: run.sh --live SEED OUT [KEYS]\n"); return 2; }
    if (argc > 4) { live_script = argv[4]; setenv("SDL_VIDEODRIVER", "dummy", 1); }
    if (!mkdtemp(tmpdir) || chdir(tmpdir)) return 2;
    atexit(cleanup);
    sprintf(seed, "%lld", atoll(argv[2]) + 1); /* as in on_reset */
    started = 1; live_game.hp = 100;
    return brogue_main(7, args);
}

int main(int argc, char **argv) {
    static Game game;
    pt_ops ops = {0};
    if (argc > 1 && !strcmp(argv[1], "--live")) return live_main(argc, argv);
    pt_protect_stdout();
    ops.hello = on_hello; ops.reset = on_reset; ops.step = on_step; ops.perceive = on_perceive; ops.dump = on_dump;
    return pt_run(&ops, &game);
}
