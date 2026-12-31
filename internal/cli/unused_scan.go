package cli

import (
	"context"
	"fmt"
	"path"
	"regexp"
	"slices"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/sem"
)

// The name scan of `unused`. It reads every text file of the repository once
// and looks for the names of the candidates, the definitions no relation uses.
// Every doubt is settled as a mention, which keeps a definition out of the
// unused list: a mention that is really a comment or another symbol of the
// same name costs a line in the answer, while a missed one would call used
// code unused.

// unusedCandidate is a definition with no recorded use outside tests.
type unusedCandidate struct {
	symbol       sem.SymbolRecord
	endpoint     neighborEndpoint
	callable     bool
	containers   []sem.SymbolRecord // innermost first
	externalBase string
	testUsed     bool
	inExported   bool // a member of an exported JavaScript or TypeScript class

	// Found by the scan.
	inspected   bool
	inTest      bool   // declared in test code only its source shows
	head        string // annotations and declaration up to the name
	implicit    string
	mention     *unusedMention
	unlisted    bool   // named in a file the index does not list
	dynamic     string // a name fragment written elsewhere, such as "visit_"
	testMention bool
}

type unusedScan struct {
	candidates []*unusedCandidate
	byName     map[string][]*unusedCandidate
	byPrefix   map[string][]*unusedCandidate
	byFile     map[string][]*unusedCandidate
	// named are the callables and types that share a name with a candidate,
	// by file: their declarations are not uses.
	named map[string][]sem.SymbolRecord
	// members are the symbols inside a candidate type, by file.
	members   map[string][]unusedMember
	testSpans map[string][][2]int
	pasted    map[string]bool // ## fragments already looked for
	files     map[string]sem.FileRecord
	skipped   []string
	unlisted  error
	// Facts exported needs.
	goMain   map[string]bool // Go files of package main
	packaged map[string]bool // directories that publish a Python package or a Rust library
}

type unusedMember struct {
	typeID     string
	start, end int
}

func newUnusedScan(snapshot sem.ProviderSnapshot, candidates []*unusedCandidate) *unusedScan {
	scan := &unusedScan{
		candidates: candidates, byName: map[string][]*unusedCandidate{}, byPrefix: map[string][]*unusedCandidate{},
		byFile: map[string][]*unusedCandidate{}, named: map[string][]sem.SymbolRecord{}, members: map[string][]unusedMember{},
		testSpans: map[string][][2]int{}, pasted: map[string]bool{}, files: map[string]sem.FileRecord{},
		goMain: map[string]bool{}, packaged: map[string]bool{},
	}
	types := map[string]bool{}
	for _, candidate := range candidates {
		name := unusedTextName(candidate.symbol)
		scan.byName[name] = append(scan.byName[name], candidate)
		scan.byFile[candidate.symbol.FilePath] = append(scan.byFile[candidate.symbol.FilePath], candidate)
		for index := 2; index < len(name)-1; index++ {
			if name[index] == '_' && strings.Trim(name[:index], "_") != "" {
				scan.byPrefix[name[:index+1]] = append(scan.byPrefix[name[:index+1]], candidate)
			}
		}
		if !candidate.callable {
			types[candidate.symbol.ID] = true
		}
	}
	tests := sem.TestScopedSymbolIDs(snapshot.Relations)
	for _, symbol := range snapshot.Symbols {
		if _, ok := tests[symbol.ID]; ok {
			scan.testSpans[symbol.FilePath] = append(scan.testSpans[symbol.FilePath], [2]int{symbol.StartLine, symbol.EndLine})
		}
		if types[symbol.ContainerID] {
			scan.members[symbol.FilePath] = append(scan.members[symbol.FilePath], unusedMember{symbol.ContainerID, symbol.StartLine, symbol.EndLine})
		}
		if len(scan.byName[unusedTextName(symbol)]) > 0 && (symbol.Kind == "function" || symbol.Kind == "method" || unusedTypeKinds[symbol.Kind]) {
			scan.named[symbol.FilePath] = append(scan.named[symbol.FilePath], symbol)
		}
	}
	for _, file := range snapshot.Files {
		scan.files[file.Path] = file
		if strings.HasSuffix(file.Path, "src/lib.rs") && (file.Path == "src/lib.rs" || strings.HasSuffix(file.Path, "/src/lib.rs")) {
			scan.packaged[strings.TrimSuffix(strings.TrimSuffix(file.Path, "src/lib.rs"), "/")] = true
		}
	}
	return scan
}

