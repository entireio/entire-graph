"""Deterministic, in-memory inputs for comparing both Rust graph engines.

Run directly for one JSON object per line. Paths are relative to an otherwise
empty repository. These programs are inputs to a static indexer, never run them.
Unresolved references, cycles and malformed files are intentional.

Each family exercises 18 reference graphs alone and with a namesake in a
second file, plus five language-specific inputs. In languages without module
aliases or re-exports, use the closest native forms (e.g. SOQL aliases,
type aliases, delegating wrappers, transitive resources or schema references).
For non-executable families the graph expresses dependencies, not calls.
"""

from dataclasses import dataclass
import json
from pathlib import Path


@dataclass(frozen=True)
class Dialect:
    """Spelling of a declaration, its references and the enclosing unit."""

    extension: str
    declaration: str
    reference: str
    unit: str = "@body"
    empty: str = ""
    join: str = " "

    def render(self, module, graph):
        definitions = []
        for name, targets in graph:
            body = self.join.join(
                self.reference.replace("@target", target).replace("@index", str(i))
                for i, target in enumerate(targets, 1)
            )
            definitions.append(
                self.declaration.replace("@name", name).replace("@refs", body or self.empty)
            )
        return self.unit.replace("@body", "\n".join(definitions)).replace("@module", module) + "\n"


# Declaration order, qualification, reference multiplicity and graph topology
# vary independently of identifier spelling. Each case also runs with a second
# file defining leaf. That file competes with local resolution in most cases
# and is the sole candidate in the last two.
GRAPHS = {
    "isolated": [("leaf", ()), ("run", ())],
    "forward": [("run", ("leaf",)), ("leaf", ())],
    "backward": [("leaf", ()), ("run", ("leaf",))],
    "self": [("leaf", ("leaf",))],
    "mutual": [("leaf", ("run",)), ("run", ("leaf",))],
    "repeat": [("leaf", ()), ("run", ("leaf", "leaf"))],
    "two-callers": [("leaf", ()), ("step", ("leaf",)), ("run", ("leaf",))],
    "two-targets": [("leaf", ()), ("step", ()), ("run", ("leaf", "step"))],
    "chain": [("leaf", ()), ("step", ("leaf",)), ("run", ("step",))],
    "forward-chain": [("run", ("step",)), ("step", ("leaf",)), ("leaf", ())],
    "cycle": [("run", ("step",)), ("leaf", ("run",)), ("step", ("leaf",))],
    "triangle": [("run", ("step", "leaf")), ("step", ("leaf",)), ("leaf", ())],
    "diamond": [
        ("leaf", ()),
        ("step", ("leaf",)),
        ("forked", ("leaf",)),
        ("run", ("step", "forked")),
    ],
    "recursive-caller": [("leaf", ()), ("run", ("leaf", "run"))],
    "external": [("leaf", ("missing",)), ("run", ("leaf",))],
    "partial": [("leaf", ()), ("run", ("missing", "leaf"))],
    "no-local": [("run", ("leaf",))],
    "no-local-chain": [("run", ("step",)), ("step", ("leaf",))],
}


