"""Reproducibility guards for the vendored adapters in this kit.

Every test here protects a property that, when it broke, made the kit runnable
on exactly one machine or made an infrastructure failure look like a benchmark
result. They need no third-party package: the three adapters under test import
only the standard library.
"""

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from bench.memory.benchmarks.common import (
    cmm_client,
    entire_client,
    graphify_client,
    runmeta,
)
from bench.memory.benchmarks.common.cmm_client import CmmClient
from bench.memory.benchmarks.common.entire_client import (
    EntireMemoryClient,
    make_memory_client,
)
from bench.memory.benchmarks.common.graphify_client import GraphifyClient

_COMMON = Path(__file__).resolve().parent
_KIT = _COMMON.parents[1]

# The BM25 exclusion list of `src/mcp/mcp.c::bm25_search`, before and after
# `patches/0005-cmm-v0.9.0-markdown-sections.patch`. Spelled out here rather
# than imported from the adapter so that the adapter's build fingerprints are
# checked against the patch itself, not against a copy of themselves.
_STOCK_EXCLUSION = b"'File','Folder','Module','Section','Variable','Project'"
_PATCHED_EXCLUSION = b"'File','Folder','Module','Variable','Project'"


def _clean_env(**overrides: str) -> dict:
    """os.environ with every adapter variable removed, then ``overrides`` applied."""
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("GRAPHIFY_", "CMM_", "ENTIRE_"))
    }
    env.update(overrides)
    return env


def _in_directory(case: unittest.TestCase, directory: str) -> None:
    """Run the rest of ``case`` from ``directory``, restoring the cwd afterwards.

    A relative configuration value (``./binary``) is only meaningful against a
    known cwd, and that is exactly the spelling these tests are about.
    """
    case.addCleanup(os.chdir, os.getcwd())
    os.chdir(directory)


class AdapterDefaultsArePortableTest(unittest.TestCase):
    """No adapter default may encode one contributor's directory layout."""

    def test_no_adapter_default_points_into_a_home_directory(self) -> None:
        offenders = []
        for path in sorted(_COMMON.glob("*_client.py")):
            for lineno, line in enumerate(
                path.read_text(encoding="utf-8").splitlines(), start=1
            ):
                if re.search(r'["\'](?:/home/|/Users/)[^"\']*["\']', line):
                    offenders.append(f"{path.name}:{lineno}: {line.strip()}")
        self.assertEqual(
            [],
            offenders,
            "adapter defaults must be portable or required-and-validated; "
            "an absolute path under someone's home directory is neither:\n"
            + "\n".join(offenders),
        )


def _write_graphify_source(
    directory: str, *, serve: str | None = None, networkx: str | None = None
) -> str:
    """Write the smallest tree that IS a graphify checkout for this adapter.

    The adapter puts ``GRAPHIFY_SOURCE`` on ``sys.path`` and imports
    ``graphify.extractors.markdown.extract_markdown`` and the four
    ``graphify.serve`` entry points out of it, so those files -- not merely a
    directory -- are what "configured" means. ``networkx`` is written into the
    same tree because the bridge imports it AFTER inserting the source, which
    is what lets these tests exercise the interpreter probe with no
    third-party package installed.
    """
    package = os.path.join(directory, "graphify")
    extractors = os.path.join(package, "extractors")
    os.makedirs(extractors, exist_ok=True)
    for init in (os.path.join(package, "__init__.py"), os.path.join(extractors, "__init__.py")):
        Path(init).write_text("", encoding="utf-8")
    Path(extractors, "markdown.py").write_text(
        "def extract_markdown(*args, **kwargs):\n    return None\n", encoding="utf-8"
    )
    Path(package, "serve.py").write_text(
        serve
        if serve is not None
        else (
            "def _query_terms(*a, **k):\n    return []\n\n"
            "def _score_query(*a, **k):\n    return []\n\n"
            "def _pick_seeds(*a, **k):\n    return []\n\n"
            "def _bfs(*a, **k):\n    return []\n"
        ),
        encoding="utf-8",
    )
    Path(directory, "networkx.py").write_text(
        networkx if networkx is not None else "__version__ = '0.0-stub'\n",
        encoding="utf-8",
    )
    return directory


