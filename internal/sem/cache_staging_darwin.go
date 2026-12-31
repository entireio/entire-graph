//go:build darwin && cgo

package sem

/*
#include <libproc.h>
#include <stdlib.h>
#include <unistd.h>

static int stagingIdle(const char *path) {
    int holder;
    return proc_listpidspath(PROC_UID_ONLY, geteuid(), path,
        PROC_LISTPIDSPATH_EXCLUDE_EVTONLY, &holder, sizeof holder) == 0;
}
*/
import "C"

import (
	"os"
	"path/filepath"
	"syscall"
	"unsafe"
)

// Only a dry run needs a separate probe. Actual deletion asks the kernel
// to reject busy names atomically, including writers in another job.
func legacyStagingBusy(dir *os.Root, name string, dryRun bool) bool {
	if !dryRun {
		return false
	}
	info, err := dir.Lstat(name)
	if err != nil {
		return true
	}
	st, ok := info.Sys().(*syscall.Stat_t)
	if !ok || int(st.Uid) != os.Geteuid() || info.Mode().Perm()&022 != 0 {
		return true
	}
	path := C.CString(filepath.Join(dir.Name(), name))
	defer C.free(unsafe.Pointer(path))
	return C.stagingIdle(path) == 0
}
