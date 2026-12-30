#!/bin/bash
# Reproduce on a Mac with a Metal device. No downloads or graph builds.
set -euo pipefail
umask 077
cd "$(dirname "$0")"
out=$(mktemp -d "${TMPDIR:-/tmp}/graph-metal.XXXXXXXX")
echo "Recording measurements under $out"
mkdir "$out"/{wide,serial,cached}
for p in reach select; do
  xcrun clang++ -std=c++17 -O3 -march=native -fobjc-arc -fblocks -framework Foundation -framework Metal "$p.mm" -o "$out/$p"
done
for n in angular kubernetes linux; do
  python3 -B - "$n" "$out" <<'PY'
from pathlib import Path
import gzip, hashlib, json, sys
name, dest = sys.argv[1], Path(sys.argv[2])
base = Path('fixtures') / name
g = gzip.decompress(base.with_suffix('.csr.gz').read_bytes())
assert hashlib.sha256(g).hexdigest() == json.loads(base.with_suffix('.json').read_text())['graph_sha256']
(dest / (name + '.csr')).write_bytes(g)
change = json.loads(base.with_suffix('.changes.json').read_text())
assert len(change['roots']) == change['mapped']
(dest / (name + '.roots')).write_text(' '.join(map(str, change['roots'])) + '\n')
PY
  "$out/reach" "$out/$n.csr" "$out/$n.roots" 64 > "$out/wide/$n.csv"
  "$out/reach" "$out/$n.csr" "$out/$n.roots" 4294967295 > "$out/serial/$n.csv"
  "$out/select" "$out/$n.csr" > "$out/cached/$n.cache" 2>"$out/cached/$n.init"
done
for variant in wide serial; do
  python3 -B report.py "$out/$variant/"{angular,kubernetes,linux}.csv > "$out/$variant/summary.md"
done
python3 -B cached_report.py "$out/cached/"{angular,kubernetes,linux}.cache > "$out/cached/summary.md"
echo "Verified all runs under $out"
