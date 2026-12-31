package cli

import (
	"context"
	"fmt"
	"go/token"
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
	broken       bool // its file did not parse cleanly

	// Found by the scan.
	inspected   bool
	inTest      bool   // declared in test code only its source shows
	head        string // annotations and declaration up to the name
	implicit    string
	annotated   bool // implicit because of a decorator, attribute or directive
	mention     *unusedMention
	unlisted    bool   // named in a file the index does not list
	dynamic     string // a name fragment written elsewhere, such as "visit_"
	testMention bool
}

type unusedScan struct {
	candidates []*unusedCandidate
	byName     map[string]*unusedWaiting
	// prefixes and suffixes are the parts of names built at run time or by a
	// macro that are written out: "visit_" + kind, f"{name}_view", x##Impl.
	prefixes, suffixes map[string]bool
	byFile             map[string][]*unusedCandidate
	// named are the callables and types that share a name with a candidate,
	// by file: their declarations are not uses.
	named map[string][]sem.SymbolRecord
	// members are the symbols inside a candidate type, by file.
	members   map[string][]unusedMember
	testSpans map[string][][2]int
	files     map[string]sem.FileRecord
	skipped   []string
	unlisted  error
	subdir    string // the scanned directory, when it is not the whole repository
	// Facts exported needs.
	goMain   map[string]bool // Go files of package main
	packaged map[string]bool // directories that publish a Python package or a Rust library
}

type unusedMember struct {
	typeID     string
	start, end int
}

// unusedWaiting holds the candidates of one name still without a mention
// outside tests. A declaration of the name is not a use of any function, nor
// in C of anything, so those are passed over together.
type unusedWaiting struct {
	functions, c, others []*unusedCandidate
}

func (waiting *unusedWaiting) list(candidate *unusedCandidate) *[]*unusedCandidate {
	switch {
	case candidate.symbol.Language == "C":
		return &waiting.c
	case candidate.symbol.Kind == "function":
		return &waiting.functions
	}
	return &waiting.others
}

