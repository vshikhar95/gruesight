// Compiled with -Dflip=gs_flip -DisWindowVisible=gs_isWindowVisible, like main.cpp, so its calls land here.
// The dummy video driver's window may lack input focus; an "invisible" window would loop in AppMinimized().
#include "graphics/Renderer.h"
void gs_on_flip(NXE::Graphics::Renderer *r);
void NXE::Graphics::Renderer::gs_flip() { gs_on_flip(this); }
bool NXE::Graphics::Renderer::gs_isWindowVisible() { return true; }
