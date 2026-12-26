// Signal handlers through glibc (change `add-signals`, task 2.1): raise
// with and without SA_SIGINFO, the mask while a handler runs and after it
// returns, registers and FP state kept across a handler, an alternate
// stack, a handler interrupted by another signal, SA_RESETHAND, a signal
// raised by another thread and one sent to a thread that spins without a
// system call, blocked signals kept although ignored, and the timer:
// `pause` woken by `setitimer`, a loop without system calls interrupted,
// a timer that re-arms, `getitimer` and `alarm`. On AArch64 glibc
// installs handlers without SA_RESTORER, so each handler returns through
// the kernel's return page. Checked natively
// on Linux too (cells/expected.rs).
//
// With an argument, one part alone: `raise`, `altstack`, `default`
// (SIGUSR1 raised without a handler: the program ends by it), or `timer`
// (which also prints how long `pause` and the busy loop waited, in ms),
// or `timer-threads`, `timer-storm`, `sleep-storm` and `first-read` (below), or the
// benchmarks `bench-raise` (SIGUSR2 starts 1000 raises of SIGUSR1, each
// with its handler; the host times them), `rally` and `bench-alarm`.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/time.h>
#include <time.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef SYS_pidfd_send_signal
#define SYS_pidfd_send_signal 424
#endif

static volatile sig_atomic_t hits, order;
static volatile int seen_signo, seen_code, seen_pid, blocked_ok;
static volatile pid_t handled_on;
static volatile uintptr_t local_at;
static volatile int on_alt;
static volatile double clobber;

static void fail(const char *what) {
    printf("%s failed\n", what);
    exit(1);
}

static void on(int sig, void (*fn)(int), int flags, int also) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = fn;
    sa.sa_flags = flags;
    sigemptyset(&sa.sa_mask);
    if (also)
        sigaddset(&sa.sa_mask, also);
    if (sigaction(sig, &sa, NULL) != 0)
        fail("sigaction");
}

static void count(int sig) {
    (void)sig;
    hits++;
}

static void part_raise(void) {
    on(SIGUSR1, count, 0, 0);
    hits = 0;
    if (raise(SIGUSR1) != 0 || hits != 1)
        fail("raise");
    printf("raise ok\n");
}

static void info(int sig, siginfo_t *si, void *uc) {
    (void)uc;
    seen_signo = si->si_signo;
    seen_code = si->si_code;
    seen_pid = si->si_pid;
    sigset_t now;
    sigprocmask(SIG_BLOCK, NULL, &now);
    blocked_ok = sigismember(&now, sig) && sigismember(&now, SIGUSR2);
    // FP/SIMD registers the interrupted code holds are the handler's to use.
    double x = 1.0;
    for (int i = 0; i < 100; i++)
        x = x * 1.000001 + 0.5;
    clobber = x;
}

static void part_info(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = info;
    sa.sa_flags = SA_SIGINFO;
    sigemptyset(&sa.sa_mask);
    sigaddset(&sa.sa_mask, SIGUSR2);
    if (sigaction(SIGUSR1, &sa, NULL) != 0)
        fail("sigaction");
    double a = 3.25, b = 0.125;
    for (int i = 0; i < 3; i++) {
        a = a * 2 + b;
        raise(SIGUSR1);
        b = b + a / 1024;
    }
    if (seen_signo != SIGUSR1 || seen_code != SI_TKILL || seen_pid != getpid())
        fail("siginfo");
    printf("siginfo ok\n");
    sigset_t now;
    sigprocmask(SIG_BLOCK, NULL, &now);
    if (!blocked_ok || sigismember(&now, SIGUSR1) || sigismember(&now, SIGUSR2))
        fail("mask");
    printf("mask ok\n");
    printf("fp kept: %.6f %.6f\n", a, b);
}

static void where(int sig) {
    (void)sig;
    int here;
    local_at = (uintptr_t)&here;
    stack_t ss;
    sigaltstack(NULL, &ss);
    on_alt = (ss.ss_flags & SS_ONSTACK) != 0;
}

