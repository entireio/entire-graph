package cli

import (
	"bytes"
	"context"
	"maps"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/redact"
	"github.com/entireio/entire-graph/internal/sem"
)

// redactSearchResponse removes from every repository-derived text a query
// response quotes what symbol records redact — credential values bound to a
// secret-shaped name or computed key, or credential-shaped by value — and
// neutralises bidirectional control characters and chat-template control
// tokens (internal/redact). It runs once, before any format is rendered, so
// json, ndjson, text and agent output all carry the same rewritten text.
//
// The rewrite never lengthens a text, so a byte budget the response was
// fitted to still holds. A result whose body changed loses the
// complete-symbol certificate, which promises the displayed body is the
// file's own bytes.
//
// The response is taken and returned by value, and every slice is copied
// before an element changes: the search cache and a session's earlier
// responses may share the backing arrays.
func redactSearchResponse(response sem.SearchResponse) sem.SearchResponse {
	if results, changed := redactEach(response.Results, redactSearchResult); changed {
		response.Results = results
	}
	if types, changed := redactEach(response.SignatureTypes, func(entry sem.SearchSignatureType) (sem.SearchSignatureType, bool) {
		fields, fieldsChanged := redactTexts(entry.FilePath, entry.Fields)
		methods, methodsChanged := redactTexts(entry.FilePath, entry.Methods)
		entry.Fields, entry.Methods = fields, methods
		return entry, fieldsChanged || methodsChanged
	}); changed {
		response.SignatureTypes = types
	}
	if card, changed := redactEach(response.TypeCard, func(entry sem.TypeCardEntry) (sem.TypeCardEntry, bool) {
		decl, changed := redactQuotedSource(entry.FilePath, entry.Decl)
		entry.Decl = decl
		return entry, changed
	}); changed {
		response.TypeCard = card
	}
	if containerMap := response.ContainerMap; containerMap != nil {
		fields, fieldsChanged := redactTexts(containerMap.FilePath, containerMap.Fields)
		members, membersChanged := redactEach(containerMap.Members, func(member sem.SearchContainerMember) (sem.SearchContainerMember, bool) {
			params, changed := redactQuotedSource(containerMap.FilePath, member.Params)
			member.Params = params
			return member, changed
		})
		if fieldsChanged || membersChanged {
			copied := *containerMap
			copied.Fields, copied.Members = fields, members
			response.ContainerMap = &copied
		}
	}
	if cluster := response.LiteralCluster; cluster != nil {
		literal, literalChanged := redactLiteral(cluster.Literal)
		hits, hitsChanged := redactEach(cluster.Hits, func(hit sem.SearchLiteralHit) (sem.SearchLiteralHit, bool) {
			body, changed := redactQuotedSource(hit.FilePath, hit.Body)
			hit.Body = body
			return hit, changed
		})
		if literalChanged || hitsChanged {
			copied := *cluster
			copied.Literal, copied.Hits = literal, hits
			response.LiteralCluster = &copied
		}
	}
	return response
}

func redactSearchResult(result sem.SearchResult) (sem.SearchResult, bool) {
	snippet, snippetChanged := redactQuotedSource(result.FilePath, result.Snippet)
	signature, signatureChanged := redactQuotedSource(result.FilePath, result.Signature)
	passages, passagesChanged := redactEach(result.Passages, func(passage sem.SearchPassage) (sem.SearchPassage, bool) {
		quoted, changed := redactQuotedSource(result.FilePath, passage.Snippet)
		passage.Snippet = quoted
		return passage, changed
	})
	if !snippetChanged && !signatureChanged && !passagesChanged {
		return result, false
	}
	result.Snippet, result.Signature, result.Passages = snippet, signature, passages
	if snippetChanged && slices.Contains(result.Signals, sem.CompleteSymbolSignal) {
		result.Signals = slices.DeleteFunc(slices.Clone(result.Signals), func(signal string) bool {
			return signal == sem.CompleteSymbolSignal
		})
	}
	return result, true
}

// redactQuotedSource applies both rewrites to one repository text.
func redactQuotedSource(path, text string) (string, bool) {
	text, secrets := redact.SourceIn(path, text)
	text, controls := redact.Controls(text)
	return text, secrets || controls
}

