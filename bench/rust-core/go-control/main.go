// Command go-control provides a compact Go baseline for the Rust graph spike.
package main

import (
	"bufio"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"maps"
	"math"
	"os"
	"runtime"
	"slices"
	"unicode/utf8"
)

const magic = "EGR1"

type table struct {
	ids  map[string]uint32
	text []string
}

// The scratch buffer lives for one field, so copy only interned strings.
type decoder struct {
	*bufio.Reader
	buf  []byte
	size [4]byte
}

func (d *decoder) field(allowEmpty bool) ([]byte, error) {
	if _, err := io.ReadFull(d, d.size[:]); err != nil {
		return nil, err
	}
	n := binary.LittleEndian.Uint32(d.size[:])
	if n > 16<<20 || n == 0 && !allowEmpty {
		return nil, fmt.Errorf("invalid field length %d", n)
	}
	if cap(d.buf) < int(n) {
		d.buf = make([]byte, n)
	}
	p := d.buf[:n]
	if _, err := io.ReadFull(d, p); err != nil {
		return nil, err
	}
	if !utf8.Valid(p) {
		return nil, errors.New("invalid UTF-8 field")
	}
	return p, nil
}

func (d *decoder) intern(t *table) (uint32, error) {
	p, err := d.field(false)
	if err != nil {
		return 0, err
	}
	if id, ok := t.ids[string(p)]; ok {
		return id, nil
	}
	if uint64(len(t.text)) >= math.MaxUint32 {
		return 0, errors.New("too many distinct IDs")
	}
	id := uint32(len(t.text))
	s := string(p)
	t.text = append(t.text, s)
	t.ids[s] = id
	return id, nil
}

type edge struct{ from, to, kind uint32 }
type arc struct{ to, kind uint32 }

type graph struct {
	nodes, kinds table
	names        map[string][]uint32
	symbols      int
	out, in      []uint32 // CSR boundaries for each node's outgoing and incoming arcs
	targets      []arc
	sources      []uint32
}

func (g *graph) index(edges []edge) {
	g.out = make([]uint32, len(g.nodes.text)+1)
	g.in = make([]uint32, len(g.out))
	for _, e := range edges {
		g.out[e.from+1]++
		g.in[e.to+1]++
	}
	// Slot v+1 starts as a write cursor for v. After filling in input order,
	// it is the exclusive end of v's range, so no extra cursors are needed.
	for _, offsets := range [][]uint32{g.out, g.in} {
		var start uint32
		for i, degree := range offsets {
			offsets[i], start = start, start+degree
		}
	}
	g.targets = make([]arc, len(edges))
	g.sources = make([]uint32, len(edges))
	for _, e := range edges {
		g.targets[g.out[e.from+1]] = arc{e.to, e.kind}
		g.out[e.from+1]++
		g.sources[g.in[e.to+1]] = e.from
		g.in[e.to+1]++
	}
}

func load(r io.Reader) (*graph, error) {
	d := decoder{Reader: bufio.NewReaderSize(r, 64<<10)}
	if _, err := io.ReadFull(&d, d.size[:]); err != nil || string(d.size[:]) != magic {
		return nil, errors.New("invalid EGR1 header")
	}
	g := &graph{names: make(map[string][]uint32)}
	g.nodes.ids = make(map[string]uint32)
	g.kinds.ids = make(map[string]uint32)
	var edges []edge
	for {
		tag, err := d.ReadByte()
		if err != nil {
			return nil, fmt.Errorf("missing end tag: %w", err)
		}
		if tag == 0 {
			if _, err := d.ReadByte(); err != io.EOF {
				return nil, errors.New("expected EOF after end tag")
			}
			g.index(edges)
			return g, nil
		}
		if tag != 1 && tag != 2 {
			return nil, fmt.Errorf("unknown record tag %d", tag)
		}
		from, err := d.intern(&g.nodes)
		if err != nil {
			return nil, err
		}
		if tag == 1 {
			// A Markdown section symbol may have an empty name.
			field, err := d.field(true)
			if err != nil {
				return nil, err
			}
			name := string(field)
			g.names[name] = append(g.names[name], from)
			g.symbols++
			continue
		}
		to, err := d.intern(&g.nodes)
		if err != nil {
			return nil, err
		}
		kind, err := d.intern(&g.kinds)
		if err != nil {
			return nil, err
		}
		if uint64(len(edges)) >= math.MaxUint32 {
			return nil, errors.New("too many edges")
		}
		edges = append(edges, edge{from, to, kind})
	}
}