static void part_altstack(void) {
    size_t size = 64 * 1024;
    char *mem = malloc(size);
    stack_t ss = {.ss_sp = mem, .ss_size = size, .ss_flags = 0};
    if (mem == NULL || sigaltstack(&ss, NULL) != 0)
        fail("sigaltstack");
    on(SIGUSR2, where, SA_ONSTACK, 0);
    raise(SIGUSR2);
    uintptr_t at = local_at;
    if (at < (uintptr_t)mem || at >= (uintptr_t)mem + size || !on_alt)
        fail("altstack");
    // Without SA_ONSTACK: the thread's own stack.
    on(SIGUSR2, where, 0, 0);
    raise(SIGUSR2);
    if (local_at >= (uintptr_t)mem && local_at < (uintptr_t)mem + size)
        fail("own stack");
    stack_t off = {.ss_flags = SS_DISABLE};
    sigaltstack(&off, NULL);
    printf("altstack ok\n");
}

static void second(int sig) {
    (void)sig;
    order = order * 10 + 2;
}

static void first(int sig) {
    (void)sig;
    order = order * 10 + 1;
    raise(SIGUSR2);
    order = order * 10 + 3;
}

// A handler whose first instruction reads `si_signo` into `first_seen`,
// before anything is written to its stack.
static volatile int first_seen;
void first_read(int, siginfo_t *, void *);
#if defined(__x86_64__)
__asm__(".text\nfirst_read:\n"
        "  movl (%rsi), %eax\n"
        "  movl %eax, first_seen(%rip)\n"
        "  lock addq $0, (%rsp)\n"
        "  ret\n");
#else
__asm__(".text\nfirst_read:\n"
        "  ldr w2, [x1]\n"
        "  adrp x3, first_seen\n"
        "  str w2, [x3, :lo12:first_seen]\n"
        "  ret\n");
#endif

static void *spins(void *arg) {
    (void)arg;
    for (;;)
        ;
    return NULL;
}

// Reads every page of its alternate stack, prints a dot, sleeps 1 ms, and
// again, until a SIGUSR1 comes; its handler must read what the kernel wrote
// there. Then clears the stack and prints `!`. `threads`: beside a thread
// that spins.
static void part_first_read(int threads) {
    static volatile char stack[65536] __attribute__((aligned(4096)));
    stack_t alt = {.ss_sp = (void *)stack, .ss_size = sizeof stack};
    struct sigaction sa = {.sa_sigaction = first_read,
                           .sa_flags = SA_SIGINFO | SA_ONSTACK};
    struct timespec ms = {.tv_nsec = 1000000};
    pthread_t other;
    if (sigaltstack(&alt, NULL) != 0 || sigaction(SIGUSR1, &sa, NULL) != 0)
        fail("sigaltstack");
    if (threads && pthread_create(&other, NULL, spins, NULL) != 0)
        fail("pthread_create");
    for (;;) {
        first_seen = -1;
        while (first_seen == -1) {
            for (size_t i = 0; i < sizeof stack; i += 4096)
                (void)stack[i];
            printf(".");
            nanosleep(&ms, NULL);
        }
        if (first_seen != SIGUSR1) {
            printf("read %d", first_seen);
            exit(1);
        }
        memset((void *)stack, 0, sizeof stack);
        printf("!");
    }
}

static void part_nested(void) {
    on(SIGUSR1, first, 0, 0);
    on(SIGUSR2, second, 0, 0);
    order = 0;
    raise(SIGUSR1);
    if (order != 123)
        fail("nested");
    printf("nested ok\n");
}

static void part_resethand(void) {
    on(SIGUSR2, count, SA_RESETHAND, 0);
    hits = 0;
    raise(SIGUSR2);
    struct sigaction now;
    sigaction(SIGUSR2, NULL, &now);
    if (hits != 1 || now.sa_handler != SIG_DFL)
        fail("resethand");
    printf("resethand ok\n");
}

static void mark(int sig) {
    (void)sig;
    handled_on = (pid_t)syscall(SYS_gettid);
    hits++;
}

static volatile pid_t raiser;

static void *raise_in_thread(void *arg) {
    (void)arg;
    raiser = (pid_t)syscall(SYS_gettid);
    raise(SIGUSR1);
    return NULL;
}

