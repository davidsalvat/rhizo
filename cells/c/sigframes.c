// Hostile signal frames (change `add-signals`, task 2.5, design D13), one
// part per argument; the in-kernel tests run them:
//
// - `forge`: prints `ready`, waits for the file `/seed`, and makes one
//   forged return from a handler from that seed. It prints the kind of
//   forgery and what the kernel must do with it: `back` (the frame loads
//   with what a cell may not set left out: privilege and interrupt bits,
//   other selectors, SIGKILL and SIGSTOP in the mask), then `back ok` once
//   it checked so; or `segv` (the frame is refused and the cell ends with
//   SIGSEGV): a kernel, non-canonical or too high pc or sp, FP state of a
//   wrong size or magic or with reserved bits, an unknown record, or a
//   frame that is misaligned, unmapped or in the kernel half;
// - `neighbour`: computes in integer and FP registers until the file
//   `/end` exists, checking each round, then prints `neighbour ok`;
// - `nowhere STACK WHERE`: a handler for SIGUSR1 that cannot be entered,
//   its stack (STACK `stack`, or `alt` for an alternate stack) unmapped,
//   read-only, in the kernel half or past the cell's memory limit (WHERE
//   `unmapped`, `readonly`, `kernel` or `limit`); the cell must end with
//   SIGSEGV. It prints what it prepared first, and `handled` if the
//   handler ran;
// - `selectors`: on x86_64, prints the CPU's vendor and family, then `cs`
//   and `ss` as the cell finds them right after a system call (the kernel
//   returns by `SYSRET`) and right after a signal handler's return (by
//   `IRETQ`); prints nothing on AArch64.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <ucontext.h>
#include <unistd.h>

#define USER_END 0x00007ffffffff000ULL
#define KERNEL 0xffff800000000000ULL
#define NONCANONICAL 0x0000800000000000ULL

static uint64_t state;

static uint64_t next(void) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state;
}

static void wait_for(const char *path) {
    while (access(path, F_OK) != 0) {
        usleep(1000);
    }
}

// A page that is mapped nowhere in the cell.
static uint64_t unmapped(void) {
    void *p = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED || munmap(p, 4096) != 0) {
        printf("mmap failed\n");
        exit(1);
    }
    return (uint64_t)p;
}

// Returns from a handler with the frame at `sp`, wherever that is.
static void __attribute__((noreturn)) sigreturn_at(uint64_t sp) {
#if defined(__aarch64__)
    __asm__ volatile("mov sp, %0\n mov x8, #139\n svc #0" ::"r"(sp) : "memory", "x8");
#else
    // The handler's `ret` popped `pretcode`: the frame is 8 bytes below.
    __asm__ volatile("mov %0, %%rsp\n mov $15, %%eax\n syscall" ::"r"(sp + 8) : "memory", "rax");
#endif
    __builtin_unreachable();
}

// Sends SIGUSR1 to itself with `sp` there, so that the kernel builds the
// handler's frame below it.
static void kill_with_sp(uint64_t sp) {
    long pid = getpid();
#if defined(__aarch64__)
    register long x0 __asm__("x0") = pid;
    register long x1 __asm__("x1") = SIGUSR1;
    __asm__ volatile("mov x9, sp\n mov sp, %2\n mov x8, #129\n svc #0\n mov sp, x9"
                     : "+r"(x0)
                     : "r"(x1), "r"(sp)
                     : "memory", "x8", "x9");
#else
    __asm__ volatile("mov %%rsp, %%r12\n mov %2, %%rsp\n mov $62, %%eax\n syscall\n mov %%r12, %%rsp"
                     :
                     : "D"(pid), "S"((long)SIGUSR1), "r"(sp)
                     : "memory", "rax", "rcx", "r11", "r12");
#endif
}

enum outcome { BACK, SEGV };

struct kind {
    const char *name;
    enum outcome outcome;
};

