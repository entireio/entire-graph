package cli

import (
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
		fields, fieldsChanged := redactTexts(entry.Fields)
		methods, methodsChanged := redactTexts(entry.Methods)
		entry.Fields, entry.Methods = fields, methods
		return entry, fieldsChanged || methodsChanged
	}); changed {
		response.SignatureTypes = types
	}
	if card, changed := redactEach(response.TypeCard, func(entry sem.TypeCardEntry) (sem.TypeCardEntry, bool) {
		decl, changed := redactQuotedSource(entry.Decl)
		entry.Decl = decl
		return entry, changed
	}); changed {
		response.TypeCard = card
	}
	if containerMap := response.ContainerMap; containerMap != nil {
		fields, fieldsChanged := redactTexts(containerMap.Fields)
		members, membersChanged := redactEach(containerMap.Members, func(member sem.SearchContainerMember) (sem.SearchContainerMember, bool) {
			params, changed := redactQuotedSource(member.Params)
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
			body, changed := redactQuotedSource(hit.Body)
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
	snippet, snippetChanged := redactQuotedSource(result.Snippet)
	signature, signatureChanged := redactQuotedSource(result.Signature)
	passages, passagesChanged := redactEach(result.Passages, func(passage sem.SearchPassage) (sem.SearchPassage, bool) {
		quoted, changed := redactQuotedSource(passage.Snippet)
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
func redactQuotedSource(text string) (string, bool) {
	text, secrets := redact.Source(text)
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

func redactTexts(texts []string) ([]string, bool) {
	return redactEach(texts, redactQuotedSource)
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
func redactSourceLines(lines []string) []string {
	rewritten, changed := redactQuotedSource(strings.Join(lines, "\n"))
	if !changed {
		return lines
	}
	if out := strings.Split(rewritten, "\n"); len(out) == len(lines) {
		return out
	}
	// Not reached: masking keeps newlines. Fall back to one line at a time
	// rather than quote the file unredacted.
	for index, line := range lines {
		lines[index], _ = redactQuotedSource(line)
	}
	return lines
}
