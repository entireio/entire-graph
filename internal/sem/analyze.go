package sem

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"maps"
	"math"
	"path"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"time"
	"unicode"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/redact"
)

// maxDiffFileBytes caps how large a blob the semantic diff will materialize,
// per side. It is deliberately the same ceiling the snapshot parser uses
// (defaultMaxParseBytes): a file the graph declines to parse is not one the
// diff should read twice in order to parse it anyway.
const maxDiffFileBytes = defaultMaxParseBytes

// Keep metadata prefetch bounded so a short analysis budget does not inspect an
// entire huge range before the per-file budget check can stop it.
const analyzeMetadataPrimeFiles = 128

func AnalyzeGitRange(ctx context.Context, repo, base, head string, paths []string) (Result, error) {
	return AnalyzeGitRangeWithOptions(ctx, repo, base, head, paths, AnalyzeOptions{})
}

// AnalyzeOptions configures optional semantic diff behavior.
type AnalyzeOptions struct {
	Progress func(AnalyzeProgressEvent)
	// MaxDuration sets a time budget for analysis. Zero disables the budget.
	// If work is skipped, the partial result includes W_ANALYSIS_BUDGET_EXCEEDED
	// warnings. The budget does not limit how long the caller can spend writing
	// that result to a stalled output stream.
	MaxDuration time.Duration
	// IgnoreFiles and IncludeFiles are the caller's --ignore-file and
	// --include-file policy files, applied after .graphignore exactly as the
	// snapshot family applies them, so a diff reports changes only for files
	// the matching snapshot indexes. Relative paths resolve against the repo.
	IgnoreFiles  []string
	IncludeFiles []string
}

// AnalyzeProgressEvent reports coarse progress for a semantic diff.
type AnalyzeProgressEvent struct {
	Phase      string
	FilesDone  int
	FilesTotal int
	// Path is the file currently being processed ("" on phase boundaries).
	Path    string
	Elapsed time.Duration
}

// changedFileScan is one changed file's share of the parse phase: the delta it
// produced and the warnings it raised, held until the reducer folds them in
// file order.
//
// stopped records that the worker ran out of budget. The reducer also checks
// the deadline in file order because earlier work can consume the budget while
// this result waits in the pipeline.
type changedFileScan struct {
	delta    *fileDelta
	headers  rollbackHeaders
	warnings []ProviderWarning
	stopped  bool
	err      error
}

// errAnalyzeParseStopped unwinds one window when the budget runs out. It never
// reaches a caller: the parse reports a stop with warnings and its partial
// deltas, exactly as the sequential loop did.
var errAnalyzeParseStopped = errors.New("analyze parse stopped")

