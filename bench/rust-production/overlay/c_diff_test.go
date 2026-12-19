package sem

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"math/rand"
	"os"
	"os/exec"
	"path"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
)

// Exercise the original Go parser directly as an oracle, including invalid
// UTF-8, recovery on malformed input and cancellation during a forward scan.
func TestRustFastCFamilyParity(t *testing.T) {
	compare := func(content string, budget int) {
		t.Helper()
		calls := 0
		stop := func() bool {
			calls++
			return calls > budget
		}
		if budget < 0 {
			stop = nil
		}
		want := goFastCFamilyEntities("test.c", content, "C", stop)
		polls := calls
		calls = 0
		got := fastCFamilyEntities("test.c", content, "C", stop)
		if !reflect.DeepEqual(got, want) || polls != calls {
			t.Fatalf("source %q, budget %d\nRust (%d polls): %#v\nGo (%d polls): %#v", content, budget, calls, got, polls, want)
		}
	}
	for _, content := range []string{
		"", "typedef struct Foo {\n int x;\n} Bar[3];\n",
		"/* a */ struct a; // b\nunion B;\nenum C{};\nclass Foo : public Base {};\r\n",
		"typedef\tunion X Y;\nstruct Good\vBad;\nint\u2002\u00a0f(int x) {\n}\n",
		"int\tfoo(int (*cb)(int), char c) __always_inline {\n printf(\"{\");\n}\n",
		"typedef struct {\n /* unclosed comment", "typedef int (*f)(void);\n",
		"int\xff \x80foo() {\r\n}\nstruct S\xFF\n",
		"#ifdef DEBUG\n#define X() f()\n#endif\nint\nf(void) {return 1;}\n",
		"struct A;\ntypedef struct B {\n int a;\n} B;\nint f() {\nreturn 1;\n}\n",
	} {
		compare(content, -1)
		for budget := 0; budget < 20; budget++ {
			compare(content, budget)
		}
	}
	tokens := []string{"typedef ", "typedef\t", "struct A", "enum B", "union U", "class C", "12ab", " Foo", "{}", ";", "=", "(", ")", "if", "return", " int", "f()", "(", ")", "()", ".", " __init", "[]", "[n]", "/*", "*/", "//", "\\", "'", "\"", "`", " ", "\t", "\v", "\n", "\r", "\xFF", "\u2002", "\n{\n", "}\n", "#define", " ;\n"}
	rng := rand.New(rand.NewSource(42))
	for i := 0; i < 2000; i++ {
		var b strings.Builder
		for n := rng.Intn(80); n >= 0; n-- {
			b.WriteString(tokens[rng.Intn(len(tokens))])
		}
		compare(b.String(), -1)
	}
}

// Set RUST_C_PARITY_REPO to a local repository to compare every regular C/C++
// blob on HEAD, including files the production inventory might ignore. Use
// raw Git objects so case-collisions on macOS cannot hide differences.
func TestRustFastCFamilyRepository(t *testing.T) {
	repo := os.Getenv("RUST_C_PARITY_REPO")
	if repo == "" {
		t.Skip("set RUST_C_PARITY_REPO to a local repository")
	}
	git := func(args ...string) *exec.Cmd {
		cmd := exec.Command("git", args...)
		cmd.Dir = repo
		cmd.Env = append(cmd.Environ(), "GIT_NO_LAZY_FETCH=1", "GIT_NO_REPLACE_OBJECTS=1")
		cmd.Stderr = os.Stderr
		return cmd
	}
	listing, err := git("ls-tree", "-rz", "HEAD").Output()
	if err != nil {
		t.Fatal(err)
	}
	type blob struct{ path, oid string }
	var files []blob
	for _, line := range bytes.Split(listing, []byte{0}) {
		meta, name, ok := strings.Cut(string(line), "\t")
		if !ok || !strings.HasPrefix(meta, "100") {
			continue
		}
		switch path.Ext(name) {
		case ".c", ".h", ".cc", ".cpp", ".cxx", ".hpp", ".hxx", ".hh", ".C", ".H":
			files = append(files, blob{name, meta[strings.LastIndexByte(meta, ' ')+1:]})
		}
	}
	if len(files) == 0 {
		t.Fatal("no eligible files")
	}
	var total atomic.Int64
	var next atomic.Int64
	scan := func() error {
		cmd := git("cat-file", "--batch")
		input, err := cmd.StdinPipe()
		if err != nil {
			return err
		}
		output, err := cmd.StdoutPipe()
		if err != nil {
			return err
		}
		if err := cmd.Start(); err != nil {
			return err
		}
		defer cmd.Wait()
		defer input.Close()
		defer output.Close()
		reply := bufio.NewReader(output)
		var data []byte
		for {
			n := next.Add(1) - 1
			if int(n) >= len(files) {
				return nil
			}
			file := files[n]
			if _, err := io.WriteString(input, file.oid+"\n"); err != nil {
				return err
			}
			line, err := reply.ReadString('\n')
			if err != nil {
				return err
			}
			hdr := strings.Fields(line)
			if len(hdr) != 3 || hdr[0] != file.oid || hdr[1] != "blob" {
				return fmt.Errorf("unexpected Git object %q", line)
			}
			size, err := strconv.Atoi(hdr[2])
			if err != nil {
				return err
			}
			data = slices.Grow(data[:0], size+1)[:size+1]
			if _, err := io.ReadFull(reply, data); err != nil {
				return err
			}
			if data[size] != '\n' {
				return fmt.Errorf("missing blob terminator for %s", file.path)
			}
			content := string(data[:size])
			want := goFastCFamilyEntities(file.path, content, "C", nil)
			got := fastCFamilyEntities(file.path, content, "C", nil)
			if !reflect.DeepEqual(got, want) {
				i := 0
				for i < min(len(got), len(want)) && reflect.DeepEqual(got[i], want[i]) {
					i++
				}
				return fmt.Errorf("%s first diff at %d, Rust %d vs Go %d\nRust %#v\nGo %#v", file.path, i, len(got), len(want), got[i:min(i+1, len(got))], want[i:min(i+1, len(want))])
			}
			total.Add(int64(len(got)))
		}
	}
	var wg sync.WaitGroup
	for range 4 {
		wg.Go(func() {
			if err := scan(); err != nil {
				t.Error(err)
			}
		})
	}
	wg.Wait()
	if !t.Failed() {
		t.Logf("%d files, %d identical entities", len(files), total.Load())
	}
}
