//go:build darwin && cgo

package sem

/*
#include <libproc.h>
#include <stdlib.h>
#include <unistd.h>

// Only the presence of an open reference matters. No process list leaves
// this call. Check before opening the staging file ourselves.
static int stagingInUse(const char *path) {
	int holder;
	return proc_listpidspath(PROC_PGRP_ONLY, getpgrp(), path,
		PROC_LISTPIDSPATH_EXCLUDE_EVTONLY, &holder, sizeof(holder)) != 0;
}
*/
import "C"

import (
	"os"
	"path/filepath"
	"unsafe"
)

// For untagged staging names also check open handles in the current job.
// A system-wide handle scan would exhaust the entire cleanup budget.
func legacyStagingBusy(dir *os.Root, name string) bool {
	path := C.CString(filepath.Join(dir.Name(), name))
	defer C.free(unsafe.Pointer(path))
	return C.stagingInUse(path) != 0
}
