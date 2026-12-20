"""Generate a test-only -overlay which exports inputs consumed by Go."""
import json
from pathlib import Path
import sys

out = Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
(out / "fixtures").mkdir(exist_ok=True)
sem = Path("internal/sem").resolve()
overlay = {str(sem / "rust_capture.go"): str(Path(__file__).with_name("capture.go.txt").resolve())}
for file, marks in [
    ("provider.go", [
        ("streamSnapshotWithWorkerCount", """
    fixture := rustStart("snapshot")
    if fixture!=nil {
        fixture.Profile=string(options.Profile)
        fixture.Worktree=options.Worktree
        fixture.Expected=len(sc.paths)
        sc.read=fixture.wrap(sc.read)
        defer fixture.save()
    }
"""),
        ("forEachRelation", """
    fixture := rustStart("relations")
    if fixture!=nil {
        fixture.Profile=string(spec.name)
        fixture.Expected=len(files)
        readContent=fixture.wrap(readContent)
        defer fixture.save()
    }
""")]),
    ("parser.go", [("(TreeSitterParser) ParseWithStatusCtx", """
    fixture := rustStart("parse")
    if fixture != nil {
        fixture.Expected=1
        fixture.record(path,content)
        defer fixture.save()
    }
""")])
]:
    src = (sem / file).read_text()
    for name, inject in marks:
        start = src.index("func " + name + "(")
        pos = src.index("\n", start) + 1
        if name == "streamSnapshotWithWorkerCount":
            pos = src.index("\tfileProgressEvery :=", pos)
        src = src[:pos] + inject + src[pos:]
    (out / file).write_text(src)
    overlay[str(sem / file)] = str(out / file)
(out / "overlay.json").write_text(json.dumps({"Replace": overlay}, indent=2))
