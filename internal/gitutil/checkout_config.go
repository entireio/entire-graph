package gitutil

import (
	"context"
	"errors"
	"fmt"
	"os/exec"
	"strings"
)

// LocalCheckoutConfig reads only opt-ins stored in the selected repository.
// In particular, a checked-in .gitmodules is never an instruction to follow
// a checkout. The caller validates repository metadata before starting Git.
func LocalCheckoutConfig(ctx context.Context, repo string) (bool, []string, error) {
	out, _, err := runWithStderr(ctx, repo, "git", "config", "--local", "--no-includes", "-z", "--get-regexp", "^graph[.](submodules|nestedrepo)$")
	if err != nil {
		var status *exec.ExitError
		if errors.As(err, &status) && status.ExitCode() == 1 {
			return false, nil, nil // no matching entries
		}
		return false, nil, fmt.Errorf("read local graph checkout settings: %w", err)
	}
	// A single lookup handles the default case. Only ask Git to interpret
	// a boolean when the key is present, including a bare or empty value.
	var hasSubmodules bool
	var nested []string
	for entry := range strings.SplitSeq(strings.TrimSuffix(out, "\x00"), "\x00") {
		key, value, _ := strings.Cut(entry, "\n")
		switch key {
		case "graph.submodules":
			hasSubmodules = true
		case "graph.nestedrepo":
			nested = append(nested, value)
		}
	}
	if !hasSubmodules {
		return false, nested, nil
	}
	value, _, err := runWithStderr(ctx, repo, "git", "config", "--local", "--no-includes", "--type=bool", "--get", "graph.submodules")
	if err != nil {
		if ctx.Err() != nil {
			return false, nil, ctx.Err()
		}
		return false, nil, errors.New("graph.submodules needs a boolean value")
	}
	return strings.TrimSpace(value) == "true", nested, nil
}
