// Package groundtruth generates fixture repositories together with the answers
// Entire Graph must give for them. The answers come from the generator's own
// edge lists, never from running the engine, so a test that scores the engine
// against them catches a wrong edge that a golden file would have recorded as
// correct.
package groundtruth

import (
	"fmt"
	"math/rand/v2"
	"path"
	"slices"
	"strings"
)

// Language selects the source language a fixture is written in.
type Language string

const (
	TypeScript Language = "TypeScript"
	Python     Language = "Python"
)

// Seed is the seed the scoring tests generate their layered fixtures from.
// Recorded layered gaps are tied to it: changing it, or anything the
// generator draws from it, means re-deriving those entries.
const Seed uint64 = 3474

// Languages lists every language the generators write, in a fixed order.
var Languages = []Language{TypeScript, Python}

// Edge is a directed relation between two fixture endpoints. A module endpoint
// is its file path; a symbol endpoint is Symbol(file, qualifiedName).
type Edge struct {
	From, To string
}

func (e Edge) String() string { return e.From + " -> " + e.To }

// Symbol names a definition as "file#qualified.name".
func Symbol(file, qualifiedName string) string { return file + "#" + qualifiedName }

// Layer geometry. Every module in every layer defines the same two function
// names, so only correct import resolution tells their call targets apart.
const (
	layerCount  = 4
	layerWidth  = 5
	maxImports  = 3
	runName     = "run"
	helperName  = "helper"
	layerPrefix = "l"
)

// Module is one generated source module.
type Module struct {
	Path  string
	Layer int
	Index int
	// Directory is true when the module is a directory entry point
	// (index.ts or __init__.py) rather than a plain file.
	Directory bool
}

// Import is one generated import statement between two modules.
type Import struct {
	From, To string
	// Style names the resolution rule the specifier exercises.
	Style string
	// Spec is the specifier as written in the source.
	Spec string
}

// Layered is a generated layered module graph. Modules in layer i import only
// modules in deeper layers, and each module's run calls its own helper and the
// run of every module it imports.
type Layered struct {
	Seed     uint64
	Language Language
	Modules  []Module
	Imports  []Import
	Files    map[string]string
}

// Import styles. Each names one resolution rule of the engine, so removing
// that rule changes the answer for every import written in the style.
const (
	// TypeScript, plain file target.
	StyleTSExtensionless = "ts-extensionless" // "../l1/m2" probes m2.ts
	StyleTSJSExtension   = "ts-js-extension"  // "../l1/m2.js" maps to m2.ts
	StyleTSExact         = "ts-exact"         // "../l1/m2.ts" names the file
	// TypeScript, directory target.
	StyleTSDirectoryIndex = "ts-directory-index" // "../l1/m2" probes m2/index.ts
	StyleTSIndexJS        = "ts-index-js"        // "../l1/m2/index.js" maps to index.ts
	StyleTSIndexExact     = "ts-index-exact"     // "../l1/m2/index.ts"
	// Python; each works for plain and package modules.
	StylePyAbsoluteFrom   = "py-absolute-from"       // from app.l1.m2 import run as r
	StylePyRelativeFrom   = "py-relative-from"       // from ..l1.m2 import run as r
	StylePyImportAs       = "py-import-as"           // import app.l1.m2 as m; m.run()
	StylePyFromPackageMod = "py-from-package-module" // from app.l1 import m2 as m; m.run()
)

// Styles returns every import style a language's layered fixture uses.
func Styles(lang Language) []string {
	switch lang {
	case TypeScript:
		return []string{StyleTSExtensionless, StyleTSJSExtension, StyleTSExact, StyleTSDirectoryIndex, StyleTSIndexJS, StyleTSIndexExact}
	case Python:
		return []string{StylePyAbsoluteFrom, StylePyRelativeFrom, StylePyImportAs, StylePyFromPackageMod}
	}
	return nil
}

