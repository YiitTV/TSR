"""Bundle NBT templates of legacy code-built structures (ocean ruins, woodland mansion).
Usage: python -I tools/gen_legacy_structures_data.py <client.jar>
Writes crates/mc-server/src/worldgen/structures_data/legacy.pack (same format as templates.pack).
"""
import sys, zipfile, struct
z = zipfile.ZipFile(sys.argv[1])
P = 'data/minecraft/structure/'
names = sorted(n for n in z.namelist() if n.endswith('.nbt') and n.startswith((P + 'underwater_ruin/', P + 'woodland_mansion/')))
out = struct.pack('>I', len(names))
for n in names:
    nm = n[len(P):-4].encode()
    b = z.read(n)
    out += struct.pack('>H', len(nm)) + nm + struct.pack('>I', len(b)) + b
open('crates/mc-server/src/worldgen/structures_data/legacy.pack', 'wb').write(out)
print(len(names), len(out))
