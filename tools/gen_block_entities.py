"""Generate crates/mc-server/src/block_entity_data.rs table (block entity type ids -> block names).

The block_entity_type registry order is not in minecraft-data; it is the
registration order of the BlockEntityType static initialiser in the vanilla
1.21.11 client jar. We find the (obfuscated) class that registers
"trapped_chest"/"decorated_pot"/"brewing_stand", walk <clinit> bytecode and
collect, in order, each `ldc "<name>"` string followed by a register call; the
valid blocks of each type are the `getstatic Blocks.<field>` loads that follow
in that registration expression (field names resolved through blocks.json
via Blocks class order is not needed: we match by obfuscated field -> we
instead rely on the vanilla names being the block registry names obtained
from the Blocks class's own clinit).

Usage: python -I tools/gen_block_entities.py <client.jar> <blocks.json> crates/mc-protocol/src/block_entity_data.rs
"""
import json, struct, sys, zipfile


def parse(data):
    pos = 8
    n = struct.unpack(">H", data[pos:pos + 2])[0]; pos += 2
    cp = [None] * n
    i = 1
    while i < n:
        t = data[pos]; pos += 1
        if t == 1:
            l = struct.unpack(">H", data[pos:pos + 2])[0]; pos += 2
            cp[i] = ("utf8", data[pos:pos + l].decode("utf-8", "replace")); pos += l
        elif t in (3, 4):
            cp[i] = ("int", data[pos:pos + 4]); pos += 4
        elif t in (5, 6):
            cp[i] = ("long", data[pos:pos + 8]); pos += 8; i += 1
        elif t in (7, 8, 16, 19, 20):
            cp[i] = ({7: "class", 8: "string", 16: "mtype", 19: "mod", 20: "pkg"}[t], struct.unpack(">H", data[pos:pos + 2])[0]); pos += 2
        elif t in (9, 10, 11, 12, 17, 18):
            a, b = struct.unpack(">HH", data[pos:pos + 4]); pos += 4
            cp[i] = ({9: "field", 10: "method", 11: "imethod", 12: "nat", 17: "dyn", 18: "indy"}[t], a, b)
        elif t == 15:
            cp[i] = ("mh", data[pos], struct.unpack(">H", data[pos + 1:pos + 3])[0]); pos += 3
        else:
            raise ValueError(t)
        i += 1
    pos += 6
    ic = struct.unpack(">H", data[pos:pos + 2])[0]; pos += 2 + 2 * ic
    def attrs(pos):
        c = struct.unpack(">H", data[pos:pos + 2])[0]; pos += 2
        out = []
        for _ in range(c):
            ni, l = struct.unpack(">HI", data[pos:pos + 6]); pos += 6
            out.append((cp[ni][1], data[pos:pos + l])); pos += l
        return out, pos
    members = []
    for _ in range(2):
        c = struct.unpack(">H", data[pos:pos + 2])[0]; pos += 2
        for _ in range(c):
            _, ni, di = struct.unpack(">HHH", data[pos:pos + 6]); pos += 6
            at, pos = attrs(pos)
            members.append((cp[ni][1], cp[di][1], at))
    return cp, members


def utf(cp, i):
    return cp[i][1]


def clinit_events(cp, code):
    """Yield ('str', s) / ('get', owner, name) / ('inv', name) in bytecode order."""
    ev = []
    pos = 0
    L = len(code)
    sizes = {}
    while pos < L:
        op = code[pos]
        if op == 0x12:
            e = cp[code[pos + 1]]
            if e[0] == "string": ev.append(("str", utf(cp, e[1])))
            pos += 2
        elif op == 0x13:
            idx = struct.unpack(">H", code[pos + 1:pos + 3])[0]
            e = cp[idx]
            if e[0] == "string": ev.append(("str", utf(cp, e[1])))
            pos += 3
        elif op in (0xb2, 0xb3):
            idx = struct.unpack(">H", code[pos + 1:pos + 3])[0]
            _, ci, nti = cp[idx]
            owner = utf(cp, cp[ci][1]); name = utf(cp, cp[nti][1])
            ev.append(("get" if op == 0xb2 else "put", owner, name))
            pos += 3
        elif op in (0xb6, 0xb7, 0xb8, 0xb9):
            idx = struct.unpack(">H", code[pos + 1:pos + 3])[0]
            _, ci, nti = cp[idx]
            ev.append(("inv", utf(cp, cp[ci][1]), utf(cp, cp[nti][1])))
            pos += 5 if op in (0xb9, 0xba) else 3
        elif op == 0xba:
            pos += 5
        elif op in (0xaa, 0xab):
            pos += 1
            while pos % 4: pos += 1
            if op == 0xaa:
                lo, hi = struct.unpack(">ii", code[pos + 4:pos + 12]); pos += 12 + 4 * (hi - lo + 1)
            else:
                npairs = struct.unpack(">i", code[pos + 4:pos + 8])[0]; pos += 8 + 8 * npairs
        elif op == 0xc4:
            pos += 6 if code[pos + 1] == 0x84 else 4
        else:
            pos += OPLEN.get(op, 1)
    return ev


