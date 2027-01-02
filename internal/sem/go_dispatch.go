package sem

import (
	"go/ast"
	"go/token"
	"sort"
	"strings"
)

// The same declaration index drives IMPLEMENTS and the bounded CALLS fan-out.
// A pointer method belongs to *T only. T's methods also belong to *T.
type goDispatch struct {
	packageTypes map[string]bool
	records      map[string][]SymbolRecord
	masks        map[string][][2]int
	plans        map[string]goCallPlan
	candidates   map[string][]SymbolRecord
	interfaces   map[string]int
	fields       map[string]map[string]string
	embedded     map[string][]string
	globals      map[string]map[string]goGlobal
	results      map[string]string
	pointer      map[string]bool
}
type goGlobal struct {
	file  string
	value goReceiverPath
}
type goCallPlan struct {
	incomplete bool
	flat       map[string]bool
	sites      []goDispatchSite
	calls      []RelationRecord
}
type goDispatchSite struct {
	goReceiverPath
	method, detail string
	flat           bool
}
type goReceiverPath struct {
	root                         string
	newType                      string // candidate pointer type until package declarations are known
	factory, addressable, global bool
	firstMulti                   bool   // retain first-result inference without treating the name as global
	storedAt                     uint16 // bit i marks an addressable local after i selectors
	steps                        []string
}

// Collect compact syntax facts while the signature index owns the file AST.
// Never retain function bodies or depend on declaration order across files.
func (d *goDispatch) scan(file, pkg string, fs *token.FileSet, parsed *ast.File, content string) {
	offset := func(n ast.Node) int { return fs.PositionFor(n.Pos(), false).Offset }
	byOffset := map[int]string{}
	for _, s := range d.records[file] {
		if s.Kind == "method" || s.Kind == "function" || typeLikeKind(s.Kind) {
			byOffset[s.sourceStartByte] = s.ID
		}
	}
	for _, decl := range parsed.Decls {
		switch v := decl.(type) {
		case *ast.GenDecl:
			if v.Tok == token.VAR {
				if d.globals[pkg] == nil {
					d.globals[pkg] = map[string]goGlobal{}
				}
				for _, spec := range v.Specs {
					def := spec.(*ast.ValueSpec)
					paths := goDeclarationPaths(def.Type, len(def.Names), def.Values, nil)
					for i, id := range def.Names {
						value := paths[i]
						if value.global || len(value.steps) > 0 {
							value = goReceiverPath{}
						}
						g := goGlobal{file, value}
						if _, dup := d.globals[pkg][id.Name]; dup {
							g = goGlobal{}
						}
						d.globals[pkg][id.Name] = g
					}
				}
			}
			if v.Tok != token.TYPE {
				continue
			}
			for _, spec := range v.Specs {
				t := spec.(*ast.TypeSpec)
				id := byOffset[offset(t)]
				if id == "" {
					continue
				}
				// The symbol inventory also includes block-local type specs.
				// Only package declarations can supply a named receiver.
				d.packageTypes[id] = true
				if t.TypeParams != nil || t.Assign.IsValid() {
					continue
				}
				switch typ := t.Type.(type) {
				case *ast.InterfaceType:
					// Embedded types and type sets cannot be checked from the
					// explicit requirements alone. Never match a subset.
					d.interfaces[id] = len(typ.Methods.List)
					for _, f := range typ.Methods.List {
						if len(f.Names) != 1 {
							delete(d.interfaces, id)
							continue
						}
						// The declared return type holds even without a known implementer.
						if fn, ok := f.Type.(*ast.FuncType); ok && fn.Results.NumFields() == 1 {
							if method := byOffset[offset(f)]; method != "" {
								d.results[method] = goDispatchType(fn.Results.List[0].Type)
							}
						}
					}
				case *ast.StructType:
					fields := map[string]string{}
					for _, f := range typ.Fields.List {
						if len(f.Names) == 0 {
							embedded := goDispatchType(f.Type)
							d.embedded[id] = append(d.embedded[id], embedded)
							name := strings.TrimPrefix(embedded, "*")
							if _, key, ok := strings.Cut(name, "."); ok {
								name = key
							}
							fields[name] = embedded
						}
						for _, key := range f.Names {
							value := goDispatchType(f.Type)
							if _, dup := fields[key.Name]; dup {
								value = ""
							}
							fields[key.Name] = value
						}
					}
					d.fields[id] = fields
				}
			}
		case *ast.FuncDecl:
			id := byOffset[offset(v)]
			if id == "" {
				continue
			}
			if v.Recv != nil && len(v.Recv.List) > 0 {
				_, d.pointer[id] = ast.Unparen(v.Recv.List[0].Type).(*ast.StarExpr)
			}
			if v.Type.TypeParams == nil && v.Type.Results.NumFields() == 1 {
				d.results[id] = goDispatchType(v.Type.Results.List[0].Type)
			}
			if v.Body == nil || !strings.Contains(content[offset(v.Body):fs.PositionFor(v.End(), false).Offset], ".") {
				continue
			}
			// An incomplete plan must not filter the ordinary receiver pass.
			if plan := goDispatchPlan(v, d.masks[file], offset); !plan.incomplete {
				d.plans[id] = plan
			}
		}
	}
}

