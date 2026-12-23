/* Measurement only, never merged: the predictor controls the runner's own CPUID shows. */
#include <cpuid.h>
#include <stdio.h>
int main(void) {
  unsigned a = 0, b = 0, c = 0, d = 0, d2 = 0, e = 0;
  __get_cpuid_count(7, 0, &a, &b, &c, &d);
  if (a >= 2) { unsigned x, y, z; __cpuid_count(7, 2, x, y, z, d2); }
  a = b = c = 0;
  unsigned t; __get_cpuid(0x80000008, &a, &b, &c, &t);
  unsigned bb = b; a = c = 0;
  __get_cpuid(0x80000021, &a, &b, &c, &t); e = a;
  printf("RAW 7.0.edx=%x intel_ibrs=%d 7.2.edx=%x 80000008.ebx=%x amd_ibpb=%d amd_ibrs=%d 80000021.eax=%x auto_ibrs=%d\n",
         d, d >> 26 & 1, d2, bb, bb >> 12 & 1, bb >> 14 & 1, e, e >> 8 & 1);
}
