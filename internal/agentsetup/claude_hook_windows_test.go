package agentsetup

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/windows"
)

const hookEvent = `{"hook_event_name":"SubagentStart"}`

// Stand in for entire.exe. Inspect the window in the child itself, so a
// transient console cannot disappear between samples in the test runner.
func TestMain(m *testing.M) {
	if filepath.Base(os.Args[0]) == "entire.exe" {
		window, _, _ := windows.NewLazySystemDLL("kernel32.dll").NewProc("GetConsoleWindow").Call()
		input, err := io.ReadAll(os.Stdin)
		if window != 0 || err != nil || string(input) != hookEvent || strings.Join(os.Args[1:], " ") != "graph hook claude-subagent-start" {
			fmt.Printf("window=%x stdin=%q err=%v args=%q", window, input, err, os.Args)
			os.Exit(2)
		}
		if os.Getenv("GRAPH_TEST_OLD_HOOK") == "1" {
			fmt.Fprintln(os.Stderr, "unknown command")
			os.Exit(1)
		}
		fmt.Print("hook-context")
		os.Exit(0)
	}
	os.Exit(m.Run())
}

// Windows PowerShell 5.1 exits before evaluating -Command if it starts
// with DETACHED_PROCESS. Start windowless, then detach before the hook.
const detachPowerShell = `Add-Type -Name ConsoleProbe -Namespace Graph -MemberDefinition '
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern bool FreeConsole();'
if (![Graph.ConsoleProbe]::FreeConsole()) { exit 42 }
`

func TestDetachedWindowsHook(t *testing.T) {
	entry := subagentHookGroup()["hooks"].([]any)[0].(map[string]any)
	if entry["shell"] != "powershell" {
		t.Fatal("Windows wrapper did not select PowerShell")
	}
	self, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	binary, err := os.ReadFile(self)
	if err != nil {
		t.Fatal(err)
	}
	for _, shell := range []string{"powershell.exe", "pwsh.exe"} {
		path, err := exec.LookPath(shell)
		if err != nil {
			if shell == "pwsh.exe" {
				continue
			}
			t.Fatal(err)
		}
		for _, mode := range []string{"current", "old", "missing"} {
			t.Run(shell+"/"+mode, func(t *testing.T) {
				dir := t.TempDir()
				if mode != "missing" {
					if err := os.WriteFile(filepath.Join(dir, "entire.exe"), binary, 0700); err != nil {
						t.Fatal(err)
					}
				}
				ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
				defer cancel()
				cmd := exec.CommandContext(ctx, path, "-NoProfile", "-NonInteractive", "-Command", detachPowerShell+entry["command"].(string))
				cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NO_WINDOW}
				cmd.Env = append(os.Environ(), "PATH="+dir, "GRAPH_TEST_OLD_HOOK=0")
				if mode == "old" {
					cmd.Env = append(cmd.Env, "GRAPH_TEST_OLD_HOOK=1")
				}
				cmd.Stdin = strings.NewReader(hookEvent)
				var stdout, stderr bytes.Buffer
				cmd.Stdout, cmd.Stderr = &stdout, &stderr
				want := ""
				if mode == "current" {
					want = "hook-context"
				}
				if err := cmd.Run(); err != nil || stdout.String() != want || stderr.Len() != 0 {
					t.Fatalf("err=%v stdout=%q stderr=%q want %q", err, stdout.String(), stderr.String(), want)
				}
			})
		}
	}
}