// AnalyzeGitRangeWithOptions analyzes a Git range with optional progress reporting.
func AnalyzeGitRangeWithOptions(ctx context.Context, repo, base, head string, paths []string, options AnalyzeOptions) (Result, error) {
	if err := EnsureGitMetadataSafeForSubprocess(repo); err != nil {
		return Result{}, err
	}
	started := time.Now()
	var deadline time.Time
	if options.MaxDuration > 0 {
		deadline = started.Add(options.MaxDuration)
	}
	overBudget := func() bool {
		return !deadline.IsZero() && !time.Now().Before(deadline)
	}
	var lastEmit time.Time
	// force emits phase boundaries unconditionally; per-file events are
	// throttled to roughly one per second so slow files stay visible without
	// flooding stderr on fast ones.
	emitProgressEvent := func(phase string, filesDone, filesTotal int, path string, force bool) {
		if options.Progress == nil {
			return
		}
		if !force && time.Since(lastEmit) < time.Second {
			return
		}
		lastEmit = time.Now()
		options.Progress(AnalyzeProgressEvent{
			Phase:      phase,
			FilesDone:  filesDone,
			FilesTotal: filesTotal,
			Path:       path,
			Elapsed:    time.Since(started),
		})
	}
	emitProgress := func(phase string, filesDone, filesTotal int) {
		emitProgressEvent(phase, filesDone, filesTotal, "", true)
	}

	// Bind both caller-facing revision labels to immutable raw trees before any
	// discovery or content read. A branch can advance between ChangedFiles, the
	// size probe, and ShowFile; resolving each operation through the original
	// label would then compare bytes from different ranges and could invalidate
	// the read ceiling. Trees preserve the command's historical tree-ish input
	// contract; requiring commits would reject valid tree OIDs and expressions.
	// gitutil disables replace refs for every subprocess, so refs/replace cannot
	// mutate either pinned tree between discovery, metadata, content, and grep.
	// When both labels are byte-identical, reuse the first resolution so a ref
	// advance between subprocesses cannot turn an intended empty diff into an
	// old-tree/new-tree comparison. Keep the labels below for result provenance.
	pinnedBase, pinnedHead, rootRelativeNames, err := resolveDiffTrees(ctx, repo, base, head, gitutil.RevParse)
	if err != nil {
		return Result{}, err
	}
	// ChangedFiles intentionally retains the caller's cwd so explicit path
	// arguments keep Git's native --repo-relative meaning. Its emitted names,
	// however, are relative to the compared tree. Perform every subsequent
	// object read and grep from Git's command root so a repository subdirectory
	// is not applied again when pinnedBase/pinnedHead are already subtree OIDs.
	objectRepo, err := gitutil.RepoCommandRoot(ctx, repo)
	if err != nil {
		return Result{}, err
	}

	emitProgress("discover", 0, 0)
	changed, err := gitutil.ChangedFiles(ctx, repo, pinnedBase, pinnedHead, paths)
	if err != nil {
		return Result{}, err
	}
	// Every graph command honors a repo-root .graphignore and the vendored-tree
	// heuristic (see the `index` help text and docs/operations.md). The
	// snapshot/search family applies both through openSource; the diff family
	// applied neither, so a tracked-but-vendored or generated tree that the
	// graph never indexes still produced entity changes here. A consumer that
	// builds its index from `snapshot` and updates it from `diff` received
	// symbols for files that its index has no record of and never will.
	basePolicy, headPolicy, err := newDiffIndexPolicies(ctx, objectRepo, pinnedBase, pinnedHead, rootRelativeNames, changed, overBudget,
		repoRelativePolicyFiles(repo, options.IgnoreFiles), repoRelativePolicyFiles(repo, options.IncludeFiles))
	if err != nil {
		return Result{}, err
	}
	policySource := changed
	if len(paths) > 0 {
		// A pathspec narrows what Git reports, but not what an exclusion rule
		// decides: a root .gitignore edited outside the requested scope still
		// changes membership inside it, and the scoped list cannot show that.
		// Ask Git for the policy files directly, anchored at the repository root
		// with :(top) so the caller's cwd does not narrow them a second time.
		policySource, err = gitutil.ChangedFiles(ctx, repo, pinnedBase, pinnedHead, indexPolicyPathspecs)
		if err != nil {
			return Result{}, err
		}
	}
	policyWarnings := indexPolicyChangeWarnings(policySource, basePolicy)
	admit := func(files []gitutil.ChangedFile) []gitutil.ChangedFile {
		return admitChangedFiles(slices.Clone(files), basePolicy, headPolicy)
	}
	filterWarnings, err := pathFilterNoMatchWarnings(ctx, repo, objectRepo, pinnedBase, pinnedHead, base, head, paths, changed, admit, overBudget)
	if err != nil {
		return Result{}, err
	}
	policyWarnings = append(policyWarnings, filterWarnings...)
	gitChanged := slices.Clone(changed)
	changed = admitChangedFiles(changed, basePolicy, headPolicy)
	// A file the policy drops (a lockfile, a vendored tree) still changed. Name it, or a
	// lockfile-only commit reads as nothing having changed at all.
	notAnalyzed := policyExcludedWarnings(gitChanged, changed)
	emitProgress("parse", 0, len(changed))
	parser, err := newChangeParser(ctx, deadline)
	if err != nil {
		return Result{}, err
	}
	defer parser.abort()
	if parser.binary != "" && changesCFamily(changed) {
		// A call to a macro the repository's headers define may stringify its
		// arguments, so the change worker keeps their spacing. The lookup runs
		// under the analysis deadline; when it fails, times out or overflows,
		// the worker falls back to the file's own macros and the spelling rule.
		if names, ok := repositoryHeaderMacros(ctx, deadline, objectRepo, pinnedBase, pinnedHead); ok {
			parser.setHeaderMacros(names)
		}
	}
	// The language of .m files on each side, decided from that side's own
	// listing exactly as a snapshot of it decides.
	var baseM, headM map[string]mVerdict
	if parser.binary != "" && slices.ContainsFunc(changed, func(f gitutil.ChangedFile) bool { return isMPath(f.Path) || isMPath(f.OldPath) }) {
		// Each side's index policy, as its snapshot applies it.
		admit := func(p diffIndexPolicy, tree string) (func(string) bool, error) {
			resolved, err := p.resolvedForTree(ctx, objectRepo, tree)
			return resolved.admitFunc(), err
		}
		var errBase, errHead error
		baseAdmit, errBase := admit(basePolicy, pinnedBase)
		headAdmit, errHead := admit(headPolicy, pinnedHead)
		if errBase == nil {
			baseM, errBase = treeMVerdicts(ctx, parser.binary, objectRepo, pinnedBase, baseAdmit)
		}
		if errHead == nil {
			headM, errHead = treeMVerdicts(ctx, parser.binary, objectRepo, pinnedHead, headAdmit)
		}
		if err := errors.Join(errBase, errHead); err != nil {
			if ctx.Err() != nil {
				return Result{}, ctx.Err()
			}
			var paths []string
			for _, f := range changed {
				paths = append(paths, f.Path, f.OldPath)
			}
			baseM, headM = mFallbackVerdicts(paths), mFallbackVerdicts(paths)
			policyWarnings = append(policyWarnings, mLanguageFallbackWarning(err))
		}
	}
	// What surrounds the SQL files on each side.
	var baseSQL, headSQL *sqlContext
	if parser.binary != "" && nextSelected("data") {
		var before, after []string
		for _, f := range changed {
			if old := cmp.Or(f.OldPath, f.Path); f.Status != "A" && sqlContextPath(old) {
				before = append(before, old)
			}
			if f.Status != "D" && sqlContextPath(f.Path) {
				after = append(after, f.Path)
			}
		}
		surroundings := func(p diffIndexPolicy, tree string, wanted []string) (*sqlContext, error) {
			if len(wanted) == 0 {
				return nil, nil
			}
			resolved, err := p.resolvedForTree(ctx, objectRepo, tree)
			if err != nil {
				return nil, err
			}
			return treeSQLContext(ctx, parser.binary, objectRepo, tree, wanted, resolved.admitFunc())
		}
		var errBase, errHead error
		baseSQL, errBase = surroundings(basePolicy, pinnedBase, before)
		headSQL, errHead = surroundings(headPolicy, pinnedHead, after)
		if err := errors.Join(errBase, errHead); err != nil {
			if ctx.Err() != nil {
				return Result{}, ctx.Err()
			}
			// Both sides alike, or the difference would look like a change.
			baseSQL, headSQL = nil, nil
			policyWarnings = append(policyWarnings, sqlContextWarning(err))
		}
	}
	route := languageRouter(func() bool { return parser.binary != "" })
	baseReader := gitutil.NewLimitedFileReader(ctx, objectRepo, pinnedBase, maxDiffFileBytes)
	headReader := gitutil.NewLimitedFileReader(ctx, objectRepo, pinnedHead, maxDiffFileBytes)
	baseReader.SetDeadline(deadline)
	headReader.SetDeadline(deadline)
	defer func() {
		_ = baseReader.Close()
		_ = headReader.Close()
	}()
	// SchemaVersion is set here, at the one place a content-bearing Result is
	// constructed; every caller (AnalyzeGitRange, AnalyzeCheckpoint, and the
	// diff/analyze CLI handlers that call through them) inherits it.
	result := Result{Base: base, Head: head, SchemaVersion: SchemaVersion, IdentityRevision: IdentityRevision()}
	result.Warnings = append(result.Warnings, policyWarnings...)
	var deltas []*fileDelta
	var headers rollbackHeaders
	appendBudgetWarnings := func(start int) {
		for _, skipped := range changed[start:] {
			result.Warnings = append(result.Warnings, budgetSkippedFileWarning(skipped.Path, start, len(changed), options.MaxDuration))
		}
	}
	// Each changed file is read and parsed independently, so the files in one
	// metadata window run on workers while a reducer folds their deltas and
	// warnings in the original file order. Windows stay sequential: priming is
	// what makes the reads cheap, and it is defined over a run of files.
	processChangedFile := func(workerCtx context.Context, i int, file gitutil.ChangedFile) changedFileScan {
		var scan changedFileScan
		// Avoid starting more parse work after the pipeline canceled this
		// worker or the budget expired. The reducer independently checks the
		// deadline before accepting buffered results; see workerStop for why
		// neither check can move the truncated set.
		abandon := func() (changedFileScan, bool) {
			canceled, budget := workerStop(workerCtx, overBudget)
			scan.err, scan.stopped = canceled, budget
			return scan, canceled != nil || budget
		}
		if out, stop := abandon(); stop {
			return out
		}
		path := file.Path
		oldPath := file.OldPath
		if oldPath == "" {
			oldPath = path
		}
		// The status this file is REPORTED under, when that differs from the
		// status the read plan below runs on. A one-sided symlink type change is
		// READ as if it were an addition or a deletion, because only one side
		// holds analyzable content, but the path itself was neither added nor
		// deleted — it changed type — so the delta keeps the status Git gave it.
		//
		// It stays empty for every other entry on purpose. A later restatement
		// — a rename across the supported/unsupported boundary — also rewrites
		// file.Status, and there the NEW value is the one that must be reported:
		// the range really did delete or add the only side the graph holds.
		// Freezing Git's status for every entry reported those renames as "R".
		var reportedStatus string
		beforeInvalidPath := file.Status != "A" && !gitutil.IsCanonicalGitTreePath(oldPath)
		afterInvalidPath := file.Status != "D" && !gitutil.IsCanonicalGitTreePath(path)
		if beforeInvalidPath || afterInvalidPath {
			warningPath := path
			detail := "head path is not a canonical Git tree path"
			if beforeInvalidPath && !afterInvalidPath {
				warningPath = oldPath
				detail = "base path is not a canonical Git tree path"
			} else if beforeInvalidPath && afterInvalidPath {
				detail = "base and head paths are not canonical Git tree paths"
			}
			scan.warnings = append(scan.warnings, diffFileReadWarning(warningPath, detail))
			return scan
		}

		// A symbolic link is stored as a blob whose bytes are its target path,
		// so it reaches the readers below indistinguishable from a one-line
		// source file: `alias.py` holding "pkg/real.py" parses cleanly as
		// Python and yields a phantom module entity, while `alias.go` holding
		// "pkg/real.go" fails to parse and reports E_PARSE_ERROR against a file
		// that is not source at all. Mode is the only signal that separates
		// them, so classify here — alongside the gitlink handling below, which
		// this mirrors — rather than reading content that cannot be analyzed.
		beforeSymlink := file.Status != "A" && file.OldMode == gitutil.SymlinkMode
		afterSymlink := file.Status != "D" && file.NewMode == gitutil.SymlinkMode
		if beforeSymlink || afterSymlink {
			warningPath := path
			detail := "head version is a symbolic link, not file content"
			if beforeSymlink && !afterSymlink {
				warningPath = oldPath
				detail = "base version is a symbolic link, not file content"
			} else if beforeSymlink && afterSymlink {
				detail = "base and head versions are symbolic links, not file content"
			}
			// A path can change TYPE between a regular file and a symbolic
			// link, which Git reports as status `T` with one mode 100644 and the
			// other 120000. Only the symlink side is unanalyzable; the other
			// side is ordinary source whose symbols genuinely appear or
			// disappear at this commit. Skipping BOTH sides discarded that:
			// replacing a source file with a link reported no removals, and
			// replacing a link with a source file reported no additions, so a
			// symbol that really left the tree was invisible in the diff. Read
			// the file side as the one-sided change it is and skip only the
			// link side. `A` and `D` are excluded because they have only one
			// side to begin with, and it is the symlink.
			effect := "file skipped; the Git tree entry is a symbolic link, so its changes are not analyzed"
			typeChange := beforeSymlink != afterSymlink && file.Status != "A" && file.Status != "D"
			if typeChange {
				effect = "symbolic-link side skipped; the file side is analyzed as a one-sided change"
				reportedStatus = file.Status
				if afterSymlink {
					file.Status = "D"
				} else {
					file.Status = "A"
				}
			}
			scan.warnings = append(scan.warnings, ProviderWarning{
				Code:                 "W_UNSUPPORTED_FILE",
				Severity:             "info",
				FilePath:             warningPath,
				EffectOnCompleteness: effect,
				Detail:               detail,
			})
			if !typeChange {
				return scan
			}
		}

		var before, after string
		var beforeOK, afterOK bool
		// Fast-path: a file WITH a recognized-unsupported extension classifies without reading
		// its blobs — shebang sniffing only matters for extensionless files. Avoids loading a
		// large binary twice just to conclude "unsupported"; the marker below needs no content.
		if route.extensionUnsupported(oldPath) && route.extensionUnsupported(path) {
			beforeOK = file.Status != "A"
			afterOK = file.Status != "D"
		} else {
			// Both sides are read under the same ceiling the snapshot parser
			// uses. A semantic diff holds TWO blobs of one file at once, so an
			// unbounded read here sets this command's memory and time by the
			// largest object in the range rather than by anything the caller
			// chose -- and unlike the snapshot readers, nothing downstream
			// would have declined to parse it.
			var beforeRead, afterRead gitutil.LimitedFileResult
			// Declared here, not shared with the enclosing function: this runs on
			// a worker.
			var err error
			if file.Status != "A" {
				beforeRead, err = baseReader.ReadFile(oldPath)
				if err != nil {
					scan.err = err
					return scan
				}
				before, beforeOK = beforeRead.Content, beforeRead.Status == gitutil.LimitedFileContent
			}
			if file.Status != "D" {
				afterRead, err = headReader.ReadFile(path)
				if err != nil {
					scan.err = err
					return scan
				}
				after, afterOK = afterRead.Content, afterRead.Status == gitutil.LimitedFileContent
			}

			beforeMissing := file.Status != "A" && beforeRead.Status == gitutil.LimitedFileMissing
			afterMissing := file.Status != "D" && afterRead.Status == gitutil.LimitedFileMissing
			if beforeMissing || afterMissing {
				warningPath := path
				detail := "head version was missing after changed-file discovery"
				if beforeMissing && !afterMissing {
					warningPath = oldPath
					detail = "base version was missing after changed-file discovery"
				} else if beforeMissing && afterMissing {
					detail = "base and head versions were missing after changed-file discovery"
				}
				scan.warnings = append(scan.warnings, diffFileReadWarning(warningPath, detail))
			}

			beforeUnreadable := file.Status != "A" && beforeRead.Status == gitutil.LimitedFileUnreadable
			afterUnreadable := file.Status != "D" && afterRead.Status == gitutil.LimitedFileUnreadable
			if beforeUnreadable || afterUnreadable {
				warningPath := path
				detail := "head version references an unreadable Git blob object"
				if beforeUnreadable && !afterUnreadable {
					warningPath = oldPath
					detail = "base version references an unreadable Git blob object"
				} else if beforeUnreadable && afterUnreadable {
					detail = "base and head versions reference unreadable Git blob objects"
				}
				scan.warnings = append(scan.warnings, diffFileReadWarning(warningPath, detail))
			}

			beforeNonBlob := file.Status != "A" && beforeRead.Status == gitutil.LimitedFileNonBlob
			afterNonBlob := file.Status != "D" && afterRead.Status == gitutil.LimitedFileNonBlob
			if beforeNonBlob || afterNonBlob {
				warningPath := path
				detail := "head version is a non-blob Git tree entry"
				if beforeNonBlob && !afterNonBlob {
					warningPath = oldPath
					detail = "base version is a non-blob Git tree entry"
				} else if beforeNonBlob && afterNonBlob {
					detail = "base and head versions are non-blob Git tree entries"
				}
				scan.warnings = append(scan.warnings, diffNonBlobWarning(warningPath, detail))
			}

			beforeOversize := file.Status != "A" && beforeRead.Status == gitutil.LimitedFileOversize
			afterOversize := file.Status != "D" && afterRead.Status == gitutil.LimitedFileOversize
			if beforeOversize || afterOversize {
				warningPath := path
				detail := "head version is above the diff read cap"
				if beforeOversize && !afterOversize {
					warningPath = oldPath
					detail = "base version is above the diff read cap"
				} else if beforeOversize && afterOversize {
					detail = "base and head versions are above the diff read cap"
				}
				scan.warnings = append(scan.warnings, diffFileTooLargeWarning(warningPath, detail))
			}

			beforeUnaddressable := file.Status != "A" && beforeRead.Status == gitutil.LimitedFileUnaddressable
			afterUnaddressable := file.Status != "D" && afterRead.Status == gitutil.LimitedFileUnaddressable
			if beforeUnaddressable || afterUnaddressable {
				warningPath := path
				detail := "head path could not be resolved within bounded Git metadata traversal"
				if beforeUnaddressable && !afterUnaddressable {
					warningPath = oldPath
					detail = "base path could not be resolved within bounded Git metadata traversal"
				} else if beforeUnaddressable && afterUnaddressable {
					detail = "base and head paths could not be resolved within bounded Git metadata traversal"
				}
				scan.warnings = append(scan.warnings, diffFileReadWarning(warningPath, detail))
			}
			if beforeMissing || afterMissing || beforeUnreadable || afterUnreadable || beforeNonBlob || afterNonBlob || beforeOversize || afterOversize || beforeUnaddressable || afterUnaddressable {
				return scan
			}
		}

		// Only send existing blobs to the selected parser. A missing side
		// must not produce a diagnostic for an empty source file.
		parseSide := func(path, content string, exists bool, verdicts map[string]mVerdict, sql *sqlContext) ([]Entity, string, ParseStatus, error) {
			if !exists {
				return nil, "", ParseStatus{}, nil
			}
			return parser.parseIn(workerCtx, path, content, verdicts, sql)
		}
		// Both blob reads are done and the two tree-sitter parses below are the
		// expensive half of this file, so re-ask before each one. Without this
		// the worker runs a canceled or already-out-of-budget file to
		// completion and the pipeline's deferred join waits for it.
		if out, stop := abandon(); stop {
			return out
		}
		beforeEntities, beforeLanguage, beforeStatus, parseErr := parseSide(oldPath, before, beforeOK, baseM, baseSQL)
		if parseErr != nil {
			if out, stop := abandon(); stop {
				return out
			}
			scan.err = parseErr
			return scan
		}
		if out, stop := abandon(); stop {
			return out
		}
		afterEntities, afterLanguage, afterStatus, parseErr := parseSide(path, after, afterOK, headM, headSQL)
		if parseErr != nil {
			if out, stop := abandon(); stop {
				return out
			}
			scan.err = parseErr
			return scan
		}

		// The parser makes the final content-aware routing decision. A
		// shebang can select an extensionless script, and Rust can reject
		// a .cls candidate as unrelated to Apex. An empty language means
		// this side is outside the graph, even on a same-path edit.
		beforeUnsupported := beforeOK && beforeLanguage == ""
		afterUnsupported := afterOK && afterLanguage == ""
		if beforeUnsupported || afterUnsupported {
			warningPath := path
			detail := "head version has no supported parser"
			if beforeUnsupported && !afterUnsupported {
				warningPath = oldPath
				detail = "base version has no supported parser"
			} else if beforeUnsupported && afterUnsupported {
				detail = "base and head versions have no supported parser"
			}
			effect := "file skipped; no parser for this file type, so its changes are not analyzed"
			if beforeOK && afterOK && beforeUnsupported != afterUnsupported {
				effect = "one side has no parser, so its symbols are reported as leaving or entering the graph rather than compared"
			}
			scan.warnings = append(scan.warnings, ProviderWarning{
				Code:                 "W_UNSUPPORTED_FILE",
				Severity:             "info",
				FilePath:             warningPath,
				EffectOnCompleteness: effect,
				Detail:               detail,
			})
			// Only a change with BOTH sides present, exactly one of them parseable,
			// says anything about the graph: the file crossed the boundary and
			// its symbols entered or left the index.
			//
			// Every other shape must stop here. Two unsupported sides are in no
			// snapshot at either end. An ADDED or DELETED unsupported file has
			// only one side at all, so `beforeUnsupported && afterUnsupported` was
			// false for it and it fell through to moduleScopeChange, which happily
			// emitted an added/removed module for a path no snapshot indexes —
			// the same invented record this branch exists to prevent, reached by
			// forgetting that an absent side is not an unsupported one.
			//
			// Mutation-checking shows the restatement below happens to neutralize
			// the added/deleted shape on its own, so this guard changes no output
			// today. It is kept because that neutralization is an accident of
			// three other decisions lining up — the restatement empties both
			// sides, moduleScopeChange declines an empty pair, pathScopeChange
			// declines an unchanged path — and any one of them moving would put
			// the invented record back with nothing to catch it.
			if !(beforeOK && afterOK && beforeUnsupported != afterUnsupported) {
				return scan
			}
			// The unparseable side is not in the graph, so the range did not
			// rename a file the graph holds: it removed one or added one. Restate
			// it as that, exactly as the index policy restates a rename across the
			// exclusion boundary, so the reported path and language are the
			// indexed side's and no consumer is handed `sample.ps1` labelled Go.
			if afterUnsupported {
				path, after, afterOK = oldPath, "", false
				file.Status, file.OldPath = "D", ""
			} else {
				oldPath, before, beforeOK = path, "", false
				file.Status, file.OldPath = "A", ""
			}
		}

		// The head side names the file as it now is, and a rename can cross
		// extensions: mod.js -> mod.ts is one file whose language changed with
		// its path. The graph indexes the head path under the head parser's
		// language, so reporting the base label here would disagree with every
		// snapshot of that tree. Fall back to the base label only when there is
		// no head version to ask — a deletion — or when it has no opinion.
		language := afterLanguage
		if (file.Status == "D" || language == "") && beforeLanguage != "" {
			language = beforeLanguage
		}
		// A parse failure on either side degrades the diff. A TOTAL failure
		// (ParseError with ZERO recovered entities) gives compareEntities no
		// signal at all and would make it report every entity on that side as
		// a phantom removed/added, so the delta is skipped and a
		// machine-readable warning is surfaced instead. A PARTIAL recovery
		// (ParseError with some entities extracted) keeps the diff — the
		// recovered changes are real — but is still flagged with a warning,
		// because symbols missing from the recovered set can surface as
		// phantom removed/added. A validly-emptied file (ParseError false) is
		// never suppressed or flagged, so its real removed changes stand.
		//
		// A failed parse is this provider failing to READ the file, not evidence
		// that the file is empty. The symbols are most likely still there, so
		// reporting them as removed would state a deletion that did not happen —
		// the phantom the suppression here exists to prevent, and a different
		// situation from a side the graph does not index at all (above), where
		// their absence is a fact rather than a blind spot.
		//
		// ParseStatus.Partial marks a status whose output is valid even when it
		// is empty, so it is never a total failure however few entities came
		// back. A depth-truncated walk (E_PARSE_DEPTH_EXCEEDED) is the case:
		// the tree parsed and the walk stopped, so zero entities means "no
		// declarations above the limit", not "no signal" — treating it as total
		// would suppress the whole file's delta, losing for instance the
		// module-scope change of a Python file whose only statement is a
		// deeply parenthesized module-level assignment.
		// A side that is both malformed AND depth-truncated (DepthExceeded set,
		// Partial deliberately false — see the depthExceeded && root.HasError()
		// case in parser.go) is a total failure regardless of how many entities
		// it recovered before hitting either problem: those entities may be
		// wrong, not merely an incomplete-but-trustworthy subset, so they must
		// not be compared against the other side any more than a zero-entity
		// failure would be. Without this, a shallow entity recovered before the
		// combined failure fell through to the kept-diff path below with
		// oneSidedSuppressed never set (that check reads Partial, which this
		// case leaves false), reopening exactly the phantom
		// removed/added-below-the-depth-limit class this status exists to
		// prevent.
		afterParseFailed := afterStatus.ParseError && !afterStatus.Partial && (len(afterEntities) == 0 || afterStatus.DepthExceeded)
		beforeParseFailed := beforeStatus.ParseError && !beforeStatus.Partial && (len(beforeEntities) == 0 || beforeStatus.DepthExceeded)
		if afterParseFailed || beforeParseFailed {
			status, warnPath := afterStatus, path
			if !afterParseFailed {
				status, warnPath = beforeStatus, oldPath
			}
			scan.warnings = append(scan.warnings, parseFailureWarning(warnPath, status, diffSuppressed))
			return scan
		}
		// A depth-truncated side that recovered ZERO entities is a valid
		// partial result — the tree parsed — that nonetheless carries NO
		// entity-level information: the walk stopped before it reached any
		// declaration, so "this side declares nothing" is indistinguishable
		// from "every declaration is hidden below the limit". Comparing it
		// against a populated side made compareEntities emit every symbol on
		// that side as removed (or added): the same phantom class the
		// total-failure path above exists to prevent, reached through a
		// WELL-FORMED file, and reconcileMoves can then promote those phantoms
		// into cross-file MOVES. So the entity comparison is skipped for this
		// file and only its module-scope change is reported, which is real —
		// the bytes did change. The cost is under-reporting when that side
		// genuinely stopped declaring anything; the warning below says so
		// rather than claiming a complete diff.
		//
		// Three cases stay deliberately distinct:
		//   truncated, zero entities  -> module-scope change only (here)
		//   truncated, some entities  -> entity diff kept: fewer, but correct
		//   not truncated, zero       -> entity diff kept: the removals are real
		//
		// Only an existing side can lack signal: on an add/delete the missing
		// side parses no content, and its emptiness is the real change.
		beforeNoEntitySignal := beforeOK && beforeStatus.Partial && len(beforeEntities) == 0
		afterNoEntitySignal := afterOK && afterStatus.Partial && len(afterEntities) == 0
		entitiesSkipped := beforeNoEntitySignal || afterNoEntitySignal
		// A truncated side that DID recover entities (the case above is the
		// zero-entity one) still cannot tell "unchanged, just below the walk
		// limit" apart from "genuinely removed": both look like a key missing
		// from that side's recovered set. A matched key present on BOTH sides
		// carries no such ambiguity — it was extracted from both trees, so its
		// signature/body comparison is exact — but a key found on only one
		// side is exactly the shape a truncated side manufactures for every
		// declaration hidden below the limit, real removal or not. Suppress
		// one-sided results (including the rename reconciliation, which is
		// built from those same one-sided sets) whenever either side is
		// truncated; matched changes are unaffected.
		//
		// That ambiguity only exists when BOTH revisions exist: on an add or a
		// delete, the missing side has no tree to hide anything in, so every
		// entity recovered from the truncated existing side is unambiguously a
		// real addition or removal, not a truncation artifact. Gating on
		// beforeOK && afterOK keeps that case out of suppression instead of
		// collapsing a real symbol-level add/delete into a synthetic
		// module-scope change with none of its actual entities reported.
		oneSidedSuppressed := beforeOK && afterOK && (beforeStatus.Partial || afterStatus.Partial)
		if afterStatus.ParseError || beforeStatus.ParseError {
			status, warnPath := afterStatus, path
			// Warn about the side that lost the signal when one did, so the
			// detail names the truncated file rather than the other revision.
			if !afterStatus.ParseError || (entitiesSkipped && !afterNoEntitySignal) {
				status, warnPath = beforeStatus, oldPath
			}
			outcome := diffKept
			if entitiesSkipped {
				outcome = diffEntitiesSkipped
			}
			scan.warnings = append(scan.warnings, parseFailureWarning(warnPath, status, outcome))
		}
		// A side with no parser holds nothing in the graph, so emptying it turns
		// the comparison below into the removals or additions a snapshot of each
		// side would show. It sits beside the missing-revision emptying rather
		// than up with the truncation analysis because it is the same operation:
		// normalizing what this side is known to contain. The truncation checks
		// above are unaffected either way -- an unsupported side has no parser,
		// so it carries no ParseStatus.Partial for them to read.
		if beforeUnsupported {
			beforeEntities = nil
		}
		if afterUnsupported {
			afterEntities = nil
		}
		if !beforeOK {
			beforeEntities = nil
		}
		if !afterOK {
			afterEntities = nil
		}

		var changes []EntityChange
		var removed, added []Entity
		// The entity comparison is the last expensive step in this file, and on
		// a range that renames a lot of symbols it is the largest one: rename
		// reconciliation scores removed against added pairwise. Ask once more
		// before paying for it.
		if out, stop := abandon(); stop {
			return out
		}
		if !entitiesSkipped {
			alignChangeKeys(beforeEntities, afterEntities)
			changes, removed, added = compareEntities(beforeEntities, afterEntities, oneSidedSuppressed)
			if parser.binary == "" {
				scan.headers.capture(beforeLanguage, oldPath, before, beforeEntities, true)
				scan.headers.capture(afterLanguage, path, after, afterEntities, false)
			}
		}
		if len(changes) == 0 && len(removed) == 0 && len(added) == 0 {
			// The file changed but no named symbol did: the edit lives at
			// module scope (top-level statements, imports, comments). Surface
			// it as a synthetic module-level change instead of dropping it.
			// Compare the worker's content keys when both sides have one, so
			// a comment or blank line at module scope is not a change.
			beforeContent, afterContent := before, after
			if beforeStatus.contentKey != "" && afterStatus.contentKey != "" {
				beforeContent, afterContent = beforeStatus.contentKey, afterStatus.contentKey
			}
			mod, ok := moduleScopeChange(path, beforeContent, afterContent, beforeOK, afterOK)
			if !ok {
				// A pure rename reaches here: both sides parse to the same
				// entities and the bytes are identical, so there is no content
				// change to report. The path still changed, and the path is a
				// component of every compound-v1 symbol ID in the file, so
				// every entity in it was re-identified. Report the path move so
				// the file is never absent from the diff.
				mod, ok = pathScopeChange(oldPath, path)
			}
			if !ok {
				return scan
			}
			changes = append(changes, mod)
		}
		deltaStatus := file.Status
		if reportedStatus != "" {
			deltaStatus = reportedStatus
		}
		generatedSource := after
		if !afterOK {
			generatedSource = before
		}
		scan.delta = &fileDelta{
			path:      path,
			oldPath:   file.OldPath,
			status:    deltaStatus,
			language:  language,
			generated: generatedSourceHeader(decodeSourceText(generatedSource)),
			changes:   changes,
			removed:   removed,
			added:     added,
		}
		return scan
	}

	// Windows are sequential because priming is defined over a run of files;
	// the files inside one window run together. A window that goes over budget
	// stops the whole parse, and the reducer -- which sees files in order -- is
	// what decides where, so skipped-file warnings describe the accepted prefix.
	stopped := false
	for start := 0; start < len(changed) && !stopped; start += analyzeMetadataPrimeFiles {
		if overBudget() {
			appendBudgetWarnings(start)
			break
		}
		end := min(start+analyzeMetadataPrimeFiles, len(changed))
		basePaths := make([]string, 0, end-start)
		headPaths := make([]string, 0, end-start)
		for _, candidate := range changed[start:end] {
			oldCandidatePath := candidate.OldPath
			if oldCandidatePath == "" {
				oldCandidatePath = candidate.Path
			}
			if route.extensionUnsupported(oldCandidatePath) && route.extensionUnsupported(candidate.Path) {
				continue
			}
			if candidate.Status != "A" && gitutil.IsCanonicalGitTreePath(oldCandidatePath) {
				basePaths = append(basePaths, oldCandidatePath)
			}
			if candidate.Status != "D" && gitutil.IsCanonicalGitTreePath(candidate.Path) {
				headPaths = append(headPaths, candidate.Path)
			}
		}
		if err := baseReader.Prime(basePaths); err != nil {
			return Result{}, err
		}
		if err := headReader.Prime(headPaths); err != nil {
			return Result{}, err
		}
		// Component traversal observes the same deadline between metadata
		// subprocesses. Re-check immediately so this window and the rest
		// receive the ordinary budget warnings instead of being misreported as
		// unaddressable/read failures after Prime stopped at that deadline.
		if overBudget() {
			appendBudgetWarnings(start)
			break
		}
		windowErr := runIndexedPipeline(ctx, end-start, defaultProviderWorkerCount(),
			func(workerCtx context.Context, j int) changedFileScan {
				return processChangedFile(workerCtx, start+j, changed[start+j])
			},
			func(j int, scan changedFileScan) error {
				if scan.err != nil {
					return scan.err
				}
				i := start + j
				// The budget decision comes before the progress event, as it did
				// in the sequential loop: a file the budget skips is reported as
				// skipped in the warnings, so announcing it as parsed first would
				// contradict the result the same run returns.
				if scan.stopped || overBudget() {
					appendBudgetWarnings(i)
					stopped = true
					return errAnalyzeParseStopped
				}
				emitProgressEvent("parse", i, len(changed), changed[i].Path, i > 0 && i%100 == 0)
				result.Warnings = append(result.Warnings, scan.warnings...)
				if scan.delta != nil {
					if headers == nil {
						headers = scan.headers
					} else {
						maps.Copy(headers, scan.headers)
					}
					deltas = append(deltas, scan.delta)
				}
				return nil
			})
		if windowErr != nil && !errors.Is(windowErr, errAnalyzeParseStopped) {
			return Result{}, windowErr
		}
	}
	if err := parser.finish(); err != nil {
		return Result{}, err
	}
	emitProgress("parse", len(changed), len(changed))
	baseCloseErr := baseReader.Close()
	headCloseErr := headReader.Close()
	if baseCloseErr != nil {
		return Result{}, baseCloseErr
	}
	if headCloseErr != nil {
		return Result{}, headCloseErr
	}

	emitProgress("reconcile", len(changed), len(changed))
	result.Warnings = append(result.Warnings, reconcileMoves(deltas)...)
	notAnalyzed = append(notAnalyzed, inventoryOnlyWarnings(deltas)...)
	result.Warnings = append(result.Warnings, capChangedNotAnalyzed(notAnalyzed)...)

	for _, delta := range deltas {
		changes := delta.changes
		for _, oldEntity := range delta.removed {
			changes = append(changes, removedChange(oldEntity))
		}
		for _, newEntity := range delta.added {
			changes = append(changes, addedChange(newEntity))
		}
		if len(changes) == 0 {
			continue
		}
		sortChanges(changes)
		result.Files = append(result.Files, FileChange{
			Path:     delta.path,
			OldPath:  delta.oldPath,
			Status:   delta.status,
			Language: delta.language,
			Changes:  changes,
		})
		if delta.generated {
			result.Warnings = append(result.Warnings, generatedFileWarning(delta.path))
		}
	}

	// The dependents scan reads the whole head tree, so it needs the head tree's
	// real rules rather than the ones the changed-file probe was allowed to skip.
	// Resolve them only when there is something to count, and only while the
	// budget still allows work: resolving lists the whole head tree and reads its
	// ignore files, and an exhausted range must return with its budget warning
	// rather than spend more time than the caller asked for. The scan below
	// re-checks the same deadline and stops immediately, so the policy it would
	// have used cannot matter then.
	dependentsPolicy := headPolicy
	if len(result.Files) > 0 && !overBudget() {
		dependentsPolicy, err = headPolicy.resolvedForTree(ctx, objectRepo, pinnedHead)
		if err != nil {
			return Result{}, err
		}
	}
	if err := addDependentCountsWithProgress(ctx, objectRepo, pinnedHead, &result, dependentsScanOptions{
		progress: func(done, total int, path string) {
			emitProgressEvent("dependents", done, total, path, path == "")
		},
		deadline: deadline,
		budget:   options.MaxDuration,
		admit:    dependentsPolicy.admitFunc(),
	}); err != nil {
		return Result{}, err
	}
	if parser.binary == "" {
		// Compare the signatures as written, then mask both sides for output.
		for _, file := range result.Files {
			for i := range file.Changes {
				change := &file.Changes[i]
				oldPath := cmp.Or(change.OldPath, file.OldPath, file.Path)
				newPath := cmp.Or(change.NewPath, file.Path)
				change.OldSignature = headers.display(file.Language, oldPath, change.OldSignature, change.BeforeStartLine, true)
				change.NewSignature = headers.display(file.Language, newPath, change.NewSignature, change.AfterStartLine, false)
			}
		}
	}
	emitProgress("complete", len(changed), len(changed))
	// Every warning is in; stamp each one's effect_scope here, once, rather
	// than at each of the builders above.
	result.Warnings = withWarningEffectScopes(result.Warnings)
	return result, nil
}

