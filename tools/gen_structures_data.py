"""Bundle vanilla structure data (structure sets, jigsaw pools, processor lists, NBT templates).
Usage: python -I tools/gen_structures_data.py <client.jar>
Writes crates/mc-server/src/worldgen/structures_data/{structures.json,templates.pack}
templates.pack: u32 count, then per entry u16 name_len, name, u32 len, gzip NBT bytes (unchanged from the jar).
Zombie village variants are kept (they are weighted elements of the village pools). Feature pool elements
are dropped, except `sculk_patch_ancient_city` which is kept by name.
Also bundled: ancient_city, trail_ruins, trial_chambers, bastion_remnant, the ruined_portal family, block tags
used by processors (`block_tags`), and every pool reachable from the jigsaw blocks of the bundled templates.
"""
import json, sys, zipfile, os, struct, gzip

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
               'mineshaft', 'mineshaft_mesa', 'igloo', 'shipwreck', 'shipwreck_beached', 'desert_pyramid', 'jungle_pyramid', 'swamp_hut',
               'ancient_city', 'trail_ruins', 'trial_chambers', 'bastion_remnant', 'ruined_portal', 'ruined_portal_desert',
               'ruined_portal_jungle', 'ruined_portal_swamp', 'ruined_portal_mountain', 'ruined_portal_ocean', 'ruined_portal_nether']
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
PREFIXES = ('village/', 'pillager_outpost/', 'ancient_city/', 'trail_ruins/', 'trial_chambers/', 'bastion/')
def want_pool(name):
    return name.startswith(PREFIXES)
block_tags = {}
def block_tag(name):
    if name in block_tags: return
    j = load('data/minecraft/tags/block/' + name + '.json')
    out = []
    for v in j['values']:
        v = v['id'] if isinstance(v, dict) else v
        if v.startswith('#'):
            block_tag(strip(v[1:])); out += block_tags[strip(v[1:])]
        else: out.append(strip(v))
    block_tags[name] = sorted(set(out))
def scan_tags(o):
    if isinstance(o, dict):
        if 'tag' in o and isinstance(o['tag'], str): block_tag(strip(o['tag'].lstrip('#')))
        if o.get('processor_type') == 'minecraft:protected_blocks': block_tag(strip(o['value'].lstrip('#')))
        for v in o.values(): scan_tags(v)
    elif isinstance(o, list):
        for v in o: scan_tags(v)
def proc_ref(p):
    if isinstance(p, str):
        n = strip(p)
        if n not in procs:
            procs[n] = load(W + 'processor_list/' + n + '.json')
            scan_tags(procs[n])
        return n
    scan_tags(p)
    return p
def fix_element(e):
    t = strip(e['element_type'])
    if t in ('single_pool_element', 'legacy_single_pool_element'):
        loc = strip(e['location'])
        templates.add(loc)
        return {'type': t, 'location': loc, 'processors': proc_ref(e['processors']), 'projection': e['projection']}
    if t == 'list_pool_element':
        els = [fix_element(x) for x in e['elements']]
        els = [x for x in els if x]
        return {'type': t, 'elements': els, 'projection': e['projection']} if els else None
    if t == 'feature_pool_element' and strip(e['feature']) == 'sculk_patch_ancient_city':
        return {'type': t, 'feature': strip(e['feature']), 'projection': e['projection']}
    return {'type': 'empty_pool_element'}
def add_pool(name):
    name = strip(name)
    if name in pools or name == 'empty': return
    path = W + 'template_pool/' + name + '.json'
    if path not in names: return
    j = load(path)
    els = []
    pools[name] = None
    for e in j['elements']:
        fe = fix_element(e['element'])
        if fe: els.append({'weight': e['weight'], 'element': fe})
    pools[name] = {'fallback': strip(j.get('fallback', 'minecraft:empty')), 'elements': els}
    add_pool(pools[name]['fallback'])
for n in sorted(names):
    if n.startswith(W + 'template_pool/') and n.endswith('.json'):
        name = n[len(W + 'template_pool/'):-5]
        if want_pool(name): add_pool(name)
for s_ in structures.values():
    sp = s_.get('start_pool')
    if sp: add_pool(sp)
pools['empty'] = {'fallback': 'empty', 'elements': []}

# single-template structures
for n in names:
    for pre in ('data/minecraft/structure/igloo/', 'data/minecraft/structure/shipwreck/'):
        if n.startswith(pre) and n.endswith('.nbt'):
            templates.add(n[len('data/minecraft/structure/'):-4])

# ruined portal templates
for n in names:
    if n.startswith('data/minecraft/structure/ruined_portal/') and n.endswith('.nbt'):
        templates.add(n[len('data/minecraft/structure/'):-4])
# any pool referenced by a jigsaw block of a bundled template must exist
def nbt_strings(b):
    # cheap scan: find 'pool' string tags inside the decompressed NBT (TAG_String named "pool")
    out = set()
    key = b'\x08\x00\x04pool'
    i = 0
    while True:
        i = b.find(key, i)
        if i < 0: break
        i += len(key)
        ln = struct.unpack_from('>H', b, i)[0]
        out.add(b[i + 2:i + 2 + ln].decode('utf8', 'replace'))
    return out
changed = True
while changed:
    changed = False
    for t in sorted(templates):
        if 'data/minecraft/structure/' + t + '.nbt' not in names: continue
        for pn in nbt_strings(gzip.decompress(z.read('data/minecraft/structure/' + t + '.nbt'))):
            pn = strip(pn)
            if pn not in pools and pn != 'empty' and W + 'template_pool/' + pn + '.json' in names:
                add_pool(pn); changed = True
    # templates of newly added pools
    for p in list(pools.values()):
        def walk(e):
            if e.get('type') in ('single_pool_element', 'legacy_single_pool_element'):
                if e['location'] not in templates: templates.add(e['location'])
            for x in e.get('elements', []): walk(x)
        for e in p['elements']: walk(e['element'])
pools['empty'] = {'fallback': 'empty', 'elements': []}
biome_names = sorted({b for s in structures.values() for b in s['biomes']})
out = {'structure_sets': sets, 'structures': structures, 'pools': pools, 'processors': procs, 'block_tags': block_tags}
dst = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'crates', 'mc-server', 'src', 'worldgen', 'structures_data')
os.makedirs(dst, exist_ok=True)
with open(os.path.join(dst, 'structures.json'), 'w') as f:
    json.dump(out, f, separators=(',', ':'), sort_keys=True)
with open(os.path.join(dst, 'templates.pack'), 'wb') as f:
    missing = [t for t in templates if 'data/minecraft/structure/' + t + '.nbt' not in names]
    if missing: print('missing templates (referenced by pools, absent in jar):', sorted(missing))
    ts = sorted(t for t in templates if 'data/minecraft/structure/' + t + '.nbt' in names)
    f.write(struct.pack('>I', len(ts)))
    for t in ts:
        data = z.read('data/minecraft/structure/' + t + '.nbt')
        nb = t.encode()
        f.write(struct.pack('>H', len(nb)) + nb + struct.pack('>I', len(data)) + data)
print(len(pools), 'pools', len(procs), 'processors', len(templates), 'templates')
