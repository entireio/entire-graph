package sem

import "testing"

// TestCPlusPlusInClassAllocationOperatorsAreExtracted covers the allocation and
// deallocation members a class overrides to control its own storage. They are
// spelled with a WORD, not punctuation, so maskCPlusPlusOperatorCall (which only
// rewrites `operator<punctuation>(`) never touches them: the parsed source still
// carries the real `operator new`. The in-class declaration walk discarded every
// `operator_name` regardless, so these bodyless members produced no symbol at
// all — nothing to search for, no CONTAINS edge, and no target for a call.
func TestCPlusPlusInClassAllocationOperatorsAreExtracted(t *testing.T) {
	t.Parallel()
	got := memberIndex(t, "arena.hpp", `#pragma once
#include <cstddef>

class Arena {
public:
    void* operator new(size_t size);
    void operator delete(void* p);
    void* operator new[](size_t size);
    void operator delete[](void* p);
    void*  operator   co_await(int n);
    int Add(int amount) const;
};
`)
	for _, want := range []string{
		"method:Arena.Add",
		"method:Arena.operator new",
		"method:Arena.operator delete",
		"method:Arena.operator new[]",
		"method:Arena.operator delete[]",
		// Runs of whitespace inside the name collapse, so one operator has one
		// name whatever the author's spacing.
		"method:Arena.operator co_await",
	} {
		if _, ok := got[want]; !ok {
			t.Errorf("missing %q: %#v", want, mapKeys(got))
		}
	}
	// The parameter must never become the member's name, and no masked
	// stand-in may leak.
	for _, unwanted := range []string{"method:Arena.size", "method:Arena.p", "method:Arena.op", "method:Arena.n", "method:Arena.operator   co_await"} {
		if _, ok := got[unwanted]; ok {
			t.Errorf("bogus member name %q: %#v", unwanted, mapKeys(got))
		}
	}
}
