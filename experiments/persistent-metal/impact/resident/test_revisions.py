"""Compare three generations of real project directories to cold CPU snapshots."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess as sp
import tempfile
from time import perf_counter

from test_primary import git

# Keep file paths from the original project, with a dependency changing
# between the first and second versions of the tree.
CASES = [
    ('angular', 'packages/core/src', 'application/application_ref.ts',
     b"import '../version';\n", b'\nexport function graphVersionLabel() { return "core"; }\n'),
    ('kubernetes', 'pkg/kubelet', 'kubelet.go', b'',
     b'\nfunc graphKubeletLabel() string { return "kubelet" }\n'),
    ('linux', 'kernel', 'fork.c', b'#include <linux/bitmap.h>\n',
     b'\nint graph_task_label(void) { return 42; }\n'),
]


def digest(path):
    with path.open('rb') as src:
        return hashlib.file_digest(src, 'sha256').hexdigest()


def run(args, name, subdir, target, prefix, suffix):
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder)
        repo = base / name
        src = args.repos / name
        repo.mkdir()
        git(repo, 'init', '-q')
        tree = sp.check_output(['git', '-C', src, 'rev-parse', 'HEAD^{tree}']).strip().decode()
        listing = sp.check_output(['git', '-C', src, 'ls-tree', '-r', '-z', tree, subdir])
        # Read only regular blobs. Never check out links or run archive hooks.
        batch = []
        for row in listing.split(b'\0'):
            if not row:
                continue
            meta, path = row.split(b'\t', 1)
            mode, kind, oid = meta.split()
            if mode not in (b'100644', b'100755') or kind != b'blob':
                continue
            path = Path(os.fsdecode(path))
            if path.is_absolute() or '..' in path.parts:
                raise ValueError('invalid Git path')
            batch.append((oid, repo / path))
        with tempfile.TemporaryFile() as ids:
            ids.write(b''.join(oid+b'\n' for oid, _ in batch))
            ids.seek(0)
            with sp.Popen(['git','-C',src,'cat-file','--batch'],
                          stdin=ids, stdout=sp.PIPE) as proc:
                for oid, path in batch:
                    actual, kind, size = proc.stdout.readline().split()
                    assert actual == oid and kind == b'blob'
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(proc.stdout.read(int(size)))
                    assert proc.stdout.read(1) == b'\n'
                assert proc.wait() == 0
        git(repo, 'add', '-f', '.')
        git(repo, 'commit', '-qm', 'base')
        path = repo / subdir / target
        env = dict(os.environ, ENTIRE_GRAPH_NEXT='all', ENTIRE_GRAPH_GPU_TRACE='1')
        for step in ('base', 'edited', 'reopened'):
            if step == 'edited':
                path.write_bytes(prefix + path.read_bytes() + suffix)
                git(repo, 'commit', '-qam', 'add a declaration')
            if step != 'reopened':
                raw, idx = base / (step+'.jsonl'), base / (step+'.idx')
                with raw.open('wb') as out, sp.Popen(
                        [args.reference, '--profile', 'full', repo], stdout=sp.PIPE,
                        stderr=sp.DEVNULL, env=dict(env, ENTIRE_GRAPH_GPU='cpu')) as cpu:
                    sp.run([args.pack, idx], stdin=cpu.stdout, stdout=out, check=True)
                    assert cpu.wait() == 0
                expected = [digest(raw), digest(idx)]
                with raw.open('rb') as f:
                    flows = sum(b'"type":"DATA_FLOWS"' in row for row in f)
                assert flows, 'fixture is missing delayed flows'
                data = idx.read_bytes()
                nodes, edges = struct.unpack_from('<II', data)
                incoming, outgoing = set(), set()
                for i in range(edges):
                    left, right = struct.unpack_from('<II', data, 16 + nodes*4 + i*16)
                    incoming.add(right)
                    outgoing.add(left)
                count = len(incoming & outgoing)
            dest = base / (step+'-live')
            start = perf_counter()
            graph = sp.run([args.graph,'--live',dest,'full',repo],
                           env=dict(env, ENTIRE_GRAPH_GPU='metal',
                                    ENTIRE_GRAPH_RESIDENT_CACHE=str(base/'cache')),
                           input=b'count 0 1\n4294967295 1 1\nquit\n', capture_output=True)
            seconds = perf_counter() - start
            trace = graph.stderr.decode()
            assert graph.returncode == 0 and graph.stdout.startswith(b'ready metal '), trace
            assert graph.stdout.splitlines()[1] == f'ok 0 {count}'.encode()
            assert [digest(dest/'graph.ndjson'), digest(dest/'graph.idx')] == expected, (name,step,trace)
            match = re.search(r'graph-reuse declarations=(\d+) resolutions=(\d+)', trace)
            assert match, trace
            decls, replay = map(int, match.groups())
            if step != 'base':
                assert decls > 0
            if step == 'reopened':
                assert replay > 0
            print(json.dumps(dict(repo=name, source_tree=tree, directory=subdir, files=len(batch),
                                  step=step, flows=flows, declarations_reused=decls, resolutions_reused=replay,
                                  seconds=round(seconds,4), snapshot_match=True, index_match=True)), flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for label in ('repos','reference','graph','pack'):
        p.add_argument('--'+label, type=lambda path: Path(path).resolve(), required=True)
    p.add_argument('--names', nargs='+', default=[case[0] for case in CASES])
    args = p.parse_args()
    for case in CASES:
        if case[0] in args.names:
            run(args, *case)


if __name__ == '__main__':
    main()
