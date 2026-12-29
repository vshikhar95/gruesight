#!/usr/bin/env python3
"""python3 playtrace/test_record.py  (no window: SDL dummy video; needs the playtrace binary, see record.py)

A scripted fake human goes through the live loop. Checks: live hashes == replayed run hashes (record.py asserts
it), two recordings of one script are identical, pauses / focus loss / feedback prompts change nothing, a real-pace
recording takes real time, feedback.jsonl has the right lines."""
import json, os, re, subprocess, sys, tempfile, time
here = os.path.dirname(os.path.abspath(__file__)); root = os.path.dirname(here)
env = dict(os.environ, SDL_VIDEODRIVER='dummy', SDL_AUDIODRIVER='dummy', PYTHONDONTWRITEBYTECODE='1')
dirty = bool(subprocess.run(['git', 'status', '--porcelain'], cwd=root, capture_output=True, text=True).stdout.strip())
tmp = tempfile.mkdtemp()

PLAIN = """hold 24            # wait
hold 30 right      # run right
hold 10 right shift
hold 80 right
hold 5 up shift    # jump
hold 20
hold 12 left
hold 40
"""
PAUSED = PLAIN.replace("hold 10 right shift", "esc\nnote hard jump here\nwait 3\nesc\nhold 10 right shift\nblur\nnote after focus loss\nwait 2\nesc", 1)
ANSWERS = "the gap\n\nbuggy door\n"

def write(name, text):
    p = os.path.join(tmp, name); open(p, 'w').write(text); return p

def record(script, speed, answers=None):
    cmd = [sys.executable, os.path.join(here, 'record.py'), '--start', '2', '--seed', '7', '--script', script, '--speed', str(speed)]
    if dirty: cmd.append('--allow-dirty')
    if answers: cmd += ['--answers', answers]
    t = time.time(); r = subprocess.run(cmd, cwd=root, env=env, capture_output=True, text=True, stdin=subprocess.DEVNULL); dt = time.time() - t
    assert r.returncode == 0, r.stdout + r.stderr
    run = re.search(r'^run (\S+)', r.stdout, re.M).group(1)
    assert re.search(r'verified [1-9]\d* live hashes', r.stdout), r.stdout
    print(r.stdout.strip().replace('\n', ' | ')); return run, dt

def rd(run, f): return open(os.path.join(run, f)).read()

plain, paused, ans = write('plain.txt', PLAIN), write('paused.txt', PAUSED), write('ans.txt', ANSWERS)
a1, _ = record(plain, 20); a2, _ = record(plain, 20)
assert rd(a1, 'inputs.jsonl') == rd(a2, 'inputs.jsonl') and rd(a1, 'hashes.jsonl') == rd(a2, 'hashes.jsonl'); print('ok same script twice: identical inputs and hashes')
b, _ = record(paused, 20, ans)
assert rd(a1, 'inputs.jsonl') == rd(b, 'inputs.jsonl') and rd(a1, 'hashes.jsonl') == rd(b, 'hashes.jsonl'); print('ok pause, focus loss and feedback prompts change nothing')
assert json.loads(rd(b, 'human.json'))['player'] == 'human'; print('ok provenance sidecar')
fb = [json.loads(l) for l in rd(b, 'feedback.jsonl').splitlines()]; total = json.loads(rd(b, 'human.json'))['ticks']
got = [(x['tick'], x['question'], x['text']) for x in fb]
want = [(54, None, 'hard jump here'), (64, None, 'after focus loss'), (total, 'What was hardest, and where?', 'the gap'), (total, 'Anything confusing or broken?', 'buggy door')]
assert got == want and all(re.fullmatch(r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ', x['time']) for x in fb), got; print('ok feedback.jsonl')
assert not os.path.exists(os.path.join(a1, 'feedback.jsonl')) or rd(a1, 'feedback.jsonl') == ''; print('ok no feedback when none given')
assert 'note' not in rd(b, 'trace.jsonl') and 'hard jump' not in rd(b, 'trace.jsonl') + rd(b, 'inputs.jsonl'); print('ok feedback is outside trace and inputs')
short = write('short.txt', "hold 24\nhold 6 right\n")  # 30 ticks at real pace = 2.5 s
r1, dt = record(short, 1)
assert json.loads(rd(r1, 'human.json'))['ticks'] == 30 and dt >= 2.4, dt; print('ok real pace: 30 ticks in %.1f s wall (incl. build/convert)' % dt)
print('runs: plain %s, paused %s, real-pace %s' % tuple(os.path.basename(x) for x in (a1, b, r1)))