// The rollback parser normalizes a multiline signature onto one line.
// A line comment then appears to swallow the assignment on the next line.
// Save only the masked display of these headers while the parsed byte
// ranges still refer to the source. Identity, matching and ordering keep
// using the original signatures, including across file moves.
type rollbackHeader struct {
	path, signature string
	line            int
	old             bool
}

type rollbackHeaders map[rollbackHeader]string

// Keep capture and display in step. Only these languages expose string
// defaults or settings in rollback signatures.
func rollbackDefaultLanguage(language string) bool {
	switch language {
	case "Python", "JavaScript", "TypeScript", "Kotlin", "PHP", "HCL":
		return true
	}
	return false
}

func (headers *rollbackHeaders) capture(language, path, source string, entities []Entity, old bool) {
	if !rollbackDefaultLanguage(language) {
		return
	}
	var decoded bool
	for i := range entities {
		e := &entities[i]
		comment := strings.Contains(e.Signature, "//") || strings.Contains(e.Signature, "#")
		if !comment || !strings.Contains(e.Signature, "=") {
			continue
		}
		if !decoded {
			// Parsed ranges refer to decoded bytes, including in UTF-16 files.
			source, decoded = decodeSourceText(source), true
		}
		if e.sourceStartByte < 0 || e.sourceEndByte <= e.sourceStartByte || e.sourceEndByte > len(source) {
			continue
		}
		raw := source[e.sourceStartByte:e.sourceEndByte]
		// Undo only the whitespace folding of normalize. Never include a
		// function body or a different declaration in the signature.
		rest := raw
		for word := range strings.FieldsSeq(e.Signature) {
			var ok bool
			rest, ok = strings.CutPrefix(strings.TrimLeftFunc(rest, unicode.IsSpace), word)
			if !ok {
				rest = raw
				break
			}
		}
		header := raw[:len(raw)-len(rest)]
		if !strings.Contains(header, "\n") || normalize(header) != e.Signature {
			continue
		}
		if masked, changed := redact.SourceIn(path, header); changed {
			if *headers == nil {
				*headers = make(rollbackHeaders)
			}
			(*headers)[rollbackHeader{path, e.Signature, e.StartLine, old}] = normalize(masked)
		}
	}
}

