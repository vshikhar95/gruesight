// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) the NXEngine and NXEngine-evo authors (the adapted parts), 2026 The gruesight authors
// Adapted from the game: the movement model and its constants (player.cpp), sprite placement (game.cpp), the text
// box and Yes/No positions (TextBox/), and the three-argument CreateObject (ObjManager.cpp).
// gruesight adapter for NXEngine-evo (Cave Story). Linked with the game, including its unchanged src/main.cpp:
// the game's own main() does init, stage switching and the frame loop. One protocol tick is one pass of its
// gameloop at 50 Hz. SDL runs on the dummy video/audio drivers.
//
// Control: main() runs on the main thread; the protocol loop (or the frames renderer) runs on a second thread.
// Exactly one of the two runs at a time (give()). The game hands over in input_poll(), once per frame.
//
// Hooks (no source edits; see CMakeLists.txt), all by -D renames:
//   main.cpp: main, SDL_GetTicks, input_poll, settings_load, file_exists, SDL_free, SDL_ShowSimpleMessageBox,
//             flip, isWindowVisible
//   others:   SDL_GetPrefPath/SDL_GetBasePath (ResourceManager.cpp), AddText (tsc.cpp), CreateObject/CreateBullet
//             (ObjManager.cpp); game/misc_rng.cpp reaches the RNG seed.
// The renames depend on main.cpp's call order at the pinned commit; the notes list what each one assumes.

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <condition_variable>
#include <map>
#include <mutex>
#include <thread>
#include <set>
#include <memory>
#include <string>
#include <vector>
#include <sys/stat.h>
#include <unistd.h>

#define GRUESIGHT_IMPLEMENTATION
#include "gruesight.h"

// The adapter reads TSC's running script, the textbox lines and the yes/no prompt, which are private.
// Only this TU sees them public; the layout is unchanged.
#define private public
#include "nx.h"
#include "game.h"
#include "map.h"
#include "player.h"
#include "tsc.h"
#include "TextBox/TextBox.h"
#include "input.h"
#include "settings.h"
#include "profile.h"
#include "statusbar.h"
#include "screeneffect.h"
#include "caret.h"
#include "trig.h"
#include "ObjManager.h"
#include "debug.h"
#include "ResourceManager.h"
#include "sound/SoundManager.h"
#include "graphics/Renderer.h"
#include "graphics/Tileset.h"
#include "Utils/Logger.h"
#include "common/misc.h"
#undef private
#include <SDL.h>
#include <SDL_image.h>

using namespace NXE::Graphics;

// ---- from the game's main.cpp (compiled with -Dmain=nx_game_main) and game/misc_rng.cpp ------------------
int nx_game_main(int argc, char *argv[]);
uint32_t gs_rng_get();
void gs_rng_set(uint32_t s);

// ---- adapter state -------------------------------------------------------------------------------------
static const char *const BUTTONS[] = {"left", "right", "up", "down", "jump", "shoot", "prev_weapon", "next_weapon"};
static const int BUTTON_KEYS[] = {LEFTKEY, RIGHTKEY, UPKEY, DOWNKEY, JUMPKEY, FIREKEY, PREVWPNKEY, NEXTWPNKEY};
enum { NBUTTONS = 8 };
static const int TICK_RATE = 50; // Cave Story's logic rate (GAME_FPS)
static const int SCREEN_W = 320, SCREEN_H = 240;

struct Obs // per-tick observation diffed to derive events
{
  int curmap = -1;
  int script = -1;
  bool nod = false;
  bool ynj = false;
  int song = -1;
  bool locked = false;
  int hp = -1;
  bool dead = false;
  int answer = -1; // Yes/No answer picked this tick, before the script consumes it
};

static struct
{
  bool booted = false;
  int64_t tick = 0;
  int64_t song_tick = 0;    // tick the current song started (for sounds[].position_s)
  unsigned held = 0, prev = 0;
  std::string data_root, pref_dir;
  std::string data_fp;      // fingerprint of key data files (the data dir is outside git)
  Obs obs;
  std::string page;         // TSC text of the dialogue page being shown, not yet emitted
  int page_face = 0;
  int page_script = -1;
  int page_no = 0;          // pages emitted since the text box opened (dialogue page numbers)
  gs_w ev;                  // events of the current step (JSON array body)
  int nev = 0;
} A;

static void ev_begin(const char *kind)
{
  gs_w_begin_object(&A.ev);
  gs_w_kint(&A.ev, "tick", A.tick);
  gs_w_kstr(&A.ev, "kind", kind);
  gs_w_key(&A.ev, "data");
  gs_w_begin_object(&A.ev);
  A.nev++;
}
static void ev_end() { gs_w_end_object(&A.ev); gs_w_end_object(&A.ev); }

static std::string collapse(const std::string &s)
{
  std::string out;
  for (unsigned char c : s)
  {
    if (c == '\r' || c == '\n' || c == '\t' || c == ' ')
    {
      if (!out.empty() && out.back() != ' ') out += ' ';
    }
    else out += (char)c;
  }
  while (!out.empty() && out.back() == ' ') out.pop_back();
  return out;
}

static void flush_page()
{
  std::string line = collapse(A.page);
  A.page.clear();
  if (line.empty()) return;
  ev_begin("message");
  gs_w_kstr(&A.ev, "line", line.c_str());
  gs_w_kint(&A.ev, "page", ++A.page_no); // no "pages": TSC branches (FLJ, YNJ, EVE), so the total isn't known yet
  gs_w_kint(&A.ev, "face", A.page_face);
  gs_w_kint(&A.ev, "script", A.page_script);
  ev_end();
}

static bool textbox_empty(TextBox *tb)
{
  if (!tb->fCharsWaiting.empty()) return false;
  for (auto &l : tb->fLines)
    if (!l.empty()) return false;
  return true;
}

// tsc.cpp's textbox.AddText(str) lands here (via game/textbox_hook.cpp)
void gs_on_tsc_text(TextBox *tb, const std::string &s)
{
  bool shown = tb->IsVisible();
  if (shown && textbox_empty(tb)) flush_page(); // the box was cleared (CLR, CLO, EVE): a new page starts
  tb->AddText(s);
  if (!shown) return;
  if (A.page.empty())
  {
    A.page_face = tb->fFace;
    A.page_script = game.tsc ? game.tsc->GetCurrentScript() : -1;
  }
  A.page += s;
}

extern "C" char *gs_GetPrefPath(const char *, const char *) { return SDL_strdup(A.pref_dir.c_str()); }
extern "C" char *gs_GetBasePath(void) { return SDL_strdup(A.data_root.c_str()); }

static std::string song_name(int n)
{
  auto *sm = NXE::Sound::SoundManager::getInstance();
  if (n > 0 && n < (int)sm->_music_names.size()) return sm->_music_names[n];
  return n == 0 ? "silence" : "song " + std::to_string(n);
}

// Objects have no id of their own. ObjManager.cpp is compiled with CreateObject/CreateBullet renamed, so every
// creation passes through these wrappers and gets the next serial. (A first version keyed ids by scanning the
// object list for unseen pointers; malloc reuses addresses differently per process, so ids diverged.)
static std::map<Object *, int> g_ids; // live object -> serial; overwritten when an address is reused; never iterated
static int g_next_id = 1;
Object *gs_CreateObject_impl(int x, int y, int type, int xinertia, int yinertia, int dir, Object *linkedobject, uint32_t createflags);
Object *gs_CreateBullet_impl(int x, int y, int type);
Object *CreateObject(int x, int y, int type, int xinertia, int yinertia, int dir, Object *linkedobject, uint32_t createflags)
{
  Object *o = gs_CreateObject_impl(x, y, type, xinertia, yinertia, dir, linkedobject, createflags);
  if (o) g_ids[o] = g_next_id++;
  return o;
}
Object *CreateObject(int x, int y, int type) { return CreateObject(x, y, type, 0, 0, RIGHT, NULL, CF_DEFAULT); } // as ObjManager.cpp
Object *CreateBullet(int x, int y, int type)
{
  Object *o = gs_CreateBullet_impl(x, y, type);
  if (o) g_ids[o] = g_next_id++;
  return o;
}

static Obs observe()
{
  Obs o;
  o.curmap = game.curmap;
  ScriptInstance *s = game.tsc->GetCurrentScriptInstance();
  o.script = s ? s->scriptno : -1;
  o.nod = s && s->waitforkey;
  o.ynj = s && s->ynj_jump != -1;
  o.song = (int)NXE::Sound::SoundManager::getInstance()->currentSong();
  o.locked = player->inputs_locked || game.frozen;
  o.hp = player->hp;
  o.dead = player->dead;
  o.answer = o.ynj ? textbox.YesNoPrompt.fAnswer : -1;
  return o;
}

