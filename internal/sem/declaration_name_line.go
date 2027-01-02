package sem

// Name lines
// ==========
//
// A symbol's StartLine is where its declaration node starts, which for Java, C#, Rust, Python,
// Kotlin and TypeScript is often an annotation, attribute or decorator. Renderers that must show
// "the line that names the symbol" used to find it by scanning text (DeclarationLineIndex), and
// every review round found a new shape that scan misread: an annotation argument spelled like the
// name, a multi-line raw string, a block comment, a property whose type is spelled like its name.
//
// The parser already knows the answer. nameLine records it from the parse tree, choosing the
// BINDING token the way the name itself was chosen:
//
//  1. the grammar's `name` (or `property`) field when it holds the name;
//  2. for a C-family declaration, the identifier its `declarator` chain binds (the rule
//     cFamilyDeclaratorName uses), trying every declarator of a multi-name declaration. When the
//     node has declarators and none binds the name, the answer is unknown (0): a return-type tag
//     spelled like the function (`struct item` above `item(void)`) is not the binding;
//  3. otherwise the first identifier leaf spelled exactly like the name outside comments, string
//     literals, annotations, decorators and attributes, and before its body.
//
// Tree-sitter tokenises literals, comments and identifiers exactly, so none of the text
// heuristic's lexical failure classes can occur here.
//
// Extractors that have no parse node (regex fallbacks for SQL, GraphQL, JS export lists, ...) leave
// it 0, and consumers fall back to the text heuristic for exactly those symbols.

// entityDeclarationLineWithin is entity.declarationLine when a wrapper moved StartLine above it and
// it still lies inside the entity's span, else 0, so relationStartLine falls back to StartLine.
func entityDeclarationLineWithin(entity Entity) int {
	if entity.StartLine > 0 && entity.declarationLine > entity.StartLine && entity.declarationLine <= entity.EndLine {
		return entity.declarationLine
	}
	return 0
}

// entityRelationStartLine is relationStartLine for an entity that is not a symbol record yet.
func entityRelationStartLine(entity Entity) int {
	if line := entityDeclarationLineWithin(entity); line > 0 {
		return line
	}
	return entity.StartLine
}

// relationStartLine is the first line the relation scans read for symbol: the declaration's own
// first line, below any decorator or template head that StartLine includes. Those wrapper lines
// stay with the code around the symbol, as they were before symbols started at their wrapper, so
// the span search shows grows without moving a single relation.
func relationStartLine(symbol SymbolRecord) int {
	if symbol.StartLine > 0 && symbol.declarationLine > symbol.StartLine && symbol.declarationLine <= symbol.EndLine {
		return symbol.declarationLine
	}
	return symbol.StartLine
}

// NameLine is the parser's line for the token that names the symbol, 0 when unknown.
func (symbol SymbolRecord) NameLine() int {
	return symbol.nameLine
}
