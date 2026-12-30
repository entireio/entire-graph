#include "incremental.hpp"
#include <fstream>
#include <sstream>

static void require(bool ok) {
  if (!ok) {
    fprintf(stderr, "incremental verification failed\n");
    abort();
  }
}

// Rebuild the edited graph independently from a flat list, preserving
// untouched edge order. Metadata offsets stay on the host.
static Words materialize(const U *edges, U n, U m,
                         const std::vector<Edit> &edits) {
  std::map<std::tuple<U, U, U>, int> remaining;
  std::vector<char> touched(n);
  for (auto e : edits) {
    remaining[{e.source, e.target, e.mask}] += e.delta;
    touched[e.source] = 1;
  }
  Words result;
  result.reserve(4ULL * m + 4 * edits.size());
  for (U i = 0; i < m; ++i) {
    const U *p = edges + 4 * i;
    if (touched[p[0]]) {
      auto it = remaining.find({p[0], p[1], p[2]});
      if (it != remaining.end() && it->second < 0) {
        ++it->second;
        continue;
      }
    }
    result.insert(result.end(), p, p + 4);
  }
  for (auto [key, count] : remaining) {
    require(count >= 0);
    auto [src, dst, mask] = key;
    for (int j = 0; j < count; ++j)
      result.insert(result.end(), {src, dst, mask, 0});
  }
  return result;
}

static void verify(Incremental &state, const CPU &before, const CPU &after) {
  auto &gpu = state.base;
  auto &overlay = state.current;
  Buffer data = overlay.table ? gpu.read(overlay.table) : nil;
  auto ranges = (const Range *)data.contents;
  auto changes =
      overlay.dirty ? (const Change *)(ranges + overlay.dirty) : nullptr;
  for (U dir = 0; dir < 2; ++dir) {
    U i = 0;
    for (U v = 0; v < gpu.n; ++v) {
      U row = v + dir * gpu.n;
      U a = before.rows[row], b = before.rows[row + 1], c = after.rows[row],
        d = after.rows[row + 1];
      if (i < overlay.dirty && ranges[i].node == v) {
        auto r = ranges[i++];
        std::map<U, int> diff;
        for (U j = a; j < b; ++j)
          ++diff[before.adj[j]];
        for (U j = dir ? r.middle : r.first; j < (dir ? r.end : r.middle); ++j)
          diff[changes[j].packed] += changes[j].delta;
        for (U j = c; j < d; ++j)
          --diff[after.adj[j]];
        for (auto [edge, value] : diff)
          require(value == 0);
      } else {
        require(b - a == d - c &&
                std::equal(before.adj.begin() + a, before.adj.begin() + b,
                           after.adj.begin() + c));
      }
    }
    require(i == overlay.dirty);
  }
}

static void checkNeighbors(Incremental &state, const CPU &after, U node,
                           bool reverse, U mask, Times &times) {
  Words got, expected;
  U v = node + reverse * state.base.n;
  for (U j = after.rows[v]; j < after.rows[v + 1]; ++j) {
    U item = after.adj[j];
    if ((mask >> (item >> 27)) & 1u)
      expected.push_back(item);
  }
  std::sort(expected.begin(), expected.end());
  auto start = Clock::now();
  require(state.neighbors(state.generation, node, reverse, mask, got));
  times.push_back(elapsed(start));
  require(got == expected);
}

static void benchmark(Incremental &state, const CPU &before, const U *edges,
                      const std::vector<Edit> &edits, const char *label) {
  auto &gpu = state.base;
  U n = gpu.n;
  auto changed = materialize(edges, n, gpu.m, edits);
  auto start = Clock::now();
  CPU after(changed.data(), n, U(changed.size() / 4));
  auto rebuild = elapsed(start);
  Query queries[32];
  U expected[32], original[32], out[32];
  for (U i = 0; i < 32; ++i) {
    queries[i] = {n, i < 8 ? ~0u : (i < 24 ? 1u << (i - 8) : ~(1u << (i - 24))),
                  1 + i % 2, 1 + (i / 2) % 2};
    expected[i] = after.count(queries[i]);
    original[i] = before.count(queries[i]);
  }
  auto undo = edits;
  for (auto &e : undo)
    e.delta = -e.delta;
  Times updates, counts, refresh, lookups;
  size_t bytes = 0;
  U dirty = 0;
  require(state.count(state.generation, queries, 32, out));
  require(!memcmp(out, original, sizeof(out)));
  for (int trial = 0; trial < 12; ++trial)
    @autoreleasepool {
      start = Clock::now();
      require(state.apply(state.generation, edits));
      double update = elapsed(start);
      start = Clock::now();
      require(state.count(state.generation, queries, 32, out));
      double count = elapsed(start);
      require(!memcmp(out, expected, sizeof(out)));
      if (!edits.empty()) {
        auto e = edits[trial % edits.size()];
        checkNeighbors(state, after, e.source, false, trial % 2 ? ~0u : e.mask,
                       lookups);
        checkNeighbors(state, after, e.target, true, trial % 2 ? ~0u : e.mask,
                       lookups);
      }
      if (trial) {
        updates.push_back(update);
        counts.push_back(count);
      }
      if (!trial) {
        Words ignored;
        require(!state.neighbors(state.generation - 1, 0, false, ~0u, ignored));
        require(!state.count(state.generation, queries, 0, out));
        require(!state.count(state.generation, queries, 33, out));
        dirty = state.current.dirty;
        bytes = state.current.bytes();
        verify(state, before, after);
        require(!state.apply(state.generation - 1, undo));
        require(!state.count(state.generation - 1, queries, 32, out));
        require(!state.apply(state.generation, {{n, 0, 1, 1}}));
        require(!state.apply(state.generation, {{0, 0, 3, 1}}));
        // Invalid negative multiplicity on an edge absent in the base.
        require(
            !state.apply(state.generation, {{0, 0, 1u << 31, -int(gpu.m)}}));
        require(state.count(state.generation, queries, 32, out));
        require(!memcmp(out, expected, sizeof(out)));
        // Exercise a *new* query mask against a nonempty generation.
        Query alternate = {n, 0xaaaaaaaa, 2, 1};
        require(state.count(state.generation, &alternate, 1, out));
        require(out[0] == after.count(alternate));
      }
      require(state.apply(state.generation, undo));
      require(state.current.bytes() == 0);
      require(state.count(state.generation, queries, 32, out));
      require(!memcmp(out, original, sizeof(out)));
      start = Clock::now();
      gpu.count(queries, 32, out);
      if (trial)
        refresh.push_back(elapsed(start));
      require(!memcmp(out, original, sizeof(out)));
    }
  if (!lookups.empty())
    printf("neighbor_p50_ms=%.4f ", median(lookups));
  U affected = 0;
  for (U i = 0; i < 32; ++i)
    affected += original[i] != expected[i];
  printf("%s edits=%zu dirty_nodes=%u upload_bytes=%zu cpu_rebuild_ms=%.4f "
         "gpu_update_p50_ms=%.4f gpu_adjust_32_p50_ms=%.4f "
         "base_scan_32_p50_ms=%.4f changed_answers=%u verified_edges=%zu "
         "generation=%llu\n",
         label, edits.size(), dirty, bytes, rebuild, median(updates),
         median(counts), median(refresh), affected, changed.size() / 4,
         (unsigned long long)state.generation);
}

