//go:build source

package main

import (
	"bytes"
	"errors"
	"fmt"
	"math"
	"os"
	"path"
	"unicode/utf8"
)

// Keep these tags in sync with native/bridge.h.
const (
	function = 1 + iota
	method
	typeDecl
	directCall
	memberCall
	moduleImport
)

type fact struct {
	name        string
	kind, start uint32
	parent      uint32 // One-based index within the file. Zero denotes top level.
	node        uint32 // Filled when declarations enter the graph.
}

// Spans arrive in syntax tree preorder. Copy just the names so facts can
// outlive both the input byte slice and the parser's scratch space.
func extract(data []byte, spans []span) []fact {
	type scope struct{ end, ordinal uint32 }
	var stack []scope
	rows := make([]fact, 0, len(spans))
	for _, s := range spans {
		for len(stack) > 0 {
			top := stack[len(stack)-1]
			// Multiple names from one C typedef share a span and are siblings.
			if s.start < top.end && s.end <= top.end && (s.start != rows[top.ordinal-1].start || s.end != top.end) {
				break
			}
			stack = stack[:len(stack)-1]
		}

		name := data[s.nameStart:s.nameEnd]
		if s.kind == moduleImport {
			name = bytes.Trim(name, "`'\"<>")
		}
		if len(name) == 0 || !utf8.Valid(name) {
			continue
		}

		var parent uint32
		switch s.kind {
		case function, method, typeDecl:
			if len(stack) > 0 {
				parent = stack[len(stack)-1].ordinal
			}
			stack = append(stack, scope{s.end, uint32(len(rows) + 1)})
		case directCall, memberCall:
			// A call belongs to the nearest callable, even through a local type.
			for i := len(stack) - 1; i >= 0; i-- {
				ord := stack[i].ordinal
				if rows[ord-1].kind != typeDecl {
					parent = ord
					break
				}
			}
			if parent == 0 {
				continue
			}
		case moduleImport:
		default:
			continue
		}
		rows = append(rows, fact{name: string(name), kind: s.kind, start: s.start, parent: parent})
	}
	return rows
}

// Each populated scope has either a unique candidate or an ambiguity marker.
// Once a tier has any definitions, it shadows every more distant tier.
type targetKey struct {
	name           string
	scope          uint32
	kind, language uint8
}

type callIndex map[targetKey]uint32

type location struct {
	file, dir uint32
	language  uint8
}

func (l location) key(name string, kind uint32) targetKey {
	return targetKey{name: name, kind: uint8(kind), language: l.language}
}

func (index callIndex) add(l location, f fact) {
	key := l.key(f.name, f.kind)
	for _, scope := range [3]uint32{l.file, l.dir, 0} {
		key.scope = scope
		if _, exists := index[key]; exists {
			index[key] = math.MaxUint32
		} else {
			index[key] = f.node
		}
	}
}

func (index callIndex) lookup(l location, f fact) (uint32, bool) {
	kind := uint32(function)
	if f.kind == memberCall {
		kind = method
	}
	key := l.key(f.name, kind)
	for _, scope := range [3]uint32{l.file, l.dir, 0} {
		key.scope = scope
		if node, exists := index[key]; exists {
			return node, node != math.MaxUint32
		}
	}
	return 0, false
}

func (t *table) intern(value string) (uint32, error) {
	if id, ok := t.ids[value]; ok {
		return id, nil
	}
	if uint64(len(t.text)) >= math.MaxUint32 {
		return 0, errors.New("too many distinct IDs")
	}
	id := uint32(len(t.text))
	t.text = append(t.text, value)
	t.ids[value] = id
	return id, nil
}

func buildSource(root string, jobs int) (*graph, error) {
	files, err := readSources(root, jobs, extract)
	if err != nil {
		return nil, err
	}
	return resolve(files)
}

func resolve(files []sourceFile[[]fact]) (*graph, error) {
	g := &graph{names: make(map[string][]uint32)}
	g.nodes.ids = make(map[string]uint32)
	g.kinds.ids = make(map[string]uint32)
	var edges []edge
	emit := func(from, to uint32, relation string) error {
		if uint64(len(edges)) >= math.MaxUint32 {
			return errors.New("too many edges")
		}
		kind, err := g.kinds.intern(relation)
		if err != nil {
			return err
		}
		edges = append(edges, edge{from, to, kind})
		return nil
	}

	// Reserve zero for workspace scope, then assign disjoint IDs to files and directories.
	if uint64(len(files)) > math.MaxUint32/2 {
		return nil, errors.New("too many source files")
	}
	locs := make([]location, len(files))
	dirs := make(map[string]uint32)
	index := make(callIndex)
	var contains, imports, calls, unresolved int
	for i, file := range files {
		dir := path.Dir(file.path)
		if dirs[dir] == 0 {
			dirs[dir] = uint32(len(files) + len(dirs) + 1)
		}
		loc := location{file: uint32(i + 1), dir: dirs[dir]}
		switch path.Ext(file.path) {
		case ".c", ".h":
			loc.language = 1
		case ".go":
			loc.language = 2
		case ".ts", ".tsx":
			loc.language = 3
		default:
			return nil, fmt.Errorf("unsupported file %q", file.path)
		}
		locs[i] = loc

		fileID := "file:" + file.path
		for j := range file.facts {
			f := &file.facts[j]
			if f.kind == directCall || f.kind == memberCall {
				continue
			}
			// The stream assigns a dense ID at first sight. The declaration
			// precedes its DEFINES edge, so intern the symbol before the file.
			if f.kind != moduleImport {
				id := fmt.Sprintf("sym:%s:%d:%d:%s", file.path, f.start, f.kind, f.name)
				node, err := g.nodes.intern(id)
				if err != nil {
					return nil, err
				}
				f.node = node
				g.names[f.name] = append(g.names[f.name], node)
				g.symbols++
				if f.kind == function || f.kind == method {
					index.add(loc, *f)
				}
			}
			from, err := g.nodes.intern(fileID)
			if err != nil {
				return nil, err
			}
			if f.kind == moduleImport {
				module, err := g.nodes.intern("module:" + f.name)
				if err != nil {
					return nil, err
				}
				if err = emit(from, module, "IMPORTS"); err != nil {
					return nil, err
				}
				imports++
				continue
			}
			if err = emit(from, f.node, "DEFINES"); err != nil {
				return nil, err
			}
			if f.parent != 0 {
				if err = emit(file.facts[f.parent-1].node, f.node, "CONTAINS"); err != nil {
					return nil, err
				}
				contains++
			}
		}
	}
	// Only after all declarations are known can a call be judged unambiguous.
	for i, file := range files {
		for _, f := range file.facts {
			if f.kind != directCall && f.kind != memberCall {
				continue
			}
			to, ok := index.lookup(locs[i], f)
			if !ok {
				unresolved++
				continue
			}
			if err := emit(file.facts[f.parent-1].node, to, "CALLS"); err != nil {
				return nil, err
			}
			calls++
		}
		files[i].facts = nil
	}
	g.index(edges)
	fmt.Fprintf(os.Stderr, "FACTS defines=%d contains=%d imports=%d calls=%d unresolved=%d\n", g.symbols, contains, imports, calls, unresolved)
	return g, nil
}
