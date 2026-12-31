package cli

import (
	"path"
	"regexp"
	"slices"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/sem"
)

// The language rules of `unused`: what always runs, what a framework, runtime
// or base type may call, and what code outside the repository can use.

// unusedPlainBases are bases that call nothing on their subclasses.
var unusedPlainBases = map[string]bool{"ABC": true, "Generic": true, "Object": true, "object": true, "Serializable": true, "Cloneable": true}

// unusedDataBases are bases a class is derived from for its own sake, so an
// unused subclass is unused. A subclass of any other outside base, such as a
// test case, a model or a controller, may be found by a framework.
var unusedDataBases = map[string]bool{
	"BaseModel": true, "Enum": true, "Flag": true, "IntEnum": true, "IntFlag": true, "StrEnum": true, "NamedTuple": true,
	"Protocol": true, "TypedDict": true, "bytes": true, "dict": true, "float": true, "int": true, "list": true,
	"set": true, "str": true, "tuple": true, "type": true, "Attribute": true, "Throwable": true, "Record": true,
	"Comparable": true, "Comparator": true, "IComparable": true, "IComparer": true, "IDisposable": true,
	"IEnumerable": true, "IEquatable": true, "Iterable": true, "Iterator": true,
}

var (
	pythonBases     = regexp.MustCompile(`^\s*class\s+\w+\s*(?:\[[^\]]*\]\s*)?\(([^)]*)`)
	wordBases       = regexp.MustCompile(`\b(?:extends|implements)\s+([^{]*)`)
	sharpBases      = regexp.MustCompile(`\b(?:class|struct|record|interface)\s+\w+[^:{]*:\s*([^{]*)`)
	pythonMetaclass = regexp.MustCompile(`\bmetaclass\s*=`)
	baseName        = regexp.MustCompile(`^[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*`)
	typeParams      = regexp.MustCompile(`[<\[][^<>\[\]]*[>\]]`)
)

// declaredBases reads the base names a type's signature writes.
func declaredBases(symbol sem.SymbolRecord) []string {
	var pattern *regexp.Regexp
	switch symbol.Language {
	case "Python":
		pattern = pythonBases
	case "Java", "JavaScript", "TypeScript":
		pattern = wordBases
	case "C#":
		pattern = sharpBases
	default:
		return nil
	}
	signature := symbol.Signature
	if symbol.Language != "Python" {
		// The innermost type arguments first, so nested ones go too.
		for range 8 {
			next := typeParams.ReplaceAllString(signature, "")
			if next == signature {
				break
			}
			signature = next
		}
	}
	match := pattern.FindStringSubmatch(signature)
	if match == nil {
		return nil
	}
	var bases []string
	for _, part := range strings.FieldsFunc(match[1], func(character rune) bool { return character == ',' }) {
		part = strings.TrimSpace(part)
		if before, after, found := strings.Cut(part, " implements "); found {
			bases = append(bases, baseName.FindString(before), baseName.FindString(after))
			continue
		}
		if name := baseName.FindString(part); name != "" && !strings.HasPrefix(strings.TrimSpace(part[len(name):]), "=") {
			bases = append(bases, name)
		}
	}
	return bases
}

func registeringBase(base string) bool {
	return !unusedPlainBases[base] && !unusedDataBases[base] && !strings.HasSuffix(base, "Exception") && !strings.HasSuffix(base, "Error") && !strings.HasSuffix(base, "Warning")
}

// unusedRuntimeNames are the methods a runtime calls by name.
var unusedRuntimeNames = map[string]map[string]bool{
	"Go":   {"init": true, "main": true, "_": true},
	"C":    {"main": true, "wmain": true, "WinMain": true, "wWinMain": true, "DllMain": true, "LLVMFuzzerTestOneInput": true},
	"C#":   {"Main": true},
	"Rust": {"main": true},
	"Java": {"main": true, "premain": true, "agentmain": true, "readObject": true, "writeObject": true, "readResolve": true, "writeReplace": true, "readObjectNoData": true, "readExternal": true, "writeExternal": true, "finalize": true},
}

