package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/redact"
	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// A CALLS relation records, as evidence, the span of the CALLER'S BODY — not the
// line the call is written on. Reporting that span's first line as the caller's
// location is the single most expensive inaccuracy a relation answer can carry:
// on a long dispatch function it points thousands of lines away from the call,
// and the reader has to go find it. The definition line is still reported, but
// the primary location is now the call itself.
//
// The call line is recovered from the source rather than from the parser, so
// this stays entirely inside the relation-output layer: the caller's body span
// is known, the call expression's text is known (evidence detail), and the file
// comes from the same source view as the graph.

const (
	// callContextGuardLimit caps how many enclosing block headers are quoted.
	// Six covers the deepest real dispatch nesting seen in practice while
	// keeping the block far cheaper than the caller's body.
	callContextGuardLimit = 6
	// callContextWindowLines is the size of the verbatim window around a call.
	callContextWindowLines = 10
	// callContextBlocks caps how many callers get a source window. Reporting
	// the LINE is unconditional and costs ~4 bytes; quoting source is not.
	callContextBlocks = 3
	// callContextBudget is the total byte ceiling for all quoted call context in
	// one answer. A window is ~100x cheaper than the caller body it replaces, so
	// this is generous, but it must still be bounded.
	callContextBudget = 2000
	// callContextLineWidth truncates a quoted line. Machine-generated source can
	// carry multi-kilobyte lines that would blow the budget on one entry.
	callContextLineWidth = 160
	// callSiteMaxFileBytes bounds the file read behind call-site resolution.
	callSiteMaxFileBytes = 4 << 20
	// callSiteHeaderLookback is how far above an opening brace the statement
	// that owns it may start (`if cond\n  && other\n{`).
	callSiteHeaderLookback = 6
	// maxAdditionalCallSiteLines bounds how many further call sites of one
	// caller an answer lists by line; the rest are counted.
	maxAdditionalCallSiteLines = 32
)

// additionalSitesLabel is the text annotation for a call site's further sites:
// how many, the lines of those it knows, and how many it cannot list.
func additionalSitesLabel(site *callSite) string {
	label := fmt.Sprintf("+%d more call site%s", site.AdditionalSites, pluralSuffix(site.AdditionalSites))
	if len(site.AdditionalLines) == 0 {
		return label
	}
	lines := make([]string, len(site.AdditionalLines))
	for i, line := range site.AdditionalLines {
		lines[i] = strconv.Itoa(line)
	}
	label += " at line" + pluralSuffix(len(lines)) + " " + strings.Join(lines, ", ")
	if unlisted := site.AdditionalSites - len(site.AdditionalLines); unlisted > 0 {
		label += fmt.Sprintf(" (%d more not listed)", unlisted)
	}
	return label
}

// callSite is the concrete location of a call inside a caller's body.
type callSite struct {
	FilePath string `json:"file_path"`
	Line     int    `json:"line"`
	// AdditionalSites counts further call sites of the same callee in the same
	// caller, so a reader knows one line is not the whole story.
	AdditionalSites int `json:"additional_sites,omitempty"`
	// AdditionalLines are the lines of those further sites, in order, at most
	// maxAdditionalCallSiteLines of them. AdditionalSites can exceed its length
	// when the graph's evidence cap dropped sites whose lines it never kept, or
	// when the list is capped; additionalSitesLabel states the difference.
	AdditionalLines []int `json:"additional_lines,omitempty"`
	// Guards are the enclosing block headers in force at the call, outermost
	// first: the `if let` / `match` / `else if` chain a patch has to stay
	// correct under. Verbatim source lines, never a synthesized claim.
	Guards []sourceLine `json:"guards,omitempty"`
	// GuardsOmitted counts enclosing block headers dropped by the guard cap, so
	// a truncated chain is never presented as the whole chain.
	GuardsOmitted int `json:"outer_guards_omitted,omitempty"`
	// Window is the verbatim source around the call. Excluded from JSON: a JSON
	// consumer has the line number and the file.
	Window      []sourceLine `json:"-"`
	WindowStart int          `json:"-"`
	WindowEnd   int          `json:"-"`
}

// sourceLine is one numbered, verbatim line of source.
type sourceLine struct {
	Line int    `json:"line"`
	Text string `json:"text"`
}

// lineReader returns a repo-relative file's lines. Missing/unreadable/binary
// files report false; callers degrade to the definition line. The lines are
// quoted, so credential values and prompt-steering characters in them are
// already rewritten (redactSourceLines).
type lineReader func(relPath string) ([]string, bool)

// openSnapshotLineReader returns one memoized source reader whose provenance
// matches snapshot. A committed snapshot must never be annotated with dirty
// working-tree source, so --head reads through one command-lifetime git
// cat-file process bound to the snapshot's commit. Worktree snapshots, and the
// provider's no-HEAD fallback, keep the contained on-disk reader.
func openSnapshotLineReader(
	ctx context.Context,
	snapshot sem.ProviderSnapshot,
	worktree bool,
) (lineReader, func() error, error) {
	return openSnapshotLineReaderWith(ctx, snapshot, worktree, callSiteMaxFileBytes, (*quotedRewrites)(nil).rewrite)
}

