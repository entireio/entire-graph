package sem

/*
#include <stdint.h>
#include <stddef.h>

typedef struct { const char *bytes; size_t size; } IndexView;
typedef struct { intptr_t start, end, parent; } IndexRange;
extern void rust_lexical(IndexRange *, size_t);
extern void *rust_index_new(void);
extern void rust_index_free(void *);
extern void rust_index_add(void *, uint32_t, IndexView, IndexView, size_t);
extern size_t rust_container(void *, IndexView, IndexView);
extern size_t rust_local(void *, IndexView, IndexView);
extern size_t rust_go_package(void *, IndexView, IndexView);
*/
import "C"

import (
	"path/filepath"
	"strings"
	"unsafe"
)

func indexView(s string) C.IndexView {
	return C.IndexView{bytes: (*C.char)(unsafe.Pointer(unsafe.StringData(s))), size: C.size_t(len(s))}
}

func lexicalEntityParents(entities []Entity) []int {
	rows := make([]C.IndexRange, len(entities))
	for i, e := range entities {
		rows[i].start, rows[i].end = C.intptr_t(e.StartLine), C.intptr_t(e.EndLine)
	}
	C.rust_lexical(unsafe.SliceData(rows), C.size_t(len(rows)))
	parents := make([]int, len(rows))
	for i, r := range rows {
		parents[i] = int(r.parent)
	}
	return parents
}

// Native state is built on the reducer thread, then shared immutably with
// relation workers. Ordinals refer to the unchanged provider records.
type rustStructure struct {
	ptr             unsafe.Pointer
	types           []*SymbolRecord
	files, packages []string
}

func newRustStructure() *rustStructure {
	return &rustStructure{ptr: C.rust_index_new()}
}
func (s *rustStructure) close() { C.rust_index_free(s.ptr) }
func (s *rustStructure) addFile(path string) {
	s.files = append(s.files, path)
	C.rust_index_add(s.ptr, 0, indexView(path), C.IndexView{}, C.size_t(len(s.files)))
}
func (s *rustStructure) addType(sym *SymbolRecord) {
	s.types = append(s.types, sym)
	C.rust_index_add(s.ptr, 1, indexView(sym.Name), indexView(sym.FilePath), C.size_t(len(s.types)))
}
func (s *rustStructure) container(name, file string) *SymbolRecord {
	n := C.rust_container(s.ptr, indexView(name), indexView(file))
	if n == 0 {
		return nil
	}
	return s.types[n-1]
}
func (s *rustStructure) addPackages(m manifestImportResolver) {
	for name, file := range m.goPackages {
		s.packages = append(s.packages, file)
		C.rust_index_add(s.ptr, 2, indexView(name), C.IndexView{}, C.size_t(len(s.packages)))
	}
}
func (s *rustStructure) local(path, spec string) (string, bool) {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".c", ".h", ".cc", ".cpp", ".cxx", ".hh", ".hpp", ".hxx":
		spec = strings.TrimSpace(filepath.ToSlash(spec))
	}
	n := C.rust_local(s.ptr, indexView(path), indexView(spec))
	if n == 0 {
		return "", false
	}
	return s.files[n-1], true
}
func (s *rustStructure) manifest(m manifestImportResolver, path, spec string) (manifestImportResolution, bool) {
	if !strings.EqualFold(filepath.Ext(path), ".go") {
		return m.resolve(path, spec)
	}
	n := C.rust_go_package(s.ptr, indexView(m.goModule), indexView(strings.TrimSpace(spec)))
	if n == 0 || s.packages[n-1] == filepath.ToSlash(path) {
		return manifestImportResolution{}, false
	}
	return manifestImportResolution{Path: s.packages[n-1], Confidence: 0.93, Scope: "module", Reason: "Go module import resolved through go.mod", EvidenceKind: "go_mod_import"}, true
}
