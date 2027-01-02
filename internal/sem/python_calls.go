package sem

import (
	"path"
	"regexp"
	"strings"
)

var pythonDottedCallRe = regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*(?:\s*\.\s*[A-Za-z_][A-Za-z0-9_]*)+)\s*\(`)

// pythonDottedCallImportedNames maps each dotted call's terminal name to the
// candidate modules its callable could live in. It returns two maps keyed by
// that terminal name: allModules feeds local symbol resolution (it includes
// the os.path stdlib fan-out), while externalModules feeds the imported
// external-symbol fallback (it excludes the fan-out, which must never become a
// speculative external edge in an ordinary repo).
func pythonDottedCallImportedNames(block string, importsByName map[string][]string, importFormsByName map[string]map[string]pythonImportForm, moduleExists func(module string) bool) (allModules, externalModules map[string][]string) {
	stripped := stripPythonLiteralsAndComments(block)
	allModules = map[string][]string{}
	externalModules = map[string][]string{}
	for _, m := range pythonDottedCallRe.FindAllStringSubmatchIndex(stripped, -1) {
		if len(m) < 4 {
			continue
		}
		parts := pythonDottedPathParts(stripped[m[2]:m[3]])
		if len(parts) < 2 {
			continue
		}
		alias := parts[0]
		imported := importsByName[alias]
		if len(imported) == 0 {
			continue
		}
		name := parts[len(parts)-1]
		tail := parts[1 : len(parts)-1]
		// An empty tail is a single-selector call `alias.name()`. It only names a
		// module the terminal lives in when the alias renames a module (`import x.y
		// as alias`) or is the os.path facade (`from os import path`); a plain
		// `import json; json.dumps()` (module == alias) is a member call resolved
		// elsewhere. pythonSingleSelectorAliasCall makes that distinction.
		if len(tail) == 0 && !pythonSingleSelectorAliasCall(alias, imported) {
			continue
		}
		all, external := pythonDottedCallModules(alias, tail, imported, importFormsByName[alias], moduleExists)
		allModules[name] = uniqueStrings(append(allModules[name], all...))
		externalModules[name] = uniqueStrings(append(externalModules[name], external...))
	}
	return allModules, externalModules
}

func pythonDottedPathParts(path string) []string {
	raw := strings.Split(path, ".")
	parts := make([]string, 0, len(raw))
	for _, part := range raw {
		part = strings.TrimSpace(part)
		if part == "" {
			return nil
		}
		parts = append(parts, part)
	}
	return parts
}

// pythonDottedCallModules resolves the candidate modules for a dotted call's
// terminal name. It returns (all, external): all is the full candidate set used
// for local resolution; external is the subset eligible to become an imported
// external-symbol edge. They differ only in the os.path stdlib fan-out, which
// is local-only.
//
// The syntactic FORM of each import, recorded at parse time (forms[module]),
// drives composition without guessing it back from the module string — three
// audit rounds of false edges came from that guess. `from pkg import service`
// and `import pkg as service` record string-identical importsByName bindings but
// mean different things; the form disambiguates them at the source:
//
//   - pythonPlainImport (`import a.b`, alias is the module's leading segment):
//     the literal dotted call path `alias.<tail>` IS the module the terminal
//     lives in (`import pkg.a` + pkg.a.b.fn -> pkg.a.b, never the doubled
//     pkg.a.a.b). This is the zero value, so a nil/absent form map composes as a
//     plain import — the pure-string unit tests rely on that default.
//   - pythonAliasRename (`import a.b as c`): the local name IS the module a.b,
//     so the terminal lives in module.<tail> (`import x.y as x` + x.z.fn ->
//     x.y.z; `import pkg as service` + service.helper.fn -> pkg.helper).
//   - pythonFromImport (`from pkg import name`): name is a MEMBER of pkg. It is a
//     submodule path only when `pkg.name` is a real submodule file (moduleExists,
//     a repo-grounded predicate; nil in pure-string unit tests); then the
//     terminal lives in pkg.name.<tail>. Otherwise name is a class, a function,
//     or a module-level value (a singleton such as `db = SQLAlchemy()`), and
//     `name.attr.fn()` is attribute access, not a `pkg.attr` submodule path —
//     compose NOTHING (no local candidate, no external candidate; precision >
//     recall). This covers every member kind uniformly, so no re-export or
//     callable-kind gate is needed.
func pythonDottedCallModules(alias string, tail []string, imported []string, forms map[string]pythonImportForm, moduleExists func(module string) bool) (all, external []string) {
	addBoth := func(module string) {
		module = strings.TrimSpace(module)
		if module != "" {
			all = append(all, module)
			external = append(external, module)
		}
	}
	addLocalOnly := func(module string) {
		module = strings.TrimSpace(module)
		if module != "" {
			all = append(all, module)
		}
	}
	for _, module := range imported {
		module = strings.TrimSpace(module)
		if module == "" {
			continue
		}
		// The terminal name's defining module is what we must name. `import os`
		// calling `os.path.isdir(x)` looks up isdir under the dotted tail
		// (os.path), never in the bare `os` package, so we compose the module
		// from the alias/module and the tail per the recorded import form rather
		// than adding the bare module on its own.
		if len(tail) > 0 && !strings.Contains(module, "/") {
			tailSpec := strings.Join(tail, ".")
			switch forms[module] {
			case pythonAliasRename:
				// The local name IS the module (`import x.y as x` binds x to x.y),
				// so the terminal lives in module.<tail>.
				addBoth(module + "." + tailSpec)
			case pythonFromImport:
				// The name is a member of `module` and only names a submodule path
				// when module.alias is a real submodule file; otherwise it is a
				// class/function/module-level value and `alias.<tail>.fn()` is
				// attribute access — compose nothing.
				if moduleExists != nil && moduleExists(module+"."+alias) {
					addBoth(module + "." + alias + "." + tailSpec)
				}
			default:
				// pythonPlainImport: the literal dotted call path `alias.<tail>` is
				// the module. Compose that directly instead of appending the tail
				// onto `module`, which would double the shared leading segment(s).
				addBoth(alias + "." + tailSpec)
			}
		} else if len(tail) == 0 {
			// Single-selector call `alias.name()` that reached here past
			// pythonSingleSelectorAliasCall. The os.path facade (`from os import
			// path; path.isdir()`) addresses os.path; otherwise the alias renames a
			// module (`import x.y as alias`) so name is a member of that module.
			if module == "os" && alias == "path" {
				addBoth("os.path")
			} else if module != alias {
				addBoth(module)
			}
		}
		if pythonOSPathDottedCall(alias, tail, module) {
			// The os.path facade is really posixpath/ntpath (genericpath for the
			// shared parts). These candidates exist so os.path.* calls resolve
			// against a vendored CPython stdlib during LOCAL resolution; a normal
			// repo has no genericpath/posixpath/ntpath files, so they must never
			// feed the external-symbol fallback.
			addLocalOnly("genericpath")
			addLocalOnly("posixpath")
			addLocalOnly("ntpath")
		}
	}
	return uniqueStrings(all), uniqueStrings(external)
}

