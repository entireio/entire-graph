//go:build ignore

// This driver is identical for both builds. The provider streams directly from
// committed source without a record cache or any graph projection.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"os"

	"github.com/entireio/entire-graph/internal/sem"
)

func main() {
	args := os.Args[1:]
	profile := sem.ProfileFast
	if len(args) == 3 && args[0] == "--profile" {
		profile, args = sem.Profile(args[1]), args[2:]
	}
	if len(args) != 1 || (profile != sem.ProfileFast && profile != sem.ProfileFull) {
		fmt.Fprintln(os.Stderr, "usage: snapshot [--profile fast|full] REPOSITORY")
		os.Exit(2)
	}
	out := bufio.NewWriterSize(os.Stdout, 256<<10)
	encoder := json.NewEncoder(out)
	options := sem.ProviderSnapshotOptions{NoNetwork: true, Profile: profile, MaxFiles: -1}
	err := sem.StreamSnapshot(context.Background(), args[0], "dev", options, func(record any) error {
		return encoder.Encode(record)
	})
	if err == nil {
		err = out.Flush()
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
