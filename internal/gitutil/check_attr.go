package gitutil

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"strings"
)

// AttributeBinaryPaths returns which of paths Git's attributes mark binary
// for grep: `binary`, `-diff`, or a diff driver (which `diff.<driver>.binary`
// can make binary), in the order given. It reads attributes as `git grep -I`
// does, from the working tree and index, so a path it leaves out is binary to
// grep only by content. Paths are passed on stdin, NUL-terminated.
func AttributeBinaryPaths(ctx context.Context, repo string, paths []string) ([]string, error) {
	if len(paths) == 0 {
		return nil, nil
	}
	var input strings.Builder
	for _, path := range paths {
		if path == "" || strings.ContainsRune(path, '\x00') {
			return nil, errors.New("git check-attr path is empty or contains NUL")
		}
		input.WriteString(path)
		input.WriteByte(0)
	}
	cmd, cmdStop := newGitCmdWithCallerLocale(ctx, repo, "check-attr", "-z", "--stdin", "diff")
	defer cmdStop()
	cmd.Stdin = strings.NewReader(input.String())
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		return nil, fmt.Errorf("git check-attr: %s", strings.TrimSpace(stderr.String()+" "+err.Error()))
	}
	// Records are path NUL attribute NUL value NUL.
	fields := bytes.Split(bytes.TrimSuffix(stdout.Bytes(), []byte{0}), []byte{0})
	if len(fields)%3 != 0 {
		return nil, errors.New("git check-attr returned a malformed record")
	}
	var binary []string
	for index := 0; index+2 < len(fields); index += 3 {
		switch string(fields[index+2]) {
		case "unspecified", "set":
		default: // unset (`-diff`, `binary`) or a driver name
			binary = append(binary, string(fields[index]))
		}
	}
	return binary, nil
}
