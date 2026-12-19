//go:build source

package main

/*
#cgo LDFLAGS: ${SRCDIR}/../native/build/libspikets.a
#include "../native/bridge.h"
*/
import "C"

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path"
	"slices"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"unicode/utf8"
	"unsafe"
)

// Mirrors SpikeSpan. The C parser owns the backing array until the next call.
type span struct{ kind, start, end, nameStart, nameEnd uint32 }
type sourceFile[T any] struct {
	path, oid string
	lang      uint32
	size      int
	recovered bool
	facts     T
}

func git(root string, args ...string) *exec.Cmd {
	cmd := exec.Command("git", args...)
	cmd.Dir = root
	cmd.Env = append(cmd.Environ(), "GIT_NO_LAZY_FETCH=1", "GIT_NO_REPLACE_OBJECTS=1")
	cmd.Stderr = os.Stderr
	return cmd
}

func readSources[T any](root string, jobs int, extract func([]byte, []span) T) ([]sourceFile[T], error) {
	tree, err := git(root, "ls-tree", "-rz", "HEAD").Output()
	if err != nil {
		return nil, err
	}
	var files []sourceFile[T]
	tracked := 0
	langs := map[string]uint32{".c": 1, ".h": 1, ".go": 2, ".ts": 3, ".tsx": 4}
	for line := range bytes.SplitSeq(tree, []byte{0}) {
		if len(line) == 0 {
			continue
		}
		tracked++
		hdr, p, ok := strings.Cut(string(line), "\t")
		if !ok || !utf8.ValidString(p) {
			return nil, errors.New("expected UTF-8 git path")
		}
		lang := langs[path.Ext(p)]
		if !strings.HasPrefix(hdr, "100") || lang == 0 {
			continue
		}
		files = append(files, sourceFile[T]{path: p, oid: hdr[strings.LastIndexByte(hdr, ' ')+1:], lang: lang})
	}
	slices.SortFunc(files, func(a, b sourceFile[T]) int { return strings.Compare(a.path, b.path) })
	var next atomic.Int64
	var wg sync.WaitGroup
	errs := make([]error, min(jobs, len(files)))
	for i := range errs {
		wg.Go(func() { errs[i] = parseBatch(root, files, &next, extract) })
	}
	wg.Wait()
	if err := errors.Join(errs...); err != nil {
		return nil, err
	}
	var syntax, total int
	for i := range files {
		total += files[i].size
		if files[i].recovered {
			syntax++
			fmt.Fprintf(os.Stderr, "SYNTAX %q\n", files[i].path)
		}
	}
	fmt.Fprintf(os.Stderr, "INPUT tracked=%d parsed=%d bytes=%d syntax_errors=%d\n", tracked, len(files), total, syntax)
	return files, nil
}

func parseBatch[T any](root string, files []sourceFile[T], next *atomic.Int64, extract func([]byte, []span) T) (err error) {
	parser := C.spike_new()
	if parser == nil {
		return errors.New("cannot allocate parser")
	}
	defer C.spike_free(parser)
	cmd := git(root, "cat-file", "--batch")
	in, err := cmd.StdinPipe()
	if err != nil {
		return err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		return err
	}
	if err = cmd.Start(); err != nil {
		return err
	}
	defer func() {
		in.Close()
		out.Close()
		if waitErr := cmd.Wait(); err == nil {
			err = waitErr
		}
	}()
	reply := bufio.NewReader(out)
	var data []byte
	for {
		i := int(next.Add(1) - 1)
		if i >= len(files) {
			return nil
		}
		file := &files[i]
		if _, err = io.WriteString(in, file.oid+"\n"); err != nil {
			return err
		}
		line, err := reply.ReadString('\n')
		if err != nil {
			return err
		}
		hdr := strings.Fields(line)
		if len(hdr) != 3 || hdr[0] != file.oid || hdr[1] != "blob" {
			return errors.New("missing git blob")
		}
		n, err := strconv.ParseUint(hdr[2], 10, 32)
		if err != nil {
			return err
		}
		data = slices.Grow(data[:0], int(n))[:n]
		if _, err = io.ReadFull(reply, data); err != nil {
			return err
		}
		if end, err := reply.ReadByte(); err != nil || end != '\n' {
			return errors.New("missing blob terminator")
		}
		var spans *C.SpikeSpan
		var count C.uint32_t
		status := C.spike_parse(parser, C.uint32_t(file.lang), (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(data))), C.uint32_t(n), &spans, &count)
		if status < 0 {
			return fmt.Errorf("Tree-sitter failed on %q", file.path)
		}
		file.size = len(data)
		file.recovered = status != 0
		file.facts = extract(data, unsafe.Slice((*span)(unsafe.Pointer(spans)), int(count)))
	}
}

func fromSource(args []string) (*graph, error) {
	n, err := strconv.Atoi(args[1])
	if err != nil || n < 1 || n > 64 {
		return nil, errors.New("expected 1..64 workers")
	}
	return buildSource(args[0], n)
}
