package sem

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/binary"
	"errors"
	"io"
	"math"
	"os"
	"path/filepath"
	"runtime"
	"strings"
)

// IndexStoreStats counts graph records, excluding metadata and SQL indexes.
type IndexStoreStats struct {
	Mode    string `json:"mode"`
	Reason  string `json:"reason,omitempty"`
	Written int    `json:"records_written"`
	Kept    int    `json:"records_kept"`
	Deleted int    `json:"records_deleted"`
}

// A single replaceable manifest per extraction namespace references the
// last published store. A race can cost reuse but cannot pair hashes with
// another store: the SHA-256 covers the variant, filename, ordered row
// signatures and the entire SQLite file.
type storePublication struct {
	marker    string
	force     bool
	stats     IndexStoreStats
	old, next []byte
}

const (
	maxStoreManifest = 64 << 20
	storeRowSize     = 8 + sha256.Size
	maxStoreRows     = (maxStoreManifest - 128) / storeRowSize
	storeRowGap      = 1 << 36 // also used by brain_relations_v1
)

func newStorePublication(opts ProviderSnapshotOptions) *storePublication {
	p := &storePublication{force: opts.ForceRebuild}
	if e := opts.extraction; e != nil {
		variant := []byte("typed-rows-v2\x00" + searchStoreVersion + "\x00" + e.entry.relative)
		key := cacheDigest(sha256.Sum256(binary.LittleEndian.AppendUint64(variant, storeRowGap)))
		p.marker = key.String() + ".store-base"
	}
	return p
}

func storeRecordCount(cache *cachedSearchSnapshot) int {
	s := &cache.Snapshot
	if cache.indexSpool.active() {
		return len(s.Files) + len(s.Externals) + s.Header.Stats.Symbols + s.Header.Stats.Relations
	}
	return len(s.Files) + len(s.Externals) + len(s.Symbols) + len(s.Relations)
}

func (p *storePublication) build(ctx context.Context, root *os.Root, temp *os.File, name, path, entryDigest string, stamp *searchStoreEntryStamp, cache *cachedSearchSnapshot) error {
	if p != nil {
		p.stats = IndexStoreStats{Mode: "full"}
		count := storeRecordCount(cache)
		switch {
		case count > maxStoreRows:
			p.marker = ""
			p.stats.Reason = "row manifest size limit"
		case cache.indexSpool.active():
			p.marker = ""
			p.stats.Reason = "spooled snapshot"
		case p.force:
			p.stats.Reason = "forced rebuild"
		case p.marker == "":
			p.stats.Reason = "missing store namespace"
		}
		if p.marker != "" {
			p.next = make([]byte, 64, 128+count*storeRowSize)
		}
	}
	if p == nil || p.force || p.marker == "" {
		if err := temp.Close(); err != nil {
			return err
		}
		return buildSearchStore(ctx, path, entryDigest, stamp, cache)
	}
	incremental := p.readBase(ctx, root, temp, name)
	_ = temp.Close()
	reason := "no usable compatible base store"
	if incremental {
		p.stats.Mode = "incremental"
		err := buildSearchStore(ctx, path, entryDigest, stamp, cache)
		if err == nil {
			return nil
		}
		reason = "incremental publication failed: " + err.Error()
		if ctx.Err() != nil {
			return ctx.Err()
		}
	}
	// A failed clone or transaction can leave a partial database. Never
	// open that file as the destination of a full rebuild.
	p.stats = IndexStoreStats{Mode: "full", Reason: reason}
	p.next = p.next[:64]
	if err := root.Remove(name); err != nil && !os.IsNotExist(err) {
		return err
	}
	fresh, err := root.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0600)
	if err != nil {
		return err
	}
	if err := fresh.Close(); err != nil {
		return err
	}
	return buildSearchStore(ctx, path, entryDigest, stamp, cache)
}

