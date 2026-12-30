from pathlib import Path
import json,struct,hashlib,subprocess
here=Path(__file__).resolve().parent
data=here.parents[1]/'.local-comparison'/'cpu'/'measure'
pin=json.loads((data/'pin.json').read_bytes())
git=['git','-C',str(data/'entire-web')]
skip={i['path'] for i in json.load((data/'all-edit.json').open())['files_not_reused'] if i['reason']=='E_MINIFIED'}
blobs={p.decode():meta.split()[-1] for meta,p in (l.split(b'\t',1) for l in subprocess.check_output(git+['ls-tree','-rz',pin['commit']]).split(b'\0') if l)}
p=subprocess.Popen(git+['cat-file','--batch'],stdin=subprocess.PIPE,stdout=subprocess.PIPE)
edit=pin['edit']
count=hits=total=0
changed=None
with open('slab','wb') as out,open('offsets','wb') as directory:
 for l in (data/'all-base.ndjson').open():
  if not l.startswith('{"record_type":"file"'):continue
  f=json.loads(l)
  if f['language'] not in ['TypeScript','JavaScript'] or f['path'] in skip:continue
  p.stdin.write(blobs[f['path']]+b'\n');p.stdin.flush()
  size=int(p.stdout.readline().split()[-1]);b=p.stdout.read(size)
  assert p.stdout.read(1)==b'\n' and len(b)==f['bytes'] and hashlib.sha256(b).hexdigest()==f['blob']
  if f['path']==edit['path']:
   changed=count
   b2=subprocess.check_output(git+['show',edit['commit']+':'+edit['path']])
   assert b2==b+b'\n' and hashlib.sha256(b2).hexdigest()==edit['edited_sha']
  directory.write(struct.pack('<II',out.tell(),len(b)))
  out.write(b+bytes((-size)%4+8))
  total+=len(b);count+=1;hits+=any(x in b for x in (b'fetch',b'express',b'axios'))
p.stdin.close();assert p.wait()==0
print(count,total,hits,changed,out.name)
assert (count,total,hits)==(4461,38290892,1170) and changed!=None
Path('edit').write_text(str(changed))
