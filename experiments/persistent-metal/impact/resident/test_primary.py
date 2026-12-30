"""Differential test for the live engine, persistent file facts and edits.

Run on a Metal device with the release companion built with
ENTIRE_GRAPH_EMBED_SESSION=1. Uses private, disposable Git repositories.
"""
import argparse
import os
from pathlib import Path
import re
import struct
import subprocess as sp
import tempfile

HERE = Path(__file__).resolve().parent


def git(repo, *args):
    sp.run(['git', '-C', repo, '-c', 'user.name=Fixture',
            '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgSign=false',
            '-c', 'core.hooksPath=/dev/null', *args], check=True)


def control(args, repo, profile, directory):
    env = dict(os.environ, ENTIRE_GRAPH_NEXT='all', ENTIRE_GRAPH_GPU='cpu')
    raw = sp.check_output([args.reference, '--profile', profile, repo], env=env)
    idx = directory / 'reference.idx'
    assert sp.check_output([args.pack, idx], input=raw) == raw
    assert b'E_PARSE_ERROR' in raw
    return raw, idx.read_bytes()


def requests(n):
    # Exercise every vertex and both directions, then a duplicate mutation,
    # a stale read and a reversal. Compare the replies including multiplicity.
    lines = ['count 0 1', '4294967295 1 1']
    for node in range(n):
        for direction in ('in', 'out'):
            lines.append(f'neighbors 0 {node} {direction} 4294967295')
    lines.extend(['apply 0 2', '0 1 1 1', '0 1 1 1', 'neighbors 1 0 out 1',
                  'neighbors 0 0 out 1', 'apply 1 1', '0 1 1 -2',
                  'neighbors 2 0 out 1', 'quit'])
    return ('\n'.join(lines)+'\n').encode()


def check(args, repo, root, profile, phase):
    stage = root / f'{profile}-{phase}'
    stage.mkdir()
    raw, index = control(args, repo, profile, stage)
    n, m = struct.unpack_from('<II', index)
    expected = None
    for mode in ('cpu', 'auto', 'metal'):
        cache = root / f'cache-{profile}-{mode}'
        dest = stage / mode
        if phase == 'damaged':
            file, = cache.glob('*.frames')
            file.write_bytes(file.read_bytes()[:77])
        env = dict(os.environ, ENTIRE_GRAPH_NEXT='all', ENTIRE_GRAPH_GPU=mode,
                   ENTIRE_GRAPH_GPU_TRACE='1', ENTIRE_GRAPH_RESIDENT_CACHE=str(cache),
                   GRAPH_BINARY=str(args.graph), GRAPH_KEEP_KEYS='0')
        proc = sp.run(['bash', HERE/'project.sh', 'live', repo, dest, profile],
                      env=env, input=requests(n), stdout=sp.PIPE, stderr=sp.PIPE)
        trace = proc.stderr.decode()
        assert not proc.returncode, trace
        assert (dest/'ready').exists()
        actual = (dest/'graph.ndjson').read_bytes()
        if actual != raw:
            import difflib
            diff = list(difflib.unified_diff(raw.decode().splitlines(), actual.decode().splitlines(), n=0))
            raise AssertionError((stage, mode, trace, diff[:12]))
        assert (dest/'graph.idx').read_bytes() == index, (stage, mode, trace)
        head, answers = proc.stdout.split(b'\n', 1)
        backend = 'metal' if mode == 'metal' else 'cpu'
        assert head.decode() == f'ready {backend} {n} {m}', (head, trace)
        assert answers.count(b'error') == 1 and b'error rejected 1\n' in answers
        assert b'ok 2\n' in answers
        if expected is None:
            expected = answers
        assert expected == answers
        if mode == 'metal':
            assert f'graph-live resident_edges={m}\n' in trace, trace
        hits = re.search(r'graph-reuse declarations=(\d+) resolutions=(\d+)', trace)
        assert hits, trace
        if phase in ('cold', 'damaged'):
            assert hits.groups() == ('0','0')
        elif phase=='edited':
            # Changing an exported binding plus satisfying a missing name
            # can invalidate the entire workspace resolution surface.
            assert 0 < int(hits[1]) < 9, trace
        else:
            assert int(hits[1]) > 0 and int(hits[2]) > 0, trace
        print(profile, phase, mode, n, m, *hits.groups(), 'matched')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ['graph','reference','pack']:
        p.add_argument('--'+name, type=lambda path: Path(path).resolve(), required=True)
    args = p.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        repo = root / 'source'
        repo.mkdir()
        git(repo, 'init', '-q')
        for name, body in {
            'api.go': 'package api\nfunc Fetch(v Token) Token {return v}\n',
            'use.go': 'package api\nfunc use(){ missing() }\n',
            'data.go': 'package api\ntype Token struct { ID int }\n',
            'src.ts': "export type ID = string;\nexport const a = '<tag>&';\n",
            'client.ts': "import {a} from './src';\nexport function get(){ return a; }\n",
            'defs.h': '#ifndef H\n#define H\n#define LEVEL 2\n#endif\n',
            'code.c': '#include "defs.h"\nint status(void) { return LEVEL; }\n',
            'bad.c': 'int broken( {\n',
            'bad.go': 'package api\nfunc )invalid {\n',
            '稳定.rs': 'pub fn foo() {}\n',
            'stable.py': 'def unchanged():\n    return 3\n',
        }.items():
            (repo / name).write_text(body)
        git(repo, 'add', '.')
        git(repo, 'commit', '-qm', 'base')
        for phase in ('cold','warm','body','edited','damaged'):
            if phase == 'body':
                (repo/'stable.py').write_text('def unchanged():\n    return 7\n')
                git(repo, 'commit', '-qam', 'change a body without modifying the public declaration')
            if phase == 'edited':
                (repo/'data.go').write_text('package api\ntype Token struct { ID string }\nfunc missing() {}\n')
                (repo/'src.ts').write_text('export const b = 3;\n')
                git(repo, 'commit', '-qam', 'change provider and resolve negative lookup')
            for profile in ('fast', 'full'):
                check(args, repo, root, profile, phase)


if __name__ == '__main__':
    main()
