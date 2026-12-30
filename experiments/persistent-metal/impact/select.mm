#include "common.hpp"

// Give both devices the same hot-root cache. Query a different subset at
// each request. A packed row is 512 bytes; a posting is a 32-bit file ID.
struct Index {
    Vec matrix, offsets, postings, counts;
    explicit Index(const Graph &g) : matrix(g.n * 128), counts(g.n) {}
    void build(CPU &cpu, const Graph &g, const Vec &pool, U hops) {
        // Independent reverse traversals build the sparse CPU index.
        // Scratch is per worker and each worker owns a range of roots.
        std::vector<Vec> items(pool.size());
        run(workers, [&](U w) {
            auto &s = cpu.work[w];
            for (U j = w; j < pool.size(); j += workers) {
                auto &ids = items[j];
                U start = pool[j];
                ++s.epoch;
                ids.push_back(start);
                s.visited[start] = s.epoch;
                for (U step = 0, lo = 0; step < hops && lo < ids.size(); step++) {
                    U hi = ids.size();
                    while (lo < hi) {
                        U u = ids[lo++];
                        for (U k = g.inv[u]; k < g.inv[u + 1]; k++) {
                            U v = g.inv[g.n + 1 + k];
                            if (s.visited[v] == s.epoch)
                                continue;
                            s.visited[v] = s.epoch;
                            ids.push_back(v);
                        }
                    }
                }
            }
        });
        offsets = {0};
        for (auto &ids : items)
            offsets.push_back(offsets.back() + ids.size());
        postings.resize(offsets.back());
        for (U i = 0; i < pool.size(); i++)
            std::copy(items[i].begin(), items[i].end(), postings.begin() + offsets[i]);
    }
    void pack() {
        std::fill(matrix.begin(), matrix.end(), 0);
        for (U i = 0; i < 4096; i++)
            for (U j = offsets[i]; j < offsets[i + 1]; j++)
                matrix[postings[j] * 128 + i / 32] |= 1u << (i % 32);
    }
    void lists(CPU &cpu, const Vec &query, U team) {
        run(team, [&](U w) {
            auto &dst = cpu.work[w].counts;
            std::fill(dst.begin(), dst.end(), 0);
            for (U i = w; i < query.size(); i += team) {
                U r = query[i];
                for (U j = offsets[r]; j < offsets[r + 1]; j++)
                    dst[postings[j]]++;
            }
        });
        counts = cpu.work[0].counts;
        for (U w = 1; w < team; w++)
            for (U i = 0; i < counts.size(); i++)
                counts[i] += cpu.work[w].counts[i];
    }
    void packed(const Vec &query) {
        U mask[128] = {};
        for (U v : query)
            mask[v / 32] |= 1u << (v % 32);
        run(workers, [&](U w) {
            for (U i = counts.size() * w / workers; i < counts.size() * (w + 1) / workers; i++) {
                U sum = 0;
                for (U j = 0; j < 128; j++)
                    sum += __builtin_popcount(matrix[i * 128 + j] & mask[j]);
                counts[i] = sum;
            }
        });
    }
};
int main(int argc, char **argv) {
    @autoreleasepool {
        assert(argc == 2);
        setbuf(stdout, NULL);
        Graph g(argv[1]);
        CPU cpu(g.n);
        Metal gpu(g, 64);
        Index index(g);
        NSError *err = nil;
        auto src = [NSString stringWithContentsOfFile:@"select.metal"
                                             encoding:NSUTF8StringEncoding
                                                error:&err];
        auto lib = [gpu.dev newLibraryWithSource:src options:nil error:&err];
        if (!lib) {
            NSLog(@"%@", err);
            return 2;
        }
        auto state = [gpu.dev newComputePipelineStateWithFunction:[lib newFunctionWithName:@"query"]
                                                            error:&err];
        assert(state);
        Vec pool(g.hubs.begin(), g.hubs.begin() + 4096);
        Vec query(4096);
        std::mt19937 rng(42);
        puts("hops,roots,trial,pairs,lists1_ms,lists4_ms,bits4_ms,metal_ms,device_ms");
        for (U hops : {2, 8}) {
            double start = now();
            index.build(cpu, g, pool, hops);
            double built = now();
            index.pack();
            double packed = now();
            gpu.collect(gpu.submit(pool, hops));
            double resident = now();
            gpu.verify(index.matrix);
            fprintf(stderr,
                    "hops=%u cpu_postings_ms=%.4f cpu_pack_ms=%.4f metal_build_ms=%.4f "
                    "postings_bytes=%zu matrix_bytes=%zu\n",
                    hops, built - start, packed - built, resident - packed,
                    4 * (index.postings.size() + index.offsets.size()), 4 * index.matrix.size());
            for (U batch : {1, 32, 512, 2048})
                for (U trial = 0; trial < 22; trial++) {
                    @autoreleasepool {
                        query.resize(4096);
                        std::iota(query.begin(), query.end(), 0);
                        std::shuffle(query.begin(), query.end(), rng);
                        query.resize(batch);
                        double ms[4] = {}, device;
                        Vec results[4];
                        for (U j = 0; j < 4; j++) {
                            U method = (trial + j) % 4;
                            double t = now();
                            if (method == 0)
                                index.lists(cpu, query, 1);
                            if (method == 1)
                                index.lists(cpu, query, 4);
                            if (method == 2)
                                index.packed(query);
                            if (method == 3) {
                                U mask[128] = {};
                                for (U v : query)
                                    mask[v / 32] |= 1u << (v % 32);
                                auto cb = [gpu.queue commandBuffer];
                                auto en = [cb computeCommandEncoder];
                                [en setComputePipelineState:state];
                                [en setBuffer:gpu.a offset:0 atIndex:0];
                                [en setBytes:mask length:sizeof(mask) atIndex:1];
                                [en setBuffer:gpu.out offset:0 atIndex:2];
                                [en setBytes:&g.n length:4 atIndex:3];
                                [en dispatchThreadgroups:MTLSizeMake((g.n + 3) / 4, 1, 1)
                                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                                [en endEncoding];
                                gpu.finish(cb);
                                device = gpu.device_ms;
                                memcpy(index.counts.data(), gpu.out.contents, g.n * 4);
                            }
                            ms[method] = now() - t;
                            results[method] = index.counts;
                        }
                        Vec roots;
                        for (U slot : query)
                            roots.push_back(pool[slot]);
                        cpu.sparse(g, roots, hops);
                        for (auto &result : results)
                            assert(result == cpu.counts);
                        printf("%u,%u,%u,%llu,%.6f,%.6f,%.6f,%.6f,%.6f\n", hops, batch, trial,
                               std::accumulate(cpu.counts.begin(), cpu.counts.end(), 0ull), ms[0],
                               ms[1], ms[2], ms[3], device);
                    }
                }
        }
        puts("verified");
    }
}