OPLEN = {}
for o in (0x10, 0x12, 0x15, 0x16, 0x17, 0x18, 0x19, 0x36, 0x37, 0x38, 0x39, 0x3a, 0xa9, 0xbc): OPLEN[o] = 2
for o in list(range(0x99, 0xa9)) + [0x11, 0x13, 0x14, 0x84, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xbb, 0xbd, 0xc0, 0xc1, 0xc6, 0xc7]: OPLEN[o] = 3
OPLEN[0xc5] = 4
OPLEN[0xc8] = 5; OPLEN[0xc9] = 5


def clinit_code(cp, members):
    for name, desc, at in members:
        if name == "<clinit>":
            for an, ad in at:
                if an == "Code":
                    cl = struct.unpack(">I", ad[4:8])[0]
                    return ad[8:8 + cl]


def main():
    jar, blocks_json, out = sys.argv[1:4]
    z = zipfile.ZipFile(jar)
    target = blocks_cls = None
    for n in z.namelist():
        if not n.endswith(".class") or "$" in n: continue
        b = z.read(n)
        if b"trapped_chest" in b and b"decorated_pot" in b and b"brewing_stand" in b and b"ender_chest" in b:
            cp, members = parse(b)
            code = clinit_code(cp, members)
            if code is None: continue
            strs = [e[1] for e in clinit_events(cp, code) if e[0] == "str"]
            if "trapped_chest" in strs and "decorated_pot" in strs and "hanging_sign" in strs and "furnace" in strs:
                if "stone" in strs: blocks_cls = n  # Blocks registry
                else: target = (n, cp, code)
    n, cp, code = target
    # Blocks class: map field name -> registry name (first string after previous put).
    bcp, bmem = None, None
    for cn in z.namelist():
        if not cn.endswith(".class") or "$" in cn: continue
        b = z.read(cn)
        if b"deepslate_emerald_ore" in b and b"trapped_chest" in b:
            bcp, bmem = parse(b)
            bcode = clinit_code(bcp, bmem)
            if bcode is None: continue
            ev = clinit_events(bcp, bcode)
            if sum(1 for e in ev if e[0] == "put") > 900: break
    field2block = {}
    last = None
    for e in clinit_events(bcp, bcode):
        if e[0] == "str": last = e[1]
        elif e[0] == "put" and last: field2block[e[2]] = last; last = None
    blocks = {b["name"]: b for b in json.load(open(blocks_json))}
    types = []
    cur_name, cur_blocks = None, []
    for e in clinit_events(cp, code):
        if e[0] == "str" and cur_name is None:
            cur_name = e[1]
        elif e[0] == "get" and e[2] in field2block:
            cur_blocks.append(field2block[e[2]])
        elif e[0] == "put":
            if cur_name:
                types.append((cur_name, list(dict.fromkeys(cur_blocks))))
            cur_name, cur_blocks = None, []
    ranges = []
    for tid, (name, bl) in enumerate(types):
        for b in bl:
            blk = blocks[b]  # KeyError = the jar and blocks.json disagree
            ranges.append((blk["minStateId"], blk["maxStateId"], tid))
    ranges.sort()
    merged = []
    for lo, hi, t in ranges:
        if merged and merged[-1][2] == t and merged[-1][1] + 1 == lo:
            merged[-1] = (merged[-1][0], hi, t)
        else:
            merged.append((lo, hi, t))
    lines = ["// @generated by tools/gen_block_entities.py from the vanilla 1.21.11 client jar",
             "// (BlockEntityType registration order + valid blocks) and minecraft-data blocks.json.",
             "// Do not edit by hand.", "",
             "/// `minecraft:block_entity_type` registry, in network id order.",
             "pub static BLOCK_ENTITY_TYPE_NAMES: &[&str] = &["]
    lines += [f'    "{n}",' for n, _ in types]
    lines += ["];", "", "/// `(min_state, max_state, block_entity_type_id)`, sorted, non-overlapping.",
              "pub static BLOCK_ENTITY_STATE_RANGES: &[(u32, u32, u8)] = &["]
    lines += [f"    ({lo}, {hi}, {t})," for lo, hi, t in merged]
    lines += ["];", ""]
    with open(out, "w", encoding="utf-8", newline=chr(10)) as f:
        f.write(chr(10).join(lines))
    print(len(types), "types,", len(merged), "ranges", file=sys.stderr)


main()
