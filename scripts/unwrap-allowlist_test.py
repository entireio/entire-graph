#!/usr/bin/env python3
"""Tests for unwrap-allowlist.py, on temporary source trees and the real one."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().with_name("unwrap-allowlist.py")
ROOT = SCRIPT.parents[1]


def run(*args):
    result = subprocess.run([sys.executable, "-B", str(SCRIPT), *args], capture_output=True, text=True)
    return result.returncode, result.stdout + result.stderr


class Tree:
    def __init__(self, files):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        self.src = self.root / "src"
        self.list = self.root / "allow.txt"
        for name, text in files.items():
            self.write(name, text)

    def write(self, name, text):
        path = self.src / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def __call__(self, action):
        return run(action, "--src", str(self.src), "--list", str(self.list))

    def listed(self):
        return [l for l in self.list.read_text().splitlines() if not l.startswith("#")]


LIB = """
mod parse;
#[cfg(test)]
mod lib_tests;
fn main() { let x = std::env::args().next().unwrap(); }
"""
PARSE = """
pub fn first(s: &str) -> char {
    // a comment with .unwrap() is not a call
    let text = "neither is .expect(\\"this\\") inside a string";
    let raw = r#"or .unwrap() in a raw string"#;
    let c = '.'; let lifetime: &'static str = text;
    s.chars().next().expect("caller checked emptiness")
}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { super::first("a").to_string().parse::<char>().unwrap(); }
}
#[test]
fn loose() { Some(1).unwrap(); }
"""
TESTS = "fn helper() { Some(1).unwrap(); Some(2).expect(\"x\"); }\n"


class AllowListTest(unittest.TestCase):
    def setUp(self):
        self.tree = Tree({"lib.rs": LIB, "parse.rs": PARSE, "lib_tests.rs": TESTS})
        self.addCleanup(self.tree.dir.cleanup)
        self.assertEqual(self.tree("update")[0], 0)

    def test_counts_only_calls_outside_tests_comments_and_literals(self):
        self.assertEqual(self.tree.listed(), ["1 lib.rs", "1 parse.rs"])

    def test_unchanged_tree_passes(self):
        self.assertEqual(self.tree("check"), (0, "unwrap allow-list holds: 2 calls in 2 files\n"))

    def test_the_list_stores_no_total(self):
        # Two changes to different files would both rewrite a stored total.
        comments = [l for l in self.tree.list.read_text().splitlines() if l.startswith("#")]
        self.assertFalse([l for l in comments if any(c.isdigit() for c in l)], comments)

    def test_a_new_unwrap_fails(self):
        self.tree.write("parse.rs", PARSE + "pub fn second(v: &[u8]) -> u8 { *v.first().unwrap() }\n")
        code, out = self.tree("check")
        self.assertEqual(code, 1)
        self.assertIn("parse.rs: 2 unwrap/expect calls, 1 allowed", out)

    def test_a_new_file_with_an_expect_fails(self):
        self.tree.write("more.rs", "fn f() { Some(1).expect(\"one\"); }\n")
        code, out = self.tree("check")
        self.assertEqual(code, 1)
        self.assertIn("more.rs: 1 unwrap/expect calls, 0 allowed", out)

    def test_a_removed_call_the_list_still_holds_fails_until_updated(self):
        self.tree.write("lib.rs", LIB.replace(".next().unwrap()", ".next()"))
        code, out = self.tree("check")
        self.assertEqual(code, 1)
        self.assertIn("lib.rs: 0 unwrap/expect calls, the list allows 1", out)
        self.assertEqual(self.tree("update")[0], 0)
        self.assertEqual(self.tree.listed(), ["1 parse.rs"])
        self.assertEqual(self.tree("check")[0], 0)

    def test_moving_a_call_within_a_file_passes(self):
        self.tree.write("parse.rs", "\n\n// moved\n" + PARSE)
        self.assertEqual(self.tree("check")[0], 0)


class RepositoryTest(unittest.TestCase):
    def test_engine_matches_its_allow_list(self):
        code, out = run("check")
        self.assertEqual(code, 0, out)

    def test_seeded_unwrap_in_the_engine_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "src"
            shutil.copytree(ROOT / "rust/graph-core/src", src)
            target = src / "stream.rs"
            target.write_text(target.read_text(encoding="utf-8")
                              + "\nfn seeded() -> u8 { None::<u8>.unwrap() }\n", encoding="utf-8")
            code, out = run("check", "--src", str(src))
            self.assertEqual(code, 1)
            self.assertIn("stream.rs:", out)


if __name__ == "__main__":
    unittest.main()
