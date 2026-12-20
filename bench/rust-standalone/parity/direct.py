"""Generate an overlay to feed Rust records to unmodified Go test assertions."""
import json
from pathlib import Path
import argparse
import re

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("work", type=Path)
mode = parser.add_mutually_exclusive_group()
mode.add_argument("--both", action="store_true", help="dispatch snapshots and raw parser calls")
mode.add_argument("--parser", action="store_true", help="dispatch raw parser requests instead of snapshots")
parser.add_argument("--captures", type=Path, help="directory with fixture captures to select tests")
args = parser.parse_args()
out = args.work.resolve()
out.mkdir(parents=True, exist_ok=True)
(out / "events").mkdir(exist_ok=True)
sem = Path("internal/sem").resolve()
overlay = {
    str(sem / ("rust_" + src + ".go")): str(Path(__file__).with_name(src + ".go.txt").resolve())
    for src in ("capture", "direct")
}
if args.parser or args.both:
    if args.parser:
        overlay.pop(str(sem / "rust_direct.go"))
    overlay[str(sem / "rust_parser.go")] = str(Path(__file__).with_name("parser.go.txt").resolve())
    # Exclude direct assertions on private metadata not present in the
    # standalone Entity. Keep their original tests and log the exclusions.
    private = set()
    parameters = set()
    for test_file in sem.glob("*_test.go"):
        for test in re.split(r"(?m)^func ", test_file.read_text())[1:]:
            name = test.split("(", 1)[0].strip()
            if name.startswith("Test") and re.search(
                r"\b(paramTypeText|returnTypeText|"
                r"signatureTypesKnown|similaritySource|cPlusPlusOwners|cLinkage)\b", test
            ):
                private.add(name)
            # Only the JS/TS parity parser exposes formal parameter names.
            if name.startswith("Test") and re.search(r"\bparameterNames(?:Known)?\b", test):
                parameters.add(name)
    exclusions = out / "exclusions.go"
    exclusions.write_text("package sem\nvar rustPrivateMetadataTests = map[string]bool{\n" +
                          "".join(json.dumps(test)+":true,\n" for test in sorted(private)) + "}\n" +
                          "var rustParameterMetadataTests = map[string]bool{\n" +
                          "".join(json.dumps(test)+":true,\n" for test in sorted(parameters)) + "}\n")
    overlay[str(sem / "rust_exclusions.go")] = str(exclusions)
    provider = sem / "parser.go"
    source = provider.read_text()
    needle = "\tflowJS := false"
    if source.count(needle) != 1:
        raise ValueError("parser source changed")
    source = source.replace(needle, """
    if entities,status,used := rustParse(ctx,path,spec.language,content); used {
        return entities,spec.language,status
    }
""" + needle)
    patched = out / provider.name
    patched.write_text(source)
    overlay[str(provider)] = str(patched)
if not args.parser:
    provider = sem / "provider.go"
    source = provider.read_text()
    needle = "\tfileProgressEvery := len(sc.paths) / 100"
    if source.count(needle) != 1:
        raise ValueError("provider source changed")
    source = source.replace(needle, """
        if rustEligible(sc, options) {
            return rustDirect(ctx, sc, providerVersion, emit)
        }
    """ + needle)
    patched = out / provider.name
    patched.write_text(source)
    overlay[str(provider)] = str(patched)
(out / "overlay.json").write_text(json.dumps({"Replace": overlay}, indent=2))

if args.captures:
    snapshots, parses = set(), set()
    for fixture in (args.captures / "fixtures").glob("*.json"):
        row = json.loads(fixture.read_bytes())
        test = row["Test"]
        if not test:
            continue
        if row["Kind"] == "parse":
            parses.add(test)
        if row["Kind"] == "snapshot" and row["Profile"] == "fast" and not row["Worktree"]:
            snapshots.add(test)

    def write_filter(name, tests):
        pattern = "^(" + "|".join(sorted(map(re.escape, tests))) + ")$" if tests else "^$"
        (out / name).write_text(pattern + "\n")

    if not args.parser:
        write_filter("fast-tests.txt", snapshots)
    if args.parser or args.both:
        write_filter("parser-tests.txt", parses)
    if args.both:
        write_filter("both-tests.txt", snapshots | parses)
