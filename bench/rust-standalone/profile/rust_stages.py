"""Instrument a disposable copy of the Rust fast provider. Run from the repository root."""
import argparse
import hashlib
import json
import os
import re
import time
from pathlib import Path
import shutil
import subprocess

CLOCKS = r"""
#include <stdint.h>
#include <stdlib.h>
#include <time.h>
#include <sys/resource.h>
static uint64_t ns(clockid_t id) {
    struct timespec t;
    if (clock_gettime(id, &t)) abort();
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}
uint64_t process_ns(void) { return ns(CLOCK_PROCESS_CPUTIME_ID); }
uint64_t thread_ns(void) { return ns(CLOCK_THREAD_CPUTIME_ID); }
uint64_t child_ns(void) {
    struct rusage u;
    if (getrusage(RUSAGE_CHILDREN, &u)) abort();
    return (uint64_t)(u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1000000000 +
        (u.ru_utime.tv_usec + u.ru_stime.tv_usec) * 1000;
}
"""

PROFILE = r"""
use std::{cell::RefCell, collections::BTreeMap, time::Instant};
use serde::Serialize;

extern "C" {
    fn process_ns() -> u64;
    fn thread_ns() -> u64;
    fn child_ns() -> u64;
}
#[derive(Default,Serialize)]
struct Costs {
    calls: u64,
    wall_ns: u64,
    cpu_ns: u64,
    child_ns: u64,
}
thread_local! {
    static PHASE: RefCell<Phase> = RefCell::new(Phase::start());
    static DETAIL: RefCell<BTreeMap<&'static str, Costs>> = RefCell::new(BTreeMap::new());
}

pub struct Phase(Instant,u64,u64);
impl Phase {
    pub fn start() -> Self {
        unsafe {Self(Instant::now(),process_ns(),child_ns())}
    }
    pub fn end(&mut self, label: &'static str) {
        let n=Self::start();
        let c=Costs{calls:1, wall_ns:(n.0-self.0).as_nanos() as u64,
            cpu_ns:n.1-self.1, child_ns:n.2-self.2};
        eprintln!("{}",serde_json::json!({"phase":label,"cost":c}));
        *self=n;
    }
}
pub fn start() { PHASE.with(|_| ()); }
pub fn end(label: &'static str) { PHASE.with(|p| p.borrow_mut().end(label)); }
pub fn timed<T>(label:&'static str,f:impl FnOnce()->T)->T{
    let start=Instant::now();
    let cpu=unsafe {thread_ns()};
    let result=f();
    let cpu=unsafe {thread_ns()}-cpu;
    let wall=start.elapsed().as_nanos() as u64;
    DETAIL.with(|values|{
        let mut values=values.borrow_mut();
        let c=values.entry(label).or_default();
        c.calls+=1;
        c.wall_ns+=wall;
        c.cpu_ns+=cpu;
    });
    result
}
pub fn flush() {
    DETAIL.with(|values|eprintln!("{}",serde_json::json!({"thread_detail": *values.borrow()})));
}
"""


def patch(file, source, replacement):
    text = file.read_text()
    if text.count(source) != 1:
        raise ValueError(f"{file}: expected one occurrence of {source!r}")
    file.write_text(text.replace(source, replacement))


def timed(file, expr, label):
    patch(file, expr, f'crate::profile::timed("{label}", || {expr})')


