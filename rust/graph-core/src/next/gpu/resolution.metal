#include <metal_stdlib>
using namespace metal;

// Dense intern ids encode exact and case-folded namespaces separately.
// A globally unique type wins. Otherwise same-file > same-directory > none,
// with any tie at the winning priority producing no target.
kernel void member_owners(device const uint2 *ranges [[buffer(0)]],
                          device const uint2 *types [[buffer(1)]],
                          device const uint4 *queries [[buffer(2)]],
                          device uint *answers [[buffer(3)]],
                          constant uint &count [[buffer(4)]],
                          uint i [[thread_position_in_grid]]) {
    if (i >= count) return;
    uint4 query = queries[i];
    uint2 range = ranges[query.x];
    uint answer = 0;
    if (range.y - range.x == 1) {
        answer = range.y;
    } else {
        uint priority = 0;
        for (uint j = range.x; j < range.y; ++j) {
            uint2 candidate = types[j];
            uint rank = candidate.x == query.y ? 2u : uint(candidate.y == query.z);
            if (rank > priority) {
                priority = rank;
                answer = j + 1;
            } else if (rank == priority) {
                answer = 0;
                if (rank == 2) break;
            }
        }
    }
    answers[i] = answer;
}

// Each thread hashes one four-projection band in little-endian byte order.
// Split FNV-1a's 64-bit product into 32-bit halves for Metal devices without
// native long multiplication. Prime = 2^40 + 435, modulo 2^64.
kernel void sketch_bands(device const uchar *bytes [[buffer(0)]],
                         device uint2 *keys [[buffer(1)]],
                         constant uint &n [[buffer(2)]],
                         device atomic_uint *slots [[buffer(3)]],
                         constant uint &words [[buffer(4)]],
                         uint i [[thread_position_in_grid]]) {
    if (i >= n * 16) return;
    uint lo = 0x84222325u, hi = 0xcbf29ce4u;
    for (uint j = 0; j < 32; ++j) {
        lo ^= bytes[i * 32 + j];
        hi = hi * 435u + (lo << 8) + mulhi(lo, 435u);
        lo *= 435u;
    }
    uint slot = (i%16)*words + ((lo>>5) & (words-1));
    uint bit = 1u << (lo&31);
    uint seen = atomic_fetch_or_explicit(slots+slot, bit, memory_order_relaxed);
    if (seen & bit)
        atomic_fetch_or_explicit(slots+16*words+slot, bit, memory_order_relaxed);
    keys[(i % 16) * n + i / 16] = uint2(lo, hi);
}

// One SIMD group per ordered pair. Compare all 64 projections exactly and
// leave the score threshold, confidence rounding and emission order to Rust.
kernel void sketch_scores(device const uint2 *sigs [[buffer(0)]],
                          device const uint2 *pairs [[buffer(1)]],
                          device uchar *answers [[buffer(2)]],
                          constant uint &n [[buffer(3)]],
                          uint lane [[thread_index_in_simdgroup]],
                          uint width [[threads_per_simdgroup]],
                          uint group [[threadgroup_position_in_grid]]) {
    if (group >= n) return;
    uint2 pair = pairs[group];
    uint count = 0;
    for (uint j = lane; j < 64; j += width)
        count += all(sigs[pair.x * 64 + j] == sigs[pair.y * 64 + j]);
    count = simd_sum(count);
    if (!lane) answers[group] = uchar(count);
}