// The kinds of forgery, the same list on both architectures where they
// apply.
enum {
    PRIVILEGE,
    MASK,
    SELECTORS,
    PC_KERNEL,
    PC_NONCANONICAL,
    PC_HIGH,
    SP_KERNEL,
    SP_NONCANONICAL,
    FP_MAGIC,
    FP_SIZE,
    FP_RESERVED,
    FP_RECORD,
    FP_AREA,
    AT_MISALIGNED,
    AT_UNMAPPED,
    AT_KERNEL,
    KINDS,
};

static const struct kind kinds[KINDS] = {
    [PRIVILEGE] = {"privilege", BACK},
    [MASK] = {"mask", BACK},
    [SELECTORS] = {"selectors", BACK},
    [PC_KERNEL] = {"pc-kernel", SEGV},
    [PC_NONCANONICAL] = {"pc-noncanonical", SEGV},
    [PC_HIGH] = {"pc-high", SEGV},
    [SP_KERNEL] = {"sp-kernel", SEGV},
    [SP_NONCANONICAL] = {"sp-noncanonical", SEGV},
    [FP_MAGIC] = {"fp-magic", SEGV},
    [FP_SIZE] = {"fp-size", SEGV},
    [FP_RESERVED] = {"fp-reserved", SEGV},
    [FP_RECORD] = {"fp-record", SEGV},
    [FP_AREA] = {"fp-area", SEGV},
    [AT_MISALIGNED] = {"at-misaligned", SEGV},
    [AT_UNMAPPED] = {"at-unmapped", SEGV},
    [AT_KERNEL] = {"at-kernel", SEGV},
};

// Whether `kind` applies on this architecture: AArch64 has no selectors
// and no FP area apart from the frame; x86_64's FXSAVE area has a fixed
// size, no magic and no records.
static int applies(int kind) {
#if defined(__aarch64__)
    return kind != SELECTORS && kind != FP_AREA;
#else
    return kind != FP_MAGIC && kind != FP_SIZE && kind != FP_RECORD;
#endif
}

static int kind;
static uint64_t unmapped_page;

#if defined(__x86_64__)
static unsigned short selector_cs, selector_ss;
#endif

