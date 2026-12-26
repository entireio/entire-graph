//go:build ignore

// Turn the package inventory from go list on stdin into exact test selections.
// CI still inventories and runs the entire suite independently of this tool.
package main

import (
	"bufio"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/doc"
	"go/parser"
	"go/token"
	"io"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"

	toml "github.com/pelletier/go-toml/v2"
)

const manifest = "scripts/go-test-tiers.txt"

var areas = []string{"local", "search", "repo", "cache", "diff-risk", "robustness"}

// Check the source tree independently of this host's build tags. A new
// Windows-only file must also fail the guard on Linux.
func assignments() (map[string]string, error) {
	f, err := os.Open(manifest)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	files := map[string]string{}
	lines := bufio.NewScanner(f)
	for n := 1; lines.Scan(); n++ {
		row := strings.Fields(lines.Text())
		if len(row) == 0 || strings.HasPrefix(row[0], "#") {
			continue
		}
		if len(row) != 2 || !slices.Contains(areas, row[0]) {
			return nil, fmt.Errorf("%s:%d: expected one of %v and a test path", manifest, n, areas)
		}
		if files[row[1]] != "" {
			return nil, fmt.Errorf("%s:%d: duplicate tier for %s", manifest, n, row[1])
		}
		files[row[1]] = row[0]
	}
	if err := lines.Err(); err != nil {
		return nil, err
	}
	unseen := maps.Clone(files)
	err = filepath.WalkDir(".", func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		name := entry.Name()
		if path == "." {
			return nil
		}
		hidden := strings.HasPrefix(name, ".") || strings.HasPrefix(name, "_")
		if entry.IsDir() {
			if hidden || name == "vendor" || name == "testdata" {
				return filepath.SkipDir
			}
			if _, err := os.Stat(filepath.Join(path, "go.mod")); err == nil {
				return filepath.SkipDir
			}
			return nil
		}
		if !hidden && strings.HasSuffix(name, "_test.go") {
			path = filepath.ToSlash(path)
			if files[path] == "" {
				return fmt.Errorf("%s has no tier: add it to %s", path, manifest)
			}
			delete(unseen, path)
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if len(unseen) > 0 {
		return nil, fmt.Errorf("%s: stale test paths %v", manifest, slices.Sorted(maps.Keys(unseen)))
	}
	return files, nil
}

// Only declarations count. Strings containing Go source, methods, TestMain
// setup, benchmarks and examples without output are not runnable roots.
func roots(path string) ([]string, error) {
	file, err := parser.ParseFile(token.NewFileSet(), path, nil, parser.ParseComments|parser.SkipObjectResolution)
	if err != nil {
		return nil, err
	}
	var names []string
	for _, decl := range file.Decls {
		fn, ok := decl.(*ast.FuncDecl)
		if !ok || fn.Recv != nil {
			continue
		}
		name := fn.Name.Name
		if name == "TestMain" && fn.Type.Params.NumFields() == 1 {
			// TestMain(*testing.T) is an ordinary test. Only *M is setup.
			if ptr, ok := fn.Type.Params.List[0].Type.(*ast.StarExpr); ok {
				typ := ptr.X
				if sel, ok := typ.(*ast.SelectorExpr); ok {
					typ = sel.Sel
				}
				if id, ok := typ.(*ast.Ident); ok && id.Name == "M" {
					continue
				}
			}
		}
		for _, prefix := range []string{"Test", "Fuzz"} {
			if rest, ok := strings.CutPrefix(name, prefix); ok {
				r, _ := utf8.DecodeRuneInString(rest)
				if !unicode.IsLower(r) {
					names = append(names, name)
				}
			}
		}
	}
	for _, example := range doc.Examples(file) {
		if example.Output != "" || example.EmptyOutput {
			names = append(names, "Example"+example.Name)
		}
	}
	return names, nil
}

type plan map[string][][]string

// Use go list's target selection, including external tests. Keep whole
// packages together so go test can schedule them as usual.
func selections(files map[string]string) (plan, error) {
	root, err := os.Getwd()
	if err != nil {
		return nil, err
	}
	result := plan{}
	whole := map[string][]string{}
	decoder := json.NewDecoder(os.Stdin)
	for {
		var pkg struct {
			Dir                       string
			TestGoFiles, XTestGoFiles []string
		}
		if err := decoder.Decode(&pkg); err == io.EOF {
			break
		} else if err != nil {
			return nil, err
		}
		dir, err := filepath.Rel(root, pkg.Dir)
		if err != nil {
			return nil, err
		}
		arg := "./" + filepath.ToSlash(dir)
		if dir == "." {
			arg = "."
		}
		byArea := map[string][]string{}
		seen := map[string]string{}
		for _, name := range append(pkg.TestGoFiles, pkg.XTestGoFiles...) {
			path := filepath.ToSlash(filepath.Join(dir, name))
			area := files[path]
			if area == "" {
				return nil, fmt.Errorf("%s has no tier in %s", path, manifest)
			}
			names, err := roots(path)
			if err != nil {
				return nil, err
			}
			for _, name := range names {
				if other := seen[name]; other != "" {
					return nil, fmt.Errorf("ambiguous %s in %s and %s", name, other, path)
				}
				seen[name] = path
				byArea[area] = append(byArea[area], name)
			}
		}
		for area, names := range byArea {
			if len(byArea) == 1 {
				whole[area] = append(whole[area], arg)
				continue
			}
			// Names are Go identifiers. Anchor the alternation as a group
			// so prefix siblings cannot leak in and all subtests still run.
			// Leave space for go test and the test binary on Windows.
			limit := 96 << 10
			if runtime.GOOS == "windows" {
				limit = 24 << 10
			}
			slices.Sort(names)
			for len(names) > 0 {
				// Count both anchors and parentheses, with one fewer | than names.
				n, size := 0, len("^()$")-1
				for n < len(names) && size+len(names[n])+1 <= limit {
					size += len(names[n]) + 1
					n++
				}
				if n == 0 {
					return nil, fmt.Errorf("test name too long in %s", arg)
				}
				pattern := "^(" + strings.Join(names[:n], "|") + ")$"
				result[area] = append(result[area], []string{"test", "-timeout", "30m", "-run", pattern, arg})
				names = names[n:]
			}
		}
	}
	for area, packages := range whole {
		result[area] = append(result[area], append([]string{"test", "-timeout", "30m"}, packages...))
	}
	return result, nil
}

func run() error {
	// Let the tier guard inspect the real task definitions with the same
	// TOML decoder as the CLI tests. Python 3.9 has no built-in TOML reader.
	if len(os.Args) == 2 && os.Args[1] == "-tasks" {
		raw, err := os.ReadFile("mise.toml")
		if err != nil {
			return err
		}
		var cfg struct {
			Tasks map[string]any `toml:"tasks"`
		}
		if err := toml.Unmarshal(raw, &cfg); err != nil {
			return err
		}
		return json.NewEncoder(os.Stdout).Encode(cfg.Tasks)
	}
	if len(os.Args) != 2 || os.Args[1] != "-plan" {
		return fmt.Errorf("use scripts/go_test_tiers.py to select a tier")
	}
	files, err := assignments()
	if err != nil {
		return err
	}
	tasks, err := selections(files)
	if err != nil {
		return err
	}
	if len(tasks) == 0 {
		return fmt.Errorf("no runnable Go tests in package inventory")
	}
	return json.NewEncoder(os.Stdout).Encode(tasks)
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
