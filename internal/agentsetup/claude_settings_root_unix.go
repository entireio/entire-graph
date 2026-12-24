//go:build !windows

package agentsetup

import (
	"os"
	"path/filepath"
	"syscall"
)

// claudeReadsMainCheckout reports whether Claude Code reads the main checkout's
// settings.local.json from its linked worktrees: when the main checkout's root, its .git and its
// .claude entry (when present) are all owned by this user.
func claudeReadsMainCheckout(main string) bool {
	uid := uint32(os.Getuid())
	for _, name := range []string{"", ".git", ".claude"} {
		info, err := os.Lstat(filepath.Join(main, name))
		if name == ".claude" && os.IsNotExist(err) {
			continue
		}
		if err != nil {
			return false
		}
		stat, ok := info.Sys().(*syscall.Stat_t)
		if !ok || stat.Uid != uid {
			return false
		}
	}
	return true
}
