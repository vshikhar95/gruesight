#!/usr/bin/env python3
"""Convert one Tiled .tmx map to the Lua table hawkthorne's bin/tmx2lua (Go) would generate,
printed on stdout. Same shape as github.com/hawkthorne/tmx2lua's template: properties and
image sizes are strings, tile ids are gid - firstgid, empty cells are `false`.
Used by playtrace/love_stub.lua so the adapter needs no generated (gitignored) maps/*.lua.

    python3 tmx_to_lua.py maps/studyroom.tmx
"""
import base64, struct, sys, zlib
import xml.etree.ElementTree as ET

FLIP_H, FLIP_V, FLIP_D = 0x80000000, 0x40000000, 0x20000000


def q(s):
    return '"' + str(s).replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n") + '"'


def num(s):
    f = float(s or 0)
    return str(int(f)) if f == int(f) else repr(f)


def props(el):
    p = el.find("properties")
    items = [] if p is None else p.findall("property")
    return "{" + "".join("[%s]=%s," % (q(x.get("name")), q(x.get("value", x.text or ""))) for x in items) + "}"


def gids(data, count):
    enc, comp = data.get("encoding"), data.get("compression")
    if enc == "csv":
        return [int(x) for x in data.text.replace("\n", "").split(",") if x.strip()]
    if enc == "base64":
        raw = base64.b64decode(data.text.strip())
        if comp == "zlib":
            raw = zlib.decompress(raw)
        elif comp == "gzip":
            raw = zlib.decompress(raw, 16 + zlib.MAX_WBITS)
        return list(struct.unpack("<%dI" % count, raw[: 4 * count]))
    return [int(t.get("gid", 0)) for t in data.findall("tile")]


def tile(gid, firsts):
    if gid == 0:
        return "false"
    bare = gid & ~(FLIP_H | FLIP_V | FLIP_D)
    first = max(f for f in firsts if f <= bare)
    s = "{id=%d," % (bare - first)
    if gid & FLIP_H: s += "flipHorizontal=true,"
    if gid & FLIP_V: s += "flipVertical=true,"
    if gid & FLIP_D: s += "flipDiagonal=true,"
    return s + "}"


def points(s):
    out = []
    for pair in s.split():
        x, y = pair.split(",")
        out.append("{x=%s,y=%s}," % (num(x), num(y)))
    return "{" + "".join(out) + "}"


def convert(path):
    m = ET.parse(path).getroot()
    w, h = int(m.get("width")), int(m.get("height"))
    firsts = [int(t.get("firstgid", 1)) for t in m.findall("tileset")]
    out = ["return {", "width=%d,height=%d,tilewidth=%s,tileheight=%s,orientation=%s," % (
        w, h, m.get("tilewidth"), m.get("tileheight"), q(m.get("orientation", ""))), "properties=" + props(m) + ","]
    out.append("tilesets={")
    for t in m.findall("tileset"):
        img = t.find("image")
        img = img if img is not None else ET.Element("image")
        out.append("{name=%s,tilewidth=%s,tileheight=%s,spacing=%s,margin=%s,image={source=%s,width=%s,height=%s},properties=%s}," % (
            q(t.get("name", "")), t.get("tilewidth", "0"), t.get("tileheight", "0"), t.get("spacing", "0"), t.get("margin", "0"),
            q(img.get("source", "")), q(img.get("width", "")), q(img.get("height", "")), props(t)))
    out.append("},tilelayers={")
    for layer in m.findall("layer"):
        data = layer.find("data")
        tiles = ",".join(tile(g, firsts) for g in gids(data, w * h)) if data is not None else ""
        out.append("{name=%s,properties=%s,tiles={%s}}," % (q(layer.get("name", "")), props(layer), tiles))
    out.append("},objectgroups={")
    for g in m.findall("objectgroup"):
        name = g.get("name", "")
        objs = []
        for o in g.findall("object"):
            s = "{name=%s,x=%s,y=%s,width=%s,height=%s,type=%s," % (
                q(o.get("name", "")), num(o.get("x")), num(o.get("y")), num(o.get("width")), num(o.get("height")), q(o.get("type", "")))
            pl, pg = o.find("polyline"), o.find("polygon")
            if pl is not None: s += "polyline=%s," % points(pl.get("points", ""))
            if pg is not None: s += "polygon=%s," % points(pg.get("points", ""))
            objs.append(s + "properties=%s}," % props(o))
        out.append("[%s]={name=%s,properties=%s,objects={%s}}," % (q(name), q(name), props(g), "".join(objs)))
    out.append("}}")
    return "\n".join(out)


if __name__ == "__main__":
    sys.stdout.write(convert(sys.argv[1]))