// unusedCalledByName are the functions and methods that a language, its
// standard library or a widespread tool calls by a fixed name, with nothing in
// the definition to show it. The list cannot be complete.
var unusedCalledByName = map[string][]string{
	"C#":         strings.Fields("Add AppendFormatted AppendLiteral Configure ConfigureServices Deconstruct Dispose DisposeAsync Equals GetAsyncEnumerator GetAwaiter GetEnumerator GetHashCode Invoke InvokeAsync MoveNext MoveNextAsync Slice ToString Cast GroupBy GroupJoin Join OrderBy OrderByDescending Select SelectMany ThenBy ThenByDescending Where"),
	"Java":       strings.Fields("clone close compareTo equals hashCode iterator toString"),
	"JavaScript": strings.Fields("Symbol handleEvent next return then throw toJSON toString valueOf"),
	"Python":     strings.Fields("setup teardown setup_module teardown_module load_tests upgrade downgrade on_starting on_reload on_exit when_ready pre_fork post_fork post_worker_init pre_exec worker_exit worker_int worker_abort child_exit nworkers_changed pre_request post_request read readline write writelines flush close fileno isatty seekable readable writable filter emit format find_spec find_module create_module exec_module load_module process_item process_request process_response process_exception process_spider_input process_spider_output open_spider close_spider from_crawler from_settings"),
	"Rust":       strings.Fields("serialize deserialize"),
}

func calledByName(symbol sem.SymbolRecord) bool {
	language := symbol.Language
	if language == "TypeScript" {
		language = "JavaScript"
	}
	if language == "JavaScript" && symbol.Kind != "method" {
		return false
	}
	name := symbol.Name
	switch language {
	case "Python":
		if strings.HasPrefix(name, "pytest_") {
			return true
		}
	case "Java":
		// ${user.firstName} in a template calls getFirstName.
		if symbol.Kind == "method" && beanAccessor.MatchString(name) {
			return true
		}
	}
	return slices.Contains(unusedCalledByName[language], name)
}

var beanAccessor = regexp.MustCompile(`^(?:get|set|is)[A-Z]`)

// unusedAlwaysRuns reports a definition that is never judged on its own: an
// entry point, or a constructor, which is used through its type.
func unusedAlwaysRuns(symbol, container sem.SymbolRecord) bool {
	if unusedTypeKinds[symbol.Kind] {
		return false
	}
	if unusedRuntimeNames[symbol.Language][symbol.Name] || symbol.Name == container.Name && container.Name != "" {
		return true
	}
	name := symbol.Name
	switch symbol.Language {
	case "Python":
		return strings.HasPrefix(name, "__") && strings.HasSuffix(name, "__")
	case "JavaScript", "TypeScript":
		return name == "constructor"
	case "C#":
		return strings.HasPrefix(name, "~")
	}
	return false
}

// unusedValueHolder reports a type that is used through its constants, which
// are not judged, or through a name beside its own: an enum constant with a
// body in Java, an enum in C, and a C struct tag, which a typedef or variable
// declared with it replaces.
func unusedValueHolder(symbol, container sem.SymbolRecord) bool {
	switch symbol.Language {
	case "Java":
		return symbol.Kind == "class" && container.Kind == "enum" && !strings.Contains(symbol.Signature, "class ")
	case "C":
		return symbol.Kind == "enum" || symbol.Kind == "struct" || symbol.Kind == "type" && strings.Contains(symbol.Signature, "enum")
	}
	return false
}

// unusedPlainAnnotations are the annotations, by last name in lower case, that
// do not hand the definition to something that calls it.
var unusedPlainAnnotations = map[string]bool{
	// Python
	"staticmethod": true, "classmethod": true, "property": true, "cached_property": true, "abstractmethod": true,
	"cache": true, "lru_cache": true, "wraps": true, "contextmanager": true, "asynccontextmanager": true,
	"dataclass": true, "overload": true, "final": true, "total_ordering": true, "runtime_checkable": true, "no_type_check": true,
	// Rust
	"inline": true, "must_use": true, "allow": true, "expect": true, "warn": true, "deny": true, "forbid": true,
	"cfg": true, "derive": true, "doc": true, "deprecated": true, "repr": true, "non_exhaustive": true,
	"track_caller": true, "cold": true, "target_feature": true, "skip": true, "serde": true, "default": true, "error": true,
	// Java and C#
	"suppresswarnings": true, "nullable": true, "nonnull": true, "notnull": true, "checkreturnvalue": true,
	"visiblefortesting": true, "functionalinterface": true, "safevarargs": true,
	"obsolete": true, "methodimpl": true, "debuggerstepthrough": true, "suppressmessage": true, "flags": true,
	"excludefromcodecoverage": true, "pure": true,
}