DIALECTS = {
    "javascript": Dialect("js", "export function @name() { @refs }", "@target();"),
    "python": Dialect("py", "def @name():\n    @refs", "@target()", empty="pass", join="\n    "),
    "rust": Dialect("rs", "pub fn @name() { @refs }", "@target();"),
    "rattle": Dialect("rt", "fn @name() { @refs }", "@target();"),
    "go": Dialect("go", "func @name() { @refs }", "@target();", "package @module\n\n@body"),
    "jvm": Dialect(
        "java", "    static void @name() { @refs }", "@target();", "class @module {\n@body\n}"
    ),
    "scala": Dialect(
        "scala", "  def @name(): Unit = { @refs }", "@target();", "object @module {\n@body\n}"
    ),
    "dotnet": Dialect(
        "cs", "    public static void @name() { @refs }", "@target();", "class @module {\n@body\n}"
    ),
    "swift": Dialect(
        "swift",
        "  static func @name() { @refs }",
        "@target()",
        "enum @module {\n@body\n}",
        join="; ",
    ),
    "c_family": Dialect(
        "cpp", "void @name() { @refs }", "@target();", "namespace @module {\n@body\n}"
    ),
    "php": Dialect(
        "php", "function @name() { @refs }", "@target();", "<?php\nnamespace @module;\n@body"
    ),
    "ruby": Dialect(
        "rb",
        "  def @name()\n    @refs\n  end",
        "@target()",
        "module @module\n@body\nend",
        join="\n    ",
    ),
    "dart": Dialect("dart", "void @name() { @refs }", "@target();"),
    "blood": Dialect(
        "blood",
        "fn @name() -> i32 { @refs }",
        "@target()",
        "namespace @module\n\n@body",
        "1",
        " + ",
    ),
    "shell": Dialect("sh", "@name() { @refs }", "@target;", empty=":;"),
    "lisp": Dialect("clj", "(defn @name [] @refs)", "(@target)", "(ns @module)\n@body", "nil"),
    "beam": Dialect(
        "ex",
        "  def @name(), do: (@refs)",
        "@target()",
        "defmodule @module do\n@body\nend",
        ":ok",
        "; ",
    ),
    "legacy": Dialect(
        "f90",
        "  recursive subroutine @name()\n@refs\n  end subroutine @name",
        "    call @target()",
        "module @module\ncontains\n@body\nend module @module",
        join="\n",
    ),
    "verilog": Dialect(
        "sv",
        "  task automatic @name(); @refs endtask",
        "@target();",
        "module @module;\n@body\nendmodule",
    ),
    "hcl": Dialect("tf", "  @name = [@refs]", "local.@target", "locals {\n@body\n}", join=", "),
    "yaml": Dialect(
        "yaml",
        "    @name:\n      type: object\n      properties: {@refs}",
        "field@index: {$ref: '#/components/schemas/@target'}",
        "openapi: 3.0.3\ninfo: {title: @module, version: '1'}\npaths: {}\ncomponents:\n  schemas:\n@body",
        "",
        ", ",
    ),
    "markup": Dialect(
        "xml",
        '  <target name="@name" depends="@refs"/>',
        "@target",
        '<project name="@module">\n@body\n</project>',
        join=",",
    ),
    "data": Dialect(
        "proto",
        "message @name { @refs }",
        "@target field@index = @index;",
        'syntax = "proto3";\npackage @module;\n@body',
    ),
    "scientific": Dialect(
        "jl",
        "function @name()\n    @refs\nend",
        "@target()",
        "module @module\n@body\nend",
        "nothing",
        "\n    ",
    ),
    "scripting": Dialect("lua", "function @name()\n  @refs\nend", "@target()", join="\n  "),
    "functional": Dialect(
        "hs",
        "@name :: IO ()\n@name = @refs",
        "@target",
        "module @module where\n@body",
        "pure ()",
        " >> ",
    ),
    "automation": Dialect(
        "resource",
        "@name\n    @refs",
        "@target",
        "*** Keywords ***\n@body",
        "No Operation",
        "\n    ",
    ),
    "zig": Dialect("zig", "pub fn @name() void { @refs }", "@target();"),
    "solidity": Dialect(
        "sol", "  function @name() public { @refs }", "@target();", "contract @module {\n@body\n}"
    ),
    "apex": Dialect(
        "cls",
        "    public static void @name() { @refs }",
        "@target();",
        "public class @module {\n@body\n}",
    ),
    "pascal": Dialect(
        "pas",
        "procedure @name;\nbegin\n  @refs\nend;",
        "@target;",
        "unit @module;\ninterface\nimplementation\n@body\nend.",
    ),
    "qml": Dialect(
        "qml", "    function @name() { @refs }", "@target();", "import QtQuick\nItem {\n@body\n}"
    ),
}


def fixtures():
    registry = Path(__file__).resolve().parents[2] / "internal/identity/families.txt"
    families = {line.split("|")[0] for line in registry.read_text().splitlines()}
    if families != DIALECTS.keys() or families != SCENARIOS.keys():
        raise ValueError("Update phase 1 probes for the changed family registry")
    for family, cases in SCENARIOS.items():
        required = {"three-level", "shadow", "alias", "re-export", "broken"}
        if not required <= cases.keys() or len(cases) + 2 * len(GRAPHS) < 40:
            raise ValueError(f"Incomplete phase 1 probes for {family}")
        dialect = DIALECTS[family]
        path = "Probe." + dialect.extension
        for case, source in cases.items():
            files = {path: source} if isinstance(source, str) else source
            yield family, case, {p: s.rstrip() + "\n" for p, s in files.items()}
        peer = dialect.render("Peer", [("leaf", ())])
        for name, graph in GRAPHS.items():
            main = dialect.render("Probe", graph)
            yield family, name, {path: main}
            yield family, name + "-peer", {path: main, "other/Peer." + dialect.extension: peer}


