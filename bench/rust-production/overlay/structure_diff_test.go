package sem

import (
	"math/rand"
	"reflect"
	"testing"
)

func TestRustLexical(t *testing.T) {
	rng := rand.New(rand.NewSource(42))
	for k := 0; k < 256; k++ {
		rows := make([]Entity, k)
		for i := range rows {
			rows[i] = Entity{StartLine: rng.Intn(10), EndLine: rng.Intn(10)}
		}
		got, want := lexicalEntityParents(rows), goLexicalEntityParents(rows)
		if !reflect.DeepEqual(got, want) {
			t.Fatalf("rows %v got %v want %v", rows, got, want)
		}
	}
}

func TestRustStructure(t *testing.T) {
	idx := newRustStructure()
	defer idx.close()
	files := map[string]bool{}
	for _, f := range []string{"include/linux/fs.h", "a/sub/a.h", "b/sub/a.h", "b/sub/b.h", "lib/c.ts", "app/lib.tsx", "app/c/index.ts", "app/m/__init__.py", "pkg/main.go", "test/x.h"} {
		files[f] = true
		idx.addFile(f)
	}
	for _, path := range []string{"app/file.c", "app/file.ts", "app/file.py", "app/file.go", "app/file.cpp"} {
		for _, name := range []string{"", "x.h", "sub/a.h", "sub/b.h", " linux/fs.h ", "./c", "./lib.jsx", "../lib/c.js", ".m", "../../other", "map"} {
			got, ok := idx.local(path, name)
			want, found := resolveLocalImport(path, name, files)
			if got != want || ok != found {
				t.Errorf("%s %q got %q %v want %q %v", path, name, got, ok, want, found)
			}
		}
	}
	resolver := manifestImportResolver{goModule: "example.org", goPackages: map[string]string{"example.org/pkg": "pkg/main.go", "example.orgx": "bad.go"}}
	idx.addPackages(resolver)
	for _, path := range []string{"pkg/main.go", "a.go"} {
		for _, spec := range []string{" example.org/pkg ", "example.orgx", "fmt", ""} {
			got, ok := idx.manifest(resolver, path, spec)
			want, found := resolver.resolve(path, spec)
			if !reflect.DeepEqual(got, want) || ok != found {
				t.Errorf("path %q import %q got %+v %v want %+v %v", path, spec, got, ok, want, found)
			}
		}
	}
	symbols := map[string][]*SymbolRecord{}
	for _, file := range []string{"a.go", "dir/b.go", "dir/c.go", "dir/b.go"} {
		sym := &SymbolRecord{FilePath: file, Name: "T"}
		symbols["T"] = append(symbols["T"], sym)
		idx.addType(sym)
		for _, path := range []string{"dir/b.go", "dir/x.go", "x.go", "other/x.go"} {
			if idx.container("T", path) != resolveContainerAcrossFiles("T", path, symbols) {
				t.Fatalf("container for %s after %s", path, file)
			}
		}
	}
}
