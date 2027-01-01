"""Native exceptions. Everything else runs in the complete Linux suites."""

MODULE = "github.com/entireio/entire-graph/"
HEAVY = {MODULE + "internal/" + name for name in ("sem", "termsafe", "gitutil", "cli", "corpus")}

# Some Windows hosts resolve chains beyond the documented reparse limit.
ALLOW_CHILD_SKIP = {
    (MODULE + "internal/agentsetup", "TestInitAgentsHonorsWindowsReparseLimits"),
}

# NTFS does not always support the alias used in these two Windows-only
# probes. They have no portable counterpart and remain visible as skips.
ALLOW_ROOT_SKIP = {
    (MODULE + "internal/sem", "TestGitDirRootEntriesExcludeUnicodeAliasDirectoryDescendants"),
    (MODULE + "internal/sem", "TestGitDirRootExcludesUnicodeAliasSharedIndex"),
}

COLLISION = (MODULE + "internal/agentsetup", "TestInitAgentsRefusesManagedTargetCollisionsBeforeWriting")
GIT_ALIAS = (MODULE + "internal/agentsetup", "TestInitAgentsRefusesManagedTargetInsideGitDirectory")
COLLISION_CASE = {
    "darwin": "filesystem-normalized_missing_names",
    "windows": "Windows_trailing-dot_missing_names",
}
CORPUS_SMOKE = (MODULE + "internal/corpus", "TestCorpus00")

BOTH = (
    # Native filesystem alias rejection and rollback
    COLLISION,
    GIT_ALIAS,
    # One partition exercises native grammar linkage and checkout against goldens.
    CORPUS_SMOKE,
    # Real process exit, cancellation, signals and pipe backpressure
    (MODULE + "cmd/entire-graph", "TestCheckClosedPipe"),
    (MODULE + "cmd/entire-graph", "TestMemoryLimitExit"),
    (MODULE + "internal/cli", "TestHandleFirstSignalRestoresDefaultDispositionFirst"),
    (MODULE + "internal/cli", "TestIndexProgressSlowPipe"),
    (MODULE + "internal/cli", "TestRunUnwindsWhenOutputBlocksAndContextIsCanceled"),
    (MODULE + "internal/cli", "TestTaskInputCancellationLeavesStdinUsable"),
    (MODULE + "internal/membudget", "TestMemoryLimitCommandLifetime"),
    # Companion pipe teardown, cancellation and native worker ordering
    (MODULE + "internal/sem", "TestRustProviderInterruptedInput"),
    (MODULE + "internal/sem", "TestRustProviderInterruptedStream"),
    (MODULE + "internal/sem", "TestRustProviderStopsEarly"),
    (MODULE + "internal/sem", "TestRustProviderWorkerOrder"),
    # Git environment, pathspec transport, deadlines and on-disk checkout
    (MODULE + "internal/corpus", "TestFixtureCommitIgnoresUserGitFiles"),
    (MODULE + "internal/corpus", "TestWriteRepoMatchesGit"),
    (MODULE + "internal/gitutil", "TestGitCommandLimits"),
    (MODULE + "internal/gitutil", "TestGitCommandsDiscardInheritedRepositorySelection"),
    (MODULE + "internal/gitutil", "TestGitCommandsPreserveContextDeadline"),
    (MODULE + "internal/gitutil", "TestIndexMaterializedSymlinkReplacements"),
    # File locks, process death and live cache eviction
    (MODULE + "internal/sem", "TestColdBuildLockLeftByKilledHolderIsFree"),
    (MODULE + "internal/sem", "TestColdBuildLockWaitHonoursCancellation"),
    (MODULE + "internal/sem", "TestPruneCacheSkipsVersionWithLiveLock"),
    # Compare contained traversal and its landing with the host kernel.
    (MODULE + "internal/agentsetup", "TestInitAgentsAliasResolutionMatchesTheKernel"),
    # Path containment, link identity and native build selection
    (MODULE + "internal/agentsetup", "TestInitAgentsFollowsAbsoluteAliasThroughSymlinkedRoot"),
    (MODULE + "internal/agentsetup", "TestInitAgentsRefusesHardLinkWhoseCountASymlinkAliasInflates"),
    (MODULE + "internal/cli", "TestExcludeCacheDirRefusesSymlinkedExcludeFile"),
    (MODULE + "internal/cli", "TestRepoLineReaderRefusesSymlinkEscapes"),
    (MODULE + "internal/sem", "TestGoFileMatchesDefaultBuild"),
    # Architecture-dependent allocation bounds
    (MODULE + "internal/termsafe", "TestJSONWriterSmallWriteDoesNotAllocateTheFullFlushBuffer"),
    (MODULE + "internal/termsafe", "TestWritersDoNotAllocateTheWholeStream"),
)