var (
	atAnnotation   = regexp.MustCompile(`@([A-Za-z_][\w.]*)`)
	rustAttribute  = regexp.MustCompile(`#!?\[\s*(?:unsafe\s*\(\s*)?([A-Za-z_][\w:]*)`)
	sharpAttribute = regexp.MustCompile(`(?:^|[\]\s])\[\s*(?:global::|\w+\s*:\s*)?([A-Za-z_][\w.]*)`)
	cAttribute     = regexp.MustCompile(`(?:^|\s)([A-Za-z_]\w*)\s*\(`)
	cMacroLine     = regexp.MustCompile(`^(?:static\s+|extern\s+)?[A-Za-z_]\w*\s*\(.*\)$`)
	overrideWord   = regexp.MustCompile(`\boverride\b`)
	privateWord    = regexp.MustCompile(`\bprivate\b`)
	publicWord     = regexp.MustCompile(`\b(?:public|protected)\b`)
	exportWord     = regexp.MustCompile(`^\s*export\b`)
	staticWord     = regexp.MustCompile(`\bstatic\b`)
	rustTestOnly   = regexp.MustCompile(`#\[cfg\(test\)\]`)
	rustPublic     = regexp.MustCompile(`\bpub\b\s*(?:[^(\s]|$)`)
)

// unusedHeadBytes bounds the text kept from the line a definition's name is on.
const unusedHeadBytes = 4 << 10

// inspect reads the candidate's own declaration: its annotations and
// modifiers, and what they say about who may call it.
func (candidate *unusedCandidate) inspect(lines []string, name tokenAt, impls []rustImpl) {
	symbol := candidate.symbol
	candidate.inspected = true
	first := max(symbol.StartLine, 1) - 1
	// Python, Java and C# definitions start at their annotations. In the
	// other languages these stand above the line the symbol starts on.
	closing, opening := "", ""
	switch symbol.Language {
	case "Rust":
		closing, opening = ")]", "#["
	case "JavaScript", "TypeScript":
		closing, opening = "})", "@"
	case "Go":
		opening = "//"
	}
	for floor := max(first-40, 0); opening != "" && first > floor; {
		above := strings.TrimSpace(lines[first-1])
		at := first - 1
		if closing != "" && strings.HasPrefix(above, closing) {
			// An annotation over several lines: go to its first one.
			for at > floor && !strings.HasPrefix(strings.TrimSpace(lines[at]), opening) {
				at--
			}
			above = strings.TrimSpace(lines[at])
		}
		if !strings.HasPrefix(above, opening) && !strings.HasPrefix(above, "//") || opening == "@" && strings.Contains(above, ") {") {
			break
		}
		first = at
	}
	if symbol.Language == "C" && first > 0 && cMacroLine.MatchString(strings.TrimSpace(lines[first-1])) {
		first--
	}
	var head strings.Builder
	directive := ""
	for index := first; index < name.line; index++ {
		text := lines[index]
		if index == name.line-1 {
			// The end of it is enough where a whole file is on one line.
			text = text[max(0, name.column-unusedHeadBytes):name.column]
		}
		trimmed := strings.TrimSpace(text)
		if strings.HasPrefix(trimmed, "//export ") || strings.HasPrefix(trimmed, "//go:linkname ") || strings.HasPrefix(trimmed, "//go:wasmexport ") {
			directive = strings.Fields(trimmed)[0]
		}
		if strings.HasPrefix(trimmed, "//") {
			continue
		}
		switch symbol.Language {
		case "C", "C#", "Java", "Rust":
			// The signature below holds the modifiers, and no neighbor's text.
			if index >= symbol.StartLine-1 {
				continue
			}
		}
		head.WriteString(text)
		head.WriteByte('\n')
	}
	switch symbol.Language {
	case "C", "C#", "Java", "Rust":
		declaration := symbol.Signature
		forEachIdentifier(symbol.Signature, func(column int, token string) {
			if token == symbol.Name && len(declaration) == len(symbol.Signature) {
				declaration = symbol.Signature[:column]
			}
		})
		head.WriteString(declaration)
	}
	candidate.head = head.String()
	candidate.implicit = candidate.implicitUse(lines, name, directive, impls)
}

