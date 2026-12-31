package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"sync"
)

// The journal is scoped like a complete snapshot (including the tree), but
// never has a discoverable snapshot suffix. The normal per-file key and
// checksum still gate each reuse. Only complete packs can supply resolution.
const partialMagic = "index-partial-v1\n"

var errPartialIndex = errors.New("partial index for this tree and profile: wait for any active build or rerun entire graph index with the same profile and cache directory to resume")

type partialIndex struct {
	dir           *os.Root
	file          *os.File
	name          string
	size          int
	frames        map[string]declarationFrames
	keys          sync.Map // wire path -> input digest, published before sending each source
	progress      func(int, int)
	done, symbols int
}

func partialEntry(entry cacheEntry) cacheEntry {
	entry.relative += ".partial"
	return entry
}

func hasPartialIndex(entry cacheEntry) bool {
	entry = partialEntry(entry)
	if !entry.exists() {
		return false
	}
	f, err := entry.open()
	if err != nil {
		return false
	}
	defer f.Close()
	var header [len(partialMagic)]byte
	_, err = io.ReadFull(f, header[:])
	return err == nil && string(header[:]) == partialMagic
}

// Never reopen an existing path for append. Start with a private inode,
// copying only a verified prefix, then atomically replace the name. An
// interruption during recovery leaves the previous journal intact.
func beginPartialIndex(entry cacheEntry, discard bool) *partialIndex {
	entry = partialEntry(entry)
	dir, err := openCacheEntryDirectory(entry)
	if err != nil {
		return nil
	}
	name := filepath.Base(entry.relative)
	f, tmp, err := createRootTemp(dir, "resume")
	if err != nil {
		dir.Close()
		return nil
	}
	p := &partialIndex{dir: dir, file: f, name: name}
	if _, err = f.WriteString(partialMagic); err == nil && !discard {
		err = p.restore()
	}
	if err != nil || dir.Rename(tmp, name) != nil {
		f.Close()
		dir.Remove(tmp)
		dir.Close()
		return nil
	}
	return p
}

func (p *partialIndex) restore() error {
	info, err := p.dir.Lstat(p.name)
	if err != nil || !info.Mode().IsRegular() {
		return nil
	}
	f, err := p.dir.Open(p.name)
	if err != nil {
		return nil
	}
	defer f.Close()
	info, err = f.Stat()
	if err != nil || !info.Mode().IsRegular() || info.Size() <= int64(len(partialMagic)) || info.Size() > 2*maxExtractionBytes {
		return nil
	}
	b := make([]byte, info.Size())
	if _, err = io.ReadFull(f, b); err != nil || !bytes.HasPrefix(b, []byte(partialMagic)) {
		return nil
	}
	b = b[len(partialMagic):]
	frames, n := readExtractionPrefix(b)
	if _, err = p.file.Write(b[:n]); err != nil {
		return err
	}
	p.size, p.frames = n, frames
	return nil
}

func (c *indexExtraction) resume() {
	frames := c.partial.frames
	c.partial.frames = nil
	if len(frames) > 0 {
		if c.previous == nil {
			c.previous = make(map[string]declarationFrames)
		}
		for path, d := range frames {
			// Keep a complete pack's resolution only while its parsed
			// language is current. A .h can be keyed as C but read as C++.
			old, ok := c.previous[path]
			if !ok || old.Input != d.Input || old.Excluded != "" || old.Revision != fileIdentityRevision(old.Language) || !c.acceptsFrames(old) {
				c.previous[path] = d
			}
		}
		c.unavailable = ""
	}
}

func (p *partialIndex) close() {
	if p == nil {
		return
	}
	p.file.Close()
	p.dir.Close()
}

func (p *partialIndex) remove() {
	if p == nil {
		return
	}
	held, err := p.file.Stat()
	current, statErr := p.dir.Lstat(p.name)
	if err == nil && statErr == nil && os.SameFile(held, current) {
		p.dir.Remove(p.name)
	}
}

// The reader runs concurrently with send, so neither side can fill a pipe
// and wait on the other. A legacy companion goes straight to the array
// header. Both transports use the same decoder for the remaining stream.
func (p *rustProvider) checkpoints(ctx context.Context) error {
	j := p.extraction.partial
	var rows, frame bytes.Buffer
	enc := json.NewEncoder(&rows)
	for {
		var raw json.RawMessage
		if err := p.decode(ctx, &raw); err != nil {
			return err
		}
		if raw[0] == '[' {
			return json.Unmarshal(raw, &p.header)
		}
		var h struct {
			Path, Language string
			Count          *int
			Symbols        *int
			Facts          json.RawMessage
		}
		if err := json.Unmarshal(raw, &h); err != nil {
			return err
		}
		key, ok := j.keys.LoadAndDelete(h.Path)
		if h.Count != nil {
			// A routed journal must be self-contained. Only a complete frame
			// can replace an omitted or incompatible pack entry on resume.
			d := declarationFrames{Language: h.Language}
			if p.extraction.routedProfile != "" {
				d.Facts = h.Facts
				ok = ok && p.extraction.acceptsFrames(d)
			}
			rows.Reset()
			for i := 0; i < *h.Count; i++ {
				var m rustSymbol
				if err := p.decode(ctx, &m); err != nil {
					return err
				}
				if m.Symbol.FilePath != h.Path || len(m.Symbol.Aliases) > 0 || j.size+rows.Len()+len(d.Facts) > maxExtractionBytes {
					ok = false
				}
				if ok && enc.Encode(m) != nil {
					ok = false
				}
			}
			if ok && h.Language != "" && j.size+rows.Len()+len(d.Facts) <= maxExtractionBytes {
				d.Input, d.Revision, d.Rows = key.(string), fileIdentityRevision(h.Language), rows.Bytes()
				d.Digest = d.checksum(d.Input)
				frame.Reset()
				if err := writeExtractionFrame(&frame, h.Path, d); err != nil {
					return err
				}
				if _, err := j.file.Write(frame.Bytes()); err != nil {
					j.size = maxExtractionBytes + 1
				} else {
					j.size += frame.Len()
				}
			}
		}
		if h.Symbols != nil {
			j.symbols += *h.Symbols
		} else if h.Count != nil {
			// Earlier checkpoint streams reported only journal rows.
			j.symbols += *h.Count
		}
		j.done++
		if j.progress != nil {
			j.progress(j.done, j.symbols)
		}
	}
}
