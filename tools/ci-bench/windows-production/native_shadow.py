#!/usr/bin/env python3
"""Time a native PR subset using a private copy of this run's test bundle."""

import argparse
import os
from pathlib import Path
import shutil
import tempfile

import plan_shards
import run_shard
import targets
import verify_results


# Exact top-level names. A renamed or removed test invalidates the experiment.
# Required jobs cover all roots, including those assigned to Linux.
COMMON = {
    "internal/termsafe": set(),  # No change to the sampled roots.
    "internal/cli": {
        "TestDefaultEngineCommands",
        "TestRustEngineRequiresCompanion",
        "TestPathComponentsKeepsDotDot",
        "TestNormalizeSymbolRefFileRefusesUnconfirmedCaseFoldedRoot",
    },
    "internal/corpus": {
        "TestArchiveRoundTripIsByteExact",
    },
    "internal/gitutil": {
        "TestChangedFilesHandlesNewlinesAndTabsInPaths",
        "TestGrepPreservesUnicodePathspecs",
        "TestLazyFetchGuardProbesTheLogicalPathNotTheSymlinkTarget",
    },
    "internal/sem": {
        "TestCacheEngineIsolation",
        "TestGitDirExcluderExcludesCaseFoldedGitDirName",
        "TestGoHTTPRouteRelationsInlineLinesCRLFAndNoTrailingNewline",
        "TestInstallBundledCore",
        "TestReleaseIdentityDoesNotInstallCompanion",
        "TestVerifiedWorktreeEngineSelectionWithoutCompanion",
    },
}
NATIVE = {
    "windows/amd64": {
        "internal/cli": {
            "TestDiscoverImplicitCheckoutRootCanonicalizesJunctionCeiling",
            "TestResolveRepoRefusesUNCCeilingWithoutProbing",
        },
        "internal/gitutil": {
            "TestSubprocessConsoles",
            "TestPathOutputCommandCancelTerminatesDescendantsHoldingTheStdoutPipe",
        },
        "internal/sem": {
            "TestGitDirPointerTargetReturnsPhysicalUnicodeCaseSpelling",
            "TestGitDirRootEntriesSupportExtendedLengthPath",
            "TestGitTargetPathRejectsWin32TrimAliases",
        },
    },
    "darwin/arm64": {
        "internal/cli": {
            "TestColonInRepoDirectoryNameSurvivesEveryIDConsumer",
            "TestRunUnderSignalsWrapsAnInterruptedRunInASignalError",
        },
        "internal/sem": {
            "TestBSDSweepChecksMountBeforeLstat",
            "TestDarwinResolverAllowsExplicitSameDeviceMount",
            "TestGitCommonDirRejectsWriterlessFIFOWithoutBlocking",
        },
    },
}


def select(inventories, target):
    if {item["packageDirectoryRelative"] for item in inventories} != set(COMMON):
        raise ValueError("shadow package list differs from the compiled inventory")
    selected, deferred = [], {}
    for item in inventories:
        directory = item["packageDirectoryRelative"]
        wanted = COMMON[directory] | NATIVE[target.name].get(directory, set())
        available = {root["name"] for root in item["roots"]}
        if not available or wanted - available:
            raise ValueError(f"{directory} missing shadow roots: {sorted(wanted - available)}")
        roots = [root for root in item["roots"] if root["name"] in wanted]
        selected.append({**item, "roots": roots})
        deferred[item["importPath"]] = sorted(available - wanted)
    return selected, deferred


def run(bundle, core, output, target, sha):
    inventories = plan_shards.load_inventories((bundle / "inventories").glob("*.inventory.json"), target)
    failures = []
    full_plan = run_shard.read_json(bundle / "plan.json")
    _, _, all_roots = verify_results.validate_plan(full_plan, inventories, failures, target)
    if failures or full_plan["repositorySha"] != sha:
        raise ValueError(f"invalid full plan for {sha}: {failures}")

    selected, deferred = select(inventories, target)
    settings = plan_shards.load_settings(bundle / "settings.json")
    plan = plan_shards.create_plan(selected, {**settings, "shardCount": 1}, {}, {}, shadow=True)
    assignments, processes, _ = verify_results.validate_plan(plan, selected, failures, target, shadow=True)
    if failures:
        raise ValueError(f"invalid shadow plan: {failures}")
    run_shard.write_json(output / "deferred.json", deferred)
    run_shard.write_json(output / "plan.json", plan)

    binary = core / ("standalone-graph" if target.posix else "standalone-graph.exe")
    run_shard.ensure_executable(binary, target)
    os.environ["ENTIRE_GRAPH_RUST_BINARY"] = str(binary.resolve(strict=True))
    with tempfile.TemporaryDirectory(dir=bundle.parent) as tmp:
        private = Path(tmp)
        shutil.copytree(bundle / "binaries", private / "binaries")
        shutil.copyfile(output / "plan.json", private / "plan.json")
        result = run_shard.main([
            "--target", target.name, "--repository", ".", "--bundle", str(private),
            "--output", str(output), "--shard-index", "0", "--expected-repository-sha", sha,
        ])
    if result:
        return result

    # Verify events against the subset, but -test.list against the entire binary.
    report = verify_results.verify_shards(
        output, plan, run_shard.sha256_file(output / "plan.json"), inventories,
        assignments, processes, all_roots, failures, [], target,
    )
    run_shard.write_json(output / "verification.json", {**report, "failures": failures})
    if failures:
        raise ValueError(f"invalid shadow evidence: {failures}")
    print(f"Verified {len(assignments)} of {sum(map(len, all_roots.values()))} compiled roots on {target.name}")
    return 0


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, choices=sorted(NATIVE))
    root = Path(os.environ["RUNNER_TEMP"])
    raise SystemExit(run(root / "bundle", root / "core", root / "shadow",
                         targets.resolve(parser.parse_args().target), os.environ["GITHUB_SHA"]))
