package sem

import (
	"bytes"
	"context"
	"regexp"

	sitter "github.com/smacker/go-tree-sitter"
)

var sqlQualifyKeyword = regexp.MustCompile(`(?i)\bqualify\b`)

// The grammar treats FROM t qualify as a window filter (#439). Retry once
// under the original deadline, and only accept a clean tree that interprets
// every rewritten token as a relation alias. The caller owns the returned tree.
func reparseSQLQualifyAliases(ctx context.Context, parser *sitter.Parser, tree *sitter.Tree, src []byte) (*sitter.Tree, error) {
	root := tree.RootNode()
	if !validNode(root) || !root.HasError() || !sqlQualifyKeyword.Match(src) {
		return tree, nil
	}
	var candidates []*sitter.Node
	collectSQLQualifyAliases(ctx, root, 0, &candidates)
	if len(candidates) == 0 || ctx.Err() != nil {
		return tree, ctx.Err()
	}

	masked := bytes.Clone(src)
	for _, token := range candidates {
		masked[token.StartByte()] = '_' // same width, ordinary identifier
	}
	next, err := parser.ParseCtx(ctx, nil, masked)
	if next == nil {
		return tree, ctx.Err()
	}
	if err != nil || !validNode(next.RootNode()) || next.RootNode().HasError() {
		next.Close()
		return tree, ctx.Err()
	}
	for _, token := range candidates {
		id := next.RootNode().NamedDescendantForPointRange(token.StartPoint(), token.EndPoint())
		if ctx.Err() != nil || !isSQLRelationAlias(id, token) {
			next.Close()
			return tree, ctx.Err()
		}
	}
	tree.Close()
	return next, nil
}

func isSQLRelationAlias(id, token *sitter.Node) bool {
	if !validNode(id) || id.StartByte() != token.StartByte() || id.EndByte() != token.EndByte() {
		return false
	}
	parent := id.Parent()
	if !validNode(parent) || parent.Type() != "relation" {
		return false
	}
	alias := parent.ChildByFieldName("alias")
	return validNode(alias) && alias.Equal(id)
}

// A dangling keyword is an ERROR. With a following WHERE or JOIN the
// grammar instead builds a broken qualify clause. Keep looking for nested
// subqueries, but skip larger ERROR spans such as a reference to qualify.id.
func collectSQLQualifyAliases(ctx context.Context, node *sitter.Node, depth int, out *[]*sitter.Node) {
	if depth >= maxParseWalkDepth || ctx.Err() != nil {
		return
	}
	if node.IsError() || node.Type() == "qualify" {
		first := node.Child(0)
		if validNode(first) && first.Type() == "keyword_qualify" && !first.IsMissing() &&
			(!node.IsError() || (first.StartByte() == node.StartByte() && first.EndByte() == node.EndByte())) {
			*out = append(*out, first)
		}
	}
	// In FROM t qualify LIMIT 1 the predicate appears complete ("LIMIT")
	// and the error starts at "1". Check the end of the preceding subtree.
	if node.IsError() {
		prev := node.PrevSibling()
		for d := depth; d < maxParseWalkDepth && validNode(prev) && !prev.HasError() && prev.ChildCount() > 0; d++ {
			if prev.Type() == "qualify" {
				collectSQLQualifyAliases(ctx, prev, d, out)
				break
			}
			prev = prev.Child(int(prev.ChildCount()) - 1)
		}
	}
	for i, n := 0, int(node.ChildCount()); i < n; i++ {
		if ctx.Err() != nil {
			return
		}
		if child := node.Child(i); validNode(child) && child.HasError() {
			collectSQLQualifyAliases(ctx, child, depth+1, out)
		}
	}
}
