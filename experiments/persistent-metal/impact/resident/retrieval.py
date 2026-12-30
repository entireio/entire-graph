"""Compare 1,001 distinct neighbor requests against a prebuilt numeric index."""
import hashlib
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
from time import perf_counter


def trial(session, idx, mode):
    begin = perf_counter()
    with subprocess.Popen([session,idx], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                           stderr=subprocess.PIPE,
                           cwd=Path(__file__).resolve().parent,
                           env=dict(os.environ,ENTIRE_GRAPH_GPU=mode,ENTIRE_GRAPH_GPU_TRACE='1')) as p:
        try:
            ready = p.stdout.readline().split()
            started = perf_counter()
            if len(ready) != 4 or ready[0] != b'ready':
                raise RuntimeError(f'session startup failed {ready}')
            count = int(ready[2])
            times = []
            answers = hashlib.sha256()
            for i in range(1001):
                v = (104729*i+17) % count
                direction = 'in' if i%2 else 'out'
                command = f'neighbors 0 {v} {direction} 4294967295\n'.encode()
                t = perf_counter()
                p.stdin.write(command)
                p.stdin.flush()
                answer = p.stdout.readline()
                times.append((perf_counter()-t)*1e3)
                if not answer.startswith(b'ok 0 '):
                    raise RuntimeError('neighbor request rejected')
                answers.update(answer)
        finally:
            p.stdin.close()
        log = p.stderr.read()
        if p.wait():
            raise RuntimeError(log)
    found = re.search(rb'short_rows_bytes=(\d+)',log)
    return dict(repo=idx.stem, mode=mode, backend=ready[1].decode(),
                open_ms=round(1e3*(started-begin),3),
                p50_ms=round(statistics.median(times),4),
                p95_ms=round(sorted(times)[950],4),
                host_directory=int(found[1]) if found else 0,
                answers=answers.hexdigest())


if __name__=='__main__':
    session = Path(sys.argv[1]).resolve()
    for idx in map(Path,sys.argv[2:]):
        expected = None
        for mode in ('cpu','metal','auto'):
            row=trial(session,idx.resolve(),mode)
            print(json.dumps(row),flush=True)
            if expected is None:
                expected=row['answers']
            if expected!=row['answers'] or (mode!='auto' and row['backend']!=mode):
                raise RuntimeError('unexpected backend or answers')
