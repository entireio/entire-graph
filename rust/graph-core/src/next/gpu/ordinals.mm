#include "gpu.h"
#include "ordinals_metal.h"
#include <memory>
#include <vector>
#ifdef GRAPH_LIVE
#include "compact_metal.h"
#include "incremental_metal.h"
#include "session.cpp"
#endif

namespace {
using Buffer = id<MTLBuffer>;
using Pipe = id<MTLComputePipelineState>;
struct Table {
  Buffer keys, offsets, slots;
  Buffer queries, starts, results;
  uint32_t mask;
  Pipe lookup, pack;
  std::vector<Buffer> chunks;
};
static Pipe compile(id<MTLLibrary> lib, NSString *name) {
  auto fn = [lib newFunctionWithName:name];
  return fn ? [graph_device() newComputePipelineStateWithFunction:fn error:nil] : nil;
}
static bool submit(id<MTLCommandBuffer> cmd, Pipe pipe, const Buffer *buffers,
                   unsigned count, uint32_t n, uint32_t mask,
                   Table *table=nullptr, const void *edges=nullptr, uint32_t m=0) {
  auto enc = [cmd computeCommandEncoder];
  if (!enc || !pipe) return false;
  [enc setComputePipelineState:pipe];
  for (unsigned i = 0; i < count; ++i) [enc setBuffer:buffers[i] offset:0 atIndex:i];
  uint32_t size[2] = {n,mask};
  [enc setBytes:size length:sizeof(size) atIndex:count];
  NSUInteger width = MIN(128U,pipe.maxTotalThreadsPerThreadgroup);
  [enc dispatchThreadgroups:MTLSizeMake((n+width-1)/width,1,1)
      threadsPerThreadgroup:MTLSizeMake(width,1,1)];
  [enc endEncoding];
  if(m){
    if(!table->pack) return false;
    auto stage= [graph_device() newBufferWithBytes:edges length:16ull*m options:MTLResourceStorageModeShared];
    auto pairs= [graph_device() newBufferWithLength:8ull*m options:MTLResourceStorageModePrivate];
    auto pack=[cmd computeCommandEncoder];
    if(!stage || !pairs || !pack) return false;
    [pack setComputePipelineState:table->pack];
    [pack setBuffer:table->results offset:0 atIndex:0];
    [pack setBuffer:stage offset:0 atIndex:1];
    [pack setBuffer:pairs offset:0 atIndex:2];
    [pack setBytes:&m length:4 atIndex:3];
    width=MIN(128U,table->pack.maxTotalThreadsPerThreadgroup);
    [pack dispatchThreadgroups:MTLSizeMake((m+width-1)/width,1,1) threadsPerThreadgroup:MTLSizeMake(width,1,1)];
    [pack endEncoding];
    try { table->chunks.push_back(pairs); } catch (...) { return false; }
  }
  [cmd commit];
  [cmd waitUntilCompleted];
  return cmd.status == MTLCommandBufferStatusCompleted;
}
static Buffer shared(size_t size) {
  if (size > graph_device().maxBufferLength) return nil;
  return [graph_device() newBufferWithLength:size options:MTLResourceStorageModeShared];
}
static Buffer upload(id<MTLBlitCommandEncoder> blit, const void *src, size_t size) {
  auto buf = shared(size);
  if (!buf) return nil;
  memcpy(buf.contents,src,size);
  if (graph_device().hasUnifiedMemory) return buf;
  auto dst = [graph_device() newBufferWithLength:size options:MTLResourceStorageModePrivate];
  if (dst) [blit copyFromBuffer:buf sourceOffset:0 toBuffer:dst destinationOffset:0 size:size];
  return dst;
}
}
extern "C" void *graph_nodes_create(const void *bytes,const uint32_t *offsets,uint32_t n) {
 @autoreleasepool {
  static auto lib = [graph_device() newLibraryWithSource:[NSString stringWithUTF8String:graph_ordinals_metal] options:nil error:nil];
  static Pipe install = compile(lib,@"install_nodes");
  static Pipe lookup = compile(lib,@"endpoints");
  if (!install || !lookup || !n || n >= (1u<<27)) return nullptr;
  auto table = std::make_unique<Table>();
  table->lookup = lookup;
  table->pack=compile(lib,@"pack_pairs");
  uint32_t cap = 2;
  while(cap < 2*n) cap *= 2;
  table->mask = cap - 1;
  auto cmd = [graph_queue() commandBuffer];
  auto blit = [cmd blitCommandEncoder];
  if (!blit) return nullptr;
  table->keys = upload(blit,bytes,offsets[n]);
  table->offsets = upload(blit,offsets,4ull*(n+1));
  table->slots = [graph_device() newBufferWithLength:4ull*cap options:MTLResourceStorageModePrivate];
  auto bad = shared(4);
  bool valid = table->keys && table->offsets && table->slots && bad;
  if (valid) {
    [blit fillBuffer:table->slots range:NSMakeRange(0,4ull*cap) value:0];
    [blit fillBuffer:bad range:NSMakeRange(0,4) value:0];
  }
  [blit endEncoding];
  Buffer args[] = {table->keys,table->offsets,table->slots,bad};
  if (!valid || !submit(cmd,install,args,4,n,table->mask) || *(uint32_t*)bad.contents) return nullptr;
  return table.release();
 }
}
extern "C" bool graph_nodes_lookup(void *handle,const void *bytes,const uint32_t *offsets,
                                    uint32_t n,uint32_t *out,const void *edges,uint32_t m) {
 @autoreleasepool {
  auto &t = *static_cast<Table *>(handle);
  if (t.queries.length < offsets[n]) t.queries = shared(offsets[n]);
  if (t.starts.length < 4ull*(n+1)) t.starts = shared(4ull*(n+1));
  if (t.results.length < 4ull*n) t.results = shared(4ull*n);
  if (!t.queries || !t.starts || !t.results) return false;
  memcpy(t.queries.contents,bytes,offsets[n]);
  memcpy(t.starts.contents,offsets,4ull*(n+1));
  Buffer args[] = {t.keys,t.offsets,t.slots,t.queries,t.starts,t.results};
  if (!submit([graph_queue() commandBuffer],t.lookup,args,6,n,t.mask,&t,edges,m)) return false;
  memcpy(out,t.results.contents,4ull*n);
  return true;
 }
}
extern "C" void graph_nodes_drop(void *handle) { delete static_cast<Table *>(handle); }