WINDOWS = (
    # Win32 collapses missing/../probe before opening the file. Compare the compiled rule to a real write.
    (MODULE + "internal/cli", "TestTheDotDotRuleMatchesTheFilesystemUnderTheTest"),
    # Drive roots, case folding, PATHEXT, USERPROFILE, Git path syntax, reparse and open-file semantics
    (MODULE + "internal/agentsetup", "TestClaudeLocalSettingsRootFindsTheMainCheckout"),
    (MODULE + "internal/agentsetup", "TestContextHonoursGitCeilingDirectories"),
    (MODULE + "internal/cli", "TestGrossSizesACallAgainstTheDirectoryALeadingCdMovedTo"),
    (MODULE + "internal/cli", "TestNestedRepoWarningSkipsAGitTrackedHome"),
    (MODULE + "internal/cli", "TestRepoPathThatNamesNoDirectoryFailsEveryCommand"),
    (MODULE + "internal/cli", "TestSetupDetectHosts"),
    (MODULE + "internal/cli", "TestStatsCursorProjectIdentity"),
    (MODULE + "internal/cli", "TestUnusedDoesNotSearchThroughLinks"),
    (MODULE + "internal/gitutil", "TestBoundedWorktreeNestedIgnorePathsDeduplicatesUnmergedStages"),
    (MODULE + "internal/gitutil", "TestGrepTreeMatchesUsesCommittedTreeAndStripsTreeishPrefix"),
    (MODULE + "internal/sem", "TestCacheComponentRedirectErrorHonoursEveryRedirectingMode"),
    (MODULE + "internal/sem", "TestPathMountGuardDoesNotReuseTableAfterReadFailure"),
    (MODULE + "internal/sem", "TestPathMountGuardRefreshesBetweenResolvers"),
    (MODULE + "internal/sem", "TestRepoRootRedirectsOffVolume"),
    (MODULE + "internal/sem", "TestSearchStoreRetentionReaderHoldingStoreKeepsReading"),
    # Absent from Linux build in internal/agentsetup/agents_windows_test.go
    (MODULE + "internal/agentsetup", "TestDecodeWindowsReparseNameRejectsUnrepresentableUTF16"),
    (MODULE + "internal/agentsetup", "TestNormalizeWindowsAbsoluteReparseTargetRejectsRawCleaning"),
    # Absent from Linux build in internal/agentsetup/claude_hook_windows_test.go
    (MODULE + "internal/agentsetup", "TestDetachedWindowsHook"),
    (MODULE + "internal/agentsetup", "TestUpgradeWindowsHook"),
    # Host filesystem capability skipped on Linux in internal/agentsetup/agents_test.go
    (MODULE + "internal/agentsetup", "TestInitAgentsDoesNotCleanWindowsExtendedPathTraversal"),
    (MODULE + "internal/agentsetup", "TestInitAgentsFollowsAbsoluteAliasDifferingOnlyInCase"),
    (MODULE + "internal/agentsetup", "TestInitAgentsFollowsWindowsRootRelativeAliasInsideRepository"),
    (MODULE + "internal/agentsetup", "TestInitAgentsHonorsWindowsReparseLimits"),
    (MODULE + "internal/agentsetup", "TestInitAgentsPreservesWindowsSymlinkType"),
    (MODULE + "internal/agentsetup", "TestInitAgentsRefusesWindowsRootRelativeAlias"),
    (MODULE + "internal/agentsetup", "TestInitAgentsUsesWindowsLexicalTraversalWithAlternateSeparators"),
    # Absent from Linux build in internal/cli/git_metadata_guard_windows_test.go
    (MODULE + "internal/cli", "TestCheckoutShortParentPath"),
    (MODULE + "internal/cli", "TestCommittedRecordCacheRejectsUnsafeMetadataBeforeRevParse"),
    (MODULE + "internal/cli", "TestImplicitRepoPreservesUnsafeMetadataFilesystemFallback"),
    # Absent from Linux build in internal/cli/root_windows_test.go
    (MODULE + "internal/cli", "TestDiscoverImplicitCheckoutRootAcceptsGitWindowsAbsoluteCeilings"),
    (MODULE + "internal/cli", "TestDiscoverImplicitCheckoutRootCanonicalizesJunctionCeiling"),
    (MODULE + "internal/cli", "TestDiscoverImplicitCheckoutRootRefusesAmbiguousCaseFoldedGitEntry"),
    (MODULE + "internal/cli", "TestDiscoverImplicitCheckoutRootRefusesUnrepresentableGitWindowsDrivePrefix"),
    (MODULE + "internal/cli", "TestResolveRepoRefusesUNCCeilingWithoutProbing"),
    # Host filesystem capability skipped on Linux in internal/cli/outputpath_test.go
    (MODULE + "internal/cli", "TestOutputPathClassificationFollowsTheFilesystemsCaseRules"),
    # Absent from Linux build in internal/cli/def_windows_test.go
    (MODULE + "internal/cli", "TestWindowsDefFilePaths"),
    # Absent from Linux build in internal/gitutil/process_job_windows_test.go
    (MODULE + "internal/gitutil", "TestPathOutputChildSysProcAttrPreservesEveryCallerField"),
    (MODULE + "internal/gitutil", "TestPathOutputCommandCancelTerminatesDescendantsHoldingTheStdoutPipe"),
    (MODULE + "internal/gitutil", "TestPathOutputCommandIsBornInJobAndDirectTerminationWorks"),
    (MODULE + "internal/gitutil", "TestPathOutputCommandRejectsCallerSuppliedCreationParent"),
    (MODULE + "internal/gitutil", "TestWindowsJobObjectInformationABILayout"),
    # Absent from Linux build in internal/gitutil/console_windows_test.go
    (MODULE + "internal/gitutil", "TestStandaloneGitConsole"),
    (MODULE + "internal/gitutil", "TestSubprocessConsoles"),
    # Absent from Linux build in internal/gitutil/process_descendants_windows_test.go
    (MODULE + "internal/gitutil", "TestStopPathOutputCommandTerminatesWindowsDescendants"),
    # Absent from Linux build in internal/invocationlog/transport_windows_test.go
    (MODULE + "internal/invocationlog", "TestWindowsDataFallback"),
    (MODULE + "internal/invocationlog", "TestWindowsPipeOwner"),
    (MODULE + "internal/invocationlog", "TestWindowsPipeSlots"),
    # Absent from Linux build in internal/sem/provider_gitdir_unc_windows_test.go
    (MODULE + "internal/sem", "TestAnalyzeEntryPointsRejectUnsafeMetadataBeforeStartingGit"),
    (MODULE + "internal/sem", "TestBareGitDirectoryWithUNCObjectStoreIsUnsafeWithoutDialing"),
    (MODULE + "internal/sem", "TestGitAbsolutePathMatchesGitForWindowsRootGrammar"),
    (MODULE + "internal/sem", "TestGitCommonDirRejectsAUNCTargetWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestGitDirExcluderBoundsCanonicalObservedSpellings"),
    (MODULE + "internal/sem", "TestGitDirExcluderCanonicalizesObservedIndexSpelling"),
    (MODULE + "internal/sem", "TestGitDirExcluderDoesNotFoldDistinctFinalSigmaDirectory"),
    (MODULE + "internal/sem", "TestGitDirLinkTargetFollowsADirectorySymlinkOnTheSameVolume"),
    (MODULE + "internal/sem", "TestGitDirLinkTargetFollowsAHeadlessDirectoryJunction"),
    (MODULE + "internal/sem", "TestGitDirLinkTargetRejectsAUNCSymlinkWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestGitDirPointerTargetFollowsAGitfileSymlinkOnTheSameVolume"),
    (MODULE + "internal/sem", "TestGitDirPointerTargetFollowsAnIntermediateDirectoryJunction"),
    (MODULE + "internal/sem", "TestGitDirPointerTargetRejectsAUNCGitfileSymlinkWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestGitDirPointerTargetRejectsAUNCTargetWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestGitDirPointerTargetReturnsPhysicalUnicodeCaseSpelling"),
    (MODULE + "internal/sem", "TestGitDirRootEntriesExcludePhysicalCaseDirectoryDescendants"),
    (MODULE + "internal/sem", "TestGitDirRootEntriesExcludeUnicodeAliasDirectoryDescendants"),
    (MODULE + "internal/sem", "TestGitDirRootEntriesRecordPhysicalCase"),
    (MODULE + "internal/sem", "TestGitDirRootEntriesSupportExtendedLengthPath"),
    (MODULE + "internal/sem", "TestGitDirRootExcludesPhysicalSharedIndexCase"),
    (MODULE + "internal/sem", "TestGitDirRootExcludesUnicodeAliasSharedIndex"),
    (MODULE + "internal/sem", "TestGitInfoExcludePathAcceptsACaseDifferentCommonDirVolume"),
    (MODULE + "internal/sem", "TestGitInfoExcludePathRejectsAUNCCommonDirWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestGitInfoExcludePathRejectsWin32TrimAlias"),
    (MODULE + "internal/sem", "TestGitMetadataGuardAllowsJunctionedRepoWithSafePhysicalAncestor"),
    (MODULE + "internal/sem", "TestGitMetadataGuardAllowsSubstSubdirectoryRepository"),
    (MODULE + "internal/sem", "TestGitMetadataGuardResolvesJunctionedRepoBeforeWalkingAncestors"),
    (MODULE + "internal/sem", "TestGitMetadataGuardTreatsWin32TrimAliasAsRejectedPointer"),
    (MODULE + "internal/sem", "TestGitRootIdentityProbeBoundFailsClosed"),
    (MODULE + "internal/sem", "TestGitTargetPathRejectsWin32TrimAliases"),
    (MODULE + "internal/sem", "TestHasObjectsAndRefsAcceptsARelativeSymlinkOnTheSameVolume"),
    (MODULE + "internal/sem", "TestHasObjectsAndRefsRejectsAUNCSymlinkWithoutTouchingTheNetwork"),
    (MODULE + "internal/sem", "TestOpenSameVolumePathAcceptsSubstAlias"),
    (MODULE + "internal/sem", "TestPrunedTreeSweepRefusesAnExternalDirectoryJunctionAndWarns"),
    (MODULE + "internal/sem", "TestRootGitDirectoryWithUNCObjectStoreIsUnsafeWithoutDialing"),
    (MODULE + "internal/sem", "TestRootGitDirectoryWithUNCReftableStoreIsUnsafeWithoutDialing"),
    (MODULE + "internal/sem", "TestSafeStatThroughSymlinksRejectsAChainThatLeavesTheVolumeOnASecondHop"),
    (MODULE + "internal/sem", "TestSameVolumeIsCaseInsensitive"),
    (MODULE + "internal/sem", "TestUNCAlternateObjectStoreIsUnsafeBeforeStartingGit"),
    (MODULE + "internal/sem", "TestUnsafeRootGitfileUsesWarnedFallbackBeforeStartingGit"),
    # Host filesystem capability skipped on Linux in internal/sem/provider_gitdir_review_test.go
    (MODULE + "internal/sem", "TestGitDirExcluderExcludesCaseFoldedGitDirName"),
    # Host filesystem capability skipped on Linux in internal/sem/provider_test.go
    (MODULE + "internal/sem", "TestGitDirExcluderMatchesTargetSpelledInAnotherCase"),
    (MODULE + "internal/sem", "TestSearchRepositoryNeverIndexesGitDirNamedInAnotherCase"),
    # Absent from Linux build in internal/sem/provider_git_config_preflight_windows_test.go
    (MODULE + "internal/sem", "TestGitMetadataConfigGuardAdmitsPromisorUNCWithoutLookupWhenLazyFetchIsDisabled"),
    (MODULE + "internal/sem", "TestGitMetadataConfigGuardRejectsCoreWorktreeUNCBeforeLookup"),
    (MODULE + "internal/sem", "TestGitMetadataConfigGuardRejectsPromisorUNCBeforeLookup"),
    # Absent from Linux build in internal/sem/provider_git_metadata_tree_windows_test.go
    (MODULE + "internal/sem", "TestGitMetadataTreeRejectsCommonShallowUNCRedirectWithoutDialing"),
    (MODULE + "internal/sem", "TestGitMetadataTreeRejectsMixedCaseEscapingReftableManifest"),
    (MODULE + "internal/sem", "TestGitMetadataTreeRejectsNestedUNCRedirectsWithoutDialing"),
    (MODULE + "internal/sem", "TestGitMetadataTreeRejectsTerminalAlternateUNCWithoutDialing"),
    # Absent from Linux build in internal/sem/worktree_prelaunch_guard_windows_test.go
    (MODULE + "internal/sem", "TestGitWorktreeFallbackSelectedEarlyCannotBypassJunctionGuard"),
    (MODULE + "internal/sem", "TestGitWorktreeListingFailureThroughJunctionedSubdirectoryWarns"),
    (MODULE + "internal/sem", "TestGitWorktreePreflightCompatibilityModeSkipsJunctionInNoFollowFallback"),
    (MODULE + "internal/sem", "TestGitWorktreePreflightJunctionFailsClosedBeforeListerOrFallback"),
    (MODULE + "internal/sem", "TestGitWorktreePreflightUsesNoFollowFallbackForDirectorySymlink"),
    # Absent from Linux build in internal/sem/ignore_reader_windows_test.go
    (MODULE + "internal/sem", "TestIgnoreSurfacesRejectWindowsNULDevice"),
    # Absent from Linux build in internal/sem/ignore_repo_swap_race_windows_test.go
    (MODULE + "internal/sem", "TestOpenRepoIgnoreFileStillReadsARegularFileOnWindows"),
    (MODULE + "internal/sem", "TestOpenRepoIgnoreFileWillNotTraverseALinkOnWindows"),
    # Absent from Linux build in internal/sem/launch_windows_test.go
    (MODULE + "internal/sem", "TestWindowsLockedCountsReplacement"),
    (MODULE + "internal/sem", "TestWindowsParserWorkerConsole"),
    (MODULE + "internal/sem", "TestWindowsRustCommandNoWindow"),
    (MODULE + "internal/sem", "TestWindowsRustProviderPipeErrors"),
    # Absent from Linux build in internal/sem/worktree_path_exists_windows_test.go
    (MODULE + "internal/sem", "TestWorktreePathExistsDoesNotFollowAnAncestorUNCLink"),
    # Windows shell and command-line contracts
    (MODULE + "internal/agentsetup", "TestMergeSubagentHookIntoEmptySettings"),
    (MODULE + "internal/agentsetup", "TestMergeSubagentHookPreservesSettingsAndIsIdempotent"),
    (MODULE + "internal/agentsetup", "TestMergeSubagentHookRefusesSettingsItCannotPreserve"),
    (MODULE + "internal/gitutil", "TestLiteralPathspecBatchEndLeavesWindowsCommandLineHeadroom"),
)