// run reads the files. The readers memoize what they return, so the scan works
// as their rewrite and returns nothing: a large repository is never held in
// memory whole.
func (scan *unusedScan) run(ctx context.Context, snapshot sem.ProviderSnapshot, worktree bool) error {
	if len(scan.candidates) == 0 {
		return nil
	}
	read, closeSource, err := openSnapshotLineReaderWith(ctx, snapshot, worktree, unusedScanMaxFileBytes, func(path string, lines []string) []string {
		scan.file(path, lines)
		return []string{}
	})
	if err != nil {
		return err
	}
	if closeSource != nil {
		defer closeSource()
	}
	paths := make([]string, 0, len(scan.files))
	for name := range scan.files {
		paths = append(paths, name)
	}
	sort.Strings(paths)
	// The index leaves out formats it does not know, such as assembly and
	// templates, and files an ignore rule excludes. Both can name a symbol.
	committed := !worktree && snapshot.Header.Commit != ""
	var listed []string
	if committed {
		listed, scan.unlisted = gitutil.ListFiles(ctx, snapshot.Header.RepoRoot, snapshot.Header.Commit)
	} else {
		listed, scan.unlisted = gitutil.ListWorktreeFiles(ctx, snapshot.Header.RepoRoot)
	}
	sort.Strings(listed)
	for _, name := range listed {
		if _, ok := scan.files[name]; !ok {
			paths = append(paths, name)
		}
	}
	for _, name := range paths {
		if err := ctx.Err(); err != nil {
			return err
		}
		_, indexed := scan.files[name]
		if !indexed && unusedProse(name, "") {
			continue
		}
		if _, ok := read(name); !ok && indexed {
			scan.skipped = append(scan.skipped, name)
		}
	}
	return nil
}

func (scan *unusedScan) warnings() []sem.ProviderWarning {
	var details []string
	if count := len(scan.skipped); count > 0 {
		shown := scan.skipped[:min(count, 5)]
		detail := fmt.Sprintf("%d indexed file%s not read (binary, unreadable or over %d MiB): %s", count, pluralSuffix(count), unusedScanMaxFileBytes>>20, strings.Join(shown, ", "))
		if count > len(shown) {
			detail += fmt.Sprintf(" (+%d more)", count-len(shown))
		}
		details = append(details, detail)
	}
	if scan.unlisted != nil {
		details = append(details, "Git could not list the files outside the index")
	}
	if len(details) == 0 {
		return nil
	}
	return []sem.ProviderWarning{{
		Code: unusedScanWarningCode, Severity: "warning",
		EffectScope:          sem.DiagnosticEffectScope(unusedScanWarningCode, ""),
		EffectOnCompleteness: "Some files were not searched for names, so a definition listed as unused may be named there",
		Detail:               strings.Join(details, "; "),
	}}
}

// unusedProse reports documentation: naming a symbol there does not use it.
func unusedProse(name, language string) bool {
	if language == "Markdown" {
		return true
	}
	switch strings.ToLower(path.Ext(name)) {
	case ".md", ".mdx", ".markdown", ".rst", ".adoc":
		return true
	}
	return false
}

// unusedTextName is the symbol's name as an identifier: a JavaScript private
// name is looked for without its #.
func unusedTextName(symbol sem.SymbolRecord) string { return strings.TrimPrefix(symbol.Name, "#") }

type tokenAt struct{ line, column int }