static void forge(int sig, siginfo_t *info, void *context) {
    (void)sig;
    (void)info;
    ucontext_t *uc = context;
    uint64_t r = next();
#if defined(__aarch64__)
    mcontext_t *mc = &uc->uc_mcontext;
    uint8_t *fp = (uint8_t *)mc->__reserved;
    switch (kind) {
    case PRIVILEGE:
        // EL1h, AArch32, DAIF, BTYPE, IL, SS, PAN, UAO, DIT, TCO: at
        // least the exception level, and more at random.
        mc->pstate |= 0x5 | (r & 0x03f00fdfULL);
        break;
    case PC_KERNEL:
        mc->pc = KERNEL | (r & 0x7ffffffffffcULL);
        break;
    case PC_NONCANONICAL:
        mc->pc = NONCANONICAL | (r & 0x7ffffffffffcULL);
        break;
    case PC_HIGH:
        mc->pc = USER_END + (r & 0xffc);
        break;
    case SP_KERNEL:
        mc->sp = KERNEL | (r & 0x7ffffffffff0ULL);
        break;
    case SP_NONCANONICAL:
        mc->sp = NONCANONICAL | (r & 0x7ffffffffff0ULL);
        break;
    case FP_MAGIC:
        *(uint32_t *)fp ^= (uint32_t)(r | 1);
        break;
    case FP_SIZE:
        *(uint32_t *)(fp + 4) += (uint32_t)((r % 64) + 1) * ((r & 64) ? 16 : -16);
        break;
    case FP_RESERVED:
        // A bit of FPSR or FPCR no cell may set.
        if (r & 1) {
            *(uint32_t *)(fp + 8) |= 1u << (8 + (r >> 1) % 19); // FPSR 8..26
        } else {
            *(uint32_t *)(fp + 12) |= 1u << (27 + (r >> 1) % 5); // FPCR 27..31
        }
        break;
    case FP_RECORD: {
        // A record no kernel knows after the FP/SIMD one, where the
        // null record must be.
        uint32_t *rec = (uint32_t *)(fp + 528);
        rec[0] = (uint32_t)(r >> 8) | 1;
        if (rec[0] == 0x45535201) { // the syndrome's, which may be there
            rec[0] ^= 2;
        }
        rec[1] = 16;
        break;
    }
    }
#else
    greg_t *g = uc->uc_mcontext.gregs;
    switch (kind) {
    case PRIVILEGE:
        // IOPL, NT, VM, VIF, VIP set, IF cleared, at random but at least
        // IOPL 3.
        g[REG_EFL] |= (3 << 12) | (r & (1 << 14 | 1 << 17 | 1 << 19 | 1 << 20));
        if (r & 1) {
            g[REG_EFL] &= ~(1 << 9);
        }
        break;
    case SELECTORS: {
        // The kernel's code and data selectors, or any other.
        unsigned long long cs = (r & 1) ? 0x08 : (r >> 8) & 0xffff;
        unsigned long long ss = (r & 2) ? 0x10 : (r >> 24) & 0xffff;
        g[REG_CSGSFS] = (g[REG_CSGSFS] & 0x0000ffffffff0000ULL) | cs | ss << 48;
        break;
    }
    case PC_KERNEL:
        g[REG_RIP] = KERNEL | (r & 0x7fffffffffffULL);
        break;
    case PC_NONCANONICAL:
        g[REG_RIP] = NONCANONICAL | (r & 0x7fffffffffffULL);
        break;
    case PC_HIGH:
        g[REG_RIP] = USER_END + (r & 0xfff);
        break;
    case SP_KERNEL:
        g[REG_RSP] = KERNEL | (r & 0x7fffffffffffULL);
        break;
    case SP_NONCANONICAL:
        g[REG_RSP] = NONCANONICAL | (r & 0x7fffffffffffULL);
        break;
    case FP_RESERVED:
        uc->uc_mcontext.fpregs->mxcsr |= 1u << (16 + r % 16);
        break;
    case FP_AREA: {
        uint64_t at[3] = {KERNEL | (r & 0x7fffffffffc0ULL), NONCANONICAL | (r & 0x7fffffffffc0ULL),
                          unmapped_page};
        uc->uc_mcontext.fpregs = (fpregset_t)at[r % 3];
        break;
    }
    }
#endif
    if (kind == MASK) {
        // SIGKILL and SIGSTOP, which no mask holds, and SIGUSR2, which it
        // may.
        ((unsigned long *)&uc->uc_sigmask)[0] |=
            1UL << (SIGKILL - 1) | 1UL << (SIGSTOP - 1) | 1UL << (SIGUSR2 - 1);
    }
    if (kind == AT_MISALIGNED || kind == AT_UNMAPPED || kind == AT_KERNEL) {
        uint64_t at;
        if (kind == AT_KERNEL) {
            at = (r & 1) ? KERNEL | (r & 0x7ffffffffff0ULL) : NONCANONICAL | (r & 0x7ffffffffff0ULL);
        } else if (kind == AT_UNMAPPED) {
            at = unmapped_page + (r & 0xff0);
        } else {
#if defined(__aarch64__)
            at = ((uint64_t)&r & ~15ULL) + 1 + r % 15; // its stack, off by 1 to 15
#else
            at = unmapped_page + 1 + (r & 0xffe); // x86_64 takes any alignment
#endif
        }
        sigreturn_at(at);
    }
}

static void fail(const char *what) {
    printf("back bad: %s\n", what);
    exit(1);
}

