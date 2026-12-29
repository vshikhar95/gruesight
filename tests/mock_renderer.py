"""Mock playtrace renderer for tests: tiny solid-colour PNGs per tick and a sine WAV per range.
  python3 mock_renderer.py --frames <run-dir> <spec> [--sheet]   -> <run>/frames/<tick>.png
  python3 mock_renderer.py --audio  <run-dir> <from>-<to>        -> <run>/audio/<from>-<to>.wav"""
import math, os, struct, sys, wave, zlib


def png(path, w, h, rgb):
    raw = b"".join(b"\x00" + bytes(rgb) * w for _ in range(h))
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
                + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b""))


def ticks(spec, total):
    out = set()
    for item in spec.split(","):
        if item.startswith("all/"):
            out.update(range(int(item[4:]), total + 1, int(item[4:])))
        elif "-" in item:
            ab, _, step = item.partition("/")
            a, b = map(int, ab.split("-"))
            out.update(range(a, b + 1, int(step or 1)))
        else:
            out.add(int(item))
    return sorted(out)


def total_ticks(run):
    return sum(__import__("json").loads(l)["frames"] for l in open(os.path.join(run, "inputs.jsonl")) if l.strip())


mode, run, arg = sys.argv[1], sys.argv[2], sys.argv[3]
if os.environ.get("MOCK_RENDER_FAIL"):
    print("PLAYTRACE RENDER FAILED: asked to", file=sys.stderr)
    sys.exit(1)
if mode == "--frames":
    os.makedirs(os.path.join(run, "frames"), exist_ok=True)
    for t in ticks(arg, total_ticks(run)):
        png(os.path.join(run, "frames", f"{t}.png"), 32, 18, ((t * 7) % 256, (t * 3) % 256, 128))
        print(os.path.join(run, "frames", f"{t}.png"))
    if "--sheet" in sys.argv:
        png(os.path.join(run, "frames", "sheet.png"), 64, 36, (40, 40, 40))
elif mode == "--audio":
    a, b = map(int, arg.split("-"))
    os.makedirs(os.path.join(run, "audio"), exist_ok=True)
    path = os.path.join(run, "audio", f"{a}-{b}.wav")
    with wave.open(path, "wb") as w:
        w.setnchannels(1), w.setsampwidth(2), w.setframerate(8000)
        n = (b - a) * 8000 // 60
        w.writeframes(b"".join(struct.pack("<h", int(3000 * math.sin(i / 8))) for i in range(n)))
    print(path)