// file scans one file.
func (scan *unusedScan) file(name string, lines []string) {
	record, indexed := scan.files[name]
	language := record.Language
	scan.manifest(name, lines)
	if language == "Go" {
		for _, line := range lines {
			if strings.HasPrefix(line, "package ") {
				scan.goMain[name] = strings.TrimSpace(strings.SplitN(strings.TrimPrefix(line, "package "), "//", 2)[0]) == "main"
				break
			}
		}
	}
	// The declarations of the names looked for, by the position of the name.
	declared := map[tokenAt][]sem.SymbolRecord{}
	declaredAt := map[string]tokenAt{}
	for _, symbol := range scan.named[name] {
		if at, ok := declarationToken(lines, symbol); ok {
			declared[at] = append(declared[at], symbol)
			declaredAt[symbol.ID] = at
		}
	}
	var testLines []bool
	if language == "Rust" {
		testLines = rustTestLines(lines)
	}
	for _, candidate := range scan.byFile[name] {
		if at, ok := declaredAt[candidate.symbol.ID]; ok {
			candidate.inspect(lines, at)
			candidate.inTest = testLines != nil && testLines[at.line-1] || rustTestOnly.MatchString(candidate.head) && language == "Rust"
			if count := len(candidate.containers); count > 0 {
				if start := candidate.containers[count-1].StartLine; 0 < start && start <= len(lines) {
					candidate.inExported = exportWord.MatchString(lines[start-1])
				}
			}
		}
	}
	if unusedProse(name, language) {
		return
	}
	testFile := isConventionalTestPath(name)
	comments := newCommentLines(name, language)
	pastes := strings.HasPrefix(language, "C") || strings.HasPrefix(language, "Objective-C")
	for index, line := range lines {
		number := index + 1
		if comments.skip(lines, index) {
			continue
		}
		if pastes && strings.Contains(line, "##") {
			scan.pastedNames(line)
		}
		forEachIdentifier(line, func(column int, token string) {
			if strings.HasSuffix(token, "_") {
				for _, candidate := range scan.byPrefix[token] {
					candidate.dynamic = token
				}
				delete(scan.byPrefix, token)
			}
			waiting := scan.byName[token]
			if len(waiting) == 0 {
				return
			}
			test := testFile || testLines != nil && testLines[index] || inSpans(scan.testSpans[name], number)
			at := tokenAt{number, column}
			remaining := waiting[:0]
			for _, candidate := range waiting {
				if candidate.testMention && test || scan.ownMention(candidate, name, line, at, declaredAt, declared[at]) {
					remaining = append(remaining, candidate)
					continue
				}
				switch {
				case test:
					candidate.testMention = true
					remaining = append(remaining, candidate)
				case indexed:
					candidate.mention = &unusedMention{FilePath: name, Line: number}
				default:
					candidate.unlisted = true
				}
			}
			if len(remaining) == 0 {
				delete(scan.byName, token)
			} else {
				scan.byName[token] = remaining
			}
		})
	}
}

var pastedFragment = regexp.MustCompile(`##\s*(\w+)`)

// pastedNames handles the C macros that build a name with ##. A fragment
// ending in _ is found as a prefix like any other; this finds the names a
// fragment starting with _ ends or, between two pastes, stands inside.
func (scan *unusedScan) pastedNames(line string) {
	for _, match := range pastedFragment.FindAllStringSubmatch(line, -1) {
		fragment := match[1]
		if len(fragment) < 3 || fragment[0] != '_' || scan.pasted[fragment] {
			continue
		}
		scan.pasted[fragment] = true
		for _, candidate := range scan.candidates {
			name := candidate.symbol.Name
			if candidate.symbol.Language == "C" && (strings.HasSuffix(name, fragment) || strings.HasSuffix(fragment, "_") && strings.Contains(name, fragment)) {
				candidate.dynamic = fragment
			}
		}
	}
}

