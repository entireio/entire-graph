#include <metal_stdlib>
using namespace metal;

// One lane owns a bounded signature fragment. The hash narrows the search
// only. Always check bytes, including for equal-length names in the same slot.
inline bool symbol_byte(uchar c) {
    return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') ||
           (c >= '0' && c <= '9') || c == '_' || c == '$';
}

inline bool same_name(device const uchar *text, uint a, uint b, uint n) {
    for (uint i = 0; i < n; ++i)
        if (text[a+i] != text[b+i]) return false;
    return true;
}

// Order is observable. The first same-file declaration wins even on ties.
// Mixed-language names need the family compatibility policy on the host.
// Low 28 bits are a one-based ordinal in the declaration table, including
// for ambiguous and deferred answers (where they identify the spelling).
inline uint choose_type(device const uint2 *types, uint4 bucket, uint4 query) {
    if (bucket.w > 256u) return bucket.z + 1;
    uint local_id = 0, locals = 0, sibling = 0, count = 0;
    for (uint j = bucket.z; j < bucket.z + bucket.w; ++j) {
        uint2 candidate = types[j];
        if ((candidate.x >> 24) != (query.z >> 24)) return bucket.z + 1;
        if (candidate.x == query.z && !locals++) local_id = j + 1;
        if (candidate.y == (query.w & 0x7fffffffu)) { sibling = j + 1; ++count; }
    }
    // A TS bare type with several candidates requires one local declaration.
    if ((query.w >> 31) && bucket.w > 1 && locals != 1)
        return (4u << 28) | (bucket.z + 1);
    if (local_id) return (1u << 28) | local_id;
    if (bucket.w == 1) return (2u << 28) | (bucket.z + 1);
    if (count == 1) return (3u << 28) | sibling;
    return (4u << 28) | (bucket.z + 1);
}

kernel void bind_signatures(device const uchar *text [[buffer(0)]],
                            device const uint4 *slots [[buffer(1)]],
                            device const uint2 *types [[buffer(2)]],
                            device const uint4 *queries [[buffer(3)]],
                            device uint *answers [[buffer(4)]],
                            constant uint2 &params [[buffer(5)]],
                            uint row [[thread_position_in_grid]]) {
    if (row >= params.x) return;
    uint4 q = queries[row];
    uint end = q.x + q.y, used = 0;
    uint hits[8];
    for (uint i = q.x; i < end;) {
        if (!symbol_byte(text[i])) { ++i; continue; }
        uint start = i, hash = 2166136261u;
        do { hash = (hash ^ uint(text[i++])) * 16777619u; }
        while (i < end && symbol_byte(text[i]));
        uint4 bucket;
        for (uint probe = 0;; ++probe) {
            if (probe == 64) { answers[8*row] = 0xffffffffu; return; }
            bucket = slots[(hash + probe) & params.y];
            if (!bucket.w || (bucket.y == i-start &&
                same_name(text, bucket.x, start, bucket.y))) break;
        }
        if (!bucket.w) continue;
        uint hit = choose_type(types, bucket, q);
        bool duplicate = false;
        for (uint j = 0; j < used; ++j) duplicate |= hits[j] == hit;
        if (duplicate) continue;
        if (used == 8) { answers[8*row] = 0xffffffffu; return; }
        hits[used++] = hit;
    }
    for (uint j = 0; j < 8; ++j)
        answers[8*row+j] = j < used ? hits[j] : 0;
}
