"""Compare compiler-visible names or bindings with both graph routes.

Run with --bin-dir DIR --image TAG for the rename checks. Add --calls to check
redirected callers instead. Uses a local Debian tools image with network disabled. Only generated input goes into each compiler container.
"""
import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile

from updates import environment, run


@dataclass(frozen=True)
class Probe:
    filename: str
    reference: str
    source: str
    command: str
    pattern: str = r"^([a-z]+)$"
    fold_case: bool = False


VERILOG = """module probe;
function integer east;
  input integer value;
  begin east = value + 1; end
endfunction
function integer west;
  input integer value;
  begin west = value + 2; end
endfunction
integer result;
initial begin result = east(1) + west(2); end
endmodule
"""
VVP_SCOPE = r'\.scope (?:auto)?function[^,]*, "([^"]+)"'

CASES = {
    "Erlang": Probe("probe.erl", "Erlang BEAM exports", """-module(probe).
-export([east/1, west/1]).
east(Value) -> Value + 1.
west(Value) -> Value + 2.
""", """erlc probe.erl
erl +S 1 -noshell -eval 'lists:foreach(fun({N,1}) when N /= module_info -> io:format("~s~n",[N]); (_) -> ok end, probe:module_info(exports)), halt().'"""),
    "Elixir": Probe("probe.ex", "Elixir compiled module functions", """defmodule Probe do
  def east(value), do: value + 1
  def west(value), do: value + 2
end
""", """elixir --erl '+S 1' -r probe.ex -e 'for {name, 1} <- Probe.__info__(:functions), do: IO.puts(name)'"""),
    "Scala": Probe("Probe.scala", "scalac and javap", """class Probe {
  def east(value: Int): Int = value + 1
  def west(value: Int): Int = value + 2
}
""", "scalac Probe.scala; javap -public Probe", r"public int (\w+)\(int\);"),
    "Clojure": Probe("probe.clj", "Clojure public function vars", """(ns probe)
(defn east [value] (+ value 1))
(defn west [value] (+ value 2))
""", """clojure -e '(do (load-file "probe.clj") (doseq [[n v] (ns-publics (symbol "probe")) :when (fn? @v)] (println n)))'"""),
    "Common Lisp": Probe("probe.lisp", "SBCL package functions", """(defpackage :probe (:use :cl))
(in-package :probe)
(defun east (value) (+ value 1))
(defun west (value) (+ value 2))
""", """sbcl --noinform --non-interactive --load probe.lisp --eval '(do-symbols (s :probe) (when (and (eq (symbol-package s) (find-package :probe)) (fboundp s)) (write-line (symbol-name s))))'""",
                         r"^([A-Z]+)$", True),
    "Fortran": Probe("probe.f90", "gfortran object symbols", """integer function east(value)
  integer :: value
  east = value + 1
end function east
integer function west(value)
  integer :: value
  west = value + 2
end function west
""", "gfortran -c probe.f90; nm -g --defined-only probe.o", r" T (\w+)_$", True),
    "COBOL": Probe("probe.cob", "GnuCOBOL object entry points", """       IDENTIFICATION DIVISION.
       PROGRAM-ID. EAST.
       PROCEDURE DIVISION.
           GOBACK.
       END PROGRAM EAST.
       IDENTIFICATION DIVISION.
       PROGRAM-ID. WEST.
       PROCEDURE DIVISION.
           GOBACK.
       END PROGRAM WEST.
""", "cobc -c probe.cob; nm -g --defined-only probe.o", r" T ([A-Z]+)$", True),
    "OCaml": Probe("probe.ml", "ocamlc inferred interface", """let east value = value + 1
let west value = value + 2
""", "ocamlc -i probe.ml", r"^val (\w+) : int -> int$"),
    "Haskell": Probe("Probe.hs", "GHC type signatures", """module Probe where
east value = value + 1
west value = value + 2
""", "ghc -v0 -fno-code -ddump-types Probe.hs", r"^\s+([a-z]+) :: .* -> "),
    "Pascal": Probe("probe.pas", "Free Pascal object symbols", """program Probe;
function east(value: integer): integer;
begin
  east := value + 1;
end;
function west(value: integer): integer;
begin
  west := value + 2;
end;
begin
  writeln(east(1) + west(2));
end.
""", "fpc -Cn probe.pas; nm --defined-only probe.o", r" [Tt] \S+_\$\$_([A-Z]+)\$", True),
    "Verilog": Probe("probe.v", "Icarus Verilog VVP function scopes", VERILOG,
                     "iverilog -g2005 -o probe.vvp probe.v; cat probe.vvp", VVP_SCOPE),
    "SystemVerilog": Probe("probe.sv", "Icarus SystemVerilog VVP function scopes", """module probe;
function automatic int east(input int value);
  return value + 1;
endfunction
function automatic int west(input int value);
  return value + 2;
endfunction
int result;
initial begin result = east(1) + west(2); end
endmodule
""", "iverilog -g2012 -o probe.vvp probe.sv; cat probe.vvp", VVP_SCOPE),
}


