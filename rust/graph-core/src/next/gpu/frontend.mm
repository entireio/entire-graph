#include "gpu.h"
#include "frontend_metal.h"
#include "readback_metal.h"
#include <cstdint>
#include <cstring>
#include <new>

namespace {
using U = uint32_t;
using Buffer = id<MTLBuffer>;
using Pipeline = id<MTLComputePipelineState>;
struct Source {
  const uint8_t *bytes;
  U length, language;
};
struct Row { U x, y, z, w; };

struct Kernels {
  Pipeline choose, lex, declarations, readback;
  Kernels() {
    auto source = [NSString stringWithFormat:@"%s\n%s", graph_frontend_metal,
                                                          graph_readback_metal];
    auto lib = [graph_device() newLibraryWithSource:source options:nil error:nil];
    auto make = [&](NSString *name) -> Pipeline {
      auto function = [lib newFunctionWithName:name];
      return function ? [graph_device() newComputePipelineStateWithFunction:function error:nil] : nil;
    };
    choose = make(@"graph_choose_files");
    lex = make(@"graph_frontend");
    declarations = make(@"graph_declarations");
    readback = make(@"graph_token_readback");
  }
};

// Command buffers retain all GPU resources. Each in-flight batch has its
// own arena and Rust consumes the borrowed results before resubmission.
struct Batch {
  Buffer staging, source, files, tokens, output, results;
  id<MTLCommandBuffer> command;
  ~Batch() { [command waitUntilCompleted]; }
};

bool reserve(Buffer __strong &buffer, size_t bytes,
             MTLResourceOptions mode = MTLResourceStorageModeShared) {
  if (buffer.length < bytes) {
    buffer = nil;
    buffer = [graph_device() newBufferWithLength:(bytes+65535)&~size_t(65535) options:mode];
  }
  return buffer != nil;
}
} // namespace

extern "C" void *graph_parser_new() {
  return new (std::nothrow) Batch{};
}

extern "C" void graph_parser_free(void *ptr) {
  @autoreleasepool { delete static_cast<Batch *>(ptr); }
}

extern "C" bool graph_parser_submit(void *ptr, const Source *inputs, U n, U bytes) {
  @autoreleasepool {
    static Kernels k;
    if (!ptr || !inputs || !n || n > 4096 || !bytes || bytes > (2u<<20) ||
        k.choose.maxTotalThreadsPerThreadgroup < 128 ||
        k.lex.maxTotalThreadsPerThreadgroup < 128 ||
        k.declarations.maxTotalThreadsPerThreadgroup < 128 ||
        k.readback.maxTotalThreadsPerThreadgroup < 128 ||
        2ull * (34ull * bytes + 32ull * n + (6u<<16)) >
          graph_device().recommendedMaxWorkingSetSize / 8)
      return false;
    auto &b = *static_cast<Batch *>(ptr);
    const bool discrete = !graph_device().hasUnifiedMemory;
    const U padded = (n + 31) & ~31u;
    const U size = (bytes + 3) & ~3u;
    if (b.command || !reserve(b.staging,size) ||
        !reserve(b.files,padded*sizeof(Row)) || !reserve(b.results,padded*sizeof(Row)) ||
        !reserve(b.output,bytes*sizeof(Row)) ||
        (discrete && (!reserve(b.tokens,bytes*sizeof(Row),MTLResourceStorageModePrivate) ||
                      !reserve(b.source,size,MTLResourceStorageModePrivate))))
      return false;
    auto files = static_cast<Row *>(b.files.contents);
    auto stage = static_cast<uint8_t *>(b.staging.contents);
    U offset = 0;
    for (U i = 0; i < n; ++i) {
      auto &f = inputs[i];
      if (!f.bytes || !f.length || f.length > bytes - offset) return false;
      files[i] = {offset, f.length, f.language, offset};
      memcpy(stage + offset, f.bytes, f.length);
      offset += f.length;
    }
    if (offset != bytes) return false;
    for (U i = n; i < padded; ++i) files[i] = {0,0,0,0};
    memset(b.results.contents, 0xff, padded*sizeof(Row));
    auto cmd = [graph_queue() commandBuffer];
    Buffer source = discrete ? b.source : b.staging;
    Buffer tokens = discrete ? b.tokens : b.output;
    if (discrete) {
      auto blit = [cmd blitCommandEncoder];
      if (!blit) return false;
      [blit copyFromBuffer:b.staging sourceOffset:0 toBuffer:source destinationOffset:0 size:size];
      [blit endEncoding];
    }
    auto encode = [&](Pipeline kernel, Buffer first, U groups, U width) {
      auto enc = [cmd computeCommandEncoder];
      if (!enc) return false;
      [enc setComputePipelineState:kernel];
      [enc setBuffer:first offset:0 atIndex:0];
      [enc setBuffer:b.files offset:0 atIndex:1];
      [enc setBuffer:tokens offset:0 atIndex:2];
      [enc setBuffer:b.results offset:0 atIndex:3];
      [enc dispatchThreadgroups:MTLSizeMake(groups, 1, 1)
          threadsPerThreadgroup:MTLSizeMake(width, 1, 1)];
      [enc endEncoding];
      return true;
    };
    if (!encode(k.choose,source,n,128) ||
        !encode(k.lex,source,n,128) ||
        !encode(k.declarations,source,n,128) ||
        (discrete && !encode(k.readback,b.output,n,128))) return false;
    [cmd commit];
    b.command = cmd;
    return true;
  }
}

extern "C" bool graph_parser_finish(void *ptr, const Row **results, const Row **tokens) {
  @autoreleasepool {
    auto &b = *static_cast<Batch *>(ptr);
    auto cmd = b.command;
    if (!cmd) return false;
    [cmd waitUntilCompleted];
    b.command = nil;
    if (cmd.status != MTLCommandBufferStatusCompleted) return false;
    *results = static_cast<const Row *>(b.results.contents);
    *tokens = static_cast<const Row *>(b.output.contents);
    return true;
  }
}
