"""Full-index same-language reuse and stale positive/negative call checks."""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
from pathlib import Path
import subprocess
import tempfile

from mixed import verify
from updates import environment, index_and_replay, run


# A same-width literal edit preserves every public declaration and position.
# Removing and then restoring the declaration exercises the inverse condition.
CASES = {
    "Python": (
        "provider.py", "def answer():\n    return 1\n",
        "caller.py", "from provider import answer\n\ndef ask():\n    return answer()\n"),
    "Java": (
        "sample/Provider.java",
        "package sample;\npublic class Provider {\n"
        "    public static int answer() {\n        return 1;\n    }\n}\n",
        "sample/Caller.java",
        "package sample;\nimport static sample.Provider.answer;\n"
        "public class Caller {\n    public int ask() {\n        return answer();\n    }\n}\n"),
    "Apex": (
        "Provider.cls",
        "public class Provider {\n    public static Integer answer() {\n        return 1;\n    }\n}\n",
        "Caller.cls",
        "public class Caller {\n    public Integer ask() {\n        return Provider.answer();\n    }\n}\n"),
    "Dart": (
        "provider.dart", "int answer() {\n  return 1;\n}\n",
        "caller.dart", "import 'provider.dart';\nint ask() {\n  return answer();\n}\n"),
    "Lua": (
        "provider.lua", "local api = {}\nfunction api.answer()\n  return 1\nend\nreturn api\n",
        "caller.lua", 'local api = require("provider")\nfunction ask()\n  return api.answer()\nend\n'),
    "Erlang": (
        "provider.erl", "-module(provider).\n-export([answer/0]).\nanswer() ->\n    1.\n",
        "caller.erl", "-module(caller).\n-export([ask/0]).\nask() ->\n    provider:answer().\n"),
    "Elixir": (
        "provider.ex", "defmodule Provider do\n  def answer() do\n    1\n  end\nend\n",
        "caller.ex", "defmodule Caller do\n  def ask() do\n    Provider.answer()\n  end\nend\n"),
    "Bash": (
        "provider.sh", "answer() {\n  echo 1\n}\n",
        "caller.sh", "source ./provider.sh\nask() {\n  answer\n}\n"),
    "PowerShell": (
        "provider.ps1", "function Get-answer {\n    return 1\n}\n",
        "caller.ps1", ". ./provider.ps1\nfunction Get-ask {\n    Get-answer\n}\n"),
}


# Same-width edits to a forwarding module. The caller, candidate
# declarations, and call expression stay identical. For shells, overwriting
# the variable holding the script directory invalidates the second source.
REDIRECTS = {
    "Lua": ("provider.lua", "local function east() return 1 end\nlocal function west() return 2 end\nreturn { answer = east }\n",
            "caller.lua", 'local api = require("provider")\nfunction ask() return api.answer() end\n', {}),
    "Python": ("provider.py", "from east import answer\n",
               "caller.py", "from provider import answer\n\ndef ask():\n    return answer()\n",
               {f"{name}.py": "def answer():\n    return 1\n" for name in ("east", "west")}),
    "Dart": ("provider.dart", "export 'east.dart';\n",
             "caller.dart", "import 'provider.dart';\nint ask() { return answer(); }\n",
             {f"{name}.dart": "int answer() { return 1; }\n" for name in ("east", "west")}),
    "Java": ("sample/Provider.java", "package sample;\nimport east.Meal;\npublic class Provider extends Meal {}\n",
             "sample/Caller.java", "package sample;\npublic class Caller extends Provider {\n    public int ask() { return answer(); }\n}\n",
             {f"{name}/Meal.java": f"package {name};\npublic class Meal {{\n    public int answer() {{ return 1; }}\n}}\n" for name in ("east", "west")}),
    "PowerShell": ("provider.ps1", ". ./east.ps1\n",
                   "caller.ps1", ". ./provider.ps1\nfunction Get-ask { Get-answer }\n",
                   {f"{name}.ps1": "function Get-answer { return 1 }\n" for name in ("east", "west")}),
}
for lang, ext in (("Bash", "sh"), ("Zsh", "zsh")):
    REDIRECTS[lang] = (
        f"provider.{ext}", "east=other\n",
        f"caller.{ext}", f'west=$(dirname "$0")\nsource ./provider.{ext}\nsource "$west/lib.{ext}"\nask() {{ answer; }}\n',
        {f"lib.{ext}": "answer() { echo 1; }\n"})


# Pure local computation, removed/restored export, and a barrel that
# redirects a call without changing the caller or either implementation.
for language, suffix in (("JavaScript", "js"), ("TypeScript", "ts")):
    CASES[language] = (
        f"provider.{suffix}", "export function answer() { return 1 + 4; }\n",
        f"caller.{suffix}",
        "import { answer } from './provider';\nexport function ask() { return answer(); }\n")
    REDIRECTS[language] = (
        f"provider.{suffix}", "export { answer } from './east';\n",
        f"caller.{suffix}", CASES[language][3],
        {f"{side}.{suffix}": CASES[language][1] for side in ("east", "west")})


