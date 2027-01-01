#include <stdio.h>
#include <stdint.h>
#include <string.h>
#include <immintrin.h>
static uint32_t t[1u<<23];static uint16_t p[65536];
static uint32_t hw(uint32_t b){float f;memcpy(&f,&b,4);f=_mm512_cvtss_f32(_mm512_rcp14_ps(_mm512_set1_ps(f)));memcpy(&b,&f,4);return b;}
int main(void){FILE*f=fopen("rcp14-zen5.u32","rb");if(fread(t,4,1u<<23,f)!=1u<<23)return 1;fclose(f);
 for(int i=0;i<65536;i++)p[i]=(t[(i<<7)|1]>>7)&0xffff;
 uint32_t bad=0;for(uint32_t m=1;m<1u<<23;m++)if(t[m]!=(0x3f000000u|(uint32_t)p[m>>7]<<7))bad++;
 printf("таблица 65536xu16: расхождений %u, t[0]=%08x\n",bad,t[0]);
 uint32_t b2=0,n=0;for(uint32_t b=0x00800000;b<0x7e800000;b+=37){uint32_t e=b>>23,m=b&0x7fffff,w=m?((253-e)<<23|(uint32_t)p[m>>7]<<7):(254-e)<<23;n++;if(hw(b)!=w)b2++;}
 printf("нормальные входы с нормальным ответом: проверено %u, расхождений %u\n",n,b2);
 f=fopen("rcp14-zen5.u16le","wb");fwrite(p,2,65536,f);fclose(f);}
