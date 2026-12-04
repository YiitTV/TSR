"""Bundle vanilla nether / end noise settings (+ their density functions) for include_str!.
Usage: python -I tools/gen_dim_worldgen_data.py <client.jar>
Writes crates/mc-server/src/worldgen/data/dim_noise.json:
  {"nether": <noise_settings>, "end": <noise_settings>, "density_function": {nether/*, end/*}}
Shared noises / density functions (shift_x, ...) come from overworld_noise.json at load time.
"""
import json, sys, zipfile, os
z = zipfile.ZipFile(sys.argv[1])
P = 'data/minecraft/worldgen/'
out = {'density_function': {}}
keys = ('noise', 'sea_level', 'default_block', 'default_fluid', 'aquifers_enabled', 'ore_veins_enabled', 'noise_router', 'surface_rule', 'legacy_random_source')
for dim in ('nether', 'end'):
    s = json.loads(z.read(P + 'noise_settings/%s.json' % dim))
    out[dim] = {k: s[k] for k in keys}
for n in z.namelist():
    if n.startswith(P + 'density_function/') and n.endswith('.json'):
        rel = n[len(P + 'density_function/'):-5]
        if rel.startswith(('end/', 'nether/')):
            out['density_function']['minecraft:' + rel] = json.loads(z.read(n))
dst = os.path.join(os.path.dirname(__file__), '..', 'crates', 'mc-server', 'src', 'worldgen', 'data')
os.makedirs(dst, exist_ok=True)
with open(os.path.join(dst, 'dim_noise.json'), 'w') as f:
    json.dump(out, f, separators=(',', ':'), sort_keys=True)
