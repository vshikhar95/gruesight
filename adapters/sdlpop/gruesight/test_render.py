#!/usr/bin/env python3
"""python3 gruesight/test_render.py  (from anywhere; builds the adapter on demand via run.sh)"""
import json, os, subprocess, sys, tempfile
here = os.path.dirname(os.path.abspath(__file__)); root = os.path.dirname(here)
sys.path.insert(0, here); import render

def make_run(d):  # a constructed run: 12 idle ticks, then 20 + 30 ticks holding right
    os.makedirs(d)
    open(os.path.join(d, 'trace.jsonl'), 'w').write(json.dumps({"type": "header", "seed": 1, "start": "1", "settings": {}}) + '\n')
    open(os.path.join(d, 'inputs.jsonl'), 'w').write(''.join(json.dumps(x) + '\n' for x in
        [{"buttons": [], "frames": 12}, {"buttons": ["right"], "frames": 20}, {"buttons": ["right"], "frames": 30}]))

def rend(run, ticks, out):
    subprocess.run([sys.executable, os.path.join(here, 'render.py'), run, ticks, '--out', out], cwd=root, check=True)
    return {t: open(os.path.join(out, '%s.png' % t), 'rb').read() for t in ticks.split(',')}

def hash_after(n, do_render):
    a = render.Adapter(root, subprocess.DEVNULL); a.call(op='hello'); a.call(op='reset', seed=1, start='1', settings={})
    a.call(op='step', frames=n, buttons=['right'])
    h1 = a.call(op='state_hash')['ok']['hash']
    if do_render:
        a.call(op='render', path=os.path.join(tmp, 'p.png')); a.call(op='render', path=os.path.join(tmp, 'p.png'))
        h2 = a.call(op='state_hash')['ok']['hash']; assert h1 == h2, 'render changed state_hash'
    a.call(op='quit'); return h1

tmp = tempfile.mkdtemp(); run = os.path.join(tmp, 'run'); make_run(run)
a = rend(run, '12,32', os.path.join(tmp, 'a')); b = rend(run, '12,32', os.path.join(tmp, 'b'))
assert a == b and all(len(v) > 1000 for v in a.values()), 'frames not byte-identical'; print('ok determinism')
assert hash_after(20, True) == hash_after(20, False); print('ok purity')
assert a['12'] != a['32']; print('ok frames differ when the Kid moved')
