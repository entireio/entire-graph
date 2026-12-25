package sem

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"io"
	"reflect"
	"strings"
)

// encodePersistedCacheValue keeps the ordinary cache codec for all fields
// except the two large or disk-backed slices. Both the streaming and legacy JSON
// codecs write exactly one trailing newline after each value.
func encodePersistedCacheValue(w io.Writer, value any) error {
	cache, ok := value.(cachedSearchSnapshot)
	if !ok || (!cache.indexSpool.active() && (cache.encodeContext == nil || len(cache.Snapshot.Relations) < 4096)) {
		return encodeCacheValue(w, value)
	}
	out := bufio.NewWriterSize(w, 1<<16)
	ctx := cache.encodeContext
	if cache.indexSpool.active() {
		ctx = cache.indexSpool.ctx
	}
	if err := cache.indexSpool.writeObject(ctx, out, reflect.ValueOf(cache)); err != nil {
		return err
	}
	if err := out.WriteByte('\n'); err != nil {
		return err
	}
	return out.Flush()
}

// Only walk the two flat envelope structs, preserving field declaration
// order and omitempty without maintaining a second copy of the cache schema.
func (s *indexSpool) writeObject(ctx context.Context, w *bufio.Writer, v reflect.Value) error {
	if err := w.WriteByte('{'); err != nil {
		return err
	}
	first := true
	for i := 0; i < v.NumField(); i++ {
		field := v.Type().Field(i)
		name, options, _ := strings.Cut(field.Tag.Get("json"), ",")
		if !field.IsExported() || name == "-" {
			continue
		}
		if name == "" {
			name = field.Name
		}
		value := v.Field(i)
		if options == "omitempty" && (value.IsZero() || ((value.Kind() == reflect.Slice || value.Kind() == reflect.Map) && value.Len() == 0)) {
			continue
		}
		if err := ctx.Err(); err != nil {
			return err
		}
		if !first {
			if err := w.WriteByte(','); err != nil {
				return err
			}
		}
		first = false
		if _, err := fmt.Fprintf(w, "%q:", name); err != nil {
			return err
		}
		var err error
		switch field.Name {
		case "Snapshot":
			err = s.writeObject(ctx, w, value)
		case "Symbols":
			if s.active() {
				err = s.writeArray(w, s.symbols, s.symbolRows)
			} else {
				err = writeIndexSlice(ctx, w, value.Interface().([]SymbolRecord))
			}
		case "Relations":
			if s.active() {
				err = s.writeArray(w, s.refs.n, func(visit func([]byte) error) error { return s.relations(s.ctx, visit) })
			} else {
				err = writeIndexSlice(ctx, w, value.Interface().([]RelationRecord))
			}
		default:
			err = encodeCacheValue(indexFieldWriter{w}, value.Interface())
		}
		if err != nil {
			return err
		}
	}
	return w.WriteByte('}')
}

type indexFieldWriter struct{ io.Writer }

func (w indexFieldWriter) Write(p []byte) (int, error) {
	// Raw newlines cannot occur inside a compact JSON value.
	_, err := w.Writer.Write(bytes.TrimSuffix(p, []byte{'\n'}))
	return len(p), err
}

func (s *indexSpool) writeArray(w *bufio.Writer, count int, rows func(func([]byte) error) error) error {
	if count == 0 {
		_, err := w.WriteString("null")
		return err
	}
	if err := w.WriteByte('['); err != nil {
		return err
	}
	first := true
	if err := rows(func(data []byte) error {
		if !first {
			if err := w.WriteByte(','); err != nil {
				return err
			}
		}
		first = false
		_, err := w.Write(data)
		return err
	}); err != nil {
		return err
	}
	return w.WriteByte(']')
}

func (s *indexSpool) symbolRows(visit func([]byte) error) error {
	reader := bufio.NewReaderSize(io.NewSectionReader(s.file, 0, s.symbolEnd), 1<<20)
	for range s.symbols {
		if err := s.ctx.Err(); err != nil {
			return err
		}
		data, err := reader.ReadSlice('\n')
		if err == bufio.ErrBufferFull {
			s.row.Reset()
			for err == bufio.ErrBufferFull {
				s.row.Write(data)
				data, err = reader.ReadSlice('\n')
			}
			s.row.Write(data)
			data = s.row.Bytes()
		}
		if err != nil {
			return err
		}
		if err := visit(data[:len(data)-1]); err != nil {
			return err
		}
	}
	return nil
}

// Serialize bounded runs of already reduced rows. Only the ordered consumer
// writes to gzip, so worker scheduling cannot affect the cache digest.
func writeIndexSlice[T any](ctx context.Context, out *bufio.Writer, rows []T) error {
	const batch = 128
	if len(rows) <= batch {
		return encodeCacheValue(indexFieldWriter{out}, rows)
	}
	if err := out.WriteByte('['); err != nil {
		return err
	}
	type result struct {
		buf bytes.Buffer
		err error
	}
	err := runIndexedPipeline(ctx, (len(rows)+batch-1)/batch, min(4, defaultProviderWorkerCount()), func(_ context.Context, i int) result {
		var r result
		r.err = encodeCacheValue(&r.buf, rows[i*batch:min(len(rows), (i+1)*batch)])
		return r
	}, func(i int, r result) error {
		if r.err != nil {
			return r.err
		}
		if i > 0 {
			if err := out.WriteByte(','); err != nil {
				return err
			}
		}
		// encodeCacheValue writes an array and one trailing newline.
		data := r.buf.Bytes()
		_, err := out.Write(data[1 : len(data)-2])
		return err
	})
	if err != nil {
		return err
	}
	return out.WriteByte(']')
}
