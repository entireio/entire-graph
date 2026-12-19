"""Integration check for the source-enabled Rust executable on a local Git tree."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main(rust):
    with tempfile.TemporaryDirectory() as root:
        repo = Path(root)
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
        # No user Git hooks. Include case-sensitive extensions, a space in
        # a path, an empty file, and an unrelated tracked file.
        def git(*args):
            subprocess.run(
                ["git", "-c", "core.hooksPath=/dev/null", *args],
                cwd=repo, check=True,
                env=env,
            )

        git("init", "-q")
        for path, text in {
            "header.h": "typedef int Value;",
            "c file.c": '#include "header.h"\nint twice(int x) { return x*2; }',
            "a.go": "package a\nfunc Start() { done() }",
            "b.go": "package a\nfunc done() {}",
            "a.ts": "export class C { run() { this.run() } }",
            "view.tsx": "export const View = () => <b/>;",
            "empty.go": "",
            "broken.c": "int = ;",
            "ignored.txt": "func done() {}",
        }.items():
            (repo / path).write_text(text)
        git("add", ".")
        git("-c", "user.name=Test", "-c", "user.email=t@example.org",
            "commit", "-qm", "source fixture", "--no-gpg-sign")
        (repo / "b.go").unlink()  # The reader must still see HEAD.
        previous = None
        for jobs in ("1", "3"):
            probe = subprocess.run(
                [rust, "--source", repo, jobs, "query", "Start", "twice", "View", "run", "missing"], check=True, capture_output=True,
                text=True, env=env,
            )
            diagnostics = probe.stderr.splitlines()
            assert diagnostics[0] == 'SYNTAX "broken.c"', diagnostics
            assert diagnostics[1].startswith("INPUT tracked=9 parsed=8 "), diagnostics
            assert diagnostics[1].endswith(" syntax_errors=1"), diagnostics
            assert diagnostics[2] == (
                "FACTS defines=7 contains=1 imports=1 calls=2 unresolved=0"
            ), diagnostics
            rows = probe.stdout.splitlines()
            assert [v.split()[0] for v in rows] == ["1", "1", "1", "1", "0"]
            assert rows[0].startswith("1 2 1 ")
            if previous is not None:
                assert previous == rows
            previous = rows


if __name__ == "__main__":
    main(*sys.argv[1:])
