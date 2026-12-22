package sem

import (
	"bytes"
	"context"

	sitter "github.com/smacker/go-tree-sitter"
)

// The bundled Python grammar splits a Python 3.14 template literal into an
// ERROR containing its prefix and an ordinary string. Its interpolation
// syntax matches an f-string. Retry once under the original deadline, using
// a same-width prefix only at those errors. All offsets and text consumers
// still refer to the original source.
func reparsePythonTemplateStrings(ctx context.Context, parser *sitter.Parser, tree *sitter.Tree, src []byte) (*sitter.Tree, error) {
	root := tree.RootNode()
	if !validNode(root) || !root.HasError() {
		return tree, nil
	}
	var masked []byte
	var prefixes []*sitter.Node
	var visit func(*sitter.Node, int)
	visit = func(node *sitter.Node, depth int) {
		if depth >= maxParseWalkDepth || ctx.Err() != nil {
			return
		}
		if node.IsError() {
			start, end := int(node.StartByte()), int(node.EndByte())
			if end < len(src) && (src[end] == '\'' || src[end] == '"') && end-start <= 2 {
				if at := pythonTemplateMarker(src[start:end]); at >= 0 {
					if masked == nil {
						masked = bytes.Clone(src)
					}
					masked[start+at] = 'f'
					prefixes = append(prefixes, node)
					return
				}
			}
		}
		for i, n := 0, int(node.NamedChildCount()); i < n && ctx.Err() == nil; i++ {
			if child := node.NamedChild(i); validNode(child) && child.HasError() {
				visit(child, depth+1)
			}
		}
	}
	visit(root, 0)
	if masked == nil || ctx.Err() != nil {
		return tree, ctx.Err()
	}
	next, err := parser.ParseCtx(ctx, nil, masked)
	if err != nil || next == nil || !validNode(next.RootNode()) || next.RootNode().HasError() {
		if next != nil {
			next.Close()
		}
		return tree, ctx.Err()
	}
	if !validPythonTemplateStrings(ctx, next.RootNode(), prefixes) {
		next.Close()
		return tree, ctx.Err()
	}
	tree.Close()
	return next, nil
}

func pythonTemplateMarker(prefix []byte) int {
	switch string(prefix) {
	case "t", "T", "tr", "tR", "Tr", "TR":
		return 0
	case "rt", "rT", "Rt", "RT":
		return 1
	}
	return -1
}

// Python permits implicit concatenation only between template strings.
// An f-string parser would also accept an ordinary string in the group.
func validPythonTemplateStrings(ctx context.Context, root *sitter.Node, prefixes []*sitter.Node) bool {
	groups := make(map[uint32]int)
	for _, prefix := range prefixes {
		if ctx.Err() != nil {
			return false
		}
		start := root.NamedDescendantForPointRange(prefix.StartPoint(), prefix.EndPoint())
		if !validNode(start) || start.Type() != "string_start" || start.StartByte() != prefix.StartByte() {
			return false
		}
		literal := start.Parent()
		if !validNode(literal) || literal.Type() != "string" {
			return false
		}
		group := literal.Parent()
		if !validNode(group) || group.Type() != "concatenated_string" {
			continue
		}
		key := group.StartByte()
		if _, seen := groups[key]; !seen {
			for i, n := 0, int(group.NamedChildCount()); i < n; i++ {
				if ctx.Err() != nil {
					return false
				}
				if group.NamedChild(i).Type() == "string" {
					groups[key]++
				}
			}
		}
		groups[key]--
	}
	for _, remaining := range groups {
		if remaining != 0 {
			return false
		}
	}
	return true
}