// openSnapshotLineReaderWith is openSnapshotLineReader with the rewrite its
// lines get before they are cached: redactSourceLines for quoted source, or
// none for a caller that applies it itself with more context.
func openSnapshotLineReaderWith(
	ctx context.Context,
	snapshot sem.ProviderSnapshot,
	worktree bool,
	maxBytes int64,
	rewrite func(path string, lines []string) []string,
) (lineReader, func() error, error) {
	read, closeSource, err := openParentLineReader(ctx, snapshot, worktree, maxBytes, rewrite)
	if err != nil || !sem.HasCheckouts(ctx) {
		return read, closeSource, err
	}
	cache := map[string][]string{}
	return func(path string) ([]string, bool) {
		if lines, found := cache[path]; found {
			return lines, lines != nil
		}
		text, ok, handled := sem.ReadCheckoutFile(ctx, snapshot.Header.RepoRoot, path, maxBytes)
		if !handled {
			return read(path)
		}
		if !ok {
			return nil, false
		}
		lines, ok := sourceLines([]byte(text))
		if ok {
			lines = rewrite(path, lines)
		}
		cache[path] = lines
		return lines, ok
	}, closeSource, nil
}

func openParentLineReader(ctx context.Context, snapshot sem.ProviderSnapshot, worktree bool, maxBytes int64, rewrite func(path string, lines []string) []string) (lineReader, func() error, error) {
	if worktree || snapshot.Header.Commit == "" {
		return newRepoLineReaderWith(snapshot.Header.RepoRoot, maxBytes, rewrite), nil, nil
	}
	if err := sem.EnsureGitMetadataSafeForSubprocess(snapshot.Header.RepoRoot); err != nil {
		return nil, nil, err
	}

	treePathPrefix, err := gitutil.RepoPrefix(ctx, snapshot.Header.RepoRoot)
	if err != nil {
		return nil, nil, err
	}
	batch, err := gitutil.NewBatchFileReader(ctx, snapshot.Header.RepoRoot, snapshot.Header.Commit)
	if err != nil {
		return nil, nil, err
	}
	batch.SetMaxBytes(maxBytes)
	// Source quoting never looks at an oversized blob's digest, so it must not pay
	// for one. Without this the ceiling bounds only what is HELD: the blob is
	// still transferred and hashed in full before ReadFile reports it
	// unavailable, so `def`, `neighbors` or `impact --head` on a tree carrying a
	// generated multi-gigabyte file spends that whole transfer to print nothing.
	batch.SetSkipOversizeBodies(true)
	limited := gitutil.NewLimitedFileReader(ctx, snapshot.Header.RepoRoot, snapshot.Header.Commit, maxBytes)

	cache := map[string][]string{}
	read := func(relPath string) ([]string, bool) {
		if relPath == "" || snapshot.Header.RepoRoot == "" {
			return nil, false
		}
		if lines, ok := cache[relPath]; ok {
			return lines, lines != nil
		}

		var content string
		var ok bool
		var readErr error
		if !batch.IsPathSafe(relPath) {
			// The batch protocol is line based, so a newline-bearing Git path
			// needs the shared exact-object bounded reader. It still reads the
			// same commit; failure never falls back to the dirty working tree. The
			// ceiling is
			// passed DOWN rather than applied to the returned string: the sibling
			// readers refuse an oversized blob before materializing it, and a path
			// that reaches here can come from an ingested snapshot record, so this
			// one must not be the exception that allocates first and checks after.
			// One reader shares its component cache and process allowance across
			// all source records handled by this command.
			result, err := limited.ReadFile(treePathPrefix + relPath)
			readErr = err
			content = result.Content
			ok = result.Status == gitutil.LimitedFileContent
		} else {
			content, ok, readErr = batch.ReadFile(relPath)
		}
		if readErr != nil || !ok {
			cache[relPath] = nil
			return nil, false
		}
		lines, ok := sourceLines([]byte(content))
		if ok {
			// Redaction runs on the decoded text (UTF-16, Windows-1252, …).
			lines = rewrite(relPath, lines)
		}
		cache[relPath] = lines
		return lines, ok
	}
	closeReaders := func() error {
		return errors.Join(batch.Close(), limited.Close())
	}
	return read, closeReaders, nil
}

// openSnapshotLineReaderOrDegrade opens the provenance-correct reader and, when
// that cannot be done, reports no source instead of failing the command.
//
// Quoted source is enrichment, not the answer. Every other read failure in this
// file — missing file, binary, oversized, path outside the root — already
// degrades to the definition line, and a `--head` answer without source windows
// still answers the graph question. Only the opening of the git child process
// was fatal, so an fd exhaustion or a fork failure turned a complete relation
// answer into no output at all. The failure is reported on stderr, which never
// reaches an agent's payload.
func openSnapshotLineReaderOrDegrade(
	ctx context.Context,
	snapshot sem.ProviderSnapshot,
	worktree bool,
	warn io.Writer,
	rewrites *quotedRewrites,
) (lineReader, func() error) {
	if sourceReaderOpenHook != nil {
		sourceReaderOpenHook()
	}
	read, closeSource, err := openSnapshotLineReaderWith(ctx, snapshot, worktree, callSiteMaxFileBytes, rewrites.rewrite)
	if err != nil {
		if warn != nil {
			warnf(warn, "committed source unavailable (%v); reporting locations without source", err)
		}
		return noSourceLineReader, nil
	}
	return read, closeSource
}

// sourceReaderOpenHook runs immediately before the source reader is opened. It is
// deliberately unexported and nil in production: opening the reader spawns a
// `git cat-file` child, and the only way to assert WHICH latency field that
// spawn is charged to is to make it take a known amount of time.
var sourceReaderOpenHook func()