SCENARIOS = {
    "javascript": {
        "builtin-import": {
            "defs.ts": "export function make() {}",
            "use.ts": 'import { make } from "./defs";\nfunction run() { make(); }',
        },
        "three-level": "function outer() { function middle() { function inner() {} } }",
        "shadow": "function leaf() {}\nfunction run(leaf) { leaf(); }",
        "alias": {
            "app.js": "import { leaf as pick } from './dep.js';\nexport function run() { pick(); }",
            "dep.js": "export function leaf() {}",
        },
        "re-export": {
            "app.js": "import { pick } from './api.js';\nexport function run() { pick(); }",
            "api.js": "export { leaf as pick } from './dep.js';",
            "dep.js": "export function leaf() {}",
        },
        "broken": "export function leaf() {}\nfunction run( { leaf();",
    },
    "python": {
        "builtin-import": {
            "defs.py": "def close(): pass",
            "use.py": "from defs import close\ndef run(): close()\ndef shadow(close): close()",
        },
        "relation-order": '''import json
def run(x):
    """
json.loads(x)
"""
    json.dumps(x)
    return json.loads(x)''',
        "three-level": "def outer():\n    def middle():\n        def inner():\n            pass",
        "shadow": "def leaf(): pass\ndef run(leaf):\n    leaf()",
        "alias": {
            "app.py": "from dep import leaf as pick\ndef run(): pick()",
            "dep.py": "def leaf(): pass",
        },
        "re-export": {
            "app.py": "from api import pick\ndef run(): pick()",
            "api/__init__.py": "from .dep import leaf as pick\n__all__ = ['pick']",
            "api/dep.py": "def leaf(): pass",
        },
        "broken": "def leaf(): pass\ndef run(:\n    leaf()",
    },
    "rust": {
        "builtin-associated": "struct Store;\nimpl Store { fn new() {} }\nfn run() { Store::new(); }",
        "three-level": "fn outer() { fn middle() { fn inner() {} } }",
        "shadow": "fn leaf() {}\nfn run(leaf: fn()) { leaf(); }",
        "alias": {
            "lib.rs": "mod dep;\nuse dep::leaf as pick;\nfn run() { pick(); }",
            "dep.rs": "pub fn leaf() {}",
        },
        "re-export": {
            "lib.rs": "mod dep;\nmod api;\nfn run() { api::pick(); }",
            "api.rs": "pub use crate::dep::leaf as pick;",
            "dep.rs": "pub fn leaf() {}",
        },
        "broken": "fn leaf() {}\nfn run( { leaf();",
    },
    "rattle": {
        "builtin-recursion": "fn copy(n: u8) { if n > 0 { copy(n - 1); } }",
        "three-level": "fn outer() { fn middle() { fn inner() {} } }",
        "shadow": "fn leaf() -> u8 { 1 }\nfn run(leaf: u8) -> u8\n    requires { leaf ≡ 1 }\n{ leaf }",
        "alias": {
            "lib.rt": "mod dep;\nuse dep::leaf as pick;\nfn run() { pick(); }",
            "dep.rt": "pub fn leaf() {}",
        },
        "re-export": {
            "lib.rt": "mod dep;\nmod api;\nfn run() { api::pick(); }",
            "api.rt": "pub use crate::dep::leaf as pick;",
            "dep.rt": "pub fn leaf() {}",
        },
        "broken": "fn leaf() {}\nfn run(n: u8)\n    requires { n ≡ \n{ leaf(); }",
    },
    "go": {
        "builtin-shadow": "package probe\nfunc close() {}\nfunc run() { close(); _ = len(\"x\") }",
        "relation-order": """package demo
type Reader struct{}
func (Reader) Read() {}
type Factory struct{}
func (Factory) First() Reader { return Reader{} }
func Run(xs []Reader, f Factory) {
    for _, r := range xs { r.Read() }
    r := f.First()
    r.Read()
}""",
        "three-level": "package p\nfunc outer() { middle := func() { inner := func() {}; _ = inner }; _ = middle }",
        "shadow": "package p\nfunc leaf() {}\nfunc run(leaf func()) { leaf() }",
        "alias": {
            "app.go": 'package p\nimport pick "example.com/probe/dep"\nfunc run() { pick.Leaf() }',
            "go.mod": "module example.com/probe\n\ngo 1.22",
            "dep/dep.go": "package dep\nfunc Leaf() {}",
        },
        "re-export": {
            "app.go": 'package p\nimport "example.com/probe/api"\nfunc run() { api.Leaf() }',
            "go.mod": "module example.com/probe\n\ngo 1.22",
            "api/api.go": 'package api\nimport "example.com/probe/dep"\nvar Leaf = dep.Leaf',
            "dep/dep.go": "package dep\nfunc Leaf() {}",
        },
        "broken": "package p\nfunc leaf() {}\nfunc run( { leaf()",
    },
    "jvm": {
        "relation-order": """class Entry {
    int min, count;
    int value() { return min; }
    int length() { return count; }
}
class Demo {
    int run(Entry data) {
        Runnable x = new Runnable() {
            public void run() { int f = data.min; int b = data.value(); }
        };
        return data.count + data.min + data.length() + data.value();
    }
}""",
        "helper-construction": {
            "app/AssetTest.java": """package app;
import model.Asset;
public class AssetTest {
    void alternate() { new Asset(); }
    void build() { new Asset(); }
    public void testDirect() {
        class Inner { void go() { new Asset(); } }
        build();
    }
    public void testHelper() {
        class Inner { void go() { alternate(); } }
        build();
    }
}""",
            "model/Asset.java": "package model; public class Asset {}",
        },
        "qualified-construction": {
            "app/AssetTest.java": """package app;
import model.Container;
public class AssetTest {
    public void testActual() {
        class Inner {
            void go() { new Container.Asset(); }
        }
        new Container.Asset();
    }
}""",
            "model/Container.java": "package model; public class Container { public static class Asset {} }",
        },
        "three-level": {"Probe.kt": "fun outer() { fun middle() { fun inner() {} } }"},
        "shadow": "class Probe { int leaf; int run(int leaf) { return leaf + this.leaf; } }",
        "alias": {
            "Probe.kt": "package app\nimport dep.leaf as pick\nfun run() = pick()",
            "Dep.kt": "package dep\nfun leaf() = 1",
        },
        "re-export": {
            "Probe.java": "class Probe { void run() { Api.leaf(); } }",
            "Api.java": "class Api extends Dep {}",
            "Dep.java": "class Dep { public static void leaf() {} }",
        },
        "broken": "class Probe { void leaf() {} void run( { leaf();",
    },
    "scala": {
        "three-level": "object Probe { def outer(): Unit = { def middle(): Unit = { def inner(): Unit = {} } } }",
        "shadow": "object Probe { def leaf(): Unit = {}; def run(leaf: () => Unit): Unit = leaf() }",
        "alias": {
            "Probe.scala": "import Dep.{leaf => pick}\nobject Probe { def run(): Unit = pick() }",
            "Dep.scala": "object Dep { def leaf(): Unit = {} }",
        },
        "re-export": {
            "Probe.scala": "object Probe { def run(): Unit = Api.leaf() }",
            "Api.scala": "object Api { export Dep.leaf }",
            "Dep.scala": "object Dep { def leaf(): Unit = {} }",
        },
        "broken": "object Probe { def leaf(): Unit = {}; def run( = leaf()",
    },
    "dotnet": {
        "three-level": "class Probe { void Outer() { void Middle() { void Inner() {} } } }",
        "shadow": "class Probe { void Leaf() {} void Run(System.Action Leaf) { Leaf(); this.Leaf(); } }",
        "alias": {
            "Probe.cs": "using Pick = Dep.Lib;\nclass Probe { void Run() { Pick.Leaf(); } }",
            "Dep.cs": "namespace Dep { public class Lib { public static void Leaf() {} } }",
        },
        "re-export": {
            "Probe.cs": "class Probe { void Run() { Pick.Leaf(); } }",
            "Api.cs": "global using Pick = Dep.Lib;",
            "Dep.cs": "namespace Dep { public class Lib { public static void Leaf() {} } }",
        },
        "broken": "class Probe { void Leaf() {} void Run( { Leaf();",
    },
    "swift": {
        "global-constructor": "class Request {}\nfunc run() { _ = Request() }",
        "three-level": "func outer() { func middle() { func inner() {} } }",
        "shadow": "func leaf() {}\nfunc run(_ leaf: () -> Void) { leaf() }",
        "alias": {
            "Probe.swift": "typealias Pick = Dep\nfunc run() { Pick.leaf() }",
            "Dep.swift": "enum Dep { static func leaf() {} }",
        },
        "re-export": {
            "Sources/App/App.swift": "import Api\nfunc run() { leaf() }",
            "Sources/Api/Api.swift": "@_exported import Dep",
            "Sources/Dep/Dep.swift": "public func leaf() {}",
        },
        "broken": "func leaf() {}\nfunc run( { leaf()",
    },
    "c_family": {
        "three-level": "void outer() { auto middle = [] { auto inner = [] {}; }; }",
        "shadow": "void leaf() {}\nvoid run(void (*leaf)()) { leaf(); ::leaf(); }",
        "alias": {
            "app.cpp": '#include "dep.hpp"\nnamespace Pick = Dep;\nvoid run() { Pick::leaf(); }',
            "dep.hpp": "namespace Dep { inline void leaf() {} }",
        },
        "re-export": {
            "app.cpp": '#include "api.hpp"\nvoid run() { Api::leaf(); }',
            "api.hpp": '#include "dep.hpp"\nnamespace Api { using Dep::leaf; }',
            "dep.hpp": "namespace Dep { inline void leaf() {} }",
        },
        "broken": "void leaf() {}\nvoid run( { leaf();",
    },
    "php": {
        "three-level": "<?php\nfunction outer() { function middle() { function inner() {} } }",
        "shadow": "<?php\nfunction leaf() {}\nfunction run(callable $leaf) { $leaf(); leaf(); }",
        "alias": {
            "app.php": "<?php\nnamespace App;\nuse function Dep\\leaf as pick;\nfunction run() { pick(); }",
            "dep.php": "<?php\nnamespace Dep;\nfunction leaf() {}",
        },
        "re-export": {
            "app.php": "<?php\nuse function Api\\leaf;\nfunction run() { leaf(); }",
            "api.php": "<?php\nnamespace Api;\nuse function Dep\\leaf as pick;\nfunction leaf() { pick(); }",
            "dep.php": "<?php\nnamespace Dep;\nfunction leaf() {}",
        },
        "broken": "<?php\nfunction leaf() {}\nfunction run( { leaf();",
    },
    "ruby": {
        "three-level": "def outer\n  def middle\n    def inner\n    end\n  end\nend",
        "shadow": "def leaf; 1; end\ndef run(leaf); leaf + leaf(); end",
        "alias": {
            "app.rb": "require_relative 'dep'\nPick = Dep\ndef run; Pick.leaf; end",
            "dep.rb": "module Dep\n  def self.leaf; 1; end\nend",
        },
        "re-export": {
            "app.rb": "require_relative 'api'\ndef run; Api.leaf; end",
            "api.rb": "require_relative 'dep'\nmodule Api\n  extend Dep\nend",
            "dep.rb": "module Dep\n  def leaf; 1; end\nend",
        },
        "broken": "def leaf; 1; end\ndef run(\n  leaf",
    },
    "dart": {
        "three-level": "void outer() { void middle() { void inner() {} } }",
        "shadow": "void leaf() {}\nvoid run(void Function() leaf) { leaf(); }",
        "alias": {
            "app.dart": "import 'dep.dart' as pick;\nvoid run() { pick.leaf(); }",
            "dep.dart": "void leaf() {}",
        },
        "re-export": {
            "app.dart": "import 'api.dart';\nvoid run() { leaf(); }",
            "api.dart": "export 'dep.dart' show leaf;",
            "dep.dart": "void leaf() {}",
        },
        "broken": "void leaf() {}\nvoid run( { leaf();",
    },
    "blood": {
        "three-level": "namespace app.core.inner\nstruct Box { n: i32, }\ntrait Readable { fn read(value: Self) -> i32; }\nimpl Readable for Box { fn read(value: Self) -> i32 { value.n } }",
        "shadow": "namespace app\nfn leaf() -> i32 { 1 }\nfn run(leaf: i32) -> i32 { leaf }",
        "alias": {
            "probe.blood": "namespace app\ntype Pick = dep.Token\nfn run(x: Pick) -> i32 { x.n }",
            "dep.blood": "namespace dep\nstruct Token { n: i32, }",
        },
        "re-export": {
            "probe.blood": "namespace app\nfn run(x: api.Pick) -> i32 { x.n }",
            "api.blood": "namespace api\ntype Pick = dep.Token",
            "dep.blood": "namespace dep\nstruct Token { n: i32, }",
        },
        "broken": "namespace app\nfn leaf() -> i32 { 1 }\nfn run( -> i32 { leaf(",
    },
    "shell": {
        "three-level": "outer() { middle() { inner() { :; }; }; }",
        "shadow": 'leaf() { :; }\nrun() { local leaf=1; leaf; echo "$leaf"; }',
        "alias": {
            "app.sh": "source ./dep.sh\nalias pick=leaf\nrun() { pick; }",
            "dep.sh": "leaf() { :; }",
        },
        "re-export": {
            "app.sh": "source ./api.sh\nrun() { leaf; }",
            "api.sh": "source ./dep.sh",
            "dep.sh": "leaf() { :; }",
        },
        "broken": "leaf() { :; }\nrun() { leaf;",
    },
    "lisp": {
        "three-level": "(ns probe)\n(defn outer [] (letfn [(middle [] (letfn [(inner [] nil)] nil))] nil))",
        "shadow": "(ns probe)\n(defn leaf [] 1)\n(defn run [leaf] (leaf))",
        "alias": {
            "app.clj": "(ns app (:require [dep :as pick]))\n(defn run [] (pick/leaf))",
            "dep.clj": "(ns dep)\n(defn leaf [] 1)",
        },
        "re-export": {
            "app.clj": "(ns app (:require [api :as a]))\n(defn run [] (a/leaf))",
            "api.clj": "(ns api (:require [dep :as d]))\n(def leaf d/leaf)",
            "dep.clj": "(ns dep)\n(defn leaf [] 1)",
        },
        "broken": "(ns probe)\n(defn leaf [] 1)\n(defn run [] (leaf)",
    },
    "beam": {
        "three-level": "defmodule Outer do\n  defmodule Middle do\n    def inner(), do: :ok\n  end\nend",
        "shadow": "defmodule Probe do\n  def leaf(), do: 1\n  def run(leaf), do: {leaf, leaf()}\nend",
        "alias": {
            "app.ex": "defmodule App do\n  alias Dep, as: Pick\n  def run(), do: Pick.leaf()\nend",
            "dep.ex": "defmodule Dep do\n  def leaf(), do: :ok\nend",
        },
        "re-export": {
            "app.ex": "defmodule App do\n  def run(), do: Api.leaf()\nend",
            "api.ex": "defmodule Api do\n  defdelegate leaf(), to: Dep\nend",
            "dep.ex": "defmodule Dep do\n  def leaf(), do: :ok\nend",
        },
        "broken": "defmodule Probe do\n  def leaf(), do: :ok\n  def run(, do: leaf()",
    },
    "legacy": {
        "three-level": "module probe\ncontains\n  subroutine middle()\n  contains\n    subroutine inner()\n    end subroutine inner\n  end subroutine middle\nend module probe",
        "shadow": "module probe\n  integer :: leaf\ncontains\n  subroutine run(leaf)\n    integer :: leaf\n    print *, leaf\n  end subroutine\nend module",
        "alias": {
            "app.f90": "program app\n  use dep, only: pick => leaf\n  call pick()\nend program",
            "dep.f90": "module dep\ncontains\n  subroutine leaf()\n  end subroutine\nend module",
        },
        "re-export": {
            "app.f90": "program app\n  use api\n  call pick()\nend program",
            "api.f90": "module api\n  use dep, only: pick => leaf\n  public :: pick\nend module",
            "dep.f90": "module dep\ncontains\n  subroutine leaf()\n  end subroutine\nend module",
        },
        "broken": "module probe\ncontains\n  subroutine run(\n    call leaf(",
    },
    "verilog": {
        "three-level": "module probe;\n  class Middle;\n    function void inner(); endfunction\n  endclass\nendmodule",
        "shadow": "module probe;\n  int leaf;\n  task run(input int leaf); $display(leaf); endtask\nendmodule",
        "alias": {
            "app.sv": "module app;\n  import dep::token;\n  typedef token pick;\n  pick value;\nendmodule",
            "dep.sv": "package dep; typedef int token; endpackage",
        },
        "re-export": {
            "app.sv": "module app;\n  import api::*;\n  token value;\nendmodule",
            "api.sv": "package api;\n  import dep::token;\n  export dep::token;\nendpackage",
            "dep.sv": "package dep; typedef int token; endpackage",
        },
        "broken": "module probe;\n  task leaf(); endtask\n  task run( leaf();",
    },
    "hcl": {
        "three-level": "locals {\n  outer = {\n    middle = {\n      inner = 1\n    }\n  }\n}",
        "shadow": 'locals {\n  leaf = "outer"\n  values = [for leaf in ["inner"] : [leaf, local.leaf]]\n}',
        "alias": {
            "main.tf": 'provider "aws" {\n  alias = "west"\n  region = "us-west-1"\n}\nmodule "pick" {\n  source = "./dep"\n  providers = { aws = aws.west }\n}',
            "dep/main.tf": 'data "aws_region" "current" {}',
        },
        "re-export": {
            "main.tf": 'module "api" {\n  source = "./api"\n}\noutput "result" {\n  value = module.api.pick\n}',
            "api/main.tf": 'module "dep" {\n  source = "../dep"\n}\noutput "pick" {\n  value = module.dep.leaf\n}',
            "dep/main.tf": 'output "leaf" {\n  value = "ok"\n}',
        },
        "broken": "locals {\n  leaf = 1\n  run = local.\n",
    },
    "yaml": {
        "three-level": "outer:\n  middle:\n    inner:\n      value: true",
        "shadow": "outer: &leaf 1\nbefore: *leaf\nmiddle:\n  inner: &leaf 2\n  after: *leaf",
        "alias": "defaults: &leaf\n  image: sample\njobs:\n  run: *leaf",
        "re-export": {
            "app.yml": "openapi: 3.0.3\ncomponents:\n  schemas:\n    Result:\n      $ref: './api.yml#/Pick'",
            "api.yml": "Pick:\n  $ref: './dep.yml#/Leaf'",
            "dep.yml": "Leaf:\n  type: integer",
        },
        "broken": "leaf: 1\nrun: [2,",
    },
    "markup": {
        "three-level": '<root><outer><middle><inner id="leaf"/></middle></outer></root>',
        "shadow": '<root xmlns:p="urn:outer"><p:leaf/><inner xmlns:p="urn:inner"><p:leaf/></inner></root>',
        "alias": {
            "app.xml": '<project><import file="dep.xml" as="pick"/><target name="run" depends="pick.leaf"/></project>',
            "dep.xml": '<project name="dep"><target name="leaf"/></project>',
        },
        "re-export": {
            "app.xml": '<project><import file="api.xml"/><target name="run" depends="leaf"/></project>',
            "api.xml": '<project name="api"><import file="dep.xml"/></project>',
            "dep.xml": '<project name="dep"><target name="leaf"/></project>',
        },
        "broken": "<root><leaf/><run></root>",
    },
    "data": {
        "three-level": 'syntax = "proto3";\nmessage Outer { message Middle { message Inner {} } }',
        "shadow": 'syntax = "proto3";\nmessage Leaf {}\nmessage Probe { message Leaf {} Leaf value = 1; }',
        "alias": {
            "app.sql": "CREATE VIEW result AS SELECT pick.id FROM leaf AS pick;",
            "dep.sql": "CREATE TABLE leaf (id INT);",
        },
        "re-export": {
            "app.proto": 'syntax = "proto3";\nimport "api.proto";\nmessage Run { Leaf value = 1; }',
            "api.proto": 'syntax = "proto3";\nimport public "dep.proto";',
            "dep.proto": 'syntax = "proto3";\nmessage Leaf {}',
        },
        "broken": 'syntax = "proto3";\nmessage Leaf {}\nmessage Run { Leaf value = ;',
    },
    "scientific": {
        "three-level": "function outer()\n    function middle()\n        function inner()\n        end\n    end\nend",
        "shadow": "leaf() = 1\nfunction run(leaf)\n    leaf()\nend",
        "alias": {
            "app.jl": 'include("Dep.jl")\nimport .Dep: leaf as pick\nrun() = pick()',
            "Dep.jl": "module Dep\nleaf() = 1\nend",
        },
        "re-export": {
            "app.jl": 'include("Api.jl")\nusing .Api\nrun() = leaf()',
            "Api.jl": 'module Api\ninclude("Dep.jl")\nusing .Dep: leaf\nexport leaf\nend',
            "Dep.jl": "module Dep\nleaf() = 1\nend",
        },
        "broken": "leaf() = 1\nfunction run(\n    leaf(",
    },
    "scripting": {
        "three-level": "local function outer()\n  local function middle()\n    local function inner() end\n  end\nend",
        "shadow": "local function leaf() end\nlocal function run(leaf) leaf() end",
        "alias": {
            "app.lua": 'local pick = require("dep")\nfunction run() pick.leaf() end',
            "dep.lua": "local function leaf() end\nreturn {leaf = leaf}",
        },
        "re-export": {
            "app.lua": 'local api = require("api")\nfunction run() api.pick() end',
            "api.lua": 'local dep = require("dep")\nreturn {pick = dep.leaf}',
            "dep.lua": "local function leaf() end\nreturn {leaf = leaf}",
        },
        "broken": "function leaf() end\nfunction run( leaf()",
    },
    "functional": {
        "three-level": "module Probe where\nouter = ()\n  where\n    middle = ()\n      where\n        inner = ()",
        "shadow": "module Probe where\nleaf = 1\nrun leaf = leaf",
        "alias": {
            "App.hs": "module App where\nimport qualified Dep as Pick\nrun = Pick.leaf",
            "Dep.hs": "module Dep where\nleaf = 1",
        },
        "re-export": {
            "App.hs": "module App where\nimport Api\nrun = leaf",
            "Api.hs": "module Api (module Dep) where\nimport Dep",
            "Dep.hs": "module Dep where\nleaf = 1",
        },
        "broken": "module Probe where\nleaf = 1\nrun = (leaf",
    },
    "automation": {
        "three-level": "*** Keywords ***\nOuter\n    IF    True\n        FOR    ${item}    IN    a    b\n            Log    ${item}\n        END\n    END",
        "shadow": "*** Variables ***\n${leaf}    outer\n*** Keywords ***\nRun\n    [Arguments]    ${leaf}\n    Log    ${leaf}",
        "alias": {
            "app.robot": "*** Settings ***\nLibrary    Collections    AS    Pick\n*** Test Cases ***\nRun\n    @{items}=    Create List    item\n    Pick.Get From List    ${items}    0"
        },
        "re-export": {
            "app.robot": "*** Settings ***\nResource    api.resource\n*** Test Cases ***\nRun\n    Leaf",
            "api.resource": "*** Settings ***\nResource    dep.resource",
            "dep.resource": "*** Keywords ***\nLeaf\n    No Operation",
        },
        "broken": "*** Keywords ***\nLeaf\n    No Operation\nRun\n    IF    True\n        Leaf",
    },
    "zig": {
        "three-level": "const Outer = struct { const Middle = struct { fn inner() void {} }; };",
        "shadow": "const Left = struct { fn leaf() void {} };\nconst Right = struct { fn leaf() void {} fn run() void { leaf(); Left.leaf(); } };",
        "alias": {
            "app.zig": 'const Pick = @import("dep.zig");\npub fn run() void { Pick.leaf(); }',
            "dep.zig": "pub fn leaf() void {}",
        },
        "re-export": {
            "app.zig": 'const Api = @import("api.zig");\npub fn run() void { Api.pick(); }',
            "api.zig": 'pub const pick = @import("dep.zig").leaf;',
            "dep.zig": "pub fn leaf() void {}",
        },
        "broken": "fn leaf() void {}\nfn run( void { leaf();",
    },
    "solidity": {
        "three-level": "contract Probe { function run() public pure { if (true) { uint x = 1; } } }",
        "shadow": "contract Probe { uint leaf; function run(uint leaf) public pure returns (uint) { return leaf; } }",
        "alias": {
            "App.sol": 'import {Dep as Pick} from "./Dep.sol";\ncontract App { function run() public { Pick.leaf(); } }',
            "Dep.sol": "library Dep { function leaf() internal {} }",
        },
        "re-export": {
            "App.sol": 'import "./Api.sol";\ncontract App { function run() public { Dep.leaf(); } }',
            "Api.sol": 'import "./Dep.sol";',
            "Dep.sol": "library Dep { function leaf() internal {} }",
        },
        "broken": "contract Probe { function leaf() public {} function run( { leaf();",
    },
    "apex": {
        "three-level": "public class Probe { public class Middle { public void inner() {} } }",
        "shadow": "public class Probe { Integer leaf; public Integer run(Integer leaf) { return this.leaf + leaf; } }",
        "alias": "public class Probe { public List<AggregateResult> run() { return [SELECT COUNT(Id) amount FROM Account]; } }",
        "re-export": {
            "Probe.cls": "public class Probe { public void run() { Api.leaf(); } }",
            "Api.cls": "public class Api { public static void leaf() { Dep.leaf(); } }",
            "Dep.cls": "public class Dep { public static void leaf() {} }",
        },
        "broken": "public class Probe { void leaf() {} void run( { leaf();",
    },
    "pascal": {
        "three-level": "program Probe;\nprocedure Outer;\n  procedure Middle;\n    procedure Inner;\n    begin end;\n  begin end;\nbegin end;\nbegin end.",
        "shadow": "program Probe;\nvar leaf: integer;\nprocedure Run(leaf: integer);\nbegin WriteLn(leaf); end;\nbegin end.",
        "alias": {
            "Probe.pas": "program Probe;\nuses Dep;\ntype Pick = Dep.Token;\nvar item: Pick;\nbegin end.",
            "Dep.pas": "unit Dep;\ninterface\ntype Token = integer;\nimplementation\nend.",
        },
        "re-export": {
            "Probe.pas": "program Probe;\nuses Api;\nvar item: Api.Pick;\nbegin end.",
            "Api.pas": "unit Api;\ninterface\nuses Dep;\ntype Pick = Dep.Token;\nimplementation\nend.",
            "Dep.pas": "unit Dep;\ninterface\ntype Token = integer;\nimplementation\nend.",
        },
        "broken": "program Probe;\nprocedure Leaf;\nbegin end;\nbegin Leaf(",
    },
    "qml": {
        "three-level": "import QtQuick\nItem { function outer() { function middle() { function inner() {} } } }",
        "shadow": "import QtQuick\nItem { id: root; property int leaf: 1; function run(leaf) { return leaf + root.leaf } }",
        "alias": {
            "Probe.qml": 'import QtQuick\nimport "dep" as Pick\nItem { Pick.Leaf {} }',
            "dep/Leaf.qml": "import QtQuick\nItem {}",
        },
        "re-export": {
            "Probe.qml": 'import QtQuick\nimport "api" as Api\nItem { Api.Pick {} }',
            "api/Pick.qml": 'import "../dep" as Dep\nDep.Leaf {}',
            "dep/Leaf.qml": "import QtQuick\nItem {}",
        },
        "broken": "import QtQuick\nItem { function leaf() {} function run( { leaf()",
    },
}


if __name__ == "__main__":
    for family, case, files in fixtures():
        print(json.dumps({"family": family, "id": case, "files": files}))
