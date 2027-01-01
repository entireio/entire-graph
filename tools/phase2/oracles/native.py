"""Read semantic facts from local tools. No package installation or project builds."""
import dis
import os
from pathlib import Path
import re
import shutil
import subprocess
from types import CodeType


GO_TYPES = """
package main

import (
    "fmt"
    "go/ast"
    "go/parser"
    "go/token"
    "go/types"
)

func main() {
    set := token.NewFileSet()
    file, err := parser.ParseFile(set, "Probe.go", nil, 0)
    if err != nil { panic(err) }
    info := &types.Info{Uses: make(map[*ast.Ident]types.Object)}
    conf := types.Config{}
    if _, err := conf.Check("probe", set, []*ast.File{file}, info); err != nil { panic(err) }
    for _, d := range file.Decls {
        f, ok := d.(*ast.FuncDecl)
        if !ok { continue }
        ast.Inspect(f.Body, func(n ast.Node) bool {
            if call, ok := n.(*ast.CallExpr); ok {
                target := info.Uses[call.Fun.(*ast.Ident)].(*types.Func)
                fmt.Println(f.Name.Name, target.Name())
            }
            return true
        })
    }
}
"""

TS_SIGNATURES = """
const ts = require(process.argv[1]);
const name = process.argv[2];
const program = ts.createProgram([name], {
    allowJs: true, checkJs: true, noLib: true, noResolve: true, types: []
});
const file = program.getSourceFile(name);
const checker = program.getTypeChecker();
if (program.getSemanticDiagnostics(file).length)
    throw Error("type errors in probe");
for (const stmt of file.statements) {
    if (!ts.isFunctionDeclaration(stmt)) continue;
    function visit(node) {
        if (ts.isCallExpression(node)) {
            const target = checker.getResolvedSignature(node).getDeclaration();
            if (target.getSourceFile() !== file) throw Error("nonlocal target");
            console.log(stmt.name.text, target.name.text);
        }
        ts.forEachChild(node, visit);
    }
    visit(stmt.body);
}
"""


def typescript():
    if os.environ.get("TYPESCRIPT_JS"):
        return str(Path(os.environ["TYPESCRIPT_JS"]).resolve())
    for editor in ("Visual Studio Code", "Cursor"):
        library = Path(f"/Applications/{editor}.app/Contents/Resources/app/extensions/node_modules"
                       "/typescript/lib/typescript.js")
        if library.is_file():
            return str(library)
    tsc = shutil.which("tsc")
    if tsc:
        return str(Path(tsc).resolve().parents[1] / "lib/typescript.js")
    raise FileNotFoundError("Set TYPESCRIPT_JS to an installed typescript.js")


def pairs(output, declaration, call):
    """Scope each compiler reference to its enclosing function."""
    owner = None
    for line in output.splitlines():
        if match := re.search(declaration, line):
            owner = match[1]
        if owner and (match := re.search(call, line)):
            yield owner, match[1]


def jvm(language, source, run):
    compilers = {
        "Java": "javac -proc:none Courier.java",
        "Groovy": "java -cp '/opt/gradle/lib/*' org.codehaus.groovy.tools.FileSystemCompiler Courier.groovy",
        "Kotlin": ("java -cp '/opt/gradle/lib/*' org.jetbrains.kotlin.cli.jvm.K2JVMCompiler "
                   "-no-stdlib -no-reflect -classpath /opt/gradle/lib/kotlin-stdlib-2.0.21.jar "
                   "-d . Probe.kt"),
    }
    name = "ProbeKt" if language == "Kotlin" else "Courier"
    script = (f"cd /tmp && cat > {source.name} && {compilers[language]} && javap -c -p {name}")
    # Never provision or pull an image. Only the generated fixture goes to stdin.
    output = run("docker", "run", "--rm", "-i", "--pull=never", "--network", "none",
                 "--entrypoint", "sh", "gradle:8.14.3-jdk17", "-ec", script,
                 data=source.read_bytes())
    return pairs(output, r"\bint (\w+)\(\);", r"invokestatic .*// Method (\w+):\(\)I")


def lua(output):
    # The module's FNEW/GSET pairs associate bytecode functions with globals.
    names = dict(re.findall(r'FNEW\s+\d+\s+\d+\s+; probe.lua:(\d+)\n.*GSET\s+.*; "(\w+)"', output))
    for line, target in pairs(output, r"BYTECODE -- probe.lua:(\d+)-", r'GGET\s+.*; "(\w+)"'):
        yield names[line], target


def references(language, source, env):
    def run(*cmd, data=None, binary=False):
        out = subprocess.run(cmd, cwd=source.parent, env=env, input=data, capture_output=True,
                             timeout=90, check=True).stdout
        return out if binary else out.decode()

    name = source.name
    if language == "Go":
        helper = source.parent.parent / "resolve.go"
        helper.write_text(GO_TYPES)
        out = run("go", "run", helper)
        return [tuple(row.split()) for row in out.splitlines()]
    if language == "Rust":
        out = run("rustc", "--edition=2021", "--crate-type=lib", "--emit=mir", "-o", "-", name)
        return pairs(out, r"^fn (\w+)\(", r"_\d+ = (\w+)\(\) ->")
    if language in {"C", "C++", "Objective-C", "Objective-C++"}:
        out = run("clang", "-Xclang", "-ast-dump", "-fsyntax-only", name)
        if language.startswith("Objective"):
            return pairs(out, r"ObjCMethodDecl .* \+ (\w+) '", r"ObjCMessageExpr .* selector=(\w+) class='Courier'")
        return pairs(out, r"(?:CXXMethod|Function)Decl .* (\w+) 'int \(",
                     r"DeclRefExpr .* (?:Function|CXXMethod) \S+ '(\w+)'")
    if language == "Swift":
        out = run("swiftc", "-dump-ast", name)
        return pairs(out, r'func_decl .* "(\w+)\(\)"', r'declref_expr .*decl=".*\.(\w+)\(\)@')
    if language in {"JavaScript", "TypeScript"}:
        out = run("node", "-e", TS_SIGNATURES, typescript(), name)
        return [tuple(row.split()) for row in out.splitlines()]
    if language in {"Java", "Kotlin", "Groovy"}:
        return jvm(language, source, run)
    if language == "Python":
        module = compile(source.read_bytes(), name, "exec")
        return [(fn.co_name, ins.argval) for fn in module.co_consts if isinstance(fn, CodeType)
                for ins in dis.get_instructions(fn) if ins.opname == "LOAD_GLOBAL"
                and any(op.opname.startswith("CALL") for op in dis.get_instructions(fn))]
    if language == "Ruby":
        out = run("ruby", "--disable-gems", "-e",
                  "puts RubyVM::InstructionSequence.compile_file(ARGV[0]).disasm", name)
        return pairs(out, r"ISeq:(\w+)@", r"send\w* .*mid:(\w+),")
    if language == "Perl":
        out = run("perl", "-MO=Concise,pickup,deliver", name)
        return pairs(out, r"^main::(\w+):", r"gv\[.*&main::(\w+)\]")
    if language == "Lua":
        return lua(run("luajit", "-bl", name))
    if language == "Protocol Buffers":
        descriptor = run("protoc", "--descriptor_set_out=/dev/stdout", name, binary=True)
        include = Path(shutil.which("protoc")).resolve().parents[1] / "include"
        out = run("protoc", "--decode=google.protobuf.FileDescriptorSet", "-I", include,
                  "google/protobuf/descriptor.proto", data=descriptor)
        return pairs(out, r'^    name: "(\w+)"', r'type_name: "\.(\w+)"')
    raise ValueError(language)
