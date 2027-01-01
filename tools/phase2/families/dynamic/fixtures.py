"""Controlled fan-out workflow. The cancelled step is only mentioned as text."""
from typing import NamedTuple


class Fixture(NamedTuple):
    path: str
    command: str
    source: str
    image: str = "reference"


WORKFLOW = dict(sanitize=[], subtotal=["sanitize"], shipping=["sanitize"],
                journal=[], receipt=["journal"], cancelled=[],
                checkout=["subtotal", "shipping", "receipt"])


def workflow(start, marker, call, end, *, before="", after="checkout()", indent="    ",
             separator="\n"):
    parts = [before]
    for name, children in WORKFLOW.items():
        statements = [marker.replace("@", "@@+" + name)]
        statements.extend(call.replace("!", target) for target in children)
        if name == "receipt":
            statements.append(marker.replace("@", "cancelled()"))
        statements.append(marker.replace("@", "@@-" + name))
        parts.extend([start.replace("!", name), indent + (separator + indent).join(statements),
                      end.replace("!", name)])
    return "\n".join([*parts, after, ""])


def fixtures():
    for language, extension, command in [
        ("Bash", "bash", "bash"), ("Zsh", "zsh", "zsh -f"),
        ("PowerShell", "ps1", "pwsh -NoProfile -NonInteractive -File")
    ]:
        ps = language == "PowerShell"
        yield language, Fixture("probe." + extension, command + " probe." + extension,
                                workflow("function ! {" if ps else "!() {", 'echo "@"', "!", "}",
                                         after="checkout"),
                                "mcr.microsoft.com/powershell:latest" if ps else "reference")
    yield "Common Lisp", Fixture("probe.lisp", "sbcl --script probe.lisp",
                                 workflow("(defun ! ()", '(write-line "@")', "(!)", ")",
                                          after="(checkout)"))
    yield "Clojure", Fixture("probe.clj", "clojure probe.clj",
                             workflow("(defn ! []", '(println "@")', "(!)", ")",
                                      before="(ns workflow)", after="(checkout)"))
    yield "ClojureScript", Fixture("probe.cljs", """cd /opt/templates
node -e 'console.log(require("clojurescript").compile(require("fs").readFileSync("/tmp/probe.cljs","utf8")))'""",
                                   workflow("(defn ! []", '(println "@")', "(!)", ")",
                                            before="(ns workflow.probe)", after="(checkout)"), "templates")
    yield "Erlang", Fixture("probe.erl", """export ERL_FLAGS="+S 1:1"
erlc probe.erl >&2
erl -noshell -s probe checkout -s erlang halt""",
                            workflow("!() ->", 'io:format("@~n")', "!()", ".",
                                     before="-module(probe).\n-export([checkout/0]).", after="",
                                     separator=",\n"))
    yield "Elixir", Fixture("probe.exs", 'elixir --erl "+S 1:1" probe.exs',
                            workflow("  def !() do", 'IO.puts("@")', "!()", "  end",
                                     before="defmodule Probe do", after="end\nProbe.checkout()"))
    cobol = []
    for name in ["checkout", *(n for n in WORKFLOW if n != "checkout")]:
        cobol.extend(["identification division.", f"program-id. {name}.", "procedure division.",
                      f'display "@@+{name}"', *(f'call "{callee}"' for callee in WORKFLOW[name]),
                      f'display "@@-{name}"', "goback.", f"end program {name}."])
    yield "COBOL", Fixture("probe.cob", "cobc -free -x -o probe probe.cob && ./probe",
                           "".join("       " + s + "\n" for s in cobol))
    yield "Fortran", Fixture("probe.f90", "gfortran probe.f90 -o probe && ./probe",
                             workflow("subroutine !()", 'print *, "@"', "call !()", "end subroutine !",
                                      before="program probe\n  call checkout()\nend program probe", after=""))
    for language, ext, mode in [("Verilog", "v", "2005"), ("SystemVerilog", "sv", "2012")]:
        modules = []
        for name, children in WORKFLOW.items():
            modules.append(f"module {name};")
            modules.extend(f"  {child} u_{child}();" for child in children)
            modules.append("endmodule")
        yield language, Fixture("probe." + ext,
                                f"iverilog -g{mode} -s checkout -o image probe.{ext} && cat image",
                                "\n".join(modules) + "\n")
    yield "MATLAB", Fixture("probe.m", "octave-cli -q --eval 'probe();'",
                            workflow("function !()", "disp('@');", "!();", "end",
                                     before="function probe()\n  checkout();\nend", after=""))
    yield "Julia", Fixture("probe.jl", "julia --startup-file=no --threads=1 probe.jl",
                           workflow("function !()", 'println("@")', "!()", "end"), "julia:1.11-alpine")
    yield "R", Fixture("probe.R", "Rscript --vanilla probe.R",
                       workflow("! <- function() {", 'cat("@\\n")', "!()", "}"))
    yield "Lua", Fixture("probe.lua", "luajit", workflow("function !()", 'print("@")', "!()", "end"),
                         "local")
    yield "Perl", Fixture("probe.pl", "perl probe.pl",
                          workflow("sub ! {", "print '@', chr(10);", "!();", "}", after="checkout();"))
    yield "GDScript", Fixture("probe.gd", "godot3-server --no-window --script probe.gd",
                              workflow("func !():", 'print("@")', "!()", "", indent="\t",
                                       before="extends SceneTree",
                                       after="func _init():\n\tcheckout()\n\tquit()"))
    yield "DreamMaker", Fixture("probe.dm", "dotnet /opt/DMCompiler_linux-x64/DMCompiler.dll probe.dm",
                                "".join("/proc/" + name + "()\n" +
                                        "".join(f"    {child}()\n" for child in children) +
                                        "    return 1\n" for name, children in WORKFLOW.items()), "dm")
    yield "Haskell", Fixture("probe.hs", "runghc probe.hs",
                             workflow("! :: IO ()\n! = do", 'putStrLn "@"', "!", "",
                                      before="module Main where", after="main = checkout"))
    yield "OCaml", Fixture("probe.ml", "ocaml probe.ml",
                           workflow("let ! () =", 'print_endline "@"', "! ()", ";;",
                                    separator=";\n", after="let () = checkout ()"))
    yield "Robot Framework", Fixture(
        "probe.robot", "/opt/toolkit/bin/robot --output NONE --log NONE --report NONE probe.robot",
        workflow("!", "Log To Console    @", "!", "", after="",
                 before="*** Test Cases ***\nPurchase\n    checkout\n\n*** Keywords ***"))
    yield "Gherkin", Fixture("probe.feature", """/opt/toolkit/bin/python - <<'PYTHON'
from gherkin.parser import Parser
import json
def visit(obj):
    for kind, value in obj.items():
        if kind in ('scenario', 'feature'):
            print(json.dumps([kind, value['name'], value['location']['line']]))
        if not isinstance(value, dict):
            continue
        for child in value.get('children', []):
            visit(child)
visit(Parser().parse(open('probe.feature').read()))
PYTHON""", """Feature: Checkout
  Background:
    Given a shopping cart
  Scenario: Charge
    When I pay
    Then I get a receipt
  Rule: Delivery
    Scenario Outline: Estimate
      When I add <items> items
      Then I see a quote
      Examples:
        | items |
        | 1     |
        | 2     |
    Scenario: Cancel
      When I cancel
      Then there is no charge
""")


