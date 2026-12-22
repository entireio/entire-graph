package sem

import (
	"regexp"
	"strings"
)

// The search view has blanked comments and literal contents, including the
// contents of double-quoted identifiers. The delimiters and offsets remain.
const (
	cockroachIdentifier = `(?:[a-z_\x{80}-\x{10ffff}][a-z0-9_$\x{80}-\x{10ffff}]*|"\s+")`
	cockroachTable      = cockroachIdentifier + `(?:\s*\.\s*` + cockroachIdentifier + `){0,2}`
)

var (
	cockroachCreateTable = regexp.MustCompile(`(?i)(?:^|;)\s*create\s+(?:(?:temporary|temp)\s+)?table\s+(?:if\s+not\s+exists\s+)?` + cockroachTable + `\s*\(`)
	cockroachLocality    = regexp.MustCompile(`(?i)^\s*(locality\s+(?:global|regional\s+by\s+table\s+in\s+primary\s+region))\s*(?:;|$)`)
	cockroachIndexDDL    = regexp.MustCompile(`(?i)(?:^|;)\s*(?:(?:drop|alter)\s+index\s+(?:if\s+exists\s+)?|comment\s+on\s+index\s+)(` + cockroachTable + `\s*@)\s*(` + cockroachIdentifier + `)`)
	cockroachSelectToken = regexp.MustCompile(`(?i)[();]|\bselect\b|\bis\s+(?:not\s+)?distinct\s+from\b|(?:\b(?:from|join)\s+|,\s*)` + cockroachTable + `\s*(@\s*(` + cockroachIdentifier + `))|\b(?:from|where|group|order|having|limit|offset|fetch|for|union|except|intersect|window)\b`)
)

// Return the byte offset of the first incomplete SELECT index hint, or -1.
func maskCockroachSyntax(masked []byte, search string) int {
	// Require a balanced table body and a complete, terminal locality clause.
	// Leave errors within the body and unsupported suffixes to the grammar.
	for _, loc := range cockroachCreateTable.FindAllStringIndex(search, -1) {
		after := postgresClauseParenEnd(search, loc[1]-1)
		if after < 0 {
			continue
		}
		if clause := cockroachLocality.FindStringSubmatchIndex(search[after:]); clause != nil {
			maskBytesPreservingNewlines(masked, after+clause[2], after+clause[3])
		}
	}
	if !strings.Contains(search, "@") {
		return -1
	}
	// In index DDL, keep the index name and the rest of the statement intact.
	for _, loc := range cockroachIndexDDL.FindAllStringSubmatchIndex(search, -1) {
		if validCockroachIndex(search, loc[4], loc[5]) {
			maskBytesPreservingNewlines(masked, loc[2], loc[3])
		}
	}
	return maskCockroachSelectHints(masked, search)
}

func cockroachWordEnd(search string, end int) bool {
	return end == len(search) || (!isWordByte(search[end]) && search[end] != '$' && search[end] < 0x80)
}

func validCockroachIndex(search string, start, end int) bool {
	// A clause keyword cannot supply a missing unquoted index name.
	// Quoted identifiers retain their delimiters in the search view.
	if !cockroachWordEnd(search, end) {
		return false
	}
	switch strings.ToLower(search[start:end]) {
	case "all", "and", "any", "array", "asc", "asymmetric", "both", "case",
		"cast", "check", "collate", "column", "constraint", "create", "current_date", "current_role",
		"current_time", "current_timestamp", "current_user", "default", "deferrable", "desc", "distinct", "do",
		"else", "end", "false", "foreign", "from", "grant", "in", "initially",
		"into", "lateral", "leading", "localtime", "localtimestamp", "not", "null", "only",
		"or", "placing", "primary", "references", "returning", "select", "session_user", "some",
		"symmetric", "table", "then", "to", "trailing", "true", "unique", "user",
		"variadic", "when", "with",
		"as", "cascade", "restrict", "where", "join", "left", "right", "inner", "outer", "full", "cross", "natural",
		"on", "using", "group", "order", "having", "limit", "offset", "fetch", "for", "union", "except", "intersect", "window", "is":
		return false
	}
	tail := strings.TrimLeft(search[end:], " \t\r\n\f")
	return tail == "" || (tail[0] != '.' && tail[0] != '@')
}

func maskCockroachSelectHints(masked []byte, search string) int {
	invalid := -1
	// Only treat FROM/JOIN as table references at the depth of a SELECT.
	// For example, TRIM(... FROM expr) can contain an unrelated @ operator.
	type clause struct{ selected, tables bool }
	active := []clause{{}}
	for offset := 0; offset < len(search); {
		token := cockroachSelectToken.FindStringSubmatchIndex(search[offset:])
		if token == nil {
			break
		}
		base := offset
		start, end := base+token[0], base+token[1]
		offset = end
		switch search[start] {
		case ';':
			active = active[:1]
			active[0] = clause{}
		case '(':
			active = append(active, clause{})
		case ')':
			if len(active) > 1 {
				active = active[:len(active)-1]
			}
		case 's', 'S':
			if postgresClauseKeywordStart(search, start) && cockroachWordEnd(search, end) {
				active[len(active)-1] = clause{selected: true}
			}
		default:
			state := &active[len(active)-1]
			comma := search[start] == ','
			if !state.selected || (comma && !state.tables) || (!comma && !postgresClauseKeywordStart(search, start)) {
				continue
			}
			if token[2] < 0 {
				if cockroachWordEnd(search, end) && !strings.EqualFold(search[start:start+2], "is") {
					state.tables = strings.EqualFold(search[start:end], "from")
				}
				continue
			}
			state.tables = true
			// The grammar can recover a missing name as a table alias,
			// for example in FROM t@ LEFT JOIN other ON true.
			if !validCockroachIndex(search, base+token[4], end) {
				if invalid < 0 {
					invalid = base + token[2]
				}
				continue
			}
			// The grammar accepts a terminal alias. Retaining it keeps
			// the original end position and signature of a CREATE VIEW.
			hint := base + token[2]
			tail := strings.TrimLeft(search[end:], " \t\r\n\f")
			if tail == "" || tail[0] == ';' {
				masked[hint] = ' '
			} else {
				maskBytesPreservingNewlines(masked, hint, end)
			}
		}
	}
	return invalid
}
