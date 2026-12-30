#include "common.hpp"

// Start a single command buffer for the most expensive roots. No file is
// assigned twice. The reduced counts can be combined by integer addition.
static U hybrid(const Graph &g, CPU &cpu, Metal &gpu, const Vec &roots, U hops, bool cpuOnly) {
    auto &cost = (hops == 2) ? g.cost2 : g.cost4;
    Vec hot, rest;
    uint64_t total = 0;
    for (U v : roots) {
        if (cost[v] >= g.n / 32) {
            hot.push_back(v);
            total += cost[v];
        } else
            rest.push_back(v);
    }
    if (total < 6 * g.n) {
        cpu.sparse(g, roots, hops);
        return 0;
    }
    if (cpuOnly) {
        // Same selection, CPU only. Only one worker pool is used at a time.
        cpu.grouped(g, hot, hops);
        if (!rest.empty()) {
            Vec saved = cpu.counts;
            cpu.sparse(g, rest, hops);
            for (U v = 0; v < g.n; v++)
                cpu.counts[v] += saved[v];
        }
        return hot.size();
    }
    auto cb = gpu.submit(hot, hops);
    if (!rest.empty())
        cpu.sparse(g, rest, hops);
    gpu.collect(cb);
    if (rest.empty())
        cpu.counts = gpu.counts;
    else
        for (U v = 0; v < g.n; v++)
            cpu.counts[v] += gpu.counts[v];
    return hot.size();
}

int main(int argc, char **argv) {
    @autoreleasepool {
        assert(argc == 4);
        setbuf(stdout, NULL);
        Graph g(argv[1]);
        CPU cpu(g.n);
        Metal gpu(g, (U)std::stoul(argv[3]));
        std::mt19937 rng(29);
        Vec changed;
        std::ifstream in(argv[2]);
        for (U v; in >> v;) {
            assert(v < g.n);
            changed.push_back(v);
        }
        std::sort(changed.begin(), changed.end());
        assert(changed.size() > 0 && changed.size() <= 4096);
        assert(std::adjacent_find(changed.begin(), changed.end()) == changed.end());
        puts("distribution,roots,hops,trial,reached_pairs,gpu_roots,bfs_ms,frontier_ms,packed_ms,"
             "split_ms,hybrid_ms,metal_ms,device_ms");
        for (U dist = 0; dist < 3; dist++)
            for (U hops : {2, 8})
                for (U batch : {1, 32, 512, 4096}) {
                    if (dist == 2 && batch != 1)
                        continue;
                    U size = dist == 2 ? changed.size() : batch;
                    Vec oracle(g.n * ((size + 31) / 32));
                    for (U trial = 0; trial < 12; trial++) {
                        @autoreleasepool {
                            Vec roots = dist == 2 ? changed : g.hubs;
                            if (dist == 0)
                                std::shuffle(roots.begin(), roots.end(), rng);
                            roots.resize(size);
                            if (dist == 1)
                                std::shuffle(roots.begin(), roots.end(), rng);
                            double ms[6] = {}, device = 0;
                            U hot = 0;
                            Vec results[6];
                            for (U j = 0; j < 6; j++) {
                                U method = (trial + j) % 6;
                                double t = now();
                                if (method == 0)
                                    cpu.sparse(g, roots, hops);
                                if (method == 1)
                                    cpu.grouped(g, roots, hops);
                                if (method == 2)
                                    cpu.dense(g, roots, hops);
                                if (method == 3 || method == 4)
                                    hot = hybrid(g, cpu, gpu, roots, hops, method == 3);
                                if (method == 5) {
                                    gpu.collect(gpu.submit(roots, hops));
                                    device = gpu.device_ms;
                                }
                                ms[method] = now() - t;
                                results[method] = method == 5 ? gpu.counts : cpu.counts;
                                if (method == 5 && (trial == 0 || trial == 11)) {
                                    std::fill(oracle.begin(), oracle.end(), 0);
                                    cpu.sparse(g, roots, hops, oracle.data());
                                    gpu.verify(oracle);
                                }
                            }
                            for (U i = 1; i < 6; i++)
                                assert(results[0] == results[i]);
                            if (trial == 0 || trial == 11)
                                assert(std::equal(oracle.begin(), oracle.end(), cpu.a.begin()));
                            printf("%s,%u,%u,%u,%llu,%u,%.6f,%.6f,%.6f,%.6f,%.6f,%.6f,%.6f\n",
                                   dist == 0 ? "uniform" : (dist == 1 ? "hubs" : "release"), size,
                                   hops, trial,
                                   std::accumulate(results[0].begin(), results[0].end(), 0ull), hot,
                                   ms[0], ms[1], ms[2], ms[3], ms[4], ms[5], device);
                        }
                    }
                }
        puts("verified");
    }
}