def build(directory):
    root = Path.cwd()
    crate = directory / "rust/graph-core"
    shutil.copytree(root / "rust/graph-core", crate,
                    ignore=shutil.ignore_patterns("target"))
    (directory / "internal").symlink_to(root / "internal")
    (crate / "clocks.c").write_text(CLOCKS)
    patch(crate / "build.rs", "fn main() {",
          'fn main() { cc::Build::new().file("clocks.c").compile("clocks");')
    src = crate / "src"
    (src / "profile.rs").write_text(PROFILE)
    main = src / "lib.rs"
    patch(main, "mod stream;", "mod profile;\nmod stream;")
    patch(main, "    let args: Vec<_> = std::env::", "    profile::start();\n    let args: Vec<_> = std::env::")
    for marker, phase in [
            ("out.header(&inv, full)?;", "inventory_and_header"),
            ("populate(&mut inv);", "parse_and_ids"),
            ("    let mut seen = HashSet::new();", "file_symbol_output"),
            ("symbols::structural(inv, &mut observe);", "structure"),
            ("syntax::registrations::resolve(inv, &mut observe);", "route_registration"),
            ("edges::resolve_masked(inv, &mut observe, &routes.masks, &routes.handled);", "imports_calls_routes"),
            ("yaml::resolve(inv, &mut emit);", "resources"),
            ("    status?;", "configs")]:
        patch(main, marker, marker + f'\n    profile::end("{phase}");')
    patch(main, "    out.flush()", '''    out.flush()?;
    profile::end("externals_summary_flush");
    profile::flush();
    Ok(())''')
    patch(main, "                warnings\n", "                profile::flush();\n                warnings\n")
    timed(main, "                        parse(f)", "parse")
    timed(main, "symbols::records(key, f, parsed.entities)", "ids")
    syntax = src / "syntax.rs"
    timed(syntax, "parser.parse(&masked)", "tree_sitter")
    timed(syntax, "visit(root, src, lang as u32, LIMIT, &AtomicU32::new(0))", "js_ts_go_walk")
    timed(syntax, "recovery::supplement(path, src, &mut parsed.entities)", "js_ts_recovery")
    timed(syntax, """out
            .rows
            .iter()
            .map(|row| extra::adjust(row, src, lang, metadata(row, &out.names, src)))
            .collect()""", "metadata")
    edges = src / "edges.rs"
    timed(edges, "modules::Modules::new(inv)", "modules")
    timed(edges, "imports::scan(f, &source, &modules, emit)", "imports")
    timed(edges, "calls.scan_profile(extra.as_ref(), Some(from), block, range.start, emit)", "symbol_calls")
    timed(edges, "calls.scan_profile(extra.as_ref(), None, &top, 0, emit)", "top_level_calls")
    route, = re.findall(r"routes::scan\([^;]+\)", edges.read_text())
    timed(edges, route, "route_literals")
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked"],
                   cwd=crate, check=True)
    return crate / "target/release/standalone-graph"


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def run(binary, repo, reference, output):
    env = {k:v for k,v in os.environ.items() if not k.startswith(("GIT_", "ENTIRE_"))}
    env.update(GIT_CONFIG_GLOBAL=os.devnull,GIT_CONFIG_SYSTEM=os.devnull,GIT_NO_REPLACE_OBJECTS="1",GIT_NO_LAZY_FETCH="1")
    log = output.with_suffix(".log")
    load=os.getloadavg()[0]
    with output.open("wb") as stream, log.open("wb") as events:
        start=time.monotonic()
        with subprocess.Popen([binary,repo],stdout=stream,stderr=events,env=env) as child:
            _,status,usage=os.wait4(child.pid,0)
            wall=time.monotonic()-start
            child.returncode=os.waitstatus_to_exitcode(status)
            if child.returncode:
                raise RuntimeError(log.read_text())
    subprocess.run(["cmp","-s",reference,output],check=True)
    stats=dict(wall_s=wall,cpu_s=usage.ru_utime+usage.ru_stime,load1=load,
               sha256=digest(output),
               phases={},thread_detail={})
    for line in log.read_text().splitlines():
        event=json.loads(line)
        if "phase" in event:
            stats["phases"][event["phase"]]=event["cost"]
        else:
            for label,totals in event["thread_detail"].items():
                row=stats["thread_detail"].setdefault(label,{})
                for k,v in totals.items():
                    row[k]=row.get(k,0)+v
    output.with_suffix(".json").write_text(json.dumps(stats,indent=2)+"\n")
    for section in ("phases","thread_detail"):
        print(section)
        for label,cost in stats[section].items():
            print("%24s %8.3f cpu %8.3f wall %8.3f child %d" % (label,cost["cpu_ns"]/1e9,cost["wall_ns"]/1e9,cost["child_ns"]/1e9,cost["calls"]))
    print("net",stats["wall_s"],stats["cpu_s"],stats["sha256"])


if __name__=="__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directory", type=Path, help="empty scratch directory")
    cli.add_argument("repo", type=Path, help="same absolute Git root as the Go reference")
    cli.add_argument("reference", type=Path, help="production Go snapshot")
    args = cli.parse_args()
    directory = args.directory.resolve()
    if directory.exists() and any(directory.iterdir()):
        cli.error("scratch directory must be empty")
    binary = build(directory)
    run(binary, args.repo, args.reference, directory/"rust.ndjson")
