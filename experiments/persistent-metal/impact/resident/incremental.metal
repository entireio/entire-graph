// Compiled together with compact.metal. Keep the original CSR immutable.
// ranges[i] = {node, first outgoing change, first incoming change, end}.
// A change is {neighbor | (relation << 27), signed multiplicity}.
struct Change {
    uint packed;
    int delta;
};

// Check the net removal of each distinct typed edge against the base graph.
// The host has already combined duplicates and emitted both directions.
// Read the smaller degree row, important for popular headers.
kernel void check_edits(device const uint *rows [[buffer(0)]],
                        device const uint *adj [[buffer(1)]],
                        device const uint4 *ranges [[buffer(2)]],
                        device const Change *edits [[buffer(3)]],
                        constant uint2 &shape [[buffer(4)]],
                        device atomic_uint *invalid [[buffer(5)]],
                        uint i [[thread_position_in_grid]]) {
    if (i >= shape.x) return;
    uint4 r = ranges[i];
    for (uint j = r.y; j < r.z; ++j) {
        Change e = edits[j];
        if (e.delta >= 0) continue;
        uint inverse = shape.y + (e.packed & idMask);
        bool reverse = rows[inverse+1]-rows[inverse] < rows[r.x+1]-rows[r.x];
        uint row = reverse ? inverse : r.x;
        uint key = reverse ? ((e.packed & ~idMask) | r.x) : e.packed;
        int missing = -e.delta;
        for (uint k = rows[row]; k < rows[row+1] && missing; ++k)
            missing -= int(adj[k] == key);
        if (missing) {
            atomic_store_explicit(invalid, 1u, memory_order_relaxed);
            return;
        }
    }
}

inline bool satisfies(device const uint *adj, device const uint *bits,
                      uint a, uint b, uint mask, int minimum) {
    return minimum <= 0 || (b-a >= uint(minimum) &&
                            matches(adj, bits, a, b, mask, uint(minimum)));
}

// A filtered degree changes by the sum of selected signed multiplicities.
// Shift thresholds instead of re-materializing a changed adjacency list.
kernel void adjust_counts(device const uint *rows [[buffer(0)]],
                          device const uint *adj [[buffer(1)]],
                          device const uint *bits [[buffer(2)]],
                          device const uint4 *ranges [[buffer(3)]],
                          device const Change *edits [[buffer(4)]],
                          constant uint &count [[buffer(5)]],
                          constant uint4 *queries [[buffer(6)]],
                          device atomic_int *answers [[buffer(7)]],
                          uint2 pos [[thread_position_in_grid]]) {
    int correction = 0;
    if (pos.x < count) {
        uint4 r = ranges[pos.x], q = queries[pos.y];
        int incoming = 0, outgoing = 0;
        for (uint i = r.y; i < r.w; ++i) {
            Change e = edits[i];
            if ((q.y >> (e.packed >> 27)) & 1u) {
                if (i < r.z) outgoing += e.delta;
                else incoming += e.delta;
            }
        }
        if (incoming || outgoing) {
            uint a = rows[r.x], b = rows[r.x+1], c = rows[q.x+r.x], d = rows[q.x+r.x+1];
            bool before = satisfies(adj, bits, a, b, q.y, int(q.w)) &&
                          satisfies(adj, bits, c, d, q.y, int(q.z));
            bool after = satisfies(adj, bits, a, b, q.y, int(q.w)-outgoing) &&
                         satisfies(adj, bits, c, d, q.y, int(q.z)-incoming);
            correction = int(after) - int(before);
        }
    }
    int sum = simd_sum(correction);
    if (simd_is_first() && sum)
        atomic_fetch_add_explicit(answers + pos.y, sum, memory_order_relaxed);
}

// One cooperative group reads exactly one requested row. Claim deletion
// tickets per typed key, so repeated identical edges lose exactly the requested
// number of copies even when they appear in unrelated parts of the CSR.
kernel void read_neighbors(device const uint *rows [[buffer(0)]],
                           device const uint *adj [[buffer(1)]],
                           device const Change *edits [[buffer(2)]],
                           device atomic_uint *claimed [[buffer(3)]],
                           constant uint4 &q [[buffer(4)]],
                           constant uint &capacity [[buffer(5)]],
                           device atomic_uint *total [[buffer(6)]],
                           device uint *output [[buffer(7)]],
                           uint lane [[thread_index_in_threadgroup]]) {
    uint row = q.x, mask = q.y, first = q.z, end = q.w;
    for (uint j = rows[row]+lane; j < rows[row+1]; j += 256) {
        uint item = adj[j];
        if (((mask >> (item >> 27)) & 1u) == 0) continue;
        uint lo = first, hi = end;
        while (lo < hi) {
            uint mid = (lo + hi) / 2;
            if (edits[mid].packed < item) lo = mid+1;
            else hi = mid;
        }
        if (lo < end && edits[lo].packed == item && edits[lo].delta < 0 &&
            atomic_fetch_add_explicit(claimed+lo-first, 1u, memory_order_relaxed) < uint(-edits[lo].delta))
            continue;
        uint slot = atomic_fetch_add_explicit(total, 1u, memory_order_relaxed);
        if (slot < capacity) output[slot] = item;
    }
    for (uint i = first+lane; i < end; i += 256) {
        Change e = edits[i];
        if (e.delta <= 0 || ((mask >> (e.packed >> 27)) & 1u) == 0) continue;
        uint slot = atomic_fetch_add_explicit(total, uint(e.delta), memory_order_relaxed);
        uint limit = min(capacity, slot + uint(e.delta));
        for (; slot < limit; ++slot) output[slot] = e.packed;
    }
}