// noSourceLineReader reports no source for every path, so that a degraded reader
// is indistinguishable from a file that could not be quoted.
func noSourceLineReader(string) ([]string, bool) { return nil, false }

// newRepoLineReader reads files under repoRoot, memoizing per path so several
// call sites in one file cost one read. It refuses oversized and NUL-bearing
// files: neither can usefully be quoted.
//
// repoRoot is a boundary, not a prefix. Reads go through os.Root, so a relPath
// containing `..`, an absolute path, or a component that is a symlink pointing
// outside the tree cannot resolve to a file the caller did not mean to expose.
// filepath.Join alone gave none of that: it happily normalizes `../secret` into
// a path above the root, and os.Lstat only guarded the FINAL component, so an
// intermediate symlink was followed by the subsequent read.
//
// Nothing reaches this with an untrusted relPath today — callers pass paths
// from a snapshot this process built, and both snapshot sources omit
// symlinks. That is a property of today's callers, held by nothing: the
// signature takes any string, and this package already ships a verb that
// ingests externally supplied snapshot records. Making the boundary structural
// costs one syscall per distinct file and removes the question.
func newRepoLineReader(repoRoot string) lineReader {
	return newRepoLineReaderWith(repoRoot, callSiteMaxFileBytes, (*quotedRewrites)(nil).rewrite)
}

func newRepoLineReaderWith(repoRoot string, maxBytes int64, rewrite func(path string, lines []string) []string) lineReader {
	cache := map[string][]string{}
	return func(relPath string) ([]string, bool) {
		if relPath == "" || repoRoot == "" {
			return nil, false
		}
		if lines, ok := cache[relPath]; ok {
			return lines, lines != nil
		}
		lines, ok := readRepoFileLines(repoRoot, relPath, maxBytes)
		if !ok {
			cache[relPath] = nil
			return nil, false
		}
		lines = rewrite(relPath, lines)
		cache[relPath] = lines
		return lines, true
	}
}

// readRepoFileLines performs one contained read. It is separate from the memo so
// the containment can be tested without reasoning about cache state.
func readRepoFileLines(repoRoot, relPath string, maxBytes int64) ([]string, bool) {
	root, err := os.OpenRoot(repoRoot)
	if err != nil {
		return nil, false
	}
	defer root.Close()

	// Lstat before Open keeps the previous refusal of a symlinked final component,
	// so containment is the only behavior this function changes. Root.Lstat does
	// not traverse the link, and Root.Open would not leave the root anyway.
	name := filepath.FromSlash(relPath)
	info, err := root.Lstat(name)
	if err != nil || !info.Mode().IsRegular() || info.Size() > maxBytes {
		return nil, false
	}
	file, err := root.Open(name)
	if err != nil {
		return nil, false
	}
	defer file.Close()

	// Bound the read by the same ceiling rather than trusting the stat: the file
	// can grow between the two calls.
	content, err := io.ReadAll(io.LimitReader(file, maxBytes+1))
	if err != nil || int64(len(content)) > maxBytes {
		return nil, false
	}
	return sourceLines(content)
}

// sourceLines decodes a file the way the parser did (sem.DecodeSource), so a
// quoted UTF-16 or Windows-1252 body reads as its symbols do. Text that cannot
// be decoded is quoted as it is, as the parser read it; a file holding NUL
// bytes either way is binary: no lines.
func sourceLines(content []byte) ([]string, bool) {
	text, err := sem.DecodeSource(content)
	if err != nil {
		text = content
	}
	if bytes.IndexByte(text, 0) >= 0 {
		return nil, false
	}
	return strings.Split(strings.ReplaceAll(string(text), "\r\n", "\n"), "\n"), true
}

// Templates and Go route registrations record the exact opening line.
// The target name may never appear there, for example when a registration
// uses a local handler alias. Prefer an ordinary call when both are present.
func exactCallSite(evidence []sem.Evidence, dropped int) *callSite {
	var site *callSite
	for _, item := range evidence {
		if item.StartLine <= 0 {
			continue
		}
		switch item.Kind {
		case "call_site":
			return nil
		case "render_site", "template_call", "go_route_handler_call":
			if site == nil {
				// Sites beyond the evidence cap still contribute to the total.
				site = &callSite{FilePath: item.FilePath, Line: item.StartLine, AdditionalSites: dropped}
			} else {
				site.AdditionalSites++
				if item.FilePath == site.FilePath && len(site.AdditionalLines) < maxAdditionalCallSiteLines {
					site.AdditionalLines = append(site.AdditionalLines, item.StartLine)
				}
			}
		}
	}
	return site
}

// callEvidenceSpan extracts the caller body and written call text when
// an ordinary call needs source recovery.
func callEvidenceSpan(evidence []sem.Evidence) (filePath string, start, end int, token string, ok bool) {
	for _, item := range evidence {
		if item.Kind != "call_site" || item.StartLine <= 0 {
			continue
		}
		return item.FilePath, item.StartLine, item.EndLine, item.Detail, true
	}
	return "", 0, 0, "", false
}

// callTokenFromDetail reduces a written call expression to the identifier that
// appears immediately before the argument list: `diagnostic.try_set_fix` ->
// `try_set_fix`, `pyflakes::rules::foo` -> `foo`, `Foo<T>::bar()` -> `bar`.
func callTokenFromDetail(detail, fallback string) string {
	token := strings.TrimSpace(detail)
	if index := strings.IndexByte(token, '('); index >= 0 {
		token = token[:index]
	}
	token = stripGenericArguments(token)
	for _, separator := range []string{"::", "->", ".", ":", "\\", "$"} {
		if index := strings.LastIndex(token, separator); index >= 0 {
			token = token[index+len(separator):]
		}
	}
	token = strings.TrimSpace(token)
	if !isIdentifierText(token) {
		token = strings.TrimSpace(fallback)
	}
	if !isIdentifierText(token) {
		return ""
	}
	return token
}