func (candidate *unusedCandidate) implicitUse(lines []string, name tokenAt, directive string, impls []rustImpl) string {
	symbol, head := candidate.symbol, candidate.head
	if directive != "" {
		candidate.annotated = true
		return "marked " + directive
	}
	pattern := atAnnotation
	switch symbol.Language {
	case "Rust":
		pattern = rustAttribute
	case "C#":
		pattern = sharpAttribute
	case "C", "Go":
		pattern = nil
	}
	if pattern != nil {
		for _, match := range pattern.FindAllStringSubmatch(head, -1) {
			full := strings.ToLower(match[1])
			last := full[strings.LastIndexAny(full, ".:")+1:]
			// x.setter pairs with the property x.
			if last == "setter" || last == "getter" || last == "deleter" || strings.HasPrefix(full, "clippy") {
				continue
			}
			if last == "override" {
				return "overrides a base method"
			}
			if !unusedPlainAnnotations[last] {
				candidate.annotated = true
				return "annotated " + match[1]
			}
		}
	}
	if symbol.Language == "C" && candidate.callable {
		// An attribute or a macro hiding one, such as CONSTRUCTOR(run).
		if match := cAttribute.FindStringSubmatch(head); match != nil {
			return "declared with " + match[1]
		}
	}
	if candidate.ambient {
		return "declares something defined elsewhere"
	}
	if symbol.Language == "JavaScript" || symbol.Language == "TypeScript" {
		if symbol.Kind != "method" && scriptExpression(lines, name) {
			return "part of an expression that uses it"
		}
	}
	if !candidate.callable {
		if symbol.Language == "Python" {
			if len(candidate.containers) > 0 && unusedTypeKinds[candidate.containers[0].Kind] {
				return "nested in " + candidate.containers[0].Name + ", which can read it by name"
			}
			if pythonMetaclass.MatchString(symbol.Signature) {
				return "built by a metaclass"
			}
		}
		// Rust and TypeScript bases do not find the types built on them.
		if candidate.externalBase != "" && symbol.Language != "Rust" && symbol.Language != "TypeScript" && symbol.Language != "JavaScript" {
			return "based on " + candidate.externalBase
		}
		return ""
	}
	if overrideWord.MatchString(head) {
		return "overrides a base method"
	}
	if calledByName(symbol) && !privateWord.MatchString(head) {
		return "called by name by the language or its libraries"
	}
	switch symbol.Language {
	case "Rust":
		if trait := rustTraitImpl(lines, name, impls, symbol.Kind == "method"); trait != "" {
			return "implements " + trait
		}
	case "JavaScript", "TypeScript":
		// A method of an object literal is called through the object.
		if symbol.Kind == "method" && (len(candidate.containers) == 0 || !unusedTypeKinds[candidate.containers[0].Kind]) {
			return "member of an object literal"
		}
	}
	if candidate.externalBase != "" && symbol.Kind == "method" && symbol.Language != "Rust" {
		hidden := false
		switch symbol.Language {
		case "Python":
			hidden = strings.HasPrefix(symbol.Name, "__")
		case "Java", "JavaScript", "TypeScript":
			hidden = privateWord.MatchString(head) || strings.HasPrefix(symbol.Name, "#")
		}
		if !hidden {
			return "in a type based on " + candidate.externalBase
		}
	}
	return ""
}

var ambientBlock = regexp.MustCompile(`^declare\s+(?:global|module|namespace)\b`)