// Emit events for what changed between two observations (stamped A.tick).
static void diff_events(const Obs &a, const Obs &b)
{
  if (b.curmap != a.curmap && b.curmap >= 0 && b.curmap < num_stages)
  {
    ev_begin("stage_enter");
    gs_w_kstr(&A.ev, "place", stages[b.curmap].stagename);
    gs_w_kstr(&A.ev, "file", stages[b.curmap].filename);
    gs_w_kint(&A.ev, "map", b.curmap);
    ev_end();
  }
  if (b.script != a.script && b.script >= 0)
  {
    ev_begin("script_start");
    gs_w_kint(&A.ev, "script", b.script);
    ev_end();
  }
  if (b.nod && !a.nod) flush_page(); // the page is fully shown and waits for a key
  if (b.ynj && !a.ynj) flush_page();
  if (a.ynj && !b.ynj)
  {
    const char *opts[] = {"Yes", "No"};
    ev_begin("yes_no");
    gs_w_key(&A.ev, "options");
    gs_w_str_array(&A.ev, opts, 2);
    // the prompt sets fAnswer on the tick it is confirmed; the script reads it on the next tick
    int ans = a.answer != -1 ? a.answer : textbox.YesNoPrompt.fAnswer;
    gs_w_kstr(&A.ev, "picked", ans == YES ? "Yes" : "No");
    gs_w_kint(&A.ev, "script", a.script);
    ev_end();
  }
  if (!textbox.IsVisible() || b.script < 0) flush_page();
  if (!textbox.IsVisible()) A.page_no = 0;
  if (b.song != a.song)
  {
    if (a.song > 0)
    {
      ev_begin("music");
      gs_w_kstr(&A.ev, "track", song_name(a.song).c_str());
      gs_w_kstr(&A.ev, "action", "stop");
      gs_w_kint(&A.ev, "song", a.song);
      ev_end();
    }
    if (b.song > 0)
    {
      ev_begin("music");
      gs_w_kstr(&A.ev, "track", song_name(b.song).c_str());
      gs_w_kstr(&A.ev, "action", "start");
      gs_w_kint(&A.ev, "song", b.song);
      ev_end();
    }
  }
  if (b.locked != a.locked)
  {
    ev_begin("controls");
    gs_w_kbool(&A.ev, "locked", b.locked);
    ev_end();
  }
  if (a.hp >= 0 && b.hp != a.hp)
  {
    ev_begin("hp_change");
    gs_w_kint(&A.ev, "hp", b.hp);
    gs_w_kint(&A.ev, "delta", b.hp - a.hp);
    ev_end();
  }
  if (b.dead && !a.dead)
  {
    ev_begin("death");
    gs_w_kstr(&A.ev, "reason", player->drowned ? "drowned" : "hp reached 0");
    ev_end();
  }
}

// ---- flight detector: experimental kinds takeoff/apex/land ----
// Runs once per game tick, after the game's frame. Positions are Quote's centre in integer tenths of a tile (y down).
// Supported = riding an object, or blockd and not moving up (blockd is computed before the tick's move, so the
// jump tick still has it set; yinertia < 0 marks it). Swimming and a hidden player are not flights.
// ponytail: no airborne re-jump (Booster) handling; a booster start inside a flight stays in that flight.
static struct
{
  bool init = false, prev_supported = true, airborne = false, apex_open = false;
  int map = -1, flight = 0, take_hp = 0;
  int prev_x = 0, prev_y = 0, take_x = 0, take_y = 0, best_x = 0, best_y = 0; // 1/512 px, unrounded
  int64_t best_tick = -1;
} F;

static bool supported()
{
  if (player->hide || (player->touchattr & TA_WATER) || player->riding) return true;
  return player->blockd && player->yinertia >= 0;
}
static int tenths(int v) // 1/512 px -> tenths of a tile, half away from zero, integer arithmetic
{
  const int64_t d = TILE_W * CSFI;
  int64_t n = (int64_t)v * 10;
  return (int)(n >= 0 ? (n + d / 2) / d : -((-n + d / 2) / d));
}
static void ev_pos(int x, int y)
{
  gs_w_kint(&A.ev, "x", tenths(x));
  gs_w_kint(&A.ev, "y", tenths(y));
}
static void start_flight(int x, int y, const char *cause)
{
  F.flight++;
  F.airborne = F.apex_open = true;
  F.take_x = F.best_x = x, F.take_y = F.best_y = y, F.best_tick = A.tick;
  F.take_hp = player->hp;
  ev_begin("takeoff");
  gs_w_kint(&A.ev, "flight", F.flight);
  ev_pos(x, y);
  gs_w_kstr(&A.ev, "cause", cause);
  ev_end();
}

static void flight_tick()
{
  bool sup = supported();
  int x = player->CenterX(), y = player->CenterY();
  if (game.curmap != F.map) // a new stage: set state, no transition (Quote may spawn airborne)
  {
    F.map = game.curmap, F.airborne = F.apex_open = false;
    if (!sup) start_flight(x, y, "other");
    F.prev_supported = sup, F.prev_x = x, F.prev_y = y;
    return;
  }
  // order inside a tick: land, takeoff, apex
  bool apex = false;
  int ax = 0, ay = 0, aflight = 0;
  int64_t atick = 0;
  auto close_apex = [&]() { // the apex is known: emit it last, and only if it beat the takeoff height
    if (F.apex_open && F.best_y < F.take_y) apex = true, ax = F.best_x, ay = F.best_y, atick = F.best_tick, aflight = F.flight;
    F.apex_open = false;
  };
  if (F.airborne && sup)
  {
    close_apex();
    ev_begin("land");
    gs_w_kint(&A.ev, "flight", F.flight);
    ev_pos(x, y);
    if (F.take_hp > player->hp) gs_w_kint(&A.ev, "hp_lost", F.take_hp - player->hp);
    ev_end();
    F.airborne = false;
  }
  // takeoff from where Quote last stood, so rise = takeoff.y - apex.y is the height above the ground
  if (!F.airborne && F.prev_supported && !sup)
    start_flight(F.prev_x, F.prev_y, player->jumping ? "jump" : player->yinertia >= 0 ? "fall" : "other");
  if (F.airborne && F.apex_open)
  {
    if (y <= F.best_y) F.best_x = x, F.best_y = y, F.best_tick = A.tick; // ties go to the last tied tick
    else close_apex();                                                   // first strictly worse tick
  }
  if (apex)
  {
    ev_begin("apex");
    gs_w_kint(&A.ev, "flight", aflight);
    ev_pos(ax, ay);
    gs_w_kint(&A.ev, "at_tick", atick);
    ev_end();
  }
  F.prev_supported = sup, F.prev_x = x, F.prev_y = y;
}

static std::string g_capture; // frames renderer: PNG path to write after this tick's drawing
static bool save_png(const std::string &path);


// ---- the hand-over between the game thread and the protocol thread ---------------------------------------
static struct
{
  std::mutex mu;
  std::condition_variable cv;
  bool game_turn = false;
  bool quit = false;       // the game's main() returned
  std::string fatal;       // text of the game's own fatal error box
  uint32_t seed = 0;
  Obs before;              // observation before the first stage is entered
} G;

// Let the other side run, and sleep until it hands back.
static void give(bool to_game)
{
  std::unique_lock<std::mutex> l(G.mu);
  G.game_turn = to_game;
  G.cv.notify_all();
  G.cv.wait(l, [&] { return G.game_turn != to_game; });
}

static void capture()
{
  if (g_capture.empty()) return;
  if (!save_png(g_capture)) _exit(1);
  g_capture.clear();
}

// ---- hooks the game's main.cpp calls -------------------------------------------------------------------
// settings_load(): the private pref dir is empty, so these are the defaults; pin what affects play anyway.
bool gs_settings_load(Settings *)
{
  bool r = settings_load();
  settings->resolution = 1; // 320x240, scale 1: the screen width changes scrolling, so it is part of the game
  settings->fullscreen = false;
  settings->show_fps = false;
  settings->strafing = false;
  settings->control_scheme = false;
  settings->new_music = 0;
  settings->skip_intro = true; // with gs_file_exists: main() takes its "continue a save" path, never the intro
  return r;
}
bool gs_file_exists(const char *) { return true; }

// main() frees the save file name just before its main loop: choose "New game" (with the opening transmission),
// as the title screen does. The game's loop then enters the first stage itself.
extern "C" void gs_SDL_free(void *p)
{
  SDL_free(p);
  settings->skip_intro = false;
  gs_rng_set(G.seed);
  A.tick = 0;
  A.held = A.prev = 0;
  gs_w_reset(&A.ev);
  gs_w_begin_array(&A.ev);
  A.nev = 0;
  G.before = observe();
  game.switchstage.mapno = NEW_GAME_FROM_MENU;
}

// gameloop() runs a frame when 20 ms have passed: let them have passed at every look.
extern "C" Uint32 gs_SDL_GetTicks(void)
{
  static Uint32 t = 0;
  return t += 1000 / TICK_RATE;
}

// run_tick() polls input once, before game.tick(). So this is the frame boundary: close the previous tick
// (including any stage switch main() did after it), hand over, then press this tick's buttons.
void gs_input_poll()
{
  static bool first = true;
  if (first)
  {
    first = false;
    A.obs = observe();
    diff_events(G.before, A.obs);
    // tick 0: set the detector's state without a transition. Block flags are first computed by the first game tick
    // (player.blocks is 0 at reset), so support can't be judged here; take Quote as standing. A new game never
    // spawns him airborne, so the spec's "takeoff other at tick 0" case doesn't arise.
    F.init = true, F.map = game.curmap, F.prev_supported = true, F.airborne = F.apex_open = false;
    F.prev_x = player->CenterX(), F.prev_y = player->CenterY();
  }
  else
  {
    Obs now = observe();
    diff_events(A.obs, now);
    flight_tick();
    if (now.song != A.obs.song) A.song_tick = A.tick;
    A.obs = now;
  }
  capture(); // tick 0, and any frame main() did not flip
  give(false);
  memset(inputs, 0, sizeof(inputs));
  for (int i = 0; i < NBUTTONS; i++)
    if (A.held & (1u << i)) inputs[BUTTON_KEYS[i]] = true;
}

