//go:build windows

package agentsetup

// claudeReadsMainCheckout is false on Windows, where Claude Code keeps a linked worktree's
// settings.local.json in the worktree itself.
func claudeReadsMainCheckout(string) bool { return false }
