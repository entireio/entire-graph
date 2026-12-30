#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <chrono>
#include <numeric>
#include <vector>

using U = uint32_t;
using Words = std::vector<U>;
using Buffer = id<MTLBuffer>;
using Clock = std::chrono::steady_clock;

static double ms(Clock::time_point start) {
  return std::chrono::duration<double, std::milli>(Clock::now() - start)
      .count();
}

static void finish(id<MTLCommandBuffer> cmd) {
  [cmd commit];
  [cmd waitUntilCompleted];
  if (cmd.status != MTLCommandBufferStatusCompleted) {
    NSLog(@"%@", cmd.error);
    exit(1);
  }
}

static Buffer upload(id<MTLCommandQueue> queue, const void *data, size_t bytes,
                     Buffer reuse = nil) {
  // Pad only the final transfer for Metal's 4-byte alignment.
  size_t padded = (bytes + 3) & ~size_t(3);
  Buffer stage =
      reuse ? reuse
            : [queue.device newBufferWithLength:padded
                                        options:MTLResourceStorageModeShared];
  Buffer gpu = [queue.device newBufferWithLength:padded
                                         options:MTLResourceStorageModePrivate];
  if (!stage || stage.length < padded || !gpu)
    abort();
  memcpy(stage.contents, data, bytes);
  auto cmd = [queue commandBuffer];
  auto blit = [cmd blitCommandEncoder];
  [blit copyFromBuffer:stage
           sourceOffset:0
               toBuffer:gpu
      destinationOffset:0
                   size:padded];
  [blit endEncoding];
  finish(cmd);
  return gpu;
}

static Words indexFor(const U *edges, U n, U m, U endpoint) {
  Words csr(n + 1 + m);
  for (U i = 0; i < m; ++i) {
    U v = edges[4 * i + endpoint];
    if (v >= n)
      abort();
    ++csr[v + 1];
  }
  csr[0] = n + 1;
  std::partial_sum(csr.begin(), csr.begin() + n + 1, csr.begin());
  Words cursor(csr.begin(), csr.begin() + n);
  for (U i = 0; i < m; ++i)
    csr[cursor[edges[4 * i + endpoint]]++] = i;
  return csr;
}

