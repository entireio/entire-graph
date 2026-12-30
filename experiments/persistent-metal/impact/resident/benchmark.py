"""Mac benchmark from a committed tree through first answer. No network."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import statistics
import subprocess as sp
import tempfile
from time import perf_counter

HERE = Path(__file__).resolve().parent


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as f:
        for chunk in iter(lambda: f.read(1 << 20), b''):
            h.update(chunk)
    return h.hexdigest()


def timed(prefix, tool, args, **kwargs):
    return sp.Popen(['/usr/bin/time', '-l', '-o', str(prefix) + '.' + tool, *args],
                    **kwargs)


def rss(prefix, tool):
    text = Path(str(prefix) + '.' + tool).read_text()
    return int(re.search(r'(\d+)\s+maximum resident set size', text)[1])


def answer(proc, command):
    proc.stdin.write((command + '\n').encode())
    proc.stdin.flush()
    line = proc.stdout.readline()
    if not line.startswith(b'ok 0 '):
        raise RuntimeError((command, line[:100]))
    return line


def sample(args, prefix, repo, profile, mode):
    raw = prefix.with_suffix('.ndjson')
    idx = prefix.with_suffix('.idx')
    trace = prefix.with_suffix('.log')
    env = dict(os.environ, ENTIRE_GRAPH_NEXT='all', ENTIRE_GRAPH_GPU=mode,
               ENTIRE_GRAPH_GPU_TRACE='1')
    with trace.open('wb') as log:
        start = perf_counter()
        if args.live:
            raw = prefix / 'graph.ndjson'
            idx = prefix / 'graph.idx'
            tool = 'rust'
            command = [args.graph, '--live', prefix, profile, repo]
        else:
            with raw.open('xb') as dst:
                if args.direct:
                    with timed(prefix, 'rust', [args.graph, '--resident', idx, profile, repo],
                               env=env, stdout=dst, stderr=log) as graph:
                        if graph.wait():
                            raise RuntimeError(trace.read_text()[-1000:])
                else:
                    with timed(prefix, 'rust', [args.graph, '--profile', profile, repo],
                               env=env, stdout=sp.PIPE, stderr=log) as graph:
                        with timed(prefix, 'pack', [args.pack, idx], env=env, stdin=graph.stdout,
                                   stdout=dst, stderr=log) as pack:
                            graph.stdout.close()
                            if pack.wait() or graph.wait():
                                raise RuntimeError(trace.read_text()[-1000:])
            indexed = perf_counter()
            tool, command = 'session', [args.session, idx]
        with timed(prefix, tool, command, cwd=HERE, env=env,
                   stdin=sp.PIPE, stdout=sp.PIPE, stderr=log) as proc:
            try:
                ready = proc.stdout.readline().decode().split()
                if len(ready) != 4 or ready[0] != 'ready':
                    raise RuntimeError((ready, trace.read_text()[-500:]))
                loaded = perf_counter()
                first = answer(proc, 'count 0 1\n4294967295 1 1')
                elapsed = perf_counter() - start
                responses = hashlib.sha256(first)
                latencies = []
                # Vary node and direction to avoid a repeated identical query.
                for i in range(101):
                    node = i * 104729 % int(ready[2])
                    direction = 'in' if i % 2 else 'out'
                    t = perf_counter()
                    row = answer(proc, f'neighbors 0 {node} {direction} 4294967295')
                    latencies.append((perf_counter() - t) * 1000)
                    responses.update(row)
            finally:
                proc.stdin.close()
            if proc.wait():
                raise RuntimeError(trace.read_text()[-1000:])
    with raw.open('rb') as f:
        tree = json.loads(f.readline())['tree']
    text = trace.read_text()
    counters = {k: int(v) for k, v in re.findall(r'(extraction|consumed|resolution)=(\d+)', text)}
    stages = {k: float(v) for k, v in re.findall(r'graph-stage (\w+) ([.0-9]+)', text)}
    frontend = {}
    for line in text.splitlines():
        if line.startswith('graph-frontend '):
            values = dict(re.findall(r'(\w+)=(\w+)', line))
            lang = ('C', 'C++', 'Go', 'JavaScript', 'TypeScript')[int(values.pop('lang')) - 1]
            if values.pop('failed') != 'false':
                raise RuntimeError('Metal parser failed, measurements would include failure fallback')
            frontend[lang] = {k: int(v) for k, v in values.items()}
    if args.live:
        match = re.search(r'graph-live resident_edges=(\d+)', text)
        counters['resident_edges'] = int(match[1]) if match else 0
        if mode == 'metal' and counters['resident_edges'] != int(ready[3]):
            raise RuntimeError('GPU did not retain the complete edge projection')
    if args.direct or args.live:
        projection = re.search(r'graph-ordinals gpu=(\d+) edges=(\d+) nodes=(\d+)', text)
        if not projection or [int(projection[3]), int(projection[2])] != list(map(int, ready[2:4])):
            raise RuntimeError('incomplete numeric projection')
        counters['ordinals'] = int(projection[1])
        if mode == 'metal' and not counters['ordinals']:
            raise RuntimeError('no ordinals resolved on device')
    for line in text.splitlines():
        if line.startswith(('graph-bind ', 'graph-reuse ')):
            counters.update({k: int(v) for k, v in re.findall(r'(\w+)=(\d+)', line)})
    tools = ['rust']
    if not args.live:
        tools.append('session')
        if not args.direct:
            tools.append('pack')
    return dict(repo=repo.name, profile=profile, tree=tree, mode=mode,
                session=ready[1], nodes=int(ready[2]), edges=int(ready[3]),
                to_first_s=round(elapsed, 4), snapshot_pack_s=None if args.live else round(indexed-start, 4),
                load_ms=None if args.live else round((loaded-indexed)*1000, 3),
                neighbors_p50_ms=round(statistics.median(latencies), 4),
                neighbors_p95_ms=round(sorted(latencies)[95], 4),
                rss_bytes={tool: rss(prefix, tool) for tool in tools},
                stages_s=stages, work=counters, frontend=frontend, snapshot=digest(raw), index=digest(idx),
                answers=responses.hexdigest())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ('graph', 'pack', 'session', 'repos', 'output'):
        p.add_argument('--'+name, type=lambda v: Path(v).resolve(), required=True)
    p.add_argument('--profile', choices=('fast','full'), required=True)
    p.add_argument('--names', nargs='+', default=['angular','kubernetes','linux'])
    p.add_argument('--modes', nargs='+', choices=('cpu','metal','auto'), default=['cpu','metal'])
    p.add_argument('--reference', type=Path, help='directory of CPU results from an earlier run')
    p.add_argument('--require-parser', action='store_true',
                   help='require at least one native declaration file in every forced Metal run')
    route = p.add_mutually_exclusive_group()
    route.add_argument('--direct', action='store_true',
                   help='project typed records during indexing without the NDJSON packer')
    route.add_argument('--live', action='store_true',
                   help='retain packed device edges through the first query in one process')
    args = p.parse_args()
    os.umask(0o077)
    args.output.mkdir(parents=True, exist_ok=True)
    for i, name in enumerate(args.names):
        repo = args.repos/name
        expected = sp.check_output(['git','-C',repo,'rev-parse','HEAD^{tree}'],text=True).strip()
        with tempfile.TemporaryDirectory(dir=args.output) as tmp:
            baseline = None
            if args.reference:
                reference = args.reference / f'{name}-{args.profile}-cpu.json'
                baseline = json.loads(reference.read_text())
                if baseline['mode'] != 'cpu' or baseline['tree'] != expected:
                    raise RuntimeError('expected CPU reference for identical input tree')
            for mode in args.modes[::1 if i%2 == 0 else -1]:
                prefix = Path(tmp)/mode
                result = sample(args, prefix, repo, args.profile, mode)
                print(json.dumps(result), flush=True)
                if result['tree'] != expected or (result['session'] != mode and mode != 'auto'):
                    raise RuntimeError('unexpected revision or unavailable backend')
                if mode == 'metal' and not sum(result['work'].values()):
                    raise RuntimeError('no Metal work in companion')
                if mode == 'metal' and args.require_parser and not any(
                        x['accepted'] for x in result['frontend'].values()):
                    raise RuntimeError('no files accepted by the Metal frontend')
                output = args.output/f'{name}-{args.profile}-{mode}.json'
                output.write_text(json.dumps(result,indent=2)+'\n')
                prefix.with_suffix('.log').replace(output.with_suffix('.log'))
                if baseline is None:
                    baseline = result
                for key in ('snapshot','index','answers'):
                    if result[key] != baseline[key]:
                        failed = args.output/f'mismatch-{name}-{args.profile}'
                        Path(tmp).rename(failed)
                        raise RuntimeError(f'{key} differs, retained inputs under {failed}')


if __name__ == '__main__':
    main()
