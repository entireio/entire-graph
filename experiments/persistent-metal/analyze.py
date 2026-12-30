import csv,statistics,sys
from pathlib import Path
src=Path(sys.argv[1]).read_text().splitlines()
assert src[-1]=='verified'
print(src[0])
rows=list(csv.DictReader(src[1:-1]))
assert len(rows)==224
print('mode,files,bytes,tiles,CPU p50,Metal p50,device p50,CPU p95,Metal p95')
for mode in ('upload','resident','edit','batch','undo_edit','undo_batch'):
 entries=[r for r in rows if r['mode']==mode and int(r['trial'])]
 assert len(entries)==31
 def stat(field,n=15):
  return sorted(float(row[field+'_ms']) for row in entries)[n]
 c,g=stat('cpu'),stat('metal')
 r=entries[0]
 print(mode,r['dirty'],r['bytes'],r['tiles'],*(round(v,6) for v in (c,g,stat('device'),stat('cpu',29),stat('metal',29))))
 if mode=='upload':cost=g-c
 if mode=='resident' and g<c:print('rescan crossover',cost/(c-g))
