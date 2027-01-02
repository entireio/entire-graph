package sem

import (
	"fmt"
	goast "go/ast"
	goparser "go/parser"
	gotoken "go/token"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// goDeclarationsLost compares go/parser's declarations with the names the Go
// entity walk assigns. If the two disagree on a file that parses CLEANLY, the
// comparison would report a loss that is only a naming difference, and every
// grammar-gap file using that construct would be held as E_PARSE_ERROR. This
// package's own sources are a broad sample of real Go (generic receivers,
// grouped type declarations, repeated init, blank functions), so a clean parse
// of each must lose nothing.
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
		file, valid := goReferenceParse(src)
		if !valid {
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

// Independent declaration oracle for the companion, using the standard Go parser.
// goReferenceParse parses src with the Go toolchain's parser and reports
// whether it accepts src as a Go source file. It checks syntax only, which is
// the question a grammar gap asks. The caller runs it only for Go files
// tree-sitter already rejected, and the input is bounded by the parser's byte
// cap.
func goReferenceParse(src []byte) (*goast.File, bool) {
	file, err := goparser.ParseFile(gotoken.NewFileSet(), "", src, goparser.SkipObjectResolution)
	if err != nil {
		return nil, false
	}
	return file, true
}

// goDeclarationsLost names the top-level functions, methods and defined types
// go/parser found in a file that have no entity in the tree-sitter recovery. A
// grammar gap is only a warning while the recovered tree still yields every
// declaration; once one is missing, a symbol the graph should hold is gone and
// the file must stay a counted partial failure.
//
// Declarations are matched as a multiset on the names the Go entity walk
// assigns (a function by name, a method as Receiver.Name, a type by name), so
// two init functions need two entities. Type aliases and top-level var and
// const declarations are skipped: the entity walk does not emit them from a
// clean parse either, so there is no symbol to lose. A naming mismatch can only
// err towards reporting a loss, which keeps the pre-existing E_PARSE_ERROR.
func goDeclarationsLost(file *goast.File, entities []Entity) []string {
	recovered := map[string]int{}
	for _, entity := range entities {
		switch entity.Kind {
		case "function", "type":
			recovered[entity.Kind+" "+entity.Name]++
		case "method":
			// The entity walk keeps a generic receiver's type arguments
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

// goDeclarationsLostDetail is the suffix a lost-declaration file adds to its
// E_PARSE_ERROR detail, bounded so one large file cannot flood a header.
func goDeclarationsLostDetail(lost []string) string {
	const shown = 5
	names := lost
	suffix := ""
	if len(names) > shown {
		names = names[:shown]
		suffix = fmt.Sprintf(" and %d more", len(lost)-shown)
	}
	return "; go/parser accepts the file, but the bundled tree-sitter Go grammar recovered no symbol for " +
		strings.Join(names, ", ") + suffix
}
