#include "typed.hpp"
#include <charconv>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <numeric>
#include <sstream>
#include <string>

#ifdef __OBJC__
#include "incremental.hpp"
#include "short_rows.hpp"

// On auto, retain a bounded directory of trivial rows. A row touched by
// the current overlay must consult Metal until it reverts to its base.
struct Adaptive : Incremental {
  using Incremental::Incremental;
  ShortRows shortRows;
  bool neighbors(uint64_t expected, U node, bool reverse, U mask, Words &out) {
    if (expected != generation || node >= base.n)
      return false;
    auto [first, end] = current.row(node, reverse);
    if (first == end && shortRows.lookup(node + reverse * base.n, mask, out))
      return true;
    return Incremental::neighbors(expected, node, reverse, mask, out);
  }
};
#endif

// Portable CPU resident CSR for small graphs and machines without Metal.
struct LocalCPU {
  U n, m;
  Words rows, adj;
  Patch current;
  uint64_t generation = 0;
  Query previous[32] = {};
  U cached[32] = {}, previousCount = 0;
  LocalCPU(U n, U m, const U *edges) : n(n), m(m), rows(2 * n + 1), adj(2 * m) {
    for (U i = 0; i < m; ++i) {
      ++rows[edges[4 * i] + 1];
      ++rows[n + edges[4 * i + 1] + 1];
    }
    std::partial_sum(rows.begin(), rows.end(), rows.begin());
    auto cursor = rows;
    for (U i = 0; i < m; ++i) {
      auto p = edges + i * 4;
      U tag = U(__builtin_ctz(p[2])) << 27;
      adj[cursor[p[0]]++] = p[1] | tag;
      adj[cursor[n + p[1]]++] = p[0] | tag;
    }
  }
  bool apply(uint64_t expected, const std::vector<Edit> &edits) {
    if (expected != generation || expected == UINT64_MAX)
      return false;
    Patch next;
    if (!next.prepare(current, n, m, edits))
      return false;
    for (auto [key, delta] : next.net) {
      if (delta >= 0)
        continue;
      auto [node, edge] = key;
      if (std::count(adj.begin() + rows[node], adj.begin() + rows[node + 1],
                     edge) < -delta)
        return false;
    }
    current = std::move(next);
    ++generation;
    return true;
  }
  bool matches(U v, U mask, int minimum) const {
    if (minimum <= 0)
      return true;
    U begin = rows[v], end = rows[v + 1];
    if (end - begin < U(minimum))
      return false;
    if (mask == ~0u)
      return true;
    for (U i = begin; i < end; ++i)
      if (((mask >> (adj[i] >> 27)) & 1u) && !--minimum)
        return true;
    return false;
  }
  bool count(uint64_t expected, const Query *q, U size, U *out) {
    if (expected != generation || !validQueries(n, q, size))
      return false;
    bool miss =
        previousCount != size || memcmp(previous, q, size * sizeof(Query));
    if (miss) {
      previousCount = size;
      memcpy(previous, q, size * sizeof(Query));
    }
    for (U i = 0; i < size; ++i) {
      auto query = q[i];
      auto hit = [&](U v, int inc = 0, int out = 0) {
        return matches(v, query.mask, int(query.outgoing) - out) &&
               matches(v + n, query.mask, int(query.incoming) - inc);
      };
      if (miss) {
        cached[i] = 0;
        for (U v = 0; v < n; ++v)
          cached[i] += hit(v);
      }
      int total = cached[i];
      for (auto r : current.ranges) {
        int incoming = 0, outgoing = 0;
        for (U j = r.first; j < r.end; ++j) {
          auto e = current.changes[j];
          if ((query.mask >> (e.packed >> 27)) & 1u)
            (j < r.middle ? outgoing : incoming) += e.delta;
        }
        total += int(hit(r.node, incoming, outgoing)) - int(hit(r.node));
      }
      out[i] = U(total);
    }
    return true;
  }
  bool neighbors(uint64_t expected, U node, bool reverse, U mask,
                 Words &out) const {
    if (expected != generation || node >= n)
      return false;
    U v = node + n * reverse;
    auto [first, end] = current.row(node, reverse);
    std::map<U, int> freq;
    for (U i = rows[v]; i < rows[v + 1]; ++i)
      ++freq[adj[i]];
    for (U i = first; i < end; ++i) {
      auto e = current.changes[i];
      freq[e.packed] += e.delta;
    }
    out.clear();
    for (auto [edge, count] : freq)
      if ((mask >> (edge >> 27)) & 1u)
        out.insert(out.end(), count, edge);
    return true;
  }
};

template <class T> static bool number(const std::string &token, T &out) {
  auto end = token.data() + token.size();
  auto parsed = std::from_chars(token.data(), end, out);
  return parsed.ec == std::errc{} && parsed.ptr == end;
}
template <class... T> static bool fields(std::istream &in, T &...out) {
  std::string s;
  return ((bool(in >> s) && number(s, out)) && ...) && !(in >> s);
}

