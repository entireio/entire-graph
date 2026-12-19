"""Integration check for both source-enabled executables on a local Git tree."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main(go, rust):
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
        (repo / "b.go").unlink()  # Both readers must still see HEAD.
        for binary in (go, rust):
            probe = subprocess.run(
                [binary, "--source", repo, "2"], check=True, capture_output=True,
                text=True, env=env,
            )
            diagnostics = probe.stderr.splitlines()
            assert diagnostics[0] == 'SYNTAX "broken.c"', diagnostics
            assert diagnostics[1].startswith("INPUT tracked=9 parsed=8 "), diagnostics
            assert diagnostics[1].endswith(" syntax_errors=1"), diagnostics
            assert diagnostics[2] == (
                "FACTS defines=7 contains=1 imports=1 calls=2 unresolved=0"
            ), diagnostics
        script = Path(__file__).with_name("compare.py")
        previous = None
        for jobs in ("1", "3"):
            result = subprocess.run(
                [sys.executable, script, "--go", go, "--rust", rust, "--pairs", "1",
                 "--source-jobs", jobs, repo, "Start", "twice", "View", "run", "missing"],
                check=True, stdout=subprocess.PIPE, env=env,
            )
            data = json.loads(result.stdout)
            assert [v.split()[0] for _, v in data["queries"]] == ["1", "1", "1", "1", "0"]
            assert data["queries"][0][1].startswith("1 2 1 ")
            current = (data["dump_sha256"], data["queries"])
            if previous is not None:
                assert current == previous
            previous = current


if __name__ == "__main__":
    main(*sys.argv[1:])