def idioms():
    """Preserve execution while introducing common equivalent invocation forms."""
    changes = {
        "Bash": [('    subtotal\n', '    amount="$(subtotal)"\n    echo "$amount"\n'),
                 ('    shipping\n', '    echo "total: $(shipping)"\n'),
                 ('    receipt\n', '    echo \'$(cancelled)\'\n    receipt\n')],
        "PowerShell": [('    subtotal\n', "    & 'subtotal'\n"),
                       ('    shipping\n', '    & "shipping"\n')],
        "Common Lisp": [('    (subtotal)', "    (funcall #'subtotal)"),
                        ('    (shipping)', "    (apply #'shipping nil)")],
        "Clojure": [('    (subtotal)', '    (apply subtotal [])'),
                    ('    (shipping)', '    (-> (shipping))')],
        "Erlang": [('    subtotal(),', '    F = fun subtotal/0,\n    F(),'),
                   ('    shipping(),', '    (fun shipping/0)(),')],
        "Elixir": [('    subtotal()', '    apply(__MODULE__, :subtotal, [])'),
                   ('    shipping()', '    __MODULE__.shipping()')],
        "Fortran": [('    call subtotal()', '    CALL SUBTOTAL()'),
                    ('    call shipping()', '    call &\n      shipping()')],
        "MATLAB": [('    subtotal();', '    feval(@subtotal);'),
                   ('    shipping();', '    shipping;')],
        "R": [('    subtotal()', '    do.call("subtotal", list())'),
              ('    shipping()', '    (shipping)()')],
        "Julia": [('    subtotal()', '    (subtotal)()'),
                  ('    shipping()', '    Base.invokelatest(shipping)')],
        "Lua": [('    subtotal()', '    local calc = subtotal\n    calc();'),
                ('    shipping()', '    (shipping)()')],
        "Perl": [('    subtotal();', '    &subtotal;'),
                 ('    shipping();', '    shipping;')],
        "GDScript": [('    subtotal()', '    call("subtotal")'),
                     ('    shipping()', '    self.shipping()')],
        "Haskell": [('    subtotal\n', '    (subtotal)\n'),
                    ('    shipping\n', '    let send = shipping\n    send\n')],
        "OCaml": [('    subtotal ();', '    () |> subtotal;'),
                  ('    shipping ();', '    let send = shipping in send ();')],
        "Robot Framework": [('    subtotal\n', '    IF    True    subtotal\n'),
                            ('    shipping\n', '    BuiltIn.Run Keyword    shipping\n'),
                            ('    receipt\n', '    IF    True    receipt    ELSE    No Operation\n')],
        "ClojureScript": [('    (subtotal)', '    (when true (subtotal))'),
                          ('    (shipping)', '    (-> (shipping))')],
        "COBOL": [('       call "subtotal"', '       call\n       "subtotal"'),
                  ('       call "shipping"', '       if 1 = 1\n           call "shipping"\n       end-if')],
        "DreamMaker": [('    subtotal()\n    shipping()', '    if(subtotal())\n        shipping()')],
        "Gherkin": [("Feature:", "# language: fr\nFonctionnalité:"), ("Background:", "Contexte:"),
                    ("Scenario: Charge", "Scénario: Charge"), ("Scenario: Cancel", "Scénario: Cancel"),
                    ("Rule:", "Règle:"), ("Scenario Outline:", "Plan du scénario:"), ("Examples:", "Exemples:"),
                    ("Given", "Etant donné"), ("When I pay", "Quand je paie"), ("Then I get", "Alors je reçois"),
                    ("When I add", "Quand je rajoute"), ("Then I see", "Alors je vois"),
                    ("When I cancel", "Quand je renonce"), ("Then there", "Alors il")],
    }
    changes["Zsh"] = changes["Bash"]
    for hdl in ["Verilog", "SystemVerilog"]:
        changes[hdl] = [("  subtotal u_subtotal();",
                         "  generate if (1) begin : total\n    subtotal u_subtotal();\n  end endgenerate"),
                        ("  shipping u_shipping();", "  shipping\n    u_shipping();")]
    for language, fixture in fixtures():
        source = fixture.source
        for match, replacement in changes[language]:
            if language == "GDScript":
                match, replacement = match.replace("    ", "\t"), replacement.replace("    ", "\t")
            if source.count(match) != 1:
                raise ValueError(f"{language} ambiguous idiom {match}")
            source = source.replace(match, replacement)
        yield language, fixture._replace(source=source)