template <class State>
static bool request(State &state, U n, const std::string &line) {
  std::istringstream in(line);
  std::string op;
  in >> op;
  if (op == "quit")
    return false;
  if (op == "status") {
    std::cout << "ok " << state.generation << '\n';
    return true;
  }
  uint64_t generation;
  U size;
  if (op == "neighbors") {
    U node, mask;
    std::string a, b, dir;
    Words out;
    if ((in >> a >> b >> dir) && number(a, generation) && number(b, node) &&
        (dir == "in" || dir == "out") && fields(in, mask) &&
        state.neighbors(generation, node, dir == "in", mask, out)) {
      std::cout << "ok " << state.generation << ' ' << out.size();
      for (U edge : out)
        std::cout << ' ' << (edge & idMask) << ':' << (1u << (edge >> 27));
      std::cout << '\n';
      return true;
    }
  } else if ((op == "apply" || op == "count") && fields(in, generation, size)) {
    if (size > maxEdits) {
      std::cout << "error batch_too_large\n";
      return false;
    }
    bool valid = true;
    std::string part;
    std::vector<Edit> edits;
    Query q[32] = {};
    U out[32];
    for (U i = 0; i < size; ++i) {
      if (!std::getline(std::cin, part)) {
        std::cout << "error truncated\n";
        return false;
      }
      std::istringstream row(part);
      if (op == "apply") {
        Edit e = {};
        valid &= fields(row, e.source, e.target, e.mask, e.delta);
        edits.push_back(e);
      } else if (i < 32) {
        q[i].nodes = n;
        valid &= fields(row, q[i].mask, q[i].incoming, q[i].outgoing);
      }
    }
    if (valid && op == "apply" && state.apply(generation, edits)) {
      std::cout << "ok " << state.generation << '\n';
      return true;
    }
    if (valid && op == "count" && state.count(generation, q, size, out)) {
      std::cout << "ok " << state.generation;
      for (U i = 0; i < size; ++i)
        std::cout << ' ' << out[i];
      std::cout << '\n';
      return true;
    }
  }
  std::cout << "error rejected " << state.generation << '\n';
  return true;
}

template <class State>
static int serve(State &state, U n, U m, const char *backend) {
  std::cout << "ready " << backend << ' ' << n << ' ' << m << std::endl;
  std::string line;
  while (std::getline(std::cin, line)) {
#ifdef __OBJC__
    @autoreleasepool
#endif
    {
      if (!request(state, n, line))
        break;
      std::cout.flush();
    }
  }
  return 0;
}

static int run(int argc, char **argv) {
  if (argc < 2 || argc > 3)
    return 2;
  std::string mode =
      getenv("ENTIRE_GRAPH_GPU") ? getenv("ENTIRE_GRAPH_GPU") : "auto";
  if (mode != "auto" && mode != "cpu" && mode != "metal")
    return 2;
  std::ifstream file(argv[1], std::ios::binary | std::ios::ate);
  U header[4] = {};
  auto length = file.tellg();
  if (!file.seekg(0) || !file.read((char *)header, sizeof(header)))
    return 2;
  U n = header[0], m = header[1];
  if ((argc == 3 && (!number(argv[2], n) || n < header[0])) || n > idMask + 1 ||
      m > maxEdges || header[3] > 32 || length < 0 ||
      uint64_t(length) < 16 + 4ull * header[0] + 16ull * m)
    return 2;
  Words edges(4 * m);
  file.seekg(4ull * header[0], std::ios::cur);
  if (m && !file.read((char *)edges.data(), 16ull * m))
    return 2;
  for (U i = 0; i < m; ++i) {
    auto e = edges.data() + i * 4;
    if (e[0] >= header[0] || e[1] >= header[0] ||
        __builtin_popcount(e[2]) != 1 || U(__builtin_ctz(e[2])) >= header[3])
      return 2;
  }
#ifdef __OBJC__
  if (m && (mode == "metal" || (mode == "auto" && m >= 1000000))) {
    auto d = MTLCreateSystemDefaultDevice();
    if (d && d.maxBufferLength >= 8ull * std::max(n, m) + 4 &&
        d.recommendedMaxWorkingSetSize >= 16ull * n + 40ull * m) {
      bool serving = false;
      try {
        GPU gpu(n, m);
        if (!gpu.queue)
          throw std::runtime_error("Metal queue unavailable");
        Adaptive session(gpu);
        @autoreleasepool {
          auto stage = gpu.buffer(2 * m, true);
          Pair *packed = (Pair *)stage.contents;
          for (U i = 0; i < m; ++i) {
            auto p = edges.data() + 4 * i;
            packed[i] = {p[0], p[1] | (U(__builtin_ctz(p[2])) << 27)};
          }
          gpu.build(stage);
        }
        if (mode == "auto") {
          session.shortRows.build(n, m, edges.data());
          if (getenv("ENTIRE_GRAPH_GPU_TRACE"))
            std::cerr << "graph-gpu short_rows_bytes="
                      << session.shortRows.bytes() << '\n';
        }
        serving = true;
        Words().swap(edges);
        return serve(session, n, m, "metal");
      } catch (const std::exception &err) {
        if (serving)
          throw;
        std::cerr << err.what() << ", using CPU\n";
      }
    }
  }
#endif
  LocalCPU cpu(n, m, edges.data());
  Words().swap(edges);
  return serve(cpu, n, m, "cpu");
}

#ifndef GRAPH_LIVE
int main(int argc, char **argv) {
  try {
#ifdef __OBJC__
    @autoreleasepool
#endif
    {
      return run(argc, argv);
    }
  } catch (const std::exception &err) {
    std::cerr << err.what() << '\n';
    return 1;
  }
}
#endif
