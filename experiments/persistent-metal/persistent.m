#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <time.h>
#include <immintrin.h>
static double now(void){return clock_gettime_nsec_np(CLOCK_MONOTONIC_RAW)/1e6;}
static inline int found(const char*s,int len){
  int j=0;
  for(;j+22<=len;j+=16){
    __m128i a=_mm_loadu_si128((const __m128i*)(s+j)),b=_mm_loadu_si128((const __m128i*)(s+j+1));
    __m128i h=_mm_or_si128(_mm_and_si128(_mm_cmpeq_epi8(a,_mm_set1_epi8('f')),_mm_cmpeq_epi8(b,_mm_set1_epi8('e'))),_mm_and_si128(_mm_or_si128(_mm_cmpeq_epi8(a,_mm_set1_epi8('a')),_mm_cmpeq_epi8(a,_mm_set1_epi8('e'))),_mm_cmpeq_epi8(b,_mm_set1_epi8('x'))));
    unsigned mask=_mm_movemask_epi8(h);
    while(mask){int i=j+__builtin_ctz(mask); if(!memcmp(s+i,"fetch",5)||!memcmp(s+i,"axios",5)||!memcmp(s+i,"express",7))return 1;mask&=mask-1;}
  }
  for(;j+5<=len;j++)if(!memcmp(s+j,"fetch",5)||!memcmp(s+j,"axios",5)||(j+7<=len&&!memcmp(s+j,"express",7)))return 1;
  return 0;
}
typedef struct {uint32_t lines,bits;} Fact;
typedef struct {uint32_t start,size;} File;
typedef struct {uint32_t start,bytes,available;} Tile;
typedef struct {uint32_t first,count;} Work;
static Fact reference(const char *s,unsigned n){
 Fact f={0,0};for(unsigned i=0;i<n;i++){f.lines+=s[i]=='\n';if((unsigned char)s[i]>=128)f.bits|=2;if(s[i]=='\0')f.bits|=4;}
 if(memmem(s,n,"fetch",5)||memmem(s,n,"express",7)||memmem(s,n,"axios",5))f.bits|=1;
 return f;
}
static Fact scan(const char*s,unsigned n) {
 Fact f={0,found(s,n)};unsigned i=0;
 __m256i all=_mm256_setzero_si256(),zeros=all;
 for(;i+32<=n;i+=32){
    __m256i a=_mm256_loadu_si256((const __m256i*)(s+i));
    all=_mm256_or_si256(all,a);
    zeros=_mm256_or_si256(zeros,_mm256_cmpeq_epi8(a,_mm256_setzero_si256()));
    f.lines+=__builtin_popcount(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a,_mm256_set1_epi8(10))));
 }
 f.bits|=(_mm256_movemask_epi8(all)?2:0)|(_mm256_movemask_epi8(zeros)?4:0);
 for(;i<n;i++){f.lines+=s[i]=='\n';if((unsigned char)s[i]>=128)f.bits|=2;if(!s[i])f.bits|=4;}
 return f;
}
int main(int argc,char **argv){@autoreleasepool{
 const int direct=argc==2&&!strcmp(argv[1],"shared");
 setbuf(stdout,NULL);
 NSMutableData *slab=[NSMutableData dataWithContentsOfFile:@"slab"],*idx=[NSMutableData dataWithContentsOfFile:@"offsets"];
 char *src=slab.mutableBytes;File *pos=idx.mutableBytes; int n=idx.length/sizeof(File);
 int edit=[[NSString stringWithContentsOfFile:@"edit" encoding:NSUTF8StringEncoding error:nil] intValue];
 assert(n==4461 && edit>0 && pos[edit].size==4097);
 Fact *cpu=calloc(n,sizeof(Fact)),*gpu=calloc(n,sizeof(Fact)),*ref=calloc(n,sizeof(Fact)),*alt=calloc(n,sizeof(Fact));
 int *tasks=calloc(n,sizeof(int)),*batch=calloc(n,sizeof(int));
 int m=0,bytes=0;
 for(int i=0;i<n;i++){
  char *s=src+pos[i].start;unsigned l=pos[i].size;
  ref[i]=reference(s,l); bytes+=l;
  if(i==edit){s[l]=10;alt[i]=reference(s,l+1);s[l]=0;}
  else if(i%100==20){batch[m++]=i;memcpy(s+l,"fetch\n",6);alt[i]=reference(s,l+6);memset(s+l,0,6);}
 }
 double t0=now();
 id<MTLDevice> d=MTLCreateSystemDefaultDevice();id<MTLCommandQueue> q=[d newCommandQueue];
 NSError *err=nil;
 NSString *source=[NSString stringWithContentsOfFile:@"pipeline.metal" encoding:NSUTF8StringEncoding error:&err];
 id<MTLLibrary> lib=[d newLibraryWithSource:source options:nil error:&err];
 if(!lib){NSLog(@"%@",err);return 2;}
 id<MTLComputePipelineState> s1=[d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"tiles"] error:&err];
 id<MTLComputePipelineState> s2=[d newComputePipelineStateWithFunction:[lib newFunctionWithName:@"aggregate"] error:&err];
 if(!s1||!s2){NSLog(@"%@",err);return 2;}
 int cap=n+slab.length/4096,allTiles=0;
 #define SHARED(x) [d newBufferWithLength:(x) options:MTLResourceStorageModeShared]
 #define DEVICE(x) [d newBufferWithLength:(x) options:MTLResourceStorageModePrivate]
 id<MTLBuffer> upload=SHARED(slab.length), live=direct?upload:DEVICE(slab.length), offsets=SHARED(cap*sizeof(Tile)),work=SHARED(n*sizeof(Work)),tmp=DEVICE(cap*sizeof(Fact)),out=SHARED(n*sizeof(Fact));
 Tile *tiles=offsets.contents;Work *jobs=work.contents;Fact *ans=out.contents;
 printf("device=%s n=%d bytes=%d edit=%d batch=%d setup=%.4f private=%zu shared=%zu\n",d.name.UTF8String,n,bytes,edit,m,now()-t0,(size_t)((direct?0:live.length)+tmp.length),(size_t)(upload.length+offsets.length+work.length+out.length));
 puts("trial,mode,dirty,bytes,tiles,cpu_ms,metal_ms,device_ms");
 const char *names[]={"upload","resident","unchanged","edit","batch","undo_edit","undo_batch"};
 // Each round starts from the original bytes. Only source lengths change
 // between pinned generations, padding belongs to its file and is never scanned.
 for(int k=0;k<32;k++)for(int mode=0;mode<7;mode++){@autoreleasepool{
  int count=0,sz=0;
  if(mode<2){count=n;for(int i=0;i<n;i++)tasks[i]=i;}
  else if(mode==3||mode==5){tasks[0]=edit;count=1;if(mode==3)src[pos[edit].start+pos[edit].size++]=10;
    else src[pos[edit].start+ --pos[edit].size]=0;}
  else if(mode==4||mode==6){count=m;memcpy(tasks,batch,m*sizeof(int));for(int j=0;j<m;j++){
     File *f=&pos[batch[j]];
     if(mode==4){memcpy(src+f->start+f->size,"fetch\n",6);f->size+=6;}
     else {f->size-=6;memset(src+f->start+f->size,0,6);}
    }}
  for(int j=0;j<count;j++){
   int i=tasks[j];sz+=pos[i].size;
   if(mode==3||mode==4)ref[i]=alt[i];
   if(mode==5||mode==6)ref[i]=reference(src+pos[i].start,pos[i].size);
  }
  double ctime=0,gtime=0,device=0;int nt=0;
  for(int side=0;side<2;side++){
   if(!count)continue;
   if((side+k)%2==0){
    double t=now();
    if(count==1){int i=tasks[0];cpu[i]=scan(src+pos[i].start,pos[i].size);}
    else dispatch_apply(4,dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^(size_t w){
     for(int j=w*count/4;j<(w+1)*count/4;j++){int i=tasks[j];cpu[i]=scan(src+pos[i].start,pos[i].size);}
    });
    ctime=now()-t;
   }else{
    double t=now();
    if(mode==1)nt=allTiles; // full, unchanged directory from preceding upload
    else for(int j=0;j<count;j++){
     File f=pos[tasks[j]];int first=nt;
     for(int off=0;off<f.size;off+=4096)tiles[nt++]=(Tile){f.start+off,MIN(4096,f.size-off),f.size-off};
     jobs[j]=(Work){first,nt-first};
    }
    assert(nt<=cap);if(mode==0)allTiles=nt;
    id<MTLCommandBuffer> cb=[q commandBuffer];
    if(mode!=1){
     id<MTLBlitCommandEncoder> bl=direct?nil:[cb blitCommandEncoder];
     if(mode==0){
      memcpy(upload.contents,src,slab.length);
      [bl copyFromBuffer:upload sourceOffset:0 toBuffer:live destinationOffset:0 size:slab.length];
     }else for(int j=0;j<count;j++){
       File f=pos[tasks[j]];unsigned r=(f.size+3)&~3;
       if(!r)continue;
       memcpy((char*)upload.contents+f.start,src+f.start,r);
       [bl copyFromBuffer:upload sourceOffset:f.start toBuffer:live destinationOffset:f.start size:r];
     }
     [bl endEncoding];
    }
    id<MTLComputeCommandEncoder> en=[cb computeCommandEncoder];
    [en setComputePipelineState:s1];[en setBuffer:live offset:0 atIndex:0];[en setBuffer:offsets offset:0 atIndex:1];[en setBuffer:tmp offset:0 atIndex:2];
    [en dispatchThreadgroups:MTLSizeMake(nt,1,1) threadsPerThreadgroup:MTLSizeMake(128,1,1)];
    [en setComputePipelineState:s2];[en setBytes:&count length:4 atIndex:3];[en setBuffer:tmp offset:0 atIndex:0];[en setBuffer:work offset:0 atIndex:1];[en setBuffer:out offset:0 atIndex:2];
    [en dispatchThreadgroups:MTLSizeMake((count+63)/64,1,1) threadsPerThreadgroup:MTLSizeMake(64,1,1)];
    [en endEncoding];[cb commit];[cb waitUntilCompleted];
    if(cb.status!=MTLCommandBufferStatusCompleted){NSLog(@"%@",cb.error);return 3;}
    for(int j=0;j<count;j++)gpu[tasks[j]]=ans[j];
    gtime=now()-t;device=1000*(cb.GPUEndTime-cb.GPUStartTime);
   }
  }
  for(int i=0;i<n;i++)if(memcmp(&ref[i],&cpu[i],8)||memcmp(&ref[i],&gpu[i],8)){
   fprintf(stderr,"trial=%d mode=%d file=%d expected %u %u cpu %u %u gpu %u %u\n",k,mode,i,ref[i].lines,ref[i].bits,cpu[i].lines,cpu[i].bits,gpu[i].lines,gpu[i].bits);return 4;}
  printf("%d,%s,%d,%d,%d,%.7f,%.7f,%.7f\n",k,names[mode],count,sz,nt,ctime,gtime,device);
 }}
 puts("verified");
}}
