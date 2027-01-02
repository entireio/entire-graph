package sem

type jsBlockScope struct{ start, end uint32 }

// jsScanParseTimeout bounds the relation-phase scope parse. It is a variable
// (initialized to the shared tree-sitter budget) so tests can exercise the
// timeout path deterministically.
var jsScanParseTimeout = treeSitterParseTimeout
