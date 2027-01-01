import hashlib
import json
import subprocess
import tempfile
import unittest
from pathlib import Path


SCRIPT_DIR = Path(__file__).resolve().parents[1]
HELPER = SCRIPT_DIR / "inventory_testmain.go"


class TestMainInventoryTests(unittest.TestCase):
    def run_helper(self, directory: Path, source: bytes, others=None):
        file_name = "lifecycle_windows_test.go"
        (directory / file_name).write_bytes(source)
        package = {
            "Dir": str(directory.resolve()),
            "TestGoFiles": [file_name],
            "XTestGoFiles": [],
        }
        payload = {"HeavyPackages": {"heavy": package, "second": {"Dir": package["Dir"]}},
                   "OtherPackages": others or {}}
        completed = subprocess.run(
            ["go", "run", str(HELPER)],
            input=json.dumps(payload),
            text=True,
            encoding="utf-8",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        result = json.loads(completed.stdout)
        self.assertEqual(result["declarations"]["second"], [])
        return result

    def test_other_packages_include_only_runnable_roots(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "internal_test.go").write_text("""package fixture
import "testing"
func TestMain(m *testing.M) {}
func TestNative(t *testing.T) { println(runtime.GOOS) }
func Testhelper() {}
func (r receiver) TestMethod() {}
func FuzzInput(f *testing.F) {}
func BenchmarkInput(b *testing.B) {}
func Example_docs() {}
func Example_empty() {
    // Output:
}
""")
            (root / "external_test.go").write_text("""package fixture_test
func Example_value() {
    println(1)
    // Unordered output: 1
}
""")
            result = self.run_helper(root, b"package heavy\nfunc TestDrive() { filepath.VolumeName(dir) }", {
                "fixture": {"Dir": str(root), "TestGoFiles": ["internal_test.go"],
                            "XTestGoFiles": ["external_test.go"]},
                "empty": {"Dir": str(root)},
            })
            self.assertEqual(result["platformRoots"], {"heavy": ["TestDrive"], "fixture": ["TestNative"]})
            self.assertEqual(result["otherRoots"], {
                "fixture": ["Example_empty", "Example_value", "FuzzInput", "TestNative"], "empty": []})

    def test_lf_and_crlf_declarations_have_the_same_normalized_hash(self):
        declaration = (
            "func TestMain(m *testing.M) {\n"
            "\tif os.Getenv(\"MARKER\") != \"\" {\n"
            "\t\tos.Exit(23)\n"
            "\t}\n"
            "\tos.Exit(m.Run())\n"
            "}"
        )
        source = (
            "package fixture\n\n"
            "import (\n\t\"os\"\n\t\"testing\"\n)\n\n"
            + declaration
            + "\n"
        )
        expected = hashlib.sha256(declaration.encode("utf-8")).hexdigest()
        with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
            lf = self.run_helper(Path(first), source.encode("utf-8"))
            crlf = self.run_helper(Path(second), source.replace("\n", "\r\n").encode("utf-8"))
        self.assertEqual(lf, crlf)
        self.assertEqual(
            lf["declarations"]["heavy"],
            [
                {
                    "file": "lifecycle_windows_test.go",
                    "normalizedSourceSha256": expected,
                }
            ],
        )


if __name__ == "__main__":
    unittest.main()