func newUnusedScan(snapshot sem.ProviderSnapshot, candidates []*unusedCandidate) *unusedScan {
	scan := &unusedScan{
		candidates: candidates, byName: map[string]*unusedWaiting{}, prefixes: map[string]bool{}, suffixes: map[string]bool{},
		byFile: map[string][]*unusedCandidate{}, named: map[string][]sem.SymbolRecord{}, members: map[string][]unusedMember{},
		testSpans: map[string][][2]int{}, files: map[string]sem.FileRecord{},
		goMain: map[string]bool{}, packaged: map[string]bool{},
	}
	types := map[string]bool{}
	for _, candidate := range candidates {
		name := unusedTextName(candidate.symbol)
		if scan.byName[name] == nil {
			scan.byName[name] = &unusedWaiting{}
		}
		list := scan.byName[name].list(candidate)
		*list = append(*list, candidate)
		scan.byFile[candidate.symbol.FilePath] = append(scan.byFile[candidate.symbol.FilePath], candidate)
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
		if scan.byName[unusedTextName(symbol)] != nil && (symbol.Kind == "function" || symbol.Kind == "method" || unusedTypeKinds[symbol.Kind]) {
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
		scan.file(ctx, path, lines)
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
	commit := snapshot.Header.Commit
	if worktree {
		commit = ""
	}
	listed, err := sem.ListRepoFiles(ctx, snapshot.Header.RepoRoot, commit)
	scan.unlisted = err
	if err == nil {
		// A failure here only loses the note that a subdirectory was scanned.
		scan.subdir, _ = gitutil.RepoPrefix(ctx, snapshot.Header.RepoRoot)
	}
	sort.Slice(listed, func(left, right int) bool { return listed[left].Path < listed[right].Path })
	for _, file := range listed {
		if _, ok := scan.files[file.Path]; ok || unusedProse(file.Path, "") {
			continue
		}
		if file.Size > unusedScanMaxFileBytes {
			scan.skipped = append(scan.skipped, file.Path)
			continue
		}
		paths = append(paths, file.Path)
	}
	for _, name := range paths {
		// A binary file outside the index is not text that names anything.
		if _, ok := read(name); !ok && scan.files[name].Path != "" {
			scan.skipped = append(scan.skipped, name)
		}
		if err := ctx.Err(); err != nil {
			return err
		}
	}
	scan.settleFragments()
	return nil
}

// settleFragments finds the candidates whose name starts or ends with a part
// written out next to something filled in.
func (scan *unusedScan) settleFragments() {
	for _, candidate := range scan.candidates {
		name := unusedTextName(candidate.symbol)
		// Go can look up nothing by a built name but an exported method.
		if candidate.symbol.Language == "Go" && (candidate.symbol.Kind != "method" || !token.IsExported(name)) {
			continue
		}
		for index := len(name) - 1; index >= 2 && candidate.dynamic == ""; index-- {
			// A part ends where a word does: at _, a digit or a capital.
			if boundary := name[index] == '_' || name[index-1] == '_' || 'A' <= name[index] && name[index] <= 'Z' || '0' <= name[index] && name[index] <= '9'; !boundary {
				continue
			}
			if scan.prefixes[name[:index]] {
				candidate.dynamic = name[:index]
			} else if scan.suffixes[name[index:]] {
				candidate.dynamic = name[index:]
			}
		}
	}
}

func (scan *unusedScan) warnings() []sem.ProviderWarning {
	var details []string
	if count := len(scan.skipped); count > 0 {
		shown := scan.skipped[:min(count, 5)]
		detail := fmt.Sprintf("%d file%s not read (binary, unreadable or over %d MiB): %s", count, pluralSuffix(count), unusedScanMaxFileBytes>>20, strings.Join(shown, ", "))
		if count > len(shown) {
			detail += fmt.Sprintf(" (+%d more)", count-len(shown))
		}
		details = append(details, detail)
	}
	if scan.unlisted != nil {
		details = append(details, "the files outside the index could not be listed safely")
	}
	if scan.subdir != "" {
		details = append(details, "only "+scan.subdir+" was searched; to count uses in the rest of the repository, run at its top level with --in")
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
	extension := strings.ToLower(path.Ext(name))
	// MDX imports and calls code.
	if language == "Markdown" && extension != ".mdx" {
		return true
	}
	switch extension {
	case ".md", ".markdown", ".rst", ".adoc":
		return true
	}
	return false
}

// unusedTextName is the symbol's name as an identifier: a JavaScript private
// name is looked for without its #.
func unusedTextName(symbol sem.SymbolRecord) string { return strings.TrimPrefix(symbol.Name, "#") }

type tokenAt struct{ line, column int }

// file scans one file.
func (scan *unusedScan) file(ctx context.Context, name string, lines []string) {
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
	var impls []rustImpl
	if language == "Rust" && len(scan.byFile[name]) > 0 {
		impls = rustImpls(lines)
	}
	exports := ""
	if (language == "JavaScript" || language == "TypeScript") && len(scan.byFile[name]) > 0 {
		exports = strings.Join(moduleExports.FindAllString(strings.Join(lines, "\n"), -1), "\n")
	}
	for _, candidate := range scan.byFile[name] {
		if at, ok := declaredAt[candidate.symbol.ID]; ok {
			candidate.inspect(lines, at, impls)
			candidate.inTest = testLines != nil && testLines[at.line-1] || rustTestOnly.MatchString(candidate.head) && language == "Rust"
			if count := len(candidate.containers); count > 0 {
				if start := candidate.containers[count-1].StartLine; 0 < start && start <= len(lines) {
					candidate.inExported = exportWord.MatchString(lines[start-1]) || wordIn(exports, candidate.containers[count-1].Name)
				}
			}
		}
	}
	if unusedProse(name, language) {
		return
	}
	testFile := isConventionalTestPath(name)
	comments := newCommentLines(name, language)
	if language == "Go" && slices.Contains(lines, `import "C"`) {
		// The comment above it is C code that calls functions.
		comments.slash = false
	}
	for index, line := range lines {
		if index&1023 == 0 && ctx.Err() != nil {
			return
		}
		if comments.skip(lines, index) {
			continue
		}
		number := index + 1
		test := testFile || testLines != nil && testLines[index]
		use := func(column int, token string) {
			waiting := scan.byName[token]
			if waiting == nil {
				return
			}
			at := tokenAt{number, column}
			declaresFunction, declaresC := false, false
			for _, symbol := range declared[at] {
				declaresFunction = declaresFunction || symbol.Kind == "function"
				declaresC = declaresC || symbol.Language == "C"
			}
			test := test || inSpans(scan.testSpans[name], number)
			visit := func(list *[]*unusedCandidate) {
				remaining := (*list)[:0]
				for _, candidate := range *list {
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
				*list = remaining
			}
			if !declaresFunction {
				visit(&waiting.functions)
			}
			if !declaresC {
				visit(&waiting.c)
			}
			visit(&waiting.others)
			if len(waiting.functions)+len(waiting.c)+len(waiting.others) == 0 {
				delete(scan.byName, token)
			}
		}
		forEachIdentifier(line, func(column int, token string) {
			scan.fragment(line, column, token)
			use(column, token)
			// In "\nrun()" the word is run, not nrun.
			if column > 0 && line[column-1] == '\\' && len(token) > 1 {
				use(column+1, token[1:])
			}
		})
		// A dashed word can be the name with its underscores replaced.
		if strings.Contains(line, "-") {
			for _, span := range dashedWord.FindAllStringIndex(line, -1) {
				use(span[0], strings.ReplaceAll(line[span[0]:span[1]], "-", "_"))
			}
		}
	}
}

var (
	dashedWord  = regexp.MustCompile(`[A-Za-z_]\w*(?:-\w+)+`)
	filledAfter = regexp.MustCompile("^(?:\\s*##|#?\\$?\\{|%[sdvq@]|[\"'`]\\s*(?:\\+|\\.\\.?\\s|<>|%|\\.format))")
	// What stands before a word that ends a filled-in name.
	filledBefore = regexp.MustCompile("(?:##\\s*|\\}|%[sdvq@]|\\+\\s*[fbrFBR]?[\"'`])$")
)

// fragment records a word written directly before or after a filled-in part.
func (scan *unusedScan) fragment(line string, column int, token string) {
	if len(token) < 2 {
		return
	}
	if token[len(token)-1] == '_' {
		scan.prefixes[token] = true
	} else if end := column + len(token); end < len(line) && strings.IndexByte("#{$%\"'` ", line[end]) >= 0 && filledAfter.MatchString(line[end:]) {
		scan.prefixes[token] = true
	}
	if column == 0 {
		return
	}
	switch line[column-1] {
	case '#', '}', '"', '\'', '`', ' ', 's', 'd', 'v', 'q', '@':
		if filledBefore.MatchString(line[max(0, column-16):column]) {
			scan.suffixes[token] = true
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
	if file == symbol.FilePath && !candidate.broken {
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
	until       int  // the last line of the block comment being skipped
	open        bool // a block comment was found not to end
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
		// #{ opens a value in a Python or Ruby string.
		return strings.HasPrefix(line, "#") && !strings.HasPrefix(line, "#{")
	}
	if !comments.slash {
		return false
	}
	if strings.HasPrefix(line, "//") {
		// Compiler directives name functions: //go:linkname, //export.
		return !strings.HasPrefix(line, "//go:") && !strings.HasPrefix(line, "//export ")
	}
	if comments.open || !strings.HasPrefix(line, "/*") {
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
	comments.open = true
	return false
}

// rustTestLines marks the lines of `#[cfg(test)] mod`, up to the brace that
// closes it at the attribute's indentation.
func rustTestLines(lines []string) []bool {
	var marked []bool
	open := map[string]bool{} // indentations with no closing brace left
	for index := 0; index < len(lines); index++ {
		line := lines[index]
		if !strings.HasPrefix(strings.TrimSpace(line), "#[cfg(test)]") {
			continue
		}
		indent := line[:strings.Index(line, "#")]
		if open[indent] {
			continue
		}
		head := index
		for head < len(lines)-1 && strings.HasPrefix(strings.TrimSpace(lines[head]), "#[") && !strings.Contains(lines[head], "mod ") {
			head++
		}
		if !strings.Contains(lines[head], "mod ") || !strings.HasSuffix(strings.TrimSpace(lines[head]), "{") {
			continue
		}
		end := head + 1
		for end < len(lines) && !rustModuleEnd(lines[end], indent) {
			end++
		}
		if end == len(lines) {
			open[indent] = true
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

// rustModuleEnd reports a closing brace at indent, alone or before a comment.
func rustModuleEnd(line, indent string) bool {
	rest, ok := strings.CutPrefix(line, indent+"}")
	rest = strings.TrimSpace(rest)
	return ok && (rest == "" || strings.HasPrefix(rest, "//"))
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

// moduleExports are the statements that export a name declared elsewhere.
var moduleExports = regexp.MustCompile(`\bexport\s*\{[^}]*\}|\bexport\s+default\s+[^;\n]*|\bmodule\.exports[^=;\n]*=\s*(?:\{[^}]*\}|[^;\n]*)|\bexports\.[^;\n]*`)

func wordIn(text, word string) bool {
	found := false
	forEachIdentifier(text, func(_ int, token string) { found = found || token == word })
	return found
}

// cPrototype reports a one-line declaration of a static function. The
// parameter list must end the declaration: anything after it, such as
// __attribute__((constructor)), can say who calls the function.
func cPrototype(line string, afterName int) bool {
	rest := strings.TrimSpace(line[afterName:])
	if !strings.HasPrefix(strings.TrimSpace(line), "static ") || strings.Contains(line[:afterName], "=") || !strings.HasPrefix(rest, "(") {
		return false
	}
	depth := 0
	for index, character := range rest {
		switch character {
		case '(':
			depth++
		case ')':
			depth--
		}
		if depth == 0 {
			return strings.HasPrefix(strings.TrimSpace(rest[index+1:]), ";")
		}
	}
	return false
}
