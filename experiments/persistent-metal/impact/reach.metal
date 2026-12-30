#include <metal_stdlib>
using namespace metal;

// One bit per root. An arc u -> v means u depends on v. Each round
// gathers from dependencies, using a separate destination for the next hop.
struct Shape { uint n; uint width; uint wide; uint cutoff; };
kernel void seed(device const uint *slot [[buffer(0)]],
                 device uint *dst [[buffer(1)]],
                 constant Shape &s [[buffer(2)]],
                 uint i [[thread_position_in_grid]]) {
    if (i >= s.n * s.width) return;
    uint root = slot[i / s.width];
    dst[i] = (root >> 5) == i % s.width ? 1u << (root & 31) : 0;
}
kernel void gather(device const uint *csr [[buffer(0)]],
                   device const uint *src [[buffer(1)]],
                   device uint *dst [[buffer(2)]],
                   constant Shape &s [[buffer(3)]],
                   uint i [[thread_position_in_grid]],
                   uint group [[threadgroup_position_in_grid]],
                   uint lane [[thread_index_in_threadgroup]]) {
    // A lane per long row serializes the entire wave. Give each long
    // (row,word) a group, before the ordinary one-lane rows in this grid.
    threadgroup uint tmp[128];
    uint groups = s.wide * s.width;
    if (group < groups) {
        uint node = csr[s.n + 1 + csr[s.n] + group / s.width];
        uint word = group % s.width;
        uint bits = 0;
        for (uint j = csr[node]+lane; j < csr[node+1]; j+=128)
            bits |= src[csr[s.n + 1 + j] * s.width + word];
        tmp[lane] = bits;
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint step=64;step;step/=2) {
            if (lane<step) tmp[lane] |= tmp[lane+step];
            threadgroup_barrier(mem_flags::mem_threadgroup);
        }
        if (!lane) dst[node*s.width+word] = src[node*s.width+word] | tmp[0];
        return;
    }
    i -= groups*128;
    if (i >= s.n * s.width) return;
    uint node = i / s.width, word = i % s.width;
    if (csr[node+1]-csr[node] > s.cutoff) return;
    uint bits = src[i];
    for (uint j = csr[node]; j < csr[node+1]; ++j)
        bits |= src[csr[s.n + 1 + j] * s.width + word];
    dst[i] = bits;
}
kernel void reduce_counts(device const uint *rows [[buffer(0)]],
                          device uint *result [[buffer(1)]],
                          constant Shape &s [[buffer(2)]],
                          uint i [[thread_position_in_grid]]) {
    if (i >= s.n) return;
    uint count = 0;
    for (uint j = 0; j < s.width; ++j)
        count += popcount(rows[i * s.width + j]);
    result[i] = count;
}