MACOS = (
    # The CLI expands links itself. Check Darwin's lower hop ceiling and
    # the real destination when traversing a link back into a checkout.
    (MODULE + "internal/cli", "TestOutsideRouteHopLimitNeverExceedsTheHostPathnameLimit"),
    (MODULE + "internal/cli", "TestOutputPathsResolveDotDotThroughSymlinksLikeTheKernel"),
    # Darwin reports peak RSS in bytes. Exercise the guard in a real child.
    (MODULE + "cmd/graph-bench", "TestMaxRSSGuardFailsRunEvenWhenViolatingRowIsExcludedFromAggregates"),
    # Darwin redirects long temporary roots to /private/tmp.
    (MODULE + "internal/testenv", "TestRunPinsCompanionAndCleansUp"),
    # Host filesystem capability skipped on Linux in internal/agentsetup/agents_test.go
    (MODULE + "internal/agentsetup", "TestInitAgentsCountsLinksInEveryAbsoluteTargetPrefix"),
    (MODULE + "internal/agentsetup", "TestInitAgentsFollowsAbsoluteAliasDifferingOnlyInCase"),
    (MODULE + "internal/agentsetup", "TestInitAgentsHonorsTheHostLimitAcrossAnAbsolutePrefix"),
    (MODULE + "internal/agentsetup", "TestInitAgentsHonorsTheHostSymlinkLimit"),
    # Host filesystem capability skipped on Linux in internal/cli/outputpath_test.go
    (MODULE + "internal/cli", "TestIndexReportRefusesSymlinkThroughACaseVariantRoot"),
    (MODULE + "internal/cli", "TestOutputPathClassificationFollowsTheFilesystemsCaseRules"),
    # Absent from Linux build in internal/membudget/platform_darwin_test.go
    (MODULE + "internal/membudget", "TestDarwinHeadroom"),
    (MODULE + "internal/membudget", "TestDarwinResidentBytesSelf"),
    # Absent from Linux build in internal/sem/path_mount_guard_bsd_test.go
    (MODULE + "internal/sem", "TestBSDMountPathRequiresTerminator"),
    (MODULE + "internal/sem", "TestBSDSweepChecksMountBeforeLstat"),
    # Absent from Linux build in internal/sem/path_mount_guard_darwin_test.go
    (MODULE + "internal/sem", "TestDarwinResolverAllowsExplicitSameDeviceMount"),
    # Host filesystem capability skipped on Linux in internal/sem/provider_gitdir_review_test.go
    (MODULE + "internal/sem", "TestGitDirExcluderExcludesCaseFoldedGitDirName"),
    # Host filesystem capability skipped on Linux in internal/sem/provider_test.go
    (MODULE + "internal/sem", "TestGitDirExcluderMatchesTargetSpelledInAnotherCase"),
    (MODULE + "internal/sem", "TestSearchRepositoryNeverIndexesGitDirNamedInAnotherCase"),
    (MODULE + "internal/sem", "TestSearchRepositoryNeverIndexesGitDirNamedInAnotherNormalization"),
    (MODULE + "internal/sem", "TestSearchRepositoryNeverIndexesGitDirNamedWithUnicodeCaseAlias"),
    # Host filesystem capability skipped on Linux in internal/sem/provider_git_metadata_tree_unix_test.go
    (MODULE + "internal/sem", "TestGitMetadataTreeGuardValidatesCaseFoldedWorktreesReftable"),
    # Absent from Linux build in internal/sem/worktree_prelaunch_guard_bsd_test.go
    (MODULE + "internal/sem", "TestGitWorktreePreflightChecksMountBeforeChildLookup"),
    (MODULE + "internal/sem", "TestGitWorktreePreflightNestedMarkerCannotMaskLaterKnownMount"),
    # BSD signals, mounts, sockets, FIFO, link and resource APIs
    (MODULE + "internal/agentsetup", "TestReadClaudeSettingsRefusesAFIFO"),
    (MODULE + "internal/agentsetup", "TestSettingsRenameReplacesASwappedInSymlinkNotItsTarget"),
    (MODULE + "internal/agentsetup", "TestSubagentHookShellWrapperFailsSilently"),
    (MODULE + "internal/cli", "TestDiffPositionalPathCheckStaysOnTheRepositoryVolume"),
    (MODULE + "internal/cli", "TestRunUnderSignalsWrapsAnInterruptedRunInASignalError"),
    (MODULE + "internal/invocationlog", "TestPrivateRuntimeSocket"),
    (MODULE + "internal/membudget", "TestConcurrentCommands"),
    (MODULE + "internal/membudget", "TestUnorderedJobLocks"),
    (MODULE + "internal/physicalcpu", "TestCount"),
    (MODULE + "internal/sem", "TestGitCommonDirRejectsWriterlessFIFOWithoutBlocking"),
    (MODULE + "internal/sem", "TestRustOpaquePathByteOrder"),
    (MODULE + "internal/sem", "TestSearchStoreReadersRejectFIFO"),
)

