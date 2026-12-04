"""Bundle vanilla structure data (structure sets, jigsaw pools, processor lists, NBT templates).
Usage: python -I tools/gen_structures_data.py <client.jar>
Writes crates/mc-server/src/worldgen/structures_data/{structures.json,templates.pack}
templates.pack: u32 count, then per entry u16 name_len, name, u32 len, gzip NBT bytes (unchanged from the jar).
Zombie village variants and feature pool elements are dropped.
"""
import json, sys, zipfile, os, struct

z = zipfile.ZipFile(sys.argv[1])
names = set(z.namelist())
W = 'data/minecraft/worldgen/'
def load(path): return json.loads(z.read(path))
def strip(n): return n[len('minecraft:'):] if n.startswith('minecraft:') else n

# ---- biome tags (flattened)
def tag(name, seen=None):
    out = []
    j = load('data/minecraft/tags/worldgen/biome/' + name + '.json')
    for v in j['values']:
        v = v['id'] if isinstance(v, dict) else v
        if v.startswith('#'): out += tag(strip(v[1:]))
        else: out.append(strip(v))
    return sorted(set(out))
def biome_ref(v):
    if isinstance(v, list): return sorted(set(strip(x) for x in v))
    if v.startswith('#'): return tag(strip(v[1:]))
    return [strip(v)]

KEEP_STRUCT = ['village_plains', 'village_desert', 'village_savanna', 'village_snowy', 'village_taiga', 'pillager_outpost',
               'mineshaft', 'mineshaft_mesa', 'igloo', 'shipwreck', 'shipwreck_beached', 'desert_pyramid', 'jungle_pyramid', 'swamp_hut']
structures = {}
for s in KEEP_STRUCT:
    j = load(W + 'structure/' + s + '.json')
    j['biomes'] = biome_ref(j['biomes'])
    j.pop('spawn_overrides', None)
    structures[s] = j

sets = {}
for n in sorted(x for x in names if x.startswith(W + 'structure_set/')):
    j = load(n)
    members = [strip(e['structure']) for e in j['structures']]
    if not any(m in structures for m in members): continue
    sets[strip(n[len(W + 'structure_set/'):-5])] = {
        'placement': j['placement'],
        'structures': [{'structure': strip(e['structure']), 'weight': e['weight']} for e in j['structures'] if strip(e['structure']) in structures]}
for s in sets.values():
    p = s['placement']
    if 'preferred_biomes' in p: p.pop('preferred_biomes')
    ez = p.get('exclusion_zone')
    if ez: ez['other_set'] = strip(ez['other_set'])

# ---- pools
pools = {}
templates = set()
procs = {}
def want_pool(name):
    return name.startswith(('village/', 'pillager_outpost/')) and '/zombie/' not in name
def proc_ref(p):
    if isinstance(p, str):
        n = strip(p)
        if n not in procs:
            procs[n] = load(W + 'processor_list/' + n + '.json')
        return n
    return p
def fix_element(e):
    t = strip(e['element_type'])
    if t in ('single_pool_element', 'legacy_single_pool_element'):
        loc = strip(e['location'])
        if '/zombie/' in loc: return None
        templates.add(loc)
        return {'type': t, 'location': loc, 'processors': proc_ref(e['processors']), 'projection': e['projection']}
    if t == 'list_pool_element':
        els = [fix_element(x) for x in e['elements']]
        els = [x for x in els if x]
        return {'type': t, 'elements': els, 'projection': e['projection']} if els else None
    return {'type': 'empty_pool_element'}
for n in sorted(names):
    if n.startswith(W + 'template_pool/') and n.endswith('.json'):
        name = n[len(W + 'template_pool/'):-5]
        if not want_pool(name): continue
        j = load(n)
        els = []
        for e in j['elements']:
            fe = fix_element(e['element'])
            if fe: els.append({'weight': e['weight'], 'element': fe})
        pools[name] = {'fallback': strip(j.get('fallback', 'minecraft:empty')), 'elements': els}
pools['empty'] = {'fallback': 'empty', 'elements': []}

# single-template structures
for n in names:
    for pre in ('data/minecraft/structure/igloo/', 'data/minecraft/structure/shipwreck/'):
        if n.startswith(pre) and n.endswith('.nbt'):
            templates.add(n[len('data/minecraft/structure/'):-4])

biome_names = sorted({b for s in structures.values() for b in s['biomes']})
out = {'structure_sets': sets, 'structures': structures, 'pools': pools, 'processors': procs}
dst = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'crates', 'mc-server', 'src', 'worldgen', 'structures_data')
os.makedirs(dst, exist_ok=True)
with open(os.path.join(dst, 'structures.json'), 'w') as f:
    json.dump(out, f, separators=(',', ':'), sort_keys=True)
with open(os.path.join(dst, 'templates.pack'), 'wb') as f:
    ts = sorted(templates)
    f.write(struct.pack('>I', len(ts)))
    for t in ts:
        data = z.read('data/minecraft/structure/' + t + '.nbt')
        nb = t.encode()
        f.write(struct.pack('>H', len(nb)) + nb + struct.pack('>I', len(data)) + data)
print(len(pools), 'pools', len(procs), 'processors', len(templates), 'templates')
