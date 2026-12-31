package sem

import (
	"bufio"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"io"
	"os"
	"path/filepath"
)

// A full routed index can replace almost every resolution fragment while
// keeping the same declarations. Keep both generations on disk, including
// the declarations and facts that survive to publication. The held
// descriptors, not the path names, identify the two generations.
type resolutionSpool struct {
	previous *os.File
	file     *os.File
	writer   *bufio.Writer
	dir      *os.Root
	name     string
	size     int
	failed   bool
	limited  bool // A valid pack exceeded the directory or single-file budget.
	scratch  []byte
}

type extractionSpan struct {
	first  byte
	digest [sha256.Size]byte
	file   *os.File
	offset int64
	size   int
}

func (d declarationFrames) localSize() int {
	return d.rows.length(d.Rows) + d.facts.length(d.Facts)
}

func (p *extractionSpan) length(resident []byte) int {
	if p != nil {
		return p.size
	}
	return len(resident)
}

func (d declarationFrames) resolutionSize() int {
	return d.span.length(d.Resolution)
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

// Walk the v3 pack once, validating even entries for deleted files. Only the
// directory survives the walk. Metadata has an independent allowance so a pack
// made of millions of tiny records cannot defeat the live memory guard.
func (s *resolutionSpool) readPrevious(f *os.File, size int64, live int) map[string]declarationFrames {
	input := &io.LimitedReader{R: f, N: size}
	r := bufio.NewReaderSize(input, 128<<10)
	remaining := func() int64 { return input.N + int64(r.Buffered()) }
	result := make(map[string]declarationFrames)
	directory := min(maxExtractionBytes, 4*live)
	total := 0
	// Reuse small payload buffers during the initial verification pass.
	var buffers [3][]byte
	for remaining() > 0 {
		var fields [9][]byte
		var spans [3]*extractionSpan
		directory -= 1024 // map entry, strings, three spans, and allocator overhead
		payload := 0
		for i := range fields {
			n, err := binary.ReadUvarint(r)
			if err != nil || n > uint64(remaining()) {
				return nil
			}
			count := int(n)
			if i >= 5 && i <= 7 {
				if count == 0 {
					continue
				}
				total += count
				if total > maxExtractionBytes {
					return nil
				}
				ref := &extractionSpan{file: f, offset: size - remaining(), size: count}
				spans[i-5] = ref
				payload += count
				if payload > live {
					if _, err := r.Discard(count); err != nil {
						return nil
					}
					continue
				}
				b := buffers[i-5]
				if cap(b) < count {
					b = make([]byte, count)
					if count <= 256<<10 {
						buffers[i-5] = b
					}
				}
				fields[i] = b[:count]
			} else {
				directory -= count
				if directory < 0 || count > live {
					s.limited = true
					return nil
				}
				fields[i] = make([]byte, count)
			}
			if _, err := io.ReadFull(r, fields[i]); err != nil {
				return nil
			}
		}
		var d declarationFrames
		if payload > live {
			// An oversized resolution cannot displace usable local facts. Even
			// payloads we skip participate in validation, including deleted files.
			if !verifyLargeFrame(fields, spans) {
				return nil
			}
			s.limited = true
			if spans[0].length(nil)+spans[1].length(nil) > live {
				continue
			}
			spans[2] = nil
			d = unpackExtractionFrame(fields)
			d.Digest = d.checksum(d.Input)
		} else {
			var ok bool
			_, d, ok = checkedExtractionFrame(fields)
			if !ok {
				return nil
			}
		}
		for i, span := range spans {
			if span != nil {
				span.first = fields[i+5][0]
				span.digest = sha256.Sum256(fields[i+5])
			}
		}
		d.rows, d.facts, d.span = spans[0], spans[1], spans[2]
		d.Rows, d.Facts, d.Resolution = nil, nil, nil
		result[string(fields[0])] = d
	}
	s.previous = f
	return result
}

// Verify an oversized frame in declarationFrames.checksum order without
// materializing it. Facts and resolution have writeCacheKeyField framing.
func verifyLargeFrame(fields [9][]byte, spans [3]*extractionSpan) bool {
	if len(fields[0]) == 0 || len(fields[1]) != 64 || len(fields[2]) != 0 {
		return false
	}
	h := sha256.New()
	writeCacheKeyField(h, "input", fields[1])
	writeCacheKeyField(h, "language", fields[3])
	writeCacheKeyField(h, "language-revision", fields[8])
	for _, part := range []struct {
		tag  string
		ref  *extractionSpan
		data []byte
	}{{"facts", spans[1], fields[6]}, {"resolution", spans[2], fields[7]}, {"", spans[0], fields[5]}} {
		n := int64(part.ref.length(nil))
		if part.tag != "" {
			var header [8]byte
			binary.BigEndian.PutUint64(header[:], uint64(len(part.tag)))
			h.Write(header[:])
			io.WriteString(h, part.tag)
			binary.BigEndian.PutUint64(header[:], uint64(n))
			h.Write(header[:])
		}
		if part.data != nil {
			// Validate the exact bytes retained from the first read.
			h.Write(part.data)
		} else if n != 0 {
			count, err := io.Copy(h, io.NewSectionReader(part.ref.file, part.ref.offset, n))
			if err != nil || count != n {
				return false
			}
		}
	}
	return cacheDigest(h.Sum(nil)).String() == string(fields[4])
}

// A descriptor pins an inode but cannot protect it against in-place writes.
// Check the exact payload that was validated on entry or staged here. The
// caller borrows all three slices until the next synchronous read.
func (s *resolutionSpool) load(d *declarationFrames) error {
	if d.rows == nil && d.facts == nil && d.span == nil {
		return nil
	}
	buf := s.buffer(d.localSize() + d.resolutionSize())
	for _, item := range []struct {
		ref  *extractionSpan
		data *[]byte
	}{{d.rows, &d.Rows}, {d.facts, &d.Facts}, {d.span, &d.Resolution}} {
		p := item.ref
		if p == nil {
			continue
		}
		if p.file == s.file {
			if err := s.writer.Flush(); err != nil {
				return err
			}
		}
		b := buf[:p.size:p.size]
		if _, err := p.file.ReadAt(b, p.offset); err != nil {
			return err
		}
		if sha256.Sum256(b) != p.digest {
			return errors.New("extraction payload checksum mismatch")
		}
		*item.data = b
		buf = buf[p.size:]
	}
	// Facts and resolution may have been updated independently after capture.
	// Form the wire checksum from verified bytes just before publication.
	if d.Excluded == "" && d.Digest == "" {
		d.Digest = d.checksum(d.Input)
	}
	return nil
}

// Same confinement and lifetime as the index spool. No untrusted path is
// reopened. A failed append disables publication, never graph output.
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

func (s *resolutionSpool) append(entry cacheEntry, limit int, data []byte) *extractionSpan {
	if len(data) == 0 || s.failed || len(data) > limit-s.size {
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
	ref := &extractionSpan{first: data[0], digest: sha256.Sum256(data), file: s.file, offset: int64(s.size), size: len(data)}
	s.size += len(data)
	return ref
}

// A first partial generation is useful when no complete pack exists. Link
// instead of replacing: either a complete concurrent publisher wins or this
// file becomes visible atomically. Unsupported links simply forgo caching.
func publishInitialPack(entry cacheEntry, encode func(io.Writer) error) error {
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return err
	}
	defer dir.Close()
	f, name, err := createRootTemp(dir, "extraction")
	if err != nil {
		return err
	}
	defer dir.Remove(name)
	w := bufio.NewWriterSize(f, 64<<10)
	if err = f.Chmod(0600); err == nil {
		err = encode(w)
	}
	if err == nil {
		err = w.Flush()
	}
	if closeErr := f.Close(); err == nil {
		err = closeErr
	}
	if err != nil {
		return err
	}
	return dir.Link(name, filepath.Base(entry.relative))
}
