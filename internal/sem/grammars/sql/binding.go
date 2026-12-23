package sql

//#include "tree_sitter/parser.h"
//TSLanguage *tree_sitter_sql();
import "C"

import (
	"unsafe"

	sitter "github.com/smacker/go-tree-sitter"
)

// GetLanguage returns the vendored tree-sitter-sql grammar (DerekStride
// v0.3.13 with the patch documented in README.md, ABI 14). Graph parses
// every .sql file with it and masks the PostgreSQL statements it still
// rejects; see maskPostgresUnsupportedSyntax.
func GetLanguage() *sitter.Language {
	return sitter.NewLanguage(unsafe.Pointer(C.tree_sitter_sql()))
}