func (p *storePublication) readBase(ctx context.Context, root *os.Root, dst *os.File, name string) bool {
	info, err := root.Lstat(p.marker)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) || info.Size() < 64+sha256.Size || info.Size() > maxStoreManifest {
		return false
	}
	f, err := root.Open(p.marker)
	if err != nil {
		return false
	}
	data := make([]byte, info.Size())
	_, err = io.ReadFull(f, data)
	f.Close()
	if err != nil {
		return false
	}
	key := string(data[:64])
	if !validSHA256Hex(key) {
		return false
	}
	srcName := key + ".sqlite"
	info, err = root.Lstat(srcName)
	if err != nil || !info.Mode().IsRegular() || pathMayRedirect(info) {
		return false
	}
	src, err := root.Open(srcName)
	if err != nil {
		return false
	}
	defer src.Close()
	if err = cloneStore(root, src, dst, name); err != nil {
		// Some filesystems do not implement block cloning.
		dst.Close()
		if root.Remove(name) != nil {
			if _, err = root.Lstat(name); !os.IsNotExist(err) {
				return false
			}
		}
		copyFile, err := root.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, 0600)
		if err != nil {
			return false
		}
		_, err = io.Copy(copyFile, src)
		if closeErr := copyFile.Close(); err != nil || closeErr != nil {
			return false
		}
	}
	payload := data[:len(data)-sha256.Size]
	if sum := p.checksum(ctx, root, name, payload); sum == nil || !bytes.Equal(sum, data[len(payload):]) {
		return false
	}
	p.old = payload[64:]
	return len(p.old) > 0
}

func (p *storePublication) checksum(ctx context.Context, root *os.Root, name string, data []byte) []byte {
	f, err := root.Open(name)
	if err != nil {
		return nil
	}
	defer f.Close()
	h := sha256.New()
	h.Write([]byte(p.marker))
	h.Write(binary.LittleEndian.AppendUint64(nil, uint64(len(data))))
	h.Write(data)
	// Bind each fixed-size chunk in order. Verify the entire private
	// copy before handing it to SQLite, without serially hashing 100+ MB.
	info, err := f.Stat()
	if err != nil {
		return nil
	}
	const chunk = 4 << 20
	err = runIndexedPipeline(ctx, int((info.Size()+chunk-1)/chunk), min(6, runtime.GOMAXPROCS(0)), func(_ context.Context, i int) []byte {
		digest := sha256.New()
		start := int64(i) * chunk
		size := min(chunk, info.Size()-start)
		// Reading a new copy-on-write clone in 32 KiB increments can
		// dominate publication. Request 512 KiB at a time per worker.
		buf := make([]byte, min(size, 512<<10))
		if n, err := io.CopyBuffer(digest, io.NewSectionReader(f, start, size), buf); err != nil || n != size {
			return nil
		}
		return digest.Sum(nil)
	}, func(_ int, sum []byte) error {
		if sum == nil {
			return io.ErrUnexpectedEOF
		}
		_, err := h.Write(sum)
		return err
	})
	if err != nil {
		return nil
	}
	return h.Sum(nil)
}

func (p *storePublication) stage(ctx context.Context, root *os.Root, store cacheEntry, temp string) string {
	if p == nil || p.marker == "" {
		return ""
	}
	key := strings.TrimSuffix(filepath.Base(store.relative), ".sqlite")
	data := p.next
	copy(data, key)
	sum := p.checksum(ctx, root, temp, data)
	if sum == nil {
		return ""
	}
	f, name, err := createRootTemp(root, "store")
	if err != nil {
		return ""
	}
	_, err = f.Write(append(data, sum...))
	if closeErr := f.Close(); err != nil || closeErr != nil {
		_ = root.Remove(name)
		return ""
	}
	return name
}

// Rows are keyed by all bound values, including private parser metadata
// and resolution evidence. Sparse rowids preserve snapshot order when a
// record is inserted in the middle. Stage new rows until deleted keys have
// been retired, so a changed symbol can retain its primary key.
type storeRows struct {
	pub             *storePublication
	tx              *sql.Tx
	name, columns   string
	stmt            *sql.Stmt
	old             []byte
	positions       map[[sha256.Size]byte]int
	cursor          int
	pending, staged int
	last            int64
	start           int
	buf             []byte
}

func (p *storePublication) table(ctx context.Context, tx *sql.Tx, name, columns string) (*storeRows, error) {
	r := &storeRows{pub: p, tx: tx, name: name, columns: columns}
	target := name + "(rowid," + columns + ")"
	if p != nil && p.marker != "" {
		r.start = len(p.next)
		p.next = binary.LittleEndian.AppendUint64(p.next, 0)
	}
	if p != nil && p.stats.Mode == "incremental" {
		if len(p.old) < 8 {
			return nil, errors.New("missing store table manifest")
		}
		n := binary.LittleEndian.Uint64(p.old)
		p.old = p.old[8:]
		if n > uint64(len(p.old)/storeRowSize) {
			return nil, errors.New("invalid store table manifest")
		}
		r.old = p.old[:n*storeRowSize]
		p.old = p.old[n*storeRowSize:]

		target = "delta_" + name
		if _, err := tx.ExecContext(ctx, "CREATE TEMP TABLE "+target+" AS SELECT rowid AS pos,"+columns+" FROM "+name+" WHERE 0"); err != nil {
			return nil, err
		}
	}
	var err error
	r.stmt, err = tx.PrepareContext(ctx, "INSERT INTO "+target+" VALUES (?"+strings.Repeat(",?", 1+strings.Count(columns, ","))+")")
	return r, err
}

