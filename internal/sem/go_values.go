package sem

import (
	"go/ast"
	"go/parser"
	"go/token"
	"path"
	"regexp"
	"strings"
)

// Values never enter the call family.
const goValueReference = "X-ENTIRE:REFERENCES"

// Cheap candidates only. The parser confirms package scope and distinguishes
// method values from unrelated selectors, comments and strings.
var goVarDeclaration = regexp.MustCompile(`(?:^|[;\n]|\*/)\s*var\b`)
var goMethodArgument = regexp.MustCompile(`(?:[,(]|\*/|//[^\n]*\n)\s*[\pL_][\pL\p{Nd}_]*\s*(?:\.\s*[\pL_][\pL\p{Nd}_]*\s*)?\.\s*(?:/[*/]|[\pL_][\pL\p{Nd}_]*\s*(?:[,)]|/[*/]))`)

func goValueRelations(file FileRecord, content string, symbols []SymbolRecord, names map[string][]SymbolRecord, imports map[string][]string, modules goModuleIndex, emit func(RelationRecord)) {
	if !goVarDeclaration.MatchString(content) && !goMethodArgument.MatchString(content) {
		return
	}
	fs := token.NewFileSet()
	parsed, err := parser.ParseFile(fs, file.Path, content, parser.SkipObjectResolution)
	if err != nil {
		return
	}

	// Require an exact package and a unique declaration. A workspace-unique
	// spelling alone cannot establish that a value is in scope.
	resolve := func(origin, qualified string) (SymbolRecord, bool) {
		alias, name, imported := strings.Cut(strings.TrimPrefix(qualified, "*"), ".")
		if !imported {
			name = alias
		}
		var found SymbolRecord
		for _, s := range names[name] {
			if s.Language != "Go" || s.Local || s.Kind != "function" && !typeLikeKind(s.Kind) {
				continue
			}
			if imported {
				if origin != file.Path || len(imports[alias]) == 0 || !qualifiedTypeDirMatches(s.FilePath, alias, modules, imports[alias]) {
					continue
				}
			} else if path.Dir(origin) != path.Dir(s.FilePath) {
				continue
			}
			if found.ID != "" {
				return SymbolRecord{}, false
			}
			found = s
		}
		return found, found.ID != ""
	}
	member := func(owner SymbolRecord, name, kind string) (SymbolRecord, bool) {
		var found SymbolRecord
		for _, s := range names[name] {
			if s.ContainerID == owner.ID && s.Kind == kind {
				if found.ID != "" {
					return SymbolRecord{}, false
				}
				found = s
			}
		}
		return found, found.ID != ""
	}
	text := func(n ast.Node) string {
		return content[fs.PositionFor(n.Pos(), false).Offset:fs.PositionFor(n.End(), false).Offset]
	}
	add := func(from string, to SymbolRecord, n ast.Node) {
		kind, ev, res, reason := goValueReference, "go_value_reference", "package", "Go package initializer references a function value"
		if to.Kind == "method" {
			res = "type_inferred"
			reason = "Go method value passed as an argument"
		} else if typeLikeKind(to.Kind) {
			kind = "USES_TYPE"
			ev = "go_initializer_type"
			reason = "Go package initializer references a type"
		}
		scope := "module"
		if to.FilePath == file.Path {
			scope = "file"
			if res == "package" {
				res = "exact"
			}
		}
		emit(RelationRecord{
			RecordType: "relation", FromID: from, ToID: to.ID, Type: kind,
			Confidence: 0.9, Reason: reason, RelationScope: scope, Resolution: res, TargetKind: "symbol",
			Evidence: []Evidence{{
				Kind: ev, FilePath: file.Path,
				StartLine: fs.PositionFor(n.Pos(), false).Line,
				EndLine:   fs.PositionFor(n.End(), false).Line,
				Detail:    text(n),
			}},
			WarningCodes: []string{},
		})
	}
	byOffset := map[int]string{}
	for _, s := range symbols {
		if s.Kind == "function" || s.Kind == "method" {
			byOffset[s.sourceStartByte] = s.ID
		}
	}
	var initValue func(ast.Node) bool
	initValue = func(n ast.Node) bool {
		switch v := n.(type) {
		case *ast.FuncLit, *ast.FuncType, *ast.StructType, *ast.InterfaceType:
			return false
		case *ast.CallExpr:
			// The ordinary call pass owns the callee. A pointer conversion such
			// as (*Config)(nil) still references its type.
			if _, ok := ast.Unparen(v.Fun).(*ast.StarExpr); ok {
				ast.Inspect(v.Fun, initValue)
			}
			for _, arg := range v.Args {
				ast.Inspect(arg, initValue)
			}
			return false
		case *ast.KeyValueExpr:
			ast.Inspect(v.Value, initValue)
			return false
		case *ast.SelectorExpr, *ast.Ident:
			if to, ok := resolve(file.Path, text(n)); ok {
				add(file.ID, to, n)
			}
			return false
		}
		return true
	}
	for _, decl := range parsed.Decls {
		switch d := decl.(type) {
		case *ast.GenDecl:
			if d.Tok == token.VAR {
				for _, spec := range d.Specs {
					for _, value := range spec.(*ast.ValueSpec).Values {
						ast.Inspect(value, initValue)
					}
				}
			}
		case *ast.FuncDecl:
			from := byOffset[fs.PositionFor(d.Pos(), false).Offset]
			if from == "" || d.Body == nil || !goMethodArgument.MatchString(text(d.Body)) {
				continue
			}
			types, args := goMethodArguments(d, text)
			for _, arg := range args {
				base := text(arg.X)
				field, chained := arg.X.(*ast.SelectorExpr)
				if chained {
					base = text(field.X)
				}
				owner, ok := resolve(file.Path, types[base])
				if !ok || !typeLikeKind(owner.Kind) {
					continue
				}
				if chained {
					f, ok := member(owner, field.Sel.Name, "field")
					if !ok {
						continue
					}
					parts := strings.Fields(f.Signature)
					if len(parts) < 2 {
						continue
					}
					owner, ok = resolve(f.FilePath, parts[1])
					if !ok || !typeLikeKind(owner.Kind) {
						continue
					}
				}
				if to, ok := member(owner, arg.Sel.Name, "method"); ok {
					add(from, to, arg)
				}
			}
		}
	}
}