// Renderer::flip() as run_tick() calls it (via game/loop_hook.cpp): the finished frame is still unpresented.
void gs_on_flip(Renderer *r)
{
  capture();
  r->flip();
}

extern "C" int gs_ShowMessageBox(Uint32, const char *, const char *message, SDL_Window *)
{
  G.fatal = message;
  fprintf(stderr, "gruesight: game fatal error: %s\n", message);
  return 0;
}

// One logic frame.
static bool advance(unsigned held)
{
  A.tick++;
  A.prev = A.held;
  A.held = held;
  if (G.quit) return false;
  give(true);
  return !G.quit;
}

static std::string default_data_dir()
{
  const char *e = getenv("NXENGINE_DATA");
  return e && *e ? e : "~/.local/share/nxengine-data";
}

static std::string expand_home(const std::string &p)
{
  if (!p.empty() && p[0] == '~')
  {
    const char *h = getenv("HOME");
    return std::string(h ? h : "") + p.substr(1);
  }
  return p;
}

static void remove_pref_dir()
{
  if (A.pref_dir.size() > 8)
  {
    std::string cmd = "rm -rf '" + A.pref_dir + "'";
    if (system(cmd.c_str()) != 0) fprintf(stderr, "gruesight: could not remove %s\n", A.pref_dir.c_str());
  }
}

static std::string fingerprint_data()
{
  static const char *files[] = {"data/stage.dat", "data/npc.tbl", "data/head.tsc", "data/Stage/Start.tsc",
                                "data/Stage/Cave.tsc", "data/Stage/Start.pxm", "data/Stage/Cave.pxm"};
  uint64_t h = GS_FNV_INIT;
  for (const char *f : files)
  {
    std::string path = A.data_root + f;
    FILE *fp = fopen(path.c_str(), "rb");
    if (!fp) { h = gs_fnv64_update(h, "missing:", 8); h = gs_fnv64_update(h, f, strlen(f)); continue; }
    char buf[8192];
    size_t n;
    while ((n = fread(buf, 1, sizeof buf, fp)) > 0) h = gs_fnv64_update(h, buf, n);
    fclose(fp);
  }
  char out[17];
  snprintf(out, sizeof out, "%016llx", (unsigned long long)h);
  return out;
}

// Start the game's main() and run it to tick 0. Returns an error message or NULL.
static const char *boot(const std::string &data_dir, uint32_t seed)
{
  A.data_root = expand_home(data_dir);
  if (A.data_root.empty() || A.data_root.back() != '/') A.data_root += '/';
  std::string probe = A.data_root + "data/stage.dat";
  if (access(probe.c_str(), R_OK) != 0) return "Cave Story data not found: data_dir must contain data/stage.dat (set NXENGINE_DATA; see GRUESIGHT_NOTES.md)";

  char tmpl[] = "/tmp/nx-gruesight-XXXXXX";
  if (!mkdtemp(tmpl)) return "mkdtemp failed";
  A.pref_dir = std::string(tmpl) + "/";
  atexit(remove_pref_dir);
  A.data_fp = fingerprint_data();

  setenv("SDL_VIDEODRIVER", "dummy", 0);
  setenv("SDL_AUDIODRIVER", "dummy", 0);
  setenv("SDL_RENDER_DRIVER", "software", 0);

  G.seed = seed;
  give(true); // main() runs to its first input_poll()
  if (G.quit) return G.fatal.empty() ? "the game failed to start (see stderr)" : G.fatal.c_str();
  A.booted = true;
  return NULL;
}

// ---- protocol ------------------------------------------------------------------------------------------
static void kind(gs_w *w, const char *k, const char *desc, const char *standard, std::vector<std::pair<const char *, const char *>> fields)
{
  gs_w_begin_object(w);
  gs_w_kstr(w, "kind", k);
  gs_w_kstr(w, "description", desc);
  gs_w_key(w, "fields");
  gs_w_begin_object(w);
  for (auto &f : fields) gs_w_kstr(w, f.first, f.second);
  gs_w_end_object(w);
  if (standard) gs_w_kstr(w, "standard", standard);
  gs_w_end_object(w);
}

// Quote's movement model: the per-tick order of player.cpp (PDoWalking, PDoJumping, PDoFalling, PDoPhysics),
// re-derived from it and
// checked tick-exact against the game. Units 1/512 px.
struct Phys { int walkspeed, walkaccel, jumpwalkaccel, decelspeed, jumpvelocity, fallaccel, jumpfallaccel, fallspeed; };
// hello's hints are sent before a player exists, so they use the normal (not water) values set in player.cpp:461-471;
// perception reads the live player (water halves them).
static const Phys NORMAL_PHYS = {0x32c, 0x55, 0x20, 0x33, 0x500, 0x50, 0x20, 0x5ff};
static Phys live_phys()
{
  return {player->walkspeed, player->walkaccel, player->jumpwalkaccel, player->decelspeed,
          player->jumpvelocity, player->fallaccel, player->jumpfallaccel, player->fallspeed};
}
struct JumpOut { int rise, peak_tick; };
// jump from the ground holding jump for `hold` ticks: highest rise (1/512 px) and the tick it is reached
static JumpOut jump_rise(const Phys &p, int hold)
{
  int y = 0, v = -p.jumpvelocity;
  JumpOut o = {0, 0};
  for (int t = 0; t < 400; t++)
  {
    v = std::min(v + ((v < 0 && t < hold) ? p.jumpfallaccel : p.fallaccel), p.fallspeed);
    y += v;
    if (-y > o.rise) o = {-y, t + 1};
    if (y >= 0) break;
  }
  return o;
}
// from standing, a full jump holding a direction: horizontal travel (1/512 px) at the last tick the feet are still
// at least up_px above take-off; -1 if the jump never gets that high
static int jump_reach(const Phys &p, int up_px)
{
  int y = 0, vy = -p.jumpvelocity, x = 0, vx = 0, best = -1;
  for (int t = 0; t < 400; t++)
  {
    vx = std::min(vx + (t == 0 ? p.walkaccel : p.jumpwalkaccel), p.walkspeed); // take-off tick is still grounded
    if (t == 0) vx = std::max(vx - p.decelspeed, 0);
    vy = std::min(vy + (vy < 0 ? p.jumpfallaccel : p.fallaccel), p.fallspeed);
    y += vy;
    if (vx > p.decelspeed) x += vx; // PDoPhysics skips |xinertia| <= decelspeed
    if (-y >= up_px) best = x;
    else if (vy > 0) break;
  }
  return best;
}
// ground top speed (friction applies even while walking) and ticks from rest to reach it
static void walk_top(const Phys &p, int *speed, int *ticks)
{
  int v = 0, t = 0;
  while (t < 400)
  {
    int nv = std::max(std::min(v + p.walkaccel, p.walkspeed) - p.decelspeed, 0);
    t++;
    if (nv == v) { t--; break; }
    v = nv;
  }
  *speed = v, *ticks = t;
}