OPT_IN = (
    # Helper entry points and separate gates that skip normal execution on every applicable host
    (MODULE + "internal/cli", "TestVerifyBlockGoldenGenerate"),
    (MODULE + "internal/sem", "TestColdBuildLockChild"),
    (MODULE + "internal/sem", "TestGoEvidenceKeyBudgetChild"),
    (MODULE + "internal/sem", "TestGoRelationFactsRepositoryDifferential"),
    (MODULE + "internal/sem", "TestGoSignatureNormalizationBudgetChild"),
    (MODULE + "internal/sem", "TestReview305RouteBindingChild"),
    (MODULE + "internal/sem", "TestReview305RouteFixpointChild"),
    (MODULE + "internal/sem", "TestReview307GroupedTypeChild"),
    (MODULE + "internal/sem", "TestReview308ClosureInvocationOrderChild"),
    (MODULE + "internal/sem", "TestReview308EscapedWriteChild"),
    (MODULE + "internal/sem", "TestReview308FocusedChild"),
    (MODULE + "internal/sem", "TestReview308MiddlewareAliasChild"),
    (MODULE + "internal/sem", "TestReview308MiddlewareJoinChild"),
    (MODULE + "internal/sem", "TestReview308MiddlewareTimingChild"),
    (MODULE + "internal/sem", "TestReview308RouteScopeChild"),
    (MODULE + "internal/sem", "TestReview312BranchClosureWriteChild"),
    (MODULE + "internal/sem", "TestReview312DescriptorInvalidationChild"),
    (MODULE + "internal/sem", "TestReview312DescriptorOnlyJoinChild"),
    (MODULE + "internal/sem", "TestReview312LoopClosureWriteChild"),
    (MODULE + "tools/mergebasecompare", "TestFamilyParity"),
    (MODULE + "tools/releasescoping", "TestReleaseBuildsInvalidateOnlyWhatARevisionCovers"),
)

