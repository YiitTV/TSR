"""Generate the Update Tags payload for Minecraft 1.21.11 (protocol 774).

Inputs:
  1. The vanilla 1.21.11 client jar (it ships data/minecraft/tags/**).
  2. A folder with PrismarineJS minecraft-data files for pc/1.21.11:
     blocks.json, items.json, entities.json, loginPacket.json.

Output: crates/mc-protocol/src/data/tags_1_21_11.bin, the payload of the
configuration-phase Update Tags packet (registry -> tag -> network ids).

Usage:
  python -I tools/gen_tags.py <client.jar> <minecraft-data dir> <output.bin>
"""

import json
import sys
import zipfile
from pathlib import Path

PREFIX = "data/minecraft/tags/"

# Fluid network ids are fixed by registration order in vanilla.
FLUIDS = ["minecraft:empty", "minecraft:flowing_water", "minecraft:water",
          "minecraft:flowing_lava", "minecraft:lava"]

# Data-driven registries whose ids come from the order the server sends them
# in Registry Data (see crates/mc-protocol/src/registries.rs).
DYNAMIC = ["worldgen/biome", "damage_type", "enchantment", "banner_pattern",
           "timeline", "instrument", "dialog", "painting_variant"]


def varint(value):
    value &= 0xFFFFFFFF
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            out.append(byte | 0x80)
        else:
            out.append(byte)
            return bytes(out)


def string(text):
    raw = text.encode("utf-8")
    return varint(len(raw)) + raw


def main():
    jar, data_dir, output = sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3])
    ids = {
        "block": {f"minecraft:{b['name']}": b["id"] for b in json.load(open(data_dir / "blocks.json"))},
        "item": {f"minecraft:{i['name']}": i["id"] for i in json.load(open(data_dir / "items.json"))},
        "entity_type": {f"minecraft:{e['name']}": e["id"] for e in json.load(open(data_dir / "entities.json"))},
        "fluid": {name: index for index, name in enumerate(FLUIDS)},
    }
    codec = json.load(open(data_dir / "loginPacket.json"))["dimensionCodec"]
    for registry in DYNAMIC:
        entries = codec[f"minecraft:{registry}"]["entries"]
        ids[registry] = {entry["key"]: index for index, entry in enumerate(entries)}

    archive = zipfile.ZipFile(jar)
    raw = {}
    for name in archive.namelist():
        if not (name.startswith(PREFIX) and name.endswith(".json")):
            continue
        rest = name[len(PREFIX):-len(".json")]
        for registry in ids:
            if rest.startswith(registry + "/"):
                tag = "minecraft:" + rest[len(registry) + 1:]
                raw.setdefault(registry, {})[tag] = json.loads(archive.read(name))["values"]
                break

    payload = bytearray(varint(len(ids)))
    for registry, table in ids.items():
        tags = raw.get(registry, {})
        resolved = {}

        def resolve(tag, stack=()):
            if tag in resolved:
                return resolved[tag]
            if tag in stack:
                raise SystemExit(f"tag cycle in {registry}: {tag}")
            values = []
            for value in tags[tag]:
                required = True
                if isinstance(value, dict):
                    required = value.get("required", True)
                    value = value["id"]
                if value.startswith("#"):
                    inner = value[1:]
                    if inner not in tags:
                        if required:
                            raise SystemExit(f"missing tag {inner} in {registry}")
                        continue
                    values.extend(resolve(inner, stack + (tag,)))
                elif value in table:
                    values.append(table[value])
                elif required:
                    raise SystemExit(f"unknown {registry} entry {value} in {tag}")
            unique = list(dict.fromkeys(values))
            resolved[tag] = unique
            return unique

        payload += string("minecraft:" + registry)
        payload += varint(len(tags))
        for tag in sorted(tags):
            values = resolve(tag)
            payload += string(tag) + varint(len(values))
            for value in values:
                payload += varint(value)
        print(f"{registry}: {len(tags)} tags")

    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_bytes(payload)
    print(f"wrote {len(payload)} bytes to {output}")


if __name__ == "__main__":
    main()
