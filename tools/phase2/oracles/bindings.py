"""Resolve competing same-name definitions by file and line, using compiler evidence."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

if __package__:
    from .check import digest, environment, projected, run
    from .native import pairs, typescript
else:
    from check import digest, environment, projected, run
    from native import pairs, typescript


METHODS = """    public static int rate(int value) { return 1; }
    public static int rate(double value) { return 2; }
    public static int pickup() { return rate(1); }
    public static int deliver() { return rate(1.5); }
"""
CLASS = "public class Probe {\n" + METHODS + "}\n"

FIXTURES = {
    "C++": ("Clang declaration IDs", {
        "Probe.cpp": METHODS.replace("    public static ", ""),
    }),
    "Swift": ("Swift typed AST declaration locations", {
        "Probe.swift": """func rate(_ value: Int) -> Int { return 1 }
func rate(_ value: Double) -> Int { return 2 }
func pickup() -> Int { return rate(1) }
func deliver() -> Int { return rate(1.5) }
""",
    }),
    "Go": ("go/types receiver selections", {
        "east.go": "package fleet\ntype East struct{}\nfunc (East) rate() int { return 1 }\n",
        "west.go": "package fleet\ntype West struct{}\nfunc (West) rate() int { return 2 }\n",
        "main.go": """package fleet
func pickup(c East) int { return c.rate() }
func deliver(c West) int { return c.rate() }
""",
    }),
    "Rust": ("rustc MIR module-qualified targets", {
        "east.rs": "pub fn rate() -> i32 { 1 }\n",
        "west.rs": "pub fn rate() -> i32 { 2 }\n",
        "lib.rs": """pub mod east;
pub mod west;
use east::rate as local_rate;
use west::rate as foreign_rate;
pub fn pickup() -> i32 { local_rate() }
pub fn deliver() -> i32 { foreign_rate() }
""",
    }),
    "TypeScript": ("TypeScript resolved signature locations", {
        "east.ts": "export function rate(): number { return 1; }\n",
        "west.ts": "export function rate(): number { return 2; }\n",
        "main.ts": """import {rate as localRate} from './east';
import {rate as foreignRate} from './west';
export function pickup(): number { return localRate(); }
export function deliver(): number { return foreignRate(); }
""",
    }),
    "Java": ("javac and JVM method descriptors", {"Probe.java": CLASS}),
    "Kotlin": ("Kotlin and JVM method descriptors", {
        "Probe.kt": """fun rate(value: Int): Int { return 1 }
fun rate(value: Double): Int { return 2 }
fun pickup(): Int { return rate(1) }
fun deliver(): Int { return rate(1.5) }
""",
    }),
    "C#": ("Roslyn semantic model", {"Probe.cs": CLASS}),
}

GO = """
package main
import ("go/ast"; "go/parser"; "go/types"; "go/token"; "fmt")
func main() {
    files := []*ast.File{}
    set := token.NewFileSet()
    for _, path := range []string{"east.go", "west.go", "main.go"} {
        f, err := parser.ParseFile(set, path, nil, 0)
        if err != nil { panic(err) }
        files = append(files, f)
    }
    info := &types.Info{Selections: make(map[*ast.SelectorExpr]*types.Selection)}
    conf := types.Config{}
    if _, err := conf.Check("fleet", set, files, info); err != nil { panic(err) }
    for _, d := range files[2].Decls {
        method := d.(*ast.FuncDecl)
        ast.Inspect(method.Body, func(n ast.Node) bool {
            if call, ok := n.(*ast.CallExpr); ok {
                target := info.Selections[call.Fun.(*ast.SelectorExpr)].Obj()
                p := set.Position(target.Pos())
                fmt.Printf("%s %s@%s:%d\\n", method.Name, target.Name(), p.Filename, p.Line)
            }
            return true
        })
    }
}
"""

TS = """
const ts = require(process.argv[1]);
const path = require("path");
const program = ts.createProgram(["main.ts"], {noLib:true,types:[],module:ts.ModuleKind.CommonJS});
const checker = program.getTypeChecker();
const file = program.getSourceFile("main.ts");
if (program.getSemanticDiagnostics(file).length) throw Error("type errors in caller");
for (const fn of file.statements.filter(ts.isFunctionDeclaration)) {
    const call = fn.body.statements[0].expression;
    const decl = checker.getResolvedSignature(call).getDeclaration();
    const src = decl.getSourceFile();
    const line = src.getLineAndCharacterOfPosition(decl.getStart()).line + 1;
    console.log(fn.name.text, decl.name.text + "@" + path.basename(src.fileName) + ":" + line);
}
"""

CS = """
cd /tmp
echo '<configuration><packageSources><clear/></packageSources></configuration>' > NuGet.Config
cat > Reader.csproj <<'END'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net8.0</TargetFramework>
    <OutputType>Exe</OutputType>
  </PropertyGroup>
  <ItemGroup>
    <Reference Include="Microsoft.CodeAnalysis" HintPath="$(MSBuildSDKsPath)/../Roslyn/bincore/Microsoft.CodeAnalysis.dll"/>
    <Reference Include="Microsoft.CodeAnalysis.CSharp" HintPath="$(MSBuildSDKsPath)/../Roslyn/bincore/Microsoft.CodeAnalysis.CSharp.dll"/>
  </ItemGroup>
