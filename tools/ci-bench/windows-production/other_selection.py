"""Exact non-heavy selections for a single, package-wide go test invocation."""

from collections import Counter
import re

import native


def reviewed(goos, packages, roots):
    if goos == "linux":
        return set(), set()
    required = {(p, n) for p, n in native.native(goos) if p not in native.HEAVY}
    if required - roots:
        raise ValueError(f"missing reviewed native roots: {sorted(required - roots)}")
    return required, roots - required


def inventory_roots(inventory, packages):
    names = inventory.get("otherRoots")
    if not isinstance(names, dict) or set(names) != set(packages):
        raise ValueError("missing or unexpected non-heavy source inventory")
    roots = set()
    for package, entries in names.items():
        if not isinstance(entries, list):
            raise ValueError(f"invalid non-heavy inventory for {package}")
        for name in entries:
            if not isinstance(name, str) or not name or (package, name) in roots:
                raise ValueError(f"invalid or duplicate non-heavy root in {package}")
            roots.add((package, name))
    return roots


def run_argument(roots, required):
    if not required:
        return []
    pattern = "^(" + "|".join(sorted({re.escape(name) for _, name in required})) + ")$"
    if {key for key in roots if re.fullmatch(pattern, key[1])} != required:
        raise ValueError("non-heavy -run would include an unreviewed root")
    return ["-run=" + pattern]


def verify(events, required, excluded, roots, goos=None):
    pending = set()
    allowed = set()
    if native.COLLISION in required:
        for host, child in native.COLLISION_CASE.items():
            (pending if host == goos else allowed).add((native.COLLISION, child))
    if native.GIT_ALIAS in required:
        pending.update((native.GIT_ALIAS, name) for name in ("mixed_case_git_spelling", "uppercase_git_spelling"))
    runs, terminals = Counter(), Counter()
    for event in events:
        name = event.get("Test")
        if not isinstance(name, str):
            continue
        key = event.get("Package"), name.split("/", 1)[0]
        action = event.get("Action")
        if key in excluded:
            raise ValueError(f"unassigned non-heavy root: {key}")
        child = (key, name.partition("/")[2])
        if action == "pass":
            pending.discard(child)
        if key in required and action == "skip" and child not in allowed and not (
            key in native.ALLOW_CHILD_SKIP and name != key[1]
        ):
            raise ValueError(f"reviewed non-heavy test skipped: {key} {name}")
        if name == key[1]:
            if action == "run":
                runs[key] += 1
            elif action in ("pass", "skip", "fail"):
                terminals[key] += 1
    if pending:
        raise ValueError(f"missing native subtest passes: {sorted(pending)}")
    # The aggregate separately checks failed events, package terminals and exits.
    expected = roots - excluded if roots is not None else set(runs) | required
    if runs != Counter(expected) or terminals != runs:
        raise ValueError("non-heavy tests lack exactly one run and terminal per selected root")
