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
	var submodules bool
	var nested []string
	for entry := range strings.SplitSeq(strings.TrimSuffix(out, "\x00"), "\x00") {
		key, value, hasValue := strings.Cut(entry, "\n")
		switch key {
		case "graph.submodules":
			switch strings.ToLower(value) {
			case "true", "yes", "on", "1":
				submodules = true
			case "false", "no", "off", "0":
				submodules = false
			case "":
				submodules = !hasValue
			default:
				return false, nil, errors.New("graph.submodules needs a boolean value")
			}
		case "graph.nestedrepo":
			nested = append(nested, value)
		}
	}
	return submodules, nested, nil
}
