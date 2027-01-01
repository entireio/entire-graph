// Package invocationlog records opted-in CLI calls on the local machine.
package invocationlog

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/entireio/cli/cmd/entire/cli/settings/usersettings"
)

type Config struct {
	Enabled   bool   `json:"enabled"`
	Source    string `json:"source"`
	Directory string `json:"directory"`
}

// The host supplies ENTIRE_PLUGIN_DATA_DIR. Direct execution follows Entire's
// pluginParentDir and userdirs.DataHomeUnder without importing the CLI root.
func pluginDataDir(data string) string {
	if data != "" {
		return data
	}
	parent := os.Getenv("ENTIRE_PLUGIN_DIR")
	if parent == "" {
		data = os.Getenv("XDG_DATA_HOME")
		if runtime.GOOS == "windows" {
			data = os.Getenv("LOCALAPPDATA")
		}
		if data == "" {
			home, err := os.UserHomeDir()
			if err != nil {
				return ""
			}
			if runtime.GOOS == "windows" {
				data = filepath.Join(home, "AppData", "Local")
			} else {
				data = filepath.Join(home, ".local", "share")
			}
		}
		parent = filepath.Join(data, "entire", "plugins")
	}
	return filepath.Join(parent, "data", "graph")
}

func Load(ctx context.Context, data string) (Config, error) {
	c := Config{Source: "default", Directory: filepath.Join(pluginDataDir(data), "log")}
	switch os.Getenv("ENTIRE_GRAPH_LOG") {
	case "0", "1":
		c.Source = "environment"
		c.Enabled = os.Getenv("ENTIRE_GRAPH_LOG") == "1"
	default:
		us, err := usersettings.Load(ctx)
		if err != nil {
			return c, err
		}
		if us.Repeats("graph") {
			return c, errors.New("duplicate global graph settings")
		}
		if raw, ok := us.Block("graph"); ok {
			var block map[string]json.RawMessage
			if err := json.Unmarshal(raw, &block); err != nil {
				return c, fmt.Errorf("global graph settings: %w", err)
			}
			if v, ok := block["log"]; ok {
				c.Source = "global"
				switch strings.TrimSpace(string(v)) {
				case "true":
					c.Enabled = true
				case "false":
				default:
					return c, errors.New("global graph.log must be a boolean")
				}
			}
		}
	}
	if c.Enabled && (!filepath.IsAbs(c.Directory) || strings.HasPrefix(filepath.ToSlash(c.Directory), "//")) {
		return c, errors.New("logging needs a local absolute plugin data directory")
	}
	return c, nil
}

func Configure(ctx context.Context, enabled bool) (string, error) {
	return usersettings.Modify(ctx, func(blocks map[string]json.RawMessage) error {
		block := map[string]json.RawMessage{}
		if raw, ok := blocks["graph"]; ok {
			if err := json.Unmarshal(raw, &block); err != nil || block == nil {
				return errors.New("global graph settings must be an object")
			}
		}
		block["log"], _ = json.Marshal(enabled)
		var err error
		blocks["graph"], err = json.Marshal(block)
		return err
	})
}