static void *kill_main(void *arg) {
    pthread_kill(*(pthread_t *)arg, SIGUSR1);
    return NULL;
}

static void part_threads(void) {
    on(SIGUSR1, mark, 0, 0);
    hits = 0;
    pthread_t t;
    if (pthread_create(&t, NULL, raise_in_thread, NULL) != 0)
        fail("pthread_create");
    pthread_join(t, NULL);
    if (hits != 1 || handled_on != raiser)
        fail("thread");
    printf("thread ok\n");
    // The main thread spins without a system call until its handler ran.
    hits = 0;
    pthread_t self = pthread_self();
    if (pthread_create(&t, NULL, kill_main, &self) != 0)
        fail("pthread_create");
    while (hits == 0) {
    }
    pthread_join(t, NULL);
    if (handled_on != (pid_t)syscall(SYS_gettid))
        fail("pthread_kill");
    printf("pthread_kill ok\n");
}

// A blocked signal is kept although ignored, by default (SIGCHLD) or by
// SIG_IGN (SIGUSR2), for sigtimedwait to take; unblocked while ignored, or
// when an ignoring action is set, it is dropped.
static void part_ignored(void) {
    sigset_t set, old;
    struct timespec zero = {0, 0};
    sigemptyset(&set);
    sigaddset(&set, SIGCHLD);
    sigaddset(&set, SIGUSR2);
    sigprocmask(SIG_BLOCK, &set, &old);
    signal(SIGUSR2, SIG_IGN);
    raise(SIGCHLD);
    raise(SIGUSR2);
    // The lowest number first: SIGUSR2 (12), then SIGCHLD (17).
    if (sigtimedwait(&set, NULL, &zero) != SIGUSR2)
        fail("blocked SIG_IGN kept");
    if (sigtimedwait(&set, NULL, &zero) != SIGCHLD)
        fail("blocked SIGCHLD kept");
    raise(SIGCHLD);
    sigprocmask(SIG_UNBLOCK, &set, NULL);
    sigprocmask(SIG_BLOCK, &set, NULL);
    if (sigtimedwait(&set, NULL, &zero) != -1 || errno != EAGAIN)
        fail("unblocked and ignored dropped");
    raise(SIGUSR2);
    signal(SIGUSR2, SIG_IGN);
    if (sigtimedwait(&set, NULL, &zero) != -1 || errno != EAGAIN)
        fail("ignoring action drops");
    signal(SIGUSR2, SIG_DFL);
    sigprocmask(SIG_SETMASK, &old, NULL);
    printf("ignored ok\n");
}

static volatile sig_atomic_t alarms;

static void on_alarm(int sig) {
    (void)sig;
    alarms++;
}

static long ms_since(const struct timespec *t0) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (t.tv_sec - t0->tv_sec) * 1000 + (t.tv_nsec - t0->tv_nsec) / 1000000;
}

// How long, in ms, a timer of `us` took to interrupt `pause` (`sleep`)
// or a loop without system calls; never less than `us`.
static long one_timer(long us, int sleep) {
    struct itimerval it;
    struct timespec t0;
    memset(&it, 0, sizeof it);
    it.it_value.tv_usec = us;
    alarms = 0;
    clock_gettime(CLOCK_MONOTONIC, &t0);
    if (setitimer(ITIMER_REAL, &it, NULL) != 0)
        fail("setitimer");
    if (sleep) {
        if (pause() != -1 || errno != EINTR)
            fail("pause woken by its timer");
    } else {
        while (alarms == 0) {
        }
    }
    long took = ms_since(&t0);
    if (alarms != 1 || took < us / 1000)
        fail("a timer on time");
    return took;
}

// The median of `n` (odd, at most 5) timers of `us` in `pause`, each one
// checked by one_timer.
static long median_timer(long us, int n) {
    long t[5];
    for (int i = 0; i < n; i++) {
        long v = one_timer(us, 1);
        int j = i;
        for (; j > 0 && t[j - 1] > v; j--)
            t[j] = t[j - 1];
        t[j] = v;
    }
    return t[n / 2];
}

