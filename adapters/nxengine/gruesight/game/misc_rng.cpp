// Compiles the game's src/common/misc.cpp in this TU so the adapter can read and set the RNG seed,
// which misc.cpp keeps in a file-static variable (no source edit).
#include "../../src/common/misc.cpp"
uint32_t pt_rng_get() { return seed; }
void pt_rng_set(uint32_t s) { seed = s; }