func goMethodArguments(d *ast.FuncDecl, text func(ast.Node) string) (map[string]string, []*ast.SelectorExpr) {
	// Track direct parameter/receiver types and concrete literals. Refuse
	// names redeclared in a nested block rather than borrowing an outer type.
	types := map[string]string{}
	bind := func(name, typ string) {
		if _, seen := types[name]; seen {
			typ = ""
		}
		types[name] = typ
	}
	for _, params := range []*ast.FieldList{d.Recv, d.Type.Params} {
		if params != nil {
			for _, p := range params.List {
				for _, id := range p.Names {
					bind(id.Name, text(p.Type))
				}
			}
		}
	}
	shadowedTypes := map[string]bool{}
	// Both function type parameters and receiver type arguments declare
	// new names here. Neither denotes a concrete type in the package.
	if params := d.Type.TypeParams; params != nil {
		for _, p := range params.List {
			for _, id := range p.Names {
				shadowedTypes[id.Name] = true
			}
		}
	}
	if d.Recv != nil {
		ast.Inspect(d.Recv, func(n ast.Node) bool {
			switch recv := n.(type) {
			case *ast.IndexExpr:
				shadowedTypes[text(recv.Index)] = true
			case *ast.IndexListExpr:
				for _, arg := range recv.Indices {
					shadowedTypes[text(arg)] = true
				}
			}
			return true
		})
	}
	var args []*ast.SelectorExpr
	ast.Inspect(d.Body, func(n ast.Node) bool {
		switch v := n.(type) {
		case *ast.FuncLit:
			return false
		case *ast.TypeSpec:
			shadowedTypes[v.Name.Name] = true
		case *ast.ValueSpec:
			typ := ""
			if v.Type != nil {
				typ = text(v.Type)
			}
			for _, id := range v.Names {
				bind(id.Name, typ)
			}
		case *ast.RangeStmt:
			if v.Tok == token.DEFINE {
				for _, id := range []ast.Expr{v.Key, v.Value} {
					if id != nil {
						bind(text(id), "")
					}
				}
			}
		case *ast.AssignStmt:
			if v.Tok == token.DEFINE {
				for i, id := range v.Lhs {
					typ := ""
					if len(v.Rhs) == len(v.Lhs) {
						rhs := v.Rhs[i]
						if u, ok := rhs.(*ast.UnaryExpr); ok && u.Op == token.AND {
							rhs = u.X
						}
						if lit, ok := rhs.(*ast.CompositeLit); ok && lit.Type != nil {
							typ = text(lit.Type)
						}
					}
					bind(text(id), typ)
				}
			}
		case *ast.CallExpr:
			for _, arg := range v.Args {
				if sel, ok := arg.(*ast.SelectorExpr); ok {
					args = append(args, sel)
				}
			}
		}
		return true
	})
	// A local type declaration may shadow the package type used by a
	// parameter or local variable. Avoid guessing across block scopes.
	for name, typ := range types {
		if shadowedTypes[strings.TrimPrefix(typ, "*")] {
			delete(types, name)
		}
	}
	return types, args
}
