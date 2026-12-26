package testenv

import (
	"errors"
	"os"
	"os/exec"
	"testing"
)

func TestOfflineGitGuard(t *testing.T) {
	// No host or credential lookup even if the protocol restriction regresses.
	// The synthetic transport has no helper and the target is a local path.
	code, err := runOfflineGit(func() int {
		if os.Getenv("GIT_ALLOW_PROTOCOL") != "file" || os.Getenv("GIT_TERMINAL_PROMPT") != "0" {
			t.Fatal("test Git must allow only files and disable terminal prompts")
		}
		cmd := exec.CommandContext(t.Context(), "git", "ls-remote", "offline-test::./fixture")
		cmd.Dir = t.TempDir()
		cmd.Env = append(cmd.Environ(), "GIT_EXEC_PATH="+cmd.Dir, "PATH="+cmd.Dir)
		if cmd.Run() == nil {
			t.Fatal("Git accepted the synthetic transport")
		}
		return 0 // Swallowing the failure must still trip the guard.
	})
	if code != 0 || !errors.Is(err, errRemoteGit) {
		t.Fatalf("swallowed Git failure returned %d, %v, want a transport violation", code, err)
	}
}
