"""Single-file changes for the mixed-language Phase 2 pilot."""

from pathlib import Path
from typing import Iterator, Tuple


_ROOT = Path(__file__).resolve().parents[2]
_MATRIX = _ROOT / "internal/sem/testdata/langmatrix"
_REGISTRY = _ROOT / "internal/identity/families.txt"

# One stable path per language. Replace the declaration and its local uses
# together. For document symbols named by path, change the referenced target.
_INPUTS = {
    "Rust": ("rust/ledger.rs", "add"),
    "Rattle": ("rattle/ledger.rt", "accepts"),
    "Go": ("go/ledger.go", "Add"),
    "Python": ("python/ledger.py", "add"),
    "JavaScript": ("javascript/ledger.js", "add"),
    "TypeScript": ("typescript/ledger.ts", "add"),
    "Vue": ("vue/LedgerPanel.vue", "add"),
    "Astro": ("astro/Row.astro", "double"),
    "Svelte": ("svelte/Row.svelte", "double"),
    "EJS": ("ejs/ledger.ejs", "formatTotal"),
    "Java": ("java/Ledger.java", "add"),
    "Kotlin": ("kotlin/Ledger.kt", "add"),
    "Groovy": ("groovy/Ledger.groovy", "add"),
    "Scala": ("scala/Ledger.scala", "add"),
    "C#": ("csharp/Ledger.cs", "Add"),
    "F#": ("fsharp/Ledger.fs", "add"),
    "Visual Basic .NET": ("vbnet/Worker.vb", "Process"),
    "XAML": ("xaml/View.xaml", "OnClick"),
    "MSBuild Project": ("msbuild/App.csproj", "Library"),
    "Razor": ("razor/Home.razor", "Load"),
    "Swift": ("swift/Ledger.swift", "add"),
    "C": ("c/ledger.c", "ledger_add"),
    "C++": ("cpp/ledger.cpp", "Add"),
    "Objective-C": ("objc/Ledger.m", "add"),
    "Objective-C++": ("objcpp/Scale.mm", "increment"),
    "PHP": ("php/Ledger.php", "add"),
    "Blade": ("blade/home.blade.php", "card"),
    "Ruby": ("ruby/ledger.rb", "add"),
    "Liquid": ("liquid/home.liquid", "card"),
    "Dart": ("dart/ledger.dart", "add"),
    "Blood": ("blood/ledger.blood", "ledger_double"),
    "Bash": ("bash/ledger.sh", "ledger_add"),
    "Zsh": ("zsh/ledger.zsh", "ledger_add"),
    "PowerShell": ("powershell/lib.ps1", "Get-State"),
    "Common Lisp": ("common-lisp/ledger.lisp", "add"),
    "Clojure": ("clojure/ledger.clj", "ledger-add"),
    "ClojureScript": ("clojurescript/ledger.cljs", "ledger-add"),
    "Elixir": ("elixir/ledger.ex", "add"),
    "Erlang": ("erlang/ledger.erl", "add"),
    "COBOL": ("cobol/check.cob", "CHECKER"),
    "Fortran": ("fortran/ledger.F90", "amount"),
    "Verilog": ("verilog/core.v", "increment"),
    "SystemVerilog": ("systemverilog/protocol.svh", "encode"),
    "HCL": ("hcl/main.tf", "region"),
    "YAML": ("yaml/ledger.yaml", "service"),
    "XML": ("ledger.xml", "entry"),
    "Markdown": ("markdown/reference.mdx", "Débits"),
    "SQL": ("sql/ledger.sql", "ledger_add"),
    "Protocol Buffers": ("protobuf/ledger.proto", "AddRequest"),
    "CUE": ("cue/ledger.cue", "#Ledger"),
    "MATLAB": ("matlab/Base.m", "audit"),
    "Julia": ("julia/Ledger.jl", "add"),
    "R": ("r/ledger.r", "ledger_add"),
    "Lua": ("lua/ledger.lua", "add"),
    "Perl": ("perl/Ledger.pl", "add"),
    "GDScript": ("gdscript/math.gd", "add"),
    "DreamMaker": ("dreammaker/base.dm", "add"),
    "Haskell": ("haskell/Ledger.hs", "add"),
    "OCaml": ("ocaml/ledger.ml", "add"),
    "Gherkin": ("gherkin/ledger.feature", "Post an entry"),
    "Robot Framework": ("robot/math.resource", "Double Value"),
    "Zig": ("zig/ledger.zig", "add"),
    "Solidity": ("solidity/Numbers.sol", "twice"),
    "Apex": ("apex/Book.cls", "add"),
    "Pascal": ("pascal/Metrics.pas", "Value"),
    "QML": ("qml/Ledger.qml", "post"),
}


def _source(language: str, path: str) -> bytes:
    if language == "XML":
        # The matrix has no standalone XML fixture.
        return b'<ledger>\n  <entry amount="12" />\n</ledger>\n'
    source = (_MATRIX / path).read_bytes()
    if language == "Verilog":
        # Inline the include so this case also works without sibling files.
        source = source.replace(b'`include "ops.vh"', (_MATRIX / "verilog/ops.vh").read_bytes())
    return source


def cases() -> Iterator[Tuple[str, str, str, bytes, bytes, bytes]]:
    """Yield family, language, basename, original, edit and unseen in registry order."""
    seen = set()
    for line in _REGISTRY.read_text(encoding="utf-8").splitlines():
        family, languages = line.split("|")
        for language in languages.split(","):
            if language in seen or language not in _INPUTS:
                raise ValueError(f"duplicate or missing language case for {language}")
            seen.add(language)
            path, identifier = _INPUTS[language]
            original = _source(language, path)
            token = identifier.encode("utf-8")
            if token not in original:
                raise ValueError(f"rename target {identifier!r} missing in {path}")
            edit = original.replace(token, token + b"Credit")
            unseen = original.replace(token, token + b"Debit")
            yield family, language, Path(path).name, original, edit, unseen
    if stale := _INPUTS.keys() - seen:
        raise ValueError(f"unregistered language cases: {sorted(stale)}")
