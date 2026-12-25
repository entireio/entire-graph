package sem

import (
	"bufio"
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"strconv"
)

// The index companion uses a short form for the common relation with at
// most one piece of evidence. Other frames remain ordinary NDJSON. Read
// exactly one row before handing it to the same validation and reducer.
type indexDecoder struct{ r *bufio.Reader }

func (d *indexDecoder) Decode(value any) error {
	line, err := d.r.ReadSlice('\n')
	if err == bufio.ErrBufferFull {
		prefix := bytes.Clone(line)
		rest, e := d.r.ReadBytes('\n')
		line, err = append(prefix, rest...), e
	}
	if err != nil {
		if err == io.EOF && len(line) > 0 {
			return io.ErrUnexpectedEOF
		}
		return err
	}
	if line[0] != 0 {
		return json.Unmarshal(line, value)
	}
	r, ok := value.(*providerRelation)
	if !ok {
		return errors.New("unexpected compact relation")
	}
	return r.decodeCompact(line[1 : len(line)-1])
}

func (r *providerRelation) decodeCompact(data []byte) error {
	invalid := errors.New("invalid compact relation")
	var fields [14]string
	n := 0
	for field := range bytes.SplitSeq(data, []byte{0}) {
		if n == len(fields) {
			return invalid
		}
		fields[n] = string(field)
		n++
	}
	if n != 9 && n != 14 {
		return invalid
	}
	flow, err := strconv.Atoi(fields[0])
	if err != nil || flow < 0 {
		return invalid
	}
	confidence, err := strconv.ParseFloat(fields[4], 64)
	if err != nil || !(confidence >= 0 && confidence <= 1) {
		return invalid
	}
	r.RecordType = "relation"
	if flow > 0 {
		r.RecordType = "flow"
		r.FlowFile = flow
	}
	r.FromID, r.ToID, r.Type, r.Confidence = fields[1], fields[2], fields[3], confidence
	r.Reason, r.RelationScope, r.Resolution, r.TargetKind = fields[5], fields[6], fields[7], fields[8]
	r.WarningCodes = []string{}
	if n == 14 {
		start, e1 := strconv.Atoi(fields[11])
		end, e2 := strconv.Atoi(fields[12])
		if e1 != nil || e2 != nil || start < 0 || end < 0 {
			return invalid
		}
		r.Evidence = []Evidence{{Kind: fields[9], FilePath: fields[10], StartLine: start, EndLine: end, Detail: fields[13]}}
	}
	return nil
}
