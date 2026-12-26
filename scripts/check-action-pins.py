#!/usr/bin/env python3
"""Fail when a workflow references an action or image by a movable ref.

Usage: scripts/check-action-pins.py <workflow or action.yml>...

The workflow is parsed as YAML (PyYAML), so block and flow style, quoting,
anchors and aliases all reach the same checks:

- every ``uses`` value anywhere in the document (steps, job-level reusable
  workflows) must be a local path (``./...``), ``owner/repo[/path]@<40-hex
  commit>`` with a ``# v<version>`` comment on a line that writes it, or
  ``docker://<image>@sha256:<64-hex digest>``;
- every job ``container`` and ``services.*`` image must carry an
  ``@sha256:`` digest. A ``${{ matrix.<key> }}`` image is checked against
  every value that key takes in the job's matrix; an empty value means no
  container. Any other expression cannot be checked and fails.
"""
import glob
import os
import re
import sys

# PyYAML is this script's one dependency, stated here and checked by the
# release workflow, which runs the script with the runner's system
# /usr/bin/python3 (Ubuntu's python3-yaml), not a setup-python interpreter.
# The standard-library reader in tools/ci-bench refuses anchors, aliases and
# nested flow collections, which this check must read.
try:
    import yaml
except ImportError:
    sys.exit("check-action-pins.py needs PyYAML: install python3-yaml or "
             "`pip install pyyaml`, or run it with /usr/bin/python3 on an Ubuntu runner")

COMMIT = re.compile(r"^[^@\s]+@[0-9a-f]{40}$")
DIGEST = re.compile(r"^[^@\s]+@sha256:[0-9a-f]{64}$")
MATRIX_REF = re.compile(r"^\$\{\{\s*matrix\.([A-Za-z0-9_-]+)\s*\}\}$")


def check_uses(value, text, where, errors):
    if not isinstance(value, str):
        errors.append(f"{where}: uses is not a string: {value!r}")
        return
    if value.startswith("./"):
        return
    if value.startswith("docker://"):
        if not DIGEST.match(value[len("docker://"):]):
            errors.append(f"{where}: {value} needs an @sha256: digest")
        return
    if not COMMIT.match(value):
        errors.append(f"{where}: {value} is not pinned to a full commit SHA")
        return
    # Comments are not part of the YAML data; read them from the source.
    comment = re.compile(re.escape(value) + r"""['"]?\s*[,}\]]*\s*#\s*v\d""")
    if not any(comment.search(line) for line in text.splitlines()):
        errors.append(f"{where}: {value} has no '# v<version>' comment")


def walk_uses(node, text, where, errors):
    if isinstance(node, dict):
        for key, value in node.items():
            if key == "uses":
                check_uses(value, text, where, errors)
            else:
                walk_uses(value, text, f"{where}.{key}", errors)
    elif isinstance(node, list):
        for index, item in enumerate(node):
            walk_uses(item, text, f"{where}[{index}]", errors)


def matrix_values(job, key):
    strategy = job.get("strategy") or {}
    matrix = strategy.get("matrix") or {}
    if not isinstance(matrix, dict):
        return None
    values = []
    direct = matrix.get(key)
    if isinstance(direct, list):
        values.extend(direct)
    elif direct is not None:
        return None
    defined = bool(values)
    for entry in matrix.get("include") or []:
        if isinstance(entry, dict):
            # An include leg without the key runs with no container.
            values.append(entry.get(key, ""))
            defined = defined or key in entry
    # A key the matrix never sets cannot be checked.
    return values if defined else None


def check_image(image, job, where, errors, optional):
    if isinstance(image, dict):
        image = image.get("image")
    if image is None or image == "":
        if not optional:
            errors.append(f"{where}: no image")
        return
    if not isinstance(image, str):
        errors.append(f"{where}: image is not a string: {image!r}")
        return
    ref = MATRIX_REF.match(image.strip())
    if ref:
        values = matrix_values(job, ref.group(1))
        if values is None:
            errors.append(f"{where}: cannot resolve {image}")
            return
        for value in values:
            check_image(value, job, f"{where} (matrix.{ref.group(1)})", errors, True)
        return
    if "${{" in image:
        errors.append(f"{where}: cannot check expression {image}")
        return
    if not DIGEST.match(image):
        errors.append(f"{where}: {image} needs an @sha256: digest")


def check(path):
    with open(path, encoding="utf-8") as source:
        text = source.read()
    errors = []
    doc = yaml.safe_load(text)
    # A composite action (action.yml) has steps under runs, not jobs.
    if isinstance(doc, dict) and isinstance(doc.get("runs"), dict) and "jobs" not in doc:
        walk_uses(doc["runs"], text, f"{path}: runs", errors)
        return errors
    if not isinstance(doc, dict) or not isinstance(doc.get("jobs"), dict):
        return [f"{path}: not a workflow with jobs or a composite action"]
    walk_uses(doc, text, path, errors)
    for name, job in doc["jobs"].items():
        if not isinstance(job, dict):
            continue
        where = f"{path}: jobs.{name}"
        if "container" in job:
            check_image(job["container"], job, f"{where}.container", errors, True)
        for service, spec in (job.get("services") or {}).items():
            check_image(spec, job, f"{where}.services.{service}", errors, False)
    return errors


def paths(args):
    """Each argument, with glob patterns expanded here: Windows cmd does not."""
    for arg in args:
        if any(c in arg for c in "*?["):
            matched = sorted(glob.glob(arg))
            if not matched:
                yield arg  # reported as unreadable below
            yield from matched
        else:
            yield arg


def main():
    if len(sys.argv) < 2:
        sys.exit("usage: check-action-pins.py <workflow>...")
    errors = []
    for path in paths(sys.argv[1:]):
        if not os.path.isfile(path):
            errors.append(f"{path}: no such file")
            continue
        errors.extend(check(path))
    for error in errors:
        print(error, file=sys.stderr)
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