func (headers rollbackHeaders) display(language, path, signature string, line int, old bool) string {
	if masked, ok := headers[rollbackHeader{path, signature, line, old}]; ok {
		return masked
	}
	if rollbackDefaultLanguage(language) && strings.Contains(signature, "=") {
		signature, _ = redact.SourceIn(path, signature)
	}
	return signature
}

// resolveDiffTrees pins both revision labels to immutable trees and reports
// whether ChangedFiles' names for the resulting range are repository-root
// relative.
//
// That last question decides whether any exclusion policy may be applied at all.
// ChangedFiles passes --no-relative, so a range between two COMMITS is named
// from the repository root, which is the namespace the root .graphignore and the
// vendored-tree rules are written in. A tree expression such as HEAD:scope names
// a subtree, and every emitted name is then relative to THAT tree: matching
// root-relative rules against those names both misses the rules that were meant
// to apply and fires rules that were not, which silently drops indexed files.
// There is no prefix to recover, because a tree object does not know its own
// path, so the only correct answer for a subtree range is to apply no policy.
// maxRevisionPeels bounds how many trailing ^{...} groups are stripped while
// deciding whether a label bottoms out at a commit. Each step costs a git
// subprocess, and no real revision expression stacks more than a couple.
const maxRevisionPeels = 4

// labelSelectsTreePath reports whether a revision label reaches INTO a tree
// rather than naming a revision.
//
// Resolving to a commit object is not sufficient evidence that a label named a
// commit: a gitlink resolves to one too. `HEAD:sub` on a submodule entry yields
// that submodule's commit, and a range over its tree is named relative to the
// SUBMODULE's root, not this repository's — so a superproject rule set matched
// against those names is the same category error as a subtree range. The probe
// happens to fail today because the submodule's objects usually are not in the
// superproject's object database, but an absorbed or fetched submodule puts them
// there, and correctness here should not rest on which objects a repository
// happens to hold.
//
// `:` is the only object-name syntax that reaches into a tree (`<rev>:<path>`
// and `:<stage>:<path>`), but not every colon is that syntax. Three forms carry
// colons that are data:
//
//	:/text                            a commit-message search; the colons are text
//	HEAD@{2026-08-27 12:34:56 +0000}  a reflog date selector
//	HEAD^{/release: fix}              a commit-message search from a starting point
//
// All three name a commit and reach into no tree, so only a colon outside every
// `@{...}` and `^{...}` block is the separator. Both brace forms are tracked, not
// just the one that happened to come up first: mistaking a commit for a subtree
// loses no data, but it silently withdraws the exclusion guarantee for the whole
// range, which is the kind of failure nothing downstream can notice.
func labelSelectsTreePath(label string) bool {
	if strings.HasPrefix(label, ":/") {
		return false
	}
	depth := 0
	for index := 0; index < len(label); index++ {
		switch label[index] {
		case '@', '^':
			if index+1 < len(label) && label[index+1] == '{' {
				depth++
				index++
			}
		case '}':
			if depth > 0 {
				depth--
			}
		case ':':
			if depth == 0 {
				return true
			}
		}
	}
	return false
}

func resolveDiffTrees(
	ctx context.Context,
	repo, base, head string,
	resolve func(context.Context, string, string) (string, error),
) (string, string, bool, error) {
	rootRelative := func(label, objectID string) bool {
		if labelSelectsTreePath(label) {
			return false
		}
		// Probe the immutable OID rather than the caller's expression, for the
		// same reason the tree peel below does: appending ^{commit} to
		// HEAD:scope can select a repository path literally named
		// scope^{commit}. A commit-ish label resolves through ^{commit}; a tree
		// expression does not.
		if _, err := resolve(ctx, repo, objectID+"^{commit}"); err == nil {
			return true
		}
		// A caller who wrote <commit-ish>^{tree} still named a root tree, and Git
		// spells that several ways: ^{tree}, ^{tree}^{}, ^{tree}^{object}. Peel
		// the trailing groups THEY wrote — adding none of our own — and ask again
		// after each, so any spelling that bottoms out at a commit is recognized.
		// The peel count is capped because each step costs a subprocess and a
		// label can carry arbitrarily many groups.
		peeled := label
		for range maxRevisionPeels {
			open := strings.LastIndex(peeled, "^{")
			if open <= 0 || !strings.HasSuffix(peeled, "}") {
				return false
			}
			peeled = peeled[:open]
			peeledID, err := resolve(ctx, repo, peeled)
			if err != nil {
				continue
			}
			if _, err := resolve(ctx, repo, peeledID+"^{commit}"); err == nil {
				return true
			}
		}
		return false
	}
	resolveTree := func(label string) (string, bool, error) {
		// Resolve the caller's expression exactly before adding syntax of our
		// own. Appending ^{tree} directly to HEAD:scope can select a different
		// repository path literally named scope^{tree}; an immutable OID has no
		// such revision/path ambiguity.
		objectID, err := resolve(ctx, repo, label)
		if err != nil {
			return "", false, err
		}
		tree, err := resolve(ctx, repo, objectID+"^{tree}")
		if err != nil {
			return "", false, err
		}
		return tree, rootRelative(label, objectID), nil
	}

	pinnedBase, baseFromCommit, err := resolveTree(base)
	if err != nil {
		return "", "", false, fmt.Errorf("resolve diff base %q: %w", base, err)
	}
	if head == base {
		return pinnedBase, pinnedBase, baseFromCommit, nil
	}
	pinnedHead, headFromCommit, err := resolveTree(head)
	if err != nil {
		return "", "", false, fmt.Errorf("resolve diff head %q: %w", head, err)
	}
	return pinnedBase, pinnedHead, baseFromCommit && headFromCommit, nil
}

