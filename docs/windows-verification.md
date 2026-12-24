# Windows verification

On 2026-12-24 the Windows tests ran on a temporary Azure VM with Windows
Server 2022 Datacenter, Git for Windows 2.56.1.windows.2 and Microsoft
Defender real-time protection enabled. The Go test binaries and Rust
companion were cross-compiled for x86-64 Windows and executed on the VM.

## Console checks

- `TestDetachedWindowsHook` ran the generated SubagentStart command in
  Windows PowerShell 5.1 and PowerShell 7.7.1. The test calls `FreeConsole`
  before the command because starting PowerShell 5.1 with `DETACHED_PROCESS` exited before
  evaluating even a simple command on this VM. The substitute
  `entire.exe` received the expected arguments and JSON, observed a null
  `GetConsoleWindow` handle and returned its response unchanged. Missing
  and older executables produced no output and the hook exited successfully.
- `TestWindowsRustCommandNoWindow` found `CREATE_NO_WINDOW` on both the
  provider and change-parser commands. `TestStandaloneGitConsole` ran
  the detached Rust executable with a Git probe. The probe reported no
  visible window. `TestSubprocessConsoles` passed for the Go Git launchers.
- These tests run in the existing Windows Go test jobs. The child probes
  check their own console state, so the checks work on a headless runner.

## Path and cache checks

[Trail 3497](https://entire.com/gh/entireio/-/trails/3497) mentioned seven
cases but named only long paths, backslash filters and an antivirus hang.
The table records the seven checks used here. The extra path variants
are supplemental coverage.

| Windows fixture | Observed result |
| --- | --- |
| Repository-relative backslash filter | Correct declaration |
| Drive-qualified absolute backslash filter | Correct declaration |
| Mixed slash and backslash filter | Correct declaration |
| Directory containing a space | Correct declaration |
| Japanese directory name | Correct declaration |
| Nested source path longer than 260 characters | Correct declaration |
| Replacement of a cache file held open without delete sharing | Access denied promptly, then successful retry after release |

`TestWindowsDefFilePaths` runs `def --file` against duplicate names in
the working tree. A separate committed-tree smoke test passed for both
relative and absolute backslash filters. `TestWindowsLockedCountsReplacement`
forces a sharing conflict during temporary-file publication and bounds the
wait at five seconds. The test completed in 0.01 seconds. This simulates
scanner contention. No spontaneous antivirus hang was observed.

To repeat the automated checks on Windows, run from the repository root
in PowerShell with the normal Windows build toolchain.

```powershell
mise run build:rust
$env:ENTIRE_GRAPH_RUST_BINARY = "$PWD\standalone-graph.exe"
go test -count=1 -run 'Test(DetachedWindowsHook|WindowsRustCommandNoWindow|StandaloneGitConsole|SubprocessConsoles|WindowsDefFilePaths|WindowsLockedCountsReplacement)$' ./internal/agentsetup ./internal/gitutil ./internal/sem ./internal/cli
```
