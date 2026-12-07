package golang

//#include "tree_sitter/parser.h"
//TSLanguage *tree_sitter_go();
import "C"

import (
	"unsafe"

	sitter "github.com/smacker/go-tree-sitter"
)

// GetLanguage returns the ABI-14 Go grammar with new(expression) support.
func GetLanguage() *sitter.Language {
	return sitter.NewLanguage(unsafe.Pointer(C.tree_sitter_go()))
}