int main(int argc, char **argv) {
  @autoreleasepool {
    if (argc != 3 && argc != 4)
      return 2;
    auto device = MTLCreateSystemDefaultDevice();
    auto queue = [device newCommandQueue];
    NSError *error = nil;
    auto code = [NSString stringWithContentsOfFile:@"count.metal"
                                          encoding:NSUTF8StringEncoding
                                             error:&error];
    auto lib = [device newLibraryWithSource:code options:nil error:&error];
    if (!lib) {
      NSLog(@"%@", error);
      return 1;
    }
    auto pipeline = [device newComputePipelineStateWithFunction:
                                [lib newFunctionWithName:@"count_nodes"]
                                                          error:&error];
    if (!pipeline) {
      NSLog(@"%@", error);
      return 1;
    }
    auto read = [](const char *path) {
      return [NSData dataWithContentsOfFile:@(path)
                                    options:NSDataReadingMappedIfSafe
                                      error:nil];
    };
    NSData *raw = read(argv[1]), *idx = read(argv[2]);
    if (!raw || idx.length < 16)
      return 2;
    auto p = static_cast<const U *>(idx.bytes);
    U n = p[0], m = p[1], types = p[3];
    // Only snapshots over the 32-bit byte limit need a high word per record.
    size_t lowBytes = 16ULL + n * 4ULL + m * 16ULL;
    size_t highBytes = raw.length >> 32 ? 4ULL * (1ULL + n + m) : 0;
    if (idx.length != lowBytes + highBytes || U(raw.length) != p[2] ||
        (highBytes && (raw.length >> 32) != p[lowBytes / 4]) || !types ||
        types > 32 || 1ULL + n + m > UINT32_MAX)
      return 2;
    auto edges = p + 4 + n;
    auto in = indexFor(edges, n, m, 1), out = indexFor(edges, n, m, 0);
    const size_t chunk = std::min<size_t>(64 << 20, device.maxBufferLength);
    auto blocks = [NSMutableArray<id<MTLBuffer>> array];
    auto bytes = static_cast<const uint8_t *>(raw.bytes);
    bool reuse = argc == 3;
    auto start = Clock::now();
    Buffer staging =
        reuse ? [device newBufferWithLength:chunk
                                    options:MTLResourceStorageModeShared]
              : nil;
    if (reuse && !staging)
      abort();
    for (size_t i = 0; i < raw.length; i += chunk)
      @autoreleasepool {
        [blocks
            addObject:upload(queue, bytes + i,
                             std::min<size_t>(raw.length - i, chunk), staging)];
      }
    double rawMS = ms(start);
    start = Clock::now();
    __attribute__((objc_precise_lifetime)) Buffer nodes =
        upload(queue, p + 4, 4ULL * n);
    __attribute__((objc_precise_lifetime)) Buffer high =
        highBytes ? upload(queue, p + lowBytes / 4, highBytes) : nil;
    Buffer records = upload(queue, edges, 16ULL * m);
    Buffer incoming = upload(queue, in.data(), in.size() * 4);
    Buffer outgoing = upload(queue, out.data(), out.size() * 4);
    Buffer result = [device newBufferWithLength:4
                                        options:MTLResourceStorageModeShared];
    if (!result)
      abort();
    double indexMS = ms(start);
    size_t indexBytes = high.length + nodes.length + records.length +
                        incoming.length + outgoing.length;
    printf("%s reuse=%d nodes=%u edges=%u raw=%zu index=%zu device_budget=%llu "
           "raw_ms=%.3f index_ms=%.3f\n",
           device.name.UTF8String, reuse, n, m, (size_t)raw.length, indexBytes,
           (unsigned long long)device.recommendedMaxWorkingSetSize, rawMS,
           indexMS);
    std::vector<double> times;
    // Independent reference scans all relation records without the CSR indexes.
    Words a(n), b(n);
    for (U i = 0; i < 32; ++i)
      @autoreleasepool {
        U mask = i % 2 ? ~0u : ~(1u << ((i / 2) % types));
        U q[] = {n, mask, 1 + (i % 4), 1 + ((i / 4) % 4)};
        std::fill(a.begin(), a.end(), 0);
        std::fill(b.begin(), b.end(), 0);
        for (U j = 0; j < m; ++j)
          if (edges[4 * j + 2] & mask) {
            ++a[edges[4 * j + 1]];
            ++b[edges[4 * j]];
          }
        U expected = 0;
        for (U v = 0; v < n; ++v)
          expected += (a[v] >= q[2] && b[v] >= q[3]);
        start = Clock::now();
        *(U *)result.contents = 0;
        auto cmd = [queue commandBuffer];
        auto enc = [cmd computeCommandEncoder];
        [enc setComputePipelineState:pipeline];
        [enc setBuffer:incoming offset:0 atIndex:0];
        [enc setBuffer:outgoing offset:0 atIndex:1];
        [enc setBuffer:records offset:0 atIndex:2];
        [enc setBytes:q length:sizeof(q) atIndex:3];
        [enc setBuffer:result offset:0 atIndex:4];
        [enc dispatchThreadgroups:MTLSizeMake((n + 255) / 256, 1, 1)
            threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
        [enc endEncoding];
        finish(cmd);
        U got = *(U *)result.contents;
        if (i)
          times.push_back(ms(start));
        if (got != expected) {
          fprintf(stderr, "query %u mismatch %u != %u\n", i, got, expected);
          return 1;
        }
      }
    // Check all original record bytes after the last query, outside the timing.
    Buffer tmp =
        staging ? staging
                : [device newBufferWithLength:chunk
                                      options:MTLResourceStorageModeShared];
    if (!tmp)
      return 1;
    size_t offset = 0;
    for (Buffer block in blocks)
      @autoreleasepool {
        auto cmd = [queue commandBuffer];
        auto blit = [cmd blitCommandEncoder];
        [blit copyFromBuffer:block
                 sourceOffset:0
                     toBuffer:tmp
            destinationOffset:0
                         size:block.length];
        [blit endEncoding];
        finish(cmd);
        size_t count = std::min<size_t>(block.length, raw.length - offset);
        if (memcmp(tmp.contents, bytes + offset, count))
          return 1;
        offset += count;
      }
    if (offset != raw.length)
      return 1;
    std::sort(times.begin(), times.end());
    printf("verified_bytes=%zu matched=32 p50_ms=%.4f p95_ms=%.4f\n", offset,
           times[15], times[29]);
  }
}