#ifdef GRAPH_LIVE
// Serve from the packed batches, falling back to the durable index only
// before the first reply. Never silently roll back an already visible edit.
extern "C" bool graph_nodes_serve(void *handle,uint32_t n,uint32_t m,const char *path) {
 @autoreleasepool {
  bool started=false;
  auto t=static_cast<Table*>(handle);
  try {
    auto mode=getenv("ENTIRE_GRAPH_GPU");
    if(t && m && (m>=1000000 || (mode && !strcmp(mode,"metal")))){
      t->keys=nil; t->offsets=nil; t->slots=nil;
      t->queries=nil; t->starts=nil; t->results=nil;
      GPU gpu(n,m);
      if(!gpu.queue) throw std::runtime_error("queue unavailable");
      Incremental state(gpu);
      @autoreleasepool {
        auto pairs=gpu.buffer(2*m);
        auto cmd=[gpu.queue commandBuffer];
        auto blit=[cmd blitCommandEncoder];
        if (!blit) throw std::runtime_error("cannot assemble edges");
        NSUInteger offset=0;
        for(auto &chunk:t->chunks) {
          if(chunk.length>pairs.length-offset) throw std::runtime_error("excess typed edges");
          [blit copyFromBuffer:chunk sourceOffset:0 toBuffer:pairs destinationOffset:offset size:chunk.length];
          offset+=chunk.length;
        }
        [blit endEncoding];
        if (offset!=pairs.length) throw std::runtime_error("incomplete typed edges");
        finish(cmd);
        t->chunks.clear();
        gpu.build(pairs,true);
      }
      if(getenv("ENTIRE_GRAPH_GPU_TRACE")) std::cerr<<"graph-live resident_edges="<<m<<"\n";
      started=true;
      return serve(state,n,m,"metal")==0;
    }
  } catch (const std::exception &e) {
    std::cerr<<e.what()<<"\n";
    if(started) return false;
  }
  if(t) t->chunks.clear();
  char *args[]={nullptr,const_cast<char *>(path)};
  try {return run(2,args)==0;} catch (...) {return false;}
 }
}
#endif
