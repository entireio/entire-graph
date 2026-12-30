"""Index all nodes and relations in an ordered Rust snapshot without rewriting it."""
from array import array
import json
from pathlib import Path
import struct
import sys


def pack(snapshot, dest):
    if sys.byteorder != 'little' or array('I').itemsize != 4:
        raise ValueError('requires little-endian u32')
    ids, types = {}, {}
    wide = snapshot.stat().st_size >= 2**32
    node_hi, edge_hi = array('I'), array('I')
    nodes, edges = array('I'), array('I')

    # Some external endpoints are defined after their first reference.
    def intern(key):
        if key not in ids:
            ids[key] = len(nodes)
            nodes.append(0)
            if wide:
                node_hi.append(0)
        return ids[key]

    with snapshot.open('rb') as f:
        header = json.loads(next(f))
        offset = f.tell()
        stats = None
        for line in f:
            row = json.loads(line)
            kind = row['record_type']
            if kind in ('file', 'symbol', 'external'):
                pos = intern(row['id'])
                if nodes[pos] or (wide and node_hi[pos]):
                    raise ValueError('duplicate node ID at byte %d' % offset)
                nodes[pos] = offset & 0xffffffff
                if wide:
                    node_hi[pos] = offset >> 32
            elif kind == 'relation':
                tag = types.setdefault(row['type'], len(types))
                edges.extend((intern(row['from_id']), intern(row['to_id']), 1 << tag, offset & 0xffffffff))
                if wide:
                    edge_hi.append(offset >> 32)
            elif kind == 'summary':
                stats = row['stats']
            else:
                raise ValueError(kind)
            offset += len(line)
    if 0 in nodes and any(not low and not (wide and node_hi[i])
                          for i, low in enumerate(nodes)):
        raise ValueError('missing node records')
    if not stats or len(edges) != 4 * stats['relations'] or offset != snapshot.stat().st_size:
        raise ValueError('invalid counts or snapshot too large')
    with dest.open('wb') as out:
        out.write(struct.pack('<IIII', len(nodes), len(edges)//4, offset & 0xffffffff, len(types)))
        nodes.tofile(out)
        edges.tofile(out)
        if wide:
            out.write(struct.pack('<I', offset >> 32))
            node_hi.tofile(out)
            edge_hi.tofile(out)
    print(header['tree'], stats, types, 'external', len(nodes)-stats['files']-stats['symbols'])


if __name__ == '__main__':
    pack(Path(sys.argv[1]), Path(sys.argv[2]))
