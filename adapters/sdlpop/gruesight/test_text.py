#!/usr/bin/env python3
"""python3 gruesight/test_text.py  (from anywhere; builds the adapter on demand via run.sh)

The observation text only says what is on screen: legend = drawn symbols, the guard's strike matches Guard.frame,
an adjacent pillar is named without pushing other features out, and the ledge line says which way the Prince faces."""
import os, re, subprocess, sys
here = os.path.dirname(os.path.abspath(__file__)); root = os.path.dirname(here)
sys.path.insert(0, here); sys.dont_write_bytecode = True; import render

WINDUP, STRIKE = {168, 151, 152, 162}, {153, 154}
a = None

def reset():  # the adapter takes one reset per process
    global a
    if a: a.call(op='quit')
    a = render.Adapter(root, subprocess.DEVNULL); a.call(op='hello'); a.call(op='reset', seed=0, start='2', settings={})
def text(): return a.call(op='perceive', mode='assisted')['ok']['text']

def check(t):  # holds on every screen: legend and header list exactly what the map draws
    drawn = set(''.join(re.findall(r'(?m)^[012] (.{10})$', t)))
    listed = [e.split()[0] for e in re.search(r'(?m)^Legend: (.*)$', t)[1].split(', ')]
    assert len(listed) == len(set(listed)) and set(listed) == drawn - {'@', 'M'}, (sorted(drawn), listed)
    assert ('M guard' in t) == ('M' in drawn), t
    return t

def run(script):  # "hold left 33; wait 12": one tick at a time, yielding every screen
    for part in script.split(';'):
        w = part.split()
        for _ in range(int(w[-1])):
            a.call(op='step', frames=1, buttons=w[1:-1])
            yield check(text())

def carve(room, row, col, tile): a.call(op='debug_set', tile_room=room, tile_row=row, tile_col=col, tile_type=tile)

reset()
ex = re.findall(r'`([^`]*)`', ' '.join(a.call(op='hello')['ok']['hints']))   # hint examples use the core's grammar
assert ex and all(re.fullmatch(r'hold( (left|right|up|down|shift))+ \d+|wait \d+', e) for e in ex), ex
t = check(text())
assert 'E exit door' not in t and 'D entry door' in t and 'M guard' not in t, t
assert not re.search(r'pillar [2-9] column', t), t      # only an adjacent pillar is named (carved below)
print('ok start screen: only on-screen symbols, no distant pillar named')

p = a.call(op='perceive', mode='blind')['ok']
assert p['text'] == '\n'.join(l['text'] for l in p['lines']) and {l['source'] for l in p['lines']} <= {'game', 'derived', 'authored'}
assert 'edge ->' not in p['text'] and 'Time left' not in p['text'], p['text']
assert all(e['source'] == 'derived' and e['kind'] != 'enemy' for e in p['entities'])
assert p['entities'][0]['state'].keys() == {'col', 'row', 'pose'}
r, c, w = (int(x) for x in (re.search(r'room (\d+)\.', p['text'])[1], re.search(r'Prince: column (\d)', p['text'])[1], re.search(r', row (\d)', p['text'])[1]))
side = 1 if c < 5 else -1
for k, tile in enumerate((11, 15, 6), 1): carve(r, w, c + side * k, tile)
t = text()
assert 'loose floor' not in t and 'shaking floor' not in t, t   # an unmoved loose floor looks like any floor
assert 'raised pressure plate 2 columns' in t and 'flat pressure plate 3 columns' in t and 'gate' not in t.split('Map')[0], t
print('ok only what is on screen: no room links, no exact time, loose floor unnamed, plates named by their look')

room, col, row = (int(x) for x in re.search(r'room (\d+)\..*\nPrince: column (\d).*?, row (\d)', t).groups())
facing = re.search(r'facing (left|right)', t)[1]; d = 1 if facing == 'right' else -1
if not 0 <= col + 6 * d <= 9: d = -d
assert 0 <= col + 6 * d <= 9
carve(room, row, col + d, 3)                       # pillar next to the Prince
for k in range(2, 7): carve(room, row, col + d * k, 2)  # then five spikes
line = re.search(r'(?m)^%s of you.*$' % ('Right' if d > 0 else 'Left'), check(text()))[0]
assert 'pillar 1 column' in line and line.count('spikes') == 5, line
carve(room, row, col, 3); carve(room, row, col + d, 16)
t = check(text()); assert 'D entry door' in t and 'p pillar' in t, t
print('ok pillar does not use up the five-feature cap')

reset(); seen = []
for t in run('hold right 30; wait 30'): pass
assert re.search(r'(?m)^Above: .*ledge to climb.*; Prince faces right$', t), t
for t in run('hold left 1; wait 20'): pass
assert re.search(r'(?m)^Above: .*ledge to climb.*; Prince faces left$', t), t
for m in re.finditer(r'(?m)^Above: (.*)$', t): assert 'Prince faces' in m[1]
print('ok ledge line says which way the Prince faces:', re.search(r'(?m)^Above: .*$', t)[0])

seen = {'': 0, 'winding up a strike': 0, 'striking': 0}
# once with the Prince parrying, once with him standing still (only then does a strike reach frames 153/154)
for fight in [['hold left 16; hold left up 6', 'wait 34'] + ['hold shift 2; wait 13; hold up 2; wait 7'] * 3, ['hold left 33', 'wait 120']]:
    reset()
    for t in (t for script in fight for t in run(script)):
        above = re.search(r'(?m)^Above: .*$', t)
        assert not above or ('Prince faces' in above[0]) == ('ledge to climb' in above[0]), above[0]
        g = re.search(r'(?m)^\[assisted\] guard .*frame=(\d+)', t)
        if not g: continue
        f = int(g[1]); want = 'striking' if f in STRIKE else 'winding up a strike' if f in WINDUP else ''
        said = re.search(r'(?m)^guard: .*HP \d+/\d+(?:, sword drawn)?(?:, (winding up a strike|striking))?\.$', t)
        assert said and (said[1] or '') == want, (f, t)
        seen[want] += 1
assert all(seen.values()), seen
print('ok guard line matches Guard.frame over', sum(seen.values()), 'fight ticks:', seen)
a.call(op='quit')
