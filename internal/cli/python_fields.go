package cli

import (
	"fmt"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// Python fields beside other definitions
// ======================================
//
// Python declares a field wherever a class body or a method assigns one, so a
// field often shares its name with the one function, method or class a caller
// means: `flag_value` is a parameter kept as `self.flag_value` in several
// classes. Such a name still selects its only other definition. The answer
// names the fields it left aside, and `--kind field`, `--file`, `--line` or a
// qualified name selects them.
//
// This holds for Python alone. In Go, Java and TypeScript the same name in
// both roles has always been ambiguous, and answers there stay as they are.

// asideFieldLimit bounds how many of the fields left aside an answer names.
const asideFieldLimit = 5

func pythonField(kind, language string) bool {
	return kind == "field" && language == "Python"
}

// preferOverPythonFields keeps the only match that is not a Python field, and
// every match when there is no such match or more than one.
func preferOverPythonFields(matches []sem.SymbolRecord) []sem.SymbolRecord {
	only := -1
	for index, symbol := range matches {
		if pythonField(symbol.Kind, symbol.Language) {
			continue
		}
		if only >= 0 {
			return matches
		}
		only = index
	}
	if only < 0 {
		return matches
	}
	return matches[only : only+1 : only+1]
}

// fieldsAside reports the Python fields preferOverPythonFields dropped when it
// selected focus, in source order. The first few are returned with the total.
func fieldsAside(symbols []sem.SymbolRecord, ref symbolRef, focus []sem.SymbolRecord) ([]neighborEndpoint, int) {
	if len(focus) != 1 || pythonField(focus[0].Kind, focus[0].Language) {
		return nil, 0
	}
	matches := matchFocusSymbols(symbols, ref)
	if kept := preferOverPythonFields(matches); len(kept) != 1 || len(matches) == 1 || kept[0].ID != focus[0].ID {
		return nil, 0
	}
	var fields []neighborEndpoint
	for _, symbol := range sortedBySource(matches) {
		if symbol.ID != focus[0].ID && len(fields) < asideFieldLimit {
			fields = append(fields, endpointForSymbol(symbol))
		}
	}
	return fields, len(matches) - 1
}

// fieldsAsideNote is the line that names the fields an answer left aside, or
// empty when there are none.
func fieldsAsideNote(fields []neighborEndpoint, total int) string {
	if total == 0 {
		return ""
	}
	names := make([]string, 0, len(fields))
	for _, field := range fields {
		names = append(names, termsafe.Line(fmt.Sprintf("%s (%s:%d)", endpointDisplayName(field), field.FilePath, field.StartLine)))
	}
	more := ""
	if omitted := total - len(fields); omitted > 0 {
		more = fmt.Sprintf(", +%d more", omitted)
	}
	return fmt.Sprintf("Also %d field%s of this name: %s%s; add --kind field to select %s.",
		total, pluralSuffix(total), strings.Join(names, ", "), more, map[bool]string{true: "it", false: "them"}[total == 1])
}
