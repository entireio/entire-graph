"""Run the pinned Entire writer beside Graph without shipping its Git dependencies."""

import pathlib
import shutil
import subprocess
import tempfile


def main():
    repo = pathlib.Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory() as tmp:
        mod = pathlib.Path(tmp) / "interop.mod"
        shutil.copyfile(repo / "go.mod", mod)
        shutil.copyfile(repo / "go.sum", mod.with_suffix(".sum"))
        subprocess.run(
            ["go", "run", "-mod=mod", f"-modfile={mod}", "./internal/invocationlog/testdata/interop"],
            cwd=repo,
            check=True,
            timeout=300,
        )


if __name__ == "__main__":
    main()
