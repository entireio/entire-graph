"""Compare competing member and document targets against installed tools, offline."""

import argparse
import collections
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1]))
from oracles import dotnet, templates, xaml
from updates import environment, run
from fixtures import SOURCES, instances

GO = """package main
import ("fmt"; "go/ast"; "go/parser"; "go/token"; "go/types")
func main(){
    fs:=token.NewFileSet()
    f,err:=parser.ParseFile(fs,"main.go",nil,0)
    if err!=nil { panic(err) }
    info:=&types.Info{Selections: map[*ast.SelectorExpr]*types.Selection{}}
    conf:=&types.Config{}
    if _,err:=conf.Check("fleet",fs,[]*ast.File{f},info);err!=nil{panic(err)}
    for _,d:=range f.Decls {
        fn,ok:=d.(*ast.FuncDecl)
        if !ok || fn.Recv!=nil {continue}
        ast.Inspect(fn.Body,func(n ast.Node) bool {
            if c,ok:=n.(*ast.CallExpr);ok{
                obj:=info.Selections[c.Fun.(*ast.SelectorExpr)].Obj()
                recv:=obj.Type().(*types.Signature).Recv().Type().(*types.Named)
                fmt.Printf("%s %s.%s\\n",fn.Name,recv.Obj().Name(),obj.Name())
            }
            return true
        })
    }
}"""
JVM = {
    "Java": "javac -proc:none Courier.java",
    "Groovy": "java -cp '/opt/gradle/lib/*' org.codehaus.groovy.tools.FileSystemCompiler Courier.groovy",
    "Kotlin": (
        "java -cp '/opt/gradle/lib/*' org.jetbrains.kotlin.cli.jvm.K2JVMCompiler "
        "-no-stdlib -no-reflect -classpath /opt/gradle/lib/kotlin-stdlib-2.0.21.jar -d . Probe.kt"
    ),
}
DOCS = {"Blade", "Liquid", "MSBuild Project", "XAML"}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def reference(args, name, project, work, env, folder):
    first = next(iter(SOURCES[name]))

    def docker(command):
        return subprocess.run(
            [
                "docker",
                "run",
                "--rm",
                "--pull=never",
                "--network",
                "none",
                "--mount",
                f"type=bind,source={project},target=/input,readonly",
                "--workdir",
                "/opt/templates",
                "--entrypoint",
                command[0],
                args.image + ":reference",
                *command[1:],
            ],
            timeout=90,
            capture_output=True,
            text=True,
            check=True,
        ).stdout

    if name in JVM:
        target = "ProbeKt" if name == "Kotlin" else "Courier"
        script = f"cd /tmp; cat > {first}; {JVM[name]}; javap -c -p {target}"
        output = run(
            env,
            "docker",
            "run",
            "--rm",
            "-i",
            "--network",
            "none",
            "--pull=never",
            "--entrypoint",
            "sh",
            "gradle:8.14.3-jdk17",
            "-ec",
            script,
            data=(project / first).read_bytes(),
        ).decode()
        (folder / "javap.txt").write_text(output)
        pairs = re.findall(
            r"int (pickup|deliver)\(\);[^;]*?// Method ((?:East|West)\.choose):\(\)I",
            output,
        )
        if name == "Kotlin":
            pairs = re.findall(
                r"int (pickup|deliver)\(\);.*?// Method ((?:East|West)\.choose):\(\)I",
                output,
                re.S,
            )
        return "JVM method owner in javap", pairs
    if name in {"C#", "Visual Basic .NET", "F#", "Razor"}:
        original = dotnet.INSPECTOR
        try:
            dotnet.INSPECTOR = original.replace(
                " + target.Name", ' + target.DeclaringType.Name + "." + target.Name'
            ).replace(
                "case 0x28:",  # callvirt, newobj, ldloc.1 and stloc.1
                "case 0x73: i += 4; break; case 7: case 11: break; case 0x6f: case 0x28:",
            )
            return "CLR resolved method and declaration type", dotnet.native(
                name, project
            )
        finally:
            dotnet.INSPECTOR = original
    if name == "XAML":
        output = dotnet.container(project, args.image + ":wpf", "sh", "-ec", xaml.BUILD)
        (folder / "View.g.cs").write_text(output)
        if (
            "IComponentConnector.Connect" not in output
            or "partial class View" not in output
        ):
            raise ValueError("unrecognized WPF generated view")
        names = re.findall(
            r"\.\w+\s*\+=\s*new\s+[\w.]+\s*\(\s*this\.(\w+)\s*\)", output
        )
        return "WPF generated event handlers", [
            ("View.xaml", "View." + n) for n in names
        ]
    if name == "MSBuild Project":
        return "MSBuild evaluated ProjectReference", dotnet.native(name, project)
    if name in {"Blade", "Liquid"}:
        cmd = (
            ["php", "-r", templates.BLADE]
            if name == "Blade"
            else ["ruby", "-e", templates.LIQUID]
        )
        return templates.REFS[name], json.loads(docker(cmd))
    if name == "Go":
        tool = work / "probe.go"
        tool.write_text(GO)
        output = subprocess.run(
            ["go", "run", tool],
            env=env,
            cwd=project,
            capture_output=True,
            check=True,
            text=True,
        ).stdout
        return "go/types selection and declaration owner", [
            line.split() for line in output.splitlines()
        ]
    if name in {"Python", "PHP", "Ruby"}:
        if name == "Python":
            code = (project / first).read_text() + "\nprint(pickup(),deliver())\n"
            output = run(env, sys.executable, "-I", "-B", "-c", code).decode()
        if name == "PHP":
            output = docker(
                [
                    "php",
                    "-r",
                    "require '/input/Probe.php'; echo pickup().' '.deliver();",
                ]
            ).replace("::", ".")
        if name == "Ruby":
            code = (project / first).read_text() + "\nputs pickup,deliver\n"
            output = run(env, "ruby", "--disable-gems", "-e", code).decode()
        return name + " generated fixture method identities", list(
            zip(["pickup", "deliver"], output.split(), strict=True)
        )
    refs = json.loads(
        docker(["node", "-e", (HERE / "reference.js").read_text(), name, first])
    )
    return templates.REFS.get(name, "TypeScript resolved signature owner"), refs