func goDispatchType(expr ast.Expr) string {
	switch v := ast.Unparen(expr).(type) {
	case *ast.Ident:
		return v.Name
	case *ast.SelectorExpr:
		if base, ok := v.X.(*ast.Ident); ok {
			return base.Name + "." + v.Sel.Name
		}
	case *ast.IndexExpr:
		return goDispatchType(v.X)
	case *ast.IndexListExpr:
		return goDispatchType(v.X)
	case *ast.StarExpr:
		return "*" + goDispatchType(v.X)
	}
	return ""
}

func goDispatchPlan(fn *ast.FuncDecl, masks [][2]int, offset func(ast.Node) int) goCallPlan {
	plan := goCallPlan{flat: map[string]bool{}}
	plan.scanScope(fn.Body, fn.Type, fn.Recv, nil, masks, offset, 0)
	return plan
}

// A closure captures outer bindings but its own declarations do not escape.
type goCallScope struct {
	parent   *goCallScope
	bindings map[string]goReceiverPath
	shadow   map[string]bool
}

func (s *goCallScope) lookup(name string) (goReceiverPath, bool) {
	for ; s != nil; s = s.parent {
		if p, ok := s.bindings[name]; ok {
			return p, true
		}
	}
	return goReceiverPath{}, false
}
func (s *goCallScope) bound(name string) bool { _, ok := s.lookup(name); return ok }
func (s *goCallScope) shadows(name string) bool {
	for ; s != nil; s = s.parent {
		if s.shadow[name] {
			return true
		}
	}
	return false
}

// All initializers see the outer bindings, including ones shadowed on the left.
func goDeclarationPaths(typ ast.Expr, count int, values []ast.Expr, scope *goCallScope) []goReceiverPath {
	paths := make([]goReceiverPath, count)
	for i := range paths {
		if typ != nil {
			paths[i].root = goDispatchType(typ)
		} else if count == len(values) {
			paths[i], _ = goDispatchExpr(values[i], scope, 0)
		}
	}
	return paths
}

