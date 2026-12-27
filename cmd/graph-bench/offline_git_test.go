package main

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) { os.Exit(testenv.OfflineGit(m.Run)) }

func TestRunGitDisablesTerminalPrompts(t *testing.T) {
	// Git aliases run in the Git process's environment. No credential lookup
	// or working network is needed, even if the prompt setting regresses.
	t.Setenv("GIT_TERMINAL_PROMPT", "1")
	got, err := runGit(t.Context(), t.TempDir(), "-c", `alias.prompt-setting=!echo "$GIT_TERMINAL_PROMPT"`, "prompt-setting")
	if err != nil || got != "0" {
		t.Fatalf("git saw GIT_TERMINAL_PROMPT=%q, want 0 (error %v)", got, err)
	}
}