// GenerateLayered builds the layered fixture for one seed. The same seed and
// language always produce the same files and answers.
func GenerateLayered(seed uint64, lang Language) Layered {
	rng := rand.New(rand.NewPCG(seed, 3474))
	out := Layered{Seed: seed, Language: lang, Files: map[string]string{}}
	for layer := range layerCount {
		for index := range layerWidth {
			// Index 0 is always a directory module and index 1 always a
			// plain file, so both layouts exist in every layer.
			dir := index == 0 || (index > 1 && rng.IntN(3) == 0)
			out.Modules = append(out.Modules, Module{
				Path: modulePath(lang, layer, index, dir), Layer: layer, Index: index, Directory: dir,
			})
		}
	}

	targets := map[string][]int{}
	importers := map[int]bool{}
	for _, m := range out.Modules {
		if m.Layer == layerCount-1 {
			continue
		}
		var deeper []int
		for j, n := range out.Modules {
			if n.Layer > m.Layer {
				deeper = append(deeper, j)
			}
		}
		rng.Shuffle(len(deeper), func(a, b int) { deeper[a], deeper[b] = deeper[b], deeper[a] })
		for _, j := range deeper[:1+rng.IntN(maxImports)] {
			targets[m.Path] = append(targets[m.Path], j)
			importers[j] = true
		}
	}
	// Every module below the top layer gets at least one importer from the
	// layer directly above it, so each one has dependents to count.
	for j, n := range out.Modules {
		if n.Layer == 0 || importers[j] {
			continue
		}
		from := out.Modules[(n.Layer-1)*layerWidth+rng.IntN(layerWidth)]
		targets[from.Path] = append(targets[from.Path], j)
	}

	// Styles are dealt in a seeded order, separately for file and directory
	// targets, so every style appears once there are enough imports.
	fileStyles, dirStyles := splitStyles(lang)
	rng.Shuffle(len(fileStyles), func(a, b int) { fileStyles[a], fileStyles[b] = fileStyles[b], fileStyles[a] })
	rng.Shuffle(len(dirStyles), func(a, b int) { dirStyles[a], dirStyles[b] = dirStyles[b], dirStyles[a] })
	var fileTurn, dirTurn int
	for _, m := range out.Modules {
		ts := targets[m.Path]
		slices.Sort(ts)
		for _, j := range ts {
			to := out.Modules[j]
			var style string
			if to.Directory {
				style = dirStyles[dirTurn%len(dirStyles)]
				dirTurn++
			} else {
				style = fileStyles[fileTurn%len(fileStyles)]
				fileTurn++
			}
			out.Imports = append(out.Imports, Import{From: m.Path, To: to.Path, Style: style, Spec: specifier(lang, m, to, style)})
		}
	}

	for _, m := range out.Modules {
		out.Files[m.Path] = moduleSource(lang, m, out.importsFrom(m.Path))
	}
	if lang == Python {
		out.Files["app/__init__.py"] = ""
		for layer := range layerCount {
			out.Files[fmt.Sprintf("app/%s%d/__init__.py", layerPrefix, layer)] = ""
		}
	}
	return out
}

// ModulePaths returns every module path in generation order.
func (l Layered) ModulePaths() []string {
	paths := make([]string, len(l.Modules))
	for i, m := range l.Modules {
		paths[i] = m.Path
	}
	return paths
}

// ImportEdges returns the module-to-module import edges, sorted.
func (l Layered) ImportEdges() []Edge {
	edges := make([]Edge, 0, len(l.Imports))
	for _, imp := range l.Imports {
		edges = append(edges, Edge{From: imp.From, To: imp.To})
	}
	sortEdges(edges)
	return slices.Compact(edges)
}

// CallEdges returns every call edge the fixture contains: each run calls its
// own helper and the run of each module it imports. Helpers call nothing.
func (l Layered) CallEdges() []Edge {
	var edges []Edge
	for _, m := range l.Modules {
		edges = append(edges, Edge{From: RunSymbol(m.Path), To: Symbol(m.Path, helperName)})
		for _, imp := range l.importsFrom(m.Path) {
			edges = append(edges, Edge{From: RunSymbol(m.Path), To: RunSymbol(imp.To)})
		}
	}
	sortEdges(edges)
	return slices.Compact(edges)
}

// Dependents returns every module that depends on module, directly or
// transitively, computed from the generator's import list. Sorted.
func (l Layered) Dependents(module string) []string {
	importers := map[string][]string{}
	for _, imp := range l.Imports {
		importers[imp.To] = append(importers[imp.To], imp.From)
	}
	seen := map[string]bool{}
	queue := []string{module}
	for len(queue) > 0 {
		next := queue[0]
		queue = queue[1:]
		for _, from := range importers[next] {
			if !seen[from] {
				seen[from] = true
				queue = append(queue, from)
			}
		}
	}
	out := make([]string, 0, len(seen))
	for m := range seen {
		out = append(out, m)
	}
	slices.Sort(out)
	return out
}

// RunSymbol names a module's run function.
func RunSymbol(module string) string { return Symbol(module, runName) }

// RunName is the function name every module shares.
const RunName = runName

func (l Layered) importsFrom(module string) []Import {
	var out []Import
	for _, imp := range l.Imports {
		if imp.From == module {
			out = append(out, imp)
		}
	}
	return out
}

func splitStyles(lang Language) (file, dir []string) {
	switch lang {
	case TypeScript:
		return []string{StyleTSExtensionless, StyleTSJSExtension, StyleTSExact},
			[]string{StyleTSDirectoryIndex, StyleTSIndexJS, StyleTSIndexExact}
	case Python:
		all := Styles(Python)
		return slices.Clone(all), slices.Clone(all)
	}
	panic("groundtruth: unknown language " + string(lang))
}

