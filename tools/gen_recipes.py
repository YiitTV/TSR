"""Generate crates/mc-server/src/recipes_data.rs from the vanilla 1.21.11 jar.

Usage:
  python -I tools/gen_recipes.py <client.jar> <minecraft-data dir> <output.rs>

Reads data/minecraft/recipe/*.json (shaped, shapeless, smelting, blasting,
smoking, campfire_cooking, stonecutting) and expands tag ingredients through
data/minecraft/tags/item/**. Recipes of other types and recipes whose result
carries data components are skipped (counts printed to stderr).
"""
import json
import sys
import zipfile
from pathlib import Path

NONE = 0xFFFF

# Vanilla fuel burn times (ticks). Tags are expanded; items by name.
FUEL_TAGS = [
    ("planks", 300), ("logs_that_burn", 300), ("wooden_slabs", 150),
    ("wooden_stairs", 300), ("wooden_fences", 300), ("fence_gates", 300),
    ("wooden_doors", 200), ("wooden_trapdoors", 300), ("wooden_buttons", 100),
    ("wooden_pressure_plates", 300), ("saplings", 100), ("wool", 100),
    ("wool_carpets", 67), ("signs", 200), ("hanging_signs", 800),
    ("banners", 300), ("boats", 1200), ("chest_boats", 1200),
]
FUEL_ITEMS = {
    "lava_bucket": 20000, "coal_block": 16000, "dried_kelp_block": 4001,
    "blaze_rod": 2400, "coal": 1600, "charcoal": 1600, "stick": 100,
    "bowl": 100, "bamboo": 50, "scaffolding": 50, "dead_bush": 100,
    "bamboo_mosaic": 300, "bamboo_mosaic_slab": 150, "bamboo_mosaic_stairs": 300,
    "bookshelf": 300, "chiseled_bookshelf": 300, "barrel": 300, "chest": 300,
    "trapped_chest": 300, "crafting_table": 300, "jukebox": 300, "note_block": 300,
    "loom": 300, "composter": 300, "daylight_detector": 300, "lectern": 300,
    "cartography_table": 300, "fletching_table": 300, "smithing_table": 300,
    "bow": 300, "crossbow": 300, "fishing_rod": 300, "ladder": 300,
    "shield": 300, "mangrove_roots": 300, "wooden_sword": 200,
    "wooden_pickaxe": 200, "wooden_axe": 200, "wooden_shovel": 200,
    "wooden_hoe": 200,
}
FUEL_EXCLUDE_TAG = "non_flammable_wood"


