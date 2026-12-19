package main

import (
	"bytes"
	"encoding/binary"
	"io"
	"strings"
	"testing"
)

func record(tag byte, fields ...string) string {
	b := []byte{tag}
	for _, s := range fields {
		b = binary.LittleEndian.AppendUint32(b, uint32(len(s)))
		b = append(b, s...)
	}
	return string(b)
}

func check(t *testing.T, input, want string, args ...string) {
	t.Helper()
	var got bytes.Buffer
	if err := run(args, strings.NewReader(input), &got); err != nil {
		t.Fatal(err)
	}
	if got.String() != want {
		t.Errorf("%v: got %q, want %q", args, got.String(), want)
	}
}

func TestGraph(t *testing.T) {
	// Forward references, parallel edges, a self-loop, overlapping starts,
	// and a third-hop neighbor which should not appear in the traversal.
	ba, ac, da := record(2, "b", "a", "A"), record(2, "a", "c", "B"), record(2, "d", "a", "A")
	ce, ef := record(2, "c", "e", "B"), record(2, "e", "f", "A")
	aa, xy := record(2, "a", "a", "C"), record(2, "x", "y", "B")
	a, x, b := record(1, "a", "é"), record(1, "x", "é"), record(1, "b", "")
	input := "EGR1" + ba + ac + da + ce + ef + ac + aa + a + x + b + a + xy + "\x00"
	check(t, input, "8 4 8\n")
	check(t, input, "EGR1"+b+a+x+a+ba+ac+ac+aa+ce+da+ef+xy+"\x00", "dump")
	check(t, input, "0\ta\n0\tx\n1\tc\n1\tb\n1\td\n1\ty\n2\te\n", "neighbors", "é")
	check(t, input, "0\tb\n1\ta\n2\tc\n2\td\n", "neighbors", "")
	const hit = "2 4 1 2e4a943d03dec070\n"
	check(t, input, hit+"0 0 0 cbf29ce484222325\n"+hit, "query", "é", "missing", "é")
}

func TestNeighborEscaping(t *testing.T) {
	input := "EGR1" + record(1, " ~%\t\n\x1b\x7fé", "name") + "\x00"
	check(t, input, "0\t ~%25%09%0A%1B%7F%C3%A9\n", "neighbors", "name")
	check(t, input, input, "dump")
}

func TestEmptyGraph(t *testing.T) {
	const input = "EGR1\x00"
	check(t, input, "0 0 0\n")
	check(t, input, input, "dump")
	check(t, input, "", "neighbors", "missing")
}

func TestMalformed(t *testing.T) {
	input := "EGR1" + record(1, "a", "b") + record(2, "a", "b", "C") + "\x00"
	for i := 0; i < len(input); i++ {
		if err := run(nil, strings.NewReader(input[:i]), io.Discard); err == nil {
			t.Fatalf("accepted truncation at byte %d", i)
		}
	}
	for _, s := range []string{
		"EGR2\x00", input + "!", "EGR1\x03\x00",
		"EGR1\x01\x01\x00\x00\x01", // 16 MiB + 1
		"EGR1" + record(1, "", "name") + "\x00",
		"EGR1" + record(1, "id", "\xff") + "\x00",
		"EGR1" + record(2, "id", "id", "") + "\x00",
	} {
		if err := run(nil, strings.NewReader(s), io.Discard); err == nil {
			t.Errorf("accepted %q", s)
		}
	}
}
