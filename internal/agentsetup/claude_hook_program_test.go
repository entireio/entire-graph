package agentsetup

import "testing"

// TestSubagentHookProgram: setup's own commands run `entire` through PATH; a command spelled with
// an absolute executable runs that file; anything else cannot be told.
func TestSubagentHookProgram(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		command, program string
		ok               bool
	}{
		{subagentShellCommand("linux"), "entire", true},
		{subagentShellCommand("windows"), "entire", true},
		{legacyWindowsHook, "entire", true},
		{SubagentHookCommand, "entire", true},
		{"/opt/bin/entire graph hook claude-subagent-start 2>/dev/null || true", "/opt/bin/entire", true},
		{"/opt/my\\ tools/entire graph hook claude-subagent-start", "/opt/my tools/entire", true},
		// A quote between the program and its arguments hides SubagentHookCommand, so this does
		// not count as the installed hook at all.
		{"'/opt/my tools/entire' graph hook claude-subagent-start", "", false},
		{"env X=1 entire graph hook claude-subagent-start", "", false},
		{"bin/entire graph hook claude-subagent-start", "", false},
		{"$(which entire) graph hook claude-subagent-start", "", false},
		{"something else", "", false},
	} {
		program, ok := subagentHookProgram(tc.command, "linux")
		if program != tc.program || ok != tc.ok {
			t.Errorf("SubagentHookProgram(%q) = %q, %v; want %q, %v", tc.command, program, ok, tc.program, tc.ok)
		}
	}
	// Windows runs the command in PowerShell: only setup's own commands are told there.
	for command, want := range map[string]bool{subagentShellCommand("windows"): true, legacyWindowsHook: true,
		"/opt/bin/entire graph hook claude-subagent-start": false, `C:\tools\entire graph hook claude-subagent-start`: false} {
		if _, ok := subagentHookProgram(command, "windows"); ok != want {
			t.Errorf("subagentHookProgram(%q, windows) ok = %v, want %v", command, ok, want)
		}
	}
}
