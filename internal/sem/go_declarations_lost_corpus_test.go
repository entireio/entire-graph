package sem

import (
	goast "go/ast"
	goparser "go/parser"
	gotoken "go/token"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// Compare the companion's clean parses of the package sources with the
// standard Go parser. This covers real receiver syntax and repeated init
// declarations independently of the core's recovery implementation.
func TestGoDeclarationsLostAgreesWithCleanParses(t *testing.T) {
	t.Parallel()

	paths, err := filepath.Glob("*.go")
	if err != nil {
		t.Fatal(err)
	}
	checked := 0
	for _, path := range paths {
		src, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		file, err := goparser.ParseFile(gotoken.NewFileSet(), path, src, goparser.SkipObjectResolution)
		if err != nil {
			continue
		}
		entities, _, status := fixtureParser{}.ParseWithStatus(path, string(src))
		if status.ParseError || status.Partial {
			continue
		}
		checked++
		if lost := goDeclarationsLost(file, entities); len(lost) > 0 {
			t.Errorf("%s parses cleanly but reports lost declarations: %s", path, strings.Join(lost, ", "))
		}
	}
	if checked < 50 {
		t.Fatalf("only %d files were checked; the sample is too small to mean anything", checked)
	}
}

// Count each function, receiver-qualified method and defined type once per
// occurrence. Aliases, variables and constants fall outside this comparison.
func goDeclarationsLost(file *goast.File, entities []Entity) []string {
	recovered := map[string]int{}
	for _, entity := range entities {
		switch entity.Kind {
		case "function", "type":
			recovered[entity.Kind+" "+entity.Name]++
		case "method":
			// A method name can include generic receiver arguments
			// (G[K].Method); go/parser's receiver is compared by base name.
			name := entity.Name
			if dot := strings.LastIndex(name, "."); dot >= 0 {
				receiver := name[:dot]
				if bracket := strings.Index(receiver, "["); bracket >= 0 {
					receiver = receiver[:bracket]
				}
				name = strings.TrimPrefix(receiver, "*") + name[dot:]
			}
			recovered["method "+name]++
		}
	}
	var lost []string
	claim := func(kind, name string) {
		key := kind + " " + name
		if recovered[key] > 0 {
			recovered[key]--
			return
		}
		lost = append(lost, name)
	}
	for _, decl := range file.Decls {
		switch decl := decl.(type) {
		case *goast.FuncDecl:
			if decl.Recv == nil || len(decl.Recv.List) == 0 {
				claim("function", decl.Name.Name)
				continue
			}
			if receiver := goReceiverTypeName(decl.Recv.List[0].Type); receiver != "" {
				claim("method", receiver+"."+decl.Name.Name)
			}
		case *goast.GenDecl:
			if decl.Tok != gotoken.TYPE {
				continue
			}
			for _, spec := range decl.Specs {
				if typeSpec, ok := spec.(*goast.TypeSpec); ok && !typeSpec.Assign.IsValid() {
					claim("type", typeSpec.Name.Name)
				}
			}
		}
	}
	return lost
}

// goReceiverTypeName returns the base type name of a method receiver: T for T,
// *T, T[K] and *T[K, V].
func goReceiverTypeName(expr goast.Expr) string {
	for {
		switch typed := expr.(type) {
		case *goast.Ident:
			return typed.Name
		case *goast.StarExpr:
			expr = typed.X
		case *goast.ParenExpr:
			expr = typed.X
		case *goast.IndexExpr:
			expr = typed.X
		case *goast.IndexListExpr:
			expr = typed.X
		default:
			return ""
		}
	}
}
