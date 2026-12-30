#include "compact.hpp"

int main(int argc, char **argv) {
  @autoreleasepool {
    if (argc != 2)
      return 2;
    NSData *idx = [NSData dataWithContentsOfFile:@(argv[1])
                                         options:NSDataReadingMappedIfSafe
                                           error:nil];
    if (idx.length < 16)
      return 2;
    auto p = (const U *)idx.bytes;
    U n = p[0], m = p[1], types = p[3];
    if (!n || n > (1u << 27) || !m || m > UINT32_MAX / 4 || !types ||
        types > 32 || idx.length < 16 + 4ULL * n + 16ULL * m)
      return 2;
    const U *edges = p + 4 + n;
    for (U i = 0; i < m; ++i)
      if (edges[i * 4] >= n || edges[i * 4 + 1] >= n ||
          __builtin_popcount(edges[i * 4 + 2]) != 1 ||
          U(__builtin_ctz(edges[i * 4 + 2])) >= types)
        return 2;
    GPU gpu(n, m);
    auto start = Clock::now();
    double pack, device, build;
    @autoreleasepool {
      auto stage = gpu.buffer(2 * m, true);
      auto packed = (Pair *)stage.contents;
      dispatch_apply(4, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0),
                     ^(size_t k) {
                       for (U j = m * k / 4; j < m * (k + 1) / 4; ++j)
                         packed[j] = {
                             edges[j * 4],
                             edges[j * 4 + 1] |
                                 (U(__builtin_ctz(edges[j * 4 + 2])) << 27)};
                     });
      pack = elapsed(start);
      start = Clock::now();
      device = gpu.build(stage);
      build = elapsed(start);
    }
    start = Clock::now();
    CPU cpu(edges, n, m);
    double cpuBuild = elapsed(start);
    printf("nodes=%u edges=%u upload=%llu resident=%llu pack_ms=%.3f "
           "build_ms=%.3f device_ms=%.3f cpu_build_ms=%.3f\n",
           n, m, 8ULL * m, 8ULL * (n + m) + 4 + gpu.bits.length, pack, build,
           device, cpuBuild);
    Query q[32];
    U expected[32], out[32];
    for (U i = 0; i < 32; ++i) {
      q[i] = {n, i % 2 ? ~0u : ~(1u << ((i / 2) % types)), 1 + i % 4,
              1 + (i / 4) % 4};
      expected[i] = cpu.count(q[i]);
    }
    Times singles, batches, host, hostBatch;
    for (U trial = 0; trial < 12; ++trial)
      @autoreleasepool {
        auto serial = [&] {
          for (U i = 0; i < 32; ++i) {
            double t = gpu.count(q + i, 1, out);
            if (*out != expected[i])
              abort();
            if (trial)
              singles.push_back(t);
          }
        };
        auto batch = [&] {
          double t = gpu.count(q, 32, out);
          if (memcmp(expected, out, sizeof(expected)))
            abort();
          if (trial)
            batches.push_back(t);
        };
        auto reference = [&] {
          auto t = Clock::now();
          for (U i = 0; i < 32; ++i) {
            auto at = Clock::now();
            if (cpu.count(q[i]) != expected[i])
              abort();
            if (trial)
              host.push_back(elapsed(at));
          }
          if (trial)
            hostBatch.push_back(elapsed(t));
        };
        if (trial % 2) {
          batch();
          reference();
          serial();
        } else {
          serial();
          reference();
          batch();
        }
      }
    // Independently exercise each type, empty/alternating masks and thresholds
    // that cross the 64-element boundary. Outside timed trials.
    for (U i = 0; i < 32; ++i)
      q[i] = {n, 1u << i, 1, 1};
    gpu.count(q, 32, out);
    for (U i = 0; i < 32; ++i)
      if (out[i] != cpu.count(q[i]))
        abort();
    U limits[] = {1, 2, 63, 64, 65, 127, 128, 129};
    for (U i = 0; i < 32; ++i)
      q[i] = {n, i < 8 ? 0u : (i < 16 ? 0x55555555u : 0xaaaaaaaau),
              i < 24 ? limits[i % 8] : 1, i < 24 ? 1 : limits[i % 8]};
    gpu.count(q, 32, out);
    for (U i = 0; i < 32; ++i)
      if (out[i] != cpu.count(q[i]))
        abort();
    cpu.verify(gpu);
    std::sort(singles.begin(), singles.end());
    printf("verified_both_directions=%u matched_queries=832 cpu_p50_ms=%.4f "
           "gpu_p50_ms=%.4f gpu_p95_ms=%.4f cpu_32_ms=%.4f gpu_32_ms=%.4f\n",
           m * 2, median(host), median(singles), singles[334],
           median(hostBatch), median(batches));
  }
}
