"""Summarize the persistent reachability runs in Markdown."""
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median
import sys


def summarize(path):
    lines = path.read_text().splitlines()
    assert lines[-1] == 'verified'
    groups = defaultdict(list)
    for row in csv.DictReader(lines[1:-1]):
        key = row['distribution'], int(row['roots']), int(row['hops'])
        groups[key].append(row)
    assert len(groups) == 18
    print(f"## {path.stem.title()}\n\n`{lines[0]}`\n")
    print('| Roots | Files | Hops | Pairs | BFS | Frontier | Packed | Split CPU | Hybrid | GPU roots | Metal | Device | Metal vs best CPU |')
    print('|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|')
    for (kind,n,hops), group in groups.items():
        assert [int(r['trial']) for r in group] == list(range(12))
        def mid(k):
            return median(float(r[k]) for r in group[1:])
        bfs, frontier, packed, split, hybrid, metal, device = (mid(k+'_ms') for k in
            ('bfs','frontier','packed','split','hybrid','metal','device'))
        print(f"| {kind} | {n} | {hops} | {mid('reached_pairs'):,.0f} | {bfs:.4f} | {frontier:.4f} | {packed:.4f} | {split:.4f} | {hybrid:.4f} | {mid('gpu_roots'):.0f} | {metal:.4f} | {device:.4f} | {min(bfs,frontier,packed,split)/metal:.2f}× |")
    print()


if __name__ == '__main__':
    print('# Median time per batch in milliseconds\n')
    for run in sys.argv[1:]:
        summarize(Path(run))