# Each named consumer forwards to a distinct leaf. In the second fixture only
# the consumer bodies change. Read the compiler's call operands where possible,
# or execute both consumers with distinct leaf return markers.
PAIR = r"^(pickup|deliver)\s+(east|west)\s*$"


def hdl_calls(language):
    probe = CASES[language]
    functions = probe.source[probe.source.index("function "):probe.source.rindex("endfunction") + 11]
    callers = functions.replace("east", "pickup").replace("west", "deliver")
    callers = callers.replace("value + 1", "LEFT(value)").replace("value + 2", "RIGHT(value)")
    source = probe.source.replace(functions, functions + "\n" + callers)
    source = source.replace("east(1) + west(2)", "pickup(1) + deliver(2)")
    return Probe(probe.filename, f"Icarus {language} VVP call operands", source, probe.command,
                 r"^TD_probe\.(pickup|deliver) ;\n(?:[ \t]+.*\n)*?[ \t]+%callf/vec4 TD_probe\.(\w+),")


def cobol_calls():
    def program(name, body):
        return f"""       IDENTIFICATION DIVISION.
       PROGRAM-ID. {name}.
       PROCEDURE DIVISION.
{body}
           GOBACK.
       END PROGRAM {name}.
"""
    source = program("PROBE", """           CALL 'PICKUP'
           CALL 'DELIVER'""")
    for caller, target in (("PICKUP", "LEFT"), ("DELIVER", "RIGHT")):
        source += program(caller, f"""           DISPLAY '{caller} ' WITH NO ADVANCING
           CALL '{target}'""")
    for leaf in ("EAST", "WEST"):
        source += program(leaf, f"           DISPLAY '{leaf}'")
    return Probe("probe.cob", "GnuCOBOL static call execution", source,
                 "cobc -static -x probe.cob; ./probe", PAIR, True)