// stripGenericArguments removes balanced `<...>` groups so a generic receiver or
// turbofish (`Foo<T>::bar`, `convert::<u32>`) does not hide the called name.
func stripGenericArguments(text string) string {
	var builder strings.Builder
	depth := 0
	for index := 0; index < len(text); index++ {
		switch text[index] {
		case '<':
			depth++
		case '>':
			// A `>` outside a generic group is program text — the arrow in
			// `obj->method` must survive so the separator split still works.
			if depth > 0 {
				depth--
			} else {
				builder.WriteByte(text[index])
			}
		default:
			if depth == 0 {
				builder.WriteByte(text[index])
			}
		}
	}
	return builder.String()
}

func isIdentifierText(text string) bool {
	if text == "" {
		return false
	}
	for index := 0; index < len(text); index++ {
		if !isIdentifierByte(text[index]) {
			return false
		}
	}
	return !(text[0] >= '0' && text[0] <= '9')
}

func isIdentifierByte(character byte) bool {
	return character == '_' ||
		(character >= 'a' && character <= 'z') ||
		(character >= 'A' && character <= 'Z') ||
		(character >= '0' && character <= '9')
}

// resolveCallSite locates the call to token inside [spanStart, spanEnd] of
// relPath and builds the guard chain and window around it. It reports ok=false
// when the file cannot be read or the token does not occur in the span, in
// which case the caller keeps the definition line and says so.
func resolveCallSite(read lineReader, relPath, token string, spanStart, spanEnd int) (callSite, bool) {
	if read == nil || relPath == "" || token == "" || spanStart <= 0 {
		return callSite{}, false
	}
	lines, ok := read(relPath)
	if !ok || len(lines) == 0 {
		return callSite{}, false
	}
	if spanEnd <= 0 || spanEnd > len(lines) {
		spanEnd = len(lines)
	}
	if spanStart > len(lines) {
		return callSite{}, false
	}
	masked := maskedSourceLines(lines, maskingRules(relPath))
	hits := callTokenLines(masked, token, spanStart, spanEnd)
	if len(hits) > 1 && strings.EqualFold(filepath.Ext(relPath), ".swift") {
		// The evidence has line numbers only. When two function headers
		// share a line, the mask can hide the caller itself.
		maskNestedSwiftFunctions(masked[spanStart-1 : spanEnd])
		if own := callTokenLines(masked, token, spanStart, spanEnd); len(own) > 0 {
			hits = own
		}
	}
	if len(hits) == 0 {
		return callSite{}, false
	}
	site := callSite{
		FilePath:        relPath,
		Line:            hits[0],
		AdditionalSites: len(hits) - 1,
	}
	if more := hits[1:]; len(more) > 0 {
		site.AdditionalLines = append([]int(nil), more[:min(len(more), maxAdditionalCallSiteLines)]...)
	}
	site.Guards, site.GuardsOmitted = enclosingGuardLines(masked, lines, spanStart, hits[0], bracedLanguage(relPath))
	site.Window, site.WindowStart, site.WindowEnd = callWindow(lines, spanStart, spanEnd, hits[0])
	return site, true
}

var swiftCallableKeyword = regexp.MustCompile(`\b(?:func|init|deinit|subscript)\b`)

// Swift call evidence covers the caller's whole line range. Exclude nested
// declarations from the source search, but keep calls in anonymous closures.
// Strings and comments are already blank. Keep code after a closing brace.
func maskNestedSwiftFunctions(lines []string) {
	depth, nested, params := 0, 0, 0
	for i, line := range lines {
		decls := swiftCallableKeyword.FindAllStringIndex(line, -1)
		// A type and its first method can start on the same line.
		if i == 0 && len(decls) > 0 {
			decls = decls[1:]
		}
		out := []byte(line)
		for col := 0; col < len(line); col++ {
			if len(decls) > 0 && decls[0][0] == col {
				// A qualified reference such as Local.init() is a call.
				if nested == 0 && depth > 0 && !strings.HasSuffix(strings.TrimRight(line[:col], " \t"), ".") {
					nested = depth + 1
				}
				decls = decls[1:]
			}
			if nested != 0 {
				out[col] = ' '
				// A default argument can contain a closure before the body.
				if depth < nested {
					switch line[col] {
					case '(':
						params++
					case ')':
						params--
					}
					if params > 0 {
						continue
					}
				}
			}
			switch line[col] {
			case '{':
				depth++
			case '}':
				if depth == nested {
					nested = 0
				}
				depth--
			}
		}
		lines[i] = string(out)
	}
}

// callTokenLines reports the lines in [start, end] where token is called.
//
// Two passes, most specific first: an identifier occurrence followed by a call
// opener (`(`, a turbofish `::<`, or a macro `!`) is a call; if the language or
// the formatting hides that, a bare whole-identifier occurrence is still the
// place the name is written, which is what the reader asked for. Comments and
// string literals are masked out before either pass, so a mention in prose or
// in a message template can never be reported as a call.
func callTokenLines(masked []string, token string, start, end int) []int {
	strict := []int{}
	loose := []int{}
	for line := start; line <= end && line <= len(masked); line++ {
		text := masked[line-1]
		for _, column := range identifierColumns(text, token) {
			rest := strings.TrimLeft(text[column+len(token):], " \t")
			switch {
			case strings.HasPrefix(rest, "("), strings.HasPrefix(rest, "::<"),
				strings.HasPrefix(rest, "!"):
				strict = append(strict, line)
			default:
				loose = append(loose, line)
			}
			break
		}
	}
	if len(strict) > 0 {
		return strict
	}
	return loose
}

