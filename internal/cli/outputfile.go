package cli

import (
	"bytes"
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"

	"github.com/entireio/entire-graph/internal/termsafe"
)

// outputFile holds the checked parent across the entire write. No operation
// after the directory walk reopens the caller's path by name.
type outputFile struct {
	dir      *os.Root
	created  outputParents
	name     string
	previous os.FileInfo
	stream   bool
	perm     os.FileMode
	temp     string
	file     *os.File
}

func newOutputFile(parent *os.Root, name, given string, perm os.FileMode, created *outputParents) (*outputFile, error) {
	previous, err := parent.Lstat(name)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	var stream bool
	if previous != nil {
		if previous.Mode()&os.ModeSymlink != 0 {
			return nil, symlinkedComponentError(name, given)
		}
		stream = previous.Mode()&(os.ModeNamedPipe|os.ModeCharDevice) != 0
		if !previous.Mode().IsRegular() && !stream {
			return nil, fmt.Errorf("refusing to replace %s: not a regular file", termsafe.Line(given))
		}
		// Rename checks the directory's permissions. A read-only file must
		// still be protected, even for a process that can override its mode.
		if previous.Mode().Perm()&0o222 == 0 {
			return nil, &os.PathError{Op: "open", Path: termsafe.Line(given), Err: fs.ErrPermission}
		}
		// Keep the staged replacement private until the contents are complete.
		perm = 0o600
	}
	dir, err := parent.OpenRoot(".")
	if err != nil {
		return nil, err
	}
	// The walk cleans up on open failure. After a successful open the
	// writer owns those handles until publication or discard.
	out := &outputFile{dir: dir, name: name, previous: previous, stream: stream, perm: perm, created: *created}
	*created = nil
	return out, nil
}

// Pipes and character devices must keep their directory entry. Open without
// creation or truncation and verify the descriptor and name before any write.
func (o *outputFile) openStream() error {
	if err := o.checkDestination(); err != nil {
		return err
	}
	file, err := o.dir.OpenFile(o.name, os.O_WRONLY, 0)
	if err != nil {
		return err
	}
	info, err := file.Stat()
	if err == nil && !o.unchanged(info) {
		err = fmt.Errorf("destination %q changed during output", o.name)
	}
	if err == nil {
		err = o.checkDestination()
	}
	if err != nil {
		file.Close()
		return err
	}
	o.file = file
	return nil
}

// Start on the first record so a worktree scan cannot inventory its own
// temporary file. An empty successful stream still opens its destination.
func (o *outputFile) start() error {
	if o.file != nil {
		return nil
	}
	if o.stream {
		return o.openStream()
	}
	name := ".entire-graph-" + rand.Text() + ".tmp"
	file, err := o.dir.OpenFile(name, os.O_CREATE|os.O_EXCL|os.O_RDWR, o.perm)
	if err != nil {
		return err
	}
	o.temp, o.file = name, file
	return nil
}

func (o *outputFile) Write(p []byte) (int, error) {
	if err := o.start(); err != nil {
		return 0, err
	}
	return o.file.Write(p)
}

// Always deferred, including when the producer fails partway through a stream.
func (o *outputFile) discard() {
	if o.file != nil {
		o.file.Close()
	}
	if o.temp != "" {
		o.dir.Remove(o.temp)
	}
	o.dir.Close()
	o.created.finish(false)
}

// publish is called only after a successful producer. Check both directory
// entries again before renaming to catch changes made during streaming.
func (o *outputFile) publish(ctx context.Context, check func(io.Reader) error) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := o.start(); err != nil {
		return err
	}
	if o.stream {
		err := o.file.Close()
		o.file = nil
		return err
	}
	staged, err := o.file.Stat()
	if err != nil {
		return err
	}
	same := false
	if o.previous != nil {
		// Do not open a replacement (which might no longer be a regular
		// file) just to find out that the destination changed.
		if err := o.checkDestination(); err != nil {
			return err
		}
		same, err = o.compare(ctx, staged.Size(), check)
		if err != nil {
			return err
		}
		// OpenFile applies umask even when replacing a shared destination.
		// Restore its permissions on the staged descriptor only, after the
		// write has succeeded. New files keep their masked creation mode.
		if perm := o.previous.Mode().Perm(); !same && staged.Mode().Perm() != perm {
			if err := o.file.Chmod(perm); err != nil {
				return err
			}
		}
	}
	err = o.file.Close()
	o.file = nil
	if err != nil {
		return err
	}
	if err := o.checkDestination(); err != nil {
		return err
	}
	if same {
		o.created.finish(true)
		return nil
	}
	named, err := o.dir.Lstat(o.temp)
	if err != nil {
		return err
	}
	if !os.SameFile(staged, named) {
		o.temp = "" // The entry now at this name is not ours to discard.
		return fmt.Errorf("temporary file for %q changed during output", o.name)
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := o.dir.Rename(o.temp, o.name); err != nil {
		return err
	}
	o.temp = ""
	o.created.finish(true)
	return nil
}

func (o *outputFile) checkDestination() error {
	current, err := o.dir.Lstat(o.name)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return err
	}
	if !o.unchanged(current) {
		return fmt.Errorf("destination %q changed during output", o.name)
	}
	return nil
}

func (o *outputFile) unchanged(info os.FileInfo) bool {
	if info == nil || o.previous == nil {
		return info == nil && o.previous == nil
	}
	if o.stream {
		return os.SameFile(o.previous, info) && o.previous.Mode() == info.Mode()
	}
	return os.SameFile(o.previous, info) && o.previous.Size() == info.Size() &&
		o.previous.ModTime().Equal(info.ModTime()) && o.previous.Mode() == info.Mode()
}

// Compare readable files without loading a snapshot into memory.
func (o *outputFile) compare(ctx context.Context, size int64, check func(io.Reader) error) (bool, error) {
	// Check actual write access (including ACLs) without truncating the old
	// file. Permission to create the temporary file alone is insufficient.
	old, err := o.dir.OpenFile(o.name, os.O_RDWR, 0)
	// Records and explicitly forced reports can replace a write-only file.
	// A guarded report always needs to read the previous contents.
	writeOnly := check == nil && errors.Is(err, fs.ErrPermission)
	if writeOnly {
		old, err = o.dir.OpenFile(o.name, os.O_WRONLY, 0)
	}
	if err != nil {
		return false, err
	}
	defer old.Close()
	info, err := old.Stat()
	if err != nil {
		return false, err
	}
	if !o.unchanged(info) {
		return false, fmt.Errorf("destination %q changed during output", o.name)
	}
	if writeOnly {
		// Only two empty files can be proven equal without reading.
		return size == 0 && info.Size() == 0, nil
	}
	if check != nil {
		if err := check(io.NewSectionReader(old, 0, info.Size())); err != nil {
			return false, err
		}
	}
	if size != info.Size() {
		return false, nil
	}
	var a, b [32 * 1024]byte
	for off := int64(0); off < size; {
		if err := ctx.Err(); err != nil {
			return false, err
		}
		n := min(int64(len(a)), size-off)
		if _, err := old.ReadAt(a[:n], off); err != nil {
			return false, err
		}
		if _, err := o.file.ReadAt(b[:n], off); err != nil {
			return false, err
		}
		if !bytes.Equal(a[:n], b[:n]) {
			return false, nil
		}
		off += n
	}
	return true, nil
}
