#include "gpu.h"
#include "source_metal.h"
#include <cstdint>
#include <cstring>
#include <new>

namespace {
id<MTLComputePipelineState> source_pipeline() {
  static id<MTLComputePipelineState> pipeline =
      []() -> id<MTLComputePipelineState> {
    auto source = [NSString stringWithUTF8String:graph_source_metal];
    auto lib = [graph_device() newLibraryWithSource:source
                                            options:nil
                                              error:nil];
    auto fn = [lib newFunctionWithName:@"source_imports"];
    return fn ? [graph_device() newComputePipelineStateWithFunction:fn
                                                              error:nil]
              : nil;
  }();
  return pipeline;
}

struct Source {
  const uint8_t *bytes;
  uint32_t length, mode, output;
};
using U = uint32_t;
struct Span {
  U first, length, mode, output;
};
struct Tile {
  U file, first;
};
// Owned by one inventory request. The next batch can reuse a buffer
// only after the previous command has completed and copied out results.
struct Buffers {
  id<MTLBuffer> stage = nil, source = nil, spans = nil, work = nil,
                output = nil;
};
} // namespace

extern "C" void *graph_source_create() {
  dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
    @autoreleasepool {
      (void)source_pipeline();
    }
  });
  return new (std::nothrow) Buffers;
}
extern "C" void graph_source_destroy(void *ptr) {
  @autoreleasepool {
    delete static_cast<Buffers *>(ptr);
  }
}

extern "C" bool graph_source_imports(void *ctx, const Source *files, U count,
                                     U bytes, U tiles, U slots, void *result) {
  @autoreleasepool {
    auto pipeline = source_pipeline();
    if (!pipeline || pipeline.maxTotalThreadsPerThreadgroup < 128 || !files ||
        !count || !bytes || !tiles || !slots)
      return false;
    auto &arena = *static_cast<Buffers *>(ctx);
    auto reserve = [](id<MTLBuffer> __strong &buf, size_t size,
                      MTLResourceOptions mode = MTLResourceStorageModeShared) {
      if (buf.length < size) {
        buf = nil;
        size = (size + 65535u) & ~size_t(65535u);
        buf = [graph_device() newBufferWithLength:size options:mode];
      }
      return buf;
    };
    size_t padded = (bytes + 3u) & ~3u;
    auto stage = reserve(arena.stage, padded);
    auto source =
        graph_device().hasUnifiedMemory
            ? stage
            : reserve(arena.source, padded, MTLResourceStorageModePrivate);
    auto spans = reserve(arena.spans, (count + 1) * sizeof(Span));
    auto work = reserve(arena.work, tiles * sizeof(Tile));
    size_t outputBytes = slots * 6 * sizeof(U);
    auto output = reserve(arena.output, outputBytes);
    if (!stage || !source || !spans || !work || !output)
      return false;
    auto data = static_cast<uint8_t *>(stage.contents);
    auto table = static_cast<Span *>(spans.contents);
    auto jobs = static_cast<Tile *>(work.contents);
    U offset = 0, group = 0;
    for (U i = 0; i < count; ++i) {
      const auto &f = files[i];
      if (f.length > bytes - offset)
        return false;
      memcpy(data + offset, f.bytes, f.length);
      table[i] = {offset, f.length, f.mode, f.output};
      offset += f.length;
      for (U pos = 0; pos < f.length; pos += 4096) {
        if (group == tiles)
          return false;
        jobs[group++] = {i, pos};
      }
    }
    if (group != tiles || offset != bytes)
      return false;
    table[count] = {0, 0, 0, slots};
    memset(output.contents, 0, outputBytes);
    auto cmd = [graph_queue() commandBuffer];
    if (source != stage) {
      auto copy = [cmd blitCommandEncoder];
      if (!copy)
        return false;
      [copy copyFromBuffer:stage
               sourceOffset:0
                   toBuffer:source
          destinationOffset:0
                       size:padded];
      [copy endEncoding];
    }
    auto enc = [cmd computeCommandEncoder];
    if (!enc)
      return false;
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:source offset:0 atIndex:0];
    [enc setBuffer:spans offset:0 atIndex:1];
    [enc setBuffer:work offset:0 atIndex:2];
    [enc setBuffer:output offset:0 atIndex:3];
    [enc dispatchThreadgroups:MTLSizeMake(tiles, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
    [enc endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted)
      return false;
    memcpy(result, output.contents, outputBytes);
    return true;
  }
}
