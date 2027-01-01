"""Replay one fresh v2 request before the Go host can fold provider records."""

import json
import os
import shlex
import subprocess
import sys
import tempfile
from itertools import chain, zip_longest
from pathlib import Path


def _relay(core, request, *args):
    # The host supplies a minimal environment. Use absolute executables only.
    if args != ("--provider-v2",):
        os.execv(core, [core, *args])
    with open(request, "xb") as copy, subprocess.Popen(
        [core, *args], stdin=subprocess.PIPE
    ) as child:
        with child.stdin:
            while chunk := sys.stdin.buffer.read1(128 * 1024):
                copy.write(chunk)
                child.stdin.write(chunk)
    return child.returncode


def install_relay(root, core):
    """Copy one provider request in an empty, private temporary directory."""
    relay, request = root / "standalone-graph", root / "request"
    cmd = [sys.executable, "-I", "-B", str(Path(__file__).resolve()), str(core), str(request)]
    relay.write_text('#!/bin/sh\nexec ' + shlex.join(cmd) + ' "$@"\n')
    relay.chmod(0o700)
    return relay, request


def _request_counts(request, languages):
    files = selected = 0
    with request.open("rb") as stream:
        header = json.loads(stream.readline())
        flags = ("checkpoint_files", "capture_resolution", "capture_facts",
                 "compact_relations", "scip_sites")
        if (header["version"] != 2 or header["profile"] != "full"
                or any(header.get(flag) for flag in flags)):
            raise ValueError("expected a fresh noncompact full v2 request")
        while (src := json.loads(stream.readline())) is not None:
            if src.get("cached") is not None or src.get("facts") or src.get("resolution_size"):
                raise ValueError("provider request contains cached data")
            if src["id"]:  # Manifests have no ID and do not produce file rows.
                files += 1
                selected += not src["skip"] and src["language"] in languages
            stream.seek(src["size"], os.SEEK_CUR)
        if stream.read(1):
            raise ValueError("trailing provider request data")
    return files, selected


def _rows(stream, files):
    stream.seek(0)
    done = False
    for index, line in enumerate(stream):
        row = json.loads(line)
        if done or (index == 0 and row != [2, files]):
            raise ValueError("unexpected provider response framing")
        done = isinstance(row, dict) and row.get("record_type") == "done"
        yield line, row
    if not done:
        raise ValueError("incomplete provider response")


_EOF = object()


def _difference(old, actual, path=()):
    """Keep array order and JSON types, ignoring only object member order."""
    if type(old) is type(actual):
        if isinstance(old, dict):
            for key in chain(old, (key for key in actual if key not in old)):
                diff = _difference(old.get(key, _EOF), actual.get(key, _EOF), path + (key,))
                if diff:
                    return diff
            return None
        if isinstance(old, list):
            for i, (a, b) in enumerate(zip_longest(old, actual, fillvalue=_EOF)):
                diff = _difference(a, b, path + (i,))
                if diff:
                    return diff
            return None
        if old == actual:
            return None

    def describe(value):
        if value is _EOF:
            return "<missing>"
        return json.dumps(value, ensure_ascii=True)[:240]

    return dict(path=path, old=describe(old), actual=describe(actual))


def compare_provider(host: Path, core: Path, repo: Path, work: Path, family: str, env: dict) -> dict:
    """Return ordered record agreement or raise on a routing or protocol failure."""
    with tempfile.TemporaryDirectory(dir=work) as private, tempfile.TemporaryFile(dir=work) as old:
        root = Path(private)
        relay, request = install_relay(root, core)
        settings = dict(env, ENTIRE_GRAPH_ENGINE="rust", ENTIRE_GRAPH_NEXT="off",
                        ENTIRE_GRAPH_RUST_BINARY=str(relay), ENTIRE_GRAPH_SEARCH_STORE="0",
                        ENTIRE_PLUGIN_DATA_DIR=str(root / "data"), GIT_NO_LAZY_FETCH="1",
                        GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0", GIT_OPTIONAL_LOCKS="0")
        manifest = (Path(__file__).resolve().parents[2] / "internal/identity/families.txt").read_bytes()
        registry = dict(line.split("|", 1) for line in manifest.decode().splitlines())
        if family != "all" and family not in registry:
            raise ValueError(f"unknown provider family {family!r}")
        routed = dict(settings, ENTIRE_GRAPH_NEXT=family)
        if subprocess.check_output([core, "--next-families-v1"], env=routed, cwd=repo) != manifest:
            raise ValueError("provider family registry mismatch")
        # The manifest is available even when routing is off. Require the
        # same entry point to reject a bad selector, catching ignored env.
        bad = subprocess.run([core, "--next-families-v1"], cwd=repo, capture_output=True,
                             env=dict(settings, ENTIRE_GRAPH_NEXT="__invalid__"))
        if not bad.returncode or b"unknown ENTIRE_GRAPH_NEXT family" not in bad.stderr:
            raise ValueError("provider did not reject the invalid family selector")
        groups = registry.values() if family == "all" else [registry[family]]
        languages = set(",".join(groups).split(","))
        subprocess.run([host, "snapshot", "--repo", repo, "--format", "ndjson", "--no-cache",
                        "--workers", "4", "--profile", "full"], cwd=repo, env=settings,
                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True)
        files, selected = _request_counts(request, languages)

        def replay(output, route):
            with request.open("rb") as source:
                subprocess.run([core, "--provider-v2"], env=route, cwd=repo, check=True,
                               stdin=source, stdout=output)

        replay(old, settings)
        counts = {}
        classified = {}
        first = None
        for name, route in (("repeat", settings), ("next", routed)):
            with tempfile.TemporaryFile(dir=root) as other:
                replay(other, route)
                counts["old"] = counts[name] = 0
                pairs = zip_longest(_rows(old, files), _rows(other, files), fillvalue=(None, _EOF))
                for number, ((raw_a, a), (raw_b, b)) in enumerate(pairs, 1):
                    counts["old"] += a is not _EOF
                    counts[name] += b is not _EOF
                    # The host supplies an extension hint. The companion can
                    # reclassify by content (e.g. .v from V to Verilog).
                    if name == "next" and isinstance(b, dict) and "count" in b and b.get("id"):
                        language = b.get("language")
                        if language in languages:
                            classified[language] = classified.get(language, 0) + 1
                    # Equal encodings imply equal decoded data. Unequal
                    # encodings may still differ only in object field order.
                    if first is None and raw_a != raw_b and (diff := _difference(a, b)):
                        first = dict(pair=f"old/{name}", row=number, **diff)
            if name == "repeat":
                stable = first is None
        return dict(family=family, route_verified=True, selected_files=selected, files=files,
                    classified_files=classified,
                    request_bytes=request.stat().st_size, counts=counts, stable=stable,
                    agree=first is None, first_divergence=first)


if __name__ == "__main__":
    sys.exit(_relay(*sys.argv[1:]))
