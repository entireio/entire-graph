#pragma once
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

// One device and submission queue per companion, shared by both stages.
id<MTLDevice> graph_device();
id<MTLCommandQueue> graph_queue();