CALLS = {
    "Verilog": hdl_calls("Verilog"),
    "SystemVerilog": hdl_calls("SystemVerilog"),
    "Erlang": Probe("probe.erl", "BEAM runtime leaf atoms", """-module(probe).
-export([pickup/1, deliver/1]).
east(_) -> east.
west(_) -> west.
pickup(Value) -> LEFT(Value).
deliver(Value) -> RIGHT(Value).
""", """erlc probe.erl
erl +S 1 -noshell -eval 'io:format("pickup ~s~ndeliver ~s~n",[probe:pickup(1),probe:deliver(1)]), halt().'""", PAIR),
    "Elixir": Probe("probe.ex", "Elixir runtime leaf atoms", """defmodule Probe do
  def east(_), do: :east
  def west(_), do: :west
  def pickup(value), do: LEFT(value)
  def deliver(value), do: RIGHT(value)
end
""", """elixir --erl '+S 1' -r probe.ex -e 'IO.puts("pickup #{Probe.pickup(1)}"); IO.puts("deliver #{Probe.deliver(1)}")'""", PAIR),
    "Scala": Probe("Probe.scala", "scalac and javap invocation operands", """class Probe {
  def east(value: Int): Int = value + 1
  def west(value: Int): Int = value + 2
  def pickup(value: Int): Int = LEFT(value)
  def deliver(value: Int): Int = RIGHT(value)
}
""", "scalac Probe.scala; javap -c Probe",
                   r"public int (pickup|deliver)\(int\);\n(?: +.*\n)*? +.*invokevirtual.*// Method (\w+):"),
    "Clojure": Probe("probe.clj", "Clojure rebound leaf vars", CASES["Clojure"].source + """(defn pickup [value] (LEFT value))
(defn deliver [value] (RIGHT value))
""", """clojure -e '(do (load-file "probe.clj")
(with-redefs [probe/east (constantly "east") probe/west (constantly "west")]
(println "pickup" (probe/pickup 1)) (println "deliver" (probe/deliver 1))))'""", PAIR),
    "Common Lisp": Probe("probe.lisp", "SBCL rebound leaf functions", CASES["Common Lisp"].source + """(defun pickup (value) (LEFT value))
(defun deliver (value) (RIGHT value))
""", """sbcl --noinform --non-interactive --load probe.lisp --eval '(progn
(setf (symbol-function (quote probe::east)) (constantly "east")
      (symbol-function (quote probe::west)) (constantly "west"))
(format t "pickup ~A~%deliver ~A~%" (probe::pickup 1) (probe::deliver 1)))'""", PAIR, True),
    "Fortran": Probe("probe.f90", "gfortran lowered call expressions", CASES["Fortran"].source + """integer function pickup(value)
  integer :: value, east, west
  pickup = LEFT(value)
end function pickup
integer function deliver(value)
  integer :: value, east, west
  deliver = RIGHT(value)
end function deliver
""", "gfortran -c -fdump-tree-original=dump probe.f90; cat dump",
                     r"__result_(pickup|deliver) = (\w+) \(", True),
    "COBOL": cobol_calls(),
    "OCaml": Probe("probe.ml", "OCaml runtime leaf results", """let east _ = "east"
let west _ = "west"
let pickup value = LEFT value
let deliver value = RIGHT value
""", """ocamlc -c probe.ml
echo 'let () = Printf.printf "pickup %s\\ndeliver %s\\n" (Probe.pickup 1) (Probe.deliver 1)' > run.ml
ocamlc -o run probe.cmo run.ml; ./run""", PAIR),
    "Haskell": Probe("Probe.hs", "GHC runtime leaf results", """module Probe where
east _ = "east"
west _ = "west"
pickup value = LEFT value
deliver value = RIGHT value
""", """ghc -v0 Probe.hs -e 'putStrLn ("pickup " ++ pickup 1 ++ "\\ndeliver " ++ deliver 1)'""", PAIR),
    "Pascal": Probe("probe.pas", "Free Pascal runtime leaf results", """program Probe;
function east(value: integer): string;
begin
  east := 'east';
end;
function west(value: integer): string;
begin
  west := 'west';
end;
function pickup(value: integer): string;
begin
  pickup := LEFT(value);
end;
function deliver(value: integer): string;
begin
  deliver := RIGHT(value);
end;
begin
  writeln('pickup ', pickup(1));
  writeln('deliver ', deliver(1));
end.
""", "fpc probe.pas; ./probe", PAIR, True),
}


def inspect_calls(bin_dir, image, language, probe, checks):
    for case, left, right in (("direct", "east", "west"), ("redirect", "west", "east")):
        source = probe.source.replace("LEFT", left).replace("RIGHT", right)
        if language == "COBOL":
            source = source.upper()
        output = execute(image, probe, source)
        expected = sorted(re.findall(probe.pattern, output.lower() if probe.fold_case else output, re.MULTILINE))
        if expected != [("deliver", right), ("pickup", left)]:
            raise ValueError(f"unexpected {probe.reference} result: {output[:1000]}")
        checks.append(compare(bin_dir, language, probe, source, case, "CALLS", expected))


def execute(image, probe, source):
    command = f"cat > {probe.filename}\n{probe.command}"
    return subprocess.run(
        ["docker", "run", "--rm", "-i", "--pull=never", "--network=none", "--workdir=/tmp",
         "--entrypoint=sh", image, "-ec", command], input=source.encode(),
        capture_output=True, check=True, timeout=120).stdout.decode()


def native(image, probe, source):
    output = execute(image, probe, source)
    names = re.findall(probe.pattern, output, re.MULTILINE)
    if len(names) != 2 or len(set(names)) != 2:
        raise ValueError(f"{probe.reference} did not produce two distinct names: {output[:800]}")
    return sorted(n.lower() if probe.fold_case else n for n in names)


