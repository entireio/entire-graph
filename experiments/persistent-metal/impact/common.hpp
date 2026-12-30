#pragma once
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <numeric>
#include <random>
#include <vector>
#include <time.h>

using U = uint32_t;
using Vec = std::vector<U>;
constexpr U workers = 4;
static double now() { return clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW) / 1e6; }
template <class F> static void run(U tasks, F fn) {
    if (tasks == 1) {
        fn(0);
        return;
    }
    dispatch_apply(tasks, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t w) {
      fn((U)w);
    });
}

struct Graph {
    U n, m;
    Vec csr, inv, hubs;
    Vec cost2, cost4;
    Graph(const char *path) {
        std::ifstream f(path, std::ios::binary);
        f.read((char *)&n, 4);
        f.read((char *)&m, 4);
        assert(f && n >= 4096 && n <= 200000 && m <= 20000000);
        csr.resize(n + 1 + m);
        f.read((char *)csr.data(), csr.size() * 4);
        assert(f && csr[0] == 0 && csr[n] == m && std::is_sorted(csr.begin(), csr.begin() + n + 1));
        inv.assign(csr.size(), 0);
        for (U i = n + 1; i < csr.size(); ++i) {
            assert(csr[i] < n);
            inv[csr[i] + 1]++;
        }
        std::partial_sum(inv.begin(), inv.begin() + n + 1, inv.begin());
        Vec next(inv.begin(), inv.begin() + n);
        for (U a = 0; a < n; a++)
            for (U j = csr[a]; j < csr[a + 1]; ++j)
                inv[n + 1 + next[csr[n + 1 + j]]++] = a;
        // Estimate paths ending at each root. This may overcount when
        // paths converge. It only chooses the processor, never the answer.
        Vec score(n, 1), tmp(n);
        for (U step = 1; step <= 4; step++) {
            for (U v = 0; v < n; v++) {
                uint64_t sum = 1;
                for (U j = inv[v]; j < inv[v + 1]; j++)
                    sum += score[inv[n + 1 + j]];
                tmp[v] = std::min<uint64_t>(sum, n);
            }
            score.swap(tmp);
            if (step == 2)
                cost2 = score;
        }
        cost4 = score;
        hubs.resize(n);
        std::iota(hubs.begin(), hubs.end(), 0);
        std::stable_sort(hubs.begin(), hubs.end(),
                         [&](U x, U y) { return inv[x + 1] - inv[x] > inv[y + 1] - inv[y]; });
    }
};

struct Scratch {
    Vec visited, queue, counts, active, pending;
    using Masks = std::vector<uint64_t>;
    Masks seen, curr, next;
    U epoch = 0;
    void reset(U n) {
        visited.resize(n);
        queue.resize(n);
        counts.resize(n);
        active.reserve(n);
        pending.reserve(n);
        seen.resize(n);
        curr.resize(n);
        next.resize(n);
    }
    // Process independent groups of 64 roots, visiting a file only if at
    // least one bit arrived at it in the previous round.
    void frontier(const Graph &g, const Vec &roots, U off, U hops) {
        active.clear();
        std::fill(seen.begin(), seen.end(), 0);
        for (U k = off; k < std::min<U>(off + 64, roots.size()); k++) {
            U v = roots[k];
            curr[v] = seen[v] = uint64_t{1} << (k - off);
            active.push_back(v);
        }
        for (U level = 0; level < hops && !active.empty(); level++) {
            pending.clear();
            for (U v : active) {
                auto bits = curr[v];
                curr[v] = 0;
                for (U j = g.inv[v]; j < g.inv[v + 1]; j++) {
                    U u = g.inv[g.n + 1 + j];
                    auto fresh = bits & ~seen[u];
                    if (!fresh)
                        continue;
                    if (!next[u])
                        pending.push_back(u);
                    next[u] |= fresh;
                    seen[u] |= fresh;
                }
            }
            active.swap(pending);
            curr.swap(next);
        }
        for (U v : active)
            curr[v] = 0;
        for (U v = 0; v < g.n; v++)
            counts[v] += __builtin_popcountll(seen[v]);
    }
    // Independent reverse walks. Epoch stamps avoid clearing per root.
    void visit(const Graph &g, U start, U hops, U *mask, U width, U root) {
        U lo = 0, hi = 1;
        ++epoch;
        queue[0] = start;
        visited[start] = epoch;
        for (U level = 0; level < hops && lo < hi; level++) {
            U end = hi;
            while (lo < end) {
                U v = queue[lo++];
                for (U j = g.inv[v]; j < g.inv[v + 1]; j++) {
                    U u = g.inv[g.n + 1 + j];
                    if (visited[u] == epoch)
                        continue;
                    visited[u] = epoch;
                    queue[hi++] = u;
                }
            }
        }
        for (U j = 0; j < hi; j++) {
            U v = queue[j];
            counts[v]++;
            if (mask)
                mask[v * width + root / 32] |= 1u << (root % 32);
        }
    }
};

