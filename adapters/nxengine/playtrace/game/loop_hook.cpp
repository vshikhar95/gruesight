// Compiled with -Dflip=pt_flip -DisWindowVisible=pt_isWindowVisible, like main.cpp, so its calls land here.
// The dummy video driver's window may lack input focus; an "invisible" window would loop in AppMinimized().
#include "graphics/Renderer.h"
void pt_on_flip(NXE::Graphics::Renderer *r);
void NXE::Graphics::Renderer::pt_flip() { pt_on_flip(this); }
bool NXE::Graphics::Renderer::pt_isWindowVisible() { return true; }