# Reviewed direct host references with no additional native assertion.
LINUX_ONLY = (
    # POSIX-only inputs, mode checks, unsupported paths and shell commands
    (MODULE + "internal/agentsetup", "TestContainedReplacementPreservesOriginalOnWriteFailure"),
    (MODULE + "internal/agentsetup", "TestInstallClaudeSubagentHookCreatesMergesAndIsIdempotent"),
    (MODULE + "internal/agentsetup", "TestInstallLeavesReadOnlyUnchangedFilesAlone"),
    (MODULE + "internal/cli", "TestDoctorFailsOnABadRustBinary"),
    (MODULE + "internal/cli", "TestDoctorNeverRunsAHookProgramFromSettings"),
    (MODULE + "internal/cli", "TestDoctorRepoFromALinkedWorktree"),
    (MODULE + "internal/cli", "TestDoctorReportsASecondEntireOnPath"),
    (MODULE + "internal/cli", "TestHeadSnapshotLineReaderPreservesCommittedFileContract"),
    (MODULE + "internal/cli", "TestIndexReportProtectsOtherFiles"),
    (MODULE + "internal/cli", "TestIndexReportRefusalDisplaysPath"),
    (MODULE + "internal/cli", "TestLinkTargetAnchorAgreesWithFilepathOnThisHost"),
    (MODULE + "internal/cli", "TestRecordOutputErrorPaths"),
    (MODULE + "internal/cli", "TestWalkSkipsIgnoreDirectoryAndLink"),
    (MODULE + "internal/corpus", "TestBrokenEngineStopsTheCorpus"),
    (MODULE + "internal/corpus", "TestPlainPathMatchesGitPath"),
    (MODULE + "internal/gitutil", "TestGrepTreeCompactsOnlyCompleteDirectories"),
    (MODULE + "internal/gitutil", "TestGrepTreePathsInFilesMatchesFilteredWholeTree"),
    (MODULE + "internal/gitutil", "TestNewCmdPinsSubprocessLocaleToC"),
    (MODULE + "internal/gitutil", "TestTreeChangedPathsListsBothRenameSidesDeletionsAndScope"),
    (MODULE + "internal/sem", "TestCacheEntryWriteFollowsSymlinkedCacheRoot"),
    (MODULE + "internal/sem", "TestCommittedAliasPreselectionValidatesOversizeHitsByLine"),
    (MODULE + "internal/sem", "TestEmptyUnknownFilesNeedNoReads"),
    (MODULE + "internal/sem", "TestExcludedDirectoryDoesNotDegradeWalk"),
    (MODULE + "internal/sem", "TestSearchNeedleGrepSkipsIgnoredBlobsOnly"),
    (MODULE + "internal/sem", "TestSearchStoreRetentionLegacyWriter"),
    (MODULE + "internal/sem", "TestSearchTextMemberReuse"),
    (MODULE + "internal/sem", "TestSnapshotRoutesOversizedCommittedShebangScriptsByCapturedPrefix"),
    (MODULE + "internal/sem", "TestStreamTestRoots"),
    (MODULE + "tools/releasescoping", "TestDownloadedReleasePairs"),
)


