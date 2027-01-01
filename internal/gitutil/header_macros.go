package gitutil

import (
	"bufio"
	"context"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"regexp"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/commandlimit"
)

// ErrHeaderMacrosOverflow reports that the macro names passed the caller's
// byte limit; the scan stopped there.
var ErrHeaderMacrosOverflow = errors.New("header macro names exceed the limit")

// headerMacroPattern matches the start of a function-like macro definition:
// the name is followed directly by `(`.
var headerMacroPattern = regexp.MustCompile(`^[ \t]*#[ \t]*define[ \t]+([A-Za-z_][A-Za-z0-9_]*)\(`)

// HeaderFunctionMacros returns the names of the function-like macros that
// the C-family headers in treeish define, sorted and deduplicated. An empty
// treeish reads the working tree. Git's output is read as a stream, and once
// the distinct names hold more than limit bytes the scan stops with
// ErrHeaderMacrosOverflow.
func HeaderFunctionMacros(ctx context.Context, repo, treeish string, limit int) ([]string, error) {
	if strings.HasPrefix(treeish, "-") || strings.ContainsRune(treeish, '\x00') {
		return nil, fmt.Errorf("invalid git grep treeish %q", treeish)
	}
	args := []string{
		"grep", "--no-recurse-submodules", "--no-line-number", "--no-column",
		"--no-color", "-h", "-I", "-E",
		"-e", `^[[:space:]]*#[[:space:]]*define[[:space:]]+[A-Za-z_][A-Za-z0-9_]*\(`,
	}
	if treeish != "" {
		args = append(args, treeish)
	}
	args = append(args, "--")
	for _, extension := range []string{"h", "hh", "hpp", "hxx", "h++", "inc", "inl", "ipp", "tcc"} {
		args = append(args, ":(glob)**/*."+extension)
	}
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	cmd, cmdStop := newGitCmdWithCallerLocale(ctx, repo, args...)
	defer cmdStop()
	var stderr strings.Builder
	cmd.Stderr = &stderr
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return nil, err
	}
	commandlimit.CloseOnCancel(cmd, stdout)
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	seen := map[string]bool{}
	names := []string{}
	size := 0
	reader := bufio.NewReader(stdout)
	for {
		line, readErr := reader.ReadString('\n')
		if m := headerMacroPattern.FindStringSubmatch(line); m != nil && !seen[m[1]] {
			seen[m[1]] = true
			names = append(names, m[1])
			size += len(m[1]) + 1
			if size > limit {
				cancel()
				_, _ = io.Copy(io.Discard, stdout)
				_ = cmd.Wait()
				return nil, ErrHeaderMacrosOverflow
			}
		}
		if readErr != nil {
			break
		}
	}
	if err := cmd.Wait(); err != nil {
		var exitError *exec.ExitError
		if errors.As(err, &exitError) && exitError.ExitCode() == 1 && stderr.Len() == 0 {
			return []string{}, nil
		}
		if ctxErr := ctx.Err(); ctxErr != nil {
			return nil, ctxErr
		}
		return nil, fmt.Errorf("git grep header macros: %s", strings.TrimSpace(stderr.String()+" "+err.Error()))
	}
	sort.Strings(names)
	return names, nil
}
