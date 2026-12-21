package sem

import (
	"bufio"
	"bytes"
	"fmt"
	"io"
	"reflect"
	"strings"
)

// encodePersistedCacheValue keeps the ordinary cache codec for all fields
// except the two disk-backed slices. Both the streaming and legacy JSON
// codecs write exactly one trailing newline after each value.
func encodePersistedCacheValue(w io.Writer, value any) error {
	cache, ok := value.(cachedSearchSnapshot)
	if !ok || !cache.indexSpool.active() {
		return encodeCacheValue(w, value)
	}
	out := bufio.NewWriterSize(w, 1<<16)
	if err := cache.indexSpool.writeObject(out, reflect.ValueOf(cache)); err != nil {
		return err
	}
	if err := out.WriteByte('\n'); err != nil {
		return err
	}
	return out.Flush()
}

// Only walk the two flat envelope structs, preserving field declaration
// order and omitempty without maintaining a second copy of the cache schema.
func (s *indexSpool) writeObject(w *bufio.Writer, v reflect.Value) error {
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
		if err := s.ctx.Err(); err != nil {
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
			err = s.writeObject(w, value)
		case "Symbols":
			err = s.writeArray(w, s.symbols, s.symbolRows)
		case "Relations":
			err = s.writeArray(w, s.refs.n, func(visit func([]byte) error) error { return s.relations(s.ctx, visit) })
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
