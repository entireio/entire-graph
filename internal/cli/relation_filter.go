package cli

import (
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
)

// appendRelationFilter reads one --relation value, a comma-separated list of
// relation types matched case-insensitively, and appends each type upper-case
// to relations in the order given, skipping ones already listed, so a repeated
// --relation adds to the list. A name the provider never emits is an error that
// lists the valid names, so a typo cannot read as a confirmed empty answer; so
// is a value that names no type at all.
func appendRelationFilter(relations []string, raw string) ([]string, error) {
	return appendRelationFilterOf(relations, raw, sem.RelationTypes())
}

// appendRelationFilterOf is appendRelationFilter over an explicit set of valid
// types, for a reader whose input may carry types this build does not emit.
func appendRelationFilterOf(relations []string, raw string, valid []string) ([]string, error) {
	valid = slices.Clone(valid)
	named := false
	for _, part := range strings.Split(raw, ",") {
		part = strings.ToUpper(strings.TrimSpace(part))
		if part == "" {
			continue
		}
		if !slices.Contains(valid, part) {
			slices.Sort(valid)
			return nil, fmt.Errorf("--relation: unknown relation type %q; valid types (case-insensitive, comma-separated): %s",
				part, strings.Join(valid, ", "))
		}
		named = true
		if !slices.Contains(relations, part) {
			relations = append(relations, part)
		}
	}
	if !named {
		return nil, errors.New("--relation cannot be empty")
	}
	return relations, nil
}
