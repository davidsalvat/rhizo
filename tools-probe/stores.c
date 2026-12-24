// Measurement only, never merged: the end of Arm's loop three ways, with
// stores that miss the cache still pending in front of it, in user space.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#define N 4000
#define ROUNDS 31
#define SIZE (512ul << 20)
static char *mem; static uint64_t at = 1, hz;
static inline uint64_t now(void) { uint64_t t; __asm__ volatile("isb; mrs %0, cntvct_el0" : "=r"(t)); return t; }
static int cmp(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return (x > y) - (x < y); }
static inline void stores(int n) {
    for (int i = 0; i < n; i++) { at = at * 6364136223846793005ull + 1442695040888963407ull; *(volatile uint64_t *)(mem + ((at >> 20) % (SIZE / 64)) * 64) = at; }
}
#define LOOP(end) do { long t = 32; __asm__ volatile("1: b 2f\n2: subs %0, %0, #1\n b.ne 1b\n" end : "+r"(t) : : "cc", "memory"); } while (0)
#define TIME(name, body) do { double r[ROUNDS]; \
    for (int k = 0; k < ROUNDS; k++) { uint64_t t = now(); for (int i = 0; i < N; i++) { body; } r[k] = (now() - t) * 1e9 / hz / N; } \
    qsort(r, ROUNDS, sizeof *r, cmp); printf("HISTORY %-28s %8.1f ns\n", name, r[ROUNDS / 2]); } while (0)
#define ALL(n) do { printf("HISTORY -- %d stores that miss in front\n", n); \
    TIME("no clearing", stores(n)); \
    TIME("loop 32, dsb sy, isb", stores(n); LOOP("dsb sy\n isb")); \
    TIME("loop 32, dsb nsh, isb", stores(n); LOOP("dsb nsh\n isb")); \
    TIME("loop 32, isb (scale)", stores(n); LOOP("isb")); \
    if (sb) TIME("loop 32, sb", stores(n); LOOP(".inst 0xd50330ff")); } while (0)
int main(void) {
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(hz));
    int sb = getauxval(AT_HWCAP) >> 29 & 1; // HWCAP_SB
    mem = aligned_alloc(2 << 20, SIZE); memset(mem, 1, SIZE);
    printf("HISTORY has SB: %d\n", sb);
    ALL(0); ALL(8); ALL(24); ALL(48);
}
