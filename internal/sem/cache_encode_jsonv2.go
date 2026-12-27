//go:build goexperiment.jsonv2

package sem

import (
	"encoding/json"
	"encoding/json/jsontext"
	jsonv2 "encoding/json/v2"
	"errors"
	"io"
)

// encodeCacheValue writes value as json.NewEncoder(w) with SetEscapeHTML(false) would: the v1
// encoding followed by one newline. It streams instead of buffering.
//
// json.Encoder.Encode marshals the whole value into one buffer before its single Write, so
// persisting a snapshot used to hold the snapshot AND its complete uncompressed encoding at once.
// On large repositories that encoding is gigabytes. MarshalWrite with the same v1 options flushes
// to w as the buffer fills, so peak memory is the snapshot plus a bounded buffer. The bytes are
// identical; TestEncodeCacheValueMatchesV1Encoder pins that.
// cacheEncodeStreams reports whether encodeCacheValue streams (true on jsonv2 toolchains).
const cacheEncodeStreams = true

// Stream the same representation as MarshalJSON directly into the encoder.
// MarshalJSON uses the v1 HTML escaping defaults even in a non-escaping envelope.
var cacheRelations = jsonv2.MarshalToFunc(func(e *jsontext.Encoder, r RelationRecord) error {
	return jsonv2.MarshalEncode(e, r.withProvenance(), json.DefaultOptionsV1())
})

func encodeCacheValue(w io.Writer, value any) error {
	if err := jsonv2.MarshalWrite(w, value, json.DefaultOptionsV1(), jsontext.EscapeForHTML(false), jsonv2.WithMarshalers(cacheRelations)); err != nil {
		return err
	}
	_, err := w.Write([]byte{'\n'})
	return err
}

// decodeCacheValue reads one JSON value as json.NewDecoder(r).Decode followed
// by a trailing-data check would: extraneous data after the value is an error,
// and the trailing newline encodeCacheValue writes is whitespace, which is
// allowed. UnmarshalRead decodes incrementally from the reader instead of
// buffering the whole document the way the v1 decoder's internal scan does —
// on a large cached search snapshot the v1 decode was measured at 3.1s of an
// 8s warm query.
func decodeCacheValue(r io.Reader, value any) error {
	return jsonv2.UnmarshalRead(r, value, json.DefaultOptionsV1())
}

// Use the same envelope decoder and trailing-data checks. Override only the
// two large slices so the decoder never retains their backing arrays.
func decodeIndexProjection(r io.Reader, cache *cachedSearchSnapshot, p *indexProjection) error {
	s := p.spool
	symbols := indexArrayDecoder(p, func(symbol SymbolRecord) error {
		p.counts.Add(symbol.Kind, symbol.FilePath)
		if s != nil {
			if s.refs.n != 0 {
				return errors.New("symbols after relations in index replay")
			}
			if err := s.writeRow(&symbol); err != nil {
				return err
			}
			s.symbolEnd = s.offset
			s.symbols++
		}
		return nil
	})
	relations := indexArrayDecoder(p, func(relation RelationRecord) error {
		p.recordRelation(relation.Type)
		if s != nil {
			offset := s.offset
			if err := s.writeRow(&relation); err != nil {
				return err
			}
			// Persisted rows are already ordered. No sort or ID index is needed.
			s.refs.append(indexRelation{offset: offset, length: int(s.offset - offset - 1), emptyEvidence: relation.Evidence != nil && len(relation.Evidence) == 0})
		}
		return nil
	})
	return jsonv2.UnmarshalRead(r, cache, json.DefaultOptionsV1(), jsonv2.WithUnmarshalers(jsonv2.JoinUnmarshalers(symbols, relations)))
}

func indexArrayDecoder[T any](p *indexProjection, visit func(T) error) *jsonv2.Unmarshalers {
	return jsonv2.UnmarshalFromFunc(func(d *jsontext.Decoder, _ *[]T) error {
		token, err := d.ReadToken()
		if err != nil || token.Kind() == 'n' {
			return err
		}
		if token.Kind() != '[' {
			return errors.New("expected index record array")
		}
		for d.PeekKind() != ']' {
			if err := p.ctx.Err(); err != nil {
				return err
			}
			var row T
			if err := jsonv2.UnmarshalDecode(d, &row, json.DefaultOptionsV1()); err != nil {
				return err
			}
			if err := visit(row); err != nil {
				return err
			}
		}
		_, err = d.ReadToken()
		return err
	})
}
