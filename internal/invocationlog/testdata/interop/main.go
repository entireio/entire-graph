// Run with mise run test:settings. Keep Entire's repository-aware settings
// writer in testdata so it never enters Graph's production dependency graph.
package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"time"

	"github.com/entireio/cli/cmd/entire/cli/osroot"
	"github.com/entireio/cli/cmd/entire/cli/settings/usersettings"
	"github.com/entireio/entire-graph/internal/invocationlog"
)

func main() {
	if err := check(); err != nil {
		panic(err)
	}
}

func check() error {
	dir, err := os.MkdirTemp("", "graph-settings-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(dir)
	defer osroot.Forget(dir)
	if err = os.Setenv("ENTIRE_CONFIG_DIR", dir); err != nil {
		return err
	}
	ctx := context.Background()
	done := make(chan error, 1)
	path, err := usersettings.Modify(ctx, func(blocks map[string]json.RawMessage) error {
		blocks["other"] = json.RawMessage(`{"enabled":true}`)
		go func() {
			got, e := invocationlog.Configure(ctx, true)
			if e == nil && got != usersettings.Path() {
				e = fmt.Errorf("different settings paths: %s and %s", got, usersettings.Path())
			}
			done <- e
		}()
		// Entire holds the OS lock until this callback returns and it commits.
		select {
		case e := <-done:
			return fmt.Errorf("Graph did not wait for Entire's lock: %v", e)
		case <-time.After(200 * time.Millisecond):
			return nil
		}
	})
	if err != nil {
		return err
	}
	if path != filepath.Join(dir, "settings.json") {
		return errors.New("unexpected config directory")
	}
	select {
	case err = <-done:
		if err != nil {
			return err
		}
	case <-time.After(10 * time.Second):
		return errors.New("Graph did not acquire released lock")
	}
	us, err := usersettings.Load(ctx)
	if err != nil {
		return err
	}
	for key, field := range map[string]string{"graph": "log", "other": "enabled"} {
		raw, ok := us.Block(key)
		var block map[string]bool
		if !ok || json.Unmarshal(raw, &block) != nil || !block[field] {
			return fmt.Errorf("lost %s update", key)
		}
	}
	return nil
}
