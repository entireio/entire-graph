package cli

import (
	"fmt"
	"slices"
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
// classes. The answer names the fields left aside. Use `--kind field`,
// `--file`, `--line` or a qualified name to select them.
//
// This holds for Python alone. In Go, Java and TypeScript the same name in
// both roles has always been ambiguous, and answers there stay as they are.

// asideFieldLimit bounds how many of the fields left aside an answer names.
const asideFieldLimit = 5

func pythonField(kind, language string) bool {
	return kind == "field" && language == "Python"
}

// preferOverPythonFields selects a single function, method or class only
// when every other match is a Python field. Fields never outrank each other.
func preferOverPythonFields(matches []sem.SymbolRecord) []sem.SymbolRecord {
	only := -1
	for index, symbol := range matches {
		if pythonField(symbol.Kind, symbol.Language) {
			continue
		}
		if only >= 0 || (symbol.Kind != "function" && symbol.Kind != "method" && symbol.Kind != "class") {
			return matches
		}
		only = index
	}
	if only < 0 {
		return matches
	}
	return matches[only : only+1 : only+1]
}

// selectOverPythonFields returns the definitions an address selects and the
// Python fields left aside for them.
//
// An address that is only a line selects by position. On a line of a method
// that is the method, as in every other language, although `self.owner = owner`
// also declares a field there: a stack trace that names the line means the code
// that ran. A line of a class body selects the field declared on it.
func selectOverPythonFields(symbols []sem.SymbolRecord, ref symbolRef) (focus, aside []sem.SymbolRecord) {
	matches := matchFocusSymbols(symbols, ref)
	if ref.Name == "" && ref.Kind == "" && ref.Line > 0 {
		for _, symbol := range matches {
			if pythonField(symbol.Kind, symbol.Language) && inPythonMethod(symbols, symbol) {
				aside = append(aside, symbol)
			}
		}
		if len(aside) > 0 {
			code := make([]sem.SymbolRecord, 0, len(symbols))
			for _, symbol := range symbols {
				if !pythonField(symbol.Kind, symbol.Language) {
					code = append(code, symbol)
				}
			}
			if focus = matchFocusSymbols(code, ref); len(focus) > 0 {
				return focus, aside
			}
		}
	}
	focus, aside = preferOverPythonFields(matches), nil
	if len(focus) < len(matches) {
		for _, symbol := range matches {
			if symbol.ID != focus[0].ID {
				aside = append(aside, symbol)
			}
		}
	}
	return focus, aside
}

// inPythonMethod reports whether a method declares the field, rather than the
// body of its class: a function around the field that is itself in the class.
func inPythonMethod(symbols []sem.SymbolRecord, field sem.SymbolRecord) bool {
	within := func(inner, outer sem.SymbolRecord) bool {
		return inner.FilePath == outer.FilePath && outer.StartLine <= inner.StartLine && inner.EndLine <= outer.EndLine
	}
	owner := slices.IndexFunc(symbols, func(symbol sem.SymbolRecord) bool { return symbol.ID == field.ContainerID })
	return slices.ContainsFunc(symbols, func(symbol sem.SymbolRecord) bool {
		return (symbol.Kind == "method" || symbol.Kind == "function") && within(field, symbol) &&
			(owner < 0 || within(symbol, symbols[owner]))
	})
}

// fieldsLeftAside is the part of an answer that names the Python fields its
// one definition was selected over.
type fieldsLeftAside struct {
	// OtherFields holds the first of them, in source order.
	OtherFields      []neighborEndpoint `json:"other_fields,omitempty"`
	OtherFieldsTotal int                `json:"other_fields_total,omitempty"`
	// onLine reports that they share the line that was asked for, not a name.
	onLine bool
}

// fieldsAside reports the Python fields that selecting focus left aside.
func fieldsAside(symbols []sem.SymbolRecord, ref symbolRef, focus []sem.SymbolRecord) fieldsLeftAside {
	if len(focus) != 1 {
		return fieldsLeftAside{}
	}
	selected, aside := selectOverPythonFields(symbols, ref)
	if len(selected) != 1 || selected[0].ID != focus[0].ID {
		return fieldsLeftAside{}
	}
	left := fieldsLeftAside{OtherFieldsTotal: len(aside), onLine: ref.Name == ""}
	for _, symbol := range sortedBySource(aside) {
		if len(left.OtherFields) < asideFieldLimit {
			left.OtherFields = append(left.OtherFields, endpointForSymbol(symbol))
		}
	}
	return left
}

// note is the line that names the fields, or empty when there are none.
func (left fieldsLeftAside) note() string {
	if left.OtherFieldsTotal == 0 {
		return ""
	}
	return "Also " + left.list() + "; add --kind field to select " + left.pronoun() + "."
}

func (left fieldsLeftAside) list() string {
	names := make([]string, 0, len(left.OtherFields))
	for _, field := range left.OtherFields {
		names = append(names, termsafe.Line(fmt.Sprintf("%s (%s:%d)", endpointDisplayName(field), field.FilePath, field.StartLine)))
	}
	more := ""
	if omitted := left.OtherFieldsTotal - len(left.OtherFields); omitted > 0 {
		more = fmt.Sprintf(", +%d more", omitted)
	}
	shared := "of this name"
	if left.onLine {
		shared = "on this line"
	}
	return fmt.Sprintf("%d field%s %s: %s%s", left.OtherFieldsTotal, pluralSuffix(left.OtherFieldsTotal), shared, strings.Join(names, ", "), more)
}

func (left fieldsLeftAside) pronoun() string {
	if left.OtherFieldsTotal == 1 {
		return "it"
	}
	return "one"
}
