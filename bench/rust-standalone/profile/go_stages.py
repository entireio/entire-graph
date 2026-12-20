"""Instrument production fast snapshot stages with a removable Go overlay.

Run from repository root. Example:
    python3 go_stages.py /tmp/go-stages
    /tmp/go-stages/stages /path/to/angular >angular.ndjson 2>phases.json

--overlay accepts an existing go build overlay. The production files stay
untouched. This diagnostic is for a single call to sem.StreamSnapshot. Only
the synchronous reducer takes timestamps. Emission, encoding and writes are
charged to the producing stage, as are deferred, lazy reads of Git blobs.
RUSAGE_CHILDREN charges a subprocess when it is reaped, so compare child CPU
at whole-process scope only. The stages do not include startup or teardown.
"""
import argparse
import json
from pathlib import Path
import subprocess

CLOCK = r'''package sem

import (
    "encoding/json"
    "os"
    "syscall"
    "time"
)

// All marks run on the calling goroutine, including marks around the two
// parallel pipelines. No instrumentation runs per record or in workers.
type stageUsage struct {
    Phase string
    WallSeconds, SelfCPUSeconds, ChildrenCPUSeconds float64
}
type stageSample struct {
    start time.Time
    self, children float64
}
var stageSamples []stageUsage
var previousStageSample stageSample

func stageCPU(who int) float64 {
    var r syscall.Rusage
    if err := syscall.Getrusage(who, &r); err != nil { panic(err) }
    return float64(r.Utime.Nano()+r.Stime.Nano()) * 1e-9
}
func stageMark(label string) {
    curr := stageSample{time.Now(), stageCPU(syscall.RUSAGE_SELF), stageCPU(syscall.RUSAGE_CHILDREN)}
    if label != "" {
        prev := previousStageSample
        stageSamples = append(stageSamples, stageUsage{
            label, curr.start.Sub(prev.start).Seconds(), curr.self-prev.self, curr.children-prev.children,
        })
    }
    previousStageSample = curr
}
func BeginStageProfile() {
    stageSamples = make([]stageUsage, 0, 24)
    stageMark("")
}
func EndStageProfile() {
    stageMark("finalize_emit_close_flush")
    if err := json.NewEncoder(os.Stderr).Encode(stageSamples); err != nil { panic(err) }
}
'''


def inject(source, anchor, code):
    if source.count(anchor) != 1:
        raise ValueError(f"expected exactly one occurrence of {anchor!r}")
    return source.replace(anchor, code + "\n" + anchor)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path)
    cli.add_argument("--overlay", type=Path)
    cli.add_argument("--driver", type=Path, help="override source for the benchmark entry point")
    args = cli.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    package = Path("internal/sem").resolve()
    provider = package / "provider.go"
    driver = Path("bench/rust-production/snapshot.go").resolve()
    overlay = json.loads(args.overlay.read_text()) if args.overlay else {"Replace": {}}
    replacements = overlay["Replace"]

    def read(path):
        return Path(replacements.get(str(path), path)).read_text()

    def patch(path, text):
        output = out / path.name
        output.write_text(text)
        replacements[str(path)] = str(output)

    source = read(provider)
    marks = [
        ("inventory_open", "\tif opened.prime != nil {"),
        ("inventory_prime", "\temitProgress(BuildPhaseInventory, 0, 0, 0)"),
        ("header_aliases", "\terr = runProviderFilePipeline(ctx, ctx.Err, sc.paths, workers,"),
        ("parse_emit", "\temitProgress(BuildPhaseParse, len(sc.paths), symbolCount, relationCount)"),
        ("structural_index_emit", "\thandledRoutes := map[string]struct{}{}"),
        ("routes_other", "\t\tfor _, r := range jsDirectRouteRelations(files, recordsByFile, readContent) {"),
        ("routes_js_direct", "\tmanifestImports := buildManifestImportResolver(files, readContent, shouldStop)"),
        ("manifest_setup", "\tif profileNeedsPerFileScan(spec) {"),
        ("per_file_relations_emit", "\t\tfor _, r := range crossFileExpressRouterRelations(files, recordsByFile, readContent, knownFiles, shouldStop) {"),
        ("routes_express_emit", "\t\tfor _, r := range pythonIncludeRouterRelations(files, recordsByFile, readContent, knownFiles, shouldStop) {"),
        ("other_cross_file", "\tif spec.emits(\"RESOURCE_DEPENDS_ON\") {"),
        ("resources_emit", "\tif spec.emits(\"CONFIGURES\") {"),
        ("configs_emit", "\temitProgress(BuildPhaseRelations, len(sc.paths), symbolCount, relationCount)\n\n\tstartPhase()"),
    ]
    for label, anchor in marks:
        source = inject(source, anchor, f'\tstageMark("{label}")')
    patch(provider, source)
    patch(package / "snapshot_stage_profile.go", CLOCK)
    driver_source = args.driver.read_text() if args.driver else read(driver)
    start = "\terr := sem.StreamSnapshot(" if "err := sem.StreamSnapshot(" in driver_source else "\terr = sem.StreamSnapshot("
    driver_source = inject(driver_source, start, "\tsem.BeginStageProfile()")
    driver_source = inject(driver_source, "\tif err != nil {\n\t\tfmt.Fprintln(os.Stderr, err)", "\tsem.EndStageProfile()")
    patch(driver, driver_source)
    dest = out / "overlay.json"
    dest.write_text(json.dumps(overlay, indent=2))
    subprocess.run(["go", "build", "-buildvcs=false", f"-overlay={dest}",
                    "-o", out / "stages", driver], check=True)


if __name__ == "__main__":
    main()
