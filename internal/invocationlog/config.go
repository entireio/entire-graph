// Package invocationlog records opted-in CLI calls on the local machine.
package invocationlog

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"os/user"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/entireio/cli/cmd/entire/cli/jsonutil"
	"github.com/entireio/cli/cmd/entire/cli/osroot"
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
		block, err := loadGraphBlock(ctx)
		if err != nil {
			return c, err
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
	if c.Enabled && (!filepath.IsAbs(c.Directory) || strings.HasPrefix(filepath.ToSlash(c.Directory), "//")) {
		return c, errors.New("logging needs a local absolute plugin data directory")
	}
	return c, nil
}

const settingsFile = "settings.json"

// Mirror Entire's checked config override and home fallback without importing
// usersettings, which also implements Git remote and repository discovery.
func configDir() (string, error) {
	if dir := os.Getenv("ENTIRE_CONFIG_DIR"); dir != "" {
		if !filepath.IsAbs(dir) {
			return "", errors.New("ENTIRE_CONFIG_DIR must be absolute")
		}
		return dir, nil
	}
	home, err := os.UserHomeDir()
	if runtime.GOOS != "windows" && (os.Geteuid() == 0 || home == "") {
		if u, e := user.Current(); e == nil && u.HomeDir != "" {
			home, err = u.HomeDir, nil
		}
	}
	if err != nil {
		return "", err
	}
	if !filepath.IsAbs(home) {
		return "", errors.New("settings require an absolute home directory")
	}
	return filepath.Join(home, ".config", "entire"), nil
}

// Parse in file order so an ambiguous key cannot silently disappear during
// an update. A read need only reject duplicates of the requested block.
func object(data []byte, only string) (map[string]json.RawMessage, error) {
	members, err := jsonutil.ObjectMembers(data)
	if err != nil {
		return nil, err
	}
	result := make(map[string]json.RawMessage)
	for _, m := range members {
		if only != "" && m.Key != only {
			continue
		}
		if _, dup := result[m.Key]; dup {
			return nil, fmt.Errorf("duplicate settings key %q", m.Key)
		}
		result[m.Key] = m.Value
	}
	return result, nil
}

func readSettings(root *os.Root, only string) (map[string]json.RawMessage, error) {
	data, err := osroot.ReadFileNoFollow(root, settingsFile)
	if errors.Is(err, os.ErrNotExist) {
		return make(map[string]json.RawMessage), nil
	}
	if err != nil {
		return nil, err
	}
	return object(data, only)
}

func graphBlock(blocks map[string]json.RawMessage, only string) (map[string]json.RawMessage, error) {
	raw, ok := blocks["graph"]
	if !ok {
		return make(map[string]json.RawMessage), nil
	}
	if strings.TrimSpace(string(raw)) == "null" {
		return nil, errors.New("global graph settings must be an object")
	}
	return object(raw, only)
}

func loadGraphBlock(ctx context.Context) (map[string]json.RawMessage, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	dir, err := configDir()
	if err != nil {
		return nil, err
	}
	root, err := os.OpenRoot(dir)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	defer root.Close()
	blocks, err := readSettings(root, "graph")
	if err != nil {
		return nil, err
	}
	return graphBlock(blocks, "log")
}

// Only the explicit configure command coordinates with Entire's settings
// writers. Recording, including reading the opt-in, never takes a file lock.
func Configure(ctx context.Context, enabled bool) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	dir, err := configDir()
	if err != nil {
		return "", err
	}
	if err = os.MkdirAll(dir, 0700); err != nil {
		return "", err
	}
	root, err := os.OpenRoot(dir)
	if err != nil {
		return "", err
	}
	defer root.Close()
	path := filepath.Join(dir, settingsFile)
	const name = settingsFile + ".lock"
	f, err := osroot.OpenFileNoFollow(root, name, os.O_CREATE|os.O_EXCL|os.O_RDWR, 0600)
	if errors.Is(err, os.ErrExist) {
		f, err = osroot.OpenFileNoFollow(root, name, os.O_RDWR, 0600)
	}
	if err != nil {
		return path, err
	}
	defer f.Close()
	if err = lockSettings(f); err != nil {
		return path, err
	}
	blocks, err := readSettings(root, "")
	if err != nil {
		return path, err
	}
	block, err := graphBlock(blocks, "")
	if err != nil {
		return path, err
	}
	block["log"], _ = json.Marshal(enabled)
	blocks["graph"], err = json.Marshal(block)
	if err != nil {
		return path, err
	}
	data, err := jsonutil.MarshalIndentWithNewline(blocks, "", "  ")
	if err != nil {
		return path, err
	}
	return path, jsonutil.WriteFileAtomicIn(root, settingsFile, data, 0600)
}