func (r *storeRows) digest(values []any) ([sha256.Size]byte, error) {
	b := r.buf[:0]
	for _, v := range values {
		switch x := v.(type) {
		case nil:
			b = append(b, 0)
		case string:
			b = binary.AppendUvarint(append(b, 2), uint64(len(x)))
			b = append(b, x...)
		case int:
			b = binary.AppendVarint(append(b, 1), int64(x))
		case uint32:
			b = binary.AppendUvarint(append(b, 3), uint64(x))
		case float64:
			b = binary.LittleEndian.AppendUint64(append(b, 4), math.Float64bits(x))
		default:
			return [sha256.Size]byte{}, errors.New("unsupported store column type")
		}
	}
	r.buf = b
	return sha256.Sum256(b), nil
}

// The sorted row streams usually agree. Only index the remaining
// suffix when a deletion exceeds the small lookahead window.
func (r *storeRows) match(hash [sha256.Size]byte) int {
	for i := r.cursor; i < min(len(r.old), r.cursor+8*storeRowSize); i += storeRowSize {
		if [sha256.Size]byte(r.old[i+8:]) == hash {
			return i
		}
	}
	if r.positions == nil {
		r.positions = make(map[[sha256.Size]byte]int, (len(r.old)-r.cursor)/storeRowSize)
		for i := len(r.old) - storeRowSize; i >= r.cursor; i -= storeRowSize {
			r.positions[[sha256.Size]byte(r.old[i+8:])] = i
		}
	}
	if i, ok := r.positions[hash]; ok && i >= r.cursor {
		return i
	}
	return -1
}

func (r *storeRows) put(ctx context.Context, values ...any) error {
	var hash [sha256.Size]byte
	if r.pub != nil && r.pub.marker != "" {
		var err error
		if hash, err = r.digest(values); err != nil {
			return err
		}
	}
	return r.write(ctx, hash, values)
}

var errStoreRowIDOverflow = errors.New("store rowid space exhausted")

func (r *storeRows) write(ctx context.Context, hash [sha256.Size]byte, values []any) error {
	p := r.pub
	var id int64
	keep := false
	if r.old == nil {
		if r.last > math.MaxInt64-storeRowGap {
			return errStoreRowIDOverflow
		}
		r.last += storeRowGap
		id = r.last
	} else {
		if i := r.match(hash); i >= 0 {
			next := int64(binary.LittleEndian.Uint64(r.old[i:]))
			if next > r.last && next-r.last > int64(r.pending) {
				if err := r.placePending(ctx, next); err != nil {
					return err
				}
				r.last, id, keep = next, next, true
				r.cursor = i + storeRowSize
				binary.LittleEndian.PutUint64(r.old[i:], 0)
			}
		}
		if !keep {
			r.pending++
			r.staged++
			id = -int64(r.pending)
		}
	}
	if p != nil {
		if p.marker != "" {
			p.next = binary.LittleEndian.AppendUint64(p.next, uint64(id))
			p.next = append(p.next, hash[:]...)
		}
		if keep {
			p.stats.Kept++
			return nil
		}
		p.stats.Written++
	}
	_, err := r.stmt.ExecContext(ctx, append([]any{id}, values...)...)
	return err
}

// A changed row's old position will disappear. Wait for the next retained
// neighbor before distributing a run of replacements between the two kept
// positions. Negative placeholders encode one-based ordinals within the run.
func (r *storeRows) placePending(ctx context.Context, right int64) error {
	if r.pending == 0 {
		return nil
	}
	left, step := r.last, int64(storeRowGap)
	if right != 0 {
		slots := int64(r.pending) + 1
		step = min(step, (right-left)/slots)
		if left == 0 {
			// Allocate from the right for repeated prepends.
			step = min(step, 1<<24)
			left = right - slots*step
		}
	}
	// Check the full run before either SQLite or Go performs the
	// multiplication. A full rebuild restores the initial spacing.
	if int64(r.pending) > (math.MaxInt64-left)/step {
		return errStoreRowIDOverflow
	}
	if _, err := r.tx.ExecContext(ctx, "UPDATE temp.delta_"+r.name+" SET pos=? - pos*? WHERE rowid>?", left, step, r.staged-r.pending); err != nil {
		return err
	}
	data := r.pub.next
	for i := len(data) - r.pending*storeRowSize; i < len(data); i += storeRowSize {
		left += step
		binary.LittleEndian.PutUint64(data[i:], uint64(left))
	}
	r.pending = 0
	return nil
}

