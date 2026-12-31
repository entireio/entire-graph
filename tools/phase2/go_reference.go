// Command go_reference reads one self-contained, import-free Go source file
// from stdin and writes direct calls between package functions as JSON.
package main

import (
	"encoding/json"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"go/types"
	"io"
	"os"
)

type call struct {
	From string `json:"from"`
	To   string `json:"to"`
	Line int    `json:"line"`
}

// A type argument list can wrap the callee. The type checker distinguishes
// a declared function from an indexed value, a conversion or a shadowed name.
func callee(expr ast.Expr) *ast.Ident {
	switch e := ast.Unparen(expr).(type) {
	case *ast.Ident:
		return e
	case *ast.IndexExpr:
		return callee(e.X)
	case *ast.IndexListExpr:
		return callee(e.X)
	default:
		return nil
	}
}

func reference(src io.Reader) ([]call, error) {
	files := token.NewFileSet()
	file, err := parser.ParseFile(files, "input.go", src, parser.SkipObjectResolution)
	if err != nil {
		return nil, err
	}
	if len(file.Imports) != 0 {
		return nil, fmt.Errorf("expected a self-contained Go file without imports")
	}
	info := &types.Info{Uses: make(map[*ast.Ident]types.Object)}
	pkg, err := new(types.Config).Check(file.Name.Name, files, []*ast.File{file}, info)
	if err != nil {
		return nil, err
	}

	calls := make([]call, 0)
	for _, decl := range file.Decls {
		from, ok := decl.(*ast.FuncDecl)
		if !ok || from.Recv != nil || from.Body == nil {
			continue
		}
		ast.Inspect(from.Body, func(n ast.Node) bool {
			switch node := n.(type) {
			case *ast.FuncLit:
				return false
			case *ast.CallExpr:
				id := callee(node.Fun)
				fn, ok := info.Uses[id].(*types.Func)
				if ok && fn.Parent() == pkg.Scope() {
					calls = append(calls, call{
						From: from.Name.Name,
						To:   fn.Name(),
						Line: files.PositionFor(id.Pos(), false).Line,
					})
				}
			}
			return true
		})
	}
	return calls, nil
}

func main() {
	calls, err := reference(os.Stdin)
	if err == nil {
		err = json.NewEncoder(os.Stdout).Encode(calls)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
