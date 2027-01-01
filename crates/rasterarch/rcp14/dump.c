#include <immintrin.h>
#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <stdlib.h>
static uint32_t r(uint32_t b){float f;memcpy(&f,&b,4);f=_mm512_cvtss_f32(_mm512_rcp14_ps(_mm512_set1_ps(f)));memcpy(&b,&f,4);return b;}
int main(void){
  uint32_t *t=malloc(4u<<23);
  for(uint32_t m=0;m<1u<<23;m+=16){__m512i i=_mm512_add_epi32(_mm512_set1_epi32(0x3f800000|m),_mm512_setr_epi32(0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15));
    _mm512_storeu_si512(t+m,_mm512_castps_si512(_mm512_rcp14_ps(_mm512_castsi512_ps(i))));}
  FILE*f=fopen("rcp14-zen5.u32","wb");fwrite(t,4,1u<<23,f);fclose(f);
  /* младшие нулевые биты результата, длины ступеней, зависимость от старших битов входа */
  uint32_t orv=0;for(uint32_t m=1;m<1u<<23;m++)orv|=t[m];
  uint32_t steps=0,mn=~0u,last=0,up=0;for(uint32_t m=1;m<1u<<23;m++)if(t[m]!=t[m-1]){steps++;if(t[m]>t[m-1])up++;if(last&&m-last<mn)mn=m-last;last=m;}
  int k;for(k=1;k<=23;k++){int ok=1;uint32_t s=1u<<(23-k);for(uint32_t m=0;m<1u<<23&&ok;m++)if(t[m]!=t[m&~(s-1)])ok=0;if(ok)break;}
  printf("t[0]=%08x t[1]=%08x or=%08x steps=%u up=%u min_step=%u top_bits=%d\n",t[0],t[1],orv,steps,up,mn,k);
  double me=0;for(uint32_t m=0;m<1u<<23;m++){uint32_t b=0x3f800000|m;float x,y;memcpy(&x,&b,4);memcpy(&y,&t[m],4);double e=(double)x*y-1;if(e<0)e=-e;if(e>me)me=e;}
  printf("max_rel_err=%g 2^-14=%g\n",me,1.0/16384);
  uint64_t bad=0,n=0;srand(1);for(int i=0;i<20000000;i++){uint32_t e=1+rand()%250,m=((uint32_t)rand()^((uint32_t)rand()<<9))&0x7fffff,s=rand()&1;uint32_t b=s<<31|e<<23|m;uint32_t w=t[m]+((127u-e)<<23);w|=s<<31;if(e<=252-0&&e<=125+126-0){n++;if(r(b)!=(w))bad++;}}
  printf("scaling: n=%lu bad=%lu\n",n,bad);
  uint32_t sp[]={0,0x80000000,1,0x007fffff,0x00400000,0x00200000,0x00100000,0x7f800000,0xff800000,0x7fc00000,0x7f800001,0x7e800000,0x7e800001,0x7f000000,0x7f7fffff,0x7effffff};
  for(unsigned i=0;i<sizeof sp/4;i++)printf("%08x -> %08x\n",sp[i],r(sp[i]));
}