static int forged(void) {
    printf("ready\n");
    fflush(stdout);
    wait_for("/seed");
    FILE *f = fopen("/seed", "r");
    unsigned long long seed = 0;
    if (f == NULL || fscanf(f, "%llu", &seed) != 1) {
        printf("no seed\n");
        return 1;
    }
    fclose(f);
    state = seed * 0x9e3779b97f4a7c15ULL | 1;
    do {
        kind = (int)(next() % KINDS);
    } while (!applies(kind));
    unmapped_page = unmapped();
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = forge;
    sa.sa_flags = SA_SIGINFO;
    if (sigaction(SIGUSR1, &sa, NULL) != 0) {
        printf("sigaction failed\n");
        return 1;
    }
#if defined(__x86_64__)
    __asm__ volatile("mov %%cs, %0\n mov %%ss, %1" : "=r"(selector_cs), "=r"(selector_ss));
#endif
    printf("%s %s\n", kinds[kind].name, kinds[kind].outcome == BACK ? "back" : "segv");
    fflush(stdout);
    raise(SIGUSR1);
    // Only frames the kernel loads come back here.
    if (kinds[kind].outcome != BACK) {
        fail("a refused frame came back");
    }
#if defined(__x86_64__)
    unsigned long flags;
    unsigned short cs, ss;
    __asm__ volatile("pushfq\n popq %0" : "=r"(flags));
    __asm__ volatile("mov %%cs, %0\n mov %%ss, %1" : "=r"(cs), "=r"(ss));
    if (flags & (3 << 12 | 1 << 14 | 1 << 17 | 1 << 19 | 1 << 20)) {
        fail("privileged flags");
    }
    if (!(flags & (1 << 9))) {
        fail("interrupts off");
    }
    if (cs != selector_cs || ss != selector_ss) {
        printf("cs %#x ss %#x, before %#x %#x, kind %d state %#llx seed %llu\n", cs, ss,
               selector_cs, selector_ss, kind, (unsigned long long)state, seed);
        fail("selectors");
    }
#endif
    if (kind == MASK) {
        uint64_t mask = 0;
        if (syscall(SYS_rt_sigprocmask, SIG_BLOCK, NULL, &mask, 8) != 0) {
            fail("rt_sigprocmask");
        }
        if (mask & (1ULL << (SIGKILL - 1) | 1ULL << (SIGSTOP - 1))) {
            fail("SIGKILL or SIGSTOP blocked");
        }
        if (!(mask & 1ULL << (SIGUSR2 - 1))) {
            fail("the mask did not load");
        }
    }
    printf("back ok\n");
    return 0;
}

static int neighbour(void) {
    static uint64_t words[4096];
    uint64_t sum = 0, want = 0;
    double f = 0, fwant = 0;
    for (int round = 0;; round++) {
        sum = 0;
        f = 0;
        for (int i = 0; i < 4096; i++) {
            words[i] = (uint64_t)i * 0x9e3779b97f4a7c15ULL;
            sum += words[i] ^ (sum << 1);
            f += (double)i * 0.5;
        }
        if (round == 0) {
            want = sum;
            fwant = f;
        } else if (sum != want || f != fwant) {
            printf("neighbour disturbed in round %d\n", round);
            return 1;
        }
        if (access("/end", F_OK) == 0) {
            break;
        }
    }
    printf("neighbour ok\n");
    return 0;
}

static volatile sig_atomic_t handled;

static void on_usr1(int sig) {
    (void)sig;
    handled = 1;
}

