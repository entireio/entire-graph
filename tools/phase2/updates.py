"""Local, ordered snapshot checks for an explicit family index."""
import json
import os
import subprocess


def environment(core, root):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ENTIRE_", "GIT_"))}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_NO_LAZY_FETCH="1", GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0",
               ENTIRE_GRAPH_ENGINE="rust", ENTIRE_GRAPH_RUST_BINARY=str(core),
               ENTIRE_PLUGIN_DATA_DIR=str(root / "data"), GOENV="off", GOFLAGS="",
               GOWORK="off", GO111MODULE="off", GOTOOLCHAIN="local", GOPROXY="off")
    for role in ("AUTHOR", "COMMITTER"):
        env[f"GIT_{role}_NAME"] = "Local pilot"
        env[f"GIT_{role}_EMAIL"] = "pilot@example.invalid"
        env[f"GIT_{role}_DATE"] = "2026-12-29T00:00:00Z"
    return env


def run(env, *cmd, data=None):
    return subprocess.run(cmd, env=env, input=data, capture_output=True, check=True).stdout


def index_and_replay(env, host, common, cache, commit, tree):
    """Require a persisted index replay, never an implicit fresh build."""
    opts = [*common, "--cache-dir", cache]
    info = json.loads(run(env, host, "index", "--head", "--format", "json", *opts))
    proc = subprocess.run([host, "snapshot", "--format", "ndjson", "--progress", *opts],
                          capture_output=True, env=env, check=True)
    if b"phase=cache-hit source=index" not in proc.stderr:
        raise ValueError("index replay missed: " + proc.stderr[-350:].decode(errors="replace"))
    for header in (info, json.loads(proc.stdout.split(b"\n", 1)[0])):
        if (header["commit"], header["tree"]) != (commit, tree):
            raise ValueError("wrong revision returned for index")
    stats = {k: info[k] for k in ("index_cache_hit", "files_reused", "files_resolved",
                                  "index_latency_ms")}
    stats["resolution_fallback"] = info.get("resolution_fallback", False)
    stats["misses"] = [row["path"] for row in (info.get("files_not_reused") or [])]
    stats["publication"] = info.get("store_publication", {}).get("mode")
    return stats, proc.stdout