func (r *storeRows) finish(ctx context.Context) error {
	if err := r.stmt.Close(); err != nil {
		return err
	}
	p := r.pub
	if p != nil && p.marker != "" {
		binary.LittleEndian.PutUint64(p.next[r.start:], uint64((len(p.next)-r.start-8)/storeRowSize))
	}
	if r.old == nil {
		return nil
	}
	if err := r.placePending(ctx, 0); err != nil {
		return err
	}
	for i := 0; i < len(r.old); i += storeRowSize {
		id := int64(binary.LittleEndian.Uint64(r.old[i:]))
		if id != 0 {
			if _, err := r.tx.ExecContext(ctx, "DELETE FROM "+r.name+" WHERE rowid=?", id); err != nil {
				return err
			}
			p.stats.Deleted++
		}
	}
	if _, err := r.tx.ExecContext(ctx, "INSERT INTO "+r.name+"(rowid,"+r.columns+") SELECT * FROM delta_"+r.name); err != nil {
		return err
	}
	if _, err := r.tx.ExecContext(ctx, "DROP TABLE temp.delta_"+r.name); err != nil {
		return err
	}
	if r.name == "relations" {
		return r.relationOffsets(ctx)
	}
	return nil
}

// The published relation ID is its dense rank, irrespective of physical
// gaps. Track only changes in (rank - rowid/gap). Unlike a window function,
// this lets SQLite use the endpoint indexes for filtered view queries.
func (r *storeRows) relationOffsets(ctx context.Context) error {
	rows, err := r.tx.QueryContext(ctx, "SELECT boundary, adjustment FROM relation_offsets")
	if err != nil {
		return err
	}
	defer rows.Close()
	old := map[int64]int64{}
	for rows.Next() {
		var boundary, adjustment int64
		if err := rows.Scan(&boundary, &adjustment); err != nil {
			return err
		}
		old[boundary] = adjustment
	}
	if err := rows.Err(); err != nil {
		return err
	}
	var rank, prior int64
	for data := r.pub.next[r.start+8:]; len(data) > 0; data = data[storeRowSize:] {
		rank++
		id := int64(binary.LittleEndian.Uint64(data))
		adjustment := rank - id/storeRowGap
		if adjustment == prior {
			continue
		}
		prior = adjustment
		if v, ok := old[id]; !ok || v != adjustment {
			if _, err := r.tx.ExecContext(ctx, "INSERT OR REPLACE INTO relation_offsets VALUES (?,?)", id, adjustment); err != nil {
				return err
			}
		}
		delete(old, id)
	}
	for boundary := range old {
		if _, err := r.tx.ExecContext(ctx, "DELETE FROM relation_offsets WHERE boundary=?", boundary); err != nil {
			return err
		}
	}
	return nil
}

// Prepare bound columns and row signatures in bounded batches. SQLite
// remains single-writer and sees exactly the same order as the full path.
func writeStoreStream[T any](ctx context.Context, rows *storeRows, records []T, stream func(context.Context, func(*T) error) error, values func(*T) ([]any, error), count func(*T)) error {
	const batchSize = 256
	if rows.pub == nil || rows.pub.marker == "" || len(records) < batchSize {
		return stream(ctx, func(record *T) error {
			if count != nil {
				count(record)
			}
			data, err := values(record)
			if err != nil {
				return err
			}
			return rows.put(ctx, data...)
		})
	}
	type item struct {
		values []any
		hash   [sha256.Size]byte
	}
	type batch struct {
		items []item
		err   error
	}
	return runIndexedPipeline(ctx, (len(records)+batchSize-1)/batchSize, min(6, runtime.GOMAXPROCS(0)), func(_ context.Context, index int) batch {
		var encoder storeRows
		start := index * batchSize
		work := records[start:min(start+batchSize, len(records))]
		items := make([]item, len(work))
		for j := range work {
			data, err := values(&work[j])
			if err != nil {
				return batch{err: err}
			}
			hash, err := encoder.digest(data)
			if err != nil {
				return batch{err: err}
			}
			items[j] = item{data, hash}
		}
		return batch{items: items}
	}, func(index int, b batch) error {
		if b.err != nil {
			return b.err
		}
		for j, it := range b.items {
			if count != nil {
				count(&records[index*batchSize+j])
			}
			if err := rows.write(ctx, it.hash, it.values); err != nil {
				return err
			}
		}
		return nil
	})
}