// `timer-busy`: once `/go` is there, a loop without system calls until a
// 20 ms `setitimer`, 9 times. The kernel's test counts the ticks that find
// one due.
static void part_timer_busy(void) {
    on(SIGALRM, on_alarm, 0, 0);
    printf("ready\n");
    while (access("/go", F_OK) != 0)
        usleep(1000);
    for (int i = 0; i < 9; i++)
        one_timer(20000, 0);
    printf("busy ok\n");
}

// The timer: `pause` until a 50 ms `setitimer` (the median of 5 tries, so a
// host that stops the machine for a while does not move it), three periods
// of a 10 ms one read back with `getitimer`, and `alarm` returning the
// seconds left.
static void part_timer(int verbose) {
    struct itimerval it, cur;
    on(SIGALRM, on_alarm, 0, 0);
    long slept = median_timer(50000, 5);
    memset(&it, 0, sizeof it);
    alarms = 0;
    it.it_interval.tv_usec = 10000;
    it.it_value.tv_usec = 10000;
    setitimer(ITIMER_REAL, &it, NULL);
    while (alarms < 3) {
    }
    if (getitimer(ITIMER_REAL, &cur) != 0 || cur.it_interval.tv_sec != 0 ||
        cur.it_interval.tv_usec != 10000 || cur.it_value.tv_sec != 0 ||
        cur.it_value.tv_usec > 10000 || cur.it_value.tv_usec == 0)
        fail("a timer that re-arms");
    memset(&it, 0, sizeof it);
    setitimer(ITIMER_REAL, &it, &cur);
    if (cur.it_interval.tv_usec != 10000)
        fail("the old setting");
    alarm(5);
    if (alarm(0) != 5)
        fail("alarm");
    signal(SIGALRM, SIG_DFL);
    if (verbose)
        printf("pause %ld ms\n", slept);
    printf("timer ok\n");
}

// `timer-threads`: a timer every 50 ms while every thread waits, one in
// `pause` and the main one in `sem_wait`; whichever takes `SIGALRM`
// returns with `EINTR` and ends the program. With `blocked`, the main
// thread blocks `SIGALRM` and waits in `pthread_join`: the one in `pause`
// takes it. The timer repeats, as a thread may take it before it waits.
static sem_t never;

static void *pauses(void *arg) {
    (void)arg;
    if (pause() != -1 || errno != EINTR)
        fail("pause");
    printf("timer threads ok\n");
    exit(0);
}

static void part_timer_threads(int blocked) {
    struct itimerval it;
    pthread_t t;
    on(SIGALRM, on_alarm, 0, 0);
    if (pthread_create(&t, NULL, pauses, NULL) != 0)
        fail("start");
    if (blocked) {
        sigset_t set;
        sigemptyset(&set);
        sigaddset(&set, SIGALRM);
        pthread_sigmask(SIG_BLOCK, &set, NULL);
    }
    memset(&it, 0, sizeof it);
    it.it_value.tv_usec = 50000;
    it.it_interval.tv_usec = 50000;
    if (setitimer(ITIMER_REAL, &it, NULL) != 0)
        fail("setitimer");
    if (blocked) {
        pthread_join(t, NULL);
        fail("join");
    }
    sem_init(&never, 0, 0);
    if (sem_wait(&never) != -1 || errno != EINTR)
        fail("sem_wait");
    printf("timer threads ok\n");
    exit(0);
}

// `timer-storm [N]`: `SIGALRM` ignored, a timer every microsecond, and both
// threads (N besides the first) in `pause` for ever. `sleep-storm`: both
// threads sleep 1 ns at a time for ever, what the first should cost at most.
static void *sleeps(void *arg) {
    struct timespec ns = {0, 1};
    if (arg)
        for (;;)
            pause();
    for (;;)
        nanosleep(&ns, NULL);
    return NULL;
}

