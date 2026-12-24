// Measurement only, never merged: what clearing the branch history costs on
// this CPU, in user space: every instruction of the sequences runs there too.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <unistd.h>
#define N 20000
#define ROUNDS 31
static inline uint64_t now(void) { uint64_t t; __asm__ volatile("isb; mrs %0, cntvct_el0" : "=r"(t)); return t; }
static int cmp(const void *a, const void *b) { double x = *(double *)a, y = *(double *)b; return (x > y) - (x < y); }
static inline void clear(long turns) {
    __asm__ volatile("1: b 2f\n2: subs %0, %0, #1\n b.ne 1b\n dsb sy\n isb" : "+r"(turns) : : "cc");
}
// The kernel's work after an entry, in miniature: branches that must be
// predicted again once the history is gone.
static volatile uint32_t sink;
static __attribute__((noinline)) void work(uint32_t x) {
    for (int i = 0; i < 24; i++) { if (x >> i & 1) sink += i; else sink ^= x; }
}
#define TIME(name, body) do { double r[ROUNDS]; \
    for (int k = 0; k < ROUNDS; k++) { uint64_t t = now(); for (int i = 0; i < N; i++) { body; } r[k] = (now() - t) * 1e9 / hz / N; } \
    qsort(r, ROUNDS, sizeof *r, cmp); printf("HISTORY %-22s %8.1f ns\n", name, r[ROUNDS / 2]); } while (0)
int main(void) {
    uint64_t hz, midr, pfr0, isar2, mmfr1;
    __asm__ volatile("mrs %0, cntfrq_el0" : "=r"(hz));
    __asm__ volatile("mrs %0, midr_el1" : "=r"(midr));
    __asm__ volatile("mrs %0, id_aa64pfr0_el1" : "=r"(pfr0));
    __asm__ volatile("mrs %0, s3_0_c0_c6_2" : "=r"(isar2));
    __asm__ volatile("mrs %0, id_aa64mmfr1_el1" : "=r"(mmfr1));
    printf("HISTORY midr=%#lx csv2=%lu clrbhb=%lu ecbhb=%lu (as Linux shows them) hz=%lu\n", midr, pfr0 >> 56 & 15, isar2 >> 28 & 15, mmfr1 >> 60, hz);
    TIME("nothing", __asm__ volatile(""));
    TIME("isb", __asm__ volatile("isb"));
    TIME("dsb+isb", __asm__ volatile("dsb sy; isb"));
    TIME("clrbhb+isb", __asm__ volatile("hint #22; isb"));
    TIME("loop 8", clear(8));
    TIME("loop 24", clear(24));
    TIME("loop 32", clear(32));
    TIME("loop 38", clear(38));
    TIME("loop 132", clear(132));
    TIME("work", work(0x5a3c96));
    TIME("loop 24 + work", clear(24); work(0x5a3c96));
    TIME("loop 32 + work", clear(32); work(0x5a3c96));
    TIME("syscall", syscall(SYS_getppid));
    TIME("loop 24 + syscall", clear(24); syscall(SYS_getppid));
    TIME("loop 32 + syscall", clear(32); syscall(SYS_getppid));
}