def check_platform_roots(goos, roots):
    flagged = {(p, name) for p, names in roots.items() for name in names}
    reviewed = set(BOTH + WINDOWS + MACOS + OPT_IN)
    linux_only = set(LINUX_ONLY)
    if len(linux_only) != len(LINUX_ONLY):
        raise ValueError("duplicate LINUX_ONLY entry")
    if overlap := linux_only & reviewed:
        raise ValueError(f"conflicting LINUX_ONLY entries: {sorted(overlap)}")
    # Linux must see every exemption. Build tags can hide it on another host.
    if goos == "linux" and (stale := linux_only - flagged):
        raise ValueError(f"stale LINUX_ONLY entries: {sorted(stale)}")
    missing = flagged - reviewed - linux_only
    if missing:
        raise ValueError(f"classify host-dependent tests in native.py: {sorted(missing)}")


def native(goos):
    entries = BOTH + {"windows": WINDOWS, "darwin": MACOS}[goos]
    if len(entries) != len(set(entries)):
        raise ValueError("duplicate native Go root")
    return set(entries)


def selected(goos, package, available):
    if goos == "linux" or not package.startswith(MODULE):
        return available
    expected = {name for pkg, name in native(goos) if package == pkg}
    if expected - available:
        raise ValueError(f"{package} missing native roots: {sorted(expected - available)}")
    return expected


