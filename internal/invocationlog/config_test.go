package invocationlog

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"

	"github.com/entireio/cli/cmd/entire/cli/osroot"
)

func TestUserSetting(t *testing.T) {
	dir := t.TempDir()
	// Entire caches this directory handle. Windows requires closing it before TempDir cleanup.
	t.Cleanup(func() { osroot.Forget(dir) })
	t.Setenv("ENTIRE_CONFIG_DIR", dir)
	t.Setenv("ENTIRE_GRAPH_LOG", "")
	path := filepath.Join(dir, "settings.json")
	if err := os.WriteFile(path, []byte(`{"other":4,"graph":{"extra":42}}`), 0600); err != nil {
		t.Fatal(err)
	}
	check := func(enabled bool, source string) {
		t.Helper()
		c, err := Load(t.Context(), dir)
		if err != nil || c.Enabled != enabled || c.Source != source || c.Directory != filepath.Join(dir, "log") {
			t.Fatalf("%+v %v", c, err)
		}
	}
	check(false, "default")
	for _, v := range []bool{true, false} {
		got, err := Configure(t.Context(), v)
		if err != nil || got != path {
			t.Fatalf("configure: %q %v", got, err)
		}
		check(v, "global")
		t.Setenv("ENTIRE_GRAPH_LOG", "invalid")
		check(v, "global")
		t.Setenv("ENTIRE_GRAPH_LOG", "")
		b, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		var result struct {
			Other int
			Graph struct{ Extra int }
		}
		if err = json.Unmarshal(b, &result); err != nil || result.Other != 4 || result.Graph.Extra != 42 {
			t.Fatalf("settings overwritten: %s", b)
		}
	}
	t.Setenv("ENTIRE_GRAPH_LOG", "1")
	check(true, "environment")
	t.Setenv("ENTIRE_GRAPH_LOG", "0")
	check(false, "environment")
	t.Setenv("ENTIRE_GRAPH_LOG", "")
	for _, s := range []string{`{"graph":{"log":"true"}}`, `{"graph":{},"graph":{}}`, `{"graph":`} {
		if err := os.WriteFile(path, []byte(s), 0600); err != nil {
			t.Fatal(err)
		}
		if _, err := Load(t.Context(), dir); err == nil {
			t.Fatalf("accepted %s", s)
		}
	}
}

func TestPluginDataDir(t *testing.T) {
	root := t.TempDir()
	t.Setenv("ENTIRE_PLUGIN_DIR", root)
	if got := pluginDataDir("hosts-data"); got != "hosts-data" {
		t.Fatal(got)
	}
	if got := pluginDataDir(""); got != filepath.Join(root, "data", "graph") {
		t.Fatal(got)
	}
	t.Setenv("ENTIRE_PLUGIN_DIR", "")
	t.Setenv("LOCALAPPDATA", root)
	t.Setenv("XDG_DATA_HOME", root)
	if got := pluginDataDir(""); got != filepath.Join(root, "entire", "plugins", "data", "graph") {
		t.Fatal(got)
	}
}