// ambientLines marks the lines inside a `declare module` or `declare global`
// block, whose definitions only declare something defined elsewhere. In a .d.ts
// file every line is. Such a block is followed by its braces and by its
// indentation, and a line inside by either counts: a brace in a string or a
// comment can only mark more.
func ambientLines(lines []string, file string) []bool {
	marked := make([]bool, len(lines))
	type block struct {
		indent  int
		ambient bool
	}
	var open []block
	depth, awaiting := 0, false // braces open since `declare`, and none seen yet
	for index, line := range lines {
		text := strings.TrimLeft(line, " \t")
		if text == "" {
			continue
		}
		declares := strings.HasPrefix(text, "declare ")
		inBraces := depth > 0
		if inBraces || awaiting || declares {
			depth = max(0, depth+strings.Count(text, "{")-strings.Count(text, "}"))
			awaiting = !inBraces && !strings.ContainsAny(text, "{;") && (awaiting || ambientBlock.MatchString(text))
		}
		indent := len(line) - len(text)
		for len(open) > 0 && open[len(open)-1].indent >= indent {
			open = open[:len(open)-1]
		}
		marked[index] = strings.HasSuffix(file, ".d.ts") || inBraces || len(open) > 0 && open[len(open)-1].ambient
		open = append(open, block{indent, marked[index] || declares})
	}
	return marked
}

var rustTraitFor = regexp.MustCompile(`^\s*(?:default\s+)?(?:unsafe\s+)?impl\b(.*?)\s+for\s+[^<\s]`)

// rustImpl is an impl block: the indexes of its first and last line.
type rustImpl struct{ line, end, indent int }

// rustImpls finds the impl blocks of a file. A block ends at the next closing
// brace of its own indentation.
func rustImpls(lines []string) []rustImpl {
	var impls []rustImpl
	open := map[int]int{}
	for index, line := range lines {
		text := strings.TrimLeft(line, " \t")
		indent := len(line) - len(text)
		if rustImplLine.MatchString(strings.TrimPrefix(text, "default ")) {
			block := rustImpl{index, len(lines), indent}
			if strings.HasSuffix(strings.TrimSpace(text), "}") {
				block.end = index
			} else {
				open[indent] = len(impls)
			}
			impls = append(impls, block)
		} else if at, ok := open[indent]; ok && strings.HasPrefix(text, "}") {
			impls[at].end = index
			delete(open, indent)
		}
	}
	return impls
}

// rustTraitImpl names the trait whose impl block holds the function at name,
// or returns "". The block is the nearest impl above it that is not indented
// more. The graph calls a function in an impl for a type like [u8] a plain
// function, and such a function must also stand before the block's end.
func rustTraitImpl(lines []string, name tokenAt, impls []rustImpl, method bool) string {
	text := lines[name.line-1]
	own := len(text) - len(strings.TrimLeft(text, " \t"))
	above := sort.Search(len(impls), func(at int) bool { return impls[at].line >= name.line })
	for at := above - 1; at >= 0; at-- {
		index := impls[at].line
		if impls[at].indent > own || !method && impls[at].end < name.line-1 {
			continue
		}
		line := lines[index]
		if index == name.line-1 {
			line = line[:name.column]
		}
		// The header can run over several lines, up to its brace.
		header := line
		for next := index + 1; next < name.line-1 && !strings.Contains(header, "{"); next++ {
			header += " " + strings.TrimSpace(lines[next])
		}
		header, _, _ = strings.Cut(header, "{")
		if match := rustTraitFor.FindStringSubmatch(header); match != nil {
			trait := strings.TrimSpace(match[1])
			if strings.HasPrefix(trait, "<") {
				depth := 0
				for at, character := range trait {
					if character == '<' {
						depth++
					} else if character == '>' && (at == 0 || trait[at-1] != '-') {
						if depth--; depth == 0 {
							trait = strings.TrimSpace(trait[at+1:])
							break
						}
					}
				}
			}
			if trait == "" {
				return "a trait"
			}
			return trait
		}
		return ""
	}
	return ""
}