static int on_hello(void *, gs_w *w)
{
  gs_w_begin_object(w);
  gs_w_kstr(w, "protocol", "gruesight/1");
  gs_w_kstr(w, "game", "Cave Story (NXEngine-evo)");
  gs_w_kstr(w, "game_version", NXVERSION);
  gs_w_kint(w, "tick_rate", TICK_RATE);
  gs_w_key(w, "screen");
  gs_w_begin_object(w);
  gs_w_kint(w, "w", SCREEN_W);
  gs_w_kint(w, "h", SCREEN_H);
  gs_w_end_object(w);
  gs_w_key(w, "buttons");
  gs_w_str_array(w, BUTTONS, NBUTTONS);
  gs_w_key(w, "event_kinds");
  gs_w_begin_array(w);
  kind(w, "stage_enter", "a stage (map) was entered", "scene", {{"place", "stage name"}, {"file", "stage file"}, {"map", "stage number"}});
  kind(w, "message", "a page of TSC dialogue finished typing (shown in full)", "dialogue_line",
       {{"line", "the page text"}, {"page", "page number since the text box opened"}, {"face", "portrait id (0 = none)"}, {"script", "TSC event number"}});
  kind(w, "yes_no", "a Yes/No prompt was answered", "choice", {{"options", "Yes, No"}, {"picked", "the answer"}, {"script", "TSC event"}});
  kind(w, "music", "music started or stopped", "music_cue", {{"track", "song name"}, {"action", "start|stop"}, {"song", "song number"}});
  kind(w, "script_start", "a TSC event script began", NULL, {{"script", "TSC event number"}});
  kind(w, "controls", "player control was locked (cutscene) or given back", NULL, {{"locked", "bool"}});
  kind(w, "hp_change", "Quote's HP changed", NULL, {{"hp", "new HP"}, {"delta", "change"}});
  kind(w, "death", "Quote died", "fail", {{"reason", "drowned or hp reached 0"}});
  // experimental: no standard mapping until 3 adapters carry them
  kind(w, "takeoff", "Quote left the ground (stamped the first unsupported tick; position where he last stood)", NULL,
       {{"flight", "flight id"}, {"x", "centre x, tenths of a tile"}, {"y", "centre y, tenths of a tile, y down"}, {"cause", "jump|fall|other"}});
  kind(w, "apex", "the highest point of a flight (stamped the tick after it, or at landing)", NULL,
       {{"flight", "flight id"}, {"x", "tenths of a tile"}, {"y", "tenths of a tile"}, {"at_tick", "tick of the apex"}});
  kind(w, "land", "Quote is supported again (ground or riding)", NULL,
       {{"flight", "flight id"}, {"x", "tenths of a tile"}, {"y", "tenths of a tile"}, {"hp_lost", "HP lost during the flight, if any"}});
  gs_w_end_array(w);
  const char *caps[] = {"blind", "assisted", "state_dump", "layout"};
  gs_w_key(w, "capabilities");
  gs_w_str_array(w, caps, 4);
  const char *starts[] = {"new_game"};
  gs_w_key(w, "starts");
  gs_w_str_array(w, starts, 1);
  gs_w_key(w, "continuous_starts");
  gs_w_str_array(w, starts, 1);
  gs_w_key(w, "settings");
  gs_w_begin_object(w);
  gs_w_kstr(w, "data_dir", default_data_dir().c_str());
  gs_w_end_object(w);
  // movement hints computed from the engine's constants (see Phys above), not measured by hand
  int ws, wt;
  walk_top(NORMAL_PHYS, &ws, &wt);
  JumpOut tap = jump_rise(NORMAL_PHYS, 1), full = jump_rise(NORMAL_PHYS, 400);
  const double T = TILE_H * CSFI;
  char momentum[300], jumping[600];
  snprintf(momentum, sizeof momentum,
           "told: Quote has momentum: holding left or right reaches walking speed (about %.1f px per frame, %.1f tiles/s) after about %d frames, and he skids briefly when you let go or turn.",
           ws / (double)CSFI, ws * GAME_FPS / T, wt);
  snprintf(jumping, sizeof jumping,
           "told: Jumping: a tap rises about %.1f tiles; holding jump until the top (about %d frames) rises about %.1f tiles (%d px), so a full jump just clears a wall %d tiles high. Hold left or right during the jump to move onto the ledge.",
           tap.rise / T, full.peak_tick, full.rise / T, full.rise / CSFI, (int)(full.rise / T));
  const char *hints[] = {
      "50 ticks per second; `wait 1` is 50 frames.",
      "Dialogue: when a page has finished typing, press jump or shoot to continue. Release the button between pages: a held button does not count.",
      "Doors and other things you can use: stand in front of them and press down.",
      "The view is a grid of 16-pixel tiles; Quote is about 1 tile wide and 1 tile tall.",
      momentum,
      jumping,
      "A jump starts only on a fresh press: if jump was held at the end of your last command, release it for a frame first.",
  };
  gs_w_key(w, "hints");
  gs_w_str_array(w, hints, sizeof hints / sizeof *hints);
  gs_w_end_object(w);
  return gs_ok(w);
}

static int on_reset(void *, const gs_val *req, gs_w *w)
{
  if (A.booted || G.quit) return gs_error(w, GS_INTERNAL, "only one reset per process");
  int64_t seed;
  if (!gs_get_int(req, "seed", &seed)) return gs_error(w, GS_BAD_REQUEST, "seed must be an integer");
  const char *start = gs_as_str(gs_get(req, "start"));
  if (start && strcmp(start, "new_game") != 0) return gs_error(w, GS_BAD_REQUEST, "unknown start %s", start);
  const char *data_dir = gs_as_str(gs_get(gs_get(req, "settings"), "data_dir"));
  const char *err = boot(data_dir ? data_dir : default_data_dir(), (uint32_t)seed);
  if (err) return gs_error(w, GS_INTERNAL, "%s", err);

  gs_w_end_array(&A.ev);

  gs_w_begin_object(w);
  gs_w_kint(w, "tick", 0);
  gs_w_key(w, "events");
  gs_w_raw(w, A.ev.b.buf);
  gs_w_end_object(w);
  return gs_ok(w);
}

static int on_step(void *, const gs_val *req, gs_w *w)
{
  int64_t frames;
  unsigned held;
  if (!A.booted) return gs_error(w, GS_BAD_REQUEST, "reset first");
  if (!gs_get_int(req, "frames", &frames) || frames < 1) return gs_error(w, GS_BAD_REQUEST, "frames must be an integer >= 1");
  if (gs_buttons_mask(gs_get(req, "buttons"), BUTTONS, NBUTTONS, &held) < 0) return gs_error(w, GS_BAD_REQUEST, "unknown button");
  gs_w_reset(&A.ev);
  gs_w_begin_array(&A.ev);
  A.nev = 0;
  for (int64_t f = 0; f < frames; f++)
    if (!advance(held)) return gs_error(w, GS_INTERNAL, "the game quit or failed to enter a stage at tick %lld", (long long)A.tick);
  gs_w_end_array(&A.ev);
  gs_w_begin_object(w);
  gs_w_kint(w, "tick", A.tick);
  gs_w_key(w, "events");
  gs_w_raw(w, A.ev.b.buf);
  gs_w_end_object(w);
  return gs_ok(w);
}

// ---- perception ----------------------------------------------------------------------------------------
struct Box { int x, y, w, h; };
static Box screen_box(Object *o, int sx, int sy) // DrawScene's sprite placement (game.cpp)
{
  SIFSprite &sp = Renderer::getInstance()->sprites.sprites[o->sprite];
  return {o->x / CSFI - sp.frame[o->frame].dir[o->dir].drawpoint.x - sx, o->y / CSFI - sp.frame[o->frame].dir[o->dir].drawpoint.y - sy, sp.w, sp.h};
}

static std::string type_name(int type);
static std::string obj_id(Object *o)
{
  if (o == player) return "quote";
  auto it = g_ids.find(o);
  return type_name(o->type) + "#" + std::to_string(it == g_ids.end() ? 0 : it->second);
}

static std::string type_name(int type) // "OBJ_DOOR(18)" -> "door"
{
  std::string s = DescribeObjectType(type);
  if (s.compare(0, 4, "OBJ_") == 0) s = s.substr(4);
  size_t p = s.find('(');
  if (p != std::string::npos) s = s.substr(0, p);
  for (auto &c : s) c = (c == '_') ? ' ' : (char)tolower((unsigned char)c);
  return s;
}

static SIFSprite &SPR(int s) { return Renderer::getInstance()->sprites.sprites[s]; }
static int scroll_x() { return map.displayed_xscroll / CSFI; }
static int scroll_y() { return map.displayed_yscroll / CSFI; }

// visible objects other than the player, in list (creation) order
static std::vector<Object *> visible_objects()
{
  std::vector<Object *> out;
  int sx = scroll_x(), sy = scroll_y();
  for (Object *o = firstobject; o; o = o->next)
  {
    if (o == player || o->deleted || o->invisible || o->sprite == SPR_NULL) continue;
    int px = o->CenterX() / CSFI - sx, py = o->CenterY() / CSFI - sy;
    if (px < 0 || py < 0 || px >= SCREEN_W || py >= SCREEN_H) continue;
    out.push_back(o);
  }
  return out;
}

static char tile_char(int tx, int ty)
{
  if (tx < 0 || ty < 0 || tx >= map.xsize || ty >= map.ysize) return ' ';
  uint32_t a = tileattr[map.tiles[tx][ty]];
  if (a & TA_HURTS_PLAYER) return '^';
  if (a & TA_SLOPE) return '/';
  if (a & TA_SOLID_PLAYER) return '#';
  if (a & TA_WATER) return '~';
  return '.';
}

