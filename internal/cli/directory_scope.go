package cli

import "github.com/entireio/entire-graph/internal/sem"

// Both commands use the same single-valued directory selector. Register it
// before normalization and multi-symbol splitting inspect the argument list.
func init() {
	for _, command := range []string{"query", "neighbors"} {
		spec := commandArgSpecs[command]
		spec.values = append(spec.values, "--in")
		commandArgSpecs[command] = spec
	}
}

func directoryScopeFlag(args []string, index int) (sem.DirectoryScope, int, error) {
	value, next, err := searchFlagValue(args, index)
	if err != nil {
		return "", index, err
	}
	dir, err := sem.ParseDirectoryScope(value)
	return dir, next, err
}
