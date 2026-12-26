// Faults as signals and SIGPIPE (change `add-signals`, task 2.2): a
// handler catches SIGSEGV (an address with no page, then a write to a
// read-only page), SIGILL, SIGBUS (an access off its alignment, where the
// CPU checks it), SIGTRAP and SIGFPE with the si_code and si_addr Linux
// gives, also in a second thread, and leaves by siglongjmp; a write to a pipe without a reader
// raises SIGPIPE besides EPIPE, unless SIGPIPE is ignored or the send has
// MSG_NOSIGNAL. What differs between the architectures is checked against
// what Linux does on each (an integer division by zero traps on x86_64
// only), so the output is the same on both. Checked natively on Linux too
// (cells/expected.rs).
//
// With an argument, one part alone: `pipe_default` (a write without a
// reader at SIGPIPE's default action: the program ends by it),
// `pipe_ignored` (the write returns EPIPE), `blocked` and `ignored` (a
// fault whose signal is blocked or ignored: the program ends by it).
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <ucontext.h>
#include <unistd.h>

static __thread sigjmp_buf env;
static volatile int seen_signo, seen_code, pipes, sink;
static volatile uintptr_t seen_addr, seen_pc;
// An access at `buf + 15` crosses a 16-byte boundary: off its alignment
// even for a CPU that lets atomics be unaligned within 16 bytes (FEAT_LSE2).
static char buf[32] __attribute__((aligned(16)));
static volatile int *read_only;
// An address with no page (through a variable: the compiler cannot see it).
static volatile int *volatile low = (volatile int *)16;

static void fail(const char *what) {
    printf("%s failed\n", what);
    exit(1);
}

#if defined(__x86_64__)
// EFLAGS.AC: with it, an access off its alignment raises #AC in user code.
#define AC_ON() __asm__ volatile("pushfq\n orq $0x40000, (%%rsp)\n popfq" ::: "cc", "memory")
#define AC_OFF() __asm__ volatile("pushfq\n andq $~0x40000, (%%rsp)\n popfq" ::: "cc", "memory")
#endif

static void caught(int sig, siginfo_t *si, void *uc) {
#if defined(__x86_64__)
    AC_OFF(); // a handler keeps the interrupted code's AC, as on Linux
    seen_pc = ((ucontext_t *)uc)->uc_mcontext.gregs[REG_RIP];
#else
    seen_pc = ((ucontext_t *)uc)->uc_mcontext.pc;
#endif
    seen_signo = si->si_signo == sig ? sig : -1;
    seen_code = si->si_code;
    seen_addr = (uintptr_t)si->si_addr;
    siglongjmp(env, 1);
}

static void handle(int sig, void (*fn)(int, siginfo_t *, void *)) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = fn;
    sa.sa_flags = SA_SIGINFO;
    sigemptyset(&sa.sa_mask);
    if (sigaction(sig, &sa, NULL) != 0)
        fail("sigaction");
}

static void read_low(void) { sink = *low; }

static void write_read_only(void) { *read_only = 1; }

static void illegal(void) {
#if defined(__x86_64__)
    __asm__ volatile("ud2");
#else
    __asm__ volatile("udf #0");
#endif
}

static void misaligned(void) {
#if defined(__x86_64__)
    AC_ON();
    sink = *(volatile int *)(buf + 15);
    AC_OFF();
#else
    unsigned v;
    __asm__ volatile("ldxr %w0, [%1]" : "=r"(v) : "r"(buf + 15) : "memory");
    sink = v;
#endif
}

static void breakpoint(void) {
#if defined(__x86_64__)
    __asm__ volatile("int3");
#else
    __asm__ volatile("brk #0");
#endif
}

static void divide(void) {
    volatile int a = 1, b = 0;
    sink = a / b;
}

// Whether `fn` faulted into `caught`.
static int faults(void (*fn)(void)) {
    seen_signo = 0;
    if (sigsetjmp(env, 1) == 0) {
        fn();
        return 0;
    }
    return 1;
}

static void expect(const char *what, void (*fn)(void), int sig, int code, uintptr_t addr) {
    if (!faults(fn) || seen_signo != sig || seen_code != code || seen_addr != addr) {
        printf("%s: signal %d code %d at %#lx\n", what, seen_signo, seen_code,
               (unsigned long)seen_addr);
        exit(1);
    }
    printf("%s ok\n", what);
}

