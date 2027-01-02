"""Run each host's assigned harness and review helper tests."""

import argparse
import importlib
import json
from pathlib import Path
import sys
import unittest

import native

HERE = Path(__file__).resolve().parent


def cases(suite):
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from cases(test)
        else:
            yield test


def select(suite, reviewed, platform):
    tests = list(cases(suite))
    ids = {test.id() for test in tests}
    if len(tests) != len(ids) or len(reviewed) != len(set(reviewed)):
        raise ValueError("duplicate test ID")
    missing = set(reviewed) - ids
    if missing:
        raise ValueError(f"missing native tests: {sorted(missing)}")
    return [test for test in tests if platform == "linux" or test.id() in reviewed]


class Results(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.passed = set()

    def addSuccess(self, test):
        self.passed.add(test.id())
        super().addSuccess(test)


def platform_suite(loader, platform):
    if platform not in ("linux", "darwin", "win32"):
        raise ValueError(f"unsupported native test platform: {platform}")
    harness = loader.discover(str(HERE / "tests"), pattern="test_*.py")
    reviewed = {"linux": (), "darwin": native.MACOS_HARNESS, "win32": native.WINDOWS_HARNESS}[platform]
    selected = select(harness, reviewed, platform)
    if not selected:
        raise ValueError("empty native harness")
    ids = [test.id() for test in cases(harness)]
    print(f"{platform} harness: {len(selected)}/{len(ids)} selected", flush=True)
    if platform == "linux":
        helper = loader.loadTestsFromModule(importlib.import_module("graph-evidence_test"))
        selected.extend(select(helper, (), platform))
    if loader.errors:
        raise RuntimeError("\n".join(loader.errors))
    return selected, ids


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--harness-output", type=Path)
    args = parser.parse_args()
    if sys.platform == "linux":
        sys.path.insert(0, str(HERE.parents[2] / "scripts"))
    selected, ids = platform_suite(unittest.TestLoader(), sys.platform)
    result = unittest.TextTestRunner(verbosity=2, resultclass=Results).run(unittest.TestSuite(selected))
    if result.testsRun != len(selected) or not result.wasSuccessful():
        return 1
    if sys.platform != "linux" and result.skipped:
        raise RuntimeError(f"native tests skipped: {result.skipped}")
    if args.harness_output:
        args.harness_output.parent.mkdir(parents=True, exist_ok=True)
        args.harness_output.write_text(json.dumps({"all": ids, "passed": sorted(result.passed)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