static void part_storm(int timer, int threads) {
    pthread_t t;
    pthread_attr_t small;
    pthread_attr_init(&small);
    pthread_attr_setstacksize(&small, 131072);
    for (int i = 0; i < threads; i++)
        if (pthread_create(&t, &small, sleeps, timer ? &t : NULL) != 0)
            fail("start");
    if (timer) {
        struct itimerval it = {{0, 1}, {0, 1}};
        signal(SIGALRM, SIG_IGN);
        setitimer(ITIMER_REAL, &it, NULL);
    }
    printf("storming\n");
    sleeps(timer ? &t : NULL);
}

static void part_bench_raise(void) {
    on(SIGUSR1, count, 0, 0);
    on(SIGUSR2, count, 0, 0);
    hits = 0;
    pause();
    for (int i = 0; i < 1000; i++)
        raise(SIGUSR1);
    if (hits != 1001)
        fail("bench-raise");
}

// Blocks `sig`; `before` is the mask without it.
static void block(int sig, sigset_t *before) {
    sigset_t set;
    sigemptyset(&set);
    sigaddset(&set, sig);
    sigprocmask(SIG_BLOCK, &set, before);
}

static struct timespec rang;

static void note(int sig) {
    (void)sig;
    clock_gettime(CLOCK_MONOTONIC, &rang);
}

static int by_size(const void *a, const void *b) {
    long x = *(const long *)a, y = *(const long *)b;
    return (x > y) - (x < y);
}

// `bench-alarm`: how long after a timer of 1 ms is due its handler runs,
// the median of 100, in ns. Blocked but in `sigsuspend`, which a timer due
// before it is reached still ends.
static void part_bench_alarm(void) {
    long late[100];
    sigset_t waiting;
    block(SIGALRM, &waiting);
    on(SIGALRM, note, 0, 0);
    for (int i = 0; i < 100; i++) {
        struct itimerval it = {{0, 0}, {0, 1000}};
        struct timespec set;
        clock_gettime(CLOCK_MONOTONIC, &set);
        setitimer(ITIMER_REAL, &it, NULL);
        sigsuspend(&waiting);
        late[i] = (rang.tv_sec - set.tv_sec) * 1000000000L + rang.tv_nsec - set.tv_nsec - 1000000;
    }
    qsort(late, 100, sizeof late[0], by_size);
    printf("late_ns=%ld\n", late[50]);
}

static int peer;

static void send_back(int sig) {
    hits++;
    // The last of a rally finds the other cell gone.
    syscall(SYS_pidfd_send_signal, peer, sig, NULL, 0);
}

// `rally ENTRY`: the handler of SIGUSR1 sends it back through the cell
// handle ENTRY; ends after 200 of them.
static void part_rally(const char *entry) {
    sigset_t waiting;
    block(SIGUSR1, &waiting);
    on(SIGUSR1, send_back, 0, 0);
    peer = open(entry, O_PATH);
    if (peer < 0)
        fail("open");
    while (hits < 200)
        sigsuspend(&waiting);
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 1 && strcmp(argv[1], "bench-raise") == 0) {
        part_bench_raise();
        return 0;
    }
    if (argc > 2 && strcmp(argv[1], "rally") == 0) {
        part_rally(argv[2]);
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "bench-alarm") == 0) {
        part_bench_alarm();
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "raise") == 0) {
        part_raise();
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "altstack") == 0) {
        part_altstack();
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "timer") == 0) {
        part_timer(1);
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "timer-busy") == 0) {
        part_timer_busy();
        return 0;
    }
    if (argc > 1 && strcmp(argv[1], "timer-threads") == 0)
        part_timer_threads(argc > 2);
    if (argc > 1 && strcmp(argv[1], "timer-storm") == 0)
        part_storm(1, argc > 2 ? atoi(argv[2]) : 1);
    if (argc > 1 && strcmp(argv[1], "sleep-storm") == 0)
        part_storm(0, 1);
    if (argc > 1 && strcmp(argv[1], "first-read") == 0)
        part_first_read(argc > 2);
    if (argc > 1 && strcmp(argv[1], "default") == 0) {
        printf("raising\n");
        raise(SIGUSR1);
        printf("still here\n");
        return 0;
    }
    part_raise();
    part_info();
    part_altstack();
    part_nested();
    part_resethand();
    part_ignored();
    part_threads();
    part_timer(0);
    return 0;
}
