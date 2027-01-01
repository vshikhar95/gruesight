#!/usr/bin/env python3
"""Policy plugin: ollama_policy.py <input.json> <output.json> (Ollama structured outputs).
Buttons input (has "buttons"): schema = one required boolean per allowed button -> {"hold": {...}} (no probabilities).
Combos input (has "actions"): one action from the enum."""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import common

SYSTEM = ("You control a game character. The world is frozen while you decide; the chosen action is held for the next "
          "interval. Pick exactly one action from the list that best follows the goal. \"keep\" repeats the last action; "
          "\"none\" releases all buttons.")
BUTTONS_SYSTEM = ("You control a game character with a controller. The world is frozen while you decide. For every button "
                  "answer true to hold it for the next interval or false to leave it released, so as to best follow the goal. "
                  "Buttons already held stay held only if you answer true again.")


def buttons_schema(buttons):
    return {"type": "object", "properties": {b: {"type": "boolean"} for b in buttons}, "required": list(buttons)}


def main(argv):
    if len(argv) != 2:
        common.die("usage: ollama_policy.py <input.json> <output.json>")
    inp_path, out = argv
    buttons_mode = False
    try:
        inp = common.load(inp_path)
        buttons_mode = "buttons" in inp
        user = (f"Goal: {inp.get('goal')}\nSummary: {inp.get('summary') or '(none)'}\n\n"
                f"Recent changes:\n{common.render_deltas(inp.get('deltas'), 4)}\n\n"
                f"Observation:\n{common.render_observation(inp.get('observation'))}\n\n")
        model = os.environ.get("GRUESIGHT_MODEL") or "llama3.2"
        if buttons_mode:
            buttons = inp["buttons"]
            user += f"Currently held: {', '.join(inp['held']) or 'none'}\nButtons: {', '.join(buttons)}"
            res, used = common.ollama_chat(model, BUTTONS_SYSTEM, user, buttons_schema(buttons),
                                           {"temperature": 0, "num_predict": 16 * len(buttons) + 16}, 60)
            reply = {"hold": {b: res[b] for b in buttons}}
            if not all(isinstance(v, bool) for v in reply["hold"].values()):
                raise ValueError("non-boolean answer")
        else:
            actions = inp["actions"]
            user += f"Last action: {inp.get('last_action')}\nActions: {', '.join(actions)}"
            schema = {"type": "object", "properties": {"action": {"type": "string", "enum": actions}}, "required": ["action"]}
            res, used = common.ollama_chat(model, SYSTEM, user, schema, {"temperature": 0, "num_predict": 32}, 60)
            a = res.get("action")
            if a not in actions:
                raise ValueError(f"action {a!r} not in list")
            reply = {"action": a}
    except Exception as e:  # any failure: fall back to keep / nothing held, tell the core why
        try:
            common.write(out, {} if buttons_mode else {"action": "keep"})  # {} is an invalid buttons answer: the core keeps the held set
        except Exception:
            pass
        common.die(f"{type(e).__name__}: {e}"[:300].replace("\n", " "))
    common.write(out, dict(reply, usage=used))


if __name__ == "__main__":
    main(sys.argv[1:])