// budgetSkippedFileWarning marks one changed file that was never analyzed
// because the overall wall-clock budget (AnalyzeOptions.MaxDuration) ran out
// first. It shares the W_ANALYSIS_BUDGET_EXCEEDED code with the dependents
// scan's early-stop warning; FilePath distinguishes the per-file skips.
func budgetSkippedFileWarning(path string, done, total int, budget time.Duration) ProviderWarning {
	detail := fmt.Sprintf("analysis time budget ran out after %d of %d changed files", done, total)
	if budget > 0 {
		detail += fmt.Sprintf(" (budget %s)", budget)
	}
	return ProviderWarning{
		Code:                 "W_ANALYSIS_BUDGET_EXCEEDED",
		Severity:             "warning",
		FilePath:             path,
		EffectOnCompleteness: "file skipped; analysis time budget ran out before this changed file was analyzed",
		Detail:               detail,
	}
}

// diffFileTooLargeWarning builds the warning emitted when one side of a changed
// file is above maxDiffFileBytes. It reuses the provider's E_FILE_TOO_LARGE
// code and severity (see provider_parallel.go, and dependents.go for the same
// reuse) so one code covers "this file was too large to read" everywhere; the
// effect wording is diff-specific, because here the whole delta is dropped
// rather than only the file's symbol parsing.
func diffFileTooLargeWarning(path, detail string) ProviderWarning {
	return ProviderWarning{
		Code:                 "E_FILE_TOO_LARGE",
		Severity:             "warning",
		FilePath:             path,
		EffectOnCompleteness: "file skipped; its content was not read, so its changes are not analyzed",
		Detail:               fmt.Sprintf("%s of %d bytes", detail, maxDiffFileBytes),
	}
}

// diffNonBlobWarning marks a changed tree entry that cannot contain source
// text. Gitlinks are the ordinary case: their object is a commit, and asking
// `git show` for it would render a patch rather than read file content.
func diffNonBlobWarning(path, detail string) ProviderWarning {
	return ProviderWarning{
		Code:                 "W_UNSUPPORTED_FILE",
		Severity:             "info",
		FilePath:             path,
		EffectOnCompleteness: "file skipped; the Git tree entry has no blob content, so its changes are not analyzed",
		Detail:               detail,
	}
}

// diffFileReadWarning keeps an unexpectedly absent side distinct from the
// deliberate size refusal above. ChangedFiles and these reads use the same
// pinned trees, so a present side disappearing is an input/read failure, not
// evidence that the file exceeded the cap.
func diffFileReadWarning(path, detail string) ProviderWarning {
	return ProviderWarning{
		Code:                 "E_FILE_READ",
		Severity:             "error",
		FilePath:             path,
		EffectOnCompleteness: "file skipped; expected Git blob content was unavailable, so its changes are not analyzed",
		Detail:               detail,
	}
}

// diffParseOutcome names what the diff actually did with a file whose parse did
// not fully succeed. It selects the warning's effect wording, which must state
// what happened to THIS file rather than what usually happens to its code.
type diffParseOutcome int

const (
	// diffKept: the parse degraded but the entity diff was still computed from
	// what came back.
	diffKept diffParseOutcome = iota
	// diffEntitiesSkipped: one existing side was truncated to zero entities, so
	// the entity comparison was skipped and only the file's module-scope change
	// is reported (see AnalyzeGitRangeWithOptions).
	diffEntitiesSkipped
	// diffSuppressed: a total failure; the file contributes no delta at all.
	diffSuppressed
)

// parseFailureWarning builds the warning emitted when a changed file fails to
// parse on one side of the diff. It reuses the provider path's machine-readable
// codes (parseStatus.ParseError → PartialFailure, see provider.go), and both
// surfaces warn on any ParseError — but the effect wording is diff-specific:
// the provider always emits its (possibly partial) output, while the diff path
// suppresses the file's delta entirely on a total failure, reports only the
// module-scope change when a side was truncated to zero entities, and keeps a
// possibly-degraded diff on any other partial recovery.
func parseFailureWarning(path string, status ParseStatus, outcome diffParseOutcome) ProviderWarning {
	code := status.Code
	if code == "" {
		code = "E_PARSE_ERROR"
	}
	var effect string
	switch {
	case outcome == diffSuppressed && code == "E_PARSE_TIMEOUT":
		effect = "file diff suppressed; changes omitted because parser time budget was exceeded"
	case outcome == diffSuppressed && status.GrammarGap:
		effect = "file diff suppressed; the file is valid Go (go/parser accepts it), but the bundled tree-sitter Go grammar recovered no declarations from it on one side, so its changes are omitted"
	case outcome == diffSuppressed:
		effect = "file diff suppressed; changes omitted because the file could not be parsed"
	case outcome == diffEntitiesSkipped:
		// The entity sets were never compared, so this file cannot produce
		// phantom entity changes; what it can do is omit real ones.
		effect = "entity comparison skipped; one side's parser walk was truncated before it reached any declaration, so only this file's module-scope change is reported and individual symbol changes are omitted"
	case code == "E_UNSUPPORTED_LANGUAGE":
		effect = "component diff kept, but an unsupported script language limits comparison to facts visible on both sides"
	case code == UnsupportedDialectCode:
		effect = "diff kept, but the file's SQL dialect is not supported yet; it may be incomplete or contain phantom changes"
	case code == "E_PARSE_DEPTH_EXCEEDED":
		// Never suppressed (ParseStatus.Partial), so the "syntax errors" wording
		// below would be wrong on both counts: the file parsed, and what is
		// missing is what the walk declined to reach, not what it misread.
		// compareEntities drops one-sided (removed/added/renamed) results for
		// this outcome, so what is omitted is a real change below the limit,
		// not a phantom one.
		effect = "diff kept, but declarations nested deeper than the parser walk limit were not compared on one side; only changes visible on both sides are reported, so an addition or removal below the limit is omitted"
	case status.GrammarGap:
		effect = "the file is valid Go (go/parser accepts it) that the bundled tree-sitter Go grammar cannot fully parse on one side; diff kept, but changes inside the construct the grammar could not parse may be missing or reported as phantom changes"
	default:
		effect = "file parsed with syntax errors on one side; diff kept but may be incomplete or contain phantom changes"
	}
	return ProviderWarning{
		Code:                 code,
		Severity:             "warning",
		FilePath:             path,
		EffectOnCompleteness: effect,
		Detail:               status.Detail,
	}
}

// fileDelta accumulates a file's resolved changes plus the removed/added
// entities still eligible for cross-file move reconciliation.
type fileDelta struct {
	path      string
	oldPath   string
	status    string
	language  string
	generated bool
	changes   []EntityChange
	removed   []Entity
	added     []Entity
}

// reconcileMoves matches removed entities in one file against added entities in
// another and rewrites unambiguous high-similarity pairs as a single MOVED
// change on the destination file. Ambiguous matches are left as remove/add and
// reported as warnings. Consumed entities are stripped from the deltas.
func reconcileMoves(deltas []*fileDelta) []ProviderWarning {
	type ref struct {
		delta  int
		index  int
		entity Entity
		path   string
	}
	var removed, added []ref
	for di, delta := range deltas {
		for ri, entity := range delta.removed {
			removed = append(removed, ref{delta: di, index: ri, entity: entity, path: delta.path})
		}
		for ai, entity := range delta.added {
			added = append(added, ref{delta: di, index: ai, entity: entity, path: delta.path})
		}
	}

	usedAdded := make([]bool, len(added))
	usedRemoved := make(map[[2]int]bool)
	consumedAdded := make(map[[2]int]bool)
	var warnings []ProviderWarning

	for ri := range removed {
		r := removed[ri]
		bestAi := -1
		bestScore := 0.0
		secondScore := 0.0
		for ai := range added {
			if usedAdded[ai] {
				continue
			}
			a := added[ai]
			if a.path == r.path || a.entity.Kind != r.entity.Kind {
				continue
			}
			score := similarity(r.entity, a.entity)
			if score > bestScore {
				secondScore = bestScore
				bestScore = score
				bestAi = ai
			} else if score > secondScore {
				secondScore = score
			}
		}
		if bestAi < 0 || bestScore < moveThreshold {
			continue
		}
		if secondScore >= moveThreshold && bestScore-secondScore < ambiguityMargin {
			warnings = append(warnings, ProviderWarning{
				Code:                 "W_MOVE_AMBIGUOUS",
				Severity:             "warning",
				FilePath:             r.path,
				EffectOnCompleteness: "symbol move could not be reconciled unambiguously; reported as remove/add",
				Detail:               fmt.Sprintf("%s %s has multiple equally similar destinations", r.entity.Kind, r.entity.Name),
			})
			continue
		}

		a := added[bestAi]
		usedAdded[bestAi] = true
		usedRemoved[[2]int{r.delta, r.index}] = true
		consumedAdded[[2]int{a.delta, a.index}] = true

		change := EntityChange{
			Type:            "moved",
			Kind:            a.entity.Kind,
			Name:            a.entity.Name,
			OldSignature:    r.entity.Signature,
			NewSignature:    a.entity.Signature,
			OldPath:         r.path,
			NewPath:         a.path,
			BeforeStartLine: r.entity.StartLine,
			AfterStartLine:  a.entity.StartLine,
			Similarity:      bestScore,
			Reconciliation:  "MOVED",
		}
		if r.entity.Name != a.entity.Name {
			change.OldName = r.entity.Name
			change.NewName = a.entity.Name
		}
		deltas[a.delta].changes = append(deltas[a.delta].changes, change)
	}

	for di, delta := range deltas {
		if len(usedRemoved) > 0 {
			var keep []Entity
			for ri, entity := range delta.removed {
				if !usedRemoved[[2]int{di, ri}] {
					keep = append(keep, entity)
				}
			}
			delta.removed = keep
		}
		if len(consumedAdded) > 0 {
			var keep []Entity
			for ai, entity := range delta.added {
				if !consumedAdded[[2]int{di, ai}] {
					keep = append(keep, entity)
				}
			}
			delta.added = keep
		}
	}

	return warnings
}

func AnalyzeCheckpoint(ctx context.Context, repo, checkpointID string) (Result, error) {
	return AnalyzeCheckpointWithOptions(ctx, repo, checkpointID, AnalyzeOptions{})
}

// AnalyzeCheckpointWithOptions is AnalyzeCheckpoint with the caller's analysis
// options, such as its ignore and include policy files.
func AnalyzeCheckpointWithOptions(ctx context.Context, repo, checkpointID string, options AnalyzeOptions) (Result, error) {
	if err := EnsureGitMetadataSafeForSubprocess(repo); err != nil {
		return Result{}, err
	}
	head, err := gitutil.FindCommitWithCheckpoint(ctx, repo, checkpointID)
	if err != nil {
		return Result{}, err
	}
	base, err := gitutil.FirstParent(ctx, repo, head)
	if err != nil {
		return Result{}, err
	}
	result, err := AnalyzeGitRangeWithOptions(ctx, repo, base, head, nil, options)
	if err != nil {
		return Result{}, err
	}
	result.Checkpoint = checkpointID
	return result, nil
}

// Compare reports the entity-level changes between two parses of the same file.
// Removed and added entities that are not reconciled within the file (rename)
// are emitted as plain removed/added changes.
func Compare(before, after []Entity) []EntityChange {
	changes, removed, added := compareEntities(before, after, false)
	for _, oldEntity := range removed {
		changes = append(changes, removedChange(oldEntity))
	}
	for _, newEntity := range added {
		changes = append(changes, addedChange(newEntity))
	}
	sortChanges(changes)
	return changes
}