// identifierColumns returns the byte offsets where token occurs as a complete
// identifier (not as a substring of a longer name).
func identifierColumns(text, token string) []int {
	columns := []int{}
	for offset := 0; ; {
		index := strings.Index(text[offset:], token)
		if index < 0 {
			return columns
		}
		at := offset + index
		before := byte(' ')
		if at > 0 {
			before = text[at-1]
		}
		after := byte(' ')
		if at+len(token) < len(text) {
			after = text[at+len(token)]
		}
		if !isIdentifierByte(before) && !isIdentifierByte(after) {
			columns = append(columns, at)
		}
		offset = at + len(token)
	}
}

// enclosingGuardLines returns the block headers whose bodies contain callLine —
// the conditions in force at that call — outermost first, verbatim from source.
//
// It never synthesizes a claim about what those conditions imply: an invariant
// derived from a brace scan would be a guess, and a wrong invariant is worse
// than none. The lines themselves are the evidence.
func enclosingGuardLines(masked, raw []string, spanStart, callLine int, braced bool) ([]sourceLine, int) {
	var headers []int
	if braced {
		headers = bracedEnclosingHeaders(masked, spanStart, callLine)
	} else {
		headers = indentedEnclosingHeaders(masked, spanStart, callLine)
	}
	guards := make([]sourceLine, 0, len(headers))
	for _, line := range headers {
		if line <= 0 || line > len(raw) {
			continue
		}
		guards = append(guards, sourceLine{Line: line, Text: raw[line-1]})
	}
	if len(guards) <= callContextGuardLimit {
		return guards, 0
	}
	// Over the cap, keep the INNERMOST guards. The outer ones are usually the
	// function's dispatch skeleton (`match expr {`), while the inner ones carry
	// the pattern bindings and conditions a patch actually has to hold under.
	return guards[len(guards)-callContextGuardLimit:],
		outerGuardsOmitted(len(guards), callContextGuardLimit)
}

// outerGuardsOmitted reports how many enclosing block headers the guard cap
// dropped, so the chain is never silently presented as complete.
func outerGuardsOmitted(found, kept int) int {
	if found <= kept {
		return 0
	}
	return found - kept
}

// bracedEnclosingHeaders finds, for a brace-delimited language, the header line
// of every block still open at callLine, then keeps the ones that are guards.
func bracedEnclosingHeaders(masked []string, spanStart, callLine int) []int {
	stack := []int{}
	for line := spanStart; line <= callLine && line <= len(masked); line++ {
		for _, character := range []byte(masked[line-1]) {
			switch character {
			case '{':
				stack = append(stack, line)
			case '}':
				if len(stack) > 0 {
					stack = stack[:len(stack)-1]
				}
			}
		}
	}
	headers := []int{}
	seen := map[int]bool{}
	for _, opener := range stack {
		header := bracedBlockHeader(masked, spanStart, opener)
		if header == 0 || seen[header] {
			continue
		}
		seen[header] = true
		headers = append(headers, header)
	}
	sort.Ints(headers)
	return headers
}

// bracedBlockHeader resolves the source line that OWNS the brace opened on
// openerLine and reports it only when it is a guard. A brace frequently sits on
// its own line, or after a wrapped condition, so the statement start is looked
// for a bounded distance above.
func bracedBlockHeader(masked []string, spanStart, openerLine int) int {
	for line := openerLine; line >= spanStart && line > openerLine-callSiteHeaderLookback; line-- {
		text := strings.TrimSpace(masked[line-1])
		if text == "" {
			return 0
		}
		if isGuardHeader(text) {
			return line
		}
		if line < openerLine && strings.HasSuffix(text, ";") {
			return 0
		}
	}
	return 0
}

// indentedEnclosingHeaders is the same question for an indentation-delimited
// language: walking up from the call, every line indented strictly less than
// the last accepted one opens a block that contains the call.
func indentedEnclosingHeaders(masked []string, spanStart, callLine int) []int {
	headers := []int{}
	inner := lineIndent(masked, callLine)
	for line := callLine - 1; line >= spanStart; line-- {
		text := strings.TrimSpace(masked[line-1])
		if text == "" {
			continue
		}
		indent := lineIndent(masked, line)
		if indent >= inner {
			continue
		}
		inner = indent
		if isGuardHeader(text) {
			headers = append(headers, line)
		}
		if indent == 0 {
			break
		}
	}
	sort.Ints(headers)
	return headers
}

func lineIndent(masked []string, line int) int {
	if line <= 0 || line > len(masked) {
		return 0
	}
	text := masked[line-1]
	indent := 0
	for index := 0; index < len(text); index++ {
		switch text[index] {
		case ' ':
			indent++
		case '\t':
			indent += 4
		default:
			return indent
		}
	}
	return indent
}

