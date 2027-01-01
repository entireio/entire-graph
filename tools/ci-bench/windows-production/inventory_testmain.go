//go:build ignore

// Read target-selected go list inputs once. Report TestMain declarations
// for compiled shards and runnable roots for the remaining packages. The
// declaration slice is normalized to LF before hashing so Git checkout line-
// ending policy cannot change the identity of otherwise identical Go source.
package main

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"go/ast"
	"go/doc"
	"go/parser"
	"go/token"
	"io"
	"os"
	"path/filepath"
	"sort"
	"strings"
	"unicode"
	"unicode/utf8"
)

const outputSchema = "entire-graph.windows-ci.source-inventory.v1"

type inventoryInput struct {
	HeavyPackages map[string]packageInput
	OtherPackages map[string]packageInput
}

type packageInput struct {
	Dir          string
	TestGoFiles  []string
	XTestGoFiles []string
}

type declaration struct {
	File                   string `json:"file"`
	NormalizedSourceSHA256 string `json:"normalizedSourceSha256"`
}

type output struct {
	OtherRoots   map[string][]string      `json:"otherRoots"`
	Schema       string                   `json:"schema"`
	Declarations map[string][]declaration `json:"declarations"`
}

func normalizedDeclarationHash(source []byte) string {
	// CRLF is the expected Windows checkout variation. Normalizing remaining
	// lone CR bytes as well gives this field one explicit, platform-independent
	// text policy instead of depending on a Git client's checkout settings.
	normalized := bytes.ReplaceAll(source, []byte("\r\n"), []byte("\n"))
	normalized = bytes.ReplaceAll(normalized, []byte("\r"), []byte("\n"))
	digest := sha256.Sum256(normalized)
	return hex.EncodeToString(digest[:])
}

func inspectFile(directory, name string) ([]declaration, error) {
	if name == "" || filepath.Base(name) != name {
		return nil, fmt.Errorf("unsafe target-selected test file %q", name)
	}
	path := filepath.Join(directory, name)
	source, err := os.ReadFile(path)
	if err != nil {
		return nil, fmt.Errorf("read target-selected test file %q: %w", name, err)
	}
	files := token.NewFileSet()
	parsed, err := parser.ParseFile(files, path, source, 0)
	if err != nil {
		return nil, fmt.Errorf("parse target-selected test file %q: %w", name, err)
	}
	tokenFile := files.File(parsed.Pos())
	if tokenFile == nil {
		return nil, fmt.Errorf("target-selected test file %q has no token file", name)
	}
	var result []declaration
	for _, candidate := range parsed.Decls {
		function, ok := candidate.(*ast.FuncDecl)
		if !ok || function.Recv != nil || function.Name.Name != "TestMain" {
			continue
		}
		start := tokenFile.Offset(function.Pos())
		end := tokenFile.Offset(function.End())
		if start < 0 || end < start || end > len(source) {
			return nil, fmt.Errorf("invalid TestMain source range in %q", name)
		}
		result = append(result, declaration{
			File:                   name,
			NormalizedSourceSHA256: normalizedDeclarationHash(source[start:end]),
		})
	}
	return result, nil
}

// Match cmd/go's test name rule. Signatures are checked by go test.
func hasPrefix(name, prefix string) bool {
	suffix, ok := strings.CutPrefix(name, prefix)
	first, _ := utf8.DecodeRuneInString(suffix)
	return ok && !unicode.IsLower(first)
}

// TestMain(*testing.T) is a regular test. TestMain(*testing.M) is not.
func isMainTest(fn *ast.FuncDecl) bool {
	if fn.Type.Params.NumFields() != 1 {
		return false
	}
	star, ok := fn.Type.Params.List[0].Type.(*ast.StarExpr)
	if !ok {
		return false
	}
	switch id := star.X.(type) {
	case *ast.Ident:
		return id.Name == "T"
	case *ast.SelectorExpr:
		return id.Sel.Name == "T"
	}
	return false
}

func otherRoots(pkg packageInput) ([]string, error) {
	roots := []string{}
	for _, name := range append(pkg.TestGoFiles, pkg.XTestGoFiles...) {
		if !filepath.IsAbs(pkg.Dir) || name == "" || filepath.Base(name) != name {
			return nil, fmt.Errorf("invalid target test file %q in %q", name, pkg.Dir)
		}
		file, err := parser.ParseFile(token.NewFileSet(), filepath.Join(pkg.Dir, name), nil, parser.ParseComments)
		if err != nil {
			return nil, err
		}
		for _, decl := range file.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok || fn.Recv != nil {
				continue
			}
			n := fn.Name.Name
			if n == "TestMain" && !isMainTest(fn) {
				continue
			}
			if hasPrefix(n, "Test") || hasPrefix(n, "Fuzz") {
				roots = append(roots, n)
			}
		}
		// Use the same example discovery as cmd/go, including explicit empty output.
		for _, example := range doc.Examples(file) {
			if example.Output != "" || example.EmptyOutput {
				roots = append(roots, "Example"+example.Name)
			}
		}
	}
	sort.Strings(roots)
	return roots, nil
}

func testMainDeclarations(input packageInput) ([]declaration, error) {
	if input.Dir == "" || !filepath.IsAbs(input.Dir) {
		return nil, fmt.Errorf("go-list package directory is not absolute: %q", input.Dir)
	}
	selected := append(append([]string(nil), input.TestGoFiles...), input.XTestGoFiles...)
	seen := make(map[string]bool, len(selected))
	declarations := make([]declaration, 0)
	for _, name := range selected {
		if seen[name] {
			return nil, fmt.Errorf("go-list selected test file %q more than once", name)
		}
		seen[name] = true
		found, err := inspectFile(input.Dir, name)
		if err != nil {
			return nil, err
		}
		declarations = append(declarations, found...)
	}
	sort.Slice(declarations, func(i, j int) bool {
		if declarations[i].File != declarations[j].File {
			return declarations[i].File < declarations[j].File
		}
		return declarations[i].NormalizedSourceSHA256 < declarations[j].NormalizedSourceSHA256
	})
	return declarations, nil
}

func run(reader io.Reader, writer io.Writer) error {
	decoder := json.NewDecoder(reader)
	var input inventoryInput
	if err := decoder.Decode(&input); err != nil {
		return fmt.Errorf("decode go-list package: %w", err)
	}
	var trailing any
	if err := decoder.Decode(&trailing); err != io.EOF {
		if err == nil {
			return fmt.Errorf("go-list input contains more than one JSON value")
		}
		return fmt.Errorf("decode trailing go-list input: %w", err)
	}
	declarations := make(map[string][]declaration)
	for path, pkg := range input.HeavyPackages {
		found, err := testMainDeclarations(pkg)
		if err != nil {
			return fmt.Errorf("%s: %w", path, err)
		}
		declarations[path] = found
	}
	others := make(map[string][]string)
	for path, pkg := range input.OtherPackages {
		roots, err := otherRoots(pkg)
		if err != nil {
			return fmt.Errorf("%s: %w", path, err)
		}
		others[path] = roots
	}
	return json.NewEncoder(writer).Encode(output{
		OtherRoots:   others,
		Schema:       outputSchema,
		Declarations: declarations,
	})
}

func main() {
	if err := run(os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "error:", err)
		os.Exit(2)
	}
}
