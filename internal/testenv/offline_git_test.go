package testenv

import (
	"bytes"
	"encoding/json"
	"errors"
	"go/ast"
	"go/parser"
	"go/token"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestMain(m *testing.M) { os.Exit(OfflineGit(m.Run)) }

func TestOfflineGitGuard(t *testing.T) {
	t.Setenv("LC_ALL", "de_DE.UTF-8")
	t.Setenv("LANGUAGE", "de")
	oldCatalog := os.Getenv("GIT_TEXTDOMAINDIR")
	// No host or credential lookup even if the protocol restriction regresses.
	// The synthetic transport has no helper and the target is a local path.
	code, err := runOfflineGit(func() int {
		if os.Getenv("LC_ALL") != "de_DE.UTF-8" || os.Getenv("LANGUAGE") != "de" {
			t.Fatal("guard changed the test process locale")
		}
		// Check the isolation even on machines without translations installed.
		if dir := os.Getenv("GIT_TEXTDOMAINDIR"); dir == "" || dir != filepath.Dir(os.Getenv("GIT_TRACE2_EVENT")) {
			t.Fatal("Git diagnostics must use the private directory without translations")
		}
		if os.Getenv("GIT_ALLOW_PROTOCOL") != "file" || os.Getenv("GIT_TERMINAL_PROMPT") != "0" {
			t.Fatal("test Git must allow only files and disable terminal prompts")
		}
		cmd := exec.CommandContext(t.Context(), "git", "ls-remote", "offline-test::./fixture")
		cmd.Dir = t.TempDir()
		cmd.Env = append(cmd.Environ(), "GIT_EXEC_PATH="+cmd.Dir, "PATH="+cmd.Dir)
		if cmd.Run() == nil {
			t.Fatal("Git accepted the synthetic transport")
		}
		return 0 // Swallowing the failure must still trip the guard.
	})
	if code != 0 || !errors.Is(err, errRemoteGit) {
		t.Fatalf("swallowed Git failure returned %d, %v, want a transport violation", code, err)
	}
	if os.Getenv("LC_ALL") != "de_DE.UTF-8" || os.Getenv("LANGUAGE") != "de" {
		t.Fatal("guard did not restore the caller's locale")
	}
	if os.Getenv("GIT_TEXTDOMAINDIR") != oldCatalog {
		t.Fatal("guard did not restore the caller's Git translation directory")
	}
}

func TestCheckGitTransports(t *testing.T) {
	const file = `{"event":"error","fmt":"transport '%s' not allowed","msg":"transport 'file' not allowed"}`
	const remote = `{"event":"error","fmt":"transport '%s' not allowed","msg":"transport 'ssh' not allowed"}`
	for _, tc := range []struct {
		name, trace string
		want        error
	}{
		{"denied local fetch", file, nil},
		{"remote after local denial", file + "\n" + remote, errRemoteGit},
		{"unrelated error", `{"event":"error","fmt":"missing ref"}`, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if err := checkGitTransports(strings.NewReader(tc.trace)); !errors.Is(err, tc.want) {
				t.Fatalf("checkGitTransports returned %v, want %v", err, tc.want)
			}
		})
	}
	t.Run("malformed error record", func(t *testing.T) {
		var syntax *json.SyntaxError
		if err := checkGitTransports(strings.NewReader(`{"event":"error",`)); !errors.As(err, &syntax) {
			t.Fatalf("checkGitTransports returned %v, want a JSON syntax error", err)
		}
	})
}

// A new package can start Git indirectly. Require the guard in every active
// test binary, including packages with only external tests. Let Go select the
// files for this platform without building packages or resolving dependencies.
func TestOfflineGitCoversTestPackages(t *testing.T) {
	cmd := exec.CommandContext(t.Context(), "go", "list", "-find", "-json=Dir,TestGoFiles,XTestGoFiles", "./...")
	cmd.Dir = "../.."
	cmd.Env = append(cmd.Environ(), "GOPROXY=off", "GOTOOLCHAIN=local")
	cmd.Stderr = os.Stderr
	out, err := cmd.Output()
	if err != nil {
		t.Fatal(err)
	}
	dec := json.NewDecoder(bytes.NewReader(out))
	checked := 0
	for dec.More() {
		var pkg struct {
			Dir                       string
			TestGoFiles, XTestGoFiles []string
		}
		if err := dec.Decode(&pkg); err != nil {
			t.Fatal(err)
		}
		files := append(pkg.TestGoFiles, pkg.XTestGoFiles...)
		if len(files) == 0 {
			continue
		}
		checked++
		if !hasOfflineGitGuard(t, pkg.Dir, files) {
			t.Errorf("%s: wrap TestMain with testenv.OfflineGit or testenv.Run", pkg.Dir)
		}
	}
	if checked == 0 {
		t.Fatal("go list did not find any test packages")
	}
}

func hasOfflineGitGuard(t *testing.T, dir string, files []string) bool {
	t.Helper()
	for _, name := range files {
		path := filepath.Join(dir, name)
		src, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Contains(src, []byte("TestMain")) {
			continue
		}
		file, err := parser.ParseFile(token.NewFileSet(), path, src, parser.SkipObjectResolution)
		if err != nil {
			t.Fatal(err)
		}
		for _, decl := range file.Decls {
			fn, ok := decl.(*ast.FuncDecl)
			if !ok || fn.Recv != nil || fn.Name.Name != "TestMain" {
				continue
			}
			for node := range ast.Preorder(fn.Body) {
				call, ok := node.(*ast.CallExpr)
				if !ok {
					continue
				}
				switch fun := call.Fun.(type) {
				case *ast.Ident:
					if file.Name.Name == "testenv" && fun.Name == "OfflineGit" {
						return true
					}
				case *ast.SelectorExpr:
					if id, ok := fun.X.(*ast.Ident); ok && id.Name == "testenv" && (fun.Sel.Name == "OfflineGit" || fun.Sel.Name == "Run") {
						return true
					}
				}
			}
		}
	}
	return false
}

func TestOfflineGitIsolatesUserIgnore(t *testing.T) {
	config := t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", config)
	if err := os.Mkdir(filepath.Join(config, "entire"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(config, "entire", "graphignore"), []byte("*.go\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	code, err := runOfflineGit(func() int {
		isolated := os.Getenv("XDG_CONFIG_HOME")
		if !filepath.IsAbs(isolated) || isolated == config {
			t.Fatal("test process inherited user config")
		}
		if _, err := os.Stat(filepath.Join(isolated, "entire", "graphignore")); !os.IsNotExist(err) {
			t.Fatalf("expected absent user policy, got %v", err)
		}
		return 0
	})
	if err != nil || code != 0 || os.Getenv("XDG_CONFIG_HOME") != config {
		t.Fatalf("test setup failed to restore caller config: code %d, %v", code, err)
	}
}
