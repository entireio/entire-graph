package sem

import (
	"context"
	"fmt"
	"runtime"
	"strings"
	"sync"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/physicalcpu"
)

// Check packet boundaries in the raw bytes. Single-byte decoding can
// expand the payload and hide the repeated sync and adaptation flags.
func transportStream(raw string) bool {
	if len(raw) < 3*188 {
		return false
	}
	for i := 0; i+188 <= len(raw); i += 188 {
		if raw[i] != 0x47 || raw[i+3]&0x30 == 0 {
			return false
		}
	}
	return !utf8.ValidString(raw) || strings.IndexFunc(raw, func(b rune) bool { return b < 9 || b > 13 && b < 32 && b != 27 || b == 127 }) >= 0
}

// Keep a text file with localized corruption recoverable. Complete clean
// lines must account for a majority of bytes. An unmarked wide Latin-1
// stream retains its normal encoding policy, without guessing a decoder.
func binarySource(text string) bool {
	control := func(b byte) bool { return b < 9 || (b > 13 && b < 32 && b != 27) || b == 127 }
	nul := strings.IndexByte(text, 0) >= 0
	controls := 0
	for i := 0; i < len(text); i++ {
		b := text[i]
		if control(b) {
			controls++
		}
	}
	if !nul && (controls < 4 || controls <= len(text)/20) {
		return false
	}
	if nul && len(text)%2 == 0 {
		low := 0
		if text[0] == 0 {
			low = 1
		}
		wide, ascii := true, false
		for i := 0; i < len(text); i += 2 {
			b := text[i+low]
			ascii = ascii || b < 128
			if text[i+1-low] != 0 || !(b >= 32 && b < 127 || b >= 9 && b <= 13 || b >= 160) {
				wide = false
				break
			}
		}
		if wide && ascii {
			return false
		}
	}
	half, clean := len(text)/2, 0
	for {
		line, rest, ok := strings.Cut(text, "\n")
		if !ok {
			break
		}
		plain := utf8.ValidString(line)
		for i := 0; plain && i < len(line); i++ {
			b := line[i]
			plain = !control(b)
		}
		if plain {
			clean += len(line) + 1
		}
		text = rest
	}
	return clean <= half
}

// providerFileResult is the ordered handoff between independent file workers
// and the single snapshot reducer. More parse products are added by the
// provider without changing the scheduling contract.
type providerFileResult struct {
	scipBounds            *scipSourceBounds   // nil outside SCIP
	source                string              // only held until transferred to the Rust worker
	searchContent         *string             // held through the ordered reducer of a complete index only
	prepared              *preparedSearchText // worker result until ordered publication
	index                 int
	path                  string
	file                  *FileRecord
	language              string
	symbols               []SymbolRecord
	headers               rollbackHeaders
	precomputedImports    []string
	hasPrecomputedImports bool
	reused                bool
	parsed                bool
	failures              []PartialFailure
	// warnings are per-file diagnostics that are not coverage failures (a Go
	// grammar gap). The reducer replays them in path order like failures.
	warnings []ProviderWarning
}

// Prefer one parser per physical core. Explicit limits can use sibling
// hardware threads, still subject to the process and memory budgets.
func snapshotWorkerCount(requested int) int {
	return chooseWorkers(requested, runtime.GOMAXPROCS(0), runtime.NumCPU(), physicalcpu.Count)
}

func chooseWorkers(requested, procs, logical int, physical func() int) int {
	limit := min(procs, logical)
	if requested <= 0 {
		requested = physical()
	}
	if requested <= 0 {
		return limit
	}
	return min(requested, limit)
}

func defaultProviderWorkerCount() int {
	return boundedProviderWorkerCount(runtime.GOMAXPROCS(0))
}

// Limit the next provider launch, including the Rust companion, when
// headroom is low. Allow two queued inputs per worker plus scratch for
// parsing and native allocations. Never exclude an input to fit a budget.
func providerWorkersForBudget(workers, maxBytes int, growth int64) int {
	if growth <= 0 || maxBytes <= 0 {
		return workers
	}
	return int(min(int64(workers), max(1, growth/int64(maxBytes)/4)))
}

func boundedProviderWorkerCount(maxProcs int) int {
	if maxProcs < 1 {
		return 1
	}
	if maxProcs > 8 {
		return 8
	}
	return maxProcs
}