static int on_perceive(void *, const gs_val *req, gs_w *w)
{
  if (!A.booted) return gs_error(w, GS_BAD_REQUEST, "reset first");
  const char *mode = gs_as_str(gs_get(req, "mode"));
  bool assisted = mode && !strcmp(mode, "assisted");
  gs_lines L;
  gs_lines_init(&L);

  int curmap = game.curmap;
  if (curmap >= 0 && curmap < num_stages)
    gs_line(&L, GS_GAME, NULL, "Place: %s", stages[curmap].stagename);
  if (fade.getstate() == FS_FADED_OUT)
    gs_line(&L, GS_GAME, NULL, "The screen has faded out (dark blue); only the text box shows.");

  // HUD (statusbar.cpp draws these when the player has control)
  gs_line(&L, GS_GAME, NULL, "HP %d/%d", player->hp, player->maxHealth);
  if (player->touchattr & TA_WATER) // statusbar.cpp draws the air meter while underwater
    gs_line(&L, GS_GAME, NULL, "Air %d", player->airleft / 10);
  if (player->curWeapon != WPN_NONE)
  {
    Weapon &wp = player->weapons[player->curWeapon];
    gs_line(&L, GS_GAME, NULL, "Weapon: #%d, level %d, ammo %d/%d", player->curWeapon, wp.level + 1, wp.ammo, wp.maxammo);
  }
  else
    gs_line(&L, GS_GAME, NULL, "Weapon: none");

  // dialogue box: exactly the typed lines
  ScriptInstance *s = game.tsc->GetCurrentScriptInstance();
  if (textbox.IsVisible())
  {
    std::string shown;
    for (auto &l : textbox.fLines)
    {
      std::string c = collapse(l);
      if (!c.empty()) shown += (shown.empty() ? "" : " / ") + c;
    }
    gs_line(&L, GS_GAME, NULL, "Text box%s: \"%s\"", textbox.fFace ? " (with a portrait)" : "", shown.c_str());
    // YesNoPrompt.cpp: states APPEAR(0), WAIT(1) ignore keys; YES_SELECTED(2)/NO_SELECTED(3) take a fresh
    // left/right press to flip, ACCEPT_BUTTON to confirm, DECLINE_BUTTON to jump to No
    const char *accept = ACCEPT_BUTTON == JUMPKEY ? "jump" : "shoot";
    if (textbox.YesNoPrompt.IsVisible() && textbox.YesNoPrompt.fState < 2)
      gs_line(&L, GS_GAME, NULL, "A Yes/No prompt is appearing (keys are ignored until it settles).");
    else if (textbox.YesNoPrompt.IsVisible())
      gs_line(&L, GS_GAME, NULL, "Yes/No prompt; the cursor is on %s. Tap left or right to move it, tap %s to confirm.",
              textbox.YesNoPrompt.fState == 3 ? "No" : "Yes", accept);
    else if (s && s->waitforkey && s->lastjump && s->lastfire)
      gs_line(&L, GS_DERIVED, "<NOD waits for a fresh press; jump and shoot both count as still held",
              "The text has finished. Release all buttons for at least 1 frame, then press jump or shoot to continue.");
    else if (s && s->waitforkey)
      gs_line(&L, GS_DERIVED, "<NOD waits for a fresh press of jump or shoot", "The text has finished; press jump or shoot to continue.");
    else if (textbox.IsBusy())
      gs_line(&L, GS_DERIVED, "characters still waiting to be typed", "The text is still appearing.");
  }
  bool locked = player->inputs_locked || game.frozen;
  if (locked)
    gs_line(&L, GS_DERIVED, "player inputs locked by the script (<KEY/<PRI)", "A scene is playing: you can't move Quote right now.");
  else if (!player->dead && !textbox.IsVisible() && !game.paused && game.mode == GM_NORMAL)
    gs_line(&L, GS_DERIVED, "inputs not locked, no text box, normal game mode", "You control Quote now (no scene is playing).");
  if (player->dead)
    gs_line(&L, GS_GAME, NULL, "Quote is dead.");

  // Quote
  int px = player->CenterX() / CSFI, py = player->CenterY() / CSFI;
  int sx = scroll_x(), sy = scroll_y();
  // faded to black: a player sees only the text box, so blind mode shows no view
  bool dark = fade.getstate() == FS_FADED_OUT && !assisted;
  // DrawPlayer skips a hidden or disabled player; cutscenes also park Quote off-screen (Shelter)
  bool quote_seen = !player->hide && !player->disabled && px >= 0 && py >= 0 && px - scroll_x() < SCREEN_W &&
                    py - scroll_y() < SCREEN_H && px >= scroll_x() && py >= scroll_y();
  if (quote_seen && !dark)
    gs_line(&L, GS_DERIVED, "blockd = standing on solid ground; touchattr & TA_WATER = in water", "Quote: %s, facing %s%s.",
            player->blockd ? "standing on the ground" : "in the air", player->dir == RIGHT ? "right" : "left",
            (player->touchattr & TA_WATER) ? ", in water (swimming: jumps are much lower; air runs out if he stays under)" : "");

  // tile view of the screen
  int tx0 = sx / TILE_W, ty0 = sy / TILE_H;
  int cols = SCREEN_W / TILE_W + 1, rows = SCREEN_H / TILE_H + 1;
  std::vector<std::string> grid(rows, std::string(cols, ' '));
  for (int r = 0; r < rows; r++)
    for (int c = 0; c < cols; c++) grid[r][c] = tile_char(tx0 + c, ty0 + r);
  std::vector<Object *> objs;
  if (!dark) objs = visible_objects();
  std::vector<std::string> legend;
  for (size_t i = 0; i < objs.size() && i < 26; i++)
  {
    Object *o = objs[i];
    int c = o->CenterX() / CSFI / TILE_W - tx0, r = o->CenterY() / CSFI / TILE_H - ty0;
    char ch = (char)('a' + i);
    if (r >= 0 && r < rows && c >= 0 && c < cols) grid[r][c] = ch;
    int dx = o->CenterX() / CSFI / TILE_W - px / TILE_W, dy = o->CenterY() / CSFI / TILE_H - py / TILE_H;
    char buf[160];
    std::string h = dx == 0 ? "same column" : std::to_string(abs(dx)) + (dx < 0 ? " left" : " right");
    std::string v = dy == 0 ? "same row" : std::to_string(abs(dy)) + (dy < 0 ? " up" : " down");
    bool inert = !(o->flags & (FLAG_SCRIPTONACTIVATE | FLAG_SCRIPTONTOUCH | FLAG_SHOOTABLE | FLAG_SOLID_MUSHY | FLAG_SOLID_BRICK)) && !o->damage;
    const char *tag = inert ? " (not interactive)" : "";
    if (quote_seen)
      snprintf(buf, sizeof buf, "%c = %s: %s, %s (tiles from Quote)%s", ch, obj_id(o).c_str(), h.c_str(), v.c_str(), tag);
    else
      snprintf(buf, sizeof buf, "%c = %s: column %d, row %d of the view%s", ch, obj_id(o).c_str(), c + 1, r + 1, tag);
    legend.push_back(buf);
  }
  int pc = px / TILE_W - tx0, pr = py / TILE_H - ty0;
  if (quote_seen && pr >= 0 && pr < rows && pc >= 0 && pc < cols) grid[pr][pc] = '@';
  if (!dark) gs_line(&L, GS_DERIVED, "tileattr of each 16px tile on screen; objects at their centre tile",
          "View (%d x %d tiles; @ Quote, # solid, / slope, ^ spikes, ~ water, . open, letters below):", cols, rows);
  if (!dark)
    for (auto &g : grid) gs_line(&L, GS_DERIVED, "tile grid row", "  %s", g.c_str());
  for (auto &l : legend) gs_line(&L, GS_DERIVED, "object centre tile minus Quote's tile", "  %s", l.c_str());

  // the columns beside Quote: a wall to jump over, or a drop
  if (quote_seen && !dark)
  {
    // headroom over Quote's actual hitbox (it can span two tile columns; a jump stops at the lower ceiling)
    int l = player->Left() / CSFI, r = player->Right() / CSFI - 1, top = player->Top() / CSFI;
    int cl = l / TILE_W, cr = r / TILE_W, row = top / TILE_H;
    auto open_above = [&](int c) {
      int n = 0;
      while (n < 8 && tile_char(c, row - 1 - n) != '#') n++;
      return n;
    };
    int hl = open_above(cl), hr = open_above(cr), room = std::min(hl, hr);
    if (cl != cr && hl != hr)
      gs_line(&L, GS_DERIVED, "open tiles above each tile column Quote's hitbox overlaps",
              "Overhead: %d tile%s of headroom; part of you is under a lower ceiling on your %s (%d vs %d tiles), so a jump stops early. Move %s a few pixels to get under the open part.",
              room, room == 1 ? "" : "s", hl < hr ? "left" : "right", std::min(hl, hr), std::max(hl, hr), hl < hr ? "right" : "left");
    else
      gs_line(&L, GS_DERIVED, "open tiles above Quote's hitbox", "Overhead: %s%d tile%s of headroom.", room >= 8 ? "at least " : "", room, room == 1 ? "" : "s");
    int qx = px / TILE_W, qy = py / TILE_H;
    // ledges one jump can reach: an open tile up to the jump's height with ground under it and room for Quote's head,
    // within the columns a full jump from standing covers at that height (movement model above, live constants so
    // water counts). Doesn't check what is in between.
    Phys ph = live_phys();
    JumpOut fj = jump_rise(ph, 400);
    int max_up = fj.rise / (TILE_H * CSFI);
    {
      std::string list;
      for (int up = 1; up <= max_up; up++)
        for (int side = -1; side <= 1; side += 2)
          for (int dx = 1, reach = jump_reach(ph, up * TILE_H * CSFI) / (TILE_W * CSFI) + 1; dx <= reach; dx++)
          {
            int c = qx + side * dx, r = qy - up;
            char t = tile_char(c, r), below = tile_char(c, r + 1), head = tile_char(c, r - 1);
            if ((t == '.' || t == '~') && (below == '#' || below == '/') && head != '#')
            {
              list += std::string(list.empty() ? "" : "; ") + std::to_string(up) + " up, " + std::to_string(dx) + (side < 0 ? " left" : " right");
              break;
            }
          }
      gs_line(&L, GS_DERIVED, "told: open tile up to a full jump's height above Quote's row, ground below it, open above it, within a standing full jump's horizontal reach at that height (engine constants); nearest per side and height",
              "Ledges within one jump from standing (hold jump about %d frames and the direction; doesn't check what is in between): %s.",
              fj.peak_tick, list.empty() ? "none" : list.c_str());
    }
    // scan up to 6 columns each way along Quote's row for the first wall, slope or hole
    for (int side = -1; side <= 1; side += 2)
    {
      const char *dir = side < 0 ? "left" : "right";
      auto depth = [&](int c) {
        int d = 0;
        while (d < 8 && tile_char(c, qy + 1 + d) != '#' && tile_char(c, qy + 1 + d) != '/') d++;
        return d;
      };
      std::string what;
      int k = 1;
      for (; k <= 6 && what.empty(); k++)
      {
        int c = qx + side * k;
        char t = tile_char(c, qy);
        std::string before = k == 1 ? "" : "level ground for " + std::to_string(k - 1) + " tile" + (k == 2 ? "" : "s") + ", then ";
        if (t == '#')
        {
          int hgt = 0;
          while (hgt < 8 && tile_char(c, qy - hgt) == '#') hgt++;
          what = before + "a wall " + (hgt >= 8 ? "at least " : "") + std::to_string(hgt) + " tile" + (hgt == 1 ? "" : "s") + " high";
        }
        else if (t == '/')
          what = before + "a slope";
        else if (int d = depth(c))
        {
          int wide = 1;
          while (wide < 6 && tile_char(c + side * wide, qy) != '#' && depth(c + side * wide) > 0) wide++;
          what = before + "a hole " + std::to_string(wide) + " tile" + (wide == 1 ? "" : "s") + " wide, " + (d >= 8 ? "at least " : "") +
                 std::to_string(d) + " deep";
        }
      }
      if (what.empty()) what = "level ground for at least 6 tiles";
      gs_line(&L, GS_DERIVED, "tiles along Quote's row and below it, up to 6 columns out", "On your %s: %s.", dir, what.c_str());
    }
  }

  if (assisted)
  {
    gs_line(&L, GS_GAME, NULL, "[assisted] Quote at (%d, %d) px, tile (%d, %d), velocity (%d, %d) 1/512 px per tick", px, py,
            px / TILE_W, py / TILE_H, player->xinertia, player->yinertia);
    if (s)
      gs_line(&L, GS_GAME, NULL, "[assisted] script #%04d running, ip %u, waitforkey %d, wai %d", s->scriptno, s->ip, s->waitforkey,
              s->delaytimer);
    for (size_t i = 0; i < objs.size() && i < 26; i++)
      gs_line(&L, GS_GAME, NULL, "[assisted] %c: type %d, hp %d, state %d, at (%d, %d) px", (char)('a' + i), objs[i]->type,
              objs[i]->hp, objs[i]->state, objs[i]->CenterX() / CSFI, objs[i]->CenterY() / CSFI);
  }

  gs_w_begin_object(w);
  gs_w_kint(w, "tick", A.tick);
  gs_w_knum(w, "t_ms", (double)A.tick * 1000.0 / TICK_RATE);
  gs_w_kstr(w, "mode", assisted ? "assisted" : "blind");
  gs_w_lines(w, &L);
  gs_w_key(w, "ui");
  gs_w_begin_object(w);
  gs_w_key(w, "prompts");
  gs_w_begin_array(w);
  gs_w_end_array(w);
  if (textbox.YesNoPrompt.IsVisible())
  {
    gs_w_key(w, "choices");
    gs_w_begin_array(w);
    for (const char *c : {"Yes", "No"})
    {
      gs_w_begin_object(w);
      gs_w_kstr(w, "label", c);
      gs_w_end_object(w);
    }
    gs_w_end_array(w);
  }
  if (textbox.IsVisible())
  {
    std::string shown;
    for (auto &l : textbox.fLines)
    {
      std::string c = collapse(l);
      if (!c.empty()) shown += (shown.empty() ? "" : " ") + c;
    }
    gs_w_key(w, "dialogue");
    gs_w_begin_object(w);
    gs_w_kstr(w, "line", shown.c_str());
    gs_w_kint(w, "page", 1);
    gs_w_kint(w, "pages", 1);
    gs_w_end_object(w);
  }
  gs_w_end_object(w);
  gs_w_key(w, "sounds");
  gs_w_begin_array(w);
  if (A.obs.song > 0)
  {
    std::string name = song_name(A.obs.song);
    gs_w_begin_object(w);
    gs_w_kstr(w, "id", ("music:" + name).c_str());
    gs_w_kstr(w, "kind", "music");
    gs_w_kstr(w, "source", name.c_str());
    gs_w_knum(w, "position_s", (double)(A.tick - A.song_tick) / TICK_RATE); // from ticks, not the audio thread's clock
    gs_w_knum(w, "gain", 1);
    gs_w_end_object(w);
  }
  gs_w_end_array(w);
  gs_w_key(w, "entities");
  gs_w_begin_array(w);
  auto entity = [&](Object *o, const char *id, const char *k, const std::string &name) {
    int x = o->x / CSFI, y = o->y / CSFI;
    Box b = screen_box(o, sx, sy);
    int dx = b.x, dy = b.y;
    gs_w_begin_object(w);
    gs_w_kstr(w, "id", id);
    gs_w_kstr(w, "kind", k);
    gs_w_kstr(w, "name", name.c_str());
    gs_w_key(w, "world");
    gs_w_begin_object(w);
    gs_w_kint(w, "x", x); gs_w_kint(w, "y", y);
    gs_w_kint(w, "w", SPR(o->sprite).w); gs_w_kint(w, "h", SPR(o->sprite).h);
    gs_w_end_object(w);
    gs_w_key(w, "screen");
    gs_w_begin_object(w);
    gs_w_kint(w, "x", dx); gs_w_kint(w, "y", dy);
    gs_w_kint(w, "w", SPR(o->sprite).w); gs_w_kint(w, "h", SPR(o->sprite).h);
    gs_w_end_object(w);
    gs_w_kbool(w, "drawn", true);
    gs_w_knum(w, "scale", 1);
    gs_w_kstr(w, "facing", o->dir == RIGHT ? "right" : "left");
    gs_w_kstr(w, "source", "game");
    gs_w_end_object(w);
  };
  if (quote_seen && !dark) entity(player, "quote", "player", "Quote");
  for (Object *o : objs) entity(o, obj_id(o).c_str(), "npc", type_name(o->type));
  gs_w_end_array(w);
  gs_w_end_object(w);
  gs_lines_free(&L);
  return gs_ok(w);
}

