package sem

// Haskell call-site extraction. Haskell applies functions by juxtaposition —
// `fn arg1 arg2`, `Mod.fn arg`, `fn $ arg`, `x |> ...` has no parentheses at
// all — so the generic `name(` scanner sees almost no Haskell call sites. A
// dedicated scanner uses what a Haskell call site does carry: a qualified
// application `Alias.fn args` names the target module through the file's
// `import qualified ... as Alias` declarations (and a module's source file
// follows the dotted path by convention: Distribution/Simple/Configure.hs
// defines Distribution.Simple.Configure), and a bare `fn args` application can
// be matched against the enclosing file's own top-level bindings or its
// imports. Haskell also has lexical noise the generic stripper does not know:
// `--` line comments share their dashes with operators (`-->` is an operator,
// not a comment), `{- -}` block comments nest, and `'` serves character
// literals, primed identifiers (`foo'`), and Template Haskell quotes at once.
// Everything here is gated to Language == "Haskell" so no other language's
// extraction shifts.

import (
	"regexp"

	"strings"
)

var (
	// Uppercase-rooted dotted qualifier ending in a lowercase value name:
	// `Mod.fn`, `Mod.Sub.fn`. An Uppercase terminal is a constructor or module
	// reference, not a value, and is deliberately not matched.
	haskellQualifiedRe = regexp.MustCompile(`([A-Z][A-Za-z0-9_']*(?:\.[A-Z][A-Za-z0-9_']*)*)\.([a-z_][A-Za-z0-9_']*)`)
	// Anchored variant used when only a match at the start of the slice matters:
	// unanchored FindStringSubmatchIndex would scan to the next qualified name
	// anywhere ahead (potentially to EOF) before the caller discards it for not
	// starting at 0. Anchoring makes the negative case O(1) and is otherwise
	// identical (the caller already requires m[0] == 0).
	haskellQualifiedAnchoredRe = regexp.MustCompile(`^([A-Z][A-Za-z0-9_']*(?:\.[A-Z][A-Za-z0-9_']*)*)\.([a-z_][A-Za-z0-9_']*)`)
	haskellIdentRe             = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_']*`)
	haskellModuleRe            = regexp.MustCompile(`[A-Z][A-Za-z0-9_']*(?:\.[A-Z][A-Za-z0-9_']*)*`)
	haskellLowerRe             = regexp.MustCompile(`\b[a-z_][A-Za-z0-9_']*`)
	haskellImportRe            = regexp.MustCompile(`(?m)^import[ \t]`)
	// The first identifier after a `let` keyword is always the name being
	// bound (a value/function binding LHS or a do/list-comp `let`), never a
	// call. Requiring whitespace after `let` avoids matching primed names such
	// as `let'`; the brace form `let { name = ... }` puts a `{` between the
	// keyword and the leading binder, so it needs its own pattern.
	haskellLetBinderRe      = regexp.MustCompile(`\blet[ \t\r\n]+([a-z_][A-Za-z0-9_']*)`)
	haskellLetBraceBinderRe = regexp.MustCompile(`\blet[ \t\r\n]*\{[ \t\r\n]*([a-z_][A-Za-z0-9_']*)`)
	// Subsequent bindings in a single-line group are `; name =` (let/where) or
	// `; name <-` (do-bind); both bind name. The `=` guard excludes `==`.
	haskellSemiBinderRe = regexp.MustCompile(`;[ \t]*([a-z_][A-Za-z0-9_']*)[ \t]*(?:<-|=(?:[^=]|$))`)
	// A let/where group's pattern LHS runs from the keyword up to its binding
	// `=` and is entirely binders, so every lowercase identifier in that chunk
	// is a bound name — covering tuple/list/constructor destructuring
	// (`let (a, render) = ...`, `let [g] = ...`, `let (Just x) = ...`) that the
	// single-leading-identifier patterns above cannot reach. `[^=\n]` keeps the
	// chunk on one line and stops before the binding `=`.
	haskellLetPatternBinderRe = regexp.MustCompile(`\b(?:let|where)\b([^=\n]*)=`)
	// A `;`-separated continuation of a let/where group (`; (a, b) = ...`) with
	// the same whole-chunk-is-binders rule. `[^=\n<]` also excludes a
	// `;`-separated do-bind (`; x <- ...`), whose LHS is handled by the do-bind
	// pattern.
	haskellSemiPatternBinderRe = regexp.MustCompile(`;([^=\n<]*)=(?:[^=]|$)`)
)

