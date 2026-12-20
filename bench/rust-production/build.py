"""Build the real provider with optional Rust replacements, outside the source tree."""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PARTS = ("c", "syntax", "relations", "structure")


def build(dest, parts):
    dest = dest.resolve()
    dest.mkdir(exist_ok=True, parents=True)
    package = ROOT / "internal/sem"
    inputs = {str(f.relative_to(ROOT)): f.read_text() for f in package.glob("*.go")
              if not f.name.endswith("_test.go")}
    files = inputs.copy()
    replacements = {}
    modules = []
    for part in parts:
        source = ROOT / "rust/graph-core/src/shared" / (part + ".rs")
        modules.append(f'#[path = {json.dumps(str(source), ensure_ascii=False)}] mod {part};')
        spec = importlib.util.spec_from_file_location(part, HERE / "overlay" / (part + ".py"))
        plugin = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(plugin)
        plugin.patch(files)
        for bridge in sorted((HERE / "overlay").glob(part + "_*.go")):
            replacements[str(package / ("rust_" + bridge.name))] = str(bridge)
    for name in files:
        if files[name] != inputs[name]:
            patched = dest / Path(name).name
            patched.write_text(files[name])
            replacements[str(ROOT / name)] = str(patched)
    crate = dest / "lib.rs"
    crate.write_text("\n".join(modules) + "\n")
    lib = dest / "libproduction.a"
    subprocess.run(["rustc", "--edition=2021", "--crate-type=staticlib", "-C", "panic=abort",
                    "-O", str(crate), "-o", str(lib)], check=True)
    # Force Go to relink when only the native library changes.
    digest = hashlib.sha256(lib.read_bytes()).hexdigest()
    link = dest / "rust_link.go"
    link.write_text(f'// archive {digest}\npackage sem\n// #cgo LDFLAGS: "{lib}"\nimport "C"\n')
    replacements[str(package / link.name)] = str(link)
    overlay = dest / "overlay.json"
    overlay.write_text(json.dumps({"Replace": replacements}, indent=2))
    subprocess.run(["go", "build", "-buildvcs=false", f"-overlay={overlay}", "-o",
                    str(dest / "port"), str(HERE / "snapshot.go")], cwd=ROOT, check=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("dest", type=Path)
    cli.add_argument("parts", nargs="*", help="default " + " ".join(PARTS))
    args = cli.parse_args()
    if any(p not in PARTS for p in args.parts):
        cli.error("unknown Rust module")
    build(args.dest, args.parts or PARTS)