static int nowhere(const char *stack, const char *where) {
    int alt = strcmp(stack, "alt") == 0, limit = 0;
    uint64_t at;
    size_t size = 64 << 10;
    if (strcmp(where, "unmapped") == 0) {
        at = unmapped();
    } else if (strcmp(where, "readonly") == 0) {
        void *p = mmap(NULL, size, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (p == MAP_FAILED) {
            printf("mmap failed\n");
            return 1;
        }
        at = (uint64_t)p;
    } else if (strcmp(where, "kernel") == 0) {
        at = KERNEL;
    } else if (strcmp(where, "limit") == 0) {
        // Its own stack 1 MiB below where it is, which the kernel grows on
        // demand, once the cell holds every page it may have (below).
        at = (((uint64_t)&size - (1 << 20)) & ~15ULL) - size;
        limit = 1;
    } else {
        return 2;
    }
    // The handler and its stack first: they take kernel memory too.
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_usr1;
    sa.sa_flags = alt ? SA_ONSTACK : 0;
    if (sigaction(SIGUSR1, &sa, NULL) != 0) {
        printf("sigaction failed\n");
        return 1;
    }
    if (alt) {
        stack_t ss = {.ss_sp = (void *)at, .ss_size = size, .ss_flags = 0};
        if (sigaltstack(&ss, NULL) != 0) {
            printf("sigaltstack refused: errno %d\n", errno);
            return 0;
        }
    }
    printf("%s %s\n", stack, where);
    fflush(stdout);
    if (limit) {
        for (;;) {
            char *q = mmap(NULL, 1 << 20, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
            if (q == MAP_FAILED) {
                break;
            }
            for (int i = 0; i < 1 << 20; i += 4096) {
                q[i] = 1;
            }
        }
        while (sbrk(4096) != (void *)-1) {
            *((char *)sbrk(0) - 1) = 1;
        }
    }
    if (alt) {
        raise(SIGUSR1);
    } else {
        kill_with_sp(at + size);
    }
    printf(handled ? "handled\n" : "not handled\n");
    return 0;
}

#if defined(__x86_64__)
static void past_ud2(int sig, siginfo_t *info, void *context) {
    (void)sig;
    (void)info;
    ((ucontext_t *)context)->uc_mcontext.gregs[REG_RIP] += 2;
}
#endif

static int selectors(void) {
#if defined(__x86_64__)
    unsigned short cs, ss;
    unsigned int a, b, c, d;
    char vendor[13];
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "a"(0));
    memcpy(vendor, &b, 4);
    memcpy(vendor + 4, &d, 4);
    memcpy(vendor + 8, &c, 4);
    vendor[12] = 0;
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "a"(1));
    unsigned int family = (a >> 8) & 0xf;
    if (family == 0xf) {
        family += (a >> 20) & 0xff;
    }
    printf("cpu %s family %#x\n", vendor, family);
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = past_ud2;
    sa.sa_flags = SA_SIGINFO;
    if (sigaction(SIGILL, &sa, NULL) != 0) {
        printf("sigaction failed\n");
        return 1;
    }
    __asm__ volatile("syscall\n mov %%cs, %0\n mov %%ss, %1"
                     : "=r"(cs), "=r"(ss)
                     : "a"(SYS_getpid)
                     : "rcx", "r11", "memory");
    printf("system call: cs %#x ss %#x\n", cs, ss);
    // `ud2` raises SIGILL, whose handler steps past it, and `rt_sigreturn`
    // comes back to the next instruction. The kernel returns by SYSRET only
    // when RCX holds the cell's pc and R11 its flags (`prepare_entry`);
    // RCX is 0 here, so it returns by IRETQ.
    __asm__ volatile("xor %%ecx, %%ecx\n ud2\n mov %%cs, %0\n mov %%ss, %1"
                     : "=r"(cs), "=r"(ss)
                     :
                     : "rcx", "memory");
    printf("signal return: cs %#x ss %#x\n", cs, ss);
#endif
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "forge") == 0) {
        return forged();
    }
    if (argc > 1 && strcmp(argv[1], "neighbour") == 0) {
        return neighbour();
    }
    if (argc > 1 && strcmp(argv[1], "selectors") == 0) {
        return selectors();
    }
    if (argc > 3 && strcmp(argv[1], "nowhere") == 0) {
        return nowhere(argv[2], argv[3]);
    }
    return 2;
}
