// Command std type-checks a selected local standard library package.
// No project code, cgo, optional dependencies or tests are executed.
package main

import (
	"encoding/json"
	"fmt"
	"go/ast"
	"go/build"
	"go/importer"
	"go/parser"
	"go/token"
	"go/types"
	"os"
	"path/filepath"
)

func main() {
	ctx := build.Default
	ctx.CgoEnabled = false
	path := os.Args[1]
	spec, err := ctx.Import(path, "", 0)
	if err != nil {
		panic(err)
	}
	if !spec.Goroot {
		panic("not a standard library package")
	}
	set := token.NewFileSet()
	var files []*ast.File
	for _, name := range spec.GoFiles {
		f, err := parser.ParseFile(set, filepath.Join(spec.Dir, name), nil, parser.SkipObjectResolution)
		if err != nil {
			panic(err)
		}
		files = append(files, f)
	}
	cfg := types.Config{Importer: importer.ForCompiler(set, "source", nil)}
	info := &types.Info{Defs: make(map[*ast.Ident]types.Object), Uses: make(map[*ast.Ident]types.Object)}
	pkg, err := cfg.Check(path, set, files, info)
	if err != nil {
		panic(err)
	}
	edges := [][3]string{}
	decls := []string{}
	id := func(fn *types.Func) string {
		p := set.PositionFor(fn.Origin().Pos(), false)
		return fmt.Sprintf("%s:%d:%s", filepath.Base(p.Filename), p.Line, fn.Name())
	}
	for _, file := range files {
		for _, d := range file.Decls {
			fn, ok := d.(*ast.FuncDecl)
			if !ok || fn.Body == nil {
				continue
			}
			caller, ok := info.Defs[fn.Name].(*types.Func)
			if !ok {
				continue
			}
			decls = append(decls, id(caller))
			ast.Inspect(fn.Body, func(n ast.Node) bool {
				c, ok := n.(*ast.CallExpr)
				if !ok {
					return true
				}
				e := ast.Unparen(c.Fun)
				switch g := e.(type) {
				case *ast.IndexExpr:
					e = ast.Unparen(g.X)
				case *ast.IndexListExpr:
					e = ast.Unparen(g.X)
				}
				var name *ast.Ident
				switch fun := e.(type) {
				case *ast.Ident:
					name = fun
				case *ast.SelectorExpr:
					name = fun.Sel
				default:
					return true
				}
				target, ok := info.Uses[name].(*types.Func)
				if ok && target.Pkg() == pkg {
					site := set.PositionFor(name.Pos(), false)
					edges = append(edges, [3]string{id(caller), id(target), fmt.Sprintf("%s:%d", filepath.Base(site.Filename), site.Line)})
				}
				return true
			})
		}
	}
	if err := json.NewEncoder(os.Stdout).Encode(map[string]any{"files": spec.GoFiles, "dir": spec.Dir, "decls": decls, "calls": edges}); err != nil {
		panic(err)
	}
}
