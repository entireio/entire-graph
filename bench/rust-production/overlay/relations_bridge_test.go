package sem

import (
	"fmt"
	"math/rand"
	"reflect"
	"testing"
)

// Exercise metadata and ordering, including low-confidence targets filtered
// out of fast-mode snapshots. The reference calls the original Go code.
func TestRustDeclarationResolverParity(t *testing.T) {
	rng := rand.New(rand.NewSource(73))
	languages := []string{"Go", "TypeScript", "JavaScript", "Dart", "PHP", "C", "C++", "Java", "SQL", "Python", "Swift", "Rust"}
	kinds := []string{"function", "method", "field", "type", "protocol", "trait", "object", "class", "interface", "record", "enum", "struct"}
	paths := []string{"src/entry.ts", "src/lib.ts", "lib/lib.ts", "src/migrations/lib.ts", "src/helpers.go"}
	for iteration := 0; iteration < 3000; iteration++ {
		lang := languages[iteration%len(languages)]
		from := SymbolRecord{Language: lang, ID: "caller", Kind: "function", Name: "entry", FilePath: paths[0], StartLine: 6, EndLine: 15}
		symbol := func(i int) SymbolRecord {
			s := SymbolRecord{Language: lang, ID: fmt.Sprint(i), Kind: kinds[rng.Intn(len(kinds))], Name: "task", FilePath: paths[rng.Intn(len(paths))], QualifiedName: "task", StartLine: rng.Intn(20) + 1, EndLine: rng.Intn(20) + 22, Local: rng.Intn(4) == 0, bodyless: rng.Intn(2) == 0}
			if rng.Intn(5) == 0 {
				s.Name = "other"
			}
			if rng.Intn(5) == 0 {
				s.Signature = "  export function task()"
			}
			if rng.Intn(9) == 0 {
				s.ID = from.ID
			}
			return s
		}
		var same, global, raw []SymbolRecord
		for i := range rng.Intn(9) {
			s := symbol(i)
			if s.FilePath == from.FilePath {
				same = append(same, s)
			}
			global = append(global, s)
			raw = append(raw, s)
		}
		var imports map[string][]string
		var bindings [][]string
		if iteration%5 == 1 {
			imports = map[string][]string{"task": {"./lib"}}
		}
		if iteration%7 == 1 {
			bindings = [][]string{{"./lib"}, {"../lib/lib"}, {"./lib"}}
		}
		methods := iteration%11 == 1
		want := goResolveCallTargetsWithRawImportDeclarations("task", from, global, raw, bindings, same, imports, methods)
		got := resolveCallTargetsWithRawImportDeclarations("task", from, global, raw, bindings, same, imports, methods)
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("case %d (%s): got %+v, want %+v", iteration, lang, got, want)
		}
	}
}

func TestRustCallScannerParity(t *testing.T) {
	rng := rand.New(rand.NewSource(42))
	check := func(s string) {
		t.Helper()
		for _, language := range []string{"Go", "Dart", "Python"} {
			got := callLikeIdentifiers(s, language)
			want := goCallLikeIdentifiers(s, language)
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("%s %q got %v want %v", language, s, got, want)
			}
		}
		got := jsCallableArgumentIdentifiers(s)
		want := goJsCallableArgumentIdentifiers(s)
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("JS %q got %v want %v", s, got, want)
		}
	}
	for _, s := range []string{
		"run(task,other,f(nested),[a,b],{x:y})",
		"function render(n,cb){one.foo(cb); second<T>(a,b); third <A,B> (x);}",
		"target(x,) /*f(a)*/ foo(\u00a0bar) run(`abc`,nested())",
		"if(a) x \n . \t member(); // x()\n callback(a,b) => run(a)",
		"foo$only() $hidden() 3$later() 5X() $$ab() \xff\x00f()",
		"Date() Request() Promise() delete() recover()",
		"a(/*x*/b) b('x',y) a(// x()\n t) unpaired('oops\n other()",
	} {
		check(s)
	}
	parts := []string{"x", "foo", "\r", "\t", " ", "\n", "\f", "(", ")", "{", "}", "[", "]", "<>", "<", ">", "$", "9", "x_", "/", "//", "/*", "*/", "=>", ",", ".", "\\", "\"", "'", "`", "true", "function", "task", "(", "()", "(a,b)", "(b)", "\u00a0", "\xfe"}
	for range 5000 {
		var s string
		for range rng.Intn(35) {
			s += parts[rng.Intn(len(parts))]
		}
		check(s)
	}
}
