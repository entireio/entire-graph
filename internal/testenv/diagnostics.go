package testenv

import (
	"go/ast"
	"go/parser"
	"go/token"
	"io/fs"
	"os"
	pathpkg "path"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
	"testing"
)

// diagnosticCodeLiteral is a warning or partial-failure code. A prefix such as
// "E_REPO_IGNORE_" ends in an underscore and does not match.
var diagnosticCodeLiteral = regexp.MustCompile(`^[EW]_[A-Z0-9]+(_[A-Z0-9]+)*$`)

// RustDiagnosticCodeLiteral finds the same shape quoted in Rust source.
var RustDiagnosticCodeLiteral = regexp.MustCompile(`"([EW]_[A-Z0-9]+(?:_[A-Z0-9]+)*)"`)

// EmittedDiagnosticCodes collects every code-shaped string literal in the
// non-test Go source under internal/ and cmd/ and the non-test Rust source of
// rust/graph-core/src, mapped to its first position.
func EmittedDiagnosticCodes(t *testing.T, root string) map[string]string {
	t.Helper()
	found := map[string]string{}
	note := func(code, position string) {
		if _, seen := found[code]; !seen {
			found[code] = position
		}
	}
	for _, dir := range []string{"internal", "cmd"} {
		walkSource(t, filepath.Join(root, dir), ".go", func(path string, _ []byte) {
			// Scope table entries are consumers. Counting their literals would
			// let an obsolete code prove its own existence.
			if strings.HasSuffix(path, "_test.go") || path == filepath.Join(root, "internal", "sem", "diagnostic_scope.go") {
				return
			}
			fset := token.NewFileSet()
			file, err := parser.ParseFile(fset, path, nil, parser.SkipObjectResolution)
			if err != nil {
				t.Fatal(err)
			}
			ast.Inspect(file, func(node ast.Node) bool {
				literal, ok := node.(*ast.BasicLit)
				if !ok || literal.Kind != token.STRING {
					return true
				}
				if value, err := strconv.Unquote(literal.Value); err == nil && diagnosticCodeLiteral.MatchString(value) {
					note(value, fset.Position(literal.Pos()).String())
				}
				return true
			})
		})
	}
	rustSources := map[string]string{}
	walkSource(t, filepath.Join(root, "rust", "graph-core", "src"), ".rs", func(path string, data []byte) {
		rustSources[filepath.ToSlash(path)] = string(data)
	})
	for path, lines := range RustNonTestSources(rustSources) {
		for number, line := range lines {
			for _, match := range RustDiagnosticCodeLiteral.FindAllStringSubmatch(line, -1) {
				note(match[1], path+":"+strconv.Itoa(number+1))
			}
		}
	}
	return found
}

func walkSource(t *testing.T, root, suffix string, visit func(path string, data []byte)) {
	t.Helper()
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if entry.IsDir() {
			if name := entry.Name(); name == "testdata" || name == "tests" {
				return filepath.SkipDir
			}
			return nil
		}
		if !strings.HasSuffix(path, suffix) {
			return nil
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		visit(path, data)
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}

// RustNonTestSources returns the lines of every Rust file that is not test
// code, keyed by slash path, with inline test modules blanked so line numbers
// hold. A file is test code when a `#[cfg(test)]` module declaration (`mod x;`)
// or one of its own module declarations leads to it, through a `#[path]`
// attribute when the declaration has one. An inline `#[cfg(test)] mod x {` is
// blanked through the line that closes it at the margin, as rustfmt writes it.
// Codes in test code are fixtures, not codes the engine emits.
func RustNonTestSources(sources map[string]string) map[string][]string {
	lines := map[string][]string{}
	testFiles := map[string]bool{}
	var pending []string
	for path, source := range sources {
		fileLines := strings.Split(source, "\n")
		lines[path] = fileLines
		for j := 0; j < len(fileLines); j++ {
			name, external, ok := rustModuleDeclaration(fileLines[j])
			if !ok {
				continue
			}
			first, test, pathAttr := rustModuleAttributes(fileLines, j)
			if !test {
				continue
			}
			if external {
				pending = append(pending, rustModuleFiles(path, name, pathAttr)...)
				continue
			}
			k := j
			for k < len(fileLines) && fileLines[k] != "}" {
				k++
			}
			for blank := first; blank <= k && blank < len(fileLines); blank++ {
				fileLines[blank] = ""
			}
			j = k
		}
	}
	for len(pending) > 0 {
		path := pending[len(pending)-1]
		pending = pending[:len(pending)-1]
		if _, exists := sources[path]; !exists || testFiles[path] {
			continue
		}
		testFiles[path] = true
		fileLines := strings.Split(sources[path], "\n")
		for j, line := range fileLines {
			if name, external, ok := rustModuleDeclaration(line); ok && external {
				_, _, pathAttr := rustModuleAttributes(fileLines, j)
				pending = append(pending, rustModuleFiles(path, name, pathAttr)...)
			}
		}
	}
	for path := range testFiles {
		delete(lines, path)
	}
	for path := range lines {
		if strings.HasSuffix(path, "_tests.rs") || strings.HasSuffix(path, "_test.rs") {
			delete(lines, path)
		}
	}
	return lines
}

var rustPathAttribute = regexp.MustCompile(`^#\[path\s*=\s*"([^"]+)"\s*\]$`)

// rustModuleAttributes reads the attribute lines directly above the module
// declaration on line declaration, in any order: the first of them, whether
// one is `#[cfg(test)]`, and the value of a `#[path = "..."]`.
func rustModuleAttributes(fileLines []string, declaration int) (first int, test bool, path string) {
	first = declaration
	for i := declaration - 1; i >= 0; i-- {
		attribute := strings.TrimSpace(fileLines[i])
		if !strings.HasPrefix(attribute, "#[") {
			break
		}
		first = i
		if attribute == "#[cfg(test)]" {
			test = true
		}
		if match := rustPathAttribute.FindStringSubmatch(attribute); match != nil {
			path = match[1]
		}
	}
	return first, test, path
}

var rustModuleLine = regexp.MustCompile(`^\s*(?:pub(?:\([a-z]+\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*([;{])`)

// rustModuleDeclaration parses `mod x;` (external) and `mod x {` (inline).
func rustModuleDeclaration(line string) (name string, external, ok bool) {
	match := rustModuleLine.FindStringSubmatch(line)
	if match == nil {
		return "", false, false
	}
	return match[1], match[2] == ";", true
}

// rustModuleFiles lists the files `mod name;` in declaring may load. A
// `#[path = "p"]` attribute names one file, relative to the declaring file's
// directory. Otherwise it is name.rs or name/mod.rs, beside lib.rs, main.rs and
// mod.rs, else under a directory named for the declaring file.
func rustModuleFiles(declaring, name, pathAttr string) []string {
	dir := pathpkg.Dir(declaring)
	if pathAttr != "" {
		return []string{pathpkg.Join(dir, pathAttr)}
	}
	if base := pathpkg.Base(declaring); base != "lib.rs" && base != "main.rs" && base != "mod.rs" {
		dir = pathpkg.Join(dir, strings.TrimSuffix(base, ".rs"))
	}
	return []string{pathpkg.Join(dir, name+".rs"), pathpkg.Join(dir, name, "mod.rs")}
}
