#!/usr/bin/env python3
"""Record a human playing SDLPoP as an ordinary playtrace run.

  python3 playtrace/record.py --start 2 [--seed S] [--tag T] [--script F] [--speed X] [--allow-dirty]

Runs the adapter in live mode (a window, the keyboard), converts its raw input log into a run with
`playtrace session` (RLE `hold` / `wait` commands), replays the run, and checks that every hash the live process
printed equals the run's hash at that tick. Provenance goes in <run>/human.json (the core header has no
`player` field; the core has no per-run settings flag, and changing playtrace.toml would break the pin).
Stdlib only."""
import argparse, datetime, json, os, random, re, shutil, subprocess, sys, tempfile

# asked once at the end of a session; placeholders, replace freely (an empty answer skips)
QUESTIONS = [
    'What was hardest, and where?',
    'What did you learn that changed how you played?',
    'Anything confusing or broken?',
]

HERE = os.path.dirname(os.path.abspath(__file__)); ROOT = os.path.dirname(HERE)

def find_playtrace():
    p = os.environ.get('PLAYTRACE') or shutil.which('playtrace')
    if not os.path.exists(p): sys.exit('record: playtrace binary not found (set PLAYTRACE=...)')
    return p

def read_raw(path):
    """-> (header, merged RLE runs [(buttons tuple, frames)], {tick: hash}); input is checked, never trusted blank."""
    lines = [json.loads(l) for l in open(path) if l.strip()]
    assert lines and lines[0].get('player') == 'human', 'raw log: missing header'
    runs, hashes, notes = [], {}, []
    for r in lines[1:]:
        if 'note' in r: notes.append(r)
        elif 'hash' in r: hashes[r['tick']] = r['hash']
        else:
            b = tuple(r['buttons'])
            if runs and runs[-1][0] == b: runs[-1][1] += r['frames']
            else: runs.append([b, r['frames']])
    return lines[0], runs, hashes, notes

def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('--start', type=int, required=True); ap.add_argument('--seed', type=int)
    ap.add_argument('--tag', default='human'); ap.add_argument('--script'); ap.add_argument('--speed', default='1')
    ap.add_argument('--allow-dirty', action='store_true'); ap.add_argument('--answers', help='file with one answer per question (tests; default: ask on the terminal)')
    a = ap.parse_args(argv)
    seed = a.seed if a.seed is not None else random.SystemRandom().randrange(1, 2**32)
    pt = find_playtrace()
    if not a.allow_dirty and subprocess.run(['git', 'status', '--porcelain'], cwd=ROOT, capture_output=True, text=True).stdout.strip():
        sys.exit('record: the tree has uncommitted changes, so the run could not pin it. Commit, or pass --allow-dirty.')
    tmp = tempfile.mkdtemp(prefix='pt-record-'); raw = os.path.join(tmp, 'raw.jsonl')
    cmd = ['sh', 'playtrace/run.sh', '--live', '--start', str(a.start), '--seed', str(seed), '--out', raw, '--tag', a.tag, '--speed', str(a.speed)]
    if a.script: cmd += ['--script', os.path.abspath(a.script)]
    if subprocess.run(cmd, cwd=ROOT).returncode != 0: sys.exit('record: live session failed')
    header, runs, live, notes = read_raw(raw)
    total = sum(n for _, n in runs)
    assert total > 0 and live, 'record: empty session (nothing played)'
    sess = ''.join('hold %s %d\n' % (' '.join(b), n) if b else 'wait %d\n' % n for b, n in runs) + 'quit\n'
    scmd = [pt, 'session', ROOT, '--seed', str(seed), '--start', str(a.start), '--mode', 'blind'] + (['--allow-dirty'] if a.allow_dirty else [])
    p = subprocess.run(scmd, input=sess, capture_output=True, text=True)
    m = re.search(r'^run (\S+)', p.stdout, re.M)
    if p.returncode != 0 or not m: sys.exit('record: playtrace session failed:\n' + p.stdout[-800:] + p.stderr[-800:])
    run = os.path.normpath(os.path.join(ROOT, m.group(1)))
    shutil.copy(raw, os.path.join(run, 'live.jsonl'))
    json.dump({'player': 'human', 'player_tag': header['tag'], 'tick_rate': header['tick_rate'], 'ticks': total,
               'adapter_build': header['adapter_build'], 'recorder': 'playtrace/record.py'}, open(os.path.join(run, 'human.json'), 'w'), indent=1)
    now = lambda: datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    if a.answers: ans = (open(a.answers).read().split('\n') + [''] * len(QUESTIONS))[:len(QUESTIONS)]
    elif sys.stdin.isatty():
        print('\nA few questions (Enter skips):')
        ans = [input(q + ' ') for q in QUESTIONS]
    else: ans = [''] * len(QUESTIONS)
    # evaluation data, not agent memory: never in trace.jsonl / inputs.jsonl, never a notebook entry
    fb = [{'tick': n['tick'], 'question': None, 'text': n['note'], 'time': n['time']} for n in notes]
    fb += [{'tick': total, 'question': q, 'text': t.strip(), 'time': now()} for q, t in zip(QUESTIONS, ans) if t.strip()]
    with open(os.path.join(run, 'feedback.jsonl'), 'w') as f:
        for x in fb: f.write(json.dumps(x) + '\n')
    r = subprocess.run([pt, 'replay', run], capture_output=True, text=True)
    if r.returncode != 0: sys.exit('record: playtrace replay failed:\n' + (r.stdout + r.stderr)[-800:])
    core = {}
    for l in open(os.path.join(run, 'hashes.jsonl')):
        if l.strip(): h = json.loads(l); core[h['tick']] = h['hash']
    n = 0
    for t in sorted(live):
        if core.get(t) != live[t]: sys.exit('record: HASH MISMATCH at tick %d: live %s, run %s' % (t, live[t], core.get(t)))
        n += 1
    assert n == len(live) and n >= 1
    print('run %s' % run); print('ticks %d  replay ok  feedback %d' % (total, len(fb))); print('verified %d live hashes' % n)
    return run

if __name__ == '__main__': main()