def snapshots(bin_dir, name, source, case):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = environment(bin_dir / "standalone-graph", root)
        repo = root / "project"
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)
        (repo / name).write_text(source, encoding="utf-8")
        run(env, "git", "-C", repo, "add", "-f", name)
        run(env, "git", "-C", repo, "commit", "-qm", case)
        tree = run(env, "git", "-C", repo, "rev-parse", "HEAD^{tree}").decode().strip()
        rows = {}
        for route in ("old", "repeat", "next"):
            data = run(dict(env, ENTIRE_GRAPH_NEXT="all" if route == "next" else "off"),
                       bin_dir / "entire-graph", "snapshot", "--repo", repo, "--format",
                       "ndjson", "--profile", "full", "--workers", "2", "--no-cache")
            if json.loads(data.split(b"\n", 1)[0]).get("tree") != tree:
                raise ValueError("snapshot used a different tree")
            rows[route] = data
        return tree, rows


def callable_kind(language):
    return {"COBOL": "program", "Elixir": "method", "Scala": "method"}.get(language, "function")


def projected(data, language, probe, kind):
    rows = list(map(json.loads, data.splitlines()))
    if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
        raise ValueError(f"incomplete {language} snapshot: {rows[-1]}")
    if kind == "CALLS":
        symbols = {r["id"]: r["name"].lower() if probe.fold_case else r["name"]
                   for r in rows if r.get("record_type") == "symbol"
                   and r["language"] == language and r["kind"] == callable_kind(language)}
        return sorted((symbols[r["from_id"]], symbols.get(r["to_id"], r["to_id"])) for r in rows
                      if r.get("type") == "CALLS" and symbols.get(r["from_id"]) in ("pickup", "deliver"))
    names = [r["name"] for r in rows if r.get("record_type") == "symbol"
             and r["language"] == language and r["kind"] == kind]
    # The native symbol table has its own ordering. Keep duplicate definitions.
    return sorted(n.lower() if probe.fold_case else n for n in names)


def compare(bin_dir, language, probe, source, case, kind, expected):
    tree, rows = snapshots(bin_dir, probe.filename, source, case)
    old, new = (projected(rows[k], language, probe, kind) for k in ("old", "next"))
    return dict(
        case=case, tree=tree, kind=kind, expected=expected, old=old, next=new,
        sha256={k: hashlib.sha256(v).hexdigest() for k, v in rows.items()},
        old_stable=rows["old"] == rows["repeat"], ordered_match=rows["old"] == rows["next"],
        old_correct=old == expected, next_correct=new == expected,
    )


def inspect(bin_dir, image, language, probe, checks):
    kind = callable_kind(language)
    renamed = probe.source.replace("east", "north").replace("EAST", "NORTH")
    for case, source in (("original", probe.source), ("rename", renamed)):
        expected = native(image, probe, source)
        if checks and len(set(expected) ^ set(checks[0]["expected"])) != 2:
            raise ValueError(f"expected exactly one renamed {kind} in native result: {expected}")
        checks.append(compare(bin_dir, language, probe, source, case, kind, expected))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--image", required=True, help="local Docker image containing the compilers")
    parser.add_argument("--language", action="append", choices=CASES)
    parser.add_argument("--calls", action="store_true", help="verify calls before and after swapping targets")
    args = parser.parse_args()
    cases, check = (CALLS, inspect_calls) if args.calls else (CASES, inspect)
    ok = True
    for language in dict.fromkeys(args.language or cases):
        probe = cases[language]
        row = dict(language=language, reference=probe.reference, checks=[])
        try:
            check(args.bin_dir.resolve(), args.image, language, probe, row["checks"])
            clean = all(c["old_stable"] and c["ordered_match"] and c["old_correct"]
                        and c["next_correct"] for c in row["checks"])
            row["status"] = "pass" if clean else "difference"
        except (OSError, subprocess.SubprocessError, ValueError) as exc:
            unavailable = isinstance(exc, FileNotFoundError)
            if isinstance(exc, subprocess.CalledProcessError):
                unavailable = exc.returncode in (125, 127)
                row["stderr"] = (exc.stderr or b"")[-1200:].decode(errors="replace")
                row["stdout"] = (exc.stdout or b"")[-800:].decode(errors="replace")
            row.update(status="unavailable" if unavailable else "error", error=str(exc))
        print(json.dumps(row), flush=True)
        ok &= row["status"] == "pass"
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