func pythonOSPathDottedCall(alias string, tail []string, module string) bool {
	module = strings.TrimSpace(module)
	switch {
	case module == "os.path":
		return true
	case module == "os" && alias == "os" && len(tail) > 0 && tail[0] == "path":
		return true
	case module == "os" && alias == "path" && len(tail) == 0:
		// `from os import path; path.isdir()` — the single-selector os.path facade.
		return true
	default:
		return false
	}
}

// dottedModuleMatchesFileStrict matches a dotted Python module ("a.b") to a
// file for the dedicated dotted-call path ONLY. Unlike importModuleMatchesFile
// it has no parent-directory or basename fallback (that fallback matched any
// sibling submodule): module "a.b" matches F iff F's slash-path stem equals
// "a/b" or ends with "/a/b" — which naturally absorbs a source-root prefix such
// as src/ or Lib/ on the "/" boundary — OR F is ".../a/b/__init__.py" (the
// module IS that package). Nothing else.
func dottedModuleMatchesFileStrict(module, targetPath string) bool {
	module = strings.TrimSpace(module)
	if module == "" {
		return false
	}
	moduleStem := strings.ReplaceAll(module, ".", "/")
	target := path.Clean(strings.ReplaceAll(targetPath, "\\", "/"))
	// F is the module's own source file: .../a/b.py or .../a/b.pyi.
	if stem := strings.TrimSuffix(target, path.Ext(target)); stem == moduleStem || strings.HasSuffix(stem, "/"+moduleStem) {
		return true
	}
	// F is the package's __init__: .../a/b/__init__.py — the module IS the
	// package directory.
	if base := path.Base(target); base == "__init__.py" || base == "__init__.pyi" {
		if dir := path.Dir(target); dir == moduleStem || strings.HasSuffix(dir, "/"+moduleStem) {
			return true
		}
	}
	return false
}

func pythonSingleSelectorAliasCall(alias string, imported []string) bool {
	for _, module := range imported {
		module = strings.TrimSpace(module)
		if module == "" {
			continue
		}
		if module != alias || pythonOSPathDottedCall(alias, nil, module) {
			return true
		}
	}
	return false
}

func stripPythonLiteralsAndComments(content string) string {
	bytes := []byte(content)
	for i := 0; i < len(bytes); i++ {
		switch bytes[i] {
		case '"', '\'':
			quote := bytes[i]
			if i+2 < len(bytes) && bytes[i+1] == quote && bytes[i+2] == quote {
				j := i + 3
				for j+2 < len(bytes) && !(bytes[j] == quote && bytes[j+1] == quote && bytes[j+2] == quote) {
					j++
				}
				if j+2 < len(bytes) {
					j += 3
				}
				maskBytes(bytes, i, j)
				i = j - 1
				continue
			}
			for j := i + 1; j < len(bytes); j++ {
				if bytes[j] == '\n' || bytes[j] == '\r' {
					i = j
					break
				}
				if bytes[j] == '\\' {
					j++
					continue
				}
				if bytes[j] == quote {
					maskBytes(bytes, i, j+1)
					i = j
					break
				}
			}
		case '#':
			j := i + 1
			for j < len(bytes) && bytes[j] != '\n' && bytes[j] != '\r' {
				j++
			}
			maskBytes(bytes, i, j)
			i = j
		}
	}
	return string(bytes)
}
