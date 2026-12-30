#include "gpu.h"
#include "bind_metal.h"
#include <cstdint>
#include <cstring>

namespace {
id<MTLComputePipelineState> signature_pipeline() {
  auto library = [graph_device()
      newLibraryWithSource:[NSString stringWithUTF8String:graph_bind_metal]
                   options:nil
                     error:nil];
  auto fn = [library newFunctionWithName:@"bind_signatures"];
  return fn ? [graph_device() newComputePipelineStateWithFunction:fn error:nil]
            : nil;
}
} // namespace

extern "C" bool graph_bind_signatures(const uint8_t *text, uint32_t bytes,
                                      const uint32_t *slots, uint32_t capacity,
                                      const uint32_t *types, uint32_t ntypes,
                                      const uint32_t *queries, uint32_t count,
                                      uint32_t *answers) {
  @autoreleasepool {
    id<MTLDevice> device = graph_device();
    if (!device || !bytes || !capacity || !ntypes || !count ||
        bytes + 16ull * capacity + 8ull * ntypes + 48ull * count >
            device.recommendedMaxWorkingSetSize / 8)
      return false;
    static auto pipe = signature_pipeline();
    auto cmd = [graph_queue() commandBuffer];
    if (!pipe || !cmd) return false;
    const void *inputs[] = {text, slots, types, queries};
    const size_t lengths[] = {bytes, capacity * 16ul, ntypes * 8ul,
                               count * 16ul, count * 32ul};
    id<MTLBuffer> buffers[5];
    for (unsigned i = 0; i < 5; ++i) {
      if (lengths[i] > device.maxBufferLength) return false;
      buffers[i] = [device newBufferWithLength:lengths[i]
                                        options:MTLResourceStorageModeShared];
      if (!buffers[i]) return false;
      if (i < 4) memcpy(buffers[i].contents, inputs[i], lengths[i]);
    }
    auto enc = [cmd computeCommandEncoder];
    if (!enc) return false;
    [enc setComputePipelineState:pipe];
    for (unsigned i = 0; i < 5; ++i)
      [enc setBuffer:buffers[i] offset:0 atIndex:i];
    const uint32_t params[] = {count, capacity - 1};
    [enc setBytes:params length:sizeof(params) atIndex:5];
    NSUInteger width = MIN(128u, pipe.maxTotalThreadsPerThreadgroup);
    [enc dispatchThreadgroups:MTLSizeMake((count + width - 1) / width, 1, 1)
        threadsPerThreadgroup:MTLSizeMake(width, 1, 1)];
    [enc endEncoding];
    [cmd commit];
    [cmd waitUntilCompleted];
    if (cmd.status != MTLCommandBufferStatusCompleted) return false;
    memcpy(answers, buffers[4].contents, lengths[4]);
    return true;
  }
}