int main(int argc, char **argv) {
  @autoreleasepool {
    if (argc < 2 || argc > 3)
      return 2;
    if (!MTLCreateSystemDefaultDevice()) {
      fprintf(stderr, "Metal unavailable\n");
      return 77;
    }
    NSData *idx = [NSData dataWithContentsOfFile:@(argv[1])
                                         options:NSDataReadingMappedIfSafe
                                           error:nil];
    if (idx.length < 16)
      return 2;
    auto p = (const U *)idx.bytes;
    U n = p[0], m = p[1];
    if (!n || !m || m > UINT32_MAX / 4 ||
        idx.length < 16 + 4ULL * n + 16ULL * m)
      return 2;
    auto edges = p + 4 + n;
    std::vector<Edit> edits;
    if (argc == 3) {
      std::ifstream in(argv[2]);
      if (!(in >> n) || n < p[0])
        return 2;
      while (in >> std::ws && !in.eof()) {
        Edit e;
        if (!(in >> e.source >> e.target >> e.mask >> e.delta) ||
            e.source >= n || e.target >= n || __builtin_popcount(e.mask) != 1 ||
            !e.delta || e.delta == INT32_MIN)
          return 2;
        edits.push_back(e);
      }
    }
    if (n > (1u << 27))
      return 2;
    GPU gpu(n, m);
    @autoreleasepool {
      auto stage = gpu.buffer(2 * m, true);
      auto pair = (Pair *)stage.contents;
      for (U i = 0; i < m; ++i) {
        auto e = edges + 4 * i;
        if (e[0] >= n || e[1] >= n || __builtin_popcount(e[2]) != 1)
          return 2;
        pair[i] = {e[0], e[1] | (U(__builtin_ctz(e[2])) << 27)};
      }
      gpu.build(stage);
    }
    CPU before(edges, n, m);
    Incremental state(gpu);
    state.generation = UINT64_MAX;
    require(!state.apply(UINT64_MAX, {}));
    state.generation = 0;
    require(state.apply(0, {}));
    require(state.current.bytes() == 0 && state.generation == 1);
    printf("base_nodes=%u base_edges=%u union_nodes=%u\n", p[0], m, n);
    if (argc == 3)
      benchmark(state, before, edges, edits, "source_edit");
    // Remove distinct occurrences, add repeated typed self loops and
    // change a target. Includes the top type bit and repeated removals.
    std::vector<Edit> batch;
    for (U i = 0; i < std::min(m, 1024u); ++i) {
      const U *e = edges + 4 * (uint64_t(i) * m / std::min(m, 1024u));
      batch.push_back({e[0], e[1], e[2], -1});
      batch.push_back({e[0], (e[1] + 1) % n, 1u << 31, 1});
    }
    batch.push_back({0, 0, 1u << 31, 2});
    benchmark(state, before, edges, batch, "controlled");
    // Two successive changes before reversion exercise delta composition.
    require(state.apply(state.generation, {{0, 0, 1u << 31, 2}}));
    require(state.apply(state.generation, {{0, 0, 1u << 31, -1}}));
    auto flat = materialize(edges, n, m, {{0, 0, 1u << 31, 1}});
    CPU combined(flat.data(), n, m + 1);
    verify(state, before, combined);
    require(state.apply(state.generation, {{0, 0, 1u << 31, -1}}));
    require(state.current.net.empty());
    before.verify(gpu);
    puts("verified");
  }
}