func (plan *goCallPlan) scanScope(body *ast.BlockStmt, sig *ast.FuncType, recv *ast.FieldList, parent *goCallScope, masks [][2]int, offset func(ast.Node) int, depth int) {
	if depth >= 64 {
		plan.incomplete = true
		return
	}
	bindings := map[string]goReceiverPath{}
	shadow := map[string]bool{}
	scope := &goCallScope{parent, bindings, shadow}
	bind := func(name string, p goReceiverPath) {
		if _, duplicate := scope.bindings[name]; duplicate || len(p.steps) >= 16 || (p.storedAt == 0 && scope.shadows(strings.TrimPrefix(p.root, "*"))) {
			p = goReceiverPath{}
		}
		p.storedAt |= 1 << len(p.steps)
		scope.bindings[name] = p
	}
	var stack []ast.Node
	// Names in a generic receiver are declarations, even when they
	// happen to spell the name of a package type.
	if recv != nil {
		ast.Inspect(recv, func(n ast.Node) bool {
			switch v := n.(type) {
			case *ast.IndexExpr:
				shadow[goDispatchType(v.Index)] = true
			case *ast.IndexListExpr:
				for _, arg := range v.Indices {
					shadow[goDispatchType(arg)] = true
				}
			}
			return true
		})
	}
	if sig.TypeParams != nil {
		for _, p := range sig.TypeParams.List {
			for _, id := range p.Names {
				shadow[id.Name] = true
			}
		}
	}
	// Receiver type arguments and type parameters are in scope when
	// parameter types are bound. Body-local types cannot change them.
	for _, list := range []*ast.FieldList{sig.Params, recv, sig.Results} {
		if list == nil {
			continue
		}
		for _, field := range list.List {
			for _, id := range field.Names {
				bind(id.Name, goReceiverPath{root: goDispatchType(field.Type)})
			}
		}
	}
	// The braces around switch/select clauses are structural. Only the
	// clauses introduce a scope, matching the Rust tree-sitter walk.
	opensScope := func(n ast.Node) bool {
		if n == body {
			return false
		}
		if _, block := n.(*ast.BlockStmt); block && len(stack) > 0 {
			switch stack[len(stack)-1].(type) {
			case *ast.SwitchStmt, *ast.TypeSwitchStmt, *ast.SelectStmt:
				return false
			}
		}
		return true
	}
	// Resolve selectors at their lexical position. A short declaration
	// becomes visible only after its initializer has been visited.
	ast.Inspect(body, func(n ast.Node) bool {
		if n == nil {
			last := stack[len(stack)-1]
			stack = stack[:len(stack)-1]
			switch v := last.(type) {
			case *ast.BlockStmt, *ast.IfStmt, *ast.ForStmt, *ast.RangeStmt, *ast.SwitchStmt, *ast.TypeSwitchStmt, *ast.CaseClause, *ast.CommClause:
				if opensScope(last) {
					scope = scope.parent
					depth--
				}
			case *ast.ValueSpec:
				paths := goDeclarationPaths(v.Type, len(v.Names), v.Values, scope)
				for i, id := range v.Names {
					bind(id.Name, paths[i])
				}
			case *ast.AssignStmt:
				if v.Tok == token.DEFINE {
					paths := goDeclarationPaths(nil, len(v.Lhs), v.Rhs, scope)
					for i, lhs := range v.Lhs {
						id, ok := lhs.(*ast.Ident)
						if !ok || id.Name == "_" {
							continue
						}
						if _, bound := scope.bindings[id.Name]; bound {
							continue
						}
						p := paths[i]
						if i == 0 && len(v.Lhs) > 1 && len(v.Rhs) == 1 {
							_, p.firstMulti = v.Rhs[0].(*ast.CallExpr)
						}
						bind(id.Name, p)
					}
				}
			}
			return true
		}
		switch v := n.(type) {
		case *ast.FuncLit:
			plan.scanScope(v.Body, v.Type, nil, scope, masks, offset, depth+1)
			return false
		case *ast.BlockStmt, *ast.IfStmt, *ast.ForStmt, *ast.RangeStmt, *ast.SwitchStmt, *ast.TypeSwitchStmt, *ast.CaseClause, *ast.CommClause:
			if opensScope(n) {
				if depth+1 >= 64 {
					plan.incomplete = true
					return false
				}
				depth++
				scope = &goCallScope{scope, map[string]goReceiverPath{}, map[string]bool{}}
				if len(stack) > 0 {
					if r, ok := stack[len(stack)-1].(*ast.RangeStmt); ok && r.Body == n && r.Tok == token.DEFINE {
						for _, e := range []ast.Expr{r.Key, r.Value} {
							if id, ok := e.(*ast.Ident); ok {
								bind(id.Name, goReceiverPath{})
							}
						}
					}
				}
			}
		case *ast.TypeSpec:
			scope.shadow[v.Name.Name] = true
		case *ast.CallExpr:
			if sel, ok := v.Fun.(*ast.SelectorExpr); ok {
				plan.recordSelector(sel, scope, masks, offset(sel))
			}
		}
		stack = append(stack, n)
		return true
	})
}

