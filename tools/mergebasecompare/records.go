package main

import (
	"bufio"
	"bytes"
	"encoding/json"
	"fmt"
	"sort"
	"strconv"
	"strings"
	"unicode"
)

// record is one file, external, symbol or relation record of a snapshot,
// reduced to the key that names it and the canonical JSON of all its fields.
//
// The stream header and the closing summary are not compared: the header
// carries the identity revision and other build metadata that are not
// output of the fixture, and the summary only totals the records compared
// here. The identity revision is also removed from every record that might
// carry it, so a revision bump alone never reads as removed records.
type record struct {
	Kind     string // file, external, symbol, relation, or error (a refused build)
	Key      string // the record as the summary prints it, without the kind
	Language string // grouping language
	Type     string // relation type, or the kind for other records
	Value    string // canonical JSON of every field
}

// identityFields are dropped from every record before comparison.
var identityFields = []string{"identity_revision", "identity_revisions", "language_revisions", "core_revision"}

// parseRecords reads a native NDJSON snapshot stream.
func parseRecords(data []byte) ([]record, error) {
	var (
		raw     []map[string]any
		repoKey string
		sawHead bool
	)
	sc := bufio.NewScanner(bytes.NewReader(data))
	sc.Buffer(make([]byte, 1<<20), 1<<30)
	for sc.Scan() {
		line := bytes.TrimSpace(sc.Bytes())
		if len(line) == 0 {
			continue
		}
		dec := json.NewDecoder(bytes.NewReader(line))
		dec.UseNumber()
		var m map[string]any
		if err := dec.Decode(&m); err != nil {
			return nil, fmt.Errorf("snapshot line is not JSON: %v", err)
		}
		rt, _ := m["record_type"].(string)
		if rt == "" && !sawHead {
			// The header has no record type.
			sawHead = true
			repoKey, _ = m["repo_key"].(string)
			continue
		}
		raw = append(raw, m)
	}
	if err := sc.Err(); err != nil {
		return nil, err
	}
	if !sawHead {
		return nil, fmt.Errorf("snapshot stream has no header")
	}
	strip := func(v any) string {
		s, _ := v.(string)
		if repoKey != "" {
			s = strings.TrimPrefix(s, repoKey+":")
		}
		return s
	}
	languages := map[string]string{}
	for _, m := range raw {
		switch m["record_type"] {
		case "file", "symbol":
			if l, _ := m["language"].(string); l != "" {
				languages[strip(m["id"])] = l
			}
		}
	}
	var out []record
	for _, m := range raw {
		rt, _ := m["record_type"].(string)
		var r record
		switch rt {
		case "file":
			r = record{Kind: rt, Key: quoteToken(str(m["path"])), Language: orDash(str(m["language"])), Type: rt}
		case "external":
			r = record{Kind: rt, Key: quoteToken(strip(m["id"])), Language: "-", Type: rt}
		case "symbol":
			r = record{Kind: rt, Key: quoteToken(strip(m["id"])), Language: orDash(str(m["language"])), Type: rt}
		case "relation":
			from, to := strip(m["from_id"]), strip(m["to_id"])
			lang := languages[from]
			if lang == "" {
				lang = languages[to]
			}
			typ := str(m["type"])
			r = record{Kind: rt, Key: quoteToken(typ) + " " + quoteToken(from) + " -> " + quoteToken(to),
				Language: orDash(lang), Type: typ}
		default:
			// summary and any record type a later schema adds: not compared.
			continue
		}
		for _, f := range identityFields {
			delete(m, f)
		}
		value, err := json.Marshal(m)
		if err != nil {
			return nil, err
		}
		r.Value = string(value)
		out = append(out, r)
	}
	return out, nil
}

func str(v any) string { s, _ := v.(string); return s }

func orDash(s string) string {
	if s == "" {
		return "-"
	}
	return s
}

// quoteToken leaves a token bare when it is one plain word, and Go-quotes it
// otherwise, so a printed record is one line that splits back into tokens.
func quoteToken(s string) string {
	if s == "" {
		return `""`
	}
	for _, r := range s {
		if unicode.IsSpace(r) || r == '"' || r == '#' || r == '\\' || !unicode.IsPrint(r) {
			return strconv.Quote(s)
		}
	}
	return s
}

// change is one difference between the merge base and the head for one
// fixture and profile.
type change struct {
	Fixture  string `json:"fixture"`
	Profile  string `json:"profile"`
	Change   string `json:"change"` // added, removed, changed
	Kind     string `json:"kind"`
	Language string `json:"language"`
	Type     string `json:"type"`
	Record   string `json:"record"` // kind and key, as printed
	// Count is how many records under this key were added or removed when
	// a key holds several records (relations of one type between the same
	// two endpoints that differ in another field).
	Count int `json:"count,omitempty"`
	// Fields lists the top-level fields that differ, for a changed record.
	Fields []string `json:"fields,omitempty"`
}