def main():
    jar, data_dir, out = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    ids = {f"minecraft:{i['name']}": i["id"] for i in json.load(open(data_dir / "items.json"))}
    z = zipfile.ZipFile(jar)
    tag_raw = {}
    pre = "data/minecraft/tags/item/"
    for n in z.namelist():
        if n.startswith(pre) and n.endswith(".json"):
            tag_raw["minecraft:" + n[len(pre):-5]] = json.loads(z.read(n))["values"]

    def tag_items(name):
        res = []
        for v in tag_raw.get(name, []):
            v = v["id"] if isinstance(v, dict) else v
            if v.startswith("#"):
                res += tag_items(v[1:])
            elif v in ids:
                res.append(ids[v])
        return sorted(set(res))

    ing_table, ing_index = [], {}

    def ingredient(spec):
        if isinstance(spec, str):
            spec = [spec]
        out_ids = set()
        for s in spec:
            if s.startswith("#"):
                out_ids.update(tag_items(s[1:]))
            else:
                if s not in ids:
                    raise KeyError(s)
                out_ids.add(ids[s])
        key = tuple(sorted(out_ids))
        if not key:
            raise KeyError("empty ingredient")
        if key not in ing_index:
            ing_index[key] = len(ing_table)
            ing_table.append(key)
        return ing_index[key]

    skipped = {}
    shaped, shapeless, cooking, cut = [], [], [], []
    kinds = {"minecraft:smelting": 0, "minecraft:blasting": 1,
             "minecraft:smoking": 2, "minecraft:campfire_cooking": 3}
    pre = "data/minecraft/recipe/"
    for n in sorted(z.namelist()):
        if not (n.startswith(pre) and n.endswith(".json")):
            continue
        r = json.loads(z.read(n))
        t = r["type"]
        try:
            res = r.get("result")
            if isinstance(res, dict) and res.get("components"):
                raise KeyError("components")
            if t == "minecraft:crafting_shaped":
                pat = r["pattern"]
                w, h = max(len(p) for p in pat), len(pat)
                cells = []
                for row in pat:
                    for c in row.ljust(w):
                        cells.append(NONE if c == " " else ingredient(r["key"][c]))
                shaped.append((w, h, cells, ids[res["id"]], res.get("count", 1)))
            elif t == "minecraft:crafting_shapeless":
                shapeless.append(([ingredient(i) for i in r["ingredients"]],
                                  ids[res["id"]], res.get("count", 1)))
            elif t in kinds:
                cooking.append((kinds[t], ingredient(r["ingredient"]), ids[res["id"]],
                                res.get("count", 1), r.get("experience", 0.0),
                                r.get("cookingtime", 200)))
            elif t == "minecraft:stonecutting":
                cut.append((ingredient(r["ingredient"]), ids[res["id"]], res.get("count", 1)))
            else:
                raise KeyError(t)
        except KeyError as e:
            skipped[str(e)] = skipped.get(str(e), 0) + 1

    fuel = {}
    for tag, ticks in FUEL_TAGS:
        for i in tag_items("minecraft:" + tag):
            fuel[i] = ticks
    for name, ticks in FUEL_ITEMS.items():
        if "minecraft:" + name in ids:
            fuel[ids["minecraft:" + name]] = ticks
    for i in tag_items("minecraft:" + FUEL_EXCLUDE_TAG):
        fuel.pop(i, None)

    L = ["// @generated by tools/gen_recipes.py from the vanilla 1.21.11 client jar. Do not edit.",
         "", "/// Distinct ingredient item-id sets (tags expanded).",
         "pub static INGREDIENTS: &[&[u16]] = &["]
    for k in ing_table:
        L.append("    &[" + ",".join(map(str, k)) + "],")
    L += ["];", "",
          "/// (width, height, cells row-major (0xFFFF = empty, else ingredient index), result id, count)",
          "pub static SHAPED: &[(u8, u8, &[u16], u16, u8)] = &["]
    for w, h, c, i, n in shaped:
        L.append(f"    ({w},{h},&[{','.join(map(str, c))}],{i},{n}),")
    L += ["];", "", "/// (ingredient indices, result id, count)",
          "pub static SHAPELESS: &[(&[u16], u16, u8)] = &["]
    for ings, i, n in shapeless:
        L.append(f"    (&[{','.join(map(str, ings))}],{i},{n}),")
    L += ["];", "",
          "/// (kind 0 smelting/1 blasting/2 smoking/3 campfire, ingredient index, result id, count, experience, ticks)",
          "pub static COOKING: &[(u8, u16, u16, u8, f32, u16)] = &["]
    for k, g, i, n, e, t in cooking:
        L.append(f"    ({k},{g},{i},{n},{float(e)!r},{t}),")
    L += ["];", "", "/// (ingredient index, result id, count)",
          "pub static STONECUTTING: &[(u16, u16, u8)] = &["]
    for g, i, n in cut:
        L.append(f"    ({g},{i},{n}),")
    L += ["];", "", "/// (item id, burn ticks), sorted by item id.",
          "pub static FUEL: &[(u16, u32)] = &["]
    for i in sorted(fuel):
        L.append(f"    ({i},{fuel[i]}),")
    L.append("];")
    out.write_text("\n".join(L) + "\n", encoding="utf-8")
    print(f"shaped={len(shaped)} shapeless={len(shapeless)} cooking={len(cooking)} "
          f"stonecutting={len(cut)} fuel={len(fuel)} ingredient_sets={len(ing_table)}", file=sys.stderr)
    print("skipped:", skipped, file=sys.stderr)


main()
