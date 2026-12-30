#include <metal_stdlib>
using namespace metal;
kernel void tiles(device const uchar *src [[buffer(0)]],device const uint *dir [[buffer(1)]],device uint2 *out [[buffer(2)]],uint i [[threadgroup_position_in_grid]],uint t [[thread_index_in_threadgroup]]){
 device const uchar *s=src+dir[3*i];
 uint n=dir[3*i+1],end=dir[3*i+2],lines=0,flags=0;
 threadgroup uint2 tmp[128];
 for(uint j=t;j<n;j+=128){
  uchar a=s[j];lines+=uint(a==10);flags|=uint(a>127)*2|uint(a==0)*4;
  if(j+5>end)continue;
  if((a=='f'&&s[j+1]=='e'&&s[j+2]=='t'&&s[j+3]=='c'&&s[j+4]=='h')||
     (a=='a'&&s[j+1]=='x'&&s[j+2]=='i'&&s[j+3]=='o'&&s[j+4]=='s')||
     (a=='e'&&j+7<=end&&s[j+1]=='x'&&s[j+2]=='p'&&s[j+3]=='r'&&s[j+4]=='e'&&s[j+5]=='s'&&s[j+6]=='s'))flags|=1;
 }
 tmp[t]=uint2(lines,flags);threadgroup_barrier(mem_flags::mem_threadgroup);
 for(uint step=64;step;step/=2){
  if(t<step){tmp[t].x+=tmp[t+step].x;tmp[t].y|=tmp[t+step].y;}
  threadgroup_barrier(mem_flags::mem_threadgroup);
 }
 if(!t)out[i]=tmp[0];
}
kernel void aggregate(device const uint2 *in [[buffer(0)]],device const uint2 *runs [[buffer(1)]],device uint2 *out [[buffer(2)]],constant uint& n [[buffer(3)]],uint i [[thread_position_in_grid]]){
 if(i>=n)return;
 uint2 r=runs[i],sum=0;
 for(uint j=0;j<r.y;j++){uint2 v=in[r.x+j];sum.x+=v.x;sum.y|=v.y;}
 out[i]=sum;
}
