package sem

/*
#include <stdint.h>
#include <stddef.h>

typedef struct { size_t start, size; } NameSpan;
extern NameSpan *rust_call_names(const uint8_t*,size_t,uint8_t,uint8_t,uint8_t,size_t*);
extern void rust_free_names(NameSpan*,size_t);
*/
import "C"

import (
	"strings"
	"unsafe"
)

func callLikeIdentifiers(content, language string) map[string]struct{} {
	python := language == "Python"
	if python {
		content = stripPythonLiteralsAndComments(content)
	}
	return rustCallNames(content, python, language == "Dart", false)
}

func jsCallableArgumentIdentifiers(content string) map[string]struct{} {
	return rustCallNames(content, false, false, true)
}

func rustCallNames(content string, masked, dart, arguments bool) map[string]struct{} {
	var count C.size_t
	out := map[string]struct{}{}
	spans := C.rust_call_names((*C.uint8_t)(unsafe.Pointer(unsafe.StringData(content))), C.size_t(len(content)), relBit(masked), relBit(dart), relBit(arguments), &count)
	if count != 0 {
		defer C.rust_free_names(spans, count)
		for _, span := range unsafe.Slice(spans, int(count)) {
			key := content[span.start : span.start+span.size]
			if _, exists := out[key]; !exists {
				out[strings.Clone(key)] = struct{}{}
			}
		}
	}
	return out
}
