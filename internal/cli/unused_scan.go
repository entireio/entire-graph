package cli

import (
	"context"
	"fmt"
	"go/token"
	"os"
	"path"
	"path/filepath"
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
	decl        *sem.DeclarationSyntax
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
	// Keep type declarations for inherited behavior and visibility even
	// when the types are not themselves candidates.
	named     map[string][]sem.SymbolRecord
	testSpans map[string][][2]int
	files     map[string]sem.FileRecord
	skipped   []string
	unlisted  error
	absent    []string // tracked, but not present to read
	subdir    string   // the scanned directory, when it is not the whole repository
	// Facts exported needs.
	goMain         map[string]bool // Go files of package main
	declarations   map[string]*sem.DeclarationSyntax
	pythonPackages map[string]bool
	rustRoots      map[string]string // package directory to library entry file
	rustModules    map[string][]sem.RustModule
	rustLibrary    map[string]bool // files reachable from a library entry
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
		byFile: map[string][]*unusedCandidate{}, named: map[string][]sem.SymbolRecord{},
		testSpans: map[string][][2]int{}, files: map[string]sem.FileRecord{},
		goMain: map[string]bool{}, declarations: map[string]*sem.DeclarationSyntax{},
		pythonPackages: map[string]bool{}, rustRoots: map[string]string{},
		rustModules: map[string][]sem.RustModule{}, rustLibrary: map[string]bool{},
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
		if types[symbol.ContainerID] || unusedTypeKinds[symbol.Kind] || scan.byName[unusedTextName(symbol)] != nil && (symbol.Kind == "function" || symbol.Kind == "method") {
			scan.named[symbol.FilePath] = append(scan.named[symbol.FilePath], symbol)
		}
	}
	for _, file := range snapshot.Files {
		scan.files[file.Path] = file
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
	// Discover default roots before any manifest can replace or disable
	// them. A library entry itself may be outside the graph index.
	for _, name := range paths {
		if path.Base(name) == "lib.rs" && path.Base(path.Dir(name)) == "src" {
			scan.rustRoots[path.Dir(path.Dir(name))] = name
		}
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
	scan.markRustLibraries()
	scan.classify(snapshot)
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

// file scans one file.
func (scan *unusedScan) file(ctx context.Context, name string, lines []string) {
	record, indexed := scan.files[name]
	language := record.Language
	scan.manifest(name, lines)
	if unusedProse(name, language) {
		return
	}
	syntax := sem.InspectFileSyntax(ctx, name, language, lines)
	scan.goMain[name] = syntax.MainPackage
	if language == "Rust" {
		scan.rustModules[name] = syntax.RustModules
	} else if !indexed && path.Ext(name) == ".rs" {
		// This text already passed the scan's listing and byte limits.
		// Retain only module links. Mentions still use the unindexed text.
		scan.rustModules[name] = sem.InspectFileSyntax(ctx, name, "Rust", lines).RustModules
	}
	// Keep only matched declarations in this file, grouped by their exact owner.
	members := map[string][]*sem.DeclarationSyntax{}
	declared := map[sem.SourcePosition][]sem.SymbolRecord{}
	for _, symbol := range scan.named[name] {
		if d := syntax.Declaration(symbol); d != nil {
			declared[d.Name] = append(declared[d.Name], symbol)
			scan.declarations[symbol.ID] = d
			if symbol.ContainerID != "" {
				members[symbol.ContainerID] = append(members[symbol.ContainerID], d)
			}
		}
	}
	for _, candidate := range scan.byFile[name] {
		candidate.decl = scan.declarations[candidate.symbol.ID]
		if len(candidate.containers) > 0 {
			outer := candidate.containers[len(candidate.containers)-1]
			d := scan.declarations[outer.ID]
			candidate.inExported = syntax.Exports[outer.Name] || d != nil && d.Public
		}
	}
	testFile := isConventionalTestPath(name)
	for index, line := range lines {
		if index&1023 == 0 && ctx.Err() != nil {
			return
		}
		if syntax.CommentLines[index+1] {
			continue
		}
		number := index + 1

		use := func(column int, token string) {
			waiting := scan.byName[token]
			if waiting == nil {
				return
			}
			at := sem.SourcePosition{Line: number, Column: column}
			declaresFunction, declaresC := false, false
			for _, symbol := range declared[at] {
				declaresFunction = declaresFunction || symbol.Kind == "function"
				declaresC = declaresC || symbol.Language == "C"
			}
			test := testFile || syntax.InTest(at) || inSpans(scan.testSpans[name], number)
			visit := func(list *[]*unusedCandidate) {
				remaining := (*list)[:0]
				for _, candidate := range *list {
					if ownMention(candidate, name, at, syntax, declared[at], members[candidate.symbol.ID]) {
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
			for i := 0; i < len(line); {
				if !identifierRune(rune(line[i])) || line[i] >= utf8.RuneSelf {
					i++
					continue
				}
				start := i
				for i < len(line) && line[i] < utf8.RuneSelf && (identifierRune(rune(line[i])) || line[i] == '-') {
					i++
				}
				word := strings.TrimRight(line[start:i], "-")
				if strings.Contains(word, "-") {
					use(start, strings.ReplaceAll(word, "-", "_"))
				}
			}
		}
	}
}

// These are possible spellings of a name in arbitrary text, including
// templates and configuration files. They can only add mentions.
func placeholderAfter(after string, quoted bool) bool {
	if strings.HasPrefix(strings.TrimLeft(after, " \t"), "##") {
		return true
	}
	switch after[0] {
	case '$', '#':
		return strings.HasPrefix(after[1:], "{")
	case '{':
		if strings.HasPrefix(after, "{{") {
			return true
		}
		end := strings.IndexAny(after[1:min(len(after), 256)], "{};")
		return quoted && end >= 0 && after[end+1] == '}'
	case '%':
		return len(after) > 1 && strings.ContainsRune("sdvq@(", rune(after[1]))
	case '"', '\'', '`':
		rest := strings.TrimLeft(after[1:], " \t")
		return strings.HasPrefix(rest, "+") || strings.HasPrefix(rest, "<>") || strings.HasPrefix(rest, ". ") || strings.HasPrefix(rest, ".. ")
	}
	return false
}

func placeholderBefore(before string) bool {
	if strings.HasSuffix(strings.TrimRight(before, " \t"), "##") || strings.HasSuffix(before, "%@") {
		return true
	}
	if !strings.ContainsRune("\"'`", rune(before[len(before)-1])) {
		return false
	}
	prefix := before[:len(before)-1]
	if len(prefix) > 0 && strings.ContainsRune("fbrFBR", rune(prefix[len(prefix)-1])) {
		prefix = prefix[:len(prefix)-1]
	}
	return strings.HasSuffix(strings.TrimRight(prefix, " \t"), "+")
}

// The format verb belongs to the placeholder in %s_view and %(name)s_view.
func formatVerb(before string) bool {
	at := strings.LastIndexByte(before, '%')
	if at < 0 {
		return false
	}
	spec := before[at+1:]
	return strings.Trim(spec, "0123456789$.-") == "" || strings.HasPrefix(spec, "(") && strings.HasSuffix(spec, ")")
}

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
		prefix = placeholderAfter(after, after[0] == '{' && quoted(column))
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
		if strings.IndexByte("sdvq", token[0]) >= 0 && len(token) > 2 && formatVerb(before) {
			scan.suffix(token[1:])
		}
	case '}':
		if quoted(column) || strings.Contains(before, "${") || strings.Contains(before, "}}") {
			scan.suffix(token)
		}
	case '#', '"', '\'', '`', ' ', '@':
		if placeholderBefore(before) {
			scan.suffix(token)
		}
	}
}

func (scan *unusedScan) suffix(token string) {
	scan.suffixes[token[max(0, len(token)-unusedFragmentBytes):]] = true
}

// ownMention reports whether the token at `at` is part of the candidate itself
// or a declaration, rather than a use of it.
func ownMention(candidate *unusedCandidate, file string, at sem.SourcePosition, syntax sem.FileSyntax, declared []sem.SymbolRecord, members []*sem.DeclarationSyntax) bool {
	symbol := candidate.symbol
	for _, other := range declared {
		if other.ID == symbol.ID || sameDeclaration(candidate, other) {
			return true
		}
	}
	if d := candidate.decl; file == symbol.FilePath && !candidate.broken && d != nil && d.Name.Before(at) && at.Before(d.End) {
		return true
	}
	if !candidate.callable {
		for _, member := range members {
			if !at.Before(member.Start) && at.Before(member.End) {
				return true
			}
		}
		if symbol.Language == "Rust" && syntax.ImplTargets[at] {
			return true
		}
	}
	return symbol.Language == "C" && syntax.Prototypes[at]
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
