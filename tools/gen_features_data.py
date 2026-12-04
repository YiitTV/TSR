"""Bundle vanilla placed/configured features, carvers, biome feature lists and block tags.
Usage: python -I tools/gen_features_data.py <client.jar>
Writes crates/mc-server/src/worldgen/data/features.json (include_str! by worldgen/features/data.rs).
Keys have no `minecraft:` prefix; block tags are resolved to flat block-name lists.
"""
import json, os, sys, zipfile

jar = sys.argv[1]
z = zipfile.ZipFile(jar)
P = 'data/minecraft/worldgen/'
T = 'data/minecraft/tags/'


def strip(s):
    return s[len('minecraft:'):] if isinstance(s, str) and s.startswith('minecraft:') else s


def collect(sub):
    out = {}
    for n in z.namelist():
        if n.startswith(P + sub + '/') and n.endswith('.json'):
            out[n[len(P + sub + '/'):-5]] = json.loads(z.read(n))
    return out


out = {'placed': collect('placed_feature'), 'configured': collect('configured_feature'),
       'carvers': collect('configured_carver'), 'biomes': {}, 'block_tags': {}}
for name, b in collect('biome').items():
    out['biomes'][name] = {
        'features': [[strip(f) for f in step] for step in b['features']],
        'carvers': [strip(c) for c in b['carvers']] if isinstance(b['carvers'], list) else [strip(b['carvers'])],
        'temperature': b['temperature'],
        'has_precipitation': b['has_precipitation'],
        'temperature_modifier': b.get('temperature_modifier', 'none'),
    }

raw = {}
for n in z.namelist():
    if n.startswith(T + 'block/') and n.endswith('.json'):
        raw[n[len(T + 'block/'):-5]] = json.loads(z.read(n))['values']


def resolve(name, seen=()):
    if name in seen:
        return []
    res = []
    for v in raw.get(name, []):
        if isinstance(v, dict):
            v = v['id']
        if v.startswith('#'):
            res += resolve(strip(v[1:]), seen + (name,))
        else:
            res.append(strip(v))
    return sorted(set(res))


for name in raw:
    out['block_tags'][name] = resolve(name)

dst = os.path.join(os.path.dirname(__file__), '..', 'crates', 'mc-server', 'src', 'worldgen', 'data')
os.makedirs(dst, exist_ok=True)
with open(os.path.join(dst, 'features.json'), 'w') as f:
    json.dump(out, f, separators=(',', ':'), sort_keys=True)
print('ok', os.path.getsize(os.path.join(dst, 'features.json')))