// guardKeywords are the block openers that constrain whether a call runs, or
// what its inputs are, across the brace and indentation language families.
// Definition openers (fn/def/func/class) are deliberately absent: they are the
// container, not a condition.
var guardKeywords = []string{
	"if", "else", "elif", "elsif", "unless", "match", "switch", "case", "when",
	"while", "until", "for", "foreach", "loop", "try", "catch", "except",
	"rescue", "with", "guard", "select",
}

// isGuardHeader reports whether a masked, trimmed line opens a conditional or
// iterative block. A leading `}` is stripped first so `} else if x {` counts,
// and a trailing `=> {` is accepted for pattern-match arms, which bind the
// values the call then uses.
func isGuardHeader(text string) bool {
	text = strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(text), "}"))
	if text == "" {
		return false
	}
	if strings.HasSuffix(text, "=>") || strings.HasSuffix(text, "=> {") {
		return true
	}
	for _, keyword := range guardKeywords {
		if !strings.HasPrefix(text, keyword) {
			continue
		}
		rest := text[len(keyword):]
		if rest == "" || !isIdentifierByte(rest[0]) {
			return true
		}
	}
	return false
}

// callWindow is the verbatim source around a call, clamped to the caller's body
// so a window never spills into an unrelated function.
func callWindow(raw []string, spanStart, spanEnd, callLine int) ([]sourceLine, int, int) {
	const lead = 2
	start := callLine - lead
	if start < spanStart {
		start = spanStart
	}
	if start < 1 {
		start = 1
	}
	end := start + callContextWindowLines - 1
	if end > spanEnd {
		end = spanEnd
	}
	if end > len(raw) {
		end = len(raw)
	}
	window := make([]sourceLine, 0, end-start+1)
	for line := start; line <= end; line++ {
		window = append(window, sourceLine{Line: line, Text: raw[line-1]})
	}
	return window, start, end
}

// maskedSourceLines replaces comment and string-literal content with spaces,
// preserving every line and column. Brace counting, guard detection and call
// matching all run on the masked text, so a `{` in a doc comment cannot open a
// block and a callee named in a log message cannot look like a call.
func maskedSourceLines(lines []string, rules sourceMaskingRules) []string {
	masked := make([]string, len(lines))
	inBlockComment := false
	inTripleQuote := byte(0)
	for index, line := range lines {
		out := []byte(line)
		column := 0
		for column < len(out) {
			character := out[column]
			switch {
			case inBlockComment:
				if character == '*' && column+1 < len(out) && out[column+1] == '/' {
					out[column], out[column+1] = ' ', ' '
					column += 2
					inBlockComment = false
					continue
				}
				out[column] = ' '
				column++
			case inTripleQuote != 0:
				if tripleQuoteAt(out, column, inTripleQuote) {
					out[column], out[column+1], out[column+2] = ' ', ' ', ' '
					column += 3
					inTripleQuote = 0
					continue
				}
				out[column] = ' '
				column++
			case character == '/' && column+1 < len(out) && out[column+1] == '/':
				blankFrom(out, column)
				column = len(out)
			case character == '/' && column+1 < len(out) && out[column+1] == '*':
				out[column], out[column+1] = ' ', ' '
				column += 2
				inBlockComment = true
			case rules.hashComments && character == '#':
				blankFrom(out, column)
				column = len(out)
			case rules.tripleQuotes && (character == '"' || character == '\'') && tripleQuoteAt(out, column, character):
				out[column], out[column+1], out[column+2] = ' ', ' ', ' '
				inTripleQuote = character
				column += 3
			case character == '"' || character == '\'' || character == '`':
				column = blankStringLiteral(out, column, rules.singleQuoteIsChar)
			default:
				column++
			}
		}
		masked[index] = string(out)
	}
	return masked
}

func tripleQuoteAt(out []byte, column int, quote byte) bool {
	return column+2 < len(out) && out[column] == quote && out[column+1] == quote && out[column+2] == quote
}

func blankFrom(out []byte, from int) {
	for index := from; index < len(out); index++ {
		out[index] = ' '
	}
}

// charLiteralWidth bounds how far a `'` may be from its partner to still be a
// character literal (`'x'`, `'\n'`, `'\u{1F600}'`). Beyond that the quote is
// almost certainly not a literal at all — a Rust or C++ lifetime/label (`&'a
// str`, `'outer: loop`) — and must not blank the rest of the line, which could
// contain the call.
const charLiteralWidth = 12

// blankStringLiteral blanks a single-line string/char literal starting at the
// opening quote and returns the column just past it. An unterminated string
// (a raw or multi-line form this scanner does not model) blanks to end of
// line, which is the conservative direction: masked text can only lose call
// candidates, never invent them.
func blankStringLiteral(out []byte, open int, singleQuoteIsChar bool) int {
	quote := out[open]
	if quote == '\'' && singleQuoteIsChar && !closesWithin(out, open, charLiteralWidth) {
		// A lifetime or loop label, not a literal. Leave the line alone. This
		// only applies where `'` cannot open a string: in Python/JS/PHP a long
		// single-quoted string is exactly what must be masked.
		return open + 1
	}
	out[open] = ' '
	for column := open + 1; column < len(out); column++ {
		if out[column] == '\\' {
			out[column] = ' '
			if column+1 < len(out) {
				out[column+1] = ' '
				column++
			}
			continue
		}
		if out[column] == quote {
			out[column] = ' '
			return column + 1
		}
		out[column] = ' '
	}
	return len(out)
}

