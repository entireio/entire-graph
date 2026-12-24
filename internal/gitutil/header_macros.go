package gitutil

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os/exec"
	"regexp"
	"sort"
	"strings"
)

// headerMacroPattern matches the start of a function-like macro definition:
// the name is followed directly by `(`.
var headerMacroPattern = regexp.MustCompile(`^[ \t]*#[ \t]*define[ \t]+([A-Za-z_][A-Za-z0-9_]*)\(`)

// HeaderFunctionMacros returns the names of the function-like macros that
// the C-family headers in treeish define, sorted and deduplicated. An empty
// treeish reads the working tree.
func HeaderFunctionMacros(ctx context.Context, repo, treeish string) ([]string, error) {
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
	cmd := newGitCmdWithCallerLocale(ctx, repo, args...)
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		var exitError *exec.ExitError
		if errors.As(err, &exitError) && exitError.ExitCode() == 1 && stderr.Len() == 0 {
			return []string{}, nil
		}
		return nil, fmt.Errorf("git grep header macros: %s", strings.TrimSpace(stderr.String()+" "+err.Error()))
	}
	seen := map[string]bool{}
	names := []string{}
	for line := range strings.Lines(stdout.String()) {
		if m := headerMacroPattern.FindStringSubmatch(line); m != nil && !seen[m[1]] {
			seen[m[1]] = true
			names = append(names, m[1])
		}
	}
	sort.Strings(names)
	return names, nil
}
