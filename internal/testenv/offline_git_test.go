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
	"testing"
)

func TestMain(m *testing.M) { os.Exit(OfflineGit(m.Run)) }

func TestOfflineGitGuard(t *testing.T) {
	t.Setenv("LC_ALL", "de_DE.UTF-8")
	t.Setenv("LANGUAGE", "de")
	// No host or credential lookup even if the protocol restriction regresses.
	// The synthetic transport has no helper and the target is a local path.
	code, err := runOfflineGit(func() int {
		// Assert this even on machines without translations installed.
		if os.Getenv("LC_ALL") != "C" || os.Getenv("LANGUAGE") != "C" {
			t.Fatal("Git diagnostics must use the C locale")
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
