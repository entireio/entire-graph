package cli

import (
	"context"
	"fmt"
	"go/token"
	"os"
	"path"
	"path/filepath"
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
	ambient      bool // inside a TypeScript declaration of something defined elsewhere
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
	absent    []string // tracked, but not present to read
	subdir    string   // the scanned directory, when it is not the whole repository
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
	fresh, tested unusedWaitingLists
}

// unusedWaitingLists is one half of unusedWaiting: fresh candidates have no
// mention at all, and tested ones have one in test code, which another mention
// in test code cannot change.
type unusedWaitingLists struct {
	functions, c, others []*unusedCandidate
}

func (waiting *unusedWaitingLists) list(candidate *unusedCandidate) *[]*unusedCandidate {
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
		list := scan.byName[name].fresh.list(candidate)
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
	listed, unread, err := sem.ListRepoFiles(ctx, snapshot.Header.RepoRoot, commit)
	scan.unlisted = err
	scan.absent = unread
	if err == nil {
		// A failure here only loses the note that a subdirectory was scanned.
		scan.subdir, _ = gitutil.RepoPrefix(ctx, snapshot.Header.RepoRoot)
	}
	budget := int64(unusedScanMaxUnindexedBytes)
	sort.Slice(listed, func(left, right int) bool { return listed[left].Path < listed[right].Path })
	for _, file := range listed {
		if _, ok := scan.files[file.Path]; ok || unusedProse(file.Path, "") {
			continue
		}
		if file.Size > unusedScanMaxFileBytes || file.Size > budget {
			scan.skipped = append(scan.skipped, file.Path)
			continue
		}
		budget -= file.Size
		paths = append(paths, file.Path)
	}
	for _, name := range paths {
		// A binary file outside the index is not text that names anything.
		if _, ok := read(name); !ok && (scan.files[name].Path != "" || worktree && !readable(snapshot.Header.RepoRoot, name)) {
			scan.skipped = append(scan.skipped, name)
		}
		if err := ctx.Err(); err != nil {
			return err
		}
	}
	scan.settleFragments()
	return nil
}

// readable reports whether a file of the working tree can be opened.
func readable(repo, name string) bool {
	root, err := os.OpenRoot(repo)
	if err != nil {
		return false
	}
	defer root.Close()
	file, err := root.Open(filepath.FromSlash(name))
	if err != nil {
		return false
	}
	return file.Close() == nil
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
		for index := min(len(name)-1, unusedFragmentBytes); index >= 2 && candidate.dynamic == ""; index-- {
			if scan.prefixes[name[:index]] {
				candidate.dynamic = name[:index]
			}
		}
		for index := max(1, len(name)-unusedFragmentBytes); index <= len(name)-2 && candidate.dynamic == ""; index++ {
			// An ending starts where a word does, at _, a digit or a capital:
			// text such as "{n}ms" would otherwise match half the names.
			if boundary := name[index] == '_' || name[index-1] == '_' || 'A' <= name[index] && name[index] <= 'Z' || '0' <= name[index] && name[index] <= '9'; boundary && scan.suffixes[name[index:]] {
				candidate.dynamic = name[index:]
			}
		}
	}
}