// closesWithin reports whether the quote opened at `open` has a matching quote
// within `width` bytes, honouring backslash escapes.
func closesWithin(out []byte, open, width int) bool {
	quote := out[open]
	limit := open + width
	if limit >= len(out) {
		limit = len(out) - 1
	}
	for column := open + 1; column <= limit; column++ {
		if out[column] == '\\' {
			column++
			continue
		}
		if out[column] == quote {
			return true
		}
	}
	return false
}

// sourceMaskingRules are the per-language details of what counts as a comment or
// a string literal, resolved once per file from its extension.
type sourceMaskingRules struct {
	hashComments      bool
	tripleQuotes      bool
	singleQuoteIsChar bool
}

func maskingRules(path string) sourceMaskingRules {
	return sourceMaskingRules{
		hashComments:      hashCommentLanguage(path),
		tripleQuotes:      tripleQuoteLanguage(path),
		singleQuoteIsChar: singleQuoteIsCharLiteral(path),
	}
}

// singleQuoteIsCharLiteral reports whether `'` opens a CHARACTER literal rather
// than a string. Only in those languages can an unpaired `'` be program text (a
// Rust lifetime, a loop label), and only there may the scanner decline to mask it.
func singleQuoteIsCharLiteral(path string) bool {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".rs", ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh", ".go", ".java",
		".cs", ".swift", ".kt", ".kts", ".scala", ".zig", ".m", ".mm", ".dart":
		return true
	default:
		return false
	}
}

// bracedLanguage reports whether a path's language delimits blocks with braces.
// Unknown extensions fall back to indentation scanning, which degrades to
// "fewer guards found" rather than to wrong guards.
func bracedLanguage(path string) bool {
	switch strings.ToLower(filepath.Ext(path)) {
	// Ruby is deliberately absent: its conditionals are `end`-delimited, so a
	// brace scan would find no enclosing block. It falls through to the
	// indentation scanner, which reads well-formatted Ruby correctly.
	case ".rs", ".go", ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hh", ".java",
		".kt", ".kts", ".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".cs", ".swift",
		".php", ".scala", ".dart", ".m", ".mm", ".zig", ".groovy", ".gradle",
		".pl", ".pm", ".hcl", ".tf":
		return true
	default:
		return false
	}
}

// hashCommentLanguage reports whether `#` starts a line comment. It must stay
// false for C (`#include`) and Rust (`#[attr]`), whose `#` is program text.
// The table is the redactor's (redact.HashComments), so call-site scanning
// and quoted-source redaction agree on what a comment is.
func hashCommentLanguage(path string) bool {
	return redact.HashComments(path)
}

// tripleQuoteLanguage reports whether the language has triple-quoted multi-line
// strings that must be masked across line boundaries.
func tripleQuoteLanguage(path string) bool {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".py", ".pyi", ".scala", ".kt", ".kts", ".groovy", ".jl":
		return true
	default:
		return false
	}
}

// callContextBudgeter hands out the shared byte budget for quoted call context
// so one answer's windows cannot grow without bound.
type callContextBudgeter struct {
	blocks    int
	remaining int
}

func newCallContextBudgeter() *callContextBudgeter {
	return &callContextBudgeter{blocks: callContextBlocks, remaining: callContextBudget}
}

// writeCallContext renders the guard chain and window for one call site,
// indented under its caller entry. It writes nothing once the block or byte
// budget is exhausted, and nothing when there is no source to show.
func writeCallContext(out io.Writer, site *callSite, budget *callContextBudgeter) {
	if site == nil || budget == nil || budget.blocks <= 0 {
		return
	}
	if len(site.Guards) == 0 && len(site.Window) == 0 {
		return
	}
	rendered := renderCallContext(site)
	if rendered == "" || len(rendered) > budget.remaining {
		return
	}
	budget.blocks--
	budget.remaining -= len(rendered)
	_, _ = io.WriteString(out, rendered)
}

// renderCallContext formats one call site's guard chain and window. Both are
// dedented by the shallowest indentation present, which is what makes quoting a
// deeply nested call site affordable, and each line is width-capped.
func renderCallContext(site *callSite) string {
	shown := make([]sourceLine, 0, len(site.Guards)+len(site.Window))
	shown = append(shown, site.Guards...)
	guarded := make(map[int]bool, len(site.Guards))
	for _, guard := range site.Guards {
		guarded[guard.Line] = true
	}
	for _, line := range site.Window {
		if !guarded[line.Line] {
			shown = append(shown, line)
		}
	}
	dedent := commonIndentWidth(shown)
	var builder strings.Builder
	if len(site.Guards) > 0 {
		builder.WriteString("  conditions in force at this call (enclosing block headers, verbatim):\n")
		if site.GuardsOmitted > 0 {
			fmt.Fprintf(&builder, "    … +%d outer condition%s omitted\n",
				site.GuardsOmitted, pluralSuffix(site.GuardsOmitted))
		}
		for _, guard := range site.Guards {
			fmt.Fprintf(&builder, "    %d | %s\n", guard.Line, trimSourceLine(guard.Text, dedent))
		}
	}
	windowLines := 0
	var window strings.Builder
	for _, line := range site.Window {
		if guarded[line.Line] {
			continue
		}
		fmt.Fprintf(&window, "    %d | %s\n", line.Line, trimSourceLine(line.Text, dedent))
		windowLines++
	}
	if windowLines > 0 {
		// The window's locator is one record per line; the source lines under it
		// keep their own layout and are covered by the caller's wrapped writer.
		fmt.Fprintf(&builder, "  %s:%d-%d\n", termsafe.Line(site.FilePath), site.WindowStart, site.WindowEnd)
		builder.WriteString(window.String())
	}
	return builder.String()
}