// ---- canonical state -----------------------------------------------------------------------------------
static unsigned mask_of(const bool *arr)
{
  unsigned m = 0;
  for (int i = 0; i < NBUTTONS; i++)
    if (arr[BUTTON_KEYS[i]]) m |= 1u << i;
  return m;
}

static int on_dump(void *, gs_dump *d, int64_t *tick)
{
  char k[96];
  *tick = A.tick;
  gs_dump_begin(d);
  gs_dump_field_int(d, "tick", A.tick);
  gs_dump_field_int(d, "held", A.held);
  gs_dump_field_int(d, "prev", A.prev);
  if (!A.booted) { gs_dump_end(d); return 0; }
  gs_dump_field_str(d, "data.fingerprint", A.data_fp.c_str());
  gs_dump_field_int(d, "rng", gs_rng_get());
  gs_dump_field_int(d, "inputs", mask_of(inputs));
  gs_dump_field_int(d, "lastinputs", mask_of(lastinputs));
  gs_dump_field_int(d, "pinputs", mask_of(pinputs));
  gs_dump_field_int(d, "lastpinputs", mask_of(lastpinputs));
  gs_dump_field_int(d, "game.mode", game.mode);
  gs_dump_field_int(d, "game.paused", game.paused);
  gs_dump_field_int(d, "game.curmap", game.curmap);
  gs_dump_field_bool(d, "game.frozen", game.frozen);
  gs_dump_field_bool(d, "game.running", game.running);
  gs_dump_field_int(d, "game.counter", game.counter);
  gs_dump_field_int(d, "game.showmapnametime", game.showmapnametime);
  gs_dump_field_int(d, "game.quaketime", game.quaketime);
  gs_dump_field_int(d, "game.megaquaketime", game.megaquaketime);
  gs_dump_field_int(d, "game.switchstage.mapno", game.switchstage.mapno);
  std::string fl, sk;
  for (int i = 0; i < NUM_GAMEFLAGS; i++)
  {
    if (game.flags[i]) fl += std::to_string(i) + ",";
    if (game.skipflags[i]) sk += std::to_string(i) + ",";
  }
  gs_dump_field_str(d, "game.flags", fl.c_str());
  gs_dump_field_str(d, "game.skipflags", sk.c_str());

  Player *p = player;
  gs_dump_field_int(d, "player.x", p->x);
  gs_dump_field_int(d, "player.y", p->y);
  gs_dump_field_int(d, "player.xinertia", p->xinertia);
  gs_dump_field_int(d, "player.yinertia", p->yinertia);
  gs_dump_field_int(d, "player.dir", p->dir);
  gs_dump_field_int(d, "player.frame", p->frame);
  gs_dump_field_int(d, "player.hp", p->hp);
  gs_dump_field_int(d, "player.maxHealth", p->maxHealth);
  gs_dump_field_bool(d, "player.dead", p->dead);
  gs_dump_field_bool(d, "player.hide", p->hide);
  gs_dump_field_bool(d, "player.inputs_locked", p->inputs_locked);
  gs_dump_field_bool(d, "player.lookaway", p->lookaway);
  gs_dump_field_int(d, "player.blocks", p->blockl | p->blockr << 1 | p->blocku << 2 | p->blockd << 3);
  gs_dump_field_int(d, "player.hurt_time", p->hurt_time);
  gs_dump_field_int(d, "player.airleft", p->airleft);
  gs_dump_field_int(d, "player.equipmask", p->equipmask);
  gs_dump_field_int(d, "player.curWeapon", p->curWeapon);
  for (int i = 0; i < WPN_COUNT; i++)
  {
    Weapon &wp = p->weapons[i];
    if (!wp.hasWeapon) continue;
    snprintf(k, sizeof k, "player.weapon%d", i);
    char v[96];
    snprintf(v, sizeof v, "lv=%d xp=%d ammo=%d/%d fire=%d", wp.level, wp.xp, wp.ammo, wp.maxammo, wp.firetimer);
    gs_dump_field_str(d, k, v);
  }

  gs_dump_field_int(d, "map.xscroll", map.displayed_xscroll);
  gs_dump_field_int(d, "map.yscroll", map.displayed_yscroll);
  gs_dump_field_int(d, "map.real_xscroll", map.real_xscroll);
  gs_dump_field_int(d, "map.real_yscroll", map.real_yscroll);
  gs_dump_field_int(d, "map.motionpos", map.motionpos);
  uint64_t th = GS_FNV_INIT;
  for (int x = 0; x < map.xsize; x++) th = gs_fnv64_update(th, map.tiles[x], map.ysize);
  gs_dump_field_int(d, "map.tiles.fnv", (int64_t)(th & 0x7fffffffffffffffULL));

  int n = 0;
  for (Object *o = firstobject; o; o = o->next, n++)
  {
    if (o == player) continue;
    snprintf(k, sizeof k, "obj%d", n);
    char v[320];
    snprintf(v, sizeof v,
             "type=%d x=%d y=%d xi=%d yi=%d dir=%d frame=%d state=%d sub=%d t=%d,%d,%d anim=%d,%d hp=%d flags=%u nx=%u id=%d,%d inv=%d del=%d",
             o->type, o->x, o->y, o->xinertia, o->yinertia, o->dir, o->frame, o->state, o->substate, o->timer, o->timer2,
             o->timer3, o->animtimer, o->animframe, o->hp, o->flags, o->nxflags, o->id1, o->id2, o->invisible, o->deleted);
    gs_dump_field_str(d, k, v);
  }
  gs_dump_field_int(d, "objects", n);
  gs_dump_field_int(d, "adapter.next_id", g_next_id);
  gs_dump_field_int(d, "adapter.song_tick", A.song_tick);

  ScriptInstance &s = game.tsc->_curscript;
  char sv[200];
  snprintf(sv, sizeof sv, "running=%d no=%d page=%d ip=%u wai=%d nod=%d lj=%d lf=%d noddelay=%d ynj=%d was=%d", s.running,
           s.scriptno, s.pageno, s.ip, s.delaytimer, s.waitforkey, s.lastjump, s.lastfire, s.nod_delay, s.ynj_jump, s.wait_standing);
  gs_dump_field_str(d, "tsc", sv);
  gs_dump_field_bool(d, "textbox.visible", textbox.fVisible);
  gs_dump_field_int(d, "textbox.flags", textbox.fFlags);
  gs_dump_field_int(d, "textbox.face", textbox.fFace);
  for (int i = 0; i < MSG_NLINES; i++)
  {
    snprintf(k, sizeof k, "textbox.line%d", i);
    gs_dump_field_str(d, k, textbox.fLines[i].c_str());
  }
  gs_dump_field_str(d, "textbox.waiting", textbox.fCharsWaiting.c_str());
  snprintf(sv, sizeof sv, "line=%d len=%d timer=%d scroll=%d yoff=%d", textbox.fCurLine, textbox.fCurLineLen, textbox.fTextTimer,
           textbox.fScrolling, textbox.fTextYOffset);
  gs_dump_field_str(d, "textbox.state", sv);
  snprintf(sv, sizeof sv, "vis=%d state=%d timer=%d answer=%d", textbox.YesNoPrompt.fVisible, textbox.YesNoPrompt.fState,
           textbox.YesNoPrompt.fTimer, textbox.YesNoPrompt.fAnswer);
  gs_dump_field_str(d, "yesno", sv);
  gs_dump_field_int(d, "fade.state", fade.getstate());
  gs_dump_field_int(d, "music.current", NXE::Sound::SoundManager::getInstance()->currentSong());
  gs_dump_field_int(d, "music.last", NXE::Sound::SoundManager::getInstance()->lastSong());
  // adapter state that shapes later events
  gs_dump_field_str(d, "adapter.page", A.page.c_str());
  snprintf(sv, sizeof sv, "map=%d script=%d nod=%d ynj=%d song=%d locked=%d hp=%d dead=%d answer=%d", A.obs.curmap, A.obs.script, A.obs.nod,
           A.obs.ynj, A.obs.song, A.obs.locked, A.obs.hp, A.obs.dead, A.obs.answer);
  gs_dump_field_str(d, "adapter.obs", sv);
  gs_dump_field_int(d, "adapter.page_no", A.page_no);
  snprintf(sv, sizeof sv, "init=%d prev_sup=%d air=%d apex_open=%d map=%d flight=%d take_hp=%d prev=%d,%d take=%d,%d best=%d,%d@%lld",
           F.init, F.prev_supported, F.airborne, F.apex_open, F.map, F.flight, F.take_hp, F.prev_x, F.prev_y, F.take_x, F.take_y,
           F.best_x, F.best_y, (long long)F.best_tick);
  gs_dump_field_str(d, "adapter.flight", sv);
  gs_dump_end(d);
  return 0;
}

