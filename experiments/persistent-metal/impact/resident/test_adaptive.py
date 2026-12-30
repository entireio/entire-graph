"""Exercise singletons, duplicates and transitions across the auto threshold."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


def check(session, path):
    # All 32 relation kinds, isolated nodes, one-way links, loops and
    # duplicate rows. Leave one unused high-degree row to select Metal.
    with path.open('wb') as f:
        f.write(struct.pack('<4I', 132, 1000008, 0, 32))
        f.write(bytes(132 * 4))
        for a, b, mask in [(0,1,1), (63,64,2), (64,65,1<<31), (127,127,4),
                           (128,129,8), (128,129,8), (1,63,4), (1,2,1)]:
            f.write(struct.pack('<4I', a, b, mask, 0))
        pad = struct.pack('<4I', 131, 131, 4, 0) * 10000
        for _ in range(100):
            f.write(pad)
    requests = []
    for i, sign in enumerate((1, -1, 0)):
        for v in (0,1,2,63,64,65,127,128,129,130):
            for direction in ['in','out']:
                for mask in [0,1,2,4,8,1<<31,0xffffffff]:
                    requests.append(f'neighbors {i} {v} {direction} {mask}')
        if sign:
            requests.extend([f'apply {i} 4', f'0 1 1 {-sign}', f'2 64 2 {sign}',
                             f'127 127 4 {sign}', f'128 129 8 {-sign}',
                             f'neighbors {i} 0 out 1'])
    requests.extend(['count 2 2','4294967295 1 1','0 0 0','quit'])
    results = []
    for mode in ('cpu','auto'):
        p = subprocess.run([session, path], text=True, input='\n'.join(requests)+'\n',
                           capture_output=True, check=True,
                           env=dict(os.environ, ENTIRE_GRAPH_GPU=mode,
                                    ENTIRE_GRAPH_GPU_TRACE='1'))
        lines = p.stdout.splitlines()
        if mode=='auto':
            assert lines[0].startswith('ready metal ') and 'short_rows_bytes=' in p.stderr
        results.append(lines[1:])
    assert results[0] == results[1] and len(results[0]) == 425
    print('425 CPU and hybrid responses agree')


if __name__=='__main__':
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp)/'adaptive.idx')