def snapshots(args, project, env, folder):
    run(env, "git", "-C", project, "init", "-q", "--template=", "--object-format=sha1")
    run(env, "git", "-C", project, "add", "-f", ".")
    results = {}
    for label, route in [("off", "off"), ("repeat", "off"), ("all", "all")]:
        raw = run(
            dict(env, ENTIRE_GRAPH_NEXT=route),
            args.bin_dir / "entire-graph",
            "snapshot",
            "--repo",
            project,
            "--format",
            "ndjson",
            "--profile",
            "full",
            "--worktree",
            "--workers",
            "1",
            "--no-cache",
        )
        (folder / (label + ".ndjson")).write_bytes(raw)
        rows = list(map(json.loads, raw.splitlines()))
        if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
            raise ValueError(str(rows[-1])[:350])
        results[label] = raw
    return results


def project_edges(raw, name, expected):
    rows = list(map(json.loads, raw.splitlines()))
    symbols = {r["id"]: r for r in rows if r.get("record_type") == "symbol"}
    owners = {e[0] for e in expected}

    def key(key):
        s = symbols.get(key)
        if not s:
            return key
        if name == "MSBuild Project" and s["kind"] == "project":
            return s["file_path"]
        if name in {"Blade", "Liquid", "XAML"} and s["kind"] == "document":
            return s["file_path"]
        if name == "F#" and s["name"] == "choose":
            # F# graph names can omit the module. Use the actual declaration location.
            head = SOURCES[name][s["file_path"]].splitlines()[s["start_line"] - 2]
            return head.split()[1] + ".choose"
        if s["name"] in owners:
            return s["name"]
        q = s["qualified_name"].replace("::", ".").replace("#", ".")
        return ".".join(q.split(".")[-2:])

    relation = "IMPORTS" if name == "MSBuild Project" else "CALLS"
    found = collections.Counter(key(k) for k in symbols if key(k) in owners)
    if not all(found[n] == 1 for n in owners):
        return [], "missing or ambiguous caller: " + str(found)
    return [
        (key(r["from_id"]), key(r["to_id"]))
        for r in rows
        if r.get("type") == relation and key(r["from_id"]) in owners
    ], None


def inspect(args, name):
    folder = args.out / re.sub(r"[^a-z0-9]+", "_", name.lower())
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "files.json").write_text(json.dumps(SOURCES[name], indent=2) + "\n")
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        work = Path(tmp)
        env = environment(args.bin_dir / "standalone-graph", work)
        project = work / "project"
        for f, body in SOURCES[name].items():
            dest = project / f
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(body)
        ref, expected = reference(args, name, project, work, env, folder)
        expected = list(map(tuple, expected))
        if len(expected) != 2 or len({t for _, t in expected}) != 2:
            raise ValueError(f"ambiguous reference {expected}")
        if name not in DOCS and dict(expected) != {
            "pickup": "East.choose",
            "deliver": "West.choose",
        }:
            raise ValueError(f"wrong reference {expected}")
        raw = snapshots(args, project, env, folder)
        result = dict(
            language=name,
            reference=ref,
            expected=expected,
            sha256={k: digest(v) for k, v in raw.items()},
            stable=raw["off"] == raw["repeat"],
            ordered_match=raw["off"] == raw["all"],
        )
        for mode in ("off", "all"):
            actual, error = project_edges(raw[mode], name, expected)
            result[mode] = actual
            result[mode + "_correct"] = not error and sorted(actual) == sorted(expected)
            if error:
                result[mode + "_error"] = error
        result["status"] = (
            "pass"
            if all(
                result[k]
                for k in ("stable", "ordered_match", "off_correct", "all_correct")
            )
            else "difference"
        )
        return result


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin-dir", type=Path, required=True)
    p.add_argument(
        "--image", required=True, help="offline image prefix for :wpf and :reference"
    )
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--language", action="append", choices=SOURCES)
    p.add_argument(
        "--instance", action="store_true", help="call through a fresh local instance"
    )
    args = p.parse_args()
    if args.instance:
        samples = instances()
        missing = set(args.language or ()) - samples.keys()
        if missing:
            p.error("no instance fixture for " + ", ".join(sorted(missing)))
        SOURCES.clear()
        SOURCES.update(samples)
    args.bin_dir = args.bin_dir.resolve()
    args.out = args.out.resolve()
    ok = True
    for name in args.language or SOURCES:
        try:
            row = inspect(args, name)
        except Exception as exc:
            err = getattr(exc, "stderr", "") or getattr(exc, "stdout", "") or repr(exc)
            row = dict(language=name, status="error", error=str(err)[-800:])
        print(json.dumps(row), flush=True)
        ok = ok and row["status"] == "pass"
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