// ownMention reports whether the token at `at` is part of the candidate itself
// or a declaration, rather than a use of it.
func (scan *unusedScan) ownMention(candidate *unusedCandidate, file, line string, at tokenAt, declaredAt map[string]tokenAt, declared []sem.SymbolRecord) bool {
	symbol := candidate.symbol
	for _, other := range declared {
		if other.ID == symbol.ID || sameDeclaration(candidate, other) {
			return true
		}
	}
	if file == symbol.FilePath {
		if name, ok := declaredAt[symbol.ID]; ok && at.line > name.line {
			if at.line < symbol.EndLine {
				return true
			}
			// Text after the closing brace is outside the definition.
			if at.line == symbol.EndLine && !strings.Contains(line[:at.column], "}") {
				return true
			}
		}
	}
	if !candidate.callable {
		for _, member := range scan.members[file] {
			if member.typeID == symbol.ID && member.start <= at.line && at.line <= member.end {
				return true
			}
		}
		if symbol.Language == "Rust" && rustImplSelf(line, at.column, symbol.Name) {
			return true
		}
	}
	return symbol.Language == "C" && cPrototype(line, at.column+len(symbol.Name))
}

// sameDeclaration reports whether declaring other says nothing about a use of
// the candidate: another function of the name, an overload, or in C any other
// definition. A method of the name in another type is left as a mention, since
// it may be the interface the candidate is called through.
func sameDeclaration(candidate *unusedCandidate, other sem.SymbolRecord) bool {
	symbol := candidate.symbol
	switch {
	case symbol.Language == "C" && other.Language == "C":
		return true
	case symbol.Kind == "function":
		return other.Kind == "function"
	default:
		return other.Kind == symbol.Kind && other.ContainerID == symbol.ContainerID && symbol.ContainerID != ""
	}
}

// declarationToken finds the name in its own declaration: its first occurrence
// in the symbol's lines that is not an annotation's.
func declarationToken(lines []string, symbol sem.SymbolRecord) (tokenAt, bool) {
	for number := max(symbol.StartLine, 1); number <= min(symbol.EndLine, len(lines)); number++ {
		line := lines[number-1]
		trimmed := strings.TrimSpace(line)
		if number < symbol.EndLine && (strings.HasPrefix(trimmed, "@") && !strings.Contains(trimmed, " ") || strings.HasPrefix(trimmed, "//")) {
			continue
		}
		found := tokenAt{}
		forEachIdentifier(line, func(column int, token string) {
			if found.line == 0 && token == unusedTextName(symbol) {
				found = tokenAt{number, column}
			}
		})
		if found.line > 0 {
			return found, true
		}
	}
	return tokenAt{}, false
}

// forEachIdentifier calls visit with the byte column and text of every
// identifier in line. A `$` belongs to JavaScript and PHP names and separates
// words in shell and string templates, so such a word is reported whole and in
// parts.
func forEachIdentifier(line string, visit func(column int, token string)) {
	for index := 0; index < len(line); {
		character, size := utf8.DecodeRuneInString(line[index:])
		if !identifierRune(character) {
			index += size
			continue
		}
		start := index
		for index < len(line) {
			character, size = utf8.DecodeRuneInString(line[index:])
			if !identifierRune(character) {
				break
			}
			index += size
		}
		word := line[start:index]
		visit(start, word)
		if !strings.Contains(word, "$") {
			continue
		}
		part := start
		for offset := 0; offset <= len(word); offset++ {
			if offset == len(word) || word[offset] == '$' {
				if start+offset > part {
					visit(part, line[part:start+offset])
				}
				part = start + offset + 1
			}
		}
	}
}

func identifierRune(character rune) bool {
	if character < utf8.RuneSelf {
		return character == '_' || character == '$' || 'a' <= character && character <= 'z' || 'A' <= character && character <= 'Z' || '0' <= character && character <= '9'
	}
	return character != utf8.RuneError && (unicode.IsLetter(character) || unicode.IsDigit(character) || unicode.IsMark(character))
}

func inSpans(spans [][2]int, line int) bool {
	return slices.ContainsFunc(spans, func(span [2]int) bool { return span[0] <= line && line <= span[1] })
}

// commentLines finds lines that hold only a comment. Text after code on a line
// is read as code, and so is a block comment that never ends.
type commentLines struct {
	slash, hash bool
	until       int // the last line of the block comment being skipped
}

