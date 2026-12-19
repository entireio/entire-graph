//go:build !source

package main

import "errors"

func fromSource([]string) (*graph, error) {
	return nil, errors.New("rebuild with -tags source to enable --source")
}
