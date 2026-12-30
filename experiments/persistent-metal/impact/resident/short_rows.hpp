#pragma once

#include "typed.hpp"

// Two bit planes store the row length saturated at 3. One and two-edge
// rows have a packed payload, larger rows remain exclusively on Metal.
class ShortRows {
  struct Block {
    uint64_t lo = 0, hi = 0;
    U first = 0;
    uint64_t large() const { return lo & hi; }
    U before(uint64_t mask) const {
      mask &= ~large();
      return __builtin_popcountll(lo & mask) +
             2 * __builtin_popcountll(hi & mask);
    }
    void mark(uint64_t bit) {
      if (large() & bit)
        return;
      hi |= lo & bit;
      lo ^= bit;
    }
  };
  std::vector<Block> blocks;
  Words payload;

public:
  void build(U n, U m, const U *edges) {
    // Optional optimization. Keep memory bounded even if the input asks
    // to reserve millions of empty slots for future nodes.
    constexpr size_t budget = 32 << 20;
    const size_t count = (2ull * n + 63) / 64;
    if (n > idMask || count * sizeof(Block) > budget)
      return;
    blocks.resize(count);
    auto mark = [&](U row) {
      Block &b = blocks[row / 64];
      const auto bit = 1ull << (row % 64);
      b.mark(bit);
    };
    for (U i = 0; i < m; ++i) {
      mark(edges[4 * i]);
      mark(n + edges[4 * i + 1]);
    }
    U entries = 0;
    for (auto &b : blocks) {
      b.first = entries;
      entries += b.before(~0ull);
    }
    if (count * sizeof(Block) + sizeof(U) * entries > budget) {
      std::vector<Block>().swap(blocks);
      return;
    }
    // No node can use the all-ones ID at this size.
    payload.assign(entries, UINT32_MAX);
    auto save = [&](U v, U edge) {
      const Block &b = blocks[v / 64];
      const auto bit = 1ull << (v % 64);
      if (b.large() & bit)
        return;
      auto i = b.first + b.before(bit - 1);
      if (payload[i] == UINT32_MAX)
        payload[i] = edge;
      else {
        payload[i + 1] = std::max(payload[i], edge);
        payload[i] = std::min(payload[i], edge);
      }
    };
    for (U i = 0; i < m; ++i) {
      const U *p = edges + 4 * i;
      U kind = U(__builtin_ctz(p[2])) << 27;
      save(p[0], kind | p[1]);
      save(n + p[1], kind | p[0]);
    }
  }

  bool lookup(U row, U mask, Words &out) const {
    if (blocks.empty())
      return false;
    const auto &b = blocks[row / 64];
    const auto bit = 1ull << (row % 64);
    if (b.large() & bit)
      return false;
    out.clear();
    const U length = b.before(bit);
    const U start = b.first + b.before(bit - 1);
    for (U i = 0; i < length; ++i) {
      U entry = payload[start + i];
      if ((mask >> (entry >> 27)) & 1u)
        out.push_back(entry);
    }
    return true;
  }

  size_t bytes() const {
    return blocks.capacity() * sizeof(Block) + payload.capacity() * sizeof(U);
  }
};
