"""Print timings for changing root subsets over a fixed reachability cache."""
from pathlib import Path
from statistics import median
import csv
import sys

print('# Queries against cached reachability\n')
for arg in sys.argv[1:]:
    path = Path(arg)
    lines = path.read_text().splitlines()
    assert lines[-1] == 'verified'
    print(f'## {path.stem.title()}\n\n`{lines[0]}`\n')
    for line in path.with_suffix('.init').read_text().splitlines():
        print(f'`{line}`\n')
    print('| Hops | Roots | CPU lists, 1 | CPU lists, 4 | CPU bits, 4 | Metal | Device | Metal vs best CPU |')
    print('|---:|---:|---:|---:|---:|---:|---:|---:|')
    rows = list(csv.DictReader(lines[1:-1]))
    for depth in [2, 8]:
        for batch in [1, 32, 512, 2048]:
            group = [r for r in rows if int(r['roots']) == batch and int(r['hops']) == depth]
            assert [int(r['trial']) for r in group] == list(range(22))
            times = [median(float(r[k]) for r in group[1:]) for k in
                     ('lists1_ms', 'lists4_ms', 'bits4_ms', 'metal_ms', 'device_ms')]
            speedup = min(times[:3]) / times[3]
            print(f'| {depth} | {batch} | ' + ' | '.join(f'{t:.4f}' for t in times) + f' | {speedup:.2f}× |')
    print()