struct CPU {
    Scratch work[workers];
    Vec a, b, counts;
    explicit CPU(U n) : a(n * 128), b(n * 128), counts(n) {
        for (auto &w : work)
            w.reset(n);
    }
    void sparse(const Graph &g, const Vec &roots, U hops, U *oracle = nullptr) {
        U team = oracle || roots.size() < 16 ? 1 : workers;
        run(team, [&](U w) {
            auto &s = work[w];
            std::fill(s.counts.begin(), s.counts.end(), 0);
            for (U j = w; j < roots.size(); j += team)
                s.visit(g, roots[j], hops, oracle, (roots.size() + 31) / 32, j);
        });
        counts = work[0].counts;
        for (U w = 1; w < team; w++)
            for (U j = 0; j < g.n; j++)
                counts[j] += work[w].counts[j];
    }
    void grouped(const Graph &g, const Vec &roots, U hops) {
        U team = std::min<U>(workers, (roots.size() + 63) / 64);
        run(team, [&](U w) {
            auto &s = work[w];
            std::fill(s.counts.begin(), s.counts.end(), 0);
            for (U j = w * 64; j < roots.size(); j += team * 64)
                s.frontier(g, roots, j, hops);
        });
        counts = work[0].counts;
        for (U w = 1; w < team; w++)
            for (U j = 0; j < g.n; j++)
                counts[j] += work[w].counts[j];
    }
    // CPU counterpart of the Metal algorithm, including a barrier per hop.
    void dense(const Graph &g, const Vec &roots, U hops) {
        const U width = (roots.size() + 31) / 32;
        std::fill_n(a.data(), width * g.n, 0);
        for (U j = 0; j < roots.size(); j++)
            a[width * roots[j] + j / 32] |= 1u << (j % 32);
        for (U i = 0; i < hops; i++) {
            run(workers, [&](U w) {
                for (U v = w * g.n / workers; v < (w + 1) * g.n / workers; v++) {
                    U *dst = b.data() + v * width;
                    std::copy_n(a.data() + v * width, width, dst);
                    for (U j = g.csr[v]; j < g.csr[v + 1]; j++) {
                        const U *src = a.data() + g.csr[g.n + 1 + j] * width;
                        for (U k = 0; k < width; k++)
                            dst[k] |= src[k];
                    }
                }
            });
            a.swap(b);
        }
        run(workers, [&](U w) {
            for (U v = w * g.n / workers; v < (w + 1) * g.n / workers; v++) {
                U c = 0;
                for (U k = 0; k < width; k++)
                    c += __builtin_popcount(a[v * width + k]);
                counts[v] = c;
            }
        });
    }
};

