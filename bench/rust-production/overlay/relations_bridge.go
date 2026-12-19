package sem

/*
#include <stdint.h>
#include <stddef.h>

typedef struct { size_t start, size; } RelText;
typedef struct {
    RelText id, name, path, language, kind, qualified, signature;
    int64_t first, last;
    size_t index, group;
    uint8_t local, bodyless, matched, package_dir;
} RelSymbol;
typedef struct { size_t pos, rule, count; } RelChoice;
extern size_t rust_call_targets(const uint8_t*, size_t, const RelSymbol*, size_t, size_t, size_t, size_t, uint8_t, uint8_t, uint8_t, RelChoice*);
*/
import "C"

import (
	"fmt"
	"path/filepath"
	"strings"
	"sync"
	"unsafe"
)

// The scratch arena contains no Go pointers. Rust borrows both slices for
// one synchronous call and returns symbol indices and provenance tags.
// Candidate paths are matched by the same module resolver as other imports.
type relArena struct {
	bytes   []byte
	symbols []C.RelSymbol
	choices []C.RelChoice
}

var relPool = sync.Pool{New: func() any { return new(relArena) }}

func (a *relArena) text(s string) C.RelText {
	t := C.RelText{start: C.size_t(len(a.bytes)), size: C.size_t(len(s))}
	a.bytes = append(a.bytes, s...)
	return t
}

func relBit(b bool) C.uint8_t {
	if b {
		return 1
	}
	return 0
}

func (a *relArena) add(s *SymbolRecord, i, group int, matched, packageDir, export bool) {
	d := C.RelSymbol{
		id: a.text(s.ID), name: a.text(s.Name), path: a.text(s.FilePath),
		language: a.text(s.Language), kind: a.text(s.Kind), qualified: a.text(s.QualifiedName),
		first: C.int64_t(s.StartLine), last: C.int64_t(s.EndLine),
		index: C.size_t(i), group: C.size_t(group), local: relBit(s.Local),
		bodyless: relBit(s.bodyless), matched: relBit(matched), package_dir: relBit(packageDir),
	}
	if export {
		d.signature = a.text(strings.TrimSpace(s.Signature))
	}
	a.symbols = append(a.symbols, d)
}

func resolveCallTargetsWithRawImportDeclarations(name string, from SymbolRecord, candidates, rawCandidates []SymbolRecord, rawImportModuleSets [][]string, sameFile []SymbolRecord, importsByName map[string][]string, allowMethodTargets bool) []resolvedCallTarget {
	return rustCallTargets(name, from, candidates, rawCandidates, rawImportModuleSets, sameFile, importsByName[name], allowMethodTargets, false)
}

func resolveImportedCallTargets(name string, from SymbolRecord, candidates []SymbolRecord, importsByName map[string][]string, allowMethodTargets bool) []resolvedCallTarget {
	return rustCallTargets(name, from, candidates, nil, nil, nil, importsByName[name], allowMethodTargets, true)
}

func resolveUniqueRawImportedCallTarget(name string, from SymbolRecord, candidates []SymbolRecord, moduleSets [][]string, allowMethodTargets bool) ([]resolvedCallTarget, bool) {
	return rustCallTargets(name, from, nil, candidates, moduleSets, nil, nil, allowMethodTargets, true), len(moduleSets) > 0
}

