"""Exact non-heavy selections for a single, package-wide go test invocation."""

from collections import Counter
import re

import portable_go


def reviewed(goos, packages):
    """Return the required and excluded package-qualified IDs for this host."""
    if goos not in {"linux", "darwin", "windows"}:
        raise ValueError(f"unknown test host: {goos}")
    required, excluded = set(), set()
    for table, hosts in ((portable_go.OTHER, {"linux"}),
                         (portable_go.LINUX_WINDOWS, {"linux", "windows"})):
        for package, names in table.items():
            for name in names:
                key = package, name
                if key in required or key in excluded or not re.fullmatch(r"Test[A-Za-z0-9_]+", name):
                    raise ValueError(f"invalid or duplicate reviewed ID: {key}")
                (required if goos in hosts else excluded).add(key)
    # These rules belong to this module. Independent fixture modules have
    # their own inventories and no exceptions.
    if not any(package.startswith(portable_go.MODULE) for package in packages):
        return set(), set()
    missing = {package for package, _ in required | excluded} - set(packages)
    if missing:
        raise ValueError(f"missing reviewed non-heavy packages: {sorted(missing)}")
    return required, excluded


def listed_roots(events, packages):
    """Read go test -json -list output independently of the run stream."""
    roots = set()
    starts, ends = Counter(), Counter()
    for event in events:
        action, package = event["Action"], event.get("Package")
        if action == "build-output":
            continue
        if package not in packages or event.get("Test"):
            raise ValueError(f"unexpected package or test in listing: {event}")
        if action == "start":
            starts[package] += 1
        elif action in ("pass", "skip"):
            ends[package] += 1
        elif action == "output":
            name = event["Output"].strip()
            if name.startswith(("Test", "Fuzz", "Example")):
                key = package, name
                if key in roots or not name.isidentifier():
                    raise ValueError(f"invalid or duplicate listed test: {key}")
                roots.add(key)
        else:
            raise ValueError(f"unexpected list action: {action}")
    if starts != Counter(packages) or ends != starts:
        raise ValueError("incomplete non-heavy package listing")
    return roots


def skip_argument(roots, required, excluded):
    # -skip applies to ALL packages. Refuse a new same-named test in a
    # different package before it could be silently excluded.
    missing = (required | excluded) - roots
    if missing:
        raise ValueError(f"missing reviewed non-heavy roots: {sorted(missing)}")
    names = sorted({name for _, name in excluded})
    if not names:
        return []
    pattern = "^(" + "|".join(names) + ")$"
    if {key for key in roots if re.fullmatch(pattern, key[1])} != excluded:
        raise ValueError("non-heavy -skip would exclude an unreviewed root")
    return ["-skip=" + pattern]


def verify(events, required, excluded, roots):
    runs, terminals = Counter(), Counter()
    for event in events:
        name = event.get("Test")
        if not isinstance(name, str):
            continue
        key = event.get("Package"), name.split("/", 1)[0]
        action = event.get("Action")
        if key in excluded:
            raise ValueError(f"unassigned non-heavy root: {key}")
        if key in required and action == "skip":
            raise ValueError(f"reviewed non-heavy test skipped: {key} {name}")
        if name == key[1]:
            if action == "run":
                runs[key] += 1
            elif action in ("pass", "skip", "fail"):
                terminals[key] += 1
    # Linux has no filter and needs no extra listing. The aggregate also
    # checks all failed events, package terminals and process exits.
    expected = roots - excluded if roots is not None else set(runs) | required
    if runs != Counter(expected) or terminals != runs:
        raise ValueError("non-heavy tests lack exactly one run and terminal per selected root")
