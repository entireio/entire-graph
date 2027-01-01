"""Compile synthetic cases only. Docker receives one temporary input directory read-only."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from samples import FILES

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
import rattle
from updates import environment, run


SOLC = """node <<'JS'
const fs = require("fs"), solc = require("solc");
const content = fs.readFileSync("Ledger.sol","utf8");
const config = {language:"Solidity",sources:{"Ledger.sol":{content}},
                settings:{outputSelection:{"*":{"":["ast"]}}}};
const compiled = JSON.parse(solc.compile(JSON.stringify(config)));
if ((compiled.errors || []).some(e => e.severity === "error")) throw Error(JSON.stringify(compiled.errors));
console.log(JSON.stringify(compiled.sources["Ledger.sol"].ast));
JS"""
APEX = """node <<'JS'
const fs = require('fs'), path = require('path');
const {Workspaces} = require('/opt/reference/node_modules/@apexdevtools/apex-ls');
const {ApexParserFactory, DotMethodCallContext, MethodDeclarationContext} = require('@apexdevtools/apex-parser');
const dir = "force-app/main/default/classes";
fs.writeFileSync("sfdx-project.json", JSON.stringify({
  packageDirectories:[{path:"force-app",default:true}], namespace:"",sourceApiVersion:"60.0"
}));
let methods=[], sites=[];
for (let file of fs.readdirSync(dir).filter(p=>p.endsWith('.cls'))) {
  const p = dir + "/" + file;
  fs.writeFileSync(p+"-meta.xml", '<ApexClass xmlns="http://soap.sforce.com/2006/04/metadata">'
        + '<apiVersion>60.0</apiVersion><status>Active</status></ApexClass>');
  const parser=ApexParserFactory.createParser(fs.readFileSync(p,'utf8'), true);
  const tree=parser.compilationUnit();
  const visit=(node,owner) => {
    if (node instanceof MethodDeclarationContext) {
      owner={path:p, name:node.id().getText(), line:node.start.line};
      methods.push(owner);
    }
    if (node instanceof DotMethodCallContext && owner) {
      sites.push({owner, access: node.parentCtx.getText(), call:node.getText()});
    }
    for (let child of node.children || []) visit(child,owner);
  };
  visit(tree,null);
}
const ws=Workspaces.get(process.cwd());
for (let site of sites) {
  const type=site.access.split('.')[0];
  site.files=ws.findType(type).filter(p=>p.endsWith(".cls")).map(p=>path.relative(process.cwd(),p));
}
console.log(JSON.stringify({methods,sites}));
JS"""
DOCKER = {
    "Scala": ("tools", "scalac Ledger.scala; javap -c -l -s Ledger"),
    "Zig": ("extras", "/opt/toolkit/bin/python -m ziglang build-obj probe.zig -femit-llvm-ir=probe.ll; cat probe.ll"),
    "Dart": ("dart", """dart --disable-analytics >/dev/null
dart compile kernel probe.dart >&2
dart --disable-dart-dev --print-flow-graph --print-flow-graph-filter=quote probe.dart 2>&1"""),
    "Blood": ("blood", """export PATH=/opt/blood:$PATH
blood new --lib ledger >/dev/null
mv lib.blood ledger
cd ledger
blood check >&2
for name in fee tax; do blood --json show --callers "$name"; done"""),
    "Solidity": ("reference", SOLC),
    "Apex": ("reference", APEX),
    "Pascal": ("tools", "fpc -Cn ledger.pas >&2; objdump -dr ledger.o"),
    "QML": ("extras", "QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software /usr/lib/qt5/bin/qmlscene Ledger.qml 2>&1"),
}


def compile_case(lang, repo, prefix, output):
    index = 0
    def invoke(args, data=None):
        nonlocal index
        result = subprocess.run(args, cwd=repo, input=data, capture_output=True, timeout=300)
        title = f"reference-{index}"
        index += 1
        (output / (title + ".out")).write_bytes(result.stdout)
        (output / (title + ".err")).write_bytes(result.stderr)
        if result.returncode:
            raise ValueError((result.stderr or result.stdout)[-500:].decode(errors="replace"))
    isolated = ["docker", "run", "--rm", "--network=none", "--pull=never"]
    if lang == "Rattle":
        invoke([*isolated, "-i", "--memory=7g", "--cpus=4", "--entrypoint=bash",
                prefix + ":rattle", "-c", rattle.FRONT_END, "probe", rattle.REVISION],
               FILES[lang]["main.rt"].encode())
    elif lang in DOCKER:
        suffix, command = DOCKER[lang]
        image = "dart:stable" if suffix == "dart" else prefix + ":" + suffix
        setup = "mkdir -p /tmp/work && cd /tmp/work && cp -R /input/. .\n"
        invoke([*isolated, "--cpus=2", "--entrypoint=sh", "-v", f"{repo}:/input:ro",
                "-e", "NODE_PATH=/opt/templates/node_modules", image, "-ec", setup + command])
    elif lang == "Swift":
        invoke(["swiftc", "-dump-ast", "Ledger.swift"])
    else:
        for source in FILES[lang]:
            invoke(["clang", "-S", "-emit-llvm", "-g", "-O0", "-Wno-objc-root-class", "-o", "-", source])


def collect(args, lang):
    out = args.out / lang
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp).resolve()
        repo = base / "probe"
        for path, source in FILES[lang].items():
            dest = repo / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(source)
        (out / "sources.json").write_text(json.dumps(FILES[lang], indent=2))
        if not args.snapshots_only:
            compile_case(lang, repo, args.image_prefix, out)
        env = environment(args.bin_dir / "standalone-graph", base)
        run(env, "git", "-C", repo, "init", "-q", "--template=", "--object-format=sha1")
        run(env, "git", "-C", repo, "add", "-f", ".")
        hashes = {}
        for key in ("old", "repeat", "next"):
            data = run(dict(env, ENTIRE_GRAPH_NEXT="all" if key == "next" else "off"),
                       args.bin_dir / "entire-graph", "snapshot", "--repo", repo, "--worktree",
                       "--format", "ndjson", "--workers", "1", "--profile", "full", "--no-cache")
            (out / (key + ".ndjson")).write_bytes(data)
            hashes[key] = hashlib.sha256(data).hexdigest()
        return {"language":lang,"hashes":hashes}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--image-prefix", required=True)
    parser.add_argument("--language", choices=FILES, action="append")
    parser.add_argument("--snapshots-only", action="store_true")
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve()
    failed = False
    for lang in args.language or FILES:
        try:
            row = collect(args, lang)
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            failed = True
            row = {"language":lang,"error":str(exc)}
        print(json.dumps(row), flush=True)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