func newCommentLines(name, language string) *commentLines {
	comments := &commentLines{}
	switch language {
	case "C", "C#", "C++", "CSS", "Dart", "Go", "Groovy", "Java", "JavaScript", "Kotlin", "Objective-C", "Objective-C++", "Protocol Buffers", "Rust", "Scala", "Swift", "TypeScript":
		comments.slash = true
	case "Bash", "Make", "Python", "Ruby", "TOML", "YAML", "Zsh":
		comments.hash = true
	}
	return comments
}

func (comments *commentLines) skip(lines []string, index int) bool {
	if index <= comments.until && comments.until > 0 {
		return true
	}
	line := strings.TrimSpace(lines[index])
	if comments.hash {
		return strings.HasPrefix(line, "#")
	}
	if !comments.slash {
		return false
	}
	if strings.HasPrefix(line, "//") {
		// Compiler directives name functions: //go:linkname, //export.
		return !strings.HasPrefix(line, "//go:") && !strings.HasPrefix(line, "//export ")
	}
	if !strings.HasPrefix(line, "/*") {
		return false
	}
	for end := index; end < len(lines); end++ {
		text := lines[end]
		if end == index {
			text = strings.TrimSpace(text)[2:]
		}
		if at := strings.Index(text, "*/"); at >= 0 {
			if strings.TrimSpace(text[at+2:]) != "" {
				// Code follows on the closing line: skip up to it.
				comments.until = end - 1
				return end > index
			}
			comments.until = end
			return true
		}
	}
	return false
}

// rustTestLines marks the lines of `#[cfg(test)] mod`, up to the brace that
// closes it at the attribute's indentation.
func rustTestLines(lines []string) []bool {
	var marked []bool
	for index := 0; index < len(lines); index++ {
		line := lines[index]
		if !strings.HasPrefix(strings.TrimSpace(line), "#[cfg(test)]") {
			continue
		}
		indent := line[:strings.Index(line, "#")]
		head := index
		for head < len(lines)-1 && strings.HasPrefix(strings.TrimSpace(lines[head]), "#[") && !strings.Contains(lines[head], "mod ") {
			head++
		}
		if !strings.Contains(lines[head], "mod ") || !strings.HasSuffix(strings.TrimSpace(lines[head]), "{") {
			continue
		}
		end := head + 1
		for end < len(lines) && strings.TrimRight(lines[end], " \t") != indent+"}" {
			end++
		}
		if end == len(lines) {
			continue
		}
		if marked == nil {
			marked = make([]bool, len(lines))
		}
		for at := index; at <= end; at++ {
			marked[at] = true
		}
		index = end
	}
	return marked
}

var rustImplLine = regexp.MustCompile(`^\s*(?:unsafe\s+)?impl\b`)

// rustImplSelf reports whether the name at column is the type an impl block is
// for: `impl Name`, `impl<T> Name<T>` or `impl Trait for Name`.
func rustImplSelf(line string, column int, name string) bool {
	if !rustImplLine.MatchString(line) {
		return false
	}
	before, after := strings.TrimSpace(line[:column]), strings.TrimSpace(line[column+len(name):])
	if after != "" && after[0] != '<' && after[0] != '{' && !strings.HasPrefix(after, "where") {
		return false
	}
	if strings.HasSuffix(before, " for") {
		return true
	}
	// Without a trait: nothing but the block's own parameters precede it.
	return !strings.Contains(after, " for ") && (strings.HasSuffix(before, "impl") || strings.HasPrefix(strings.TrimPrefix(before, "unsafe "), "impl<") && strings.HasSuffix(before, ">"))
}

var cPrototypeTail = regexp.MustCompile(`^\s*\([^;{}]*\)[^;{}()=]*;\s*(?:(?://|/\*).*)?$`)

// cPrototype reports a one-line declaration of a static function.
func cPrototype(line string, afterName int) bool {
	return strings.HasPrefix(strings.TrimSpace(line), "static ") && !strings.Contains(line[:afterName], "=") && cPrototypeTail.MatchString(line[afterName:])
}
