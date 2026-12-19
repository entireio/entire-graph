//go:build ignore

// Export the same fast-profile topology to both experimental graph engines.
// Run this file explicitly from the root module. No CLI or schema changes.
package main

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"os"
	"unicode/utf8"

	"github.com/entireio/entire-graph/internal/sem"
)

func main() {
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, "usage: export REPO")
		os.Exit(2)
	}
	if err := export(os.Args[1]); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func export(repo string) error {
	out := bufio.NewWriterSize(os.Stdout, 256<<10)
	if _, err := out.WriteString("EGR1"); err != nil {
		return err
	}
	record := func(tag byte, fields ...string) error {
		if err := out.WriteByte(tag); err != nil {
			return err
		}
		for i, s := range fields {
			if (len(s) == 0 && !(tag == 1 && i == 1)) || len(s) > 16<<20 || !utf8.ValidString(s) {
				return fmt.Errorf("invalid field %d for record tag %d (length %d)", i, tag, len(s))
			}
			var n [4]byte
			binary.LittleEndian.PutUint32(n[:], uint32(len(s)))
			if _, err := out.Write(n[:]); err != nil {
				return err
			}
			if _, err := out.WriteString(s); err != nil {
				return err
			}
		}
		return nil
	}
	options := sem.ProviderSnapshotOptions{NoNetwork: true, Profile: sem.ProfileFast, MaxFiles: -1}
	var symbols, edges int
	var complete bool
	err := sem.StreamSnapshot(context.Background(), repo, "dev", options, func(v any) error {
		switch r := v.(type) {
		case sem.SymbolRecord:
			symbols++
			return record(1, r.ID, r.Name)
		case sem.RelationRecord:
			edges++
			return record(2, r.FromID, r.ToID, r.Type)
		case sem.SnapshotSummary:
			if err := json.NewEncoder(os.Stderr).Encode(r); err != nil {
				return err
			}
			complete = r.Stats.Symbols == symbols && r.Stats.Relations == edges
		case sem.SnapshotHeader, sem.FileRecord, sem.ExternalRecord:
			// Referenced endpoints enter the graph through their edges.
		default:
			return fmt.Errorf("unrecognized snapshot record %T", v)
		}
		return nil
	})
	if err != nil {
		return err
	}
	if !complete {
		return fmt.Errorf("missing summary or mismatched record totals")
	}
	if err := out.WriteByte(0); err != nil {
		return err
	}
	return out.Flush()
}
