package sem

/*
#include <stdint.h>
#include <stddef.h>

extern int rustCStopped(uintptr_t);
extern uint8_t *rust_parse_c(uint8_t *, size_t, uintptr_t, int (*)(uintptr_t), size_t *);
extern void rust_free_c(uint8_t *, size_t);

static inline uint8_t *runCParser(uint8_t *src, size_t n, uintptr_t handle, size_t *written) {
    return rust_parse_c(src, n, handle, rustCStopped, written);
}
*/
import "C"

import (
	"encoding/binary"
	"runtime/cgo"
	"unsafe"
)

//export rustCStopped
func rustCStopped(h C.uintptr_t) C.int {
	if cgo.Handle(h).Value().(func() bool)() {
		return 1
	}
	return 0
}

// fastCFamilyEntities bridges the unchanged production parser contract. The
// native parser borrows the input only during the call. All returned strings
// are copied into Go before releasing the native output.
func fastCFamilyEntities(_, content, _ string, stop func() bool) []Entity {
	var h cgo.Handle
	if stop != nil {
		h = cgo.NewHandle(stop)
		defer h.Delete()
	}
	var n C.size_t
	p := C.runCParser((*C.uint8_t)(unsafe.Pointer(unsafe.StringData(content))), C.size_t(len(content)), C.uintptr_t(h), &n)
	if n == 0 {
		return nil
	}
	defer C.rust_free_c(p, n)
	data := unsafe.Slice((*byte)(unsafe.Pointer(p)), int(n))
	read := func() int {
		v := binary.LittleEndian.Uint32(data)
		data = data[4:]
		return int(v)
	}
	readText := func() string {
		size := read()
		s := string(data[:size])
		data = data[size:]
		return s
	}
	kinds := [...]string{"class", "enum", "function", "struct", "type", "union"}
	result := make([]Entity, read())
	for i := range result {
		result[i] = Entity{
			Kind:      kinds[read()],
			StartLine: read(),
			EndLine:   read(),
			Name:      readText(),
			Signature: readText(),
		}
	}
	if len(data) != 0 {
		panic("Rust C scanner returned unexpected trailing data")
	}
	return result
}
