package sem

import (
	"os"
	"path/filepath"

	"golang.org/x/sys/windows"
)

// Ask for delete access without deleting. This detects a writer which
// denies delete sharing during dry runs too. Do not follow a reparse point.
func legacyStagingBusy(dir *os.Root, name string) bool {
	path, err := windows.UTF16PtrFromString(filepath.Join(dir.Name(), name))
	if err != nil {
		return true
	}
	handle, err := windows.CreateFile(path, windows.DELETE, windows.FILE_SHARE_READ, nil, windows.OPEN_EXISTING, windows.FILE_FLAG_OPEN_REPARSE_POINT, 0)
	if err != nil {
		return true
	}
	return windows.CloseHandle(handle) != nil
}

func probeLegacyStaging(files []stagingFile, b *reclaimBudget) {
	for i, f := range files {
		if !b.active() {
			return
		}
		files[i].idle = !legacyStagingBusy(f.dir, f.name)
	}
}
