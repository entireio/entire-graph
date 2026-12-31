"""Check embedded script, renderer, compiler and type resolution in a local tools image."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

if __package__:
    from .check import check, environment
else:
    from check import check, environment

SCRIPT = """export function east() { return 1; }
export function west() { return 2; }
export function pickup() { return east(); }
export function deliver() { return west(); }
"""
CLASSES = "force-app/main/default/classes"
SOURCES = {
    "Vue": {"Courier.vue": f"<template><p/></template>\n<script>\n{SCRIPT}</script>\n"},
    "Astro": {"Courier.astro": f"---\n{SCRIPT}---\n<p/>\n"},
    "Svelte": {"Courier.svelte": f"<script module>\n{SCRIPT}</script>\n<p/>\n"},
    "EJS": {"Courier.ejs": """<%
function east() { return east.name; }
function west() { return west.name; }
function pickup() { return east(); }
function deliver() { return west(); }
%>
<%= pickup.name %> <%= pickup() %>
<%= deliver.name %> <%= deliver() %>
"""},
    "Blade": {"views/home.blade.php": "@include('east')\n@include('west')\n",
              "views/east.blade.php": "1\n", "views/west.blade.php": "2\n"},
    "Liquid": {"templates/home.liquid": "{% render 'east' %}\n{% render 'west' %}\n",
               "snippets/east.liquid": "1\n", "snippets/west.liquid": "2\n"},
    "Solidity": {"Courier.sol": """contract Courier {
    function east() internal pure returns (uint) { return 1; }
    function west() internal pure returns (uint) { return 2; }
    function pickup() public pure returns (uint) { return east(); }
    function deliver() public pure returns (uint) { return west(); }
}
"""},
    "Apex": {f"{CLASSES}/{name}.cls": f"public class {name} {{}}\n"
             for name in ("Courier", "Delivery")},
    "ClojureScript": {"courier.cljs": """(ns fleet.courier)
(defn east [] 1)
(defn west [] 2)
(defn pickup [] (east))
(defn deliver [] (west))
"""},
}

REFS = {
    "Vue": "Vue SFC compiler and TypeScript signatures",
    "Astro": "Astro TSX conversion and TypeScript signatures",
    "Svelte": "Svelte server compiler and TypeScript signatures",
    "EJS": "EJS rendered function identities",
    "Blade": "Illuminate View compiled include paths",
    "Liquid": "Ruby Liquid render paths",
    "Solidity": "solc referencedDeclaration",
    "Apex": "Apex LS workspace type paths",
    "ClojureScript": "ClojureScript emitted JavaScript call targets",
}

NODE = r"""
const fs = require("fs");
const path = require("path");
const language = process.argv[1];
const name = process.argv[2];
const src = fs.readFileSync("/input/" + name, "utf8");

function signatures(code) {
    const ts = require("/opt/reference/node_modules/typescript");
    const opts = {jsx: ts.JsxEmit.Preserve, noLib: true, noResolve: true, types: []};
    fs.writeFileSync("/tmp/Probe.tsx", code);
    const program = ts.createProgram(["/tmp/Probe.tsx"], opts);
    const file = program.getSourceFile("/tmp/Probe.tsx");
    const checker = program.getTypeChecker();
    const edges = [];
    for (const f of file.statements) {
        if (!ts.isFunctionDeclaration(f) || !["pickup","deliver"].includes(f.name?.text)) continue;
        function walk(node) {
            if (ts.isCallExpression(node)) {
                const target = checker.getResolvedSignature(node).getDeclaration();
                if (target.getSourceFile() !== file) throw Error("nonlocal target");
                edges.push([f.name.text, target.name.text]);
            }
            ts.forEachChild(node, walk);
        }
        walk(f.body);
    }
    return edges;
}

function solidity() {
    const request = {language:"Solidity", sources:{[name]:{content:src}},
        settings:{outputSelection:{"*":{"":["ast"]}}}};
    const out = JSON.parse(require("solc").compile(JSON.stringify(request)));
    for (const diagnostic of out.errors || [])
        if (diagnostic.severity === "error") throw Error(diagnostic.formattedMessage);
    const methods = out.sources[name].ast.nodes.find(x => x.nodeType === "ContractDefinition").nodes;
    const edges = [];
    for (const f of methods) {
        for (const stmt of f.body.statements) {
            if (stmt.expression.nodeType !== "FunctionCall") continue;
            const id = stmt.expression.expression.referencedDeclaration;
            edges.push([f.name, methods.find(x => x.id === id).name]);
        }
    }
    return edges;
}

function apex() {
    const {Workspaces} = require("/opt/reference/node_modules/@apexdevtools/apex-ls");
    const {ApexParserFactory} = require("@apexdevtools/apex-parser");
    const dir = path.dirname(name);
    fs.mkdirSync("/tmp/sfdx/" + dir, {recursive:true});
    fs.writeFileSync("/tmp/sfdx/sfdx-project.json", JSON.stringify({
        packageDirectories:[{path:"force-app",default:true}], namespace:"",sourceApiVersion:"60.0"
    }));
    const types = [];
    for (const file of fs.readdirSync("/input/" + dir)) {
        const text = fs.readFileSync("/input/" + dir + "/" + file, "utf8");
        const parser = ApexParserFactory.createParser(text, true);
        types.push(parser.compilationUnit().typeDeclaration().classDeclaration().id().getText());
        const copy = "/tmp/sfdx/" + dir + "/" + file;
        fs.writeFileSync(copy, text);
        fs.writeFileSync(copy+"-meta.xml", '<ApexClass xmlns="http://soap.sforce.com/2006/04/metadata">'
            + '<apiVersion>60.0</apiVersion><status>Active</status></ApexClass>');
    }
    const workspace = Workspaces.get("/tmp/sfdx");
    return types.flatMap(type => workspace.findType(type).filter(p => p.endsWith(".cls"))
        .map(p => [path.relative("/tmp/sfdx", p), type]));
}