func (plan *goCallPlan) recordSelector(sel *ast.SelectorExpr, scope *goCallScope, masks [][2]int, pos int) {
	if i := sort.Search(len(masks), func(i int) bool { return masks[i][1] > pos }); i < len(masks) && masks[i][0] <= pos {
		return
	}
	p, detail := goDispatchExpr(sel.X, scope, 0)
	// Only the lexical receiver can qualify this site for flat lookup.
	flat := false
	if base, ok := sel.X.(*ast.Ident); ok {
		b, known := scope.lookup(base.Name)
		flat = !known || b.firstMulti
	}
	detail += "." + sel.Sel.Name
	// Keep unresolved first results in the same per-site eligibility pass.
	known := p.root != "" && (p.storedAt != 0 || !scope.shadows(strings.TrimPrefix(p.root, "*")))
	if known || (flat && p.firstMulti) {
		plan.sites = append(plan.sites, goDispatchSite{p, sel.Sel.Name, detail, flat})
	} else if flat {
		plan.flat[detail] = true
	}
}

func goDispatchExpr(expr ast.Expr, scope *goCallScope, depth int) (goReceiverPath, string) {
	if depth >= 16 {
		return goReceiverPath{}, ""
	}
	switch v := ast.Unparen(expr).(type) {
	case *ast.Ident:
		p, known := scope.lookup(v.Name)
		if !known {
			p = goReceiverPath{root: v.Name, global: true}
		}
		if p.storedAt&1 != 0 {
			p.addressable = true
		}
		return p, v.Name
	case *ast.UnaryExpr:
		if v.Op == token.AND {
			p, s := goDispatchExpr(v.X, scope, depth+1)
			p.addressable = true
			return p, "(&" + s + ")"
		}
	case *ast.CompositeLit:
		name := goDispatchType(v.Type)
		return goReceiverPath{root: name}, name + "{}"
	case *ast.SelectorExpr:
		p, s := goDispatchExpr(v.X, scope, depth+1)
		p.steps = append(p.steps[:len(p.steps):len(p.steps)], v.Sel.Name)
		return p, s + "." + v.Sel.Name
	case *ast.CallExpr:
		name := goDispatchType(v.Fun)
		if sel, ok := v.Fun.(*ast.SelectorExpr); ok {
			base, _ := sel.X.(*ast.Ident)
			if base == nil || scope.bound(base.Name) {
				p, s := goDispatchExpr(sel.X, scope, depth+1)
				p.steps = append(p.steps[:len(p.steps):len(p.steps)], sel.Sel.Name+"()")
				return p, s + "." + sel.Sel.Name + "()"
			}
		}
		if _, shadowed := scope.lookup(name); !shadowed && name != "" {
			p := goReceiverPath{root: name, factory: true}
			if name == "new" && len(v.Args) == 1 {
				arg := goDispatchType(v.Args[0])
				base, _, _ := strings.Cut(arg, ".")
				if arg != "" && !scope.bound(base) && !scope.shadows(base) {
					p.newType = "*" + arg
				}
			}
			return p, name + "()"
		}
	}
	return goReceiverPath{}, ""
}
