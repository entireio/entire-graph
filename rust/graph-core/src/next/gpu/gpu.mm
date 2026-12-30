#include "gpu.h"

id<MTLDevice> graph_device() {
    static id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    return device;
}

id<MTLCommandQueue> graph_queue() {
    static id<MTLCommandQueue> queue = [graph_device() newCommandQueue];
    return queue;
}

extern "C" bool graph_metal_available() {
    @autoreleasepool {
        return graph_device() != nil && graph_queue() != nil;
    }
}