</Project>
END
cat > Reader.cs <<'END'
using System;
using System.Linq;
using Microsoft.CodeAnalysis;
using Microsoft.CodeAnalysis.CSharp;
using Microsoft.CodeAnalysis.CSharp.Syntax;
var tree = CSharpSyntaxTree.ParseText(System.IO.File.ReadAllText("/input/Probe.cs"), path:"Probe.cs");
var assembly = CSharpCompilation.Create("Pilot", new[]{tree},
    new[]{MetadataReference.CreateFromFile(typeof(object).Assembly.Location)},
    new CSharpCompilationOptions(OutputKind.DynamicallyLinkedLibrary));
var model = assembly.GetSemanticModel(tree);
foreach (var d in assembly.GetDiagnostics())
    if (d.Severity == DiagnosticSeverity.Error) throw new Exception(d.ToString());
foreach (var site in tree.GetRoot().DescendantNodes().OfType<InvocationExpressionSyntax>()) {
    var owner = site.Ancestors().OfType<MethodDeclarationSyntax>().First();
    var target = model.GetSymbolInfo(site).Symbol!;
    var loc = target.Locations.Single().GetLineSpan();
    Console.WriteLine($"{owner.Identifier} {target.Name}@{loc.Path}:{loc.StartLinePosition.Line+1}");
}
END
dotnet build Reader.csproj --nologo -v:q -p:UseSharedCompilation=false >&2
dotnet bin/Debug/net8.0/Reader.dll
"""


def jvm(output, name):
    # Match each invokestatic descriptor to its overload and read that
    # method's first executable source line from javap's LineNumberTable.
    methods = re.split(r"(?m)^  (?=(?:public )?static )", output)[1:]
    targets = {}
    calls = []
    for method in methods:
        owner = re.search(r"\bint (\w+)\(", method)[1]
        if owner == "rate":
            descriptor = re.search(r"descriptor: (\S+)", method)[1]
            line = re.search(r"line (\d+): 0", method)[1]
            targets[descriptor] = f"rate@{name}:{line}"
        else:
            for descriptor in re.findall(r"invokestatic .*// Method rate:(\S+)", method):
                calls.append((owner, descriptor))
    return [(owner, targets[d]) for owner, d in calls]


def clang(output):
    declarations = [n for n in json.loads(output)["inner"] if n["kind"] == "FunctionDecl"]
    locations = {n["id"]: f"{n['name']}@Probe.cpp:{n['loc']['line']}" for n in declarations}
    for caller in declarations:
        stack = [caller]
        while stack:
            node = stack.pop()
            stack.extend(node.get("inner", []))
            if node["kind"] == "DeclRefExpr" and node["referencedDecl"]["kind"] == "FunctionDecl":
                yield caller["name"], locations[node["referencedDecl"]["id"]]


def compiler(language, project, env):
    def execute(*cmd):
        return subprocess.run(cmd, cwd=project, env=env, check=True, capture_output=True,
                              text=True, timeout=120).stdout

    def container(image, script):
        return execute("docker", "run", "--rm", "--pull=never", "--network", "none",
                       "--cpus=1", "--mount", f"type=bind,source={project},target=/input,readonly",
                       "-e", "DOTNET_CLI_TELEMETRY_OPTOUT=1", "-e", "DOTNET_NOLOGO=1",
                       "-e", "DOTNET_PROCESSOR_COUNT=1", "-e", "JAVA_TOOL_OPTIONS=-XX:ActiveProcessorCount=1",
                       "--entrypoint", "sh", image, "-ec", script)

    if language == "C++":
        out = execute("clang++", "-Xclang", "-ast-dump=json", "-fsyntax-only", "Probe.cpp")
        return list(clang(out)), out
    if language == "Swift":
        out = execute("swiftc", "-dump-ast", "Probe.swift")
        calls = pairs(out, r'func_decl .* "(\w+)\(', r'declref_expr .*decl=".*\.rate@Probe.swift:(\d+):')
        return [(owner, f"rate@Probe.swift:{line}") for owner, line in calls], out
    if language == "Rust":
        out = execute("rustc", "--edition=2021", "--crate-type=lib", "--emit=mir", "-o", "-", "lib.rs")
        calls = pairs(out, r"^fn (\w+)\(", r"_\d+ = (\w+)::rate\(\) ->")
        return [(owner, f"rate@{module}.rs:1") for owner, module in calls], out
    if language in {"Java", "Kotlin"}:
        if language == "Java":
            name, binary, cmd = "Probe.java", "Probe", "javac -proc:none -g Probe.java"
        else:
            name, binary = "Probe.kt", "ProbeKt"
            cmd = ("java -cp '/opt/gradle/lib/*' org.jetbrains.kotlin.cli.jvm.K2JVMCompiler "
                   "-no-stdlib -no-reflect -classpath /opt/gradle/lib/kotlin-stdlib-2.0.21.jar "
                   "-d . Probe.kt")
        out = container("gradle:8.14.3-jdk17",
                        f"cd /tmp && cp /input/{name} . && {cmd} && javap -p -c -s -l {binary}")
        return jvm(out, name), out
    if language == "Go":
        helper = project.parent / "reader.go"
        helper.write_text(GO)
        out = execute("go", "run", helper)
    elif language == "TypeScript":
        out = execute("node", "-e", TS, typescript())
    else:
        out = container("mcr.microsoft.com/dotnet/sdk:8.0", CS)
    return [tuple(line.split()) for line in out.splitlines()], out


def inspect(language, bin_dir, output):
    _, sources = FIXTURES[language]
    case = "overload" if len(sources) == 1 else "cross-file"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "project"
        repo.mkdir()
        env = environment(bin_dir / "standalone-graph", root)
        env.update(GOMAXPROCS="1", GOSUMDB="off", RUSTUP_NO_UPDATE_CHECK="1", CARGO_NET_OFFLINE="true")
        env.pop("NODE_OPTIONS", None)
        env.pop("NODE_PATH", None)
        for name, data in sources.items():
            (repo / name).write_text(data)

        def git(*args):
            return run(env, "git", "-C", repo, *args).decode().strip()

        git("init", "--template=", "--object-format=sha1", "-q")
        git("add", "-f", ".")
        git("commit", "-qm", case)
        tree = git("rev-parse", "HEAD^{tree}")
        cmd = [bin_dir / "entire-graph", "snapshot", "--repo", repo, "--format", "ndjson",
               "--workers", "1", "--profile", "full", "--no-cache"]
        raw = {}
        reference = ""

        def retain():
            if output is None:
                return
            folder = output / language
            folder.mkdir(parents=True, exist_ok=True)
            for name, data in sources.items():
                (folder / name).write_text(data)
            for name, data in raw.items():
                (folder / (name + ".ndjson")).write_bytes(data)
            (folder / "reference.txt").write_text(reference)

        def label(symbol):
            if symbol["language"] != language:
                return None
            if symbol["name"] == "rate":
                return f"rate@{symbol['file_path']}:{symbol['start_line']}"
            return symbol["name"]

        try:
            for route in ("old", "repeat", "next"):
                raw[route] = run(dict(env, ENTIRE_GRAPH_NEXT="all" if route == "next" else "off"), *cmd)
                if json.loads(raw[route].split(b"\n", 1)[0]).get("tree") != tree:
                    raise ValueError("incorrect snapshot revision")
                if route == "repeat" and raw["old"] != raw["repeat"]:
                    raise ValueError("unstable old snapshot")
            expected, reference = compiler(language, repo, env)
            if (sorted(a for a, _ in expected) != ["deliver", "pickup"]
                    or len({b for _, b in expected}) != 2):
                raise ValueError(f"missing or ambiguous compiler targets: {expected}")
            old, new = (projected(raw[route], language, {"pickup", "deliver"}, "CALLS", label)
                        for route in ("old", "next"))
        except Exception:
            retain()
            raise
        result = dict(case=case, tree=tree, relation="CALLS", expected=expected, old=old, next=new,
                      sha256={k: digest(v) for k, v in raw.items()},
                      ordered_match=raw["old"] == raw["next"],
                      old_correct=sorted(old) == sorted(expected), next_correct=sorted(new) == sorted(expected))
        if not all(result[k] for k in ("ordered_match", "old_correct", "next_correct")):
            retain()
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--language", choices=FIXTURES, action="append")
    parser.add_argument("--differences", type=Path, help="retain fixture inputs and raw divergent streams")
    args = parser.parse_args()
    ok = True
    for language in dict.fromkeys(args.language or FIXTURES):
        row = dict(language=language, reference=FIXTURES[language][0], checks=[])
        try:
            c = inspect(language, args.bin_dir.resolve(), args.differences)
            row["checks"].append(c)
            row["status"] = "pass" if c["ordered_match"] and c["next_correct"] and c["old_correct"] else "difference"
        except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
            row.update(status="error", error=str(exc)[:240])
            if isinstance(exc, subprocess.CalledProcessError):
                row["stderr"] = str(exc.stderr or "")[-1200:]
        print(json.dumps(row), flush=True)
        ok &= row["status"] == "pass"
    return int(not ok)


if __name__ == "__main__":
    raise SystemExit(main())
