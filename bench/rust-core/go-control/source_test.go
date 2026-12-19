//go:build source

package main

import (
	"slices"
	"testing"
)

func TestExtractPreorder(t *testing.T) {
	// Synthetic Tree-sitter spans isolate scope decisions from grammar changes.
	data := []byte("<m>FMTcde\xff")
	spans := []span{
		{kind: moduleImport, start: 0, end: 3, nameStart: 0, nameEnd: 3},
		{kind: function, start: 3, end: 8, nameStart: 3, nameEnd: 4},
		{kind: method, start: 4, end: 7, nameStart: 4, nameEnd: 5},
		{kind: typeDecl, start: 5, end: 7, nameStart: 5, nameEnd: 6},
		{kind: directCall, start: 6, end: 7, nameStart: 6, nameEnd: 7},
		{kind: memberCall, start: 7, end: 8, nameStart: 7, nameEnd: 8},
		{kind: directCall, start: 8, end: 9, nameStart: 8, nameEnd: 9},
		{kind: function, start: 9, end: 10, nameStart: 9, nameEnd: 10},
	}
	got := extract(data, spans)
	clear(data)
	want := []fact{
		{kind: moduleImport, name: "m"},
		{kind: function, name: "F", start: 3},
		{kind: method, name: "M", start: 4, parent: 2},
		{kind: typeDecl, name: "T", start: 5, parent: 3},
		{kind: directCall, name: "c", start: 6, parent: 3},
		{kind: memberCall, name: "d", start: 7, parent: 2},
	}
	if !slices.Equal(got, want) {
		t.Fatalf("got %+v, want %+v", got, want)
	}
}

func TestCallPrecedence(t *testing.T) {
	index := make(callIndex)
	here := location{file: 1, dir: 10, language: 1}
	peer := location{file: 2, dir: 10, language: 1}
	remote := location{file: 3, dir: 11, language: 1}
	index.add(remote, fact{name: "f", kind: function, node: 0})
	index.add(location{file: 4, dir: 10, language: 2}, fact{name: "f", kind: function, node: 1})
	index.add(here, fact{name: "f", kind: method, node: 2})
	check := func(kind uint32, want uint32, resolved bool) {
		t.Helper()
		got, ok := index.lookup(here, fact{name: "f", kind: kind})
		if ok != resolved || (ok && got != want) {
			t.Fatalf("got (%d,%t), want (%d,%t)", got, ok, want, resolved)
		}
	}
	check(directCall, 0, true)
	check(memberCall, 2, true)
	index.add(peer, fact{name: "f", kind: function, node: 3})
	check(directCall, 3, true)
	index.add(peer, fact{name: "f", kind: function, node: 4})
	check(directCall, 0, false)
	index.add(here, fact{name: "f", kind: function, node: 5})
	check(directCall, 5, true)
	index.add(here, fact{name: "f", kind: function, node: 6})
	check(directCall, 0, false)
}

func TestTypedefAliasesAreSiblings(t *testing.T) {
	got := extract([]byte("typedef int A, *B;"), []span{
		{kind: typeDecl, start: 0, end: 18, nameStart: 12, nameEnd: 13},
		{kind: typeDecl, start: 0, end: 18, nameStart: 16, nameEnd: 17},
	})
	if len(got) != 2 || got[0].name != "A" || got[1].name != "B" || got[1].parent != 0 {
		t.Fatalf("got %+v", got)
	}
}
