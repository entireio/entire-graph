"""Check direct calls against the Rattle reference front end in a local image.

The offline image must contain the official sources under /src, generated
bootstrap mounts, and antt on PATH. No project files enter the container.
Only stage 0 parsing, name resolution and MIR lowering run. No backend,
verification, standard library, program execution or rustc fallback.

To prepare a local image, use x86_64 Linux with Bash, GNU utilities, gcc,
and rustup. In an isolated build container with no project mounts, unpack
https://github.com/anthropics/rattle at REVISION into /src. Write that SHA
to /src/revision. In /src/antt, let rustup select the pinned nightly and
run cargo fetch --locked --target x86_64-unknown-linux-gnu. Disconnect
network access before building. Run the following inside the container.

    cd /src/antt
    cargo build --frozen --release --package antt --jobs 6 --config profile.release.lto=false --config profile.release.codegen-units=16
    install target/release/antt /usr/local/bin/antt
    cd /src/rattle
    reference/mounts/generate.sh --check
    bootstrap/mounts/generate.sh

Keep /src and the installed antt executable in the local image. Run
python3 tools/phase2/rattle.py --image TAG --bin-dir DIR on the host.
"""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

from oracles.check import check
from updates import environment


REVISION = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
# Keep both candidates present. Only the call changes between the two inputs.
SOURCE = """fn east() -> u8 { 1 }
fn west() -> u8 { 2 }
fn main() -> u8 { TARGET() }
"""

# Reuse upstream's parse_pieces, name_crate and translate_batch drivers.
# Skip backend checks and stop immediately after MIR. Resolve item numbers
# through the reference's own paths_of, in their original index order.
FRONT_END = r"""
set -euo pipefail
cd /src/rattle
test "$(cat /src/revision)" = "$1"
export WORK=/tmp/work JOBS=2 ANTT_CACHE_DIR=/tmp/cache
mkdir -p /tmp/probe/core /tmp/probe/app
printf '\n' > /tmp/probe/core/lib.rt
cat > /tmp/probe/app/main.rt
printf 'core core/lib.rt\napp app/main.rt\n' > /tmp/probe/crates
probe=reference/stage0/probe.sh
sed '/^# The backend.s proof comes first/,/^$/d
     /^# search LOW HIGH/,$d
     /bootstrap\/mounts\/generate.sh/d' reference/stage0/stage0.sh > "$probe"
grep -q 'each translate' "$probe"
cat >> "$probe" <<'END'
test ! -s skipped
count=${cuts[-1]}
echo "paths_of Every ($(list $(seq 0 $((count-1)))))" | evaluate Paths 'List (List ℕ)' Every
cat Paths
printf '\nMIR\n'
for start in "${cuts[@]:0:${#cuts[@]}-1}"; do cat "Mir$start"; done
END
bash "$probe" --unproved /tmp/probe/crates /tmp/probe/output
"""


def calls(output):
    names, mir = output.split("\nMIR\n", 1)
    paths = [bytes(map(int, re.findall(r"\d+", item))).decode()
             for item in re.findall(r"\((?:\d+ ∷ )+\[\]\)", names)]
    if len(paths) != 5 or set(paths) != {"core", "app", "app::east", "app::west", "app::main"}:
        raise ValueError(f"unexpected MIR item paths {paths}")
    records = mir.splitlines()
    if not records or not all(line.startswith("record {failures = []; skipped = [];")
                              for line in records):
        raise ValueError("incomplete or failed MIR translation")
    # Plain functions and direct, zero-argument calls are the entire subset.
    bodies = re.split(r"RattleReference\.Encoding\.BuiltIn\.of_code (\d+) record", mir)[1:]
    definitions = set(map(int, bodies[::2]))
    if definitions != {i for i, path in enumerate(paths) if path.startswith("app::")}:
        raise ValueError("missing MIR function body")
    pairs = []
    for owner, body in zip(bodies[::2], bodies[1::2]):
        for target in re.findall(r"M\.call \d+ \(M\.function (\d+) \[\]\) \[\]", body):
            if int(target) not in definitions:
                raise ValueError(f"unbound MIR target {target}")
            pairs.append((paths[int(owner)].split("::")[-1], paths[int(target)].split("::")[-1]))
    if len(pairs) != mir.count("M.call "):
        raise ValueError("unrecognized MIR call")
    return pairs


def native(image, source):
    proc = subprocess.run(
        ["docker", "run", "--rm", "-i", "--pull=never", "--network=none",
         "--memory=7g", "--cpus=6", "--entrypoint=bash", image,
         "-c", FRONT_END, "probe", REVISION],
        text=True, input=source, capture_output=True, timeout=300)
    if proc.returncode:
        raise ValueError(f"reference front end: {proc.stderr[-1200:]}")
    return calls(proc.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", required=True, type=Path)
    parser.add_argument("--image", required=True)
    args = parser.parse_args()
    binary = args.bin_dir.resolve()
    row = dict(language="Rattle", reference="AnTT Rattle reference front end MIR",
               revision=REVISION, checks=[])
    try:
        for case, target in (("original", "east"), ("redirect", "west")):
            source = SOURCE.replace("TARGET", target)
            expected = native(args.image, source)
            if expected != [("main", target)]:
                raise ValueError(f"unexpected reference calls {expected}")
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                (root / "project").mkdir()
                (root / "project/main.rt").write_text(source)
                env = environment(binary / "standalone-graph", root)
                row["checks"].append(check(binary, root, env, "Rattle", case, expected))
        ok = all(c["ordered_match"] and c["old_correct"] and c["next_correct"]
                 for c in row["checks"])
        row["status"] = "pass" if ok else "difference"
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        row.update(status="error", error=str(exc))
    print(json.dumps(row))
    return 0 if row["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