var (
	scriptStatement = regexp.MustCompile(`^\s*(?:export\s+)?(?:default\s+)?(?:(?:declare|abstract|async|const|let|var)\s+)*(?:function\s*\*?\s*|(?:class|interface|type|enum|namespace)\s+)?$`)
	trailingComment = regexp.MustCompile(`(?:(?:^|\s)//.*|/\*[^*]*\*/)\s*$`)
	scriptContinues = regexp.MustCompile(`(?:[(,=:?\[&|!+]|\breturn|=>)\s*$`)
)

// scriptExpression reports a named function or class written inside a larger
// expression, such as a callback. Writing it there is its use.
func scriptExpression(lines []string, name tokenAt) bool {
	before := lines[name.line-1][max(0, name.column-unusedHeadBytes):name.column]
	if at := strings.LastIndex(before, "@"); at >= 0 {
		// Decorators on the line of the declaration.
		if end := strings.LastIndex(before, ") "); end > at {
			before = before[end+1:]
		}
	}
	if !scriptStatement.MatchString(before) {
		return true
	}
	if strings.Contains(before, "export") || !strings.Contains(before, "function") && !strings.Contains(before, "class") {
		return false
	}
	for index := name.line - 2; index >= 0; index-- {
		previous := strings.TrimSpace(lines[index])
		if previous == "" || strings.HasPrefix(previous, "//") || strings.HasPrefix(previous, "*") || strings.HasPrefix(previous, "/*") {
			continue
		}
		return scriptContinues.MatchString(trailingComment.ReplaceAllString(previous, ""))
	}
	return false
}

var pythonBuildSystem = regexp.MustCompile(`^\s*\[build-system\]`)

// manifest records the directories that publish a package.
func (scan *unusedScan) manifest(name string, lines []string) {
	dir := path.Dir(name)
	if dir == "." {
		dir = ""
	}
	switch path.Base(name) {
	case "setup.py", "setup.cfg":
		scan.packaged[dir] = true
	case "pyproject.toml":
		for _, line := range lines {
			if pythonBuildSystem.MatchString(line) {
				scan.packaged[dir] = true
			}
		}
	case "Cargo.toml":
		for _, line := range lines {
			if strings.TrimSpace(line) == "[lib]" {
				scan.packaged[dir] = true
			}
		}
	}
}

// exported reports whether code outside the repository can use the candidate.
func (scan *unusedScan) exported(candidate *unusedCandidate) bool {
	symbol, head := candidate.symbol, candidate.head
	published := func() bool {
		for _, dir := range ancestorDirs(symbol.FilePath) {
			if scan.packaged[dir] {
				return true
			}
		}
		return false
	}
	switch symbol.Language {
	case "C":
		return candidate.callable && !strings.Contains(" "+strings.Join(strings.Fields(head), " ")+" ", " static ")
	case "Go":
		first, _ := utf8.DecodeRuneInString(symbol.Name)
		if !unicode.IsUpper(first) {
			return false
		}
		// An exported method can satisfy an interface of any package.
		if symbol.Kind == "method" {
			return true
		}
		return !scan.goMain[symbol.FilePath] && !strings.HasPrefix(symbol.FilePath, "internal/") && !strings.Contains(symbol.FilePath, "/internal/")
	case "Rust":
		return rustPublic.MatchString(head) && published()
	case "Python":
		if strings.HasPrefix(symbol.Name, "_") {
			return false
		}
		for _, container := range candidate.containers {
			if container.Kind == "function" || container.Kind == "method" || strings.HasPrefix(container.Name, "_") {
				return false
			}
		}
		for _, part := range strings.Split(strings.TrimSuffix(symbol.FilePath, ".py"), "/") {
			if strings.HasPrefix(part, "_") && !strings.HasPrefix(part, "__") {
				return false
			}
		}
		return published()
	case "Java", "C#":
		if !publicWord.MatchString(head) {
			return false
		}
		for _, container := range candidate.containers {
			if !publicWord.MatchString(container.Signature) {
				return false
			}
		}
		return true
	case "JavaScript", "TypeScript":
		if len(candidate.containers) == 0 {
			return exportWord.MatchString(head)
		}
		if privateWord.MatchString(head) || strings.HasPrefix(symbol.Name, "#") {
			return false
		}
		return candidate.containers[0].Kind == "class" && candidate.inExported
	}
	return false
}
