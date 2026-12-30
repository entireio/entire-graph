#include <metal_stdlib>
using namespace metal;

// The resident matrix covers 4096 possible starting files. Sum the
// four bit counts per lane, then reduce 32 lanes per file.
kernel void query(device const uint4 *matrix [[buffer(0)]],
                  constant uint4 *mask [[buffer(1)]],
                  device uint *out [[buffer(2)]],
                  constant uint &n [[buffer(3)]],
                  uint pos [[thread_position_in_grid]],
                  uint lane [[thread_index_in_threadgroup]]) {
    uint node=pos/32, word=lane%32;
    threadgroup uint counts[128];
    uint4 p=0;
    if (node<n) p=popcount(matrix[node*32+word] & mask[word]);
    counts[lane]=p.x+p.y+p.z+p.w;
    threadgroup_barrier(mem_flags::mem_threadgroup);
    for (uint step=16;step;step/=2) {
        if (word<step) counts[lane]+=counts[lane+step];
        threadgroup_barrier(mem_flags::mem_threadgroup);
    }
    if (!word && node<n) out[node]=counts[lane];
}
