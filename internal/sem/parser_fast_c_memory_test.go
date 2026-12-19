package sem

import (
	"strings"
	"testing"
	"unsafe"
)

func TestFastCFamilyEntitiesReleaseSourceBuffers(t *testing.T) {
	// Match against separate buffers just as fastCFamilyEntities does. A
	// single borrowed substring would keep the entire file reachable.
	source := strings.Repeat("// padding\n", 1<<14) + "typedef struct Entry Alias;\nint\nlookup(void) {\n}\n"
	stripped := stripCodeLiteralsAndComments(source)
	lines, original := strings.Split(stripped, "\n"), strings.Split(source, "\n")
	types := fastCFamilyTypeEntities(lines, original, nil)
	functions := fastCFamilyFunctionEntities(lines, original, nil)
	if len(types) != 2 || len(functions) != 1 {
		t.Fatalf("got types %+v, functions %+v", types, functions)
	}
	check := func(got, want, buffer string) {
		t.Helper()
		if got != want {
			t.Errorf("got %q, want %q", got, want)
		}
		offset := strings.Index(buffer, want)
		if offset < 0 {
			t.Fatalf("missing fixture token %q", want)
		}
		if unsafe.StringData(got) == unsafe.StringData(buffer[offset:]) {
			t.Errorf("%q retains its source buffer", want)
		}
	}
	check(types[0].Kind, "struct", stripped)
	check(types[0].Name, "Entry", stripped)
	check(types[1].Name, "Alias", stripped)
	check(types[1].Signature, "typedef struct Entry Alias;", source)
	check(functions[0].Signature, "int", source)
	check(functions[0].Name, "lookup", stripped)
}