class GraphifyRequiredConfigurationTest(unittest.TestCase):
    def test_missing_interpreter_env_fails_with_the_variable_to_set(self) -> None:
        with patch.dict(os.environ, _clean_env(), clear=True):
            with self.assertRaises(RuntimeError) as ctx:
                GraphifyClient()
        self.assertIn("GRAPHIFY_PYTHON", str(ctx.exception))

    def test_unusable_interpreter_path_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            bogus = os.path.join(tmp, "no-such-python")
            with patch.dict(
                os.environ, _clean_env(GRAPHIFY_PYTHON=bogus), clear=True
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        self.assertIn("GRAPHIFY_PYTHON", str(ctx.exception))

    def test_missing_source_env_fails_with_the_variable_to_set(self) -> None:
        with patch.dict(
            os.environ, _clean_env(GRAPHIFY_PYTHON=sys.executable), clear=True
        ):
            with self.assertRaises(RuntimeError) as ctx:
                GraphifyClient()
        self.assertIn("GRAPHIFY_SOURCE", str(ctx.exception))

    def test_validated_configuration_constructs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            source = _write_graphify_source(os.path.join(tmp, "graphify"))
            with patch.dict(
                os.environ,
                _clean_env(
                    GRAPHIFY_PYTHON=sys.executable,
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                client = GraphifyClient()
        self.assertEqual(sys.executable, client.python)
        self.assertEqual(source, client.source)

    @staticmethod
    def _fake_interpreter(directory: str, name: str = "fake-python") -> str:
        path = os.path.join(directory, name)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write("#!/bin/sh\nexit 0\n")
        os.chmod(path, 0o755)
        return path

    def test_a_bare_interpreter_name_is_resolved_on_path(self) -> None:
        """`GRAPHIFY_PYTHON=python3.12` is portable configuration, not a defect.

        Requiring the arm to be configured is not the same as requiring a path:
        a bare name is what `subprocess` itself accepts and is the spelling that
        survives being moved to another machine, so it must resolve on PATH the
        way a bare `CMM_BIN` already does.
        """
        with tempfile.TemporaryDirectory() as tmp:
            interpreter = self._fake_interpreter(tmp)
            source = _write_graphify_source(os.path.join(tmp, "graphify"))
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=tmp,
                    GRAPHIFY_PYTHON="fake-python",
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                client = GraphifyClient()
            self.assertEqual(interpreter, client.python)

    def test_a_bare_interpreter_name_absent_from_path_is_still_rejected(self) -> None:
        """The other direction: PATH resolution must not become "anything goes"."""
        with tempfile.TemporaryDirectory() as tmp:
            empty = os.path.join(tmp, "empty")
            os.makedirs(empty)
            source = _write_graphify_source(os.path.join(tmp, "graphify"))
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=empty,
                    GRAPHIFY_PYTHON="no-such-python",
                    GRAPHIFY_SOURCE=source,
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        self.assertIn("GRAPHIFY_PYTHON", str(ctx.exception))

    def test_a_relative_interpreter_spelling_is_not_a_path_lookup(self) -> None:
        """`./python` means "in this directory" and must not decay to a bare name.

        `str(Path("./python"))` drops the `./`, after which the subprocess
        resolves the name on PATH -- here, onto a different interpreter.
        """
        with tempfile.TemporaryDirectory() as tmp:
            here, elsewhere = os.path.join(tmp, "here"), os.path.join(tmp, "elsewhere")
            source = os.path.join(tmp, "graphify")
            for directory in (here, elsewhere):
                os.makedirs(directory)
            _write_graphify_source(source)
            self._fake_interpreter(elsewhere)
            self._fake_interpreter(here)
            _in_directory(self, here)
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=elsewhere,
                    GRAPHIFY_PYTHON="./fake-python",
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                client = GraphifyClient()
                self.assertTrue(
                    os.path.isabs(client.python),
                    f"a relative interpreter decayed to {client.python!r}, which "
                    "a subprocess would look up on PATH",
                )
                self.assertEqual(
                    os.path.join(os.getcwd(), "fake-python"), client.python
                )


    # -- the directory must BE a graphify checkout ------------------------

    def test_an_unrelated_directory_is_not_a_graphify_checkout(self) -> None:
        """`is a directory` is not evidence. An empty or unrelated directory
        used to construct cleanly and fail hundreds of documents into the
        ingest, as an opaque subprocess error from the bridge."""
        with tempfile.TemporaryDirectory() as tmp:
            source = os.path.join(tmp, "not-graphify")
            os.makedirs(os.path.join(source, "docs"))
            with patch.dict(
                os.environ,
                _clean_env(
                    GRAPHIFY_PYTHON=sys.executable,
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        message = str(ctx.exception)
        self.assertIn("GRAPHIFY_SOURCE", message)
        self.assertIn("graphify/extractors/markdown.py", message)

    def test_a_checkout_missing_an_entry_point_names_the_symbol(self) -> None:
        """The adapter imports four names out of `graphify.serve`. A checkout
        that no longer defines one of them is unusable for this arm, and the
        error has to say which."""
        with tempfile.TemporaryDirectory() as tmp:
            source = _write_graphify_source(
                os.path.join(tmp, "graphify"),
                serve=(
                    "def _query_terms(*a, **k):\n    return []\n\n"
                    "def _pick_seeds(*a, **k):\n    return []\n\n"
                    "def _bfs(*a, **k):\n    return []\n"
                ),
            )
            with patch.dict(
                os.environ,
                _clean_env(
                    GRAPHIFY_PYTHON=sys.executable,
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        message = str(ctx.exception)
        self.assertIn("_score_query", message)
        self.assertIn("graphify/serve.py", message)

    def test_a_checkout_the_interpreter_cannot_import_is_rejected(self) -> None:
        """The files can be present and still not import: the checkout's own
        dependencies are resolved by the SELECTED interpreter, not by this one."""
        with tempfile.TemporaryDirectory() as tmp:
            source = _write_graphify_source(
                os.path.join(tmp, "graphify"),
                serve=(
                    "import graphify_missing_dependency\n\n"
                    "def _query_terms(*a, **k):\n    return []\n\n"
                    "def _score_query(*a, **k):\n    return []\n\n"
                    "def _pick_seeds(*a, **k):\n    return []\n\n"
                    "def _bfs(*a, **k):\n    return []\n"
                ),
            )
            with patch.dict(
                os.environ,
                _clean_env(
                    GRAPHIFY_PYTHON=sys.executable,
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        message = str(ctx.exception)
        self.assertIn("GRAPHIFY_PYTHON", message)
        self.assertIn("graphify_missing_dependency", message)

    def test_networkx_is_required_of_the_selected_interpreter(self) -> None:
        """The bridge builds and queries the graph with networkx, so an
        interpreter without it produces a run that dies at ingest. The stub
        shadows any installed networkx because the probe inserts the source
        first, exactly as the bridge does."""
        with tempfile.TemporaryDirectory() as tmp:
            source = _write_graphify_source(
                os.path.join(tmp, "graphify"),
                networkx="raise ImportError('no networkx here')\n",
            )
            with patch.dict(
                os.environ,
                _clean_env(
                    GRAPHIFY_PYTHON=sys.executable,
                    GRAPHIFY_SOURCE=source,
                    GRAPHIFY_STATE_ROOT=os.path.join(tmp, "state"),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    GraphifyClient()
        message = str(ctx.exception)
        self.assertIn("networkx", message)


class CmmBinaryResolutionTest(unittest.TestCase):
    """The cmm arm publishes a PATCHED build, so it must never run an unverified one.

    The published row is `cmm (patched, Markdown-Section)`: `patches/0005` drops
    `'Section'` from the two BM25 exclusion lists in `src/mcp/mcp.c`. The shipped
    v0.9.0 build retrieves *nothing* on a prose corpus, so resolving a bare name
    on PATH could attribute a shipped build's score to the patched row -- a
    silently wrong number, which is the one failure this kit exists to prevent.
    Every accepted binary is therefore fingerprinted against the build the
    operator declared, and anything else aborts at construction.
    """

    @staticmethod
    def _binary(directory: str, marker: bytes, name: str = "codebase-memory-mcp") -> str:
        path = os.path.join(directory, name)
        with open(path, "wb") as handle:
            handle.write(b"#!/bin/sh\n# fake cmm build\n# " + marker + b"\nexit 0\n")
        os.chmod(path, 0o755)
        return path

    def _patched(self, directory: str, name: str = "codebase-memory-mcp") -> str:
        return self._binary(directory, _PATCHED_EXCLUSION, name)

    def _stock(self, directory: str, name: str = "codebase-memory-mcp") -> str:
        return self._binary(directory, _STOCK_EXCLUSION, name)

    @staticmethod
    def _state(tmp: str) -> str:
        return os.path.join(tmp, "state")

    def test_a_binary_on_path_is_never_selected_implicitly(self) -> None:
        """Even a perfectly good binary on PATH must be named, not discovered."""
        with tempfile.TemporaryDirectory() as tmp:
            self._patched(tmp)
            with patch.dict(
                os.environ,
                _clean_env(PATH=tmp, CMM_STATE_ROOT=self._state(tmp)),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_BIN", str(ctx.exception))

    def test_the_shipped_unpatched_build_is_refused(self) -> None:
        """The regression: a stock v0.9.0 binary must not score as the patched row."""
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._stock(tmp)
            with patch.dict(
                os.environ,
                _clean_env(CMM_BIN=binary, CMM_STATE_ROOT=self._state(tmp)),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        message = str(ctx.exception)
        self.assertIn("CMM_UNPATCHED_BINARY", message)
        self.assertIn("Markdown-Section", message)
        self.assertIn("CMM_BUILD", message)

    def test_the_patched_build_is_accepted_and_labelled(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._patched(tmp)
            with patch.dict(
                os.environ,
                _clean_env(CMM_BIN=binary, CMM_STATE_ROOT=self._state(tmp)),
                clear=True,
            ):
                client = CmmClient()
        self.assertEqual(binary, client.binary)
        self.assertEqual("patched", client.build)

    def test_a_binary_carrying_neither_fingerprint_is_refused(self) -> None:
        """An unidentifiable build fails loudly; it never falls back to trusted."""
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._binary(tmp, b"some other program entirely")
            with patch.dict(
                os.environ,
                _clean_env(CMM_BIN=binary, CMM_STATE_ROOT=self._state(tmp)),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_UNVERIFIED_BINARY", str(ctx.exception))

    def test_the_shipped_build_runs_only_when_it_is_declared(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._stock(tmp)
            with patch.dict(
                os.environ,
                _clean_env(
                    CMM_BIN=binary,
                    CMM_BUILD="stock",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                client = CmmClient()
        self.assertEqual("stock", client.build)

    def test_declaring_the_shipped_build_still_rejects_a_patched_binary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._patched(tmp)
            with patch.dict(
                os.environ,
                _clean_env(
                    CMM_BIN=binary,
                    CMM_BUILD="stock",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_BUILD", str(ctx.exception))

    def test_an_unknown_build_declaration_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._patched(tmp)
            with patch.dict(
                os.environ,
                _clean_env(
                    CMM_BIN=binary,
                    CMM_BUILD="probably-patched",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_BUILD", str(ctx.exception))

    def test_every_fingerprint_split_at_a_chunk_boundary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "cmm"
            for build, marker in cmm_client._MARKERS.items():
                for split in range(len(marker) + 1):
                    with self.subTest(build=build, split=split):
                        binary.write_bytes(b"\x00" * ((1 << 20) - split) + marker)
                        self.assertEqual(cmm_client._fingerprints(str(binary)), {build})

    def test_both_fingerprints_are_explicitly_reported_and_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._binary(tmp, _PATCHED_EXCLUSION + b"\x00" + _STOCK_EXCLUSION)
            for declared in ("patched", "stock"):
                with self.subTest(declared=declared):
                    with self.assertRaisesRegex(RuntimeError, "both stock and patched"):
                        cmm_client._verify_build(binary, declared)

    def test_the_fingerprint_survives_a_chunk_boundary(self) -> None:
        """A real binary is megabytes; the scan must not miss a straddling marker."""
        with tempfile.TemporaryDirectory() as tmp:
            binary = os.path.join(tmp, "codebase-memory-mcp")
            marker = _PATCHED_EXCLUSION
            with open(binary, "wb") as handle:
                handle.write(b"\x00" * ((1 << 20) - (len(marker) // 2)))
                handle.write(marker)
                handle.write(b"\x00" * (1 << 20))
            os.chmod(binary, 0o755)
            with patch.dict(
                os.environ,
                _clean_env(CMM_BIN=binary, CMM_STATE_ROOT=self._state(tmp)),
                clear=True,
            ):
                client = CmmClient()
        self.assertEqual("patched", client.build)

    def test_a_named_bare_binary_is_resolved_on_path(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            binary = self._patched(tmp)
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=tmp,
                    CMM_BIN="codebase-memory-mcp",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                client = CmmClient()
        self.assertEqual(binary, client.binary)

    def test_binary_absent_from_path_fails_at_construction(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=tmp,
                    CMM_BIN="codebase-memory-mcp",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_BIN", str(ctx.exception))

    def test_the_build_fingerprints_are_the_patch_0005_exclusion_lists(self) -> None:
        """The fingerprints must track the patch, not the other way round."""
        patch_text = (
            _KIT / "patches" / "0005-cmm-v0.9.0-markdown-sections.patch"
        ).read_text(encoding="utf-8")
        removed = [
            line for line in patch_text.splitlines()
            if line.startswith("-") and not line.startswith("---")
        ]
        added = [
            line for line in patch_text.splitlines()
            if line.startswith("+") and not line.startswith("+++")
        ]
        self.assertTrue(
            all(_STOCK_EXCLUSION.decode() in line for line in removed),
            "patch 0005 no longer removes exactly the shipped exclusion list",
        )
        self.assertTrue(
            any(_PATCHED_EXCLUSION.decode() in line for line in added),
            "patch 0005 no longer introduces the patched exclusion list",
        )
        self.assertEqual(_STOCK_EXCLUSION, cmm_client._STOCK_MARKER)
        self.assertEqual(_PATCHED_EXCLUSION, cmm_client._PATCHED_MARKER)

    def test_explicit_binary_that_does_not_exist_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(
                os.environ,
                _clean_env(CMM_BIN=os.path.join(tmp, "nope", "cmm")),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_BIN", str(ctx.exception))

    def test_a_relative_binary_is_this_directory_not_path(self) -> None:
        """`CMM_BIN=./codebase-memory-mcp` names the local build, and keeps it.

        `str(Path("./cmm"))` drops the `./`, so the value fingerprinted here as
        the patched build reached `subprocess` as a bare name and was resolved
        on PATH -- onto the shipped build, whose score is a structural zero.
        Both halves are pinned: the local build is accepted, and what would
        actually be executed is still the binary that was verified.
        """
        with tempfile.TemporaryDirectory() as tmp:
            here, elsewhere = os.path.join(tmp, "here"), os.path.join(tmp, "elsewhere")
            os.makedirs(here)
            os.makedirs(elsewhere)
            self._patched(here)
            self._stock(elsewhere)
            _in_directory(self, here)
            with patch.dict(
                os.environ,
                _clean_env(
                    PATH=elsewhere,
                    CMM_BIN="./codebase-memory-mcp",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                client = CmmClient()
                # What `subprocess` would launch, given how the value is spelled.
                executed = (
                    client.binary
                    if os.path.isabs(client.binary)
                    else shutil.which(client.binary)
                )
                self.assertEqual(
                    {"patched"},
                    cmm_client._fingerprints(executed),
                    f"the run would execute {executed!r}, which is not the binary "
                    "that was verified at construction",
                )
                self.assertEqual(
                    os.path.join(os.getcwd(), "codebase-memory-mcp"), client.binary
                )
        self.assertEqual("patched", client.build)

    def test_a_relative_shipped_binary_is_still_refused(self) -> None:
        """Relative spellings are resolved, never trusted: verification is unchanged."""
        with tempfile.TemporaryDirectory() as tmp:
            here = os.path.join(tmp, "here")
            os.makedirs(here)
            self._stock(here)
            _in_directory(self, here)
            with patch.dict(
                os.environ,
                _clean_env(
                    CMM_BIN="./codebase-memory-mcp",
                    CMM_STATE_ROOT=self._state(tmp),
                ),
                clear=True,
            ):
                with self.assertRaises(RuntimeError) as ctx:
                    CmmClient()
        self.assertIn("CMM_UNPATCHED_BINARY", str(ctx.exception))


# The `## B9` rows that name an UPSTREAM harness file rather than one this kit
# vendors. The kit reconstructs those by cloning upstream and applying
# `patches/0001`-`0004` and `0006` (see UPSTREAM.md), so there is no file here to
# hash and the recorded digest describes the reconstructed harness instead. Each
# is skipped by NAME, and the skip is checked in both directions: if one of these
# is ever vendored, the test fails asking for it to be dropped from this set.
_UNVENDORED_MANIFEST_ROWS = frozenset({
    "benchmarks/common/llm_client.py",
    "benchmarks/common/mem0_client.py",
    "benchmarks/common/metrics.py",
    "benchmarks/common/utils.py",
    "benchmarks/locomo/prompts.py",
    "benchmarks/locomo/run.py",
    "benchmarks/longmemeval/prompts.py",
    "benchmarks/longmemeval/run.py",
})

_MD5_ROW = re.compile(r"^([0-9a-f]{32})\s\s+(\S+)$")


def _fair_config_manifest() -> tuple[dict[str, str], str]:
    """The `## B9` code-hash manifest, parsed rather than transcribed.

    Returns the recorded ``{path: md5}`` map and the section text it came from,
    so a newly added row is covered without this test being edited.
    """
    text = (_KIT / "FAIR-CONFIG.md").read_text(encoding="utf-8")
    start = text.index("## B9.")
    end = text.find("\n## ", start)
    section = text[start:] if end < 0 else text[start:end]
    recorded = {}
    for line in section.splitlines():
        match = _MD5_ROW.match(line.strip())
        if match:
            recorded[match.group(2)] = match.group(1)
    return recorded, section


class FairConfigCodeHashManifestTest(unittest.TestCase):
    """`FAIR-CONFIG.md` publishes the md5 of every file that can change a number.

    Nothing recomputed it, so an edit to a hashed file left the manifest quietly
    describing the previous version -- the kit's own recurring failure: a
    recorded fact that stops being true and says nothing about it. The digests
    are checked against ``runmeta.code_hashes``, the function that WRITES the
    map into run metadata, rather than against a second copy of the same list.
    """

    def setUp(self) -> None:
        self.recorded, self.section = _fair_config_manifest()
        self.computed = runmeta.code_hashes(_KIT / "benchmarks")

    def test_the_manifest_was_actually_parsed(self) -> None:
        """A regex that matched nothing would make every other check vacuous."""
        self.assertGreater(len(self.recorded), 10, self.section[:400])
        self.assertGreater(len(self.computed), 5)

    def test_every_recorded_hash_matches_the_file_on_disk(self) -> None:
        drifted = []
        for path, digest in sorted(self.computed.items()):
            if path not in self.recorded:
                drifted.append(f"{path}: vendored but absent from the manifest")
            elif self.recorded[path] != digest:
                drifted.append(
                    f"{path}: recorded {self.recorded[path]}, file hashes to {digest}"
                )
        self.assertEqual(
            [],
            drifted,
            "FAIR-CONFIG.md section B9 no longer describes the files in this "
            "kit. Regenerate it with runmeta.code_hashes() (the command is in "
            "that section) rather than editing the digests by hand:\n"
            + "\n".join(drifted),
        )

    def test_rows_skipped_as_unvendored_are_really_absent(self) -> None:
        """The skip list must stay a statement about this repo, not a mute button."""
        unexplained = sorted(
            path
            for path in self.recorded
            if path not in self.computed and path not in _UNVENDORED_MANIFEST_ROWS
        )
        self.assertEqual(
            [],
            unexplained,
            "these manifest rows name no file this kit hashes and are not listed "
            "as upstream-only; either vendor the file or add it to "
            "_UNVENDORED_MANIFEST_ROWS with a reason:\n" + "\n".join(unexplained),
        )
        now_vendored = sorted(_UNVENDORED_MANIFEST_ROWS & set(self.computed))
        self.assertEqual(
            [],
            now_vendored,
            "these are vendored now and are hashed like any other row; drop them "
            "from _UNVENDORED_MANIFEST_ROWS:\n" + "\n".join(now_vendored),
        )

    def test_the_manifest_states_its_own_length(self) -> None:
        """The prose counts the rows, so the count is a fact that can go stale too."""
        stated = re.search(r"exact (\d+)-entry", self.section)
        self.assertIsNotNone(stated, "section B9 no longer states its own entry count")
        self.assertEqual(
            int(stated.group(1)),
            len(self.recorded),
            "section B9 says it has {} entries and lists {}".format(
                stated.group(1), len(self.recorded)
            ),
        )


class UnvendoredBackendTest(unittest.TestCase):
    def test_backends_without_a_vendored_adapter_raise_an_actionable_error(self) -> None:
        for backend, (module_name, _cls) in sorted(
            entire_client._UNVENDORED_BACKENDS.items()
        ):
            with self.subTest(backend=backend):
                self.assertFalse(
                    (_COMMON / f"{module_name}.py").exists(),
                    f"{module_name}.py is now vendored; drop it from "
                    "_UNVENDORED_BACKENDS and give it a real construction test",
                )
                with self.assertRaises(RuntimeError) as ctx:
                    make_memory_client(backend)
                message = str(ctx.exception)
                self.assertIn(f"{module_name}.py", message)
                self.assertIn("does not include", message)
                self.assertNotIsInstance(ctx.exception, ModuleNotFoundError)


class EntireSearchFailureIsNotAnEmptyResultTest(unittest.IsolatedAsyncioTestCase):
    """A failed `entire-graph search` must reach the harness's drop accounting.

    Returning [] recorded binary, timeout, index and validation failures as
    retrieval-quality misses, which is a silently wrong score rather than a
    drop -- and the same fault was already loud on every other arm.
    """

    def _client(self, tmp: str, proc: subprocess.CompletedProcess) -> EntireMemoryClient:
        client = EntireMemoryClient(corpus_root=os.path.join(tmp, "corpus-root"))
        client._buffers["u"] = [(0, [{"role": "user", "content": "hello"}])]
        client._built.add("u")
        client._session_dates["u"] = {}
        client._run = lambda *a, **k: proc  # type: ignore[method-assign]
        return client

    def setUp(self) -> None:
        # The adapter logs the full failure for post-run diagnosis; keep that
        # out of the test output without weakening the assertions.
        silence = patch.object(entire_client.logger, "error")
        silence.start()
        self.addCleanup(silence.stop)

    async def test_nonzero_exit_raises(self) -> None:
        proc = subprocess.CompletedProcess(
            args=["entire-graph"], returncode=1, stdout="", stderr="index missing"
        )
        with tempfile.TemporaryDirectory() as tmp:
            client = self._client(tmp, proc)
            with self.assertRaises(RuntimeError) as ctx:
                await client.search("q", "u", top_k=5)
        self.assertIn("rc=1", str(ctx.exception))
        self.assertIn("index missing", str(ctx.exception))

    async def test_no_match_exit_is_an_empty_result(self) -> None:
        # entire-graph exits 2 when a query finds nothing, with the full JSON
        # answer still on stdout: an empty retrieval, not a failed run.
        proc = subprocess.CompletedProcess(
            args=["entire-graph"],
            returncode=2,
            stdout=json.dumps({"results": []}),
            stderr='query: no results for "q"',
        )
        with tempfile.TemporaryDirectory() as tmp:
            client = self._client(tmp, proc)
            self.assertEqual([], await client.search("q", "u", top_k=5))

    async def test_no_match_exit_without_json_raises(self) -> None:
        proc = subprocess.CompletedProcess(
            args=["entire-graph"], returncode=2, stdout="", stderr="usage"
        )
        with tempfile.TemporaryDirectory() as tmp:
            client = self._client(tmp, proc)
            with self.assertRaises(RuntimeError):
                await client.search("q", "u", top_k=5)

    async def test_non_json_output_raises(self) -> None:
        proc = subprocess.CompletedProcess(
            args=["entire-graph"], returncode=0, stdout="panic: not json", stderr=""
        )
        with tempfile.TemporaryDirectory() as tmp:
            client = self._client(tmp, proc)
            with self.assertRaises(RuntimeError) as ctx:
                await client.search("q", "u", top_k=5)
        self.assertIn("non-JSON", str(ctx.exception))

    async def test_a_genuinely_empty_result_is_still_an_empty_list(self) -> None:
        proc = subprocess.CompletedProcess(
            args=["entire-graph"],
            returncode=0,
            stdout=json.dumps({"results": []}),
            stderr="",
        )
        with tempfile.TemporaryDirectory() as tmp:
            client = self._client(tmp, proc)
            self.assertEqual([], await client.search("q", "u", top_k=5))


if __name__ == "__main__":
    unittest.main()