struct Metal {
    id<MTLDevice> dev;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> seed, gather, reduce;
    id<MTLBuffer> graph, slots, a, b, out;
    Vec counts;
    double device_ms;
    U wide = 0, cutoff;
    id<MTLBuffer> buffer(size_t bytes, bool shared = false) {
        auto buf = [dev newBufferWithLength:bytes
                                    options:shared ? MTLResourceStorageModeShared
                                                   : MTLResourceStorageModePrivate];
        assert(buf);
        return buf;
    }
    void finish(id<MTLCommandBuffer> cb) {
        [cb commit];
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) {
            NSLog(@"%@", cb.error);
            exit(3);
        }
        device_ms = (cb.GPUEndTime - cb.GPUStartTime) * 1000;
    }
    Metal(const Graph &g, U threshold) : counts(g.n), cutoff(threshold) {
        double start = now();
        dev = MTLCreateSystemDefaultDevice();
        assert(dev);
        queue = [dev newCommandQueue];
        NSError *err = nil;
        auto code = [NSString stringWithContentsOfFile:@"reach.metal"
                                              encoding:NSUTF8StringEncoding
                                                 error:&err];
        assert(code);
        auto lib = [dev newLibraryWithSource:code options:nil error:&err];
        if (!lib) {
            NSLog(@"%@", err);
            exit(2);
        }
        auto kernel = [&](NSString *name) {
            NSError *e = nil;
            auto k =
                [dev newComputePipelineStateWithFunction:[lib newFunctionWithName:name] error:&e];
            if (!k) {
                NSLog(@"%@", e);
                exit(2);
            }
            return k;
        };
        seed = kernel(@"seed");
        gather = kernel(@"gather");
        reduce = kernel(@"reduce_counts");
        slots = buffer(4 * g.n, true);
        out = buffer(4 * g.n, true);
        a = buffer(4 * g.n * 128);
        b = buffer(a.length);
        double compiled = now();
        Vec rows = g.csr;
        for (U i = 0; i < g.n; i++)
            if (rows[i + 1] - rows[i] > cutoff) {
                rows.push_back(i);
                wide++;
            }
        auto input = [dev newBufferWithBytes:rows.data()
                                      length:rows.size() * 4
                                     options:MTLResourceStorageModeShared];
        graph = buffer(input.length);
        auto cb = [queue commandBuffer];
        auto bl = [cb blitCommandEncoder];
        [bl copyFromBuffer:input
                 sourceOffset:0
                     toBuffer:graph
            destinationOffset:0
                         size:input.length];
        [bl endEncoding];
        finish(cb);
        printf("device=%s nodes=%u arcs=%u init_ms=%.4f upload_ms=%.4f csr=%zu scratch=%zu wide=%u "
               "cutoff=%u\n",
               dev.name.UTF8String, g.n, g.m, compiled - start, now() - compiled,
               (size_t)graph.length, (size_t)(2 * a.length + 2 * out.length), wide, cutoff);
    }
    id<MTLCommandBuffer> submit(const Vec &roots, U hops) {
        U n = (U)counts.size(), width = ((U)roots.size() + 31) / 32;
        U shape[] = {n, width, wide, cutoff};
        U *slot = (U *)slots.contents;
        std::fill_n(slot, n, UINT32_MAX);
        for (U j = 0; j < roots.size(); j++)
            slot[roots[j]] = j;
        auto cb = [queue commandBuffer];
        auto en = [cb computeCommandEncoder];
        auto launch = [&](U count) {
            [en dispatchThreadgroups:MTLSizeMake((count + 127) / 128, 1, 1)
                threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
        };
        [en setComputePipelineState:seed];
        [en setBuffer:slots offset:0 atIndex:0];
        [en setBuffer:a offset:0 atIndex:1];
        [en setBytes:shape length:sizeof(shape) atIndex:2];
        launch(n * width);
        [en setComputePipelineState:gather];
        [en setBuffer:graph offset:0 atIndex:0];
        [en setBytes:shape length:sizeof(shape) atIndex:3];
        for (U i = 0; i < hops; i++) {
            [en setBuffer:a offset:0 atIndex:1];
            [en setBuffer:b offset:0 atIndex:2];
            launch(n * width + wide * width * 128);
            std::swap(a, b);
        }
        [en setComputePipelineState:reduce];
        [en setBuffer:a offset:0 atIndex:0];
        [en setBuffer:out offset:0 atIndex:1];
        [en setBytes:shape length:sizeof(shape) atIndex:2];
        launch(n);
        [en endEncoding];
        [cb commit];
        return cb;
    }
    void collect(id<MTLCommandBuffer> cb) {
        [cb waitUntilCompleted];
        if (cb.status != MTLCommandBufferStatusCompleted) {
            NSLog(@"%@", cb.error);
            exit(3);
        }
        device_ms = (cb.GPUEndTime - cb.GPUStartTime) * 1000;
        memcpy(counts.data(), out.contents, counts.size() * 4);
    }
    void verify(const Vec &oracle) {
        auto read = buffer(oracle.size() * 4, true);
        auto cb = [queue commandBuffer];
        auto bl = [cb blitCommandEncoder];
        [bl copyFromBuffer:a sourceOffset:0 toBuffer:read destinationOffset:0 size:read.length];
        [bl endEncoding];
        finish(cb);
        assert(memcmp(oracle.data(), read.contents, read.length) == 0);
    }
};
