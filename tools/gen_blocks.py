"""Generate crates/mc-server/src/blocks_gen.rs (the full block table).

Inputs: the vanilla 1.21.11 client jar (loot tables + mineable/needs_* tags)
and a folder with PrismarineJS minecraft-data pc/1.21.11 blocks.json + items.json.

Usage: python -I tools/gen_blocks.py <client.jar> <minecraft-data dir> <output.rs>
"""
import json
import sys
import zipfile
from pathlib import Path

REPLACEABLE = {"air", "cave_air", "void_air", "water", "lava", "short_grass", "tall_grass",
               "fern", "large_fern", "snow", "vine", "dead_bush", "seagrass", "tall_seagrass",
               "fire", "soul_fire", "glow_lichen"}
NO_ITEM_ALIASES = {  # item name -> block name when they differ
    "redstone": "redstone_wire", "wheat_seeds": "wheat", "potato": "potatoes",
    "carrot": "carrots", "beetroot_seeds": "beetroots", "melon_seeds": "melon_stem",
    "pumpkin_seeds": "pumpkin_stem", "sweet_berries": "sweet_berry_bush",
    "string": "tripwire", "cocoa_beans": "cocoa", "glow_berries": "cave_vines",
}
TORCHES = {"torch", "soul_torch", "redstone_torch"}


def load_tag(zf, path, seen=None):
    out = set()
    data = json.loads(zf.read(f"data/minecraft/tags/block/{path}.json"))
    for v in data["values"]:
        if isinstance(v, dict):
            v = v["id"]
        if v.startswith("#minecraft:"):
            out |= load_tag(zf, v[len("#minecraft:"):])
        else:
            out.add(v.removeprefix("minecraft:"))
    return out


def cond_ok(c, state_ok=True):
    kind = c.get("condition", "").removeprefix("minecraft:")
    if kind == "survives_explosion":
        return True
    if kind == "inverted":
        return not cond_ok(c["term"])
    if kind == "any_of":
        return any(cond_ok(t) for t in c["terms"])
    if kind == "all_of":
        return all(cond_ok(t) for t in c["terms"])
    if kind == "block_state_property":
        p = c.get("properties", {})
        return p.get("half") == "lower" or p.get("part") == "head"
    return False  # match_tool, random_chance, table_bonus, ...


def conds_ok(obj):
    return all(cond_ok(c) for c in obj.get("conditions", []))


def count_of(entry):
    lo = hi = 1
    for f in entry.get("functions", []):
        if f.get("function", "").removeprefix("minecraft:") == "set_count":
            c = f["count"]
            if isinstance(c, dict):
                lo, hi = int(c["min"]), int(c["max"])
            else:
                lo = hi = int(c)
    return lo, hi


def resolve_entry(e, item_ids):
    if not conds_ok(e):
        return None
    t = e["type"].removeprefix("minecraft:")
    if t == "item":
        name = e["name"].removeprefix("minecraft:")
        if name not in item_ids:
            return None
        lo, hi = count_of(e)
        return item_ids[name], max(1, min(lo, 64)), max(1, min(hi, 64))
    if t in ("alternatives", "group", "sequence"):
        for ch in e.get("children", []):
            r = resolve_entry(ch, item_ids)
            if r:
                return r
    return None


def resolve_loot(table, item_ids):
    for pool in table.get("pools", []):
        if not conds_ok(pool):
            continue
        for e in pool["entries"]:
            r = resolve_entry(e, item_ids)
            if r:
                return r
    return (0, 1, 1)


def main():
    jar, data, out = sys.argv[1], Path(sys.argv[2]), sys.argv[3]
    zf = zipfile.ZipFile(jar)
    blocks = json.load(open(data / "blocks.json"))
    items = json.load(open(data / "items.json"))
    item_ids = {i["name"]: i["id"] for i in items}
    block_item = {}
    for i in items:
        block_item[i["name"]] = i["id"]
    for iname, bname in NO_ITEM_ALIASES.items():
        block_item[bname] = item_ids[iname]
    tools = {k: load_tag(zf, f"mineable/{k}") for k in ("pickaxe", "axe", "shovel", "hoe")}
    needs = [(3, load_tag(zf, "needs_diamond_tool")), (2, load_tag(zf, "needs_iron_tool")),
             (1, load_tag(zf, "needs_stone_tool"))]

    prop_consts = {}
    prop_lines = []

    def prop_const(name, values):
        key = (name, tuple(values))
        if key not in prop_consts:
            cname = f"P{len(prop_consts)}"
            prop_consts[key] = cname
            vals = ", ".join(json.dumps(v) for v in values)
            prop_lines.append(f'const {cname}: Prop = Prop {{ name: "{name}", values: &[{vals}] }};')
        return prop_consts[key]

    rows = []
    for b in blocks:
        name = b["name"]
        hard = b["hardness"]
        if name in ("air", "cave_air", "void_air", "water", "lava"):
            hard = -1.0
        tool = "None"
        for k, tag in tools.items():
            if name in tag:
                tool = k.capitalize()
        level = 0
        for lv, tag in needs:
            if name in tag:
                level = lv
                break
        requires = bool(b.get("harvestTools"))
        item = block_item.get(name, 0)
        if name in ("water", "lava", "air", "cave_air", "void_air", "fire", "soul_fire"):
            item = 0
        props = [prop_const(s["name"], s.get("values") or ["true", "false"]) for s in b["states"]]
        try:
            table = json.loads(zf.read(f"data/minecraft/loot_table/blocks/{name}.json"))
            d_item, lo, hi = resolve_loot(table, item_ids)
        except KeyError:
            d_item, lo, hi = 0, 1, 1
        if name in TORCHES:
            placement = "Torch"
        elif item == 0:
            placement = "Never"
        elif any(s["name"] == "axis" for s in b["states"]):
            placement = "Axis"
        else:
            placement = "Normal"
        solid = b["boundingBox"] == "block"
        rows.append(
            f'    BlockDef {{ name: "{name}", min_state: {b["minStateId"]}, default_state: {b["defaultState"]}, '
            f'max_state: {b["maxStateId"]}, item: {item}, hardness: {hard:.2f}, tool: Tool::{tool}, '
            f'requires_tool: {str(requires).lower()}, min_level: {level}, drop_item: {d_item}, '
            f'drop_count: {lo}, drop_count_max: {hi}, solid: {str(solid).lower()}, '
            f'transparent: {str(b["transparent"]).lower()}, filter_light: {b["filterLight"]}, '
            f'emit_light: {b["emitLight"]}, '
            f'replaceable: {str(name in REPLACEABLE).lower()}, placement: Placement::{placement}, '
            f'props: &[{", ".join(props)}] }},')
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write("// @generated by tools/gen_blocks.py from minecraft-data pc/1.21.11 and the vanilla loot tables.\n")
        f.write("// Do not edit by hand.\n\n")
        f.write("\n".join(prop_lines) + "\n\n")
        f.write("pub static BLOCKS: &[BlockDef] = &[\n" + "\n".join(rows) + "\n];\n")


main()
