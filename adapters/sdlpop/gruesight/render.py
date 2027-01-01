#!/usr/bin/env python3
"""Frame renderer for the gruesight core: render.py <run-dir> <ticks> [--sheet] [--log F] [--out DIR].

Replays the run through the adapter (normal protocol), splitting steps at the target ticks and
asking the adapter-only `render` op for a PNG at each one. Stdlib only."""
import json, os, struct, subprocess, sys, zlib

def png_read(path):  # 24-bit RGB, non-interlaced PNG as written by SDL_image
    d = open(path, 'rb').read(); i = 8; idat = b''
    while i < len(d):
        n, t = struct.unpack('>I4s', d[i:i+8]); c = d[i+8:i+8+n]; i += 12 + n
        if t == b'IHDR': w, h, bd, ct = struct.unpack('>IIBB', c[:10])
        elif t == b'IDAT': idat += c
    assert bd == 8 and ct in (2, 6), 'unexpected png format'
    bpp = 3 if ct == 2 else 4; raw = zlib.decompress(idat); stride = w * bpp; rows = []; prev = bytearray(stride); p = 0
    for _ in range(h):
        f = raw[p]; line = bytearray(raw[p+1:p+1+stride]); p += 1 + stride
        for x in range(stride):
            a = line[x-bpp] if x >= bpp else 0; b = prev[x]; c2 = prev[x-bpp] if x >= bpp else 0
            if f == 1: line[x] = (line[x] + a) & 255
            elif f == 2: line[x] = (line[x] + b) & 255
            elif f == 3: line[x] = (line[x] + (a + b) // 2) & 255
            elif f == 4:
                pa, pb, pc = abs(b - c2), abs(a - c2), abs(a + b - 2 * c2)
                line[x] = (line[x] + (a if pa <= pb and pa <= pc else b if pb <= pc else c2)) & 255
        rows.append(bytes(line)); prev = line
    return w, h, bpp, rows

def png_write(path, w, h, rows):  # RGB
    def ch(t, c): return struct.pack('>I', len(c)) + t + c + struct.pack('>I', zlib.crc32(t + c))
    raw = b''.join(b'\0' + r for r in rows)
    open(path, 'wb').write(b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + ch(b'IDAT', zlib.compress(raw, 9)) + ch(b'IEND', b''))

def sheet(pngs, out, cols=4):
    ims = [png_read(p) for p in pngs]; w, h = ims[0][0], ims[0][1]; rows = []
    for r0 in range(0, len(ims), cols):
        grp = ims[r0:r0+cols]
        for y in range(h):
            line = b''.join(bytes(b for k in range(0, w * im[2], im[2]) for b in im[3][y][k:k+3]) for im in grp)
            rows.append(line + b'\0' * (3 * w * (cols - len(grp))))
    png_write(out, w * cols, len(rows), rows)

class Adapter:
    def __init__(self, cwd, log):
        self.p = subprocess.Popen(['sh', 'gruesight/run.sh'], cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log, text=True)
        self.n = 0
    def call(self, **req):
        self.n += 1; req['id'] = self.n
        self.p.stdin.write(json.dumps(req) + '\n'); self.p.stdin.flush()
        line = self.p.stdout.readline()
        if not line: raise RuntimeError('adapter died')
        r = json.loads(line)
        if r.get('ok') is False or 'error' in r: raise RuntimeError('adapter: %s' % line.strip())
        return r

def main(argv):
    out = log = None; sh = False; pos = []; i = 0
    while i < len(argv):
        a = argv[i]
        if a == '--sheet': sh = True
        elif a in ('--out', '--log'):
            i += 1
            if a == '--out': out = argv[i]
            else: log = argv[i]
        else: pos.append(a)
        i += 1
    run, ticks = pos[0], sorted({int(t) for t in pos[1].split(',')})
    out = out or os.path.join(run, 'frames'); os.makedirs(out, exist_ok=True)
    hdr = json.loads(open(os.path.join(run, 'trace.jsonl')).readline())
    inputs = [json.loads(l) for l in open(os.path.join(run, 'inputs.jsonl')) if l.strip()]
    total = sum(x['frames'] for x in inputs)
    if ticks[-1] > total: raise SystemExit('tick %d is past the end of the run (%d ticks)' % (ticks[-1], total))
    # per-tick button schedule: expand runs lazily as (buttons, frames) segments
    segs = [(x['buttons'], x['frames']) for x in inputs]
    a = Adapter(os.getcwd(), open(log, 'a') if log else subprocess.DEVNULL)
    a.call(op='hello')
    a.call(op='reset', seed=hdr['seed'], start=hdr['start'], settings=hdr.get('settings') or {})
    cur = 0; pending = list(ticks); made = []
    def render(t):
        pth = os.path.join(out, '%d.png' % t); a.call(op='render', path=os.path.abspath(pth)); made.append(pth)
    if pending and pending[0] == 0: render(0); pending.pop(0)
    for btn, n in segs:
        while n > 0:
            take = min(n, pending[0] - cur) if pending else n
            a.call(op='step', frames=take, buttons=btn); cur += take; n -= take
            if pending and cur == pending[0]: render(cur); pending.pop(0)
        if not pending: break
    a.call(op='quit')
    if sh: sheet(made, os.path.join(out, 'sheet.png'))

if __name__ == '__main__':
    try: main(sys.argv[1:])
    except Exception as e:
        print('render failed: %s' % e, file=sys.stderr); sys.exit(1)
