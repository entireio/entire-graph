#include <metal_stdlib>
using namespace metal;

// Outgoing rows first, then incoming. Each occurrence contributes twice.
// A packed adjacency entry uses the upper five bits for the relation type.
constant uint idMask = (1u << 27) - 1u;
kernel void histogram(device const uint2 *edges [[buffer(0)]],
                      device atomic_uint *row [[buffer(1)]],
                      constant uint2 &size [[buffer(2)]],
                      uint i [[thread_position_in_grid]]) {
    if (i >= size.y) return;
    uint2 e = edges[i];
    atomic_fetch_add_explicit(row + 1 + e.x, 1u, memory_order_relaxed);
    atomic_fetch_add_explicit(row + 1 + size.x + (e.y & idMask), 1u, memory_order_relaxed);
}

// Exclusive scan each 256-element block, recording sums for the next level.
// All threads, including padding lanes, participate in both barriers.
kernel void local_scan(device uint *a [[buffer(0)]],
                       device uint *totals [[buffer(1)]],
                       constant uint &count [[buffer(2)]],
                       uint i [[thread_position_in_grid]],
                       uint block [[threadgroup_position_in_grid]],
                       uint subgroup [[simdgroup_index_in_threadgroup]],
                       uint lane [[thread_index_in_simdgroup]],
                       uint groups [[simdgroups_per_threadgroup]]) {
    threadgroup uint sums[16];
    uint x = i < count ? a[i] : 0;
    uint prefix = simd_prefix_exclusive_sum(x);
    uint sum = simd_sum(x);
    if (!lane) sums[subgroup] = sum;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (!subgroup) {
        uint y = lane < groups ? sums[lane] : 0;
        uint base = simd_prefix_exclusive_sum(y);
        uint total = simd_sum(y);
        if (lane < groups) sums[lane] = base;
        if (!lane) totals[block] = total;
    }
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (i < count) a[i] = sums[subgroup] + prefix;
}

kernel void add_base(device uint *a [[buffer(0)]],
                     device const uint *base [[buffer(1)]],
                     constant uint &count [[buffer(2)]],
                     uint i [[thread_position_in_grid]]) {
    if (i < count) a[i] += base[i / 256];
}

// Reuse exclusive offsets as cursors. Each finishes at its row's end,
// leaving a conventional CSR starting at the untouched row[0] sentinel.
kernel void scatter_edges(device const uint2 *edges [[buffer(0)]],
                          device atomic_uint *row [[buffer(1)]],
                          constant uint2 &size [[buffer(2)]],
                          device uint *adj [[buffer(3)]],
                          uint i [[thread_position_in_grid]]) {
    if (i >= size.y) return;
    uint2 e = edges[i];
    uint f = atomic_fetch_add_explicit(row + 1 + e.x, 1u, memory_order_relaxed);
    uint r = atomic_fetch_add_explicit(row + 1 + size.x + (e.y & idMask), 1u, memory_order_relaxed);
    adj[f] = e.y;
    adj[r] = (e.y & ~idMask) | e.x;
}

// One relation-type bitset per 64 consecutive entries. The block may
// straddle rows. Only consume it when the whole block is inside this row.
kernel void block_types(device const uint *adj [[buffer(0)]],
                        device uint *bits [[buffer(1)]],
                        constant uint &size [[buffer(2)]],
                        uint i [[thread_position_in_grid]]) {
    uint start = i * 64;
    if (start >= size) return;
    uint mask = 0;
    for (uint j = start; j < min(start + 64, size); ++j)
        mask |= 1u << (adj[j] >> 27);
    bits[i] = mask;
}

inline bool matches(device const uint *adj, device const uint *bits, uint begin, uint end, uint mask, uint minimum) {
    if (minimum == 0 || mask == ~0u) return true;
    uint i = begin;
    if (end - begin >= 128) {
        while ((i & 63) != 0) {
            if (((mask >> (adj[i++] >> 27)) & 1u) && --minimum == 0) return true;
        }
        for (; i + 64 <= end; i += 64) {
            uint types = bits[i / 64];
            if ((mask & types) == 0) continue;
            if ((mask & types) == types) {
                if (minimum <= 64) return true;
                minimum -= 64;
            } else {
                for (uint j = i; j < i + 64; ++j)
                    if (((mask >> (adj[j] >> 27)) & 1u) && --minimum == 0) return true;
            }
        }
    }
    for (; i < end; ++i) {
        if (((mask >> (adj[i] >> 27)) & 1u) && --minimum == 0) return true;
    }
    return false;
}

kernel void count_compact(device const uint *row [[buffer(0)]],
                          device const uint *adj [[buffer(1)]],
                          constant uint4 *queries [[buffer(2)]],
                          device atomic_uint *answers [[buffer(3)]],
                          device const uint *bits [[buffer(4)]],
                          uint2 pos [[thread_position_in_grid]]) {
    uint4 q = queries[pos.y];
    uint v = pos.x;
    uint hit = 0;
    if (v < q.x) {
        uint a = row[v], b = row[v+1], c = row[q.x+v], d = row[q.x+v+1];
        hit = b-a >= q.w && d-c >= q.z &&
              matches(adj, bits, a, b, q.y, q.w) && matches(adj, bits, c, d, q.y, q.z);
    }
    uint sum = simd_sum(hit);
    if (simd_is_first() && sum)
        atomic_fetch_add_explicit(answers + pos.y, sum, memory_order_relaxed);
}
