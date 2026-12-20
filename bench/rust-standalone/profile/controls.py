"""Generate disposable production Go overlays for one snapshot per process.

These are diagnostic variants of the production provider, with process-local
caches for a single invocation. Never reuse their state across snapshots.
"""
import argparse
import json
from pathlib import Path
import subprocess


def sub(source, old, new):
    if source.count(old) != 1:
        raise RuntimeError(f"{source.count(old)} matches for {old}")
    return source.replace(old, new)


cli = argparse.ArgumentParser(description=__doc__)
cli.add_argument("out", type=Path)
cli.add_argument("--overlay", type=Path)
for switch in ("retain", "constants", "routes", "imports", "exports", "counts", "no-build"):
    cli.add_argument("--" + switch, action="store_true")
args = cli.parse_args()
out = args.out.resolve()
out.mkdir(parents=True, exist_ok=True)
overlay = json.loads(args.overlay.read_text()) if args.overlay else {"Replace": {}}
replacements = overlay["Replace"]
provider = Path("internal/sem/provider.go").resolve()
s = Path(replacements.get(str(provider), provider)).read_text()

if args.exports:
    # One process handles one snapshot. Keep the recursive traversal, depth and
    # cycle handling unchanged. Only the direct edges are indexed.
    start = s.index('func javascriptNamedReexportModulesForName(')
    end = s.index('func stripJSLineComments(',start)
    star = s[s.index('func javascriptStarReexportModules(',start):end]
    s = s[:start]+r'''
type directExports struct {
 named map[string][]string
 star []string
}
var directExportCache sync.Map

func directExportIndex(content string) *directExports {
 if v,ok:=directExportCache.Load(content); ok {return v.(*directExports)}
 d:=&directExports{named:make(map[string][]string),star:scanDirectStars(content)}
 for _,m:=range jsNamedReexportPattern.FindAllStringSubmatch(content,-1) {
  if len(m)!=3 {continue}
  for _,item:= range strings.Split(stripJSLineComments(m[1]),",") {
   imported,local:=javascriptImportNames(item)
   for _,name:=range []string{imported,local}{
    d.named[name]=append(d.named[name],m[2])
   }
  }
 }
 for k,v:=range d.named {d.named[k]=uniqueStrings(v)}
 v,_:=directExportCache.LoadOrStore(content,d)
 return v.(*directExports)
}
func javascriptNamedReexportModulesForName(content,name string) []string{return directExportIndex(content).named[name]}
func javascriptStarReexportModules(content string) []string{return directExportIndex(content).star}
''' +star.replace('javascriptStarReexportModules','scanDirectStars') + s[end:]
if args.counts or args.retain:
    code = """
    originalRead:=sc.read
    var cache sync.Map
    var statMu sync.Mutex
    hits, physical, size := 0,0,0
    sc.read=func(path string)(string,bool){
        if v,ok:=cache.Load(path);ok{
            statMu.Lock(); hits++; statMu.Unlock()
            return v.(string),true
        }
        v,ok:=originalRead(path)
        if ok {
            cache.Store(path,v)
            statMu.Lock(); physical++; size+=len(v); statMu.Unlock()
        }
        return v,ok
    }
    defer func(){println("Go source cache hits, successful reads, bytes:",hits,physical,size)}()
"""
    if not args.retain:
        code = code.replace("cache.Store(path,v)","")
    if not args.counts:
        for statement in (
            "var statMu sync.Mutex", "hits, physical, size := 0,0,0",
            "statMu.Lock(); hits++; statMu.Unlock()",
            "statMu.Lock(); physical++; size+=len(v); statMu.Unlock()",
        ):
            code = code.replace(statement, "")
        code = code.split("defer func()")[0]
    s = sub(s,'fileProgressEvery := len(sc.paths) / 100',code+'fileProgressEvery := len(sc.paths) / 100')
if args.constants:
    start = s.index('func staticJSStringConstants(content string)')
    end = s.index('\n}',start)+2
    s = s[:start]+"""func staticJSStringConstants(content string) map[string]string {
    return staticStringConstants(content)
}
var snapshotConstants sync.Map
func staticStringConstants(content string) map[string]string {
    if v,ok:=snapshotConstants.Load(content);ok{return v.(map[string]string)}
    c:=scanSnapshotConstants(content)
    stored,_:=snapshotConstants.LoadOrStore(content,c)
    return stored.(map[string]string)
}
""" + s[end:].replace('func staticStringConstants(content string)','func scanSnapshotConstants(content string)')
if args.routes:
    from route_control import routes
    s = routes(s)
if args.imports:
    from import_control import imports
    s = imports(s)
    # Resolve static constants lazily when an import expression needs them.
    for name in ['importedJavaScriptNames','importedJavaScriptBindings']:
        begin = s.index('func '+name+'(')
        end = s.index('\n}',begin)
        fn = s[begin:end]
        fn = sub(fn,'constants := staticJSStringConstants(content)','')
        anchor = 'for _, match := range importedJavaScriptNamesRequireNamedExpr.'
        fn = sub(fn,anchor,'constants := staticJSStringConstants(content)\n\t'+anchor)
        s = s[:begin]+fn+s[end:]
    s = sub(s,'constants := staticJSStringConstants(content)\n\tfor _, expr := range scanJSDynamicImportExpressions(content) {',
    """expressions := scanJSDynamicImportExpressions(content)
    if len(expressions)==0 { return sortedKeys(seen) }
    constants := staticJSStringConstants(content)
    for _,expr:=range expressions {""")
output = out / provider.name
output.write_text(s)
replacements[str(provider)] = str(output)
dest = out / "overlay.json"
dest.write_text(json.dumps(overlay, indent=2))
if not args.no_build:
    subprocess.run(["go", "build", "-buildvcs=false", f"-overlay={dest}",
                    "-o", out / "run", "bench/rust-production/snapshot.go"], check=True)
