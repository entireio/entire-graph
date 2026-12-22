package sem

import (
	"strings"

	sitter "github.com/smacker/go-tree-sitter"
)

// Keep writes keyed by the declaring class and reads by the method which
// owns the call. Any second write (including an untyped one) loses the type.
type pythonAttributes struct {
	types map[string]map[string]pythonAttributeType
	calls map[string][]pythonAttributeCall
}

type pythonAttributeType struct {
	local, name, module string
	// A constructor outside __init__ only types later calls in its own method.
	methodID   string
	assignedAt uint32
}

type pythonAttributeCall struct {
	field, method string
	at            uint32
}

func (w *pythonScopeWalker) methodAttributes(fn *sitter.Node, from SymbolRecord, header, scope *pythonBindingScope) {
	params := fn.ChildByFieldName("parameters")
	if from.Kind != "method" || !validNode(params) || params.NamedChildCount() == 0 || params.NamedChild(0).Content(w.src) != "self" || len(scope.bindings["self"]) != 1 {
		return
	}
	attrs := &w.state.attributes
	if attrs.types == nil {
		attrs.types = map[string]map[string]pythonAttributeType{}
		attrs.calls = map[string][]pythonAttributeCall{}
	}
	types := attrs.types[from.ContainerID]
	if types == nil {
		types = map[string]pythonAttributeType{}
		attrs.types[from.ContainerID] = types
	}
	// Resolve annotations where the signature is defined. An import in
	// the body can only affect expressions evaluated in the body.
	resolveType := func(frame *pythonBindingScope, node *sitter.Node) pythonAttributeType {
		typ := node.Content(w.src)
		binding := pythonAttributeType{local: typ, name: typ}
		at := int(node.StartByte())
		if ctx, ok := frame.importContext(typ, at); ok {
			if len(ctx.modules) != 1 || ctx.member == "" {
				return pythonAttributeType{}
			}
			binding.name, binding.module = ctx.member, ctx.modules[0]
		} else if frame.blocksImport(typ, at) || (frame.header && frame.parent.class && frame.parent.hasBindingAt(typ, at)) {
			// Class bodies can share the module's emitted owner. Their
			// assignments still hide module classes in method signatures.
			return pythonAttributeType{}
		}
		return binding
	}
	annotations := map[string]pythonAttributeType{}
	if from.Name == "__init__" {
		for i := 1; i < int(params.NamedChildCount()); i++ {
			p := params.NamedChild(i)
			if typ := p.ChildByFieldName("type"); validNode(typ) && p.NamedChildCount() > 0 {
				name := p.NamedChild(0).Content(w.src)
				if len(scope.bindings[name]) == 1 {
					annotations[name] = resolveType(header, typ)
				}
			}
		}
	}
	for _, n := range scope.attributeNodes {
		if n.Type() == "call" {
			f := n.ChildByFieldName("function")
			if validNode(f) && f.Type() == "attribute" {
				if field := w.selfField(f.ChildByFieldName("object")); field != "" {
					attrs.calls[from.ID] = append(attrs.calls[from.ID], pythonAttributeCall{field, w.fieldName(f, "attribute"), n.StartByte()})
				}
			}
			continue
		}
		if n.Type() == "attribute" {
			types[w.selfField(n)] = pythonAttributeType{}
			continue
		}
		field := w.selfField(n.ChildByFieldName("left"))
		var binding pythonAttributeType
		if _, seen := types[field]; !seen {
			if rhs := n.ChildByFieldName("right"); validNode(rhs) {
				switch rhs.Type() {
				case "identifier":
					binding = annotations[rhs.Content(w.src)]
				case "call":
					if callee := rhs.ChildByFieldName("function"); validNode(callee) && callee.Type() == "identifier" && !scope.locals[callee.Content(w.src)] {
						binding = resolveType(scope, callee)
						if from.Name != "__init__" {
							binding.methodID = from.ID
							binding.assignedAt = n.EndByte()
						}
					}
				}
			}
		}
		types[field] = binding
	}
}

func (w *pythonScopeWalker) selfField(node *sitter.Node) string {
	if validNode(node) && node.Type() == "attribute" && w.fieldName(node, "object") == "self" {
		return w.fieldName(node, "attribute")
	}
	return ""
}

func (a pythonAttributes) relations(from SymbolRecord, names map[string][]SymbolRecord, emit func(RelationRecord)) {
	for _, c := range a.calls[from.ID] {
		typ := a.types[from.ContainerID][c.field]
		if typ.name == "" {
			continue
		}
		reason := "receiver typed by Python __init__ assignment"
		if typ.methodID != "" {
			if typ.methodID != from.ID || c.at < typ.assignedAt {
				continue
			}
			reason = "receiver typed by Python same-method assignment"
		}
		var owners []string
		for _, s := range names[typ.name] {
			if s.Language != "Python" || s.Kind != "class" || s.Local || s.ContainerID != "" {
				continue
			}
			// A workspace-unique spelling cannot stand in for a binding.
			match := s.FilePath == from.FilePath
			if strings.HasPrefix(typ.module, ".") {
				match = pythonRelativeModuleMatchesFile(typ.module, from.FilePath, s.FilePath)
			} else if typ.module != "" {
				match = dottedModuleMatchesFileStrict(typ.module, s.FilePath)
			}
			if match {
				owners = append(owners, s.ID)
			}
		}
		if len(owners) != 1 {
			continue
		}
		var methods []SymbolRecord
		for _, s := range names[c.method] {
			if s.ContainerID == owners[0] && s.Kind == "method" {
				methods = append(methods, s)
			}
		}
		if len(methods) != 1 || methods[0].ID == from.ID {
			continue
		}
		to := methods[0]
		scope := "file"
		if to.FilePath != from.FilePath {
			scope = "module"
		}
		emit(RelationRecord{
			RecordType: "relation", FromID: from.ID, ToID: to.ID, Type: "CALLS",
			Confidence: 0.86, Reason: reason,
			RelationScope: scope, Resolution: "type_inferred", TargetKind: "symbol",
			Evidence: []Evidence{{
				Kind: "call_site", FilePath: from.FilePath,
				StartLine: from.StartLine, EndLine: from.EndLine,
				Detail: strings.Join([]string{"self", c.field, c.method}, "."),
			}},
			WarningCodes: []string{},
		})
	}
}
