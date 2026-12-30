#include <metal_stdlib>
using namespace metal;

// Count nodes meeting both degree thresholds for a set of relation types.
inline bool enough(device const uint *csr, device const uint4 *edges,
                   uint node, uint mask, uint minimum) {
    uint begin = csr[node], end = csr[node + 1];
    if (end - begin < minimum) return false;
    for (uint i = begin; i < end; ++i) {
        if ((edges[csr[i]].z & mask) && --minimum == 0) return true;
    }
    return false;
}

kernel void count_nodes(device const uint *incoming [[buffer(0)]],
                        device const uint *outgoing [[buffer(1)]],
                        device const uint4 *edges [[buffer(2)]],
                        constant uint4 &q [[buffer(3)]],
                        device atomic_uint *answer [[buffer(4)]],
                        uint node [[thread_position_in_grid]]) {
    uint match = node < q.x && enough(incoming, edges, node, q.y, q.z)
                           && enough(outgoing, edges, node, q.y, q.w);
    uint total = simd_sum(match);
    if (simd_is_first() && total) atomic_fetch_add_explicit(answer, total, memory_order_relaxed);
}
