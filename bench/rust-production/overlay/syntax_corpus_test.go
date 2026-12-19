package sem

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"

	sitter "github.com/smacker/go-tree-sitter"
)

// RUST_SYNTAX_CORPUS points at local HEAD trees, separated by the
// platform path list separator. Run with -count=1 to bypass the test cache.
// Compare every Go, TS(X) and JS(X) blob from the same C tree, before Go's
// supplemental entity reconciliation and snapshot serialization.
func TestRustSyntaxCorpus(t *testing.T) {
	roots := filepath.SplitList(os.Getenv("RUST_SYNTAX_CORPUS"))
	if len(roots) == 0 {
		t.Skip("set RUST_SYNTAX_CORPUS for cross-repository parser differential tests")
	}
	for _, root := range roots {
		t.Run(filepath.Base(root), func(t *testing.T) {
			git := func(args ...string) *exec.Cmd {
				c := exec.Command("git", args...)
				c.Dir = root
				c.Env = append(c.Environ(), "GIT_NO_LAZY_FETCH=1", "GIT_NO_REPLACE_OBJECTS=1")
				return c
			}
			raw, err := git("ls-tree", "-rz", "HEAD").Output()
			if err != nil {
				t.Fatal(err)
			}
			cmd := git("cat-file", "--batch")
			in, err := cmd.StdinPipe()
			if err != nil {
				t.Fatal(err)
			}
			out, err := cmd.StdoutPipe()
			if err != nil {
				t.Fatal(err)
			}
			if err = cmd.Start(); err != nil {
				t.Fatal(err)
			}
			defer func() {
				in.Close()
				out.Close()
				if err := cmd.Wait(); err != nil {
					t.Error(err)
				}
			}()
			r := bufio.NewReader(out)
			type blob struct {
				path string
				src  []byte
			}
			files := make(chan blob, 4)
			var wg sync.WaitGroup
			var checked, declarations atomic.Int64
			for range 4 {
				wg.Go(func() {
					for file := range files {
						declarations.Add(int64(checkSyntax(t, file.path, file.src)))
						checked.Add(1)
					}
				})
			}
			defer func() { close(files); wg.Wait() }()
			for entry := range bytes.SplitSeq(raw, []byte{0}) {
				meta, path, ok := strings.Cut(string(entry), "\t")
				if !ok || !strings.HasPrefix(meta, "100") {
					continue
				}
				switch strings.ToLower(filepath.Ext(path)) {
				case ".ts", ".tsx", ".js", ".jsx", ".go":
				default:
					continue
				}
				id := strings.Fields(meta)[2]
				if _, err := fmt.Fprintln(in, id); err != nil {
					t.Fatal(err)
				}
				line, err := r.ReadString('\n')
				if err != nil {
					t.Fatal(err)
				}
				hdr := strings.Fields(line)
				if len(hdr) != 3 || hdr[0] != id || hdr[1] != "blob" {
					t.Fatal(line)
				}
				size, err := strconv.ParseUint(hdr[2], 10, 32)
				if err != nil {
					t.Fatal(err)
				}
				buf := make([]byte, size+1)
				if _, err := io.ReadFull(r, buf); err != nil || buf[size] != '\n' {
					t.Fatalf("invalid blob %s: %v", path, err)
				}
				files <- blob{path, buf[:size]}
			}
			t.Cleanup(func() { t.Logf("%d files, %d declarations compared", checked.Load(), declarations.Load()) })
		})
	}
}

func checkSyntax(t *testing.T, path string, src []byte) int {
	content := string(src)
	spec, ok := languageForContent(path, content)
	if !ok {
		t.Errorf("no grammar for %s", path)
		return 0
	}
	masked := src
	switch spec.language {
	case "TypeScript":
		if strings.EqualFold(filepath.Ext(path), ".tsx") {
			masked = []byte(maskTSXUnsupportedSyntax(content))
		} else {
			masked = []byte(maskTypeScriptUnsupportedSyntax(content))
		}
	case "JavaScript":
		if looksLikeFlowJavaScript(content) {
			spec.grammar = treeSitterLanguages[".tsx"].grammar
			masked = []byte(maskFlowJavaScriptUnsupportedSyntax(content))
		}
	case "Go":
	default:
		t.Errorf("unexpected language %q for %s", spec.language, path)
		return 0
	}
	p := sitter.NewParser()
	defer p.Close()
	p.SetLanguage(spec.grammar)
	ctx, cancel := context.WithTimeout(context.Background(), treeSitterParseTimeout)
	defer cancel()
	tree, err := p.ParseCtx(ctx, nil, masked)
	if err == nil && tree != nil && spec.language != "Go" {
		tree, _, err = reparseJSXBareAmpersands(ctx, p, tree, masked)
	}
	if tree != nil {
		defer tree.Close()
	}
	if err != nil || tree == nil {
		t.Errorf("%s: %v", path, err)
		return 0
	}
	var want, got []Entity
	d1 := goWalkEntities(context.Background(), tree.RootNode(), src, spec.language, "", nil, &want)
	d2 := walkEntities(context.Background(), tree.RootNode(), src, spec.language, "", nil, &got)
	if d1 != d2 || len(want) != len(got) {
		t.Errorf("%s: Go depth=%t count=%d, Rust depth=%t count=%d", path, d1, len(want), d2, len(got))
	}
	for i := range min(len(got), len(want)) {
		if !reflect.DeepEqual(got[i], want[i]) {
			t.Errorf("%s[%d]: Rust %.500s vs Go %.500s", path, i, fmt.Sprintf("%+v", got[i]), fmt.Sprintf("%+v", want[i]))
			break
		}
	}
	return len(want)
}
