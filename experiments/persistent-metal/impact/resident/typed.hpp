#pragma once
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <limits>
#include <map>
#include <stdexcept>
#include <tuple>
#include <vector>

using U = uint32_t;
using Words = std::vector<U>;
constexpr U idMask = (1u << 27) - 1;
constexpr U maxEdges = INT32_MAX / 2;
constexpr U maxEdits = 131072;
struct Query {
  U nodes, mask, incoming, outgoing;
};
struct Edit {
  U source, target, mask;
  int delta;
};
struct Change {
  U packed;
  int delta;
};
struct Range {
  U node, first, middle, end;
};
static_assert(sizeof(Change) == 8 && sizeof(Range) == 16 &&
              sizeof(Query) == 16);

inline bool validQueries(U n, const Query *q, U size) {
  if (!size || size > 32)
    return false;
  for (U i = 0; i < size; ++i)
    if (q[i].nodes != n || q[i].incoming > maxEdges || q[i].outgoing > maxEdges)
      return false;
  return true;
}

// The fixed ID space is the union of all nodes in a session. Each update
// specifies a signed multiset over typed edges, including duplicate edges.
// Serialize one row per changed node and two changes per net edge.
struct Patch {
  std::map<std::pair<U, U>, int> net;
  std::vector<Range> ranges;
  std::vector<Change> changes;

  bool prepare(const Patch &old, U n, U m, const std::vector<Edit> &input) {
    if (input.size() > maxEdits)
      return false;
    net = old.net;
    for (auto e : input) {
      if (e.source >= n || e.target >= n || __builtin_popcount(e.mask) != 1 ||
          !e.delta)
        return false;
      auto key =
          std::make_pair(e.source, e.target | (U(__builtin_ctz(e.mask)) << 27));
      int64_t sum = int64_t(net[key]) + e.delta;
      if (sum < -int64_t(m) || sum > maxEdges)
        return false;
      if (sum)
        net[key] = int(sum);
      else
        net.erase(key);
    }
    if (net.size() > maxEdits)
      return false;
    std::vector<std::tuple<U, bool, U, int>> updates;
    updates.reserve(net.size() * 2);
    int64_t added = 0;
    for (auto [k, delta] : net) {
      if (delta > 0)
        added += delta;
      auto [src, dst] = k;
      updates.emplace_back(src, false, dst, delta);
      updates.emplace_back(dst & idMask, true, (dst & ~idMask) | src, delta);
    }
    if (added > maxEdges - m)
      return false;
    std::sort(updates.begin(), updates.end());
    changes.reserve(updates.size());
    for (auto [node, reverse, edge, delta] : updates) {
      U i = U(changes.size());
      if (ranges.empty() || ranges.back().node != node)
        ranges.push_back({node, i, i, i});
      auto &r = ranges.back();
      if (!reverse)
        ++r.middle;
      ++r.end;
      changes.push_back({edge, delta});
    }
    return true;
  }
  std::pair<U, U> row(U v, bool reverse) const {
    auto r = std::lower_bound(ranges.begin(), ranges.end(), v,
                              [](Range r, U v) { return r.node < v; });
    if (r == ranges.end() || r->node != v)
      return {0, 0};
    return reverse ? std::make_pair(r->middle, r->end)
                   : std::make_pair(r->first, r->middle);
  }
};