#if defined(__x86_64__)
static void divide_x87(void) {
    unsigned short unmask_zero = 0x37b;
    __asm__ volatile("fninit; fldcw %0; fld1; fldz; fdivrp; fwait" ::"m"(unmask_zero));
}
#endif

static void part_faults(void) {
    int sigs[] = {SIGSEGV, SIGBUS, SIGILL, SIGFPE, SIGTRAP};
    for (unsigned i = 0; i < sizeof sigs / sizeof sigs[0]; i++)
        handle(sigs[i], caught);
    expect("segv", read_low, SIGSEGV, SEGV_MAPERR, 16);
    read_only = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (read_only == MAP_FAILED || *read_only != 0)
        fail("mmap");
    expect("accerr", write_read_only, SIGSEGV, SEGV_ACCERR, (uintptr_t)read_only);
    // si_addr is the instruction (read from the handler's context first).
    faults(illegal);
#if defined(__x86_64__)
    expect("ill", illegal, SIGILL, ILL_ILLOPN, seen_pc);
    // With KVM, as on Linux, #AC raises SIGBUS; QEMU's TCG never checks
    // alignment, and the access just reads.
    if (faults(misaligned) && (seen_signo != SIGBUS || seen_code != BUS_ADRALN || seen_addr != 0))
        fail("bus");
    printf("bus ok\n");
    expect("trap", breakpoint, SIGTRAP, SI_KERNEL, 0);
    // An x87 error a program unmasked (si_code is not checked: 0 in a cell).
    if (!faults(divide_x87) || seen_signo != SIGFPE)
        fail("x87");
    __asm__ volatile("fninit");
    faults(divide);
    expect("fpe", divide, SIGFPE, FPE_INTDIV, seen_pc);
#else
    expect("ill", illegal, SIGILL, ILL_ILLOPC, seen_pc);
    expect("bus", misaligned, SIGBUS, BUS_ADRALN, (uintptr_t)(buf + 15));
    faults(breakpoint);
    expect("trap", breakpoint, SIGTRAP, TRAP_BRKPT, seen_pc);
    // AArch64 divides by zero without a trap: the quotient is 0.
    sink = 1;
    if (faults(divide) || sink != 0)
        fail("fpe");
    printf("fpe ok\n");
#endif
}

static void *worker(void *arg) {
    (void)arg;
    expect("thread segv", read_low, SIGSEGV, SEGV_MAPERR, 16);
    return NULL;
}

static void count_pipe(int sig) {
    (void)sig;
    pipes++;
}

static void part_pipes(void) {
    int fds[2], sv[2];
    if (pipe(fds) != 0 || close(fds[0]) != 0)
        fail("pipe");
    signal(SIGPIPE, count_pipe);
    if (write(fds[1], "x", 1) != -1 || errno != EPIPE || pipes != 1)
        fail("caught sigpipe");
    signal(SIGPIPE, SIG_IGN);
    if (write(fds[1], "x", 1) != -1 || errno != EPIPE || pipes != 1)
        fail("ignored sigpipe");
    signal(SIGPIPE, SIG_DFL);
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0 || close(sv[1]) != 0)
        fail("socketpair");
    if (send(sv[0], "x", 1, MSG_NOSIGNAL) != -1 || errno != EPIPE)
        fail("MSG_NOSIGNAL");
    printf("sigpipe ok\n");
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    const char *part = argc > 1 ? argv[1] : "";
    if (strcmp(part, "pipe_default") == 0 || strcmp(part, "pipe_ignored") == 0) {
        int fds[2];
        if (pipe(fds) != 0 || close(fds[0]) != 0)
            fail("pipe");
        if (part[5] == 'i')
            signal(SIGPIPE, SIG_IGN);
        printf("writing\n");
        if (write(fds[1], "x", 1) != -1 || errno != EPIPE)
            fail("write");
        printf("epipe ok\n");
        return 0;
    }
    if (strcmp(part, "blocked") == 0 || strcmp(part, "ignored") == 0) {
        if (part[0] == 'b') {
            sigset_t set;
            handle(SIGSEGV, caught);
            sigemptyset(&set);
            sigaddset(&set, SIGSEGV);
            sigprocmask(SIG_BLOCK, &set, NULL);
        } else {
            signal(SIGSEGV, SIG_IGN);
        }
        printf("faulting\n");
        read_low();
        printf("still here\n");
        return 0;
    }
    part_faults();
    pthread_t t;
    if (pthread_create(&t, NULL, worker, NULL) != 0 || pthread_join(t, NULL) != 0)
        fail("thread");
    part_pipes();
    return 0;
}