// redactLiteral rewrites the literal a cluster searched for, which is the
// content of a string without its quotes.
func redactLiteral(literal string) (string, bool) {
	if literal != "" && literal != redact.Marker && redact.SecretText(literal) {
		if len(literal) >= len(redact.Marker) {
			return redact.Marker, true
		}
		return strings.Repeat("*", len(literal)), true
	}
	return redact.Controls(literal)
}

func redactTexts(path string, texts []string) ([]string, bool) {
	return redactEach(texts, func(text string) (string, bool) { return redactQuotedSource(path, text) })
}

// redactEach maps rewrite over items and returns a copy only when an item
// changed, leaving the caller's backing array untouched.
func redactEach[T any](items []T, rewrite func(T) (T, bool)) ([]T, bool) {
	var out []T
	for index, item := range items {
		rewritten, changed := rewrite(item)
		if !changed {
			continue
		}
		if out == nil {
			out = slices.Clone(items)
		}
		out[index] = rewritten
	}
	if out == nil {
		return items, false
	}
	return out, true
}

// redactSourceLines applies the same rewrites to the lines def,
// neighbors and impact quote as bodies and call-site windows. The file is
// rewritten whole, so a literal that spans lines is seen as one; masking
// keeps every newline, so the line count is unchanged.
func redactSourceLines(path string, lines []string) []string {
	out, _ := redactSourceLinesChanged(path, lines)
	return out
}

// redactSourceLinesChanged is redactSourceLines reporting whether any line
// changed.
func redactSourceLinesChanged(path string, lines []string) ([]string, bool) {
	rewritten, changed := redactQuotedSource(path, strings.Join(lines, "\n"))
	if !changed {
		return lines, false
	}
	if out := strings.Split(rewritten, "\n"); len(out) == len(lines) {
		return out, true
	}
	// Masking keeps every newline, so this is a guard, not a path: should the
	// counts ever differ, quote each line rewritten alone rather than the
	// file as read. The caller's slice is not written.
	out := make([]string, len(lines))
	for index, line := range lines {
		out[index], _ = redactQuotedSource(path, line)
	}
	return out, true
}

// agentSearchSelection records the source locations in an accepted layout.
// Keep this separate from replay provenance, which also covers hidden inputs.
type agentSearchSelection struct {
	rows                    []sem.SearchResult
	exact                   []exactNameAnchor
	closedSet, containerMap bool
	suffixes                agentSearchSuffixes
}

func (s agentSearchSelection) paths(response sem.SearchResponse) map[string]bool {
	paths := make(map[string]bool)
	for _, row := range s.rows {
		paths[row.FilePath] = true
	}
	for _, anchor := range s.exact {
		// The displayed path has been escaped for a single line.
		paths[anchor.raw.FilePath] = true
	}
	if s.closedSet {
		for _, site := range response.ClosedSet.Sites {
			paths[site.FilePath] = true
		}
	}
	if s.containerMap {
		paths[response.ContainerMap.FilePath] = true
	}
	if len(s.suffixes.cluster) > 0 {
		for _, hit := range response.LiteralCluster.Hits {
			paths[hit.FilePath] = true
		}
	}
	if len(s.suffixes.card) > 0 {
		for _, entry := range response.TypeCard {
			paths[entry.FilePath] = true
		}
	}
	delete(paths, "")
	return paths
}

type agentSearchAnswer struct {
	payload []byte
	paths   []string
	exact   bool
}

// Fit in private first. No bytes reach stdout or replay until every displayed
// file has had its whole-file masking check. If a mask changes the layout,
// fit again and check any newly visible files. Each retry masks at least one
// previously unchecked file, so the number of files bounds the loop.
func fitHeadAgentSearch(response sem.SearchResponse, budget int, adaptive bool, render agentSearchRender, read lineReader) (*agentSearchAnswer, error) {
	render.selection = &agentSearchSelection{}
	checked := make(map[string]bool)
	for {
		var payload bytes.Buffer
		var exact bool
		var err error
		view := redactSearchResponse(response)
		if adaptive {
			exact, err = writeAgentSearchAdaptiveFor(&payload, view, budget, render)
		} else {
			exact, err = writeAgentSearchPayload(&payload, view, budget, render)
		}
		if err != nil {
			return nil, err
		}
		paths := render.selection.paths(view)
		var changed bool
		response, changed = redactSearchWindowsChanged(response, func(path string) ([]string, bool) {
			if !paths[path] || checked[path] || read == nil {
				return nil, false
			}
			checked[path] = true
			return read(path)
		})
		if !changed {
			return &agentSearchAnswer{payload.Bytes(), slices.Sorted(maps.Keys(paths)), exact}, nil
		}
	}
}

