#pragma once
#include "typed.hpp"
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <chrono>
#include <numeric>
#include <vector>

using Buffer = id<MTLBuffer>;
using Pipeline = id<MTLComputePipelineState>;
using Command = id<MTLCommandBuffer>;
using Clock = std::chrono::steady_clock;
using Times = std::vector<double>;
struct Pair {
  U src, dst;
};

static double elapsed(Clock::time_point start) {
  return std::chrono::duration<double, std::milli>(Clock::now() - start)
      .count();
}

static inline double median(Times samples) {
  std::sort(samples.begin(), samples.end());
  return samples.at(samples.size() / 2);
}

static void finish(Command cmd) {
  [cmd commit];
  [cmd waitUntilCompleted];
  if (cmd.status != MTLCommandBufferStatusCompleted) {
    NSLog(@"%@", cmd.error);
    throw std::runtime_error("Metal pipeline unavailable");
  }
}

static void dispatch(id<MTLComputeCommandEncoder> enc, U count, U batches = 1) {
  [enc dispatchThreadgroups:MTLSizeMake((count + 255) / 256, batches, 1)
      threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
  [enc endEncoding];
}

struct GPU {
  id<MTLDevice> device = MTLCreateSystemDefaultDevice();
  id<MTLCommandQueue> queue = [device newCommandQueue];
  Pipeline histogram, scan, add, scatter, query, blocks;
  Buffer rows, adj, answers, bits;
  U n, m;
  GPU(U n, U m) : n(n), m(m) {
    NSError *err = nil;
#ifdef GRAPH_LIVE
    auto source = [NSString stringWithUTF8String:compact_src];
#else
    auto source = [NSString stringWithContentsOfFile:@"compact.metal"
                                            encoding:NSUTF8StringEncoding
                                               error:&err];
#endif
    if (!source)
      throw std::runtime_error("missing Metal source");
    auto lib = [device newLibraryWithSource:source options:nil error:&err];
    if (!lib) {
      NSLog(@"%@", err);
      throw std::runtime_error("Metal pipeline unavailable");
    }
    auto compile = [&](NSString *name) {
      NSError *error = nil;
      auto p = [device
          newComputePipelineStateWithFunction:[lib newFunctionWithName:name]
                                        error:&error];
      if (!p || p.maxTotalThreadsPerThreadgroup < 256 ||
          p.threadExecutionWidth < 16) {
        NSLog(@"Unsupported pipeline %@ %@", name, error);
        throw std::runtime_error("Metal pipeline unavailable");
      }
      return p;
    };
    histogram = compile(@"histogram");
    scan = compile(@"local_scan");
    add = compile(@"add_base");
    scatter = compile(@"scatter_edges");
    blocks = compile(@"block_types");
    query = compile(@"count_compact");
    answers = buffer(32, true);
  }
  Buffer buffer(size_t words, bool shared = false) {
    auto b =
        [device newBufferWithLength:4 * words
                            options:shared ? MTLResourceStorageModeShared
                                           : MTLResourceStorageModePrivate];
    if (!b)
      throw std::runtime_error("Metal allocation failed");
    return b;
  }
  void prefix(Command cmd, Buffer a, U size) {
    U count = (size + 255) / 256;
    auto totals = buffer(count);
    auto pass = [&](Pipeline pipe) {
      auto enc = [cmd computeCommandEncoder];
      [enc setComputePipelineState:pipe];
      [enc setBuffer:a offset:0 atIndex:0];
      [enc setBuffer:totals offset:0 atIndex:1];
      [enc setBytes:&size length:4 atIndex:2];
      dispatch(enc, size);
    };
    pass(scan);
    if (count > 1) {
      prefix(cmd, totals, count);
      pass(add);
    }
  }
  double build(Buffer stage, bool resident = false) {
    rows = buffer(2 * n + 1);
    adj = buffer(2 * m);
    auto edges = resident ? stage : buffer(2 * m);
    auto cmd = [queue commandBuffer];
    auto blit = [cmd blitCommandEncoder];
    if (!resident) [blit copyFromBuffer:stage
             sourceOffset:0
                 toBuffer:edges
        destinationOffset:0
                     size:stage.length];
    [blit fillBuffer:rows range:NSMakeRange(0, rows.length) value:0];
    [blit endEncoding];
    auto pass = [&](Pipeline pipe) {
      U shape[] = {n, m};
      auto enc = [cmd computeCommandEncoder];
      [enc setComputePipelineState:pipe];
      [enc setBuffer:edges offset:0 atIndex:0];
      [enc setBuffer:rows offset:0 atIndex:1];
      [enc setBytes:shape length:sizeof(shape) atIndex:2];
      if (pipe == scatter)
        [enc setBuffer:adj offset:0 atIndex:3];
      dispatch(enc, m);
    };
    pass(histogram);
    prefix(cmd, rows, 2 * n + 1);
    pass(scatter);
    U entries = 2 * m;
    U count = (entries + 63) / 64;
    bits = buffer(count);
    auto enc = [cmd computeCommandEncoder];
    [enc setComputePipelineState:blocks];
    [enc setBuffer:adj offset:0 atIndex:0];
    [enc setBuffer:bits offset:0 atIndex:1];
    [enc setBytes:&entries length:sizeof(entries) atIndex:2];
    dispatch(enc, count);
    finish(cmd);
    return (cmd.GPUEndTime - cmd.GPUStartTime) * 1e3;
  }
  double count(const Query *q, U size, U *out) {
    auto start = Clock::now();
    memset(answers.contents, 0, 4 * size);
    auto cmd = [queue commandBuffer];
    auto enc = [cmd computeCommandEncoder];
    [enc setComputePipelineState:query];
    [enc setBuffer:rows offset:0 atIndex:0];
    [enc setBuffer:adj offset:0 atIndex:1];
    [enc setBytes:q length:size * sizeof(Query) atIndex:2];
    [enc setBuffer:answers offset:0 atIndex:3];
    [enc setBuffer:bits offset:0 atIndex:4];
    dispatch(enc, n, size);
    finish(cmd);
    memcpy(out, answers.contents, 4 * size);
    return elapsed(start);
  }
  Buffer read(Buffer source) {
    auto dest = buffer(source.length / 4, true);
    auto cmd = [queue commandBuffer];
    auto blit = [cmd blitCommandEncoder];
    [blit copyFromBuffer:source
             sourceOffset:0
                 toBuffer:dest
        destinationOffset:0
                     size:dest.length];
    [blit endEncoding];
    finish(cmd);
    return dest;
  }
};

// Independent CPU build preserves the original ordinals within each row.
// Atomic scatter on the GPU promises a multiset, so compare sorted copies.
struct CPU {
  Words rows, adj;
  CPU(const U *edges, U n, U m) : rows(2 * n + 1), adj(2 * m) {
    // Assign one direction to each worker. Neither cursor array overlaps.
    U *offset = rows.data(), *dest = adj.data();
    dispatch_apply(
        2, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^(size_t k) {
          U *ends = offset + k * n + 1;
          for (U i = 0; i < m; ++i)
            ++ends[edges[4 * i + k]];
          U base = k * m;
          Words cursor(n);
          for (U v = 0; v < n; ++v) {
            cursor[v] = base;
            base += ends[v];
            ends[v] = base;
          }
          for (U i = 0; i < m; ++i) {
            U kind = U(__builtin_ctz(edges[4 * i + 2])) << 27;
            dest[cursor[edges[4 * i + k]]++] = kind | edges[4 * i + 1 - k];
          }
        });
  }
  U count(Query q) const {
    const U *offset = rows.data(), *edge = adj.data();
    constexpr U workers = 4;
    U totals[workers] = {}, *dst = totals;
    dispatch_apply(
        workers, dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0),
        ^(size_t k) {
          U total = 0;
          auto matches = [&](U begin, U end, U threshold) {
            if (!threshold || q.mask == ~0u)
              return true;
            for (U i = begin; i < end; ++i)
              if (((q.mask >> (edge[i] >> 27)) & 1u) && --threshold == 0)
                return true;
            return false;
          };
          for (U v = q.nodes * k / workers; v < q.nodes * (k + 1) / workers;
               ++v) {
            U a = offset[v], b = offset[v + 1], c = offset[q.nodes + v],
              d = offset[q.nodes + v + 1];
            total += b - a >= q.outgoing && d - c >= q.incoming &&
                     matches(a, b, q.outgoing) && matches(c, d, q.incoming);
          }
          dst[k] = total;
        });
    return std::accumulate(totals, totals + workers, 0u);
  }
  void verify(GPU &gpu) {
    auto offsets = gpu.read(gpu.rows), values = gpu.read(gpu.adj);
    if (memcmp(rows.data(), offsets.contents, offsets.length))
      abort();
    U *other = (U *)values.contents;
    for (size_t v = 1; v < rows.size(); ++v) {
      U a = rows[v - 1], b = rows[v];
      if (b - a < 2)
        continue;
      std::sort(adj.data() + a, adj.data() + b);
      std::sort(other + a, other + b);
    }
    if (memcmp(adj.data(), other, values.length))
      abort();
  }
};