// ---- layout (what is drawn where; pure) ------------------------------------------------------------------
static void layout_item(gs_w *w, const std::string &id, const char *kind, const char *entity, Box b, int z, const char *text)
{
  gs_w_begin_object(w);
  gs_w_kstr(w, "id", id.c_str());
  gs_w_kstr(w, "kind", kind);
  if (entity) gs_w_kstr(w, "entity", entity);
  gs_w_key(w, "box");
  gs_w_begin_object(w);
  gs_w_kint(w, "x", b.x); gs_w_kint(w, "y", b.y); gs_w_kint(w, "w", b.w); gs_w_kint(w, "h", b.h);
  gs_w_end_object(w);
  gs_w_knum(w, "scale", 1);
  gs_w_kint(w, "z", z);
  gs_w_knum(w, "alpha", 1);
  if (text) gs_w_kstr(w, "text", text);
  gs_w_end_object(w);
}

static int on_layout(void *, gs_w *w)
{
  if (!A.booted) return gs_error(w, GS_BAD_REQUEST, "reset first");
  int sx = scroll_x(), sy = scroll_y();
  gs_w_begin_object(w);
  gs_w_kint(w, "tick", A.tick);
  gs_w_key(w, "camera");
  gs_w_begin_object(w);
  gs_w_kint(w, "x", sx); gs_w_kint(w, "y", sy); gs_w_kint(w, "zoom", 1);
  gs_w_kint(w, "w", SCREEN_W); gs_w_kint(w, "h", SCREEN_H);
  gs_w_end_object(w);
  gs_w_key(w, "items");
  gs_w_begin_array(w);
  if (fade.getstate() != FS_FADED_OUT)
  {
    Box qb = screen_box(player, sx, sy);
    if (!player->hide && !player->disabled && qb.x + qb.w > 0 && qb.y + qb.h > 0 && qb.x < SCREEN_W && qb.y < SCREEN_H)
      layout_item(w, "sprite:quote", "sprite", "quote", qb, 2, NULL);
    for (Object *o : visible_objects())
    {
      std::string id = obj_id(o);
      layout_item(w, "sprite:" + id, "sprite", id.c_str(), screen_box(o, sx, sy), 1, NULL);
    }
  }
  if (textbox.IsVisible())
  {
    // ids contain "dialogue": the core's coverage check exempts HUD-like panels by that name (check.rs)
    layout_item(w, "dialogue.box", "panel", NULL, {textbox.fCoords.x, textbox.fCoords.y, textbox.fCoords.w, textbox.fCoords.h}, 10, NULL);
    // TextBox::DrawTextBox: text starts at (x + 14, y + 10), lines 16 px apart, scrolled up by fTextYOffset,
    // clipped to a 48 px band (3 lines). Label widths are approximate (6 px per character).
    int top = textbox.fCoords.y + 10;
    for (int i = 0; i < MSG_NLINES; i++)
    {
      std::string t = collapse(textbox.fLines[i]);
      int y = top + i * MSG_LINE_SPACING - textbox.fTextYOffset;
      if (t.empty() || y < top || y + 12 > top + 48) continue;
      Box b = {textbox.fCoords.x + 14 + (textbox.fFace != 0 ? 56 : 0), y, 6 * (int)t.size(), 12};
      layout_item(w, "dialogue.line" + std::to_string(i), "label", NULL, b, 11, t.c_str());
    }
  }
  // approximate: the real prompt position is drawn by TextBox/YesNoPrompt.cpp relative to the screen
  if (textbox.YesNoPrompt.IsVisible()) // YesNoPrompt::Draw: SPR_YESNO at (YESNO_X, fCoords.y)
  {
    SIFSprite &yn = Renderer::getInstance()->sprites.sprites[SPR_YESNO];
    layout_item(w, "dialogue.yesno", "prompt", NULL, {SCREEN_W / 2 + 56, textbox.YesNoPrompt.fCoords.y, yn.w, yn.h}, 12, "Yes / No");
  }
  gs_w_end_array(w);
  gs_w_end_object(w);
  return gs_ok(w);
}