// blocking reports whether a removal fails the check: a symbol or relation
// the merge base records and the head does not.
func (c change) blocking() bool {
	return c.Change == "removed" && (c.Kind == "symbol" || c.Kind == "relation")
}

// diffRecords compares the records of one fixture and profile by key. A key
// only the merge base has is removed, one only the head has is added, and a
// key both have with different records is changed. Where one key holds
// several records, records the merge base has beyond the head's count are
// removed and the head's extra ones added.
func diffRecords(fixture, profile string, base, head []record) []change {
	type group struct {
		first  record
		values []string
	}
	index := func(recs []record) map[string]*group {
		m := map[string]*group{}
		for _, r := range recs {
			k := r.Kind + " " + r.Key
			g := m[k]
			if g == nil {
				g = &group{first: r}
				m[k] = g
			}
			g.values = append(g.values, r.Value)
		}
		for _, g := range m {
			sort.Strings(g.values)
		}
		return m
	}
	b, h := index(base), index(head)
	var out []change
	mk := func(r record, what string) change {
		return change{Fixture: fixture, Profile: profile, Change: what, Kind: r.Kind, Language: r.Language,
			Type: r.Type, Record: r.Kind + " " + r.Key}
	}
	for k, bg := range b {
		hg := h[k]
		if hg == nil {
			c := mk(bg.first, "removed")
			if len(bg.values) > 1 {
				c.Count = len(bg.values)
			}
			out = append(out, c)
			continue
		}
		if equalStrings(bg.values, hg.values) {
			continue
		}
		onlyBase, onlyHead := multisetDiff(bg.values, hg.values)
		switch {
		case len(onlyHead) == 0:
			c := mk(bg.first, "removed")
			c.Count = len(onlyBase)
			out = append(out, c)
		case len(onlyBase) == 0:
			c := mk(hg.first, "added")
			c.Count = len(onlyHead)
			out = append(out, c)
		default:
			c := mk(hg.first, "changed")
			c.Fields = differingFields(onlyBase[0], onlyHead[0])
			out = append(out, c)
			if extra := len(onlyBase) - len(onlyHead); extra > 0 {
				r := mk(bg.first, "removed")
				r.Count = extra
				out = append(out, r)
			}
		}
	}
	for k, hg := range h {
		if b[k] == nil {
			c := mk(hg.first, "added")
			if len(hg.values) > 1 {
				c.Count = len(hg.values)
			}
			out = append(out, c)
		}
	}
	sortChanges(out)
	return out
}

func equalStrings(a, b []string) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i] != b[i] {
			return false
		}
	}
	return true
}

// multisetDiff returns the values only a has and only b has; both sorted.
func multisetDiff(a, b []string) (onlyA, onlyB []string) {
	i, j := 0, 0
	for i < len(a) && j < len(b) {
		switch {
		case a[i] == b[j]:
			i++
			j++
		case a[i] < b[j]:
			onlyA = append(onlyA, a[i])
			i++
		default:
			onlyB = append(onlyB, b[j])
			j++
		}
	}
	return append(onlyA, a[i:]...), append(onlyB, b[j:]...)
}

func differingFields(a, b string) []string {
	var ma, mb map[string]json.RawMessage
	if json.Unmarshal([]byte(a), &ma) != nil || json.Unmarshal([]byte(b), &mb) != nil {
		return nil
	}
	seen := map[string]bool{}
	var out []string
	for k, v := range ma {
		seen[k] = true
		if w, ok := mb[k]; !ok || string(w) != string(v) {
			out = append(out, k)
		}
	}
	for k := range mb {
		if !seen[k] {
			out = append(out, k)
		}
	}
	sort.Strings(out)
	return out
}

var changeOrder = map[string]int{"removed": 0, "changed": 1, "added": 2}

var profileOrder = map[string]int{"syntax-only": 0, "fast": 1, "full": 2}

func sortChanges(cs []change) {
	sort.Slice(cs, func(i, j int) bool {
		a, b := cs[i], cs[j]
		if a.Change != b.Change {
			return changeOrder[a.Change] < changeOrder[b.Change]
		}
		if a.Fixture != b.Fixture {
			return a.Fixture < b.Fixture
		}
		if a.Record != b.Record {
			return a.Record < b.Record
		}
		return profileOrder[a.Profile] < profileOrder[b.Profile]
	})
}
