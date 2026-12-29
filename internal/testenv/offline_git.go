package testenv

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
)

// OfflineGit runs a test binary with local Git transports only. Git checks the
// resolved protocol after expanding remote names and URL rewrites, before it
// starts a transport. Also check Git's own errors after the tests have finished:
// a test expecting a failed clone can otherwise swallow a blocked network call.
func OfflineGit(run func() int) int {
	if trace := os.Getenv("ENTIRE_GRAPH_TEST_GIT_TRACE"); trace != "" && trace == os.Getenv("GIT_TRACE2_EVENT") {
		// Re-executed test helpers share the parent's trace. They may call
		// os.Exit directly, so the parent owns both the check and cleanup.
		return run()
	}
	code, err := runOfflineGit(run)
	if err != nil {
		fmt.Fprintln(os.Stderr, "offline Git guard:", err)
		return 1
	}
	return code
}

func runOfflineGit(run func() int) (int, error) {
	dir, err := os.MkdirTemp("", "graph-test-git-*")
	if err != nil {
		return 1, err
	}
	defer os.RemoveAll(dir)
	trace, err := os.CreateTemp(dir, "events-*")
	if err != nil {
		return 1, err
	}
	if err := trace.Close(); err != nil {
		return 1, err
	}
	// Keep the developer's graphignore out of test binaries and their children.
	// Relative XDG paths fall back to HOME, even when TMPDIR is relative.
	config, err := filepath.Abs(filepath.Join(dir, "config"))
	if err != nil {
		return 1, err
	}
	// Trace2 localizes both the format and the rendered error matched below.
	// Give Git a directory without translation catalogs so its diagnostics
	// stay in English while tests keep the caller's locale and case folding.
	for key, value := range map[string]string{
		"XDG_CONFIG_HOME":             config,
		"GIT_TEXTDOMAINDIR":           dir,
		"GIT_ALLOW_PROTOCOL":          "file",
		"GIT_TERMINAL_PROMPT":         "0",
		"GIT_CONFIG_GLOBAL":           os.DevNull,
		"GIT_CONFIG_SYSTEM":           os.DevNull,
		"GIT_TRACE2_EVENT":            trace.Name(),
		"ENTIRE_GRAPH_TEST_GIT_TRACE": trace.Name(),
	} {
		if old, ok := os.LookupEnv(key); ok {
			defer os.Setenv(key, old)
		} else {
			defer os.Unsetenv(key)
		}
		if err := os.Setenv(key, value); err != nil {
			return 1, err
		}
	}
	code := run()
	f, err := os.Open(trace.Name())
	if err != nil {
		return 1, err
	}
	defer f.Close()
	return code, checkGitTransports(f)
}

var errRemoteGit = errors.New("a test attempted a non-file Git transport")

func checkGitTransports(trace io.Reader) error {
	scanner := bufio.NewScanner(trace)
	scanner.Buffer(nil, 4<<20)
	for scanner.Scan() {
		if !bytes.Contains(scanner.Bytes(), []byte(`"error"`)) {
			continue
		}
		var event struct {
			Event string
			Fmt   string
			Msg   string
		}
		if err := json.Unmarshal(scanner.Bytes(), &event); err != nil {
			return err
		}
		// Some tests deliberately block even local fetches. Never print
		// trace records, which can contain command arguments.
		if event.Event == "error" && event.Fmt == "transport '%s' not allowed" && event.Msg != "transport 'file' not allowed" {
			return errRemoteGit
		}
	}
	return scanner.Err()
}
