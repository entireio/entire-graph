package cli

import (
	"path"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/pelletier/go-toml/v2"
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
		if symbol.Kind == "method" && beanAccessor(name) {
			return true
		}
	}
	return slices.Contains(unusedCalledByName[language], name)
}

func beanAccessor(name string) bool {
	for _, prefix := range []string{"get", "set", "is"} {
		if rest, ok := strings.CutPrefix(name, prefix); ok && len(rest) > 0 && rest[0] >= 'A' && rest[0] <= 'Z' {
			return true
		}
	}
	return false
}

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

func (candidate *unusedCandidate) implicitUse() string {
	symbol, d := candidate.symbol, candidate.decl
	if d.Directive != "" {
		candidate.annotated = true
		return "marked " + d.Directive
	}
	for _, annotation := range d.Annotations {
		full := strings.ToLower(annotation)
		last := full[strings.LastIndexAny(full, ".:")+1:]
		if last == "setter" || last == "getter" || last == "deleter" || strings.HasPrefix(full, "clippy") {
			continue
		}
		if last == "override" {
			return "overrides a base method"
		}
		if !unusedPlainAnnotations[last] {
			candidate.annotated = true
			return "annotated " + annotation
		}
	}
	if d.Ambient {
		return "declares something defined elsewhere"
	}
	if d.DefinitionRunsCode {
		if candidate.callable {
			return "evaluates code when the method is defined"
		}
		return "evaluates code when the class is defined"
	}
	if symbol.Language == "JavaScript" || symbol.Language == "TypeScript" {
		if symbol.Kind != "method" && d.Expression {
			return "part of an expression that uses it"
		}
	}
	if !candidate.callable {
		if symbol.Language == "Python" {
			if len(candidate.containers) > 0 && unusedTypeKinds[candidate.containers[0].Kind] {
				return "nested in " + candidate.containers[0].Name + ", which can read it by name"
			}
			if d.Metaclass {
				return "built by a metaclass"
			}
		}
		// Rust and TypeScript bases do not find the types built on them.
		if candidate.externalBase != "" && symbol.Language != "Rust" && symbol.Language != "TypeScript" && symbol.Language != "JavaScript" {
			return "based on " + candidate.externalBase
		}
		return ""
	}
	if d.Override {
		return "overrides a base method"
	}
	if calledByName(symbol) && !d.Private {
		return "called by name by the language or its libraries"
	}
	switch symbol.Language {
	case "Rust":
		if trait := d.Trait; trait != "" {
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
			hidden = d.Private || strings.HasPrefix(symbol.Name, "#")
		}
		if !hidden {
			return "in a type based on " + candidate.externalBase
		}
	}
	return ""
}

// A build declaration publishes only names of the corresponding language.
func (scan *unusedScan) manifest(name string, lines []string) {
	dir := path.Dir(name)
	if dir == "." {
		dir = ""
	}
	switch path.Base(name) {
	case "setup.py", "setup.cfg":
		scan.pythonPackages[dir] = true
	case "pyproject.toml", "Cargo.toml":
		var manifest struct {
			Build *struct{} `toml:"build-system"`
			Lib   *struct {
				Path string `toml:"path"`
			} `toml:"lib"`
			Package struct {
				AutoLib *bool `toml:"autolib"`
			} `toml:"package"`
		}
		if toml.Unmarshal([]byte(strings.Join(lines, "\n")), &manifest) != nil {
			return
		}
		if path.Base(name) == "Cargo.toml" {
			root := path.Dir(name)
			switch {
			case manifest.Lib != nil && manifest.Lib.Path != "":
				scan.rustRoots[root] = path.Join(root, manifest.Lib.Path)
			case manifest.Lib == nil && manifest.Package.AutoLib != nil && !*manifest.Package.AutoLib:
				delete(scan.rustRoots, root)
			}
		}
		if path.Base(name) == "pyproject.toml" && manifest.Build != nil {
			scan.pythonPackages[dir] = true
		}
	}
}

// markRustLibraries follows module declarations from each library target.
// A binary may share modules with a library. Only the reachable files belong
// to the library, even when both targets live in the same directory.
func (scan *unusedScan) markRustLibraries() {
	type source struct{ file, dir string }
	var pending []source
	seen := map[source]bool{}
	for _, root := range scan.rustRoots {
		pending = append(pending, source{root, path.Dir(root)})
	}
	// Only follow paths in the scan. Restrict inline alternatives to
	// existing directories so nested cfg_attr choices cannot multiply
	// into paths that aren't present.
	dirs := map[string]bool{}
	for file := range scan.rustModules {
		for dir := path.Dir(file); !dirs[dir]; dir = path.Dir(dir) {
			dirs[dir] = true
		}
	}
	type inlineScope struct {
		mod *sem.RustModule
		dir string
	}
	visited := map[inlineScope]bool{}
	var follow func([]sem.RustModule, string, string, string)
	follow = func(modules []sem.RustModule, dir, pathBase, sourceDir string) {
		for i := range modules {
			mod := &modules[i]
			if mod.Include != "" {
				// Inline modules change module lookup, but include! is
				// always relative to the file containing the invocation.
				if !path.IsAbs(mod.Include) {
					file := path.Join(sourceDir, mod.Include)
					pending = append(pending, source{file, path.Dir(file)})
				}
				continue
			}
			paths := mod.Paths
			if len(paths) == 0 {
				paths = []string{""}
			}
			for _, override := range paths {
				base := path.Join(dir, mod.Name)
				if override != "" {
					if path.IsAbs(override) {
						continue
					}
					base = path.Join(pathBase, override)
				}
				switch {
				case mod.Inline:
					key := inlineScope{mod, base}
					if !visited[key] && (len(paths) == 1 || dirs[base]) {
						visited[key] = true
						follow(mod.Children, base, base, sourceDir)
					}
				case override != "":
					pending = append(pending, source{base, path.Dir(base)})
				default:
					// Keep both candidates for an ambiguous module. A
					// missing one is filtered by the scan below.
					pending = append(pending, source{base + ".rs", base}, source{path.Join(base, "mod.rs"), base})
				}
			}
		}
	}
	for len(pending) > 0 {
		current := pending[len(pending)-1]
		pending = pending[:len(pending)-1]
		modules, present := scan.rustModules[current.file]
		if seen[current] || !present {
			continue
		}
		seen[current] = true
		scan.rustLibrary[current.file] = true
		// A path attribute at file scope is relative to the source
		// file, even when ordinary children use a subdirectory.
		dir := path.Dir(current.file)
		follow(modules, current.dir, dir, dir)
	}
}

// exported reports whether code outside the repository can use the candidate.
func (scan *unusedScan) exported(candidate *unusedCandidate) bool {
	symbol, d := candidate.symbol, candidate.decl
	switch symbol.Language {
	case "C":
		return candidate.callable && !d.Static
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
		return d.Public && scan.rustLibrary[symbol.FilePath]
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
		for _, dir := range ancestorDirs(symbol.FilePath) {
			if scan.pythonPackages[dir] {
				return true
			}
		}
	case "Java", "C#":
		if !d.Public {
			return false
		}
		for _, container := range candidate.containers {
			if scan.declarations[container.ID] == nil || !scan.declarations[container.ID].Public {
				return false
			}
		}
		return true
	case "JavaScript", "TypeScript":
		if len(candidate.containers) == 0 {
			return d.Public
		}
		if d.Private || strings.HasPrefix(symbol.Name, "#") {
			return false
		}
		return candidate.containers[0].Kind == "class" && candidate.inExported
	}
	return false
}
