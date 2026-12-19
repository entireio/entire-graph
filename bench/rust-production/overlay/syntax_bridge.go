package sem

/*
#include <stdint.h>
#include <stddef.h>

typedef struct {
    uint32_t context[4];
    const void *id;
    const void *tree;
} SyntaxNode;
typedef struct {
    SyntaxNode node;
    size_t name, len, unqualified;
    uint32_t kind, flags;
} SyntaxRow;
typedef struct {
    const SyntaxRow *rows;
    size_t count;
    const char *names;
    uint32_t exceeded;
    void *owner;
} SyntaxOutput;

extern SyntaxOutput rust_syntax_walk(SyntaxNode, const char *, size_t, uint32_t, uint32_t, uint32_t *);
extern void rust_syntax_free(void *);
*/
import "C"

import (
	"context"
	"reflect"
	"sync/atomic"
	"unsafe"

	sitter "github.com/smacker/go-tree-sitter"
)

// smacker/go-tree-sitter pins a TSNode as the first field of Node. Copy
// that native value by value only. Never hand Rust a Go *sitter.Node or
// alter the original node in the binding's cache. The parser owns the
// tree until this walk, including metadata extraction, returns.
func init() {
	field := reflect.TypeOf(sitter.Node{}).Field(0)
	if field.Name != "c" || field.Offset != 0 || field.Type.Size() != unsafe.Sizeof(C.SyntaxNode{}) ||
		field.Type.Field(1).Offset != unsafe.Offsetof(C.SyntaxNode{}.id) ||
		field.Type.Field(2).Offset != unsafe.Offsetof(C.SyntaxNode{}.tree) {
		panic("unsupported Tree-sitter node layout")
	}
}

func walkEntities(ctx context.Context, node *sitter.Node, src []byte, language, scope string, stop func() bool, entities *[]Entity) bool {
	if scope != "" || (language != "Go" && language != "TypeScript" && language != "JavaScript") {
		return goWalkEntities(ctx, node, src, language, scope, stop, entities)
	}
	if !validNode(node) || stopped(stop) {
		return false
	}
	var lang C.uint32_t
	switch language {
	case "TypeScript":
		lang = 1
	case "JavaScript":
		lang = 2
	}
	var cancelled uint32
	if ctx.Done() != nil {
		release := context.AfterFunc(ctx, func() { atomic.StoreUint32(&cancelled, 1) })
		defer release()
	}
	result := C.rust_syntax_walk(*(*C.SyntaxNode)(unsafe.Pointer(node)),
		(*C.char)(unsafe.Pointer(unsafe.SliceData(src))), C.size_t(len(src)),
		lang, maxParseWalkDepth, (*C.uint32_t)(unsafe.Pointer(&cancelled)))
	defer C.rust_syntax_free(result.owner)
	kinds := [...]string{"class", "interface", "type", "enum", "function", "method", "variable", "field"}
	for _, row := range unsafe.Slice(result.rows, int(result.count)) {
		if stopped(stop) {
			break
		}
		n := *node
		*(*C.SyntaxNode)(unsafe.Pointer(&n)) = row.node
		name := C.GoStringN((*C.char)(unsafe.Add(unsafe.Pointer(result.names), uintptr(row.name))), C.int(row.len))
		entity := Entity{
			Name: name, Kind: kinds[row.kind],
			StartLine: int(n.StartPoint().Row) + 1, EndLine: int(n.EndPoint().Row) + 1,
			bodyless: row.flags&1 != 0, Local: row.flags&2 != 0,
		}
		// Keep the provider's metadata rules (including fingerprints,
		// grammar-specific parameter names, evidence and source spans).
		switch {
		case entity.Kind == "field":
			typ := fieldTypeText(&n, src)
			entity.Signature = name[len(name)-int(row.unqualified):]
			if typ != "" {
				entity.Signature += " " + typ
			}
			entity.BodyHash = hash(typ)
			entity.Fingerprint = hash(normalize(entity.Signature))
		case row.flags&4 != 0:
			entity.Signature = signatureFromNode(&n, src)
			entity.BodyHash = hash(normalize(n.Content(src)))
			entity.Fingerprint = hash(normalize(entity.Signature))
			entity.parameterNames = jsEntityParameterNames(n.ChildByFieldName("value"), src)
			entity.parameterNamesKnown = true
		default:
			entity.Kind = refineKind(entity.Kind, &n, src)
			entity.Signature = signatureFromNode(&n, src)
			block := n.Content(src)
			entity.BodyHash = hash(normalize(block))
			entity.Fingerprint = hash(normalize(entityFingerprintSource(entity, block)))
			if entity.Kind == "method" || entity.Kind == "function" {
				if language != "Go" {
					entity.parameterNames = jsEntityParameterNames(&n, src)
					entity.parameterNamesKnown = true
				} else if names, known := astParameterNames(&n, src); known {
					entity.parameterNames, entity.parameterNamesKnown = names, true
				}
				if params, returns, known := astSignatureTypeTexts(&n, src); known {
					entity.paramTypeText, entity.returnTypeText, entity.signatureTypesKnown = params, returns, true
				}
			}
		}
		setEntitySourceRange(&entity, &n, language, src)
		*entities = append(*entities, entity)
	}
	return result.exceeded != 0
}