// processProviderFile is the intentionally narrow per-file seam. It owns the
// content read, classification, and parse, but no shared graph state and no
// emission; a later content-reuse layer can replace the read at this boundary
// without changing the deterministic reducer.
func processProviderFile(
	ctx context.Context,
	sc sourceContext,
	spec profileSpec,
	maxParseBytes int,
	index int,
	path string,
) providerFileResult {
	return readProviderFile(ctx, sc, spec, maxParseBytes, index, path, false)
}

func readProviderFile(ctx context.Context, sc sourceContext, spec profileSpec, maxParseBytes, index int, path string, forRust bool) (result providerFileResult) {
	result = providerFileResult{index: index, path: path}
	// Preserve the inventory even on a panic before the content is available.
	// Never send partially populated symbols or resolver inputs to the reducer.
	file := FileRecord{RecordType: "file", Path: path}
	defer func() {
		if reason := recover(); reason != nil {
			if file.ID == "" {
				file.ID = fileID(sc.key, path)
				if file.Language == "" {
					file.Language = "Unknown"
				}
			}
			result = providerFileResult{index: index, path: path, file: &file, language: file.Language, failures: []PartialFailure{{
				Code: "E_PARSE_ERROR", Severity: "warning", FilePath: path, Language: file.Language,
				EffectScope: EffectScopeFile, EffectOnCompleteness: "file worker failed; semantic facts may be missing",
				Detail: fmt.Sprintf("file worker panicked: %v", reason),
			}}}
		}
	}()
	// The worker context carries both the caller's cancellation and the
	// pipeline's own (a reduce error, or shutdown). Every stop below drops the
	// file whole; the pipeline then returns the context's error, so nothing a
	// cancelled run half-read or half-parsed is ever emitted.
	stop := func() bool { return ctx.Err() != nil }
	if stop() {
		return result
	}
	var routedLanguage languageSpec
	var routedLanguageOK bool
	var routedOversize *oversizeFile
	// Files the path cannot classify can still be scripts. A listed empty
	// file has no shebang, but can still need an unsupported-language
	// diagnostic. Keep it in the listing and skip only the probe.
	// For oversized Git blobs, use the prefix captured while streaming
	// the digest if the bounded prefix reader cannot supply one.
	rust := func() bool { return forRust }
	pathSpec, pathKnown := languageForPathWithEngine(path, rust)
	if nextOracleSource(path, rust) && !sc.emptyFiles[path] {
		if prefix, ok := sc.sourcePrefix(path); ok {
			pathSpec, pathKnown = languageForSource(path, prefix, rust)
		}
	}
	file.Language = pathSpec.language
	if !pathKnown && !sc.emptyFiles[path] {
		if sc.readPrefix != nil {
			if prefix, prefixOK := sc.readPrefix(path, shebangSniffLimit); prefixOK {
				routedLanguage, routedLanguageOK = languageForShebangWithEngine(decodeSourcePrefix(prefix), forRust)
			}
		}
		if !routedLanguageOK {
			if over, isOversize := sc.oversizeAt(path); isOversize && over.Prefix != "" {
				routedLanguage, routedLanguageOK = languageForShebangWithEngine(decodeSourcePrefix(over.Prefix), forRust)
				if routedLanguageOK {
					routedOversize = &over
				}
			}
		}
		file.Language = routedLanguage.language
	}
	if !pathKnown && !routedLanguageOK {
		if hint := unsupportedLanguageHint(path); hint != "" {
			result.failures = append(result.failures, PartialFailure{
				Code:                 "E_UNSUPPORTED_LANGUAGE",
				Severity:             "warning",
				FilePath:             path,
				EffectOnCompleteness: "file omitted because no parser is available",
				Detail:               hint,
			})
		}
		return result
	}

	// Checked BEFORE the read, not by wrapping sc.read in cancellableReader. A
	// refused read is reported below as E_FILE_READ ("file listed but content
	// was unavailable"), which is the signature of a corrupt or vanished
	// source; a cancellation is not that, so it drops the file with no failure
	// record instead.
	//
	// This bounds the number of reads STARTED after cancellation to zero. It
	// does not bound a read already in flight: sc.read is synchronous and takes
	// no context.
	if stop() {
		return providerFileResult{index: index, path: path}
	}
	var content string
	var ok bool
	if routedOversize == nil {
		content, ok = sc.read(path)
	}
	// sc.read is the one synchronous step this function cannot interrupt
	// mid-flight (see the comment above), but once it returns, everything below
	// it -- the oversize branch immediately following, E_FILE_TOO_LARGE,
	// E_MINIFIED -- populates a file record and returns without touching the
	// parser or ctx again. Rechecking here keeps a cancellation that landed
	// during the read from still producing one of those records.
	if stop() {
		return providerFileResult{index: index, path: path}
	}
	if !ok {
		// A refused read is not a failed one: the reader declines files above
		// the byte cap so no single file can set the snapshot's memory ceiling.
		var over oversizeFile
		var isOversize bool
		if routedOversize != nil {
			over, isOversize = *routedOversize, true
		} else {
			over, isOversize = sc.oversizeAt(path)
		}
		// Shared extensions require evidence even when we cannot parse the
		// file. An unavailable prefix is a read failure, not a negative match.
		prefixOK := true
		include := pascalInclude(path, pathSpec.language)
		if isOversize && (include || sharedScriptExtension(path, pathSpec.language)) {
			prefix := over.Prefix
			prefixOK = prefix != ""
			if !prefixOK && sc.readPrefix != nil {
				prefix, prefixOK = sc.readPrefix(path, shebangSniffLimit)
				if stop() {
					return result
				}
				prefixOK = prefixOK && prefix != ""
			}
			if include && prefixOK {
				// The companion classifies .inc even when parsing is skipped.
				result.source = prefix[:min(len(prefix), shebangSniffLimit)]
			} else if prefixOK && !scriptPrefixMatches(path, pathSpec.language, decodeSourcePrefix(prefix), over.Bytes) {
				return result
			}
		}
		if isOversize && prefixOK {
			langSpec, langOK := pathSpec, pathKnown
			if !langOK && routedLanguageOK {
				langSpec, langOK = routedLanguage, true
			} else if !langOK && over.Prefix != "" {
				// The ordinary bounded prefix read is doomed here for the same
				// reason the read above was refused (Git blob reads are
				// all-or-nothing); reuse the prefix already captured while
				// streaming this blob's digest instead of retrying it.
				langSpec, langOK = languageForShebangWithEngine(decodeSourcePrefix(over.Prefix), forRust)
			}
			if !langOK {
				result.failures = append(result.failures, PartialFailure{
					Code:                 "E_UNSUPPORTED_LANGUAGE",
					Severity:             "warning",
					FilePath:             path,
					EffectOnCompleteness: "file omitted because no parser is available",
				})
				return result
			}
			language := langSpec.language
			result.language = language
			result.file = &FileRecord{
				RecordType: "file",
				ID:         fileID(sc.key, path),
				Path:       path,
				Blob:       over.Hash,
				Language:   language,
				Bytes:      int(over.Bytes),
				Lines:      over.Lines,
				// The streamed prefix holds the raw leading bytes, when kept.
				ByteOrderMarked: hasSourceByteOrderMark(over.Prefix),
				Generated:       generatedSourceHeader(decodeSourcePrefix(over.Prefix)),
			}
			result.failures = append(result.failures, PartialFailure{
				Code:                 "E_FILE_TOO_LARGE",
				Severity:             "warning",
				FilePath:             path,
				EffectOnCompleteness: "file record emitted but symbol parsing skipped",
				Detail: fmt.Sprintf(
					"file is %d bytes, above max parser input %d bytes; content was never held in memory",
					over.Bytes, maxParseBytes,
				),
			})
			return result
		}
		result.failures = append(result.failures, PartialFailure{
			Code:     "E_FILE_READ",
			Severity: "error",
			FilePath: path,
			// Preserve shebang routing when the full read fails and there is
			// no file record or filename extension to recover the language.
			Language:             routedLanguage.language,
			EffectOnCompleteness: "file omitted from semantic snapshot",
			Detail:               "file listed but content was unavailable",
		})
		return result
	}

	if sc.searchText != nil {
		// Only a complete index retains a string header beyond this call.
		raw := content
		result.searchContent = &raw
	}
	contentBytes := []byte(content)
	// Routing and skip decisions read the text the parser will see: a UTF-16
	// or Windows-1252 file is decoded (decodeSourceText) for its shebang,
	// `//go:build` header, script classification and line lengths. The file
	// record and the companion keep the bytes on disk.
	view := decodeSourceText(content)
	if stop() {
		return providerFileResult{index: index, path: path}
	}
	langSpec, ok := pathSpec, pathKnown
	if !ok {
		langSpec, ok = languageForShebangWithEngine(view, forRust)
	}
	if !ok {
		result.failures = append(result.failures, PartialFailure{
			Code:                 "E_UNSUPPORTED_LANGUAGE",
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: "file omitted because no parser is available",
		})
		return result
	}
	language := langSpec.language
	if language == "Go" && !goFileMatchesDefaultBuild(path, view) {
		return result
	}
	file = FileRecord{
		RecordType: "file",
		ID:         fileID(sc.key, path),
		Path:       path,
		Blob:       contentHash(contentBytes),
		Language:   language,
		Bytes:      len(contentBytes),
		Lines:      sourceLineCount(content),
		// Only the raw bytes say so: the view above is already decoded.
		ByteOrderMarked: hasSourceByteOrderMark(content),
		Generated:       generatedSourceHeader(view),
	}
	// Test the decoded view before minification, import scans or parser
	// dispatch. Invalid marked input keeps its encoding diagnostic.
	if !file.ByteOrderMarked && (transportStream(content) || binarySource(view)) {
		if pascalInclude(path, language) {
			// The Pascal classifier counts tokens. Whitespace and comments can
			// push the first declaration past any fixed byte prefix.
			result.source = content
		} else if !scriptContentMatches(path, language, view) {
			return providerFileResult{index: index, path: path}
		}
		result.language, result.file = language, &file
		result.failures = []PartialFailure{{
			Code: "E_BINARY", Severity: "warning", FilePath: path, Language: language, EffectScope: EffectScopeFile,
			EffectOnCompleteness: "file record emitted but symbol parsing skipped",
			Detail:               "binary content detected before parsing",
		}}
		return result
	}
	if !forRust && skipFastProfilePerSymbolScan(spec, language) {
		if stop() {
			return providerFileResult{index: index, path: path}
		}
		result.precomputedImports = importsFor(path, content)
		result.hasPrecomputedImports = true
	}
	if maxParseBytes > 0 && len(contentBytes) > maxParseBytes {
		if pascalInclude(path, language) {
			result.source = content[:min(len(content), shebangSniffLimit)]
		} else if !scriptContentMatches(path, language, view) {
			return result
		}
		result.language = language
		result.file = &file
		result.failures = append(result.failures, PartialFailure{
			Code:                 "E_FILE_TOO_LARGE",
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: "file record emitted but symbol parsing skipped",
			Detail:               fmt.Sprintf("file is %d bytes, above max parser input %d bytes", len(contentBytes), maxParseBytes),
		})
		return result
	}
	if stop() {
		return providerFileResult{index: index, path: path}
	}
	if forRust {
		result.source = content
	}
	if spec.scipEOF {
		// Rust measures UTF-8 positions in the decoded source. Native file
		// records keep their on-disk byte and line counts.
		result.scipBounds = &scipSourceBounds{
			bytes: len(view), lines: file.Lines,
			// Unchanged length alone does not prove UTF-8. decodeSourceText
			// also passes through damaged text and undecodable input.
			diskUTF8: !file.ByteOrderMarked && len(content) == len(view) && utf8.ValidString(content),
		}
		if file.ByteOrderMarked {
			result.scipBounds.lines = sourceLineCount(view)
		}
		if len(view) > 0 && view[len(view)-1] != '\n' {
			result.scipBounds.column = int32(len(view) - 1 - strings.LastIndexByte(view, '\n'))
		}
	}
	if looksMinified(view) && !nextBladeStyleOnly(forRust, language, view) {
		// The host checks shared script extensions. The companion checks .inc.
		if forRust && !scriptContentMatches(path, language, view) {
			return providerFileResult{index: index, path: path}
		}
		result.language = language
		result.file = &file
		result.failures = append(result.failures, PartialFailure{
			Code:                 "E_MINIFIED",
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: "file record emitted but symbol parsing skipped",
			Detail:               "file appears minified/bundled (very long lines); not analyzed as source",
		})
		return result
	}

	if sc.overlay != nil && sc.overlay.reuse(&result, file, content) {
		return result
	}
	if forRust {
		result.file, result.language, result.parsed = &file, language, true
		return result
	}
	entities, parsedLanguage, parseStatus := parseWithProfile(ctx, TreeSitterParser{}, spec, langSpec, path, content)
	// The parse and the entity walk both observe ctx, so a cancellation that
	// lands mid-file returns a PARTIAL entity set. Drop the file entirely rather
	// than hand the reducer a file record with a silently short symbol list.
	if stop() {
		return providerFileResult{index: index, path: path}
	}
	if parsedLanguage == "" {
		result.failures = append(result.failures, PartialFailure{
			Code:                 "E_UNSUPPORTED_LANGUAGE",
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: "file omitted because no parser is available",
		})
		return result
	}
	// Partial is included so a status whose output is valid but incomplete is
	// still reported. It reaches completeness as a COUNTED failure: unlike
	// E_FILE_TOO_LARGE/E_MINIFIED, which are in intentionalSkipFailureCodes
	// because the parser never opened the file, a partial result means the graph
	// tried, succeeded in part, and is missing declarations it should have had.
	if parseStatus.GrammarGap {
		// Valid source the bundled grammar could not fully parse: a warning,
		// not a partial failure, so it neither counts against completeness nor
		// claims that this file failed to parse.
		result.warnings = append(result.warnings, goGrammarGapWarning(path, parseStatus))
	} else if parseStatus.ParseError || parseStatus.Partial {
		code := parseStatus.Code
		if code == "" {
			code = "E_PARSE_ERROR"
		}
		effect := "file parsed with syntax errors; semantic facts may be incomplete"
		switch code {
		case "E_UNSUPPORTED_LANGUAGE":
			effect = "component inventory retained, but script declarations and relations are unavailable"
		case "E_PARSE_TIMEOUT":
			effect = "file record emitted but symbol parsing skipped because parser time budget was exceeded"
		case "E_PARSE_DEPTH_EXCEEDED":
			effect = "file record and symbols above the parser depth limit emitted; more deeply nested declarations were not walked, so this file counts against completeness"
		}
		result.failures = append(result.failures, PartialFailure{
			Code:                 code,
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: effect,
			Detail:               parseStatus.Detail,
		})
	}
	file.Language = parsedLanguage
	result.language = parsedLanguage
	result.file = &file
	result.parsed = true
	result.symbols = entitySymbols(sc.key, path, parsedLanguage, entities)
	result.headers.capture(parsedLanguage, path, content, entities, false)
	// syntheticBoundarySymbols visits every already-parsed symbol
	// (route/tool/workflow boundary detection), which grows with a file's
	// symbol count. stop is polled inside its loop, so
	// a cancellation landing mid-scan is caught within one poll stride rather
	// than only after the whole pass finishes. A stop here drops the file whole,
	// like the post-parse check above.
	synthetic, truncated := syntheticBoundarySymbols(sc.key, path, parsedLanguage, content, result.symbols, stop)
	if truncated {
		return providerFileResult{index: index, path: path}
	}
	result.symbols = append(result.symbols, synthetic...)
	return result
}

