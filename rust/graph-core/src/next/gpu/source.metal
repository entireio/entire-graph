#include <metal_stdlib>
using namespace metal;

// File{x=offset,y=length,z=language,w=first output slot}. Slot zero in
// each output range records the event count and fallback/keyword flags.
struct Row { uint at, kind, start, end, alias, limit; };
struct Header { atomic_uint count, flags; };
constant uint slow = 1;
constant uint script_import = 2;
constant uint script_component = 4;
constant uint script_options = 8;

inline bool word(uchar c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') ||
           (c >= '0' && c <= '9') || c == '_';
}
inline bool space(uchar c) {
    return c == ' ' || c == '\t' || c == '\r' || c == 11 || c == 12;
}
inline bool literal(device const uchar *s, uint i, uint n, constant const char *text) {
    for (uint j=0; text[j]; ++j)
        if (i+j >= n || s[i+j] != uchar(text[j])) return false;
    return true;
}

inline void flag(device Header *h, uint value) {
    atomic_fetch_or_explicit(&h->flags, value, memory_order_relaxed);
}

// Rust's matching and trimming accept Unicode whitespace. A non-ASCII
// token boundary or unbounded line sends the whole file to the CPU.
inline uint trim_left(device const uchar *s, uint i, uint n, device Header *h) {
    while (i < n && space(s[i])) ++i;
    if (i == n || s[i] >= 128) flag(h, slow);
    return i;
}
inline void emit_row(device Row *rows, device Header *h, uint capacity, Row r) {
    uint pos = atomic_fetch_add_explicit(&h->count, 1u, memory_order_relaxed);
    if (pos < capacity) rows[pos+1] = r;
    else flag(h, slow);
}

inline void scan_line(device const uchar *s, uint line, uint size, uint mode,
                      device Row *rows, device Header *h, uint cap) {
    uint end = min(size, line+1024);
    uint i = line;
    while (i < end && space(s[i])) ++i;
    if (i == end) { if (end != size) flag(h, slow); return; }
    if (s[i] >= 128) { flag(h, slow); return; }
    uint kind = 0, alias = 0, limit = 0;
    if (mode == 1) {
        if (s[i] != '#') return;
        i = trim_left(s, i+1, end, h);
        if (!literal(s, i, end, "include")) {
            if (i+7 > end && end != size) flag(h, slow);
            return;
        }
        i += 7;
        uint p = trim_left(s, i, end, h);
        if (p == i || p == end || (s[p] != '"' && s[p] != '<')) return;
        i = p;
    } else {
        if (s[i] == ')') {
            emit_row(rows,h,cap,Row{line,2,0,0,0,0});
            return;
        }
        if (i+8 > end && end != size) { flag(h,slow); return; }
        if (literal(s,i,end,"import (")) {
            emit_row(rows,h,cap,Row{line,1,0,0,0,0});
            return;
        }
        if (literal(s,i,end,"import") && i+6 < end && space(s[i+6])) {
            i = trim_left(s,i+6,end,h);
            if (i == end) return;
            kind = 3;
        } else {
            kind = 4;
        }
        if (word(s[i])) {
            alias = i;
            while (i < end && word(s[i])) ++i;
            limit = i;
            i = trim_left(s,i,end,h);
            if (i == limit) return;
        }
        if (i == end || s[i] != '"') return;
    }
    uint start = ++i;
    while (i < end && s[i] != '\n' && s[i] != '"' && (mode != 1 || s[i] != '>')) ++i;
    if (i == end) { if (end != size) flag(h, slow); return; }
    if (i != start && s[i] != '\n') emit_row(rows,h,cap,Row{line,kind,start,i,alias,limit});
}

kernel void source_imports(device const uchar *bytes [[buffer(0)]],
                           device const uint4 *files [[buffer(1)]],
                           device const uint2 *tiles [[buffer(2)]],
                           device Row *output [[buffer(3)]],
                           uint group [[threadgroup_position_in_grid]],
                           uint lane [[thread_index_in_threadgroup]]) {
    uint2 tile = tiles[group];
    uint4 file = files[tile.x];
    device const uchar *s = bytes + file.x;
    device Row *rows = output + file.w;
    device Header *h = reinterpret_cast<device Header *>(rows);
    uint cap = files[tile.x+1].w - file.w - 1;
    uint end = min(tile.y+4096, file.y);
    uint hits=0;
    bool newline = false;
    for (uint i=tile.y+lane; i<end; i+=128) {
        uchar c = s[i];
        if (file.z == 3) {
            if (c == 'i' && literal(s,i,file.y,"import")) hits |= script_import;
            if (c == 'c' && literal(s,i,file.y,"components")) hits |= script_options;
            if (c == 'd' && literal(s,i,file.y,"defineAsyncComponent")) hits |= script_component;
        } else {
            newline |= c == '\n';
            if (i == 0 || s[i-1] == '\n') scan_line(s,i,file.y,file.z,rows,h,cap);
        }
    }
    // A line reaching import_lines' 64 KiB stop necessarily spans at
    // least one full tile without a newline. Reject such files conservatively.
    threadgroup atomic_uint seen;
    if (!lane) atomic_store_explicit(&seen,0u,memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (newline) atomic_store_explicit(&seen,1u,memory_order_relaxed);
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (!lane && file.z != 3 && end-tile.y == 4096 &&
        !atomic_load_explicit(&seen,memory_order_relaxed)) hits |= slow;
    if (hits) flag(h,hits);
}