// haskellKeyword reports Haskell reserved words. `_` is included: it matches
// the identifier syntax but is a wildcard, never a callable.
func haskellKeyword(word string) bool {
	switch word {
	case "case", "class", "data", "default", "deriving", "do", "else",
		"foreign", "if", "import", "in", "infix", "infixl", "infixr",
		"instance", "let", "module", "newtype", "of", "then", "type",
		"where", "_":
		return true
	}
	return false
}

func isHaskellIdentByte(b byte) bool {
	return b == '_' || b == '\'' ||
		(b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z') || (b >= '0' && b <= '9')
}

// isHaskellSymbolByte reports Haskell operator-symbol characters. A `--` run
// is a comment only when it is not glued to these on either side (`-->`,
// `!--` are operators), and binder-head terminators (`=`, `|`, `->`, `<-`,
// `::`) only count when they stand alone as a full operator token.
func isHaskellSymbolByte(b byte) bool {
	switch b {
	case '!', '#', '$', '%', '&', '*', '+', '.', '/', '<', '=', '>', '?',
		'@', '\\', '^', '|', '~', ':', '-':
		return true
	}
	return false
}

// stripHaskellCodeText masks the Haskell syntaxes whose payloads must never
// register as call sites: `--` line comments (only when the dash run is not
// part of an operator), `{- -}` block comments (which nest; pragmas
// `{-# ... #-}` are a special case of the same shape), `"..."` string
// literals (backslash escapes and string gaps), `'c'` character literals (a
// `'` trailing an identifier is a primed name, a `'` before an identifier is
// a Template Haskell quote — both are left alone), and CPP directive lines
// (`#if`, `#define` at column 0). String and character quotes themselves are
// kept so a masked literal still reads as an argument in application
// position. Newlines are preserved so offsets keep line context.
func stripHaskellCodeText(content string) string {
	bytes := []byte(content)
	for i := 0; i < len(bytes); i++ {
		switch bytes[i] {
		case '{':
			if i+1 >= len(bytes) || bytes[i+1] != '-' {
				continue
			}
			depth := 1
			j := i + 2
			for j < len(bytes) && depth > 0 {
				if j+1 < len(bytes) && bytes[j] == '{' && bytes[j+1] == '-' {
					depth++
					j += 2
					continue
				}
				if j+1 < len(bytes) && bytes[j] == '-' && bytes[j+1] == '}' {
					depth--
					j += 2
					continue
				}
				j++
			}
			maskBytes(bytes, i, j)
			i = j - 1
		case '-':
			if i+1 >= len(bytes) || bytes[i+1] != '-' {
				continue
			}
			if i > 0 && isHaskellSymbolByte(bytes[i-1]) {
				continue // `!--`, `<--`: part of an operator, not a comment
			}
			j := i + 2
			for j < len(bytes) && bytes[j] == '-' {
				j++
			}
			if j < len(bytes) && isHaskellSymbolByte(bytes[j]) {
				continue // `-->`: an operator, not a comment
			}
			for j < len(bytes) && bytes[j] != '\n' {
				j++
			}
			maskBytes(bytes, i, j)
			i = j - 1
		case '"':
			j := i + 1
			for j < len(bytes) {
				if bytes[j] == '\\' {
					j += 2 // escapes and string gaps (`\<newline>...\`)
					continue
				}
				if bytes[j] == '"' {
					break
				}
				j++
			}
			if j >= len(bytes) {
				j = len(bytes)
			}
			maskBytes(bytes, i+1, j) // keep the quotes: a literal is an argument
			i = j
		case '\'':
			if i > 0 && isHaskellIdentByte(bytes[i-1]) {
				continue // primed identifier `foo'` — part of the name
			}
			if i+2 < len(bytes) && bytes[i+1] == '\\' {
				// Escaped character literal: '\n', '\'', '\\', '\123', '\xFF'.
				j := i + 2
				for j < len(bytes) && j-i <= 6 && bytes[j] != '\'' && bytes[j] != '\n' {
					j++
				}
				if j < len(bytes) && bytes[j] == '\'' {
					maskBytes(bytes, i+1, j)
					i = j
				}
			} else if i+2 < len(bytes) && bytes[i+1] != '\'' && bytes[i+2] == '\'' {
				maskBytes(bytes, i+1, i+2)
				i += 2
			}
			// Otherwise a Template Haskell quote (`'name`, `''Type`) — leave it.
		case '#':
			if i == 0 || bytes[i-1] == '\n' {
				j := i + 1
				for j < len(bytes) && bytes[j] != '\n' {
					j++
				}
				maskBytes(bytes, i, j)
				i = j - 1
			}
		}
	}
	return string(bytes)
}

// haskellFileImports is what one Haskell file's import section says about
// name resolution: qualifier aliases (`import qualified D.S.Utils as Utils`
// makes `Utils.fn` mean `D.S.Utils.fn`; any imported module is also usable as
// its own full-path qualifier), explicitly imported unqualified names
// (`import D.Parsec (simpleParsec)`), and open imports (`import D.S.Utils`
// with no list — every export arrives unqualified, names unknowable).
type haskellFileImports struct {
	aliases       map[string]string
	explicitNames map[string][]string
	openModules   []string
}

// haskellImports parses the import declarations of a Haskell file. Layout
// makes each declaration start with `import` at column zero; an explicit list
// may span lines inside its parentheses.
func haskellImports(content string) haskellFileImports {
	stripped := stripHaskellCodeText(content)
	imports := haskellFileImports{
		aliases:       map[string]string{},
		explicitNames: map[string][]string{},
	}
	for _, loc := range haskellImportRe.FindAllStringIndex(stripped, -1) {
		i := skipHaskellSpace(stripped, loc[1])
		qualified := false
		if strings.HasPrefix(stripped[i:], "qualified") {
			qualified = true
			i = skipHaskellSpace(stripped, i+len("qualified"))
		}
		module := haskellModuleRe.FindString(stripped[i:])
		if module == "" || !strings.HasPrefix(stripped[i:], module) {
			continue
		}
		i += len(module)
		imports.aliases[module] = module
		hiding := false
		list := ""
		for {
			i = skipHaskellSpace(stripped, i)
			if i < len(stripped) && stripped[i] == '(' {
				if i == strings.LastIndexByte(stripped[:i], '\n')+1 {
					// A `(` at column 0 is a new top-level declaration
					// (an operator binding), not this import's list.
					break
				}
				start := i
				depth := 0
				for i < len(stripped) {
					if stripped[i] == '(' {
						depth++
					} else if stripped[i] == ')' {
						depth--
						if depth == 0 {
							i++
							break
						}
					}
					i++
				}
				list = stripped[start:i]
				continue
			}
			word := haskellIdentRe.FindString(stripped[i:])
			if word == "" || !strings.HasPrefix(stripped[i:], word) {
				break
			}
			switch word {
			case "qualified":
				qualified = true
			case "hiding":
				hiding = true
			case "as":
				i = skipHaskellSpace(stripped, i+len(word))
				alias := haskellModuleRe.FindString(stripped[i:])
				if alias == "" || !strings.HasPrefix(stripped[i:], alias) {
					word = ""
					break
				}
				imports.aliases[alias] = module
				i += len(alias)
				continue
			default:
				word = ""
			}
			if word == "" {
				break
			}
			i += len(word)
		}
		if qualified {
			continue
		}
		if list != "" && !hiding {
			for _, name := range haskellLowerRe.FindAllString(list, -1) {
				if !haskellKeyword(name) {
					imports.explicitNames[name] = append(imports.explicitNames[name], module)
				}
			}
			continue
		}
		// No list (or a hiding list): an open import — every export of the
		// module (minus the hidden names) arrives unqualified.
		imports.openModules = append(imports.openModules, module)
	}
	return imports
}

func skipHaskellSpace(s string, i int) int {
	for i < len(s) && (s[i] == ' ' || s[i] == '\t' || s[i] == '\n' || s[i] == '\r') {
		i++
	}
	return i
}
