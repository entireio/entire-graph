"""Add pprof only to the benchmark driver, leaving the Go engine unchanged."""
import argparse
import json
from pathlib import Path
import subprocess

PROFILE = r'''
    base := os.Getenv("PROF")
    f, err := os.Create(base + ".cpu")
    if err != nil { panic(err) }
    if err = pprof.StartCPUProfile(f); err != nil { panic(err) }
    start := time.Now()
    defer func() {
        elapsed := time.Since(start)
        pprof.StopCPUProfile()
        f.Close()
        var m runtime.MemStats
        runtime.ReadMemStats(&m)
        fmt.Fprintf(os.Stderr, "elapsed=%s GOMAXPROCS=%d cgo=%d allocated=%d mallocs=%d gc=%d gcCPU=%f\n",
            elapsed, runtime.GOMAXPROCS(0), runtime.NumCgoCall(),
            m.TotalAlloc, m.Mallocs, m.NumGC, m.GCCPUFraction)
        h, err := os.Create(base+".mem")
        if err != nil { panic(err) }
        if err = pprof.Lookup("allocs").WriteTo(h,0); err != nil { panic(err) }
        h.Close()
    }()
'''


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path)
    cli.add_argument("--overlay", type=Path)
    args = cli.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    src = Path("bench/rust-production/snapshot.go").resolve()
    driver = src.read_text().replace('"os"', '"os"\n "runtime"\n "runtime/pprof"\n "time"')
    driver = driver.replace("out := bufio.", PROFILE + "out := bufio.")
    driver = driver.replace("err := sem.StreamSnapshot", "err = sem.StreamSnapshot")
    (out / "driver.go").write_text(driver)
    overlay = json.loads(args.overlay.read_text()) if args.overlay else {"Replace": {}}
    overlay["Replace"][str(src)] = str(out / "driver.go")
    dest = out / "pprof.json"
    dest.write_text(json.dumps(overlay))
    subprocess.run(["go", "build", "-buildvcs=false", f"-overlay={dest}",
                    "-o", out / "profile", src], check=True)


if __name__ == "__main__":
    main()