// compareEntities diffs two entity sets from the same file. It returns the
// resolved changes plus the removals and additions still eligible for
// cross-file reconciliation, sorted deterministically.
//
// suppressOneSided drops removed, added, and renamed results — every
// one of which is derived from a key present on only one side — while keeping
// signature_changed/body_changed results, which require the key to be present
// (and extracted) on BOTH sides and so cannot be manufactured by one side's
// walk stopping early. Callers set it when either parsed tree was
// depth-truncated: see AnalyzeGitRangeWithOptions for why a truncated side's
// missing keys are not trustworthy evidence of an actual removal or addition.
func compareEntities(before, after []Entity, suppressOneSided bool) (changes []EntityChange, removed, added []Entity) {
	beforeByKey, afterByKey := keyedEntityMaps(before, after)

	deleted := map[string]Entity{}
	addedByKey := map[string]Entity{}

	for key, oldEntity := range beforeByKey {
		newEntity, ok := afterByKey[key]
		if !ok {
			deleted[key] = oldEntity
			continue
		}
		switch {
		case signatureKey(oldEntity) != signatureKey(newEntity):
			changes = append(changes, EntityChange{
				Type:            "signature_changed",
				Kind:            oldEntity.Kind,
				Name:            oldEntity.Name,
				OldSignature:    oldEntity.Signature,
				NewSignature:    newEntity.Signature,
				BeforeStartLine: oldEntity.StartLine,
				AfterStartLine:  newEntity.StartLine,
			})
		case bodyKey(oldEntity) != bodyKey(newEntity):
			changes = append(changes, EntityChange{
				Type:            "body_changed",
				Kind:            oldEntity.Kind,
				Name:            oldEntity.Name,
				BeforeStartLine: oldEntity.StartLine,
				AfterStartLine:  newEntity.StartLine,
			})
		case oldEntity.changeKeyed && oldEntity.changeDecoration != newEntity.changeDecoration:
			changes = append(changes, EntityChange{
				Type:            "decoration_changed",
				Kind:            oldEntity.Kind,
				Name:            oldEntity.Name,
				BeforeStartLine: oldEntity.StartLine,
				AfterStartLine:  newEntity.StartLine,
			})
		}
	}
	for key, newEntity := range afterByKey {
		if _, ok := beforeByKey[key]; !ok {
			addedByKey[key] = newEntity
		}
	}

	if suppressOneSided {
		return changes, nil, nil
	}

	oldEntities, newEntities := sortedEntities(deleted), sortedEntities(addedByKey)
	if len(oldEntities) == 0 || len(newEntities) == 0 {
		return changes, oldEntities, newEntities
	}

	// Score each pair once, before consuming any candidate. A rename must
	// be the unique best match in both directions in the original sets.
	// Never promote a runner-up after its competitor is taken. Doing so
	// could hide an exact move to another file behind a weaker local match.
	successors := make([]renameChoice, len(oldEntities))
	predecessors := make([]renameChoice, len(newEntities))
	for i, from := range oldEntities {
		for j, to := range newEntities {
			if from.Kind != to.Kind {
				continue
			}
			if score := similarity(from, to); score >= renameThreshold {
				successors[i].consider(j, score)
				predecessors[j].consider(i, score)
			}
		}
	}

	// Report ties here so the cross-file pass cannot turn either endpoint
	// of an ambiguous rename into a move.
	for i, from := range oldEntities {
		best := successors[i]
		switch {
		case best.ambiguous(predecessors):
			changes = append(changes, removedChange(from))
		case best.score == 0 || predecessors[best.index].index != i:
			removed = append(removed, from)
		default:
			to := newEntities[best.index]
			changes = append(changes, EntityChange{
				Type:            "renamed",
				Kind:            from.Kind,
				Name:            to.Name,
				OldName:         from.Name,
				NewName:         to.Name,
				OldSignature:    from.Signature,
				NewSignature:    to.Signature,
				BeforeStartLine: from.StartLine,
				AfterStartLine:  to.StartLine,
				Similarity:      best.score,
				Reconciliation:  "RENAMED",
			})
		}
	}
	for j, to := range newEntities {
		best := predecessors[j]
		switch {
		case best.ambiguous(successors):
			changes = append(changes, addedChange(to))
		case best.score == 0 || successors[best.index].index != j:
			added = append(added, to)
		}
	}
	return changes, removed, added
}

const (
	renameThreshold = 0.92
	moveThreshold   = 0.92
	// ambiguityMargin marks a move as ambiguous when a second candidate scores
	// within this distance of the best one, so we report remove/add and warn
	// rather than guessing.
	ambiguityMargin = 0.05
)

// repoRelativePolicyFiles anchors relative policy file paths at the caller's
// --repo. The policy loader resolves relative paths against the directory it
// is given, which for the diff is Git's command root rather than --repo.
func repoRelativePolicyFiles(repo string, files []string) []string {
	resolved := make([]string, 0, len(files))
	for _, file := range files {
		if !filepath.IsAbs(file) {
			file = filepath.Join(repo, file)
		}
		// --repo may itself be relative; an absolute path keeps the loader from
		// joining its own directory in front of it a second time.
		if absolute, err := filepath.Abs(file); err == nil {
			file = absolute
		}
		resolved = append(resolved, file)
	}
	return resolved
}

// diffIndexPolicy answers, for ONE compared tree, the question the committed-tree
// snapshot asks of its own listing (openSource in provider.go): would the graph
// index this path? It applies the same two filters in the same order — the
// vendored-tree heuristic, then the explicit .graphignore and built-in secret
// matcher — so the diff can neither report an entity for a file no snapshot of
// that tree contains nor omit one a snapshot does contain.
//
// The policy is per-tree rather than per-range because its two halves answer
// differently on the two sides. The matcher is read from the working tree and so
// is common to both, but the vendored-tree rules come from each compared tree's
// own .gitignore files: a project can re-include part of a vendored tree in one
// revision and not the other, which makes an otherwise unremarkable edit an
// entry into, or an exit from, the graph.
type diffIndexPolicy struct {
	ignores     ignoreMatcher
	vendorRules vendorIgnoreRules
	// vendorRulesLoaded distinguishes "this tree really re-includes nothing"
	// from "nobody has needed the rules yet", which is what makes it safe to
	// skip loading them for a range that touches nothing vendorable.
	vendorRulesLoaded bool
	enabled           bool
}

// resolvedForTree returns a copy of p holding this tree's real vendored-tree
// rules, loading them if the changed-file probe skipped them.
//
// That probe licenses one question only: whether any of the paths GIT reported
// could be vendored. The dependents scan asks a different and much larger one —
// it walks the whole head tree — so a `vendor/...` path the project re-included
// can turn up there even when nothing vendorable changed. Reusing the probe's
// policy would then judge that caller by empty rules, drop it, and undercount a
// dependent the graph really holds.
func (p diffIndexPolicy) resolvedForTree(ctx context.Context, repo, tree string) (diffIndexPolicy, error) {
	if !p.enabled || p.vendorRulesLoaded {
		return p, nil
	}
	rules, err := treeVendorIgnoreRules(ctx, repo, tree, p.ignores)
	if err != nil {
		return diffIndexPolicy{}, err
	}
	p.vendorRules = rules
	p.ignores.nested = rules.byDir
	p.vendorRulesLoaded = true
	return p, nil
}

// indexed reports whether the graph would hold records for rel in this tree.
//
// A disabled policy admits everything. That is not a weaker guess, it is the
// only correct answer available: the names it would be asked about are relative
// to some subtree, and neither rule set describes that namespace (see
// resolveDiffTrees).
func (p diffIndexPolicy) indexed(rel string) bool {
	if !p.enabled {
		return true
	}
	rel = filepath.ToSlash(rel)
	// The caller's --ignore-file and --include-file rules can spare a vendored
	// path as well as the committed .gitignore files can, as in openSource.
	if vendoredPath(rel, anyReincludes{p.vendorRules, p.ignores}) {
		return false
	}
	return !p.ignores.Ignored(rel, false)
}

// admitFunc exposes indexed to the dependents scan, or nil when this policy has
// no opinion, which is the scan's own "admit everything" signal.
func (p diffIndexPolicy) admitFunc() func(string) bool {
	if !p.enabled {
		return nil
	}
	return p.indexed
}

// admitChangedFiles rewrites Git's changed-file list into the delta the GRAPH
// saw, which is not always the delta Git saw.
//
// Git reports what happened to a path; this command reports what happened to the
// index. The two diverge whenever a change crosses the boundary between indexed
// and unindexed — a rename into a vendored tree, a rename out of one, or a file
// whose tree re-includes it on one side only. Deciding that from the destination
// path alone gets both crossings wrong: it discards the removals the base side
// still owes a consumer, and it reports a body change against a base file that
// no snapshot contains while never naming the head file's other symbols at all.
//
// So each side is decided independently and the status is rewritten to match:
//
//	base yes, head yes   unchanged
//	base yes, head no    a deletion of the base path; its symbols leave the graph
//	base no,  head yes   an addition of the head path; all of its symbols are new
//	base no,  head no    dropped
//
// Rewriting to "D" and "A" needs no new emission code: both are ordinary
// raw-diff inputs, and the loop above already derives its read plan from
// Status alone. The emitted FileChange.Status is then the graph's truth rather
// than Git's — a rename out of the index IS a deletion of everything the index
// held.
//
// A rewrite restates the status; it does not restate what the entry IS. The
// surviving side's tree entry mode must therefore travel with it, because the
// loop above classifies on mode: a rewritten entry that arrives with an empty
// OldMode/NewMode reads as an ordinary blob, so an added or deleted symlink
// would be parsed as source. Any field that decides how an entry is read has to
// be carried here for the same reason.
//
// A copy (status "C") is the one entry that is never a comparison at all: its
// source still exists, so the destination is purely an addition and must never
// be reported as a deletion of, or a change to, the file it was copied from.
// ChangedFiles asks for --find-renames and not --find-copies, and Git emits "C"
// only under --find-copies-harder, so this is a guard against a future flag
// rather than a path exercised today.
//
// Files are omitted rather than warned about, exactly as the snapshot omits them:
// an exclusion rule is a deliberate choice, not an input the provider failed to
// read.
func admitChangedFiles(changed []gitutil.ChangedFile, base, head diffIndexPolicy) []gitutil.ChangedFile {
	kept := changed[:0]
	for _, file := range changed {
		oldPath := file.OldPath
		if oldPath == "" {
			oldPath = file.Path
		}
		inBase := file.Status != "A" && base.indexed(oldPath)
		inHead := file.Status != "D" && head.indexed(file.Path)
		if file.Status == "C" {
			// A copy's source survives, so it is not part of this delta at all
			// and the destination is simply new to the graph. That makes a copy
			// an addition whenever its destination is indexed and nothing
			// otherwise: never a deletion of a file that still exists, and never
			// a comparison against a source this change did not touch.
			if inHead {
				kept = append(kept, gitutil.ChangedFile{Status: "A", Path: file.Path, NewMode: file.NewMode})
			}
			continue
		}
		switch {
		case inBase && inHead:
			kept = append(kept, file)
		case inBase:
			kept = append(kept, gitutil.ChangedFile{Status: "D", Path: oldPath, OldMode: file.OldMode})
		case inHead:
			kept = append(kept, gitutil.ChangedFile{Status: "A", Path: file.Path, NewMode: file.NewMode})
		}
	}
	return kept
}

// indexPolicyChangeWarnings discloses the one incompleteness a change-based diff
// cannot close by filtering.
//
// A committed exclusion rule decides membership for files it never mentions in a
// commit. Deleting a `!vendor/pkg/**` re-inclusion drops that whole subtree from
// the head snapshot while Git reports only `.gitignore` as changed, so the
// correct delta contains removals for files that appear nowhere in this
// command's input. Synthesizing them would mean comparing the two trees' entire
// corpora and could emit an entry per file in a vendored tree — a different and
// unbounded operation, not a filter over a change list.
//
// What is not acceptable is letting a consumer believe the delta is complete
// when it is not, so the range says so. The check runs on Git's original list,
// before admission, because the policy file may itself be excluded.
func indexPolicyChangeWarnings(changed []gitutil.ChangedFile, policy diffIndexPolicy) []ProviderWarning {
	if !policy.enabled {
		return nil
	}
	var warnings []ProviderWarning
	for _, file := range changed {
		for _, candidate := range [...]string{file.Path, file.OldPath} {
			if candidate == "" || !isIndexPolicyFile(candidate) {
				continue
			}
			warnings = append(warnings, indexPolicyChangedWarning(candidate))
			break
		}
	}
	return warnings
}

// indexPolicyPathspecs names every committed file that can decide index
// membership, anchored at the repository root so a caller's cwd cannot narrow
// them. Git matches a wildcard pathspec at any depth, which is what nested
// .gitignore files need.
var indexPolicyPathspecs = []string{":(top)*.gitignore", ":(top)*" + graphIgnoreFileName}

