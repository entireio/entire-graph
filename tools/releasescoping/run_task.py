"""Run one mise task as mise.toml defines it, where mise is not installed.

Usage: run_task.py <task>

Reads mise.toml (TOML, Python 3.11 or later) in the current directory and runs
the task's run command with its env added, so a workflow runs exactly what
`mise run <task>` runs. Only a task without dependencies whose run is one
command and whose env holds plain strings is accepted.
"""
import os
import subprocess
import sys
import tomllib

name = sys.argv[1]
with open("mise.toml", "rb") as source:
    task = tomllib.load(source)["tasks"][name]
unsupported = set(task) - {"description", "env", "run"}
if unsupported:
    sys.exit(f"task {name}: unsupported keys {sorted(unsupported)}")
command, env = task["run"], task.get("env", {})
if not isinstance(command, str) or not all(isinstance(value, str) and "{{" not in value for value in env.values()):
    sys.exit(f"task {name}: run must be one command and env plain strings")
print(f"mise task {name}: {command}", flush=True)
sys.exit(subprocess.run(["sh", "-c", command], env={**os.environ, **env}).returncode)
