"""Build a file dependency CSR from an ordered Rust NDJSON snapshot."""
from collections import Counter
import hashlib
import json
from pathlib import Path
import struct
import sys
from array import array

# Limit the experiment to explicit internal dependencies in this profile.
KINDS = {'IMPORTS', 'CALLS', 'CONSTRUCTS', 'EXTENDS', 'IMPLEMENTS', 'USES_TYPE',
         'PARAM_TYPE', 'RETURNS_TYPE', 'READS_FIELD', 'WRITES_FIELD'}


def build(snapshot, output):
    if sys.byteorder != 'little' or array('I').itemsize != 4:
        raise RuntimeError('requires little-endian u32 arrays')
    owner, paths, edges, stats = {}, {}, [], None
    kinds = Counter()
    digest = hashlib.sha256()
    with snapshot.open('rb') as stream:
        head = json.loads(next(stream))
        for line in stream:
            digest.update(line)
            row = json.loads(line)
            kind = row['record_type']
            if kind == 'file':
                owner[row['id']] = paths[row['path']] = len(paths)
                edges.append(set())
            elif kind == 'symbol':
                owner[row['id']] = paths[row['file_path']]
            elif kind == 'relation' and row['type'] in KINDS:
                a, b = owner.get(row['from_id']), owner.get(row['to_id'])
                if a is None or b is None or a == b:
                    continue
                kinds[row['type']] += 1
                edges[a].add(b)
            elif kind == 'summary':
                stats = row['stats']
    assert stats and len(paths) == len(edges) == stats['files']
    offsets, targets = array('I', [0]), array('I')
    for neighbors in edges:
        targets.extend(sorted(neighbors))
        offsets.append(len(targets))
    assert len(targets) > 0
    with output.open('wb') as f:
        f.write(struct.pack('<II', len(paths), len(targets)))
        offsets.tofile(f)
        targets.tofile(f)
    print(json.dumps(dict(tree=head['tree'], profile=head['profile'], stats=stats,
                          kinds=kinds, unique_arcs=len(targets),
                          body_sha256=digest.hexdigest(),
                          graph_sha256=hashlib.sha256(output.read_bytes()).hexdigest()), sort_keys=True))


if __name__ == '__main__':
    build(Path(sys.argv[1]), Path(sys.argv[2]))