func rustCallTargets(name string, from SymbolRecord, candidates, raw []SymbolRecord, sets [][]string, file []SymbolRecord, modules []string, allowMethods, importsOnly bool) []resolvedCallTarget {
	a := relPool.Get().(*relArena)
	defer func() {
		// Do not retain enormous buffers from unusually common names.
		if cap(a.symbols) <= 8192 && cap(a.bytes) <= 4<<20 {
			a.bytes, a.symbols = a.bytes[:0], a.symbols[:0]
			relPool.Put(a)
		}
	}()
	// Entry zero carries caller identity and the lookup key.
	caller := from
	caller.Name = name
	a.add(&caller, 0, 0, false, false, false)
	for i := range file {
		if file[i].Name == name {
			a.add(&file[i], i, 0, false, false, false)
		}
	}
	globalStart := len(a.symbols)
	packageLookup := from.Language == "Go" || from.Language == "Dart"
	var dir string
	if packageLookup {
		dir = filepath.ToSlash(filepath.Dir(from.FilePath))
	}
	export := len(modules) > 0 && (from.Language == "JavaScript" || from.Language == "TypeScript")
	for i := range candidates {
		to := &candidates[i]
		a.add(to, i, 0, importedNameMatchesFile(modules, from.FilePath, to.FilePath), packageLookup && inSlashDir(to.FilePath, dir), export)
	}
	rawStart := len(a.symbols)
	if raw == nil {
		sets = nil
	}
	for g, bindings := range sets {
		for i := range raw {
			if importedNameMatchesFile(bindings, from.FilePath, raw[i].FilePath) {
				a.add(&raw[i], i, g, false, false, false)
			}
		}
	}
	n := len(a.symbols)
	if cap(a.choices) < n {
		a.choices = make([]C.RelChoice, n)
	}
	count := C.rust_call_targets((*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(a.bytes))), C.size_t(len(a.bytes)), &a.symbols[0], C.size_t(n), C.size_t(globalStart), C.size_t(rawStart), C.size_t(len(sets)), relBit(allowMethods), relBit(export), relBit(importsOnly), &a.choices[0])
	if count == 0 {
		return nil
	}
	targets := make([]resolvedCallTarget, count)
	for i, c := range a.choices[:count] {
		pos := int(c.pos)
		index := a.symbols[pos].index
		var sym *SymbolRecord
		switch {
		case pos < globalStart:
			sym = &file[index]
		case pos < rawStart:
			sym = &candidates[index]
		default:
			sym = &raw[index]
		}
		targets[i] = relTarget(*sym, c)
	}
	if a.choices[0].rule == 1 {
		return appendSQLDerivedDuplicateTargets(targets, from, candidates)
	}
	return targets
}

// Keep the public strings and confidence values at the Go record boundary.
func relTarget(s SymbolRecord, c C.RelChoice) resolvedCallTarget {
	switch c.rule {
	case 1:
		return resolvedCallTarget{s, 0.92, "direct call expression resolved to same-file symbol", "exact", "file"}
	case 2:
		return resolvedCallTarget{s, 0.62, fmt.Sprintf("ambiguous same-file call: nearest candidate among %d same-name declarations", c.count), "name_only", "file"}
	case 3:
		return resolvedCallTarget{s, 0.86, "direct call expression resolved through import path", "import_resolved", "module"}
	case 4:
		return resolvedCallTarget{s, 0.64, "JS/TS imported name matched unique exported workspace symbol", "import_resolved", "module"}
	case 5:
		return resolvedCallTarget{s, 0.62, fmt.Sprintf("ambiguous imported call: candidate among %d same-name declarations", c.count), "name_only", "module"}
	case 6:
		return resolvedCallTarget{s, 0.84, "direct call expression resolved through imported module path", "import_resolved", "module"}
	case 7:
		return resolvedCallTarget{s, 0.80, "direct call expression resolved to same-package symbol", "package", "module"}
	case 8:
		return resolvedCallTarget{s, 0.80, "direct call expression resolved to same-directory symbol", "package", "module"}
	case 9:
		return resolvedCallTarget{s, 0.68, "direct call expression matched globally unique symbol name", "name_only", "workspace"}
	case 10:
		return resolvedCallTarget{s, 0.55, fmt.Sprintf("ambiguous bare call: candidate among %d same-name declarations", c.count), "name_only", "workspace"}
	case 11:
		return resolvedCallTarget{s, 0.62, "direct call expression matched C/C++ overload set in one file", "name_only", "workspace"}
	default:
		panic("invalid Rust call rule")
	}
}