// ---- frames renderer (`nx-adapter --frames <run_dir> <ticks> [--sheet]`) ----------------------------------
// Renderer draws straight to the window's SDL_Renderer (no intermediate target; flip() is SDL_RenderPresent),
// so reading pixels after game.tick() and before flip() returns the finished frame.
static bool save_png(const std::string &path)
{
  SDL_Renderer *r = Renderer::getInstance()->_renderer;
  SDL_Surface *surf = SDL_CreateRGBSurfaceWithFormat(0, SCREEN_W, SCREEN_H, 32, SDL_PIXELFORMAT_ARGB8888);
  if (!surf) { fprintf(stderr, "FAILED: SDL_CreateRGBSurface: %s\n", SDL_GetError()); return false; }
  bool ok = SDL_RenderReadPixels(r, NULL, SDL_PIXELFORMAT_ARGB8888, surf->pixels, surf->pitch) == 0;
  if (!ok) fprintf(stderr, "FAILED: SDL_RenderReadPixels: %s\n", SDL_GetError());
  else if (IMG_SavePNG(surf, path.c_str()) != 0) { fprintf(stderr, "FAILED: writing %s: %s\n", path.c_str(), SDL_GetError()); ok = false; }
  SDL_FreeSurface(surf);
  return ok;
}

static bool read_lines(const std::string &path, std::vector<std::string> &out)
{
  FILE *f = fopen(path.c_str(), "rb");
  if (!f) return false;
  std::string cur;
  int c;
  while ((c = fgetc(f)) != EOF)
  {
    if (c == '\n') { if (!cur.empty()) out.push_back(cur); cur.clear(); }
    else cur += (char)c;
  }
  if (!cur.empty()) out.push_back(cur);
  fclose(f);
  return true;
}

static int render_frames(const std::string &run, const std::string &ticks_csv, bool sheet)
{
  std::vector<std::string> head, inl, hl;
  if (!read_lines(run + "/trace.jsonl", head) || head.empty()) { fprintf(stderr, "FAILED: cannot read %s/trace.jsonl\n", run.c_str()); return 1; }
  const char *err = NULL;
  gs_val *hdr = gs_parse(head[0].data(), head[0].size(), &err);
  if (!hdr) { fprintf(stderr, "FAILED: bad trace header: %s\n", err ? err : "?"); return 1; }
  int64_t seed = 0;
  gs_get_int(hdr, "seed", &seed);
  const char *dd = gs_as_str(gs_get(gs_get(hdr, "settings"), "data_dir"));
  std::string data_dir = dd ? dd : default_data_dir();
  gs_free(hdr);

  std::vector<unsigned> masks;
  std::vector<int64_t> counts;
  if (!read_lines(run + "/inputs.jsonl", inl)) { fprintf(stderr, "FAILED: cannot read %s/inputs.jsonl\n", run.c_str()); return 1; }
  for (auto &l : inl)
  {
    gs_val *v = gs_parse(l.data(), l.size(), &err);
    if (!v) { fprintf(stderr, "FAILED: bad inputs line: %s\n", err ? err : "?"); return 1; }
    unsigned m = 0;
    int64_t n = 0;
    if (gs_buttons_mask(gs_get(v, "buttons"), BUTTONS, NBUTTONS, &m) < 0 || !gs_get_int(v, "frames", &n)) { fprintf(stderr, "FAILED: bad inputs line\n"); return 1; }
    gs_free(v);
    masks.push_back(m);
    counts.push_back(n);
  }
  std::map<int64_t, std::string> hashes;
  if (read_lines(run + "/hashes.jsonl", hl))
    for (auto &l : hl)
    {
      gs_val *v = gs_parse(l.data(), l.size(), &err);
      int64_t t;
      const char *h = v ? gs_as_str(gs_get(v, "hash")) : NULL;
      if (v && h && gs_get_int(v, "tick", &t)) hashes[t] = h;
      gs_free(v);
    }
  std::set<int64_t> want;
  for (size_t i = 0; i < ticks_csv.size();)
  {
    size_t j = ticks_csv.find(',', i);
    if (j == std::string::npos) j = ticks_csv.size();
    if (j > i) want.insert(atoll(ticks_csv.substr(i, j - i).c_str()));
    i = j + 1;
  }
  if (want.empty()) { fprintf(stderr, "FAILED: no ticks requested\n"); return 1; }

  std::string dir = run + "/frames";
  mkdir(dir.c_str(), 0755);
  auto png = [&](int64_t t) { return dir + "/" + std::to_string(t) + ".png"; };
  if (want.count(0)) g_capture = png(0);
  if ((err = boot(data_dir, (uint32_t)seed)) != NULL) { fprintf(stderr, "FAILED: %s\n", err); return 1; }
  int64_t last = *want.rbegin();
  for (size_t i = 0; i < masks.size() && A.tick < last; i++)
    for (int64_t f = 0; f < counts[i] && A.tick < last; f++)
    {
      g_capture = want.count(A.tick + 1) ? png(A.tick + 1) : "";
      if (!advance(masks[i])) { fprintf(stderr, "FAILED: the game quit or failed at tick %lld\n", (long long)A.tick); return 1; }
      auto it = hashes.find(A.tick);
      if (it != hashes.end())
      {
        gs_dump d = {};
        int64_t t;
        on_dump(NULL, &d, &t);
        char h[17];
        gs_dump_hash(&d, h);
        gs_buf_free(&d);
        if (it->second != h)
        {
          fprintf(stderr, "FAILED: hash mismatch at tick %lld: recorded %s, this build %s (frames would not show the recorded run)\n",
                  (long long)A.tick, it->second.c_str(), h);
          return 1;
        }
      }
    }
  if (A.tick < last) { fprintf(stderr, "FAILED: inputs.jsonl ends at tick %lld, before the last requested tick %lld\n", (long long)A.tick, (long long)last); return 1; }
  if (sheet)
  {
    int n = (int)want.size(), cols = std::min(n, 4), rows = (n + 3) / 4;
    SDL_Surface *out = SDL_CreateRGBSurfaceWithFormat(0, cols * SCREEN_W, rows * SCREEN_H, 32, SDL_PIXELFORMAT_ARGB8888);
    int k = 0;
    for (int64_t t : want)
    {
      SDL_Surface *s = IMG_Load(png(t).c_str());
      if (!s) { fprintf(stderr, "FAILED: cannot reload %s\n", png(t).c_str()); return 1; }
      SDL_Rect dst = {(k % 4) * SCREEN_W, (k / 4) * SCREEN_H, SCREEN_W, SCREEN_H};
      SDL_BlitSurface(s, NULL, out, &dst);
      SDL_FreeSurface(s);
      k++;
    }
    if (IMG_SavePNG(out, (dir + "/sheet.png").c_str()) != 0) { fprintf(stderr, "FAILED: writing sheet.png\n"); return 1; }
  }
  return 0;
}

// The protocol thread: the frames renderer or the protocol loop. Ends the process.
static void session(int argc, char **argv)
{
  if (argc >= 4 && !strcmp(argv[1], "--frames"))
  {
    bool sheet = false;
    for (int i = 4; i < argc; i++)
    {
      if (!strcmp(argv[i], "--sheet")) sheet = true;
      else if (!strcmp(argv[i], "--log")) i++; // ignored, with its value
    }
    int rc = render_frames(argv[2], argv[3], sheet);
    fflush(stderr);
    _exit(rc == 0 ? (remove_pref_dir(), 0) : 1);
  }
  gs_ops ops = {};
  ops.hello = on_hello;
  ops.reset = on_reset;
  ops.step = on_step;
  ops.perceive = on_perceive;
  ops.dump = on_dump;
  ops.layout = on_layout;
  int rc = gs_run(&ops, NULL);
  // no game teardown: the process exits and the OS reclaims everything; the pref dir is removed by atexit
  _exit(rc == 0 ? (remove_pref_dir(), 0) : 1);
}

int main(int argc, char **argv)
{
  gs_protect_stdout();
  gs_w_init(&A.ev); // before either thread uses it
  std::thread(session, argc, argv).detach();
  {
    std::unique_lock<std::mutex> l(G.mu);
    G.cv.wait(l, [] { return G.game_turn; }); // until the first reset
  }
  char name[] = "nx";
  char *args[] = {name, NULL};
  nx_game_main(1, args);
  std::unique_lock<std::mutex> l(G.mu);
  G.quit = true;
  A.booted = false;
  G.game_turn = false;
  G.cv.notify_all();
  G.cv.wait(l, [] { return false; }); // the protocol thread ends the process
}