// redactSearchWindows rewrites each quoted window of a response with the
// redaction its whole file gets. A window is a slice of a file, so it can lie
// inside a multi-line literal whose binding (password = """…) and opening
// delimiter are above it; masking the window by itself would show values the
// symbol records redact. For each file a window quotes, the raw lines are read
// once and redacted whole. A window can contain raw lines or their indexed
// masks. Both get the display marker and lose the complete-source certificate.
// Unmatched lines, such as elision markers and shifted windows, are left to
// redactSearchResponse. read must return the file as stored, unrewritten.
func redactSearchWindows(response sem.SearchResponse, read lineReader) sem.SearchResponse {
	response, _ = redactSearchWindowsChanged(response, read)
	return response
}

func redactSearchWindowsChanged(response sem.SearchResponse, read lineReader) (sem.SearchResponse, bool) {
	if read == nil {
		return response, false
	}
	rewritten := false
	// spans are, per line, the line-relative byte ranges the file's redaction
	// rewrites, for a window line cut to a byte budget.
	type file struct {
		raw, redacted, indexed []string
		spans                  [][][2]int
	}
	files := map[string]*file{}
	load := func(path string) *file {
		f, ok := files[path]
		if !ok {
			f = &file{}
			if raw, ok := read(path); ok && path != "" {
				f.raw = raw
				f.redacted = redactSourceLines(path, raw)
				indexed, spans := redact.SearchSourceIn(path, strings.Join(raw, "\n"))
				if len(spans) != 0 {
					f.indexed = strings.Split(indexed, "\n")
				}
				f.spans = lineSpans(raw, spans)
			}
			files[path] = f
		}
		return f
	}
	window := func(path, text string, start int) (string, bool) {
		if text == "" || start <= 0 || path == "" {
			return text, false
		}
		f := load(path)
		if f.raw == nil {
			return text, false
		}
		lines := strings.Split(text, "\n")
		changed := false
		for index, line := range lines {
			number := start + index
			if number > len(f.raw) {
				break
			}
			raw, safe := f.raw[number-1], f.redacted[number-1]
			fromIndex := number <= len(f.indexed) && line == f.indexed[number-1]
			if raw != safe && (line == raw || fromIndex) {
				lines[index] = safe
				changed = true
			} else if masked, ok := maskFragment(line, raw, f.spans[number-1]); ok {
				// A line the search cut to its byte budget ("... middle ...")
				// is a fragment of the file's line: the parts of it that fall
				// in a rewritten range are masked, closing quote or not.
				lines[index] = masked
				changed = true
			}
		}
		if !changed {
			return text, false
		}
		return strings.Join(lines, "\n"), true
	}
	if results, changed := redactEach(response.Results, func(result sem.SearchResult) (sem.SearchResult, bool) {
		snippet, snippetChanged := window(result.FilePath, result.Snippet, result.SnippetStartLine)
		passages, passagesChanged := redactEach(result.Passages, func(passage sem.SearchPassage) (sem.SearchPassage, bool) {
			quoted, changed := window(result.FilePath, passage.Snippet, passage.StartLine)
			passage.Snippet = quoted
			return passage, changed
		})
		if !snippetChanged && !passagesChanged {
			return result, false
		}
		result.Snippet, result.Passages = snippet, passages
		if snippetChanged && slices.Contains(result.Signals, sem.CompleteSymbolSignal) {
			result.Signals = slices.DeleteFunc(slices.Clone(result.Signals), func(signal string) bool {
				return signal == sem.CompleteSymbolSignal
			})
		}
		return result, true
	}); changed {
		response.Results = results
		rewritten = true
	}
	if cluster := response.LiteralCluster; cluster != nil {
		hits, hitsChanged := redactEach(cluster.Hits, func(hit sem.SearchLiteralHit) (sem.SearchLiteralHit, bool) {
			body, changed := window(hit.FilePath, hit.Body, hit.BodyStartLine)
			hit.Body = body
			return hit, changed
		})
		// The literal is string content without its binding: when the file's
		// redaction removes it from any line a hit names, it is a value the
		// symbol records redact, so the cluster must not print it either.
		literal, literalChanged := cluster.Literal, false
		for _, hit := range cluster.Hits {
			if literal == "" || literalChanged {
				break
			}
			f := load(hit.FilePath)
			if f.raw == nil || hit.Line <= 0 || hit.Line > len(f.raw) {
				continue
			}
			if strings.Contains(f.raw[hit.Line-1], literal) && !strings.Contains(f.redacted[hit.Line-1], literal) {
				literal, literalChanged = maskValue(literal), true
			}
		}
		if hitsChanged || literalChanged {
			copied := *cluster
			copied.Hits, copied.Literal = hits, literal
			response.LiteralCluster = &copied
			rewritten = true
		}
	}
	return response, rewritten
}