// commonIndentWidth is the shallowest leading-whitespace width across non-blank
// lines, so relative nesting survives dedenting.
func commonIndentWidth(lines []sourceLine) int {
	width := -1
	for _, line := range lines {
		if strings.TrimSpace(line.Text) == "" {
			continue
		}
		indent := len(line.Text) - len(strings.TrimLeft(line.Text, " \t"))
		if width < 0 || indent < width {
			width = indent
		}
	}
	if width < 0 {
		return 0
	}
	return width
}

func trimSourceLine(text string, dedent int) string {
	trimmed := strings.TrimRight(text, " \t")
	if dedent > 0 && len(trimmed) >= dedent && strings.TrimSpace(trimmed[:dedent]) == "" {
		trimmed = trimmed[dedent:]
	}
	if len(trimmed) > callContextLineWidth {
		return trimmed[:callContextLineWidth] + "…"
	}
	return trimmed
}

// quotedRewrites records, per file, the lines a command's source reader
// rewrote (redactSourceLines), so the answer can say which of its quotes are
// not the files' own bytes. A nil recorder rewrites without recording.
type quotedRewrites struct {
	lines map[string][]string
}

func (rewrites *quotedRewrites) rewrite(path string, lines []string) []string {
	out, changed := redactSourceLinesChanged(path, lines)
	if !changed || rewrites == nil {
		return out
	}
	if rewrites.lines == nil {
		rewrites.lines = map[string][]string{}
	}
	for index, line := range out {
		if line != lines[index] {
			rewrites.lines[path] = append(rewrites.lines[path], rewrittenFragment(lines[index], line))
		}
	}
	return out
}

// rewrittenFragment is the part of a rewritten line a display shows when it
// shows the rewrite: up to 24 bytes before the first changed byte, and that
// byte (the start of a marker, an asterisk, U+FFFD or a bracket). Renderers
// dedent and cut long lines (callContextLineWidth), so the whole line is not
// what they print; a cut before the change point shows no rewrite at all.
func rewrittenFragment(raw, rewritten string) string {
	changed := 0
	for changed < len(raw) && changed < len(rewritten) && raw[changed] == rewritten[changed] {
		changed++
	}
	indent := len(rewritten) - len(strings.TrimLeft(rewritten, " \t"))
	start := max(indent, changed-24)
	for start > indent && !utf8.RuneStart(rewritten[start]) {
		start--
	}
	end := min(len(rewritten), changed+1)
	// A change at the start of the line's text (a fully masked line of a
	// multi-line literal) would leave a one-byte fragment that any '<' or '*'
	// matches: take at least minRewrittenFragment bytes, or the whole line.
	end = max(end, min(len(rewritten), start+minRewrittenFragment))
	for end < len(rewritten) && !utf8.RuneStart(rewritten[end]) {
		end++
	}
	return rewritten[min(start, end):end]
}

// minRewrittenFragment is the shortest fragment withWarning looks for: the
// length of the redaction marker.
const minRewrittenFragment = 10

// withWarning appends one sem.QuotedSourceRewrittenCode warning per file,
// in path order, one of whose rewritten fragments (rewrittenFragment)
// appears in shown, the answer as it is displayed. A file the reader rewrote but whose rewritten lines the answer
// does not show (an inventory scan, a body cut by the budget) is not named.
// The slice is fresh (warnings may be the snapshot's). Text output prints
// each as "- warning CODE: path". jsonShown says shown is a JSON encoding
// (no HTML escaping), so each line is looked for in that encoding.
func (rewrites *quotedRewrites) withWarning(warnings []sem.ProviderWarning, shown string, jsonShown bool) []sem.ProviderWarning {
	if rewrites == nil || len(rewrites.lines) == 0 {
		return warnings
	}
	out := slices.Clone(warnings)
	for _, path := range slices.Sorted(maps.Keys(rewrites.lines)) {
		if !slices.ContainsFunc(rewrites.lines[path], func(line string) bool {
			if jsonShown {
				line = jsonStringBody(line)
			}
			return strings.Contains(shown, line)
		}) {
			continue
		}
		out = append(out, sem.ProviderWarning{
			Code:                 sem.QuotedSourceRewrittenCode,
			Severity:             "warning",
			FilePath:             path,
			EffectOnCompleteness: "quoted source from this file is not its own bytes: credential values are masked and control characters neutralised; read the file before using a quoted line as an edit anchor",
			EffectScope:          sem.DiagnosticEffectScope(sem.QuotedSourceRewrittenCode, path),
		})
	}
	return out
}

// jsonStringBody is text as it appears inside a JSON string written without
// HTML escaping, the way the commands encode their answers.
func jsonStringBody(text string) string {
	var buffer bytes.Buffer
	encoder := json.NewEncoder(&buffer)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(text); err != nil {
		return text
	}
	return strings.TrimSuffix(strings.TrimPrefix(strings.TrimSpace(buffer.String()), `"`), `"`)
}

// shownJSON is an answer's JSON encoding, the form withWarning searches.
func shownJSON(answer any) string {
	var buffer bytes.Buffer
	encoder := json.NewEncoder(&buffer)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(answer); err != nil {
		return ""
	}
	return buffer.String()
}

// dryRender renders an answer into memory, for deciding what it shows
// before the real write.
func dryRender(render func(io.Writer) error) string {
	var buffer bytes.Buffer
	if err := render(&buffer); err != nil {
		return ""
	}
	return buffer.String()
}
