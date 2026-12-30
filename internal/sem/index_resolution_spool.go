package sem

import (
	"bufio"
	"encoding/binary"
	"errors"
	"io"
	"os"
)

// A full routed index can replace almost every resolution fragment while
// keeping the same declarations. Keep both generations on disk, separately
// from the declaration and fact slices that survive to publication. The held
// descriptors, not the path names, identify the two generations.
type resolutionSpool struct {
	previous *os.File
	file     *os.File
	writer   *bufio.Writer
	dir      *os.Root
	name     string
	size     int
	failed   bool
	scratch  []byte
}

type resolutionSpan struct {
	file   *os.File
	offset int64
	size   int
}

func (d declarationFrames) resolutionSize() int {
	if d.span != nil {
		return d.span.size
	}
	return len(d.Resolution)
}

func (s *resolutionSpool) close() {
	if s.previous != nil {
		_ = s.previous.Close()
	}
	if s.file != nil {
		_ = s.file.Close()
	}
	if s.dir != nil {
		_ = s.dir.Remove(s.name)
		_ = s.dir.Close()
	}
	*s = resolutionSpool{}
}

// Only one frame at a time is needed for the synchronous request writer and
// for pack publication. A large outlier must not pin a large scratch buffer.
func (s *resolutionSpool) buffer(n int) []byte {
	if n > 256<<10 {
		return make([]byte, n)
	}
	if cap(s.scratch) < n {
		s.scratch = make([]byte, min(256<<10, max(4096, n*2)))
	}
	return s.scratch[:n]
}

// Walk the v3 pack once, validating even files deleted since the last index.
// The first pass owns the declarations but only borrows a resolution buffer.
// File reads let a concurrent truncation return a cache miss safely.
func (s *resolutionSpool) readPrevious(f *os.File, size int64) map[string]declarationFrames {
	input := &io.LimitedReader{R: f, N: size}
	r := bufio.NewReaderSize(input, 128<<10)
	remaining := func() int64 { return input.N + int64(r.Buffered()) }
	result := make(map[string]declarationFrames)
	for remaining() > 0 {
		var fields [9][]byte
		var span *resolutionSpan
		for i := range fields {
			n, err := binary.ReadUvarint(r)
			if err != nil || n > uint64(remaining()) {
				return nil
			}
			if i == 7 && n != 0 {
				span = &resolutionSpan{file: f, offset: size - remaining(), size: int(n)}
				fields[i] = s.buffer(int(n))
			} else {
				fields[i] = make([]byte, int(n))
			}
			if _, err := io.ReadFull(r, fields[i]); err != nil {
				return nil
			}
		}
		path, d, ok := checkedExtractionFrame(fields)
		if !ok {
			return nil
		}
		d.Resolution, d.span = nil, span
		result[path] = d
	}
	s.previous = f
	return result
}

// Recheck the complete digest before supplying the bytes to the companion or
// copying them into the next pack. A held descriptor pins the inode but does
// not protect its contents against in-place edits. Returned data is borrowed
// until the next read. Never put it in the resident frame maps.
func (s *resolutionSpool) load(d *declarationFrames) error {
	ref := d.span
	if ref == nil {
		return nil
	}
	if ref.file == s.file {
		if err := s.writer.Flush(); err != nil {
			return err
		}
	}
	data := s.buffer(ref.size)
	if _, err := ref.file.ReadAt(data, ref.offset); err != nil {
		return err
	}
	d.Resolution = data
	if d.checksum(d.Input) != d.Digest {
		d.Resolution = nil
		return errors.New("extraction resolution checksum mismatch")
	}
	return nil
}

// Same confinement and lifetime as the index spool. No untrusted path is
// reopened. Missing scratch space disables optional resolution reuse only.
func (s *resolutionSpool) open(entry cacheEntry) bool {
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return false
	}
	file, name, err := createRootTemp(dir, "extraction")
	if err != nil {
		_ = dir.Close()
		return false
	}
	if dir.Remove(name) == nil {
		_ = dir.Close()
	} else {
		s.dir, s.name = dir, name
	}
	s.file = file
	s.writer = bufio.NewWriterSize(file, 128<<10)
	return true
}

func (s *resolutionSpool) append(entry cacheEntry, limit int, data []byte) *resolutionSpan {
	if s.failed || len(data) > limit-s.size {
		return nil
	}
	if s.file == nil && !s.open(entry) {
		s.failed = true
		return nil
	}
	if _, err := s.writer.Write(data); err != nil {
		s.failed = true
		return nil
	}
	ref := &resolutionSpan{file: s.file, offset: int64(s.size), size: len(data)}
	s.size += len(data)
	return ref
}
