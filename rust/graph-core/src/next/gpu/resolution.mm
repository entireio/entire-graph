#include "gpu.h"
#include "resolution_metal.h"
#include <cstdint>
#include <cstring>

namespace {
id<MTLLibrary> library() {
  static id<MTLLibrary> lib = [graph_device()
      newLibraryWithSource:[NSString
                               stringWithUTF8String:graph_resolution_metal]
                   options:nil
                     error:nil];
  return lib;
}

id<MTLComputePipelineState> pipeline(NSString *name) {
  auto fn = [library() newFunctionWithName:name];
  return fn ? [graph_device() newComputePipelineStateWithFunction:fn error:nil]
            : nil;
}

id<MTLBuffer> input(const void *data, size_t bytes) {
  if (!bytes || bytes > graph_device().maxBufferLength)
    return nil;
  return [graph_device() newBufferWithBytes:data
                                     length:bytes
                                    options:MTLResourceStorageModeShared];
}

id<MTLBuffer> output(size_t bytes) {
  if (!bytes || bytes > graph_device().maxBufferLength)
    return nil;
  return [graph_device() newBufferWithLength:bytes
                                     options:MTLResourceStorageModeShared];
}

bool run(id<MTLComputePipelineState> pipe, id<MTLBuffer> a, id<MTLBuffer> b,
         id<MTLBuffer> c, id<MTLBuffer> result, uint32_t n, void *dest) {
  if (!pipe || !a || !b || !c || !result || !n)
    return false;
  auto cmd = [graph_queue() commandBuffer];
  auto enc = [cmd computeCommandEncoder];
  if (!enc)
    return false;
  [enc setComputePipelineState:pipe];
  [enc setBuffer:a offset:0 atIndex:0];
  [enc setBuffer:b offset:0 atIndex:1];
  [enc setBuffer:c offset:0 atIndex:2];
  [enc setBuffer:result offset:0 atIndex:3];
  [enc setBytes:&n length:sizeof(n) atIndex:4];
  NSUInteger width = MIN(256u, pipe.maxTotalThreadsPerThreadgroup);
  [enc dispatchThreadgroups:MTLSizeMake((n + width - 1) / width, 1, 1)
      threadsPerThreadgroup:MTLSizeMake(width, 1, 1)];
  [enc endEncoding];
  [cmd commit];
  [cmd waitUntilCompleted];
  if (cmd.status != MTLCommandBufferStatusCompleted)
    return false;
  memcpy(dest, result.contents, result.length);
  return true;
}
} // namespace

extern "C" bool graph_member_owners(const uint32_t *ranges, size_t buckets,
                                    const uint32_t *types, size_t ntypes,
                                    const uint32_t *queries, uint32_t n,
                                    uint32_t *dest) {
  @autoreleasepool {
    if (8ull * (buckets + ntypes) + 20ull * n >
        graph_device().recommendedMaxWorkingSetSize / 8)
      return false;
    static auto pipe = pipeline(@"member_owners");
    return run(pipe, input(ranges, 8 * buckets), input(types, 8 * ntypes),
               input(queries, 16ull * n), output(4ull * n), n, dest);
  }
}

// Return one retained immutable table. The CPU owns candidate ordering and
// the global pair cap, then calls back with the exact pairs and releases it.
extern "C" void *graph_sketch_bands(const uint64_t *sigs, uint32_t n,
                                    uint64_t *dest, uint32_t *matches,
                                    uint32_t words) {
  @autoreleasepool {
    static auto pipe = pipeline(@"sketch_bands");
    // Shared staging and keys, private signatures and bitsets, readback.
    if (!pipe || !n || n > UINT32_MAX / 512 || !words ||
        1152ull * n + 192ull * words >
            graph_device().recommendedMaxWorkingSetSize / 8)
      return nullptr;
    auto staging = input(sigs, 512ull * n);
    auto result = output(128ull * n);
    auto slots =
        [graph_device() newBufferWithLength:128ull * words
                                    options:MTLResourceStorageModePrivate];
    auto dup = output(64ull * words);
    if (!slots || !dup || !staging || !result)
      return nullptr;
    auto table =
        [graph_device() newBufferWithLength:staging.length
                                    options:MTLResourceStorageModePrivate];
    auto cmd = [graph_queue() commandBuffer];
    if (!table || !cmd)
      return nullptr;
    auto blit = [cmd blitCommandEncoder];
    if (!blit)
      return nullptr;
    [blit fillBuffer:slots range:NSMakeRange(0, slots.length) value:0];
    [blit copyFromBuffer:staging
             sourceOffset:0
                 toBuffer:table
        destinationOffset:0
                     size:staging.length];
    [blit endEncoding];
    auto enc = [cmd computeCommandEncoder];
    if (!enc)
      return nullptr;
    [enc setComputePipelineState:pipe];
    [enc setBuffer:slots offset:0 atIndex:3];
    [enc setBytes:&words length:sizeof(words) atIndex:4];
    [enc setBuffer:table offset:0 atIndex:0];
    [enc setBuffer:result offset:0 atIndex:1];
    [enc setBytes:&n length:sizeof(n) atIndex:2];
    NSUInteger width = MIN(256u, pipe.maxTotalThreadsPerThreadgroup);
    [enc dispatchThreadgroups:MTLSizeMake((16ull * n + width - 1) / width, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(width, 1, 1)];
    [enc endEncoding];
    auto copy = [cmd blitCommandEncoder];
    if (!copy)
      return nullptr;
    [copy copyFromBuffer:slots
             sourceOffset:dup.length
                 toBuffer:dup
        destinationOffset:0
                     size:dup.length];
    [copy endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted)
      return nullptr;
    memcpy(dest, result.contents, result.length);
    memcpy(matches, dup.contents, dup.length);
    return (__bridge_retained void *)table;
  }
}

extern "C" bool graph_sketch_scores(void *handle, const uint32_t *pairs,
                                    uint32_t n, uint8_t *dest) {
  @autoreleasepool {
    static auto pipe = pipeline(@"sketch_scores");
    auto table = (__bridge id<MTLBuffer>)handle;
    if (table.length + 9ull * n >
        graph_device().recommendedMaxWorkingSetSize / 8)
      return false;
    auto indices = input(pairs, 8ull * n);
    auto result = output(n);
    if (!pipe || !table || !indices || !result || !n)
      return false;
    auto cmd = [graph_queue() commandBuffer];
    auto enc = [cmd computeCommandEncoder];
    if (!enc)
      return false;
    [enc setComputePipelineState:pipe];
    [enc setBuffer:table offset:0 atIndex:0];
    [enc setBuffer:indices offset:0 atIndex:1];
    [enc setBuffer:result offset:0 atIndex:2];
    [enc setBytes:&n length:sizeof(n) atIndex:3];
    [enc dispatchThreadgroups:MTLSizeMake(n, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(pipe.threadExecutionWidth, 1, 1)];
    [enc endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted)
      return false;
    memcpy(dest, result.contents, result.length);
    return true;
  }
}

extern "C" void graph_release_sketches(void *handle) {
  (void)(__bridge_transfer id<MTLBuffer>)handle;
}
