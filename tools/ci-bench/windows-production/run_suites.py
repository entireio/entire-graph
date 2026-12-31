"""Run the native harness and, on Unix, the review helper's command tests."""

import importlib
from pathlib import Path
import sys
import unittest

import linux_only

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
        raise ValueError(f"missing Linux-only tests: {sorted(missing)}")
    return [test for test in tests if platform == "linux" or test.id() not in reviewed]


class Results(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.passed = set()

    def addSuccess(self, test):
        self.passed.add(test.id())
        super().addSuccess(test)


def main():
    loader = unittest.TestLoader()
    suite = loader.discover(str(HERE / "tests"), pattern="test_*.py")
    reviewed = linux_only.HARNESS
    if sys.platform in ("linux", "darwin"):
        sys.path.insert(0, str(HERE.parents[2] / "scripts"))
        helper = importlib.import_module("graph-evidence_test")
        suite.addTests(loader.loadTestsFromModule(helper))
        reviewed += linux_only.EVIDENCE
    if loader.errors:
        raise RuntimeError("\n".join(loader.errors))
    selected = select(suite, reviewed, sys.platform)
    if not selected:
        raise ValueError("empty native suite")
    result = unittest.TextTestRunner(verbosity=2, resultclass=Results).run(unittest.TestSuite(selected))
    if result.testsRun != len(selected) or not result.wasSuccessful():
        return 1
    if sys.platform == "linux" and set(reviewed) - result.passed:
        raise RuntimeError(f"Linux-only tests did not pass: {sorted(set(reviewed) - result.passed)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
