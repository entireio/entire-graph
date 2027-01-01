package sem

import (
	"bytes"
	"compress/flate"
	"context"
	"encoding/binary"
	"encoding/json"
	"hash/crc32"
	"io"
	"io/fs"
	"os"
	"sort"
	"time"
)

// Older cache writers put repo_scope last. A gzip stream cannot be
// resumed at a byte offset alone. Keep a DEFLATE block boundary, the
// 32 KiB history window and the running checksum under the key lock.
type legacyCursor struct {
	Size, Modified int64
	Bit            int64
	CRC, Length    uint32
	Window         []byte
}

// Scope is the final field of the cache envelope. Decoding the entire
// suffix rejects identically named nested fields (extra closing braces).
func legacyScope(ctx context.Context, dir *os.Root, key string, until time.Time, blocks int) (scope string, scanErr error) {
	f, err := OpenCacheRegularFile(dir, key+".json.gz")
	if err != nil {
		return "", err
	}
	defer f.Close()
	info, err := f.Stat()
	if err != nil {
		return "", err
	}
	var header [10]byte
	if _, err = f.ReadAt(header[:], 0); err != nil || !bytes.Equal(header[:4], []byte{31, 139, 8, 0}) {
		return "", fs.ErrInvalid
	}
	name := key + ".legacy.json"
	c := legacyCursor{Size: info.Size(), Modified: info.ModTime().UnixNano(), Bit: 80}
	if saved, err := OpenCacheRegularFile(dir, name); err == nil {
		var old legacyCursor
		err = json.NewDecoder(io.LimitReader(saved, 64<<10)).Decode(&old)
		saved.Close()
		if err == nil && old.Size == c.Size && old.Modified == c.Modified && old.Bit >= 80 && old.Bit/8 < c.Size-8 && len(old.Window) <= 32768 {
			c = old
		}
	}
	// Discard unreadable progress so a damaged cursor cannot permanently
	// exclude an otherwise readable snapshot.
	if c.Bit > 80 {
		defer func() {
			if scanErr != nil && scanErr != context.DeadlineExceeded && ctx.Err() == nil && time.Now().Before(until) {
				_ = dir.Remove(name)
			}
		}()
	}
	// Leave time for other reclaim candidates and the atomic cursor rename.
	start := c.Bit
	buf := make([]byte, 128<<10)
	out := make([]byte, 2*(256<<10))
	for ; blocks > 0 && ctx.Err() == nil && time.Until(until) > 3*time.Millisecond; blocks-- {
		n, err := f.ReadAt(buf, c.Bit/8)
		if err != nil && err != io.EOF {
			return "", err
		}
		block, bits, last, err := legacyBlock(ctx, buf[:n], int(c.Bit%8), c.Window, out)
		if err != nil {
			return "", err
		}
		c.Bit += int64(bits)
		c.CRC = crc32.Update(c.CRC, crc32.IEEETable, block)
		c.Length += uint32(len(block))
		if len(block) >= 32768 {
			c.Window = append(c.Window[:0], block[len(block)-32768:]...)
		} else {
			c.Window = append(c.Window[max(0, len(c.Window)+len(block)-32768):], block...)
		}
		if ctx.Err() != nil {
			return "", ctx.Err()
		}
		if !last {
			continue
		}
		var trailer [8]byte
		if _, err = f.ReadAt(trailer[:], c.Size-8); err != nil || (c.Bit+7)/8 != c.Size-8 || binary.LittleEndian.Uint32(trailer[:4]) != c.CRC || binary.LittleEndian.Uint32(trailer[4:]) != c.Length {
			return "", fs.ErrInvalid
		}
		var tail struct {
			Scope string `json:"repo_scope"`
		}
		i := bytes.LastIndex(c.Window, []byte(`"repo_scope"`))
		if i < 0 || json.Unmarshal(append([]byte{'{'}, c.Window[i:]...), &tail) != nil || tail.Scope == "" {
			return "", fs.ErrInvalid
		}
		return tail.Scope, nil
	}
	if c.Bit > start && ctx.Err() == nil && time.Now().Before(until) {
		data, err := json.Marshal(c)
		if err == nil {
			err = writeCacheMetadata(dir, name, data)
		}
		if err != nil {
			return "", err
		}
	}
	return "", context.DeadlineExceeded
}

// Decode one block with the standard inflater by setting BFINAL
// on a private copy. Stored blocks already end on a byte boundary.
func legacyBlock(ctx context.Context, src []byte, shift int, dict, out []byte) ([]byte, int, bool, error) {
	if len(src) < 6 {
		return nil, 0, false, io.ErrUnexpectedEOF
	}
	h := binary.LittleEndian.Uint16(src) >> shift
	last := h&1 != 0
	if h&6 == 0 {
		i := (shift + 3 + 7) / 8
		n := int(binary.LittleEndian.Uint16(src[i:]))
		if i+4+n > len(src) || n+int(binary.LittleEndian.Uint16(src[i+2:])) != 65535 {
			return nil, 0, false, fs.ErrInvalid
		}
		return src[i+4 : i+4+n], (i+4+n)*8 - shift, last, nil
	}
	if shift != 0 {
		i := 0
		for ; i+8 < len(src); i += 8 {
			v := binary.LittleEndian.Uint64(src[i:])
			binary.LittleEndian.PutUint64(src[i:], v>>shift|uint64(src[i+8])<<(64-shift))
		}
		for ; i < len(src)-1; i++ {
			src[i] = src[i]>>shift | src[i+1]<<(8-shift)
		}
		src = src[:len(src)-1]
	}
	src[0] |= 1
	r := bytes.NewReader(src)
	z := flate.NewReaderDict(r, dict)
	defer z.Close()
	// A compressed block may span several writer buffers. Bound even
	// a malformed block independently of the pass deadline.
	inflate := func(dst []byte) ([]byte, error) {
		const limit = 5 << 20
		b := bytes.NewBuffer(dst[:0])
		_, err := b.ReadFrom(io.LimitReader(retentionReader{ctx, z}, limit))
		if err != nil || b.Len() == limit {
			return nil, fs.ErrInvalid
		}
		return b.Bytes(), nil
	}
	block, err := inflate(out[: len(out)/2 : len(out)/2])
	if err != nil {
		return nil, 0, false, err
	}
	end := len(src) - r.Len()
	// The inflater rounds up to a byte. Changing unused high bits has
	// no effect. Changing the last bit of the prefix-free end code must
	// change the output or fail decoding. Find the shortest matching
	// prefix of the last byte in three probes.
	used := sort.Search(7, func(i int) bool {
		mask := byte(0xff << (i + 1))
		src[end-1] ^= mask
		r.Reset(src[:end])
		err := z.(flate.Resetter).Reset(r, dict)
		var check []byte
		if err == nil {
			check, err = inflate(out[len(out)/2:])
		}
		src[end-1] ^= mask
		return err == nil && bytes.Equal(check, block)
	}) + 1
	return block, (end-1)*8 + used, last, nil
}