// workerStop reports why a pipeline worker must abandon the file it is on.
//
// A worker cannot see the reducer's stop decision -- the reducer runs on the
// coordinator, and its error is what unwinds the pipeline -- so it has to ask
// the two things it can see. canceled is non-nil once the pipeline has canceled
// the worker context, which happens on the way out of runIndexedPipeline: no
// result produced from here on is ever reduced, so finishing the file only
// delays the deferred worker join and pushes the run further past its budget.
// budget is true once the wall-clock budget has run out, which is provably
// wasted work rather than a decision: the reducer re-checks the same monotonic
// deadline in file order at a strictly later moment, so it will stop at this
// index whatever this file returns. Neither can move the truncated set, so
// abandoning changes only how much work is thrown away.
//
// overBudget may be nil for a pipeline with no budget.
func workerStop(ctx context.Context, overBudget func() bool) (canceled error, budget bool) {
	if err := ctx.Err(); err != nil {
		return err, false
	}
	if overBudget == nil {
		return nil, false
	}
	return nil, overBudget()
}

// runProviderFilePipeline processes paths concurrently but reduces results in
// the exact input order. The coordinator admits at most twice the worker count
// of results that have not yet been reduced.
//
// stop is polled immediately before every reduction and may be nil, which means
// "the context is the only stop". It exists because reducing is not free: the
// provider's reducer emits one file record plus that file's entire symbol list
// into the caller's sink, and the coordinator's select can pick a ready result
// over a closed Done channel, so without the poll a cancelled run could still
// emit the results already buffered behind the one in flight. Reduction stays
// atomic per file: the check is between results, never inside one.
func runProviderFilePipeline(
	ctx context.Context,
	stop func() error,
	paths []string,
	workers int,
	process func(context.Context, int, string) providerFileResult,
	reduce func(providerFileResult) error,
) error {
	reduceOne := reduce
	if stop != nil {
		reduceOne = func(result providerFileResult) error {
			if err := stop(); err != nil {
				return err
			}
			return reduce(result)
		}
	}
	return runIndexedPipeline(ctx, len(paths), workers,
		func(workerCtx context.Context, index int) providerFileResult {
			return process(workerCtx, index, paths[index])
		},
		func(_ int, result providerFileResult) error { return reduceOne(result) },
	)
}

