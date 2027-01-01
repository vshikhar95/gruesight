// Compiled with -DAddText=gs_tsc_AddText, like tsc.cpp, so TSC's textbox.AddText(str) calls land here.
// The adapter (built without the rename) records the text and forwards it to the real TextBox::AddText.
#include "TextBox/TextBox.h"
void gs_on_tsc_text(TextBox *tb, const std::string &s);
void TextBox::gs_tsc_AddText(const std::string &s) { gs_on_tsc_text(this, s); }