func (scan *unusedScan) warnings() []sem.ProviderWarning {
	var details []string
	list := func(paths []string, what string) {
		count := len(paths)
		if count == 0 {
			return
		}
		shown := paths[:min(count, 5)]
		detail := fmt.Sprintf("%d %s: %s", count, what, strings.Join(shown, ", "))
		if count > len(shown) {
			detail += fmt.Sprintf(" (+%d more)", count-len(shown))
		}
		details = append(details, detail)
	}
	list(scan.skipped, fmt.Sprintf("not read (binary, unreadable, over %d MiB, or past %d MiB outside the index)", unusedScanMaxFileBytes>>20, unusedScanMaxUnindexedBytes>>20))
	list(scan.absent, "not searched (a submodule, or left out of a sparse checkout)")
	if scan.unlisted != nil {
		details = append(details, "the files outside the index could not be listed safely: "+scan.unlisted.Error())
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
	var exports map[string]bool
	var ambient []bool
	if (language == "JavaScript" || language == "TypeScript") && len(scan.byFile[name]) > 0 {
		exports = moduleExports(strings.Join(lines, "\n"))
		if language == "TypeScript" {
			ambient = ambientLines(lines, name)
		}
	}
	for _, candidate := range scan.byFile[name] {
		if at, ok := declaredAt[candidate.symbol.ID]; ok {
			candidate.ambient = ambient != nil && ambient[at.line-1]
			candidate.inspect(lines, at, impls)
			candidate.inTest = testLines != nil && testLines[at.line-1] || rustTestOnly.MatchString(candidate.head) && language == "Rust"
			if count := len(candidate.containers); count > 0 {
				if start := candidate.containers[count-1].StartLine; 0 < start && start <= len(lines) {
					candidate.inExported = exportWord.MatchString(lines[start-1]) || exports[candidate.containers[count-1].Name]
				}
			}
		}
	}
	if unusedProse(name, language) {
		return
	}
	testFile := isConventionalTestPath(name)
	comments := newCommentLines(name, language)
	if language == "Go" && slices.ContainsFunc(lines, cgoImport.MatchString) {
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
					if scan.ownMention(candidate, name, line, at, declaredAt, declared[at]) {
						remaining = append(remaining, candidate)
						continue
					}
					switch {
					case test:
						candidate.testMention = true
						tested := waiting.tested.list(candidate)
						*tested = append(*tested, candidate)
					case indexed:
						candidate.mention = &unusedMention{FilePath: name, Line: number}
					default:
						candidate.unlisted = true
					}
				}
				*list = remaining
			}
			remaining := 0
			for _, lists := range []*unusedWaitingLists{&waiting.fresh, &waiting.tested} {
				if lists == &waiting.fresh || !test {
					if !declaresFunction {
						visit(&lists.functions)
					}
					if !declaresC {
						visit(&lists.c)
					}
					visit(&lists.others)
				}
				remaining += len(lists.functions) + len(lists.c) + len(lists.others)
			}
			if remaining == 0 {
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
	dashedWord = regexp.MustCompile(`[A-Za-z_]\w*(?:-\w+)+`)
	// What stands after a word that begins a filled-in name.
	filledAfter = regexp.MustCompile("^(?:\\s*##|[#$]\\{|\\{\\{|%[sdvq@(]|[\"'`]\\s*(?:\\+|\\.\\.?\\s|<>))")
	// What stands before a word that ends a filled-in name.
	filledBefore = regexp.MustCompile("(?:##\\s*|\\}|%@|\\+\\s*[fbrFBR]?[\"'`])$")
	// {name} fills in a value only in a string.
	filledBrace = regexp.MustCompile(`^\{[^{};]*\}`)
	// The verb after these belongs to the placeholder: %s_view, %(name)s_view.
	filledVerb = regexp.MustCompile(`%(?:\(\w*\)|[\d$.-]*)$`)
)

// unusedFragmentBytes bounds the part of a name kept as a fragment.
const unusedFragmentBytes = 128

// fragment records a word written directly before or after a filled-in part.
func (scan *unusedScan) fragment(line string, column int, token string) {
	if len(token) < 2 {
		return
	}
	quoted := func(end int) bool { return strings.ContainsAny(line[max(0, end-1024):end], "\"'`") }
	prefix := token[len(token)-1] == '_'
	if end := column + len(token); !prefix && end < len(line) && strings.IndexByte("#{$%\"'` ", line[end]) >= 0 {
		after := line[end:]
		prefix = filledAfter.MatchString(after) || after[0] == '{' && quoted(column) && filledBrace.MatchString(after[:min(len(after), 256)])
	}
	if strings.HasPrefix(line[column+len(token):], ">]") {
		// Rust's paste! builds [<$name _suffix>].
		scan.suffix(token)
	}
	if prefix {
		scan.prefixes[token[:min(len(token), unusedFragmentBytes)]] = true
	}
	if column == 0 {
		return
	}
	before := line[max(0, column-64):column]
	switch line[column-1] {
	case '%', ')', '$', '-', '.':
		if strings.IndexByte("sdvq", token[0]) >= 0 && len(token) > 2 && filledVerb.MatchString(before) {
			scan.suffix(token[1:])
		}
	case '}':
		if quoted(column) || strings.Contains(before, "${") || strings.Contains(before, "}}") {
			scan.suffix(token)
		}
	case '#', '"', '\'', '`', ' ', '@':
		if filledBefore.MatchString(before) {
			scan.suffix(token)
		}
	}
}

func (scan *unusedScan) suffix(token string) {
	scan.suffixes[token[max(0, len(token)-unusedFragmentBytes):]] = true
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
		name, ok := declaredAt[symbol.ID]
		if ok && at.line == name.line && at.column > name.column && inOneLineBody(symbol, line[name.column:at.column]) {
			return true
		}
		if ok && at.line > name.line {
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

// inOneLineBody reports whether text, from a definition's name up to a later
// word on the line, ends inside the definition's body. Text with a string or a
// comment can hold any brace, so it counts as outside.
func inOneLineBody(symbol sem.SymbolRecord, text string) bool {
	if len(text) > unusedHeadBytes || strings.ContainsAny(text, "\"'`#") || strings.Contains(text, "//") || strings.Contains(text, "/*") {
		return false
	}
	if symbol.Language == "Python" {
		// The rest of the line is the body.
		return strings.Contains(text, ":")
	}
	depth := 0
	for _, character := range text {
		switch character {
		case '{':
			depth++
		case '}':
			if depth--; depth <= 0 {
				return false
			}
		}
	}
	return depth > 0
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
	raw, inside bool // backquotes quote text over several lines; inside such text
	until       int  // the last line of the block comment being skipped
	open        bool // a block comment was found not to end
}

// quotedBackquote is a string or character that holds backquotes, "```" or '`'.
var quotedBackquote = regexp.MustCompile("\"[^\"`]*`+[^\"`]*\"|'`+'")

func newCommentLines(name, language string) *commentLines {
	comments := &commentLines{raw: language == "Go" || language == "JavaScript" || language == "TypeScript"}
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
	if comments.raw {
		// Text between backquotes over several lines can look like a comment.
		// A backquote that is not one's end only keeps more lines.
		if comments.inside {
			comments.inside = strings.Count(line, "`")%2 == 0
			return false
		}
		if !strings.HasPrefix(line, "//") && !strings.HasPrefix(line, "/*") && !strings.HasPrefix(line, "*") {
			code, _, _ := strings.Cut(line, " // ")
			comments.inside = strings.Count(quotedBackquote.ReplaceAllString(code, ""), "`")%2 == 1
		}
	}
	if comments.hash {
		// #{ opens a value in a Python or Ruby string.
		// #define is C text a script writes out.
		return strings.HasPrefix(line, "#") && !strings.HasPrefix(line, "#{") && !strings.HasPrefix(line, "#define")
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
	return ok && (rest == "" || strings.HasPrefix(rest, "//") || strings.HasPrefix(rest, "/*"))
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

var exportStatement = regexp.MustCompile(`\bexport\s*\{|\bexport\s+default\s|\bexport\s*=|\bmodule\.exports[^=;\n]*=[ \t]*\{?|\bexports\.`)

// moduleExports returns the words of the statements that export a name declared
// elsewhere: `export { X }`, `export default X`, `module.exports = X`.
func moduleExports(text string) map[string]bool {
	words := map[string]bool{}
	done, unclosed := 0, false
	for _, span := range exportStatement.FindAllStringIndex(text, -1) {
		start := max(span[1], done)
		if start > len(text) {
			break
		}
		end := -1
		if text[span[1]-1] == '{' && !unclosed {
			end = strings.IndexByte(text[start:], '}')
			unclosed = end < 0
		}
		if end < 0 {
			end = strings.IndexAny(text[start:], ";\n")
		}
		if end < 0 {
			end = len(text) - start
		}
		forEachIdentifier(text[span[0]:span[1]]+text[start:start+end], func(_ int, token string) { words[token] = true })
		done = start + end
	}
	return words
}

var cgoImport = regexp.MustCompile(`^\s*(?:import\s+)?"C"\s*(?://.*)?$`)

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