// maskValue is redact's masking for one value outside its source text.
func maskValue(value string) string {
	if len(value) >= len(redact.Marker) {
		return redact.Marker
	}
	return strings.Repeat("*", len(value))
}

// openSearchSourceReader opens an unrewritten reader over the source the
// response was answered from: the working tree, or the committed tree it
// names. A reader that cannot be opened leaves the windows to the per-text
// rewrite.
func openSearchSourceReader(ctx context.Context, response sem.SearchResponse, worktree bool, maxParseBytes int) (lineReader, func()) {
	// A snippet can start inside a multiline literal. Read up to the same
	// limit as the parser so we can still see its binding in larger files.
	if maxParseBytes == 0 {
		maxParseBytes = callSiteMaxFileBytes
	}
	snapshot := sem.ProviderSnapshot{Header: sem.SnapshotHeader{RepoRoot: response.RepoRoot, Commit: response.Commit}}
	read, closeReader, err := openSnapshotLineReaderWith(ctx, snapshot, worktree, int64(maxParseBytes), func(_ string, lines []string) []string { return lines })
	if err != nil {
		return nil, func() {}
	}
	return read, func() {
		if closeReader != nil {
			_ = closeReader()
		}
	}
}

// lineSpans splits ranges over lines joined by "\n" into line-relative
// ranges per line.
func lineSpans(lines []string, spans [][2]int) [][][2]int {
	out := make([][][2]int, len(lines))
	starts := make([]int, len(lines))
	for index, offset := 1, 0; index < len(lines); index++ {
		offset += len(lines[index-1]) + 1
		starts[index] = offset
	}
	first := 0
	for _, span := range spans {
		for first+1 < len(lines) && starts[first+1] <= span[0] {
			first++
		}
		for line := first; line < len(lines) && starts[line] < span[1]; line++ {
			from := max(span[0], starts[line]) - starts[line]
			to := min(span[1], starts[line]+len(lines[line])) - starts[line]
			if to > from {
				out[line] = append(out[line], [2]int{from, to})
			}
		}
	}
	return out
}

// maskFragment masks the parts of a window line that is a fragment of raw
// (optionally between "... " and " ..." elision marks) falling in spans.
func maskFragment(window, raw string, spans [][2]int) (string, bool) {
	if len(spans) == 0 || window == raw {
		return window, false
	}
	lead, body, tail := "", window, ""
	if rest, ok := strings.CutPrefix(body, "... "); ok {
		lead, body = "... ", rest
	}
	if rest, ok := strings.CutSuffix(body, " ..."); ok {
		body, tail = rest, " ..."
	}
	offset := strings.Index(raw, body)
	if body == "" || offset < 0 {
		return window, false
	}
	var out strings.Builder
	at := offset
	changed := false
	for _, span := range spans {
		from, to := max(span[0], offset), min(span[1], offset+len(body))
		if to <= from || from < at {
			continue
		}
		out.WriteString(raw[at:from])
		out.WriteString(maskBytes(raw[from:to]))
		at, changed = to, true
	}
	if !changed {
		return window, false
	}
	out.WriteString(raw[at : offset+len(body)])
	return lead + out.String() + tail, true
}

// maskBytes is redact's masking for a cut piece of a value.
func maskBytes(value string) string {
	if strings.TrimSpace(value) == "" {
		return value
	}
	return maskValue(value)
}
