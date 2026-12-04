"""Bundle vanilla overworld noise worldgen JSON into one file for include_str!.
Usage: python -I tools/gen_worldgen_data.py <client.jar>
Writes crates/mc-server/src/worldgen/data/overworld_noise.json (density functions, noises, router and the surface rule)
"""
import json, sys, zipfile, os
jar = sys.argv[1]
z = zipfile.ZipFile(jar)
P = 'data/minecraft/worldgen/'
out = {'density_function': {}, 'noise': {}}
for n in z.namelist():
    if n.startswith(P + 'density_function/') and n.endswith('.json'):
        rel = n[len(P + 'density_function/'):-5]
        if rel.startswith(('end/', 'nether/', 'overworld_amplified/', 'overworld_large_biomes/')):
            continue
        out['density_function']['minecraft:' + rel] = json.loads(z.read(n))
    elif n.startswith(P + 'noise/') and n.endswith('.json'):
        out['noise']['minecraft:' + n[len(P + 'noise/'):-5]] = json.loads(z.read(n))
s = json.loads(z.read(P + 'noise_settings/overworld.json'))
out['noise_settings'] = {k: s[k] for k in ('noise', 'sea_level', 'default_block', 'default_fluid', 'aquifers_enabled', 'ore_veins_enabled', 'noise_router', 'surface_rule')}
dst = os.path.join(os.path.dirname(__file__), '..', 'crates', 'mc-server', 'src', 'worldgen', 'data')
os.makedirs(dst, exist_ok=True)
with open(os.path.join(dst, 'overworld_noise.json'), 'w') as f:
    json.dump(out, f, separators=(',', ':'), sort_keys=True)