# Real process supervision, pipe shutdown, shell execution and kernel limits.
MACOS_HARNESS = (
    "test_macos_target.DarwinRunShardTests.test_darwin_shard_launches_with_cmd_go_lifecycle_and_posix_budget",
    "test_macos_target.DarwinRunShardTests.test_execute_bit_lost_in_artifact_transport_is_restored_after_hash_check",
    "test_macos_target.PosixCommandBudgetTests.test_documented_darwin_arg_max_matches_this_kernel",
    "test_macos_target.PosixCommandBudgetTests.test_host_kernel_limit_is_readable_on_posix_hosts",
    "test_run_shard_progress.RunShardProgressTests.test_heartbeat_stop_is_bounded_when_console_writer_is_blocked",
    "test_watchdog.WatchdogLaunchTests.test_a_child_holding_the_output_pipe_after_exit_cannot_hang_the_shard",
    "test_watchdog.WatchdogLaunchTests.test_a_child_that_left_the_launch_process_group_is_killed_from_the_listing",
    "test_watchdog.WatchdogLaunchTests.test_a_deliberately_hanging_test_fails_by_name_within_the_timeout",
    "test_watchdog.WatchdogLaunchTests.test_a_failed_process_listing_still_kills_the_hung_tests_children",
    "test_watchdog.WatchdogLaunchTests.test_a_passing_launch_is_untouched_and_kept_byte_for_byte",
    "test_watchdog.WatchdogLaunchTests.test_a_stop_after_the_budget_ends_within_the_budget_plus_the_stop_deadline",
)