async function inspect() {
    switch (language) {
        case "Vue": {
            const vue = require("@vue/compiler-sfc");
            const parsed = vue.parse(src, {filename:name});
            if (parsed.errors.length) throw parsed.errors[0];
            return signatures(vue.compileScript(parsed.descriptor,{id:"fixture"}).content);
        }
        case "Astro":
            return signatures((await require("@astrojs/compiler").convertToTSX(src)).code);
        case "Svelte":
            return signatures(require("svelte/compiler").compile(src,{generate:"server"}).js.code);
        case "EJS":
            return require("ejs").render(src).trim().split("\n").map(line => line.trim().split(" "));
        case "Solidity": return solidity();
        case "Apex": return apex();
        case "ClojureScript": {
            const code = require("clojurescript").compile(src);
            const calls = /fleet\.courier\.(\w+) = \(function [^\n]+\nreturn fleet\.courier\.(\w+)\.call/g;
            return Array.from(code.matchAll(calls), m => [m[1],m[2]]);
        }
    }
}
inspect().then(edges => console.log(JSON.stringify(edges)));
"""

LIQUID = """
require 'liquid'
require 'json'
class Tracker < Liquid::LocalFileSystem
  attr_reader :paths
  def read_template_file(name)
    (@paths ||= []) << full_path(name).delete_prefix('/input/')
    super
  end
end
loader = Tracker.new('/input/snippets', '%s.liquid')
Liquid::Template.file_system = loader
file = 'templates/home.liquid'
Liquid::Template.parse(File.read('/input/' + file), error_mode: :strict).render!
puts JSON.generate(loader.paths.map { |path| [file, path] })
"""

BLADE = r"""
require_once 'Illuminate/View/autoload.php';
$files = new Illuminate\Filesystem\Filesystem;
$resolver = new Illuminate\View\Engines\EngineResolver;
$compiler = new Illuminate\View\Compilers\BladeCompiler($files, '/tmp');
$resolver->register('blade', fn() => new Illuminate\View\Engines\CompilerEngine($compiler, $files));
$finder = new Illuminate\View\FileViewFinder($files, ['/input/views']);
$factory = new Illuminate\View\Factory($resolver, $finder, new Illuminate\Events\Dispatcher);
$factory->setContainer(new Illuminate\Container\Container);
$factory->share('__env', $factory);
$paths = [];
$factory->composer('*', function ($view) use (&$paths) {
    $paths[] = substr($view->getPath(), strlen('/input/'));
});
$factory->make('home')->render();
$caller = array_shift($paths);
echo json_encode(array_map(fn($path) => [$caller, $path], $paths));
"""


def inspect(bin_dir, image, language):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = environment(bin_dir / "standalone-graph", root)
        project = root / "project"
        for name, text in SOURCES[language].items():
            source = project / name
            source.parent.mkdir(parents=True, exist_ok=True)
            source.write_text(text)
        cmd = ["node", "-e", NODE, language, next(iter(SOURCES[language]))]
        if language == "Blade":
            cmd = ["php", "-r", BLADE]
        elif language == "Liquid":
            cmd = ["ruby", "-e", LIQUID]
        proc = subprocess.run(["docker", "run", "--rm", "--pull=never", "--network", "none",
                               "--mount", f"type=bind,source={project},target=/input,readonly",
                               "--workdir", "/opt/templates", "--entrypoint", cmd[0], image, *cmd[1:]],
                              check=True, capture_output=True, timeout=90, text=True)
        expected = [tuple(pair) for pair in json.loads(proc.stdout)]
        if len(expected) != 2 or len({b for _, b in expected}) != 2:
            raise ValueError(f"missing or ambiguous reference targets: {expected}")
        key = None
        if language in {"Blade", "Liquid"}:
            def key(row):
                return row["file_path"] if row["kind"] == "document" else None
        relation = "DEFINES" if language == "Apex" else "CALLS"
        return check(bin_dir, root, env, language, "direct", expected, relation, key)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--image", required=True)
    parser.add_argument("--language", action="append", choices=SOURCES)
    args = parser.parse_args()
    ok = True
    for language in dict.fromkeys(args.language or SOURCES):
        row = dict(language=language, reference=REFS[language], checks=[])
        try:
            result = inspect(args.bin_dir.resolve(), args.image, language)
            row["checks"].append(result)
            clean = result["ordered_match"] and result["old_correct"] and result["next_correct"]
            row["status"] = "pass" if clean else "difference"
        except (ValueError, OSError, subprocess.SubprocessError) as exc:
            row.update(status="error", error=str(exc)[:160])
            if isinstance(exc, subprocess.CalledProcessError):
                row["stderr"] = str(exc.stderr or "")[-1500:]
        print(json.dumps(row), flush=True)
        ok &= row["status"] == "pass"
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