// isIndexPolicyFile reports whether a path is one of the committed files whose
// contents decide what the graph indexes.
func isIndexPolicyFile(rel string) bool {
	name := path.Base(filepath.ToSlash(rel))
	return name == graphIgnoreFileName || name == ".gitignore"
}

// PathFilterNoMatchCode marks a diff path filter that matched no changed file the graph
// indexes in the range: either no file changed there at all, or every one that did is excluded
// by .graphignore or the vendored-tree rule.
const PathFilterNoMatchCode = "W_PATH_FILTER_NO_MATCH"

// pathFilterNoMatchWarnings reports each path filter that matches no file changed between the
// pinned trees, or only files that admit drops. changed is what Git reported for all of paths
// together, before the index policy. A single filter needs no second query, and neither does a
// literal path that names a changed file or one of its directories. The other filters each cost
// one Git query, so they stop when the budget runs out: a filter left unchecked gets no warning.
func pathFilterNoMatchWarnings(
	ctx context.Context,
	repo, objectRepo, pinnedBase, pinnedHead, base, head string,
	paths []string,
	changed []gitutil.ChangedFile,
	admit func([]gitutil.ChangedFile) []gitutil.ChangedFile,
	overBudget func() bool,
) ([]ProviderWarning, error) {
	// Changed names are relative to objectRepo and filters to repo, so a literal filter can be
	// compared with them only when the two are the same directory.
	literalFrame := sameAbsoluteDirectory(repo, objectRepo)
	var warnings []ProviderWarning
	for _, filter := range paths {
		files := changed
		if len(paths) > 1 && len(changed) != 0 {
			files = nil
			if literalFrame {
				files = changedFilesUnderLiteralPath(changed, filter)
			}
			if len(files) == 0 {
				if overBudget() {
					continue
				}
				var err error
				files, err = gitutil.ChangedFiles(ctx, repo, pinnedBase, pinnedHead, []string{filter})
				if err != nil {
					return nil, err
				}
			}
		}
		switch {
		case len(files) == 0:
			warnings = append(warnings, ProviderWarning{
				Code:                 PathFilterNoMatchCode,
				Severity:             "warning",
				EffectOnCompleteness: "none: the filter contributes nothing to this result; check it for a typo before reading the result as no change",
				Detail:               fmt.Sprintf("path filter %q matched no file changed between %s and %s", filter, base, head),
			})
		case len(admit(files)) == 0:
			warnings = append(warnings, ProviderWarning{
				Code:                 PathFilterNoMatchCode,
				Severity:             "warning",
				EffectOnCompleteness: "none: the graph does not index the files this filter matched, so their changes are not in this result",
				Detail: fmt.Sprintf("path filter %q matched %d file(s) changed between %s and %s, all excluded from the graph by .graphignore or the vendored-tree rule",
					filter, len(files), base, head),
			})
		}
	}
	return warnings, nil
}

// changedFilesUnderLiteralPath returns the changed files that filter names or contains, when
// filter is a plain relative path that Git would match the same way: no pathspec magic, no glob
// character, and already in clean form. Any other filter returns nil, as does a literal one that
// matches nothing, and the caller asks Git.
func changedFilesUnderLiteralPath(changed []gitutil.ChangedFile, filter string) []gitutil.ChangedFile {
	if filter == "" || filter == "." || strings.HasPrefix(filter, ":") || strings.ContainsAny(filter, "*?[\\") ||
		path.IsAbs(filter) || path.Clean(filter) != filter || strings.HasPrefix(filter, "../") || filter == ".." {
		return nil
	}
	under := func(name string) bool {
		return name == filter || strings.HasPrefix(name, filter+"/")
	}
	var files []gitutil.ChangedFile
	for _, file := range changed {
		if under(file.Path) || (file.OldPath != "" && under(file.OldPath)) {
			files = append(files, file)
		}
	}
	return files
}

func sameAbsoluteDirectory(a, b string) bool {
	absA, errA := filepath.Abs(a)
	absB, errB := filepath.Abs(b)
	return errA == nil && errB == nil && absA == absB
}

func indexPolicyChangedWarning(rel string) ProviderWarning {
	return ProviderWarning{
		Code:     "W_INDEX_POLICY_CHANGED",
		Severity: "warning",
		FilePath: rel,
		EffectOnCompleteness: "files that did not change may have entered or left the graph in this range; " +
			"this delta alone is not sufficient to update an index built from a snapshot",
		Detail: "an exclusion policy file changed, and it decides index membership for files it does not name",
	}
}

// newDiffIndexPolicies builds the base-side and head-side policies for one range.
//
// rootRelative gates the whole thing: when the compared trees were not named by
// commit-ish expressions, ChangedFiles' names are relative to some subtree while
// both rule sets are written against repository-root paths, and applying one to
// the other silently omits indexed files. Admitting everything there is exactly
// what this command did before the policy existed.
func newDiffIndexPolicies(
	ctx context.Context,
	repo, baseTree, headTree string,
	rootRelative bool,
	changed []gitutil.ChangedFile,
	overBudget func() bool,
	ignoreFiles, includeFiles []string,
) (diffIndexPolicy, diffIndexPolicy, error) {
	// Nothing has been parsed yet, so a range that is already over budget will
	// return an empty result with its budget warnings whatever the policy says.
	// Listing whole trees to build one would only make the command overshoot the
	// budget it promised the caller.
	//
	// The caller's policy files are read first all the same, so a missing one
	// fails closed on every range, as it does for the snapshot family.
	ignores, err := loadExplicitIgnoreMatcher(repo, ignoreFiles, includeFiles)
	if err != nil {
		return diffIndexPolicy{}, diffIndexPolicy{}, err
	}
	if !rootRelative && len(ignoreFiles)+len(includeFiles) > 0 {
		// Subtree names (HEAD:sub) are in no namespace the policy describes, so
		// it cannot be applied; refusing beats silently ignoring the caller.
		return diffIndexPolicy{}, diffIndexPolicy{}, errors.New("--ignore-file and --include-file apply to repository-root paths; this range compares subtrees, so the policy cannot be applied")
	}
	if !rootRelative || overBudget() {
		return diffIndexPolicy{}, diffIndexPolicy{}, nil
	}
	// ignoreMatcher{} re-includes nothing, which is the correct starting rule set
	// for a range that touches no vendorable path and the exact set the probe
	// below is proved against.
	base := diffIndexPolicy{ignores: ignores, vendorRules: ignoreMatcher{}, enabled: true}
	head := base
	needed, err := changedFilesNeedNestedRules(ctx, repo, baseTree, headTree, changed)
	if err != nil {
		return diffIndexPolicy{}, diffIndexPolicy{}, err
	}
	if !needed {
		return base, head, nil
	}
	baseRules, err := treeVendorIgnoreRules(ctx, repo, baseTree, ignores)
	if err != nil {
		return diffIndexPolicy{}, diffIndexPolicy{}, err
	}
	base.ignores.nested = baseRules.byDir
	base.vendorRules = baseRules
	base.vendorRulesLoaded = true
	if overBudget() {
		// The base listing alone spent what was left. Stop before the second one
		// and let the caller's budget warnings describe the range.
		return diffIndexPolicy{}, diffIndexPolicy{}, nil
	}
	if headTree == baseTree {
		head.ignores.nested = baseRules.byDir
		head.vendorRules = baseRules
		head.vendorRulesLoaded = true
		return base, head, nil
	}
	headRules, err := treeVendorIgnoreRules(ctx, repo, headTree, ignores)
	if err != nil {
		return diffIndexPolicy{}, diffIndexPolicy{}, err
	}
	head.ignores.nested = headRules.byDir
	head.vendorRules = headRules
	head.vendorRulesLoaded = true
	return base, head, nil
}

// Outside vendored trees only ancestor .graphignore files can change a
// path's membership. Probe both sides of a rename with literal pathspecs.
// Fall back to the bounded listing for large ranges instead of issuing
// unbounded batches of git subprocesses.
func changedFilesNeedNestedRules(ctx context.Context, repo, baseTree, headTree string, changed []gitutil.ChangedFile) (bool, error) {
	const maxProbes = 256
	seen := make(map[string]bool)
	var probes []string
	for _, file := range changed {
		for _, name := range []string{file.Path, file.OldPath} {
			if name == "" {
				continue
			}
			rel := filepath.ToSlash(name)
			if vendoredPath(rel, ignoreMatcher{}) {
				return true, nil
			}
			for dir := path.Dir(rel); dir != "." && dir != "/" && !seen[dir]; dir = path.Dir(dir) {
				if len(probes) == maxProbes {
					return true, nil
				}
				seen[dir] = true
				probes = append(probes, path.Join(dir, graphIgnoreFileName))
			}
		}
	}
	if len(probes) == 0 {
		return false, nil
	}
	matches, err := gitutil.TreeContainsPaths(ctx, repo, baseTree, probes)
	if err != nil || len(matches) > 0 || baseTree == headTree {
		return len(matches) > 0, err
	}
	matches, err = gitutil.TreeContainsPaths(ctx, repo, headTree, probes)
	return len(matches) > 0, err
}

// treeVendorIgnoreRules loads one compared tree's nested .gitignore rules the way
// the snapshot loads its own: from that exact tree, through the same bounded
// reader, so the diff and a snapshot of the same revision cannot disagree about
// which vendored trees a project meant to keep.
func treeVendorIgnoreRules(ctx context.Context, repo, tree string, policyBase ignoreMatcher) (*nestedIgnoreRules, error) {
	paths, err := gitutil.ListRegularFiles(ctx, repo, tree)
	if err != nil {
		return nil, err
	}
	return headVendorIgnoreRules(ctx, repo, tree, paths, policyBase)
}

// pathScopeChange builds a synthetic change for a file that Git reported as a
// rename or copy but whose content is byte-identical on both sides, so
// moduleScopeChange found nothing to report. Without it the file is dropped and
// a 100%-similarity rename produces an empty diff — indistinguishable from "no
// change at all". That is wrong for the command's own contract: the file path
// is a component of every compound-v1 symbol ID (see symbolID), so moving a
// file re-identifies every entity in it. The change reuses the module-scope
// entity and the existing "moved" reconciliation shape, which already carries
// OldPath/NewPath, rather than adding a new change type.
// The caller normalizes an empty OldPath to path before calling, so the empty
// check below cannot fire today; it is kept so a second caller passing Git's raw
// OldPath cannot turn "not a rename" into a move with no source.
func pathScopeChange(oldPath, path string) (EntityChange, bool) {
	if oldPath == "" || oldPath == path {
		return EntityChange{}, false
	}
	return EntityChange{
		Type:            "moved",
		Kind:            moduleKind,
		Name:            path,
		OldPath:         oldPath,
		NewPath:         path,
		BeforeStartLine: 1,
		AfterStartLine:  1,
		Similarity:      1,
		Reconciliation:  "MOVED",
	}, true
}

// moduleScopeChange builds a synthetic change for a file whose contents changed
// but where no named symbol changed. Attributing the edit to a module-level
// entity (keyed by the file path) keeps module-scope changes visible in the diff
// rather than emitting a null/empty entry. It returns false when there is no
// observable content change to report (e.g. a pure rename).
func moduleScopeChange(path, before, after string, beforeOK, afterOK bool) (EntityChange, bool) {
	switch {
	case afterOK && !beforeOK:
		return EntityChange{Type: "added", Kind: moduleKind, Name: path, AfterStartLine: 1}, true
	case beforeOK && !afterOK:
		return EntityChange{Type: "removed", Kind: moduleKind, Name: path, BeforeStartLine: 1}, true
	case beforeOK && afterOK && before != after:
		return EntityChange{Type: "body_changed", Kind: moduleKind, Name: path, BeforeStartLine: 1, AfterStartLine: 1}, true
	default:
		return EntityChange{}, false
	}
}

// alignChangeKeys drops the change worker's keys unless every entity on both
// sides has them: a keyed hash never equals an unkeyed signature or body hash.
func alignChangeKeys(before, after []Entity) {
	keyed := true
	for _, side := range [][]Entity{before, after} {
		for _, entity := range side {
			keyed = keyed && entity.changeKeyed
		}
	}
	if keyed {
		return
	}
	for _, side := range [][]Entity{before, after} {
		for i := range side {
			side[i].changeKeyed = false
		}
	}
}