// runIndexedPipeline processes count items concurrently and reduces the results
// in exact index order, so the work is parallel and the output is not. Both
// parsing and analysis phases run on it; relations use bounded streaming below.
//
// Ordering is the whole contract. reduce sees index 0, then 1, and so on, no
// matter which worker finishes first, so worker timing cannot reach the emitted
// bytes. process must not touch anything reduce touches.
//
// The coordinator admits at most twice the worker count of results that have not
// yet been reduced, which bounds what a slow reducer, or one item far behind its
// neighbours, can leave buffered.
func runIndexedPipeline[T any](
	ctx context.Context,
	count, workers int,
	process func(ctx context.Context, index int) T,
	reduce func(index int, result T) error,
) error {
	if count == 0 {
		return ctx.Err()
	}
	if workers < 1 {
		workers = 1
	}
	if workers > count {
		workers = count
	}

	type indexed struct {
		index  int
		result T
	}

	workerCtx, cancel := context.WithCancel(ctx)
	jobs := make(chan int)
	results := make(chan indexed, workers)
	var workerGroup sync.WaitGroup
	workerGroup.Add(workers)
	for range workers {
		go func() {
			defer workerGroup.Done()
			for {
				select {
				case <-workerCtx.Done():
					return
				case index, ok := <-jobs:
					if !ok {
						return
					}
					out := indexed{index: index, result: process(workerCtx, index)}
					select {
					case results <- out:
					case <-workerCtx.Done():
						return
					}
				}
			}
		}()
	}
	defer func() {
		cancel()
		close(jobs)
		workerGroup.Wait()
	}()

	limit := 2 * workers
	nextSubmit, nextReduce, outstanding := 0, 0, 0
	pending := make(map[int]T, limit)
	for nextReduce < count {
		var submit chan<- int
		job := nextSubmit
		if nextSubmit < count && outstanding < limit {
			submit = jobs
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case submit <- job:
			nextSubmit++
			outstanding++
		case out := <-results:
			pending[out.index] = out.result
			for {
				ordered, ok := pending[nextReduce]
				if !ok {
					break
				}
				if err := reduce(nextReduce, ordered); err != nil {
					return err
				}
				delete(pending, nextReduce)
				nextReduce++
				outstanding--
			}
		}
	}
	return nil
}

// goGrammarGapWarning is the snapshot's diagnostic for a Go file go/parser
// accepts but the bundled tree-sitter grammar recovered from errors. It names no
// remedy because the file needs none.
func goGrammarGapWarning(path string, status ParseStatus) ProviderWarning {
	return ProviderWarning{
		Code:     GoGrammarGapCode,
		Severity: "warning",
		FilePath: path,
		EffectOnCompleteness: "the file is valid Go (go/parser accepts it) that the bundled tree-sitter Go grammar cannot fully parse; " +
			"symbols and relations inside the construct the grammar could not parse may be missing, and the rest of the file " +
			"was extracted from the grammar's recovered tree",
		Detail: status.Detail,
	}
}
