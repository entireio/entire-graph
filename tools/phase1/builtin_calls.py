"""Check direct user calls for both collision lists in the selected core.

Run with python3 -B tools/phase1/builtin_calls.py /path/to/entire-graph.
Each dialect has its own file and control call. Only same-file edges from
invoke count, so a namesake in another fixture cannot satisfy a case.
"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from fixtures import DIALECTS, Dialect as D

names = (
    "append cap close complex copy delete imag len make new panic print println real recover "
    "Array Boolean Date Error Map Math Number Object Promise RegExp Request Response Set String URL URLSearchParams"
).split()
dialects = {
    d.extension: d
    for k, d in DIALECTS.items()
    if k not in ("yaml", "markup", "hcl", "data")
}
js = D("js", "function @name() { @refs }", "@target();")
c = D("c", "void @name(void) { @refs }", "@target();")
dialects.update(
    {
        "hs": D(
            "hs",
            "@name x = @refs",
            "@target x",
            "module Probe where\nimport Prelude hiding (print)\n@body",
            "x",
            " + ",
        ),
        "ts": js,
        "vue": D("vue", js.declaration, js.reference, "<script>\n@body\n</script>"),
        "svelte": D(
            "svelte", js.declaration, js.reference, "<script>\n@body\n</script>"
        ),
        "astro": D("astro", js.declaration, js.reference, "---\n@body\n---\n<div/>"),
        "c": c,
        "m": c,
        "matlab": D("m", "function @name()\n@refs\nend", "@target();", join="\n"),
        "cob": D(
            "cob",
            "@name.\n    @refs",
            "PERFORM @target",
            "IDENTIFICATION DIVISION.\nPROGRAM-ID. Probe.\nPROCEDURE DIVISION.\n@body",
            "CONTINUE.",
            "\n    ",
        ),
        "mm": c,
        "kt": D("kt", "fun @name() { @refs }", "@target();"),
        "groovy": D(
            "groovy", "  def @name() { @refs }", "@target();", "class Probe {\n@body\n}"
        ),
        "cljs": dialects["clj"],
        "zsh": dialects["sh"],
        "v": dialects["sv"],
        "fs": D(
            "fs",
            "let @name () = @refs",
            "@target ()",
            "module Probe\n@body",
            "()",
            "; ",
        ),
        "vb": D(
            "vb",
            "  Sub @name()\n@refs\n  End Sub",
            "    @target()",
            "Class Sample\n@body\nEnd Class",
            join="\n",
        ),
        "ml": D("ml", "let @name () = @refs", "@target ()", empty="()", join="; "),
        "erl": D(
            "erl",
            "@name() -> @refs.",
            "@target()",
            "-module(probe).\n@body",
            "ok",
            ", ",
        ),
        "r": D("r", "@name <- function() { @refs }", "@target();"),
        "pl": D("pl", "sub @name { @refs }", "@target();"),
        "gd": D(
            "gd", "func @name():\n    @refs", "@target()", empty="pass", join="\n    "
        ),
        "dm": D(
            "dm", "/proc/@name()\n    @refs", "@target()", empty="return", join="\n    "
        ),
        "sql": D(
            "sql",
            "CREATE FUNCTION @name() RETURNS integer AS $$ BEGIN @refs RETURN 1; END; $$ LANGUAGE plpgsql;",
            "PERFORM @target();",
        ),
        "ps1": D("ps1", "function @name { @refs }", "@target;"),
        "lisp": D("lisp", "(defun @name () @refs)", "(@target)", empty="nil"),
        "ejs": D("ejs", js.declaration, js.reference, "<%\n@body\n%>"),
        "cshtml": D(
            "cshtml", "void @name() { @refs }", "@target();", "@functions {\n@body\n}"
        ),
    }
)

# Reserved words and forms that cannot name an ordinary bare function.
# Uppercase initials denote modules, constructors, variables or aliases in
# these grammars. Keep the unqualified function fixture syntactically valid.
LOWERCASE = {"ex", "erl", "hs", "ml"}
RESERVED = {
    "new delete": "js ts vue svelte astro qml ejs cpp mm sol cls",
    "new": "clj cljs cs cshtml java groovy scala dart fs ml",
    "new Boolean Object String Error": "vb",
    "new print": "php",
    "new real": "v sv",
    "copy close delete": "cob",
}


def render(ext, d):
    excluded = {
        name
        for words, extensions in RESERVED.items()
        if ext in extensions.split()
        for name in words.split()
    }
    targets = [
        n
        for n in names
        if n not in excluded and (ext not in LOWERCASE or n[0].islower())
    ]
    targets.append("shut")
    definitions = [(n, ()) for n in targets]
    graph = (
        [("invoke", targets)] + definitions
        if ext == "matlab"
        else definitions + [("invoke", targets)]
    )
    source = d.render("Probe", graph)
    if ext == "cob":
        source = source.rstrip() + ".\n"
    return source, set(targets)


def write(root):
    expected = {}
    for ext, d in dialects.items():
        file = Path(ext) / ("invoke.m" if ext == "matlab" else "Probe." + ext)
        source, targets = render(ext, d)
        (root / ext).mkdir(exist_ok=True)
        (root / file).write_text(source)
        expected[file.as_posix()] = targets
    return expected


def verify(lines, expected):
    symbols = {}
    observed = {path: set() for path in expected}
    for line in lines:
        row = json.loads(line)
        if row.get("record_type") == "symbol":
            symbols[row["id"]] = row
        if row.get("type") not in ("CALLS", "CONSTRUCTS"):
            continue
        caller = symbols.get(row["from_id"])
        if not caller or caller["name"].lower() != "invoke":
            continue
        target = symbols.get(row["to_id"])
        path = caller["file_path"]
        if not target or target["file_path"] != path:
            raise ValueError(f"incorrect target from {path}: {row['to_id']}")
        observed[path].add(target["name"])
    if row.get("record_type") != "summary" or row.get("partial_failures"):
        raise ValueError(f"incomplete snapshot: {row.get('partial_failures')}")
    errors = {
        path: sorted(observed[path] ^ targets)
        for path, targets in expected.items()
        if observed[path] != targets
    }
    if errors:
        raise ValueError(f"unexpected or missing targets: {errors}")
    print(f"{len(expected)} dialects, {sum(map(len,expected.values()))} direct targets")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        expected = write(Path(tmp))
        subprocess.run(["git", "init", "-q", tmp], check=True)
        subprocess.run(["git", "-C", tmp, "add", "."], check=True)
        output = subprocess.check_output(
            [
                sys.argv[1],
                "snapshot",
                "--repo",
                tmp,
                "--no-cache",
                "--worktree",
                "--profile",
                "full",
            ],
            env=dict(os.environ, ENTIRE_GRAPH_NEXT="all"),
        )
        verify(output.splitlines(), expected)
