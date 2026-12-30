#include <metal_stdlib>
using namespace metal;

// Node ordinals are fixed by publication order. Hashes select buckets only.
// Keep the spelling in the device arena so even colliding identifiers compare
// exactly. Slots store ordinal + 1, leaving zero as the empty sentinel.
inline uint bucket(device const uchar *s, uint n) {
    uint h = 2166136261u;
    for (uint i=0; i<n; ++i) h = (h ^ s[i]) * 16777619u;
    return h ^ (h >> 16);
}
inline bool same(device const uchar *a, device const uchar *b, uint n) {
    for (uint i=0; i<n; ++i) if (a[i]!=b[i]) return false;
    return true;
}
kernel void install_nodes(device const uchar *pool [[buffer(0)]],
                          device const uint *start [[buffer(1)]],
                          device atomic_uint *slots [[buffer(2)]],
                          device atomic_uint *failed [[buffer(3)]],
                          constant uint2 &size [[buffer(4)]],
                          uint i [[thread_position_in_grid]]) {
    if (i>=size.x) return;
    uint n=start[i+1]-start[i];
    device const uchar *p=pool+start[i];
    uint b=bucket(p,n);
    for(uint j=0; j<256; ++j) {
        uint pos=(b+j)&size.y;
        uint prev=0;
        // Retry a spurious weak failure in place. No reader may skip a hole.
        for(uint attempt=0; attempt<8; ++attempt) {
            if(atomic_compare_exchange_weak_explicit(slots+pos,&prev,i+1,memory_order_relaxed,memory_order_relaxed)) return;
            if(prev) break;
        }
        if(!prev) break;
        uint k=prev-1;
        if(start[k+1]-start[k]==n && same(p,pool+start[k],n)) break;
    }
    atomic_store_explicit(failed,1,memory_order_relaxed);
}

kernel void endpoints(device const uchar *pool [[buffer(0)]],
                      device const uint *start [[buffer(1)]],
                      device const uint *slots [[buffer(2)]],
                      device const uchar *keys [[buffer(3)]],
                      device const uint *offsets [[buffer(4)]],
                      device uint *result [[buffer(5)]],
                      constant uint2 &size [[buffer(6)]],
                      uint i [[thread_position_in_grid]]) {
    if(i>=size.x) return;
    uint n=offsets[i+1]-offsets[i];
    device const uchar *p=keys+offsets[i];
    uint b=bucket(p,n);
    for(uint j=0; j<256; ++j) {
        uint v=slots[(b+j)&size.y];
        if(!v) break;
        uint k=v-1;
        if(start[k+1]-start[k]==n && same(p,pool+start[k],n)) {
            result[i]=k;
            return;
        }
    }
    result[i]=0xffffffffu;
}

// Each endpoint is either an already numbered external or an index into
// this batch's answers. Keep the compact, typed pairs on the device.
kernel void pack_pairs(device const uint *answers [[buffer(0)]],
                       device const uint4 *rows [[buffer(1)]],
                       device uint2 *pairs [[buffer(2)]],
                       constant uint &count [[buffer(3)]],
                       uint i [[thread_position_in_grid]]) {
    if (i >= count) return;
    uint4 row = rows[i];
    uint a = row.x, b = row.y;
    if (a >> 31) a = answers[a & 0x7fffffffu];
    if (b >> 31) b = answers[b & 0x7fffffffu];
    pairs[i] = uint2(a, b | (ctz(row.z) << 27));
}