def targets(snapshot, caller):
    rows = list(map(json.loads, snapshot.splitlines()))
    symbols = {r["id"]: (r["file_path"], r["name"])
               for r in rows if r.get("record_type") == "symbol"}
    return [symbols.get(r["to_id"]) for r in rows if r.get("type") == "CALLS"
            and symbols.get(r["from_id"], (None,))[0] == caller]


def check_redirect(stats, language, step, calls):
    name = "east" if step == "base" else "west"
    match language:
        case "JavaScript" | "TypeScript":
            ext = "js" if language == "JavaScript" else "ts"
            wanted = [(f"{name}.{ext}", "answer")]
        case "Lua":
            wanted = [("provider.lua", name)]
        case "Java":
            wanted = [(f"{name}/Meal.java", "answer")]
        case "PowerShell":
            wanted = [(f"{name}.ps1", "Get-answer")]
        case "Python" | "Dart":
            ext = "py" if language == "Python" else "dart"
            wanted = [(f"{name}.{ext}", "answer")]
        case "Bash" | "Zsh":
            ext = "sh" if language == "Bash" else "zsh"
            wanted = [(f"lib.{ext}", "answer")] if step == "base" else []
        case _:
            raise ValueError(f"missing redirect assertion for {language}")
    if calls != wanted:
        raise ValueError(f"{step} expected {wanted}, got {calls}")
    stats["targets"] = calls


def exercise(binaries, language, redirect):
    if redirect:
        provider, source, caller, user, extra = REDIRECTS[language]
        before, after = source.rsplit("east", 1)
        edits = [("base", source), ("redirect", before + "west" + after)]
    else:
        provider, source, caller, user = CASES[language]
        extra = {}
        edits = [("base", source), ("body", source.replace("1", "2")),
                 ("remove", source.replace("answer", "absent")),
                 ("restore", source.replace("1", "3"))]
    host = binaries / "entire-graph"
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "pair"
        env = dict(environment(binaries / "standalone-graph", root), ENTIRE_GRAPH_NEXT="all")
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)

        def git(*args):
            return run(env, "git", "-C", repo, *args).decode().strip()

        common = ["--repo", repo, "--profile", "full", "--workers", "2"]
        expected = {provider: language}
        for path, text in {caller: user, **extra}.items():
            expected[path] = language
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            (repo / path).write_text(text)
        steps = {}
        for step, text in edits:
            (repo / provider).write_text(text)
            git("add", "-f", ".")
            if steps and git("diff", "--cached", "--name-only") != provider:
                raise ValueError(f"{step} expected only {provider} changed")
            git("commit", "-qm", step)
            commit, tree = git("log", "-1", "--format=%H %T").split()
            stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
            fresh = run(env, host, "snapshot", "--no-cache", "--format", "ndjson", *common)
            stats["rows"] = verify(step, expected, replay, fresh)
            calls = targets(replay, caller)
            if redirect:
                check_redirect(stats, language, step, calls)
            else:
                stats["caller_bound"] = any(call and call[0] == provider for call in calls)
                if stats["caller_bound"] != (step != "remove"):
                    raise ValueError(f"{step} unexpected cross-file call binding: {stats}")
            if steps:
                resolved = 1 if step == "body" else 2
                invalid = (stats["files_resolved"] < resolved if redirect
                           else stats["files_resolved"] != resolved)
                if (stats["index_cache_hit"] or stats["resolution_fallback"]
                        or stats["files_reused"] != len(expected) - 1
                        or stats["misses"] != [provider] or invalid):
                    raise ValueError(f"{step} unexpected resolution counts: {stats}")
            steps[step] = stats
        return steps


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("--redirect", action="store_true",
                        help="change forwarding facts while retaining declarations")
    parser.add_argument("--language", action="append")
    args = parser.parse_args()
    cases = REDIRECTS if args.redirect else CASES
    if unknown := set(args.language or []) - cases.keys():
        parser.error(f"no cases for {sorted(unknown)} in this mode")
    ok = True
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        tasks = {pool.submit(exercise, args.bin_dir.resolve(), language, args.redirect): language
                 for language in args.language or cases}
        for task in as_completed(tasks):
            result = {"language": tasks[task]}
            try:
                result["steps"] = task.result()
            except (ValueError, subprocess.CalledProcessError) as exc:
                ok = False
                result["error"] = str(exc)
                if isinstance(exc, subprocess.CalledProcessError):
                    result["stderr"] = (exc.stderr or b"").decode(errors="replace")[-600:]
            print(json.dumps(result), flush=True)
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