func modulePath(lang Language, layer, index int, dir bool) string {
	switch lang {
	case TypeScript:
		if dir {
			return fmt.Sprintf("src/%s%d/m%d/index.ts", layerPrefix, layer, index)
		}
		return fmt.Sprintf("src/%s%d/m%d.ts", layerPrefix, layer, index)
	case Python:
		if dir {
			return fmt.Sprintf("app/%s%d/m%d/__init__.py", layerPrefix, layer, index)
		}
		return fmt.Sprintf("app/%s%d/m%d.py", layerPrefix, layer, index)
	}
	panic("groundtruth: unknown language " + string(lang))
}

func specifier(lang Language, from, to Module, style string) string {
	switch lang {
	case TypeScript:
		// The module's own name, without index.ts for directories.
		target := fmt.Sprintf("src/%s%d/m%d", layerPrefix, to.Layer, to.Index)
		rel, ok := relative(path.Dir(from.Path), target)
		if !ok {
			panic("groundtruth: no relative path for " + target)
		}
		switch style {
		case StyleTSExtensionless, StyleTSDirectoryIndex:
			return rel
		case StyleTSJSExtension:
			return rel + ".js"
		case StyleTSExact:
			return rel + ".ts"
		case StyleTSIndexJS:
			return rel + "/index.js"
		case StyleTSIndexExact:
			return rel + "/index.ts"
		}
	case Python:
		dotted := fmt.Sprintf("app.%s%d.m%d", layerPrefix, to.Layer, to.Index)
		switch style {
		case StylePyAbsoluteFrom, StylePyImportAs:
			return dotted
		case StylePyRelativeFrom:
			// A plain module's package is app.lN; a package module's is
			// app.lN.mM, one level deeper. Both climb to app.
			dots := ".."
			if from.Directory {
				dots = "..."
			}
			return dots + strings.TrimPrefix(dotted, "app.")
		case StylePyFromPackageMod:
			return dotted
		}
	}
	panic("groundtruth: unknown style " + style)
}

// relative returns a "./" or "../" specifier from dir to target.
func relative(dir, target string) (string, bool) {
	from := strings.Split(dir, "/")
	to := strings.Split(target, "/")
	common := 0
	for common < len(from) && common < len(to) && from[common] == to[common] {
		common++
	}
	if common == len(to) {
		return "", false
	}
	var parts []string
	for range from[common:] {
		parts = append(parts, "..")
	}
	if len(parts) == 0 {
		parts = append(parts, ".")
	}
	return strings.Join(append(parts, to[common:]...), "/"), true
}

func moduleSource(lang Language, m Module, imports []Import) string {
	value := m.Layer*10 + m.Index
	var b strings.Builder
	var calls []string
	switch lang {
	case TypeScript:
		for i, imp := range imports {
			if i%2 == 0 {
				fmt.Fprintf(&b, "import { %s as %s%d } from %q;\n", runName, runName, i, imp.Spec)
				calls = append(calls, fmt.Sprintf("%s%d()", runName, i))
			} else {
				fmt.Fprintf(&b, "import * as mod%d from %q;\n", i, imp.Spec)
				calls = append(calls, fmt.Sprintf("mod%d.%s()", i, runName))
			}
		}
		if len(imports) > 0 {
			b.WriteString("\n")
		}
		fmt.Fprintf(&b, "export function %s(): number {\n  return %d;\n}\n\n", helperName, value)
		fmt.Fprintf(&b, "export function %s(): number {\n  return %s;\n}\n", runName, strings.Join(append([]string{helperName + "()"}, calls...), " + "))
	case Python:
		for i, imp := range imports {
			switch imp.Style {
			case StylePyAbsoluteFrom, StylePyRelativeFrom:
				fmt.Fprintf(&b, "from %s import %s as %s_%d\n", imp.Spec, runName, runName, i)
				calls = append(calls, fmt.Sprintf("%s_%d()", runName, i))
			case StylePyImportAs:
				fmt.Fprintf(&b, "import %s as mod_%d\n", imp.Spec, i)
				calls = append(calls, fmt.Sprintf("mod_%d.%s()", i, runName))
			case StylePyFromPackageMod:
				pkg, name, _ := strings.Cut(imp.Spec[len("app."):], ".")
				fmt.Fprintf(&b, "from app.%s import %s as mod_%d\n", pkg, name, i)
				calls = append(calls, fmt.Sprintf("mod_%d.%s()", i, runName))
			}
		}
		if len(imports) > 0 {
			b.WriteString("\n\n")
		}
		fmt.Fprintf(&b, "def %s():\n    return %d\n\n\n", helperName, value)
		fmt.Fprintf(&b, "def %s():\n    return %s\n", runName, strings.Join(append([]string{helperName + "()"}, calls...), " + "))
	}
	return b.String()
}

func sortEdges(edges []Edge) {
	slices.SortFunc(edges, func(a, b Edge) int {
		if c := strings.Compare(a.From, b.From); c != 0 {
			return c
		}
		return strings.Compare(a.To, b.To)
	})
}
