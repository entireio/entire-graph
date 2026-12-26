package cli

import "github.com/entireio/entire-graph/internal/sem"

func directoryScopeFlag(args []string, index int) (sem.DirectoryScope, int, error) {
	value, next, err := searchFlagValue(args, index)
	if err != nil {
		return "", index, err
	}
	dir, err := sem.ParseDirectoryScope(value)
	return dir, next, err
}