func (g *graph) dump(w *bufio.Writer) {
	// bufio.Writer remembers the first write error through Flush.
	field := func(s string) {
		var size [4]byte
		binary.LittleEndian.PutUint32(size[:], uint32(len(s)))
		w.Write(size[:])
		w.WriteString(s)
	}
	w.WriteString(magic)
	for _, name := range slices.Sorted(maps.Keys(g.names)) {
		for _, v := range g.names[name] {
			w.WriteByte(1)
			field(g.nodes.text[v])
			field(name)
		}
	}
	for i, from := range g.nodes.text {
		for _, a := range g.targets[g.out[i]:g.out[i+1]] {
			w.WriteByte(2)
			field(from)
			field(g.nodes.text[a.to])
			field(g.kinds.text[a.kind])
		}
	}
	w.WriteByte(0)
}

type traversal struct {
	seen  []bool
	queue []uint32
}

func (t *traversal) visit(id uint32) {
	if !t.seen[id] {
		t.seen[id] = true
		t.queue = append(t.queue, id)
	}
}

// walk returns cumulative queue boundaries for the three BFS layers.
func (t *traversal) walk(g *graph, name string) [3]int {
	for _, id := range t.queue {
		t.seen[id] = false
	}
	t.queue = t.queue[:0]
	for _, id := range g.names[name] {
		t.visit(id)
	}
	ends := [3]int{len(t.queue)}
	start := 0
	for depth := 0; depth < 2; depth++ {
		for _, id := range t.queue[start:ends[depth]] {
			for _, a := range g.targets[g.out[id]:g.out[id+1]] {
				t.visit(a.to)
			}
			for _, from := range g.sources[g.in[id]:g.in[id+1]] {
				t.visit(from)
			}
		}
		start = ends[depth]
		ends[depth+1] = len(t.queue)
	}
	return ends
}

func fingerprint(ids []uint32) uint64 {
	var hash uint64 = 14695981039346656037
	for _, id := range ids {
		for range 4 {
			hash = (hash ^ uint64(byte(id))) * 1099511628211
			id >>= 8
		}
	}
	return hash
}

func writeNeighbor(w *bufio.Writer, depth int, id string) {
	const hex = "0123456789ABCDEF"
	fmt.Fprintf(w, "%d\t", depth)
	for i := 0; i < len(id); i++ {
		b := id[i]
		if b >= 0x20 && b <= 0x7e && b != '%' {
			w.WriteByte(b)
		} else {
			w.WriteByte('%')
			w.WriteByte(hex[b>>4])
			w.WriteByte(hex[b&15])
		}
	}
	w.WriteByte('\n')
}

func run(args []string, r io.Reader, out io.Writer) error {
	var source []string
	if len(args) >= 3 && args[0] == "--source" {
		source, args = args[1:3], args[3:]
	}
	switch {
	case len(args) == 0, len(args) == 1 && args[0] == "dump",
		len(args) == 2 && args[0] == "neighbors", len(args) >= 2 && args[0] == "query":
	default:
		return errors.New("usage: go-control [dump | query NAME... | neighbors NAME]")
	}
	var g *graph
	var err error
	if source == nil {
		g, err = load(r)
	} else {
		g, err = fromSource(source)
	}
	if err != nil {
		return err
	}
	w := bufio.NewWriterSize(out, 64<<10)
	switch {
	case len(args) == 0:
		fmt.Fprintln(w, len(g.nodes.text), g.symbols, len(g.targets))
	case args[0] == "dump":
		g.dump(w)
	default:
		t := traversal{seen: make([]bool, len(g.nodes.text))}
		for _, name := range args[1:] {
			end := t.walk(g, name)
			if args[0] == "query" {
				fmt.Fprintf(w, "%d %d %d %016x\n", end[0], end[1]-end[0], end[2]-end[1], fingerprint(t.queue))
				continue
			}
			start := 0
			for depth, stop := range end {
				for _, id := range t.queue[start:stop] {
					writeNeighbor(w, depth, g.nodes.text[id])
				}
				start = stop
			}
		}
	}
	runtime.KeepAlive(g)
	return w.Flush()
}

func main() {
	if err := run(os.Args[1:], os.Stdin, os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
