#pragma once
#include "compact.hpp"

// One writer, serialized with readers. Keep the published CSR immutable.
// A new private overlay replaces the previous one only after GPU validation.
struct Incremental {
  struct Overlay : Patch {
    U dirty = 0;
    Buffer table = nil;
    size_t bytes() const { return table.length; }
    size_t split() const { return dirty * sizeof(Range); }
  } current;
  GPU &base;
  uint64_t generation = 0;
  Pipeline check, adjust, enumerate;
  Buffer claims = nil, output = nil;
  Query previous[32] = {};
  U previousCount = 0, cached[32] = {};

  explicit Incremental(GPU &base) : base(base) {
    NSError *err = nil;
#ifdef GRAPH_LIVE
    NSString *source = [[NSString stringWithUTF8String:compact_src]
        stringByAppendingString:[NSString stringWithUTF8String:incremental_src]];
#else
    auto read = [&](NSString *name) {
      auto code = [NSString stringWithContentsOfFile:name
                                            encoding:NSUTF8StringEncoding
                                               error:&err];
      if (!code) {
        NSLog(@"%@", err);
        throw std::runtime_error("Metal pipeline unavailable");
      }
      return code;
    };
    NSString *source = [read(@"compact.metal")
        stringByAppendingString:read(@"incremental.metal")];
#endif
    auto lib = [base.device newLibraryWithSource:source options:nil error:&err];
    if (!lib) {
      NSLog(@"%@", err);
      throw std::runtime_error("Metal pipeline unavailable");
    }
    auto compile = [&](NSString *name) {
      NSError *error = nil;
      auto kernel = [base.device
          newComputePipelineStateWithFunction:[lib newFunctionWithName:name]
                                        error:&error];
      if (!kernel || kernel.maxTotalThreadsPerThreadgroup < 256) {
        NSLog(@"%@", error);
        throw std::runtime_error("Metal pipeline unavailable");
      }
      return kernel;
    };
    enumerate = compile(@"read_neighbors");
    check = compile(@"check_edits");
    adjust = compile(@"adjust_counts");
  }

  bool apply(uint64_t expected, const std::vector<Edit> &input) {
    if (expected != generation || expected == UINT64_MAX)
      return false;
    Overlay next;
    if (!next.prepare(current, base.n, base.m, input))
      return false;
    auto &ranges = next.ranges;
    auto &changes = next.changes;
    if (!next.net.empty()) {
      next.dirty = U(ranges.size());
      U words = U((next.split() + changes.size() * sizeof(Change)) / 4);
      next.table = base.buffer(words);
      Buffer stage = base.buffer(words, true);
      memcpy(stage.contents, ranges.data(), next.split());
      memcpy((uint8_t *)stage.contents + next.split(), changes.data(),
             changes.size() * sizeof(Change));
      Buffer invalid = base.buffer(1, true);
      *(U *)invalid.contents = 0;
      auto cmd = [base.queue commandBuffer];
      auto copy = [cmd blitCommandEncoder];
      [copy copyFromBuffer:stage
               sourceOffset:0
                   toBuffer:next.table
          destinationOffset:0
                       size:stage.length];
      [copy endEncoding];
      auto enc = [cmd computeCommandEncoder];
      [enc setComputePipelineState:check];
      [enc setBuffer:base.rows offset:0 atIndex:0];
      [enc setBuffer:base.adj offset:0 atIndex:1];
      [enc setBuffer:next.table offset:0 atIndex:2];
      [enc setBuffer:next.table offset:next.split() atIndex:3];
      U shape[] = {next.dirty, base.n};
      [enc setBytes:shape length:sizeof(shape) atIndex:4];
      [enc setBuffer:invalid offset:0 atIndex:5];
      dispatch(enc, next.dirty);
      finish(cmd);
      if (*(U *)invalid.contents)
        return false;
    }
    current = std::move(next);
    ++generation;
    return true;
  }

  bool count(uint64_t expected, const Query *q, U size, U *out) {
    if (expected != generation || !validQueries(base.n, q, size))
      return false;
    if (size != previousCount || memcmp(q, previous, size * sizeof(Query))) {
      base.count(q, size, cached);
      previousCount = size;
      memcpy(previous, q, size * sizeof(Query));
    }
    if (!current.dirty) {
      memcpy(out, cached, size * 4);
      return true;
    }
    memcpy(base.answers.contents, cached, size * 4);
    auto cmd = [base.queue commandBuffer];
    auto enc = [cmd computeCommandEncoder];
    [enc setComputePipelineState:adjust];
    [enc setBuffer:base.rows offset:0 atIndex:0];
    [enc setBuffer:base.adj offset:0 atIndex:1];
    [enc setBuffer:base.bits offset:0 atIndex:2];
    [enc setBuffer:current.table offset:0 atIndex:3];
    [enc setBuffer:current.table offset:current.split() atIndex:4];
    [enc setBytes:&current.dirty length:4 atIndex:5];
    [enc setBytes:q length:size * sizeof(Query) atIndex:6];
    [enc setBuffer:base.answers offset:0 atIndex:7];
    dispatch(enc, current.dirty, size);
    finish(cmd);
    memcpy(out, base.answers.contents, size * 4);
    return true;
  }

  bool neighbors(uint64_t expected, U node, bool reverse, U mask, Words &out) {
    if (expected != generation || node >= base.n)
      return false;
    auto [first, end] = current.row(node, reverse);
    if (!claims || claims.length < 4 * (end - first))
      claims = base.buffer(std::max(2u, end - first), true);
    if (!output)
      output = base.buffer(1024, true);
    for (;;) {
      memset(claims.contents, 0, 4 * (end - first));
      *(U *)base.answers.contents = 0;
      auto cmd = [base.queue commandBuffer];
      auto enc = [cmd computeCommandEncoder];
      U q[] = {node + reverse * base.n, mask, first, end},
        capacity = U(output.length / 4);
      [enc setComputePipelineState:enumerate];
      [enc setBuffer:base.rows offset:0 atIndex:0];
      [enc setBuffer:base.adj offset:0 atIndex:1];
      [enc setBuffer:current.dirty ? current.table : base.adj
              offset:current.split()
             atIndex:2];
      [enc setBuffer:claims offset:0 atIndex:3];
      [enc setBytes:q length:sizeof(q) atIndex:4];
      [enc setBytes:&capacity length:4 atIndex:5];
      [enc setBuffer:base.answers offset:0 atIndex:6];
      [enc setBuffer:output offset:0 atIndex:7];
      dispatch(enc, 256);
      finish(cmd);
      U size = *(U *)base.answers.contents;
      if (size > capacity) {
        output = base.buffer(size, true);
        continue;
      }
      out.assign((U *)output.contents, (U *)output.contents + size);
      std::sort(out.begin(), out.end());
      return true;
    }
  }
};