# Real process supervision, pipe shutdown, shell execution and kernel limits.
WINDOWS_HARNESS = (
    "test_run_shard_progress.RunShardProgressTests.test_heartbeat_stop_is_bounded_when_console_writer_is_blocked",
    "test_watchdog.WatchdogLaunchTests.test_a_child_holding_the_output_pipe_after_exit_cannot_hang_the_shard",
    "test_watchdog.WatchdogLaunchTests.test_a_child_that_left_the_launch_process_group_is_killed_from_the_listing",
    "test_watchdog.WatchdogLaunchTests.test_a_deliberately_hanging_test_fails_by_name_within_the_timeout",
    "test_watchdog.WatchdogLaunchTests.test_a_failed_process_listing_still_kills_the_hung_tests_children",
    "test_watchdog.WatchdogLaunchTests.test_a_passing_launch_is_untouched_and_kept_byte_for_byte",
    "test_watchdog.WatchdogLaunchTests.test_a_stop_after_the_budget_ends_within_the_budget_plus_the_stop_deadline",
    "test_workflow_contract.WorkflowContractTests.test_windows_cache_save_fits_after_slow_preparation",
)

def require_coverage(omitted, linux, skipped=()):
    # A test discovered everywhere may skip on Linux and require the other
    # native host. Missing IDs cannot use this exception.
    elsewhere = {f"{p}::{n}" for p, n in WINDOWS + MACOS}
    elsewhere.update(MACOS_HARNESS + WINDOWS_HARNESS)
    missing = omitted - set(linux) - (set(skipped) & (elsewhere | {f"{p}::{n}" for p, n in OPT_IN}))
    if missing:
        raise ValueError(f"no Linux pass or native assignment: {sorted(missing)}")