// signatureKey and bodyKey ignore comments and the whitespace between tokens
// when the change worker keyed the entity, and fall back to the parser's
// signature and body hash otherwise.
func signatureKey(entity Entity) string {
	if entity.changeKeyed {
		return entity.changeSignature
	}
	if entity.writtenSignature != "" {
		return entity.Signature + "\x00" + entity.writtenSignature
	}
	return entity.Signature
}

func bodyKey(entity Entity) string {
	if entity.changeKeyed {
		return entity.changeBody
	}
	return entity.BodyHash
}

func removedChange(oldEntity Entity) EntityChange {
	return EntityChange{
		Type:            "removed",
		Kind:            oldEntity.Kind,
		Name:            oldEntity.Name,
		OldSignature:    oldEntity.Signature,
		BeforeStartLine: oldEntity.StartLine,
	}
}

func addedChange(newEntity Entity) EntityChange {
	return EntityChange{
		Type:           "added",
		Kind:           newEntity.Kind,
		Name:           newEntity.Name,
		NewSignature:   newEntity.Signature,
		AfterStartLine: newEntity.StartLine,
	}
}

func sortedEntities(byKey map[string]Entity) []Entity {
	keys := make([]string, 0, len(byKey))
	for k := range byKey {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	out := make([]Entity, 0, len(byKey))
	for _, k := range keys {
		out = append(out, byKey[k])
	}
	return out
}

func sortChanges(changes []EntityChange) {
	sort.Slice(changes, func(i, j int) bool {
		left, right := changes[i], changes[j]
		if leftLine, rightLine := lineForSort(left), lineForSort(right); leftLine != rightLine {
			return leftLine < rightLine
		}
		if left.Kind != right.Kind {
			return left.Kind < right.Kind
		}
		if left.Name != right.Name {
			return left.Name < right.Name
		}
		if left.Type != right.Type {
			return left.Type < right.Type
		}
		if left.OldSignature != right.OldSignature {
			return left.OldSignature < right.OldSignature
		}
		if left.NewSignature != right.NewSignature {
			return left.NewSignature < right.NewSignature
		}
		if left.BeforeStartLine != right.BeforeStartLine {
			return left.BeforeStartLine < right.BeforeStartLine
		}
		if left.AfterStartLine != right.AfterStartLine {
			return left.AfterStartLine < right.AfterStartLine
		}
		if left.OldName != right.OldName {
			return left.OldName < right.OldName
		}
		if left.NewName != right.NewName {
			return left.NewName < right.NewName
		}
		if left.OldPath != right.OldPath {
			return left.OldPath < right.OldPath
		}
		if left.NewPath != right.NewPath {
			return left.NewPath < right.NewPath
		}
		if left.Reconciliation != right.Reconciliation {
			return left.Reconciliation < right.Reconciliation
		}
		if left.Similarity != right.Similarity {
			return left.Similarity < right.Similarity
		}
		return left.DependentsCount < right.DependentsCount
	})
}

// keyedEntityMaps assigns each entity an ephemeral key such that entities that
// should be diffed against each other receive the same key on both sides. The
// keys are private to compareEntities and are never persisted or emitted.
//
// Matching is evidence-first within each Kind:Name group:
//
//  1. Exact-signature entities pair as content multisets: combined body and
//     fingerprint evidence first, then body hash, then fingerprint. Members
//     of an equal-content class are interchangeable, so repeated hashes pair
//     safely up to the count present on both sides. This keeps an inserted
//     exact-signature duplicate from shifting every surviving duplicate.
//
//  2. Remaining exact signatures pair by occurrence before leftovers take
//     unambiguous fingerprint/body anchors across signatures. This prevents
//     copied or swapped bodies from stealing an unchanged signature, while the
//     identity anchors preserve the right survivor when one overload is removed
//     as another changes signature. A final positional fallback still reports
//     an otherwise-unanchored in-place signature edit as signature_changed
//     rather than remove+add (issue #35). Multiple residuals without identity
//     evidence remain inherently ambiguous; their positional pairing is
//     retained as a compatibility heuristic.
//
// Numeric pair keys and side-specific unmatched keys avoid delimiter aliasing
// with source-language names and signatures.
func keyedEntityMaps(before, after []Entity) (map[string]Entity, map[string]Entity) {
	type groupKey struct {
		kind string
		name string
	}
	type entityGroup struct {
		before []int
		after  []int
	}

	groups := map[groupKey]*entityGroup{}
	groupFor := func(entity Entity) *entityGroup {
		key := groupKey{kind: entity.Kind, name: entity.Name}
		group := groups[key]
		if group == nil {
			group = &entityGroup{}
			groups[key] = group
		}
		return group
	}
	for i, entity := range before {
		group := groupFor(entity)
		group.before = append(group.before, i)
	}
	for i, entity := range after {
		group := groupFor(entity)
		group.after = append(group.after, i)
	}

	groupKeys := make([]groupKey, 0, len(groups))
	for key := range groups {
		groupKeys = append(groupKeys, key)
	}
	sort.Slice(groupKeys, func(i, j int) bool {
		if groupKeys[i].kind != groupKeys[j].kind {
			return groupKeys[i].kind < groupKeys[j].kind
		}
		return groupKeys[i].name < groupKeys[j].name
	})

	beforeByKey := make(map[string]Entity, len(before))
	afterByKey := make(map[string]Entity, len(after))
	beforeMatched := make([]bool, len(before))
	afterMatched := make([]bool, len(after))
	pairCount := 0

	pair := func(beforeIndex, afterIndex int) {
		key := fmt.Sprintf("=%09d", pairCount)
		pairCount++
		beforeMatched[beforeIndex] = true
		afterMatched[afterIndex] = true
		beforeByKey[key] = before[beforeIndex]
		afterByKey[key] = after[afterIndex]
	}
	type evidenceKey struct {
		signature   string
		bodyHash    string
		fingerprint string
	}
	matchClass := func(group *entityGroup, keyFor func(Entity) (evidenceKey, bool)) {
		afterBuckets := map[evidenceKey][]int{}
		for _, afterIndex := range group.after {
			if afterMatched[afterIndex] {
				continue
			}
			key, ok := keyFor(after[afterIndex])
			if ok {
				afterBuckets[key] = append(afterBuckets[key], afterIndex)
			}
		}
		afterOffsets := map[evidenceKey]int{}
		for _, beforeIndex := range group.before {
			if beforeMatched[beforeIndex] {
				continue
			}
			key, ok := keyFor(before[beforeIndex])
			if !ok {
				continue
			}
			offset := afterOffsets[key]
			if offset >= len(afterBuckets[key]) {
				continue
			}
			pair(beforeIndex, afterBuckets[key][offset])
			afterOffsets[key]++
		}
	}
	matchUnique := func(group *entityGroup, keyFor func(Entity) (evidenceKey, bool)) {
		beforeCounts := map[evidenceKey]int{}
		afterCounts := map[evidenceKey]int{}
		afterIndexByKey := map[evidenceKey]int{}
		for _, beforeIndex := range group.before {
			if beforeMatched[beforeIndex] {
				continue
			}
			if key, ok := keyFor(before[beforeIndex]); ok {
				beforeCounts[key]++
			}
		}
		for _, afterIndex := range group.after {
			if afterMatched[afterIndex] {
				continue
			}
			if key, ok := keyFor(after[afterIndex]); ok {
				afterCounts[key]++
				afterIndexByKey[key] = afterIndex
			}
		}
		for _, beforeIndex := range group.before {
			if beforeMatched[beforeIndex] {
				continue
			}
			key, ok := keyFor(before[beforeIndex])
			if ok && beforeCounts[key] == 1 && afterCounts[key] == 1 {
				pair(beforeIndex, afterIndexByKey[key])
			}
		}
	}
	matchRemaining := func(group *entityGroup) {
		afterRemaining := make([]int, 0, len(group.after))
		for _, afterIndex := range group.after {
			if !afterMatched[afterIndex] {
				afterRemaining = append(afterRemaining, afterIndex)
			}
		}
		afterOffset := 0
		for _, beforeIndex := range group.before {
			if beforeMatched[beforeIndex] || afterOffset >= len(afterRemaining) {
				continue
			}
			pair(beforeIndex, afterRemaining[afterOffset])
			afterOffset++
		}
	}

	for _, key := range groupKeys {
		group := groups[key]
		matchClass(group, func(entity Entity) (evidenceKey, bool) {
			ok := bodyKey(entity) != "" && entity.Fingerprint != ""
			return evidenceKey{signature: signatureKey(entity), bodyHash: bodyKey(entity), fingerprint: entity.Fingerprint}, ok
		})
		matchClass(group, func(entity Entity) (evidenceKey, bool) {
			return evidenceKey{signature: signatureKey(entity), bodyHash: bodyKey(entity)}, bodyKey(entity) != ""
		})
		matchClass(group, func(entity Entity) (evidenceKey, bool) {
			return evidenceKey{signature: signatureKey(entity), fingerprint: entity.Fingerprint}, entity.Fingerprint != ""
		})
		matchClass(group, func(entity Entity) (evidenceKey, bool) {
			return evidenceKey{signature: signatureKey(entity)}, true
		})
		matchUnique(group, func(entity Entity) (evidenceKey, bool) {
			ok := bodyKey(entity) != "" && entity.Fingerprint != ""
			return evidenceKey{bodyHash: bodyKey(entity), fingerprint: entity.Fingerprint}, ok
		})
		matchUnique(group, func(entity Entity) (evidenceKey, bool) {
			return evidenceKey{fingerprint: entity.Fingerprint}, entity.Fingerprint != ""
		})
		matchUnique(group, func(entity Entity) (evidenceKey, bool) {
			return evidenceKey{bodyHash: bodyKey(entity)}, bodyKey(entity) != ""
		})
		matchRemaining(group)
	}

	for i, entity := range before {
		if !beforeMatched[i] {
			beforeByKey[fmt.Sprintf("-before:%09d", i)] = entity
		}
	}
	for i, entity := range after {
		if !afterMatched[i] {
			afterByKey[fmt.Sprintf("+after:%09d", i)] = entity
		}
	}
	return beforeByKey, afterByKey
}

func lineForSort(change EntityChange) int {
	if change.AfterStartLine > 0 {
		return change.AfterStartLine
	}
	return change.BeforeStartLine
}

type renameChoice struct {
	index int
	score float64
	tied  bool
}

func (best *renameChoice) consider(index int, score float64) {
	switch {
	case score > best.score:
		*best = renameChoice{index: index, score: score}
	case score == best.score:
		best.tied = true
	}
}

func (best renameChoice) ambiguous(reverse []renameChoice) bool {
	return best.tied || (best.score > 0 && reverse[best.index].tied && reverse[best.index].score == best.score)
}

func similarity(a, b Entity) float64 {
	if a.Fingerprint != "" && a.Fingerprint == b.Fingerprint {
		return 1
	}
	if a.BodyHash != "" && a.BodyHash == b.BodyHash {
		return 0.97
	}
	left, right := a.Signature, b.Signature
	if a.similaritySource != "" {
		left = a.similaritySource
	}
	if b.similaritySource != "" {
		right = b.similaritySource
	}
	return jaccard(left, right)
}

func jaccard(a, b string) float64 {
	left := tokenSet(a)
	right := tokenSet(b)
	if len(left) == 0 && len(right) == 0 {
		return 1
	}
	var intersection int
	for token := range left {
		if right[token] {
			intersection++
		}
	}
	union := len(left) + len(right) - intersection
	if union == 0 {
		return 0
	}
	return math.Round((float64(intersection)/float64(union))*100) / 100
}

func tokenSet(value string) map[string]bool {
	out := map[string]bool{}
	token := ""
	for _, r := range value {
		if (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '_' {
			token += string(r)
			continue
		}
		if token != "" {
			out[token] = true
			token = ""
		}
	}
	if token != "" {
		out[token] = true
	}
	return out
}

// extensionUnsupported reports whether the path carries an extension and that extension has
// no supported parser. Extensionless files return false — they may still route to a parser
// via shebang, which requires reading content.
func (route languageRouter) extensionUnsupported(path string) bool {
	if filepath.Ext(path) == "" {
		return false
	}
	return !route.supports(path)
}
