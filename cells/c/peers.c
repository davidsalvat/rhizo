// Signals between cells (change `add-signals`, task 2.4), one part per
// argument; the in-kernel tests place the cells in the tree:
//
// - `target`: a SA_SIGINFO handler for SIGTERM, then prints `ready` and
//   waits for it; prints who sent it (`si_pid`, `si_uid`, `si_code`), then, below a
//   root, sends SIGUSR1 to number 1 of its domain, its parent, and prints
//   the error;
// - `send N`: sends SIGTERM to number N of its domain, then to N + 40,
//   which no cell has, prints each result and waits to be ended (its
//   children end with it);
// - `grant LABEL [SIG]`: opens `/run/rhizo/cell/LABEL` with O_PATH, prints
//   what reading it and opening it to observe and to give input return,
//   then sends SIG (SIGTERM by default) with pidfd_send_signal and prints
//   the result;
// - `hold LABEL [SIG]`: the same, but prints `ready` once the descriptor is
//   open and waits for the file `/go` before sending;
// - `sink [all]`: a handler for every signal a cell may catch, recording
//   which arrived; prints `ready`, then waits for the file `/end` (with
//   `all`: for every such signal instead) and prints them as `got MASK`,
//   bit N - 1 for signal N;
// - `sweep CHILD`: a sink that, once the file `/go` exists, sends every
//   signal to every number from 1 to 1000 of its domain: to itself and to
//   CHILD only those it may catch, as they must arrive. It prints how many
//   calls to those two failed, how many to the other numbers did not
//   return ESRCH, and what it received, then waits for the file `/end`;
// - `blocker`: blocks every signal, prints `ready`, waits for the file
//   `/end`, then takes every signal pending and prints how many standard
//   and real-time ones it found; `blocker hold` then waits for the file
//   `/stop`;
// - `storm CHILD`: prints `ready`, waits for the file `/go`, then sends
//   CHILD 100 000 signals, every one from 1 to 64 in turn but SIGKILL and
//   SIGSTOP, printing `storming` every 4096 of them, so that a slow host
//   does not take it for stuck; prints how many were sent, refused with
//   EAGAIN and refused otherwise, and waits for the file `/end`.
// - `kept`: blocks SIGUSR1 and sends it to itself, prints `ready`, waits
//   for the file `/go`, then prints its pid, its thread's id, and whether
//   SIGUSR1 is still blocked and pending (the host placed it meanwhile).
// - `nap`: blocks SIGUSR1, prints `ready`, sleeps 100 ms, then prints
//   whether SIGUSR1 is pending.
// - `state MS`: handlers for SIGUSR1 (on an alternate stack), SIGRTMIN and
//   SIGALRM; blocks the first two and sends itself SIGUSR1 once and
//   SIGRTMIN twice, arms a timer of MS ms, prints `ready` and waits in
//   `pause` for its SIGALRM; then unblocks them and prints what their
//   handlers saw (the host suspended or copied it meanwhile).
// - `wait HOW`: a handler for SIGUSR1, SIGUSR2 blocked; prints `ready` and
//   waits for SIGUSR1 in a `nap` (`nanosleep`), a `spin` without calls or a
//   `futex`, or takes SIGUSR2 with `sigtimedwait` (`take`), or waits in
//   `poll` for its standard input (`input`), again if a signal ends the
//   call, and takes a byte of it; prints what the
//   call returned and how often the handler ran (the host saved it
//   meanwhile and loaded a file it changed).
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <linux/futex.h>
#include <poll.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#ifndef SYS_pidfd_send_signal
#define SYS_pidfd_send_signal 424
#endif

static volatile sig_atomic_t hits;
static volatile pid_t from;
static volatile int code;
static volatile uid_t uid;

static void on_term(int sig, siginfo_t *info, void *context) {
    (void)sig;
    (void)context;
    from = info->si_pid;
    uid = info->si_uid;
    code = info->si_code;
    hits++;
}

static int target(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_term;
    sa.sa_flags = SA_SIGINFO;
    sigset_t blocked, waiting;
    sigemptyset(&blocked);
    sigaddset(&blocked, SIGTERM);
    if (sigaction(SIGTERM, &sa, NULL) != 0 || sigprocmask(SIG_BLOCK, &blocked, &waiting) != 0) {
        printf("setup failed (errno %d)\n", errno);
        return 1;
    }
    printf("ready\n");
    fflush(stdout);
    while (hits == 0) {
        sigsuspend(&waiting);
    }
    printf("SIGTERM from %d uid %d code %d\n", (int)from, (int)uid, code);
    if (getpid() != 1) {
        int r = kill(1, SIGUSR1);
        printf("kill parent: %d errno %d\n", r, r == 0 ? 0 : errno);
    }
    return 0;
}

static void result(const char *what, long r) {
    printf("%s: %ld errno %d\n", what, r, r < 0 ? errno : 0);
}

static void wait_for(const char *path) {
    while (access(path, F_OK) != 0) {
        usleep(1000);
    }
}

static int through(const char *label, int wait, int sig) {
    char path[96];
    snprintf(path, sizeof path, "/run/rhizo/cell/%s", label);
    int fd = open(path, O_PATH | O_CLOEXEC);
    if (fd < 0) {
        printf("open: errno %d\n", errno);
        return 1;
    }
    char c;
    result("read", read(fd, &c, 1));
    result("observe", open(path, O_RDONLY));
    result("input", open(path, O_WRONLY));
    if (wait) {
        printf("ready\n");
        fflush(stdout);
        wait_for("/go");
    }
    result("pidfd_send_signal", syscall(SYS_pidfd_send_signal, fd, sig, NULL, 0));
    return 0;
}

static unsigned long long got;

static void on_any(int sig) {
    __atomic_or_fetch(&got, 1ULL << (sig - 1), __ATOMIC_RELAXED);
}

// Whether a cell may catch `sig`: not SIGKILL, SIGSTOP or the two
// real-time signals glibc keeps for itself.
static int catchable(int sig) {
    return sig != SIGKILL && sig != SIGSTOP && sig != 32 && sig != 33;
}

static unsigned long long all_caught(void) {
    unsigned long long all = 0;
    for (int sig = 1; sig <= 64; sig++) {
        if (catchable(sig)) {
            all |= 1ULL << (sig - 1);
        }
    }
    return all;
}

// Installs `on_any` for every signal a cell may catch.
static int catch_all(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_any;
    sa.sa_flags = SA_RESTART;
    for (int sig = 1; sig <= 64; sig++) {
        if (catchable(sig) && sigaction(sig, &sa, NULL) != 0) {
            printf("sigaction %d: errno %d\n", sig, errno);
            return 1;
        }
    }
    printf("ready\n");
    fflush(stdout);
    return 0;
}

static int sink(int all) {
    if (catch_all() != 0) {
        return 1;
    }
    if (all) {
        while (__atomic_load_n(&got, __ATOMIC_RELAXED) != all_caught()) {
            usleep(1000);
        }
    } else {
        wait_for("/end");
    }
    printf("got %llx\n", __atomic_load_n(&got, __ATOMIC_RELAXED));
    return 0;
}

static int sweep(int child) {
    if (catch_all() != 0) {
        return 1;
    }
    wait_for("/go");
    int self = getpid(), failed = 0, reached = 0;
    for (int pid = 1; pid <= 1000; pid++) {
        for (int sig = 1; sig <= 64; sig++) {
            long r;
            if (pid == self || pid == child) {
                if (catchable(sig)) {
                    r = syscall(SYS_kill, pid, sig);
                    failed += r != 0;
                }
            } else {
                r = syscall(SYS_kill, pid, sig);
                reached += !(r == -1 && errno == ESRCH);
            }
        }
    }
    printf("failed %d reached %d got %llx\n", failed, reached,
           __atomic_load_n(&got, __ATOMIC_RELAXED));
    fflush(stdout);
    wait_for("/end"); // its child ends with it
    return 0;
}

static void send(int pid) {
    int r = kill(pid, SIGTERM);
    printf("kill %d: %d errno %d\n", pid, r, r == 0 ? 0 : errno);
}

static int blocker(int hold) {
    uint64_t all = ~0ULL;
    if (syscall(SYS_rt_sigprocmask, SIG_BLOCK, &all, NULL, 8) != 0) {
        printf("rt_sigprocmask: errno %d\n", errno);
        return 1;
    }
    printf("ready\n");
    fflush(stdout);
    wait_for("/end");
    int standard = 0, realtime = 0;
    struct timespec now = {0, 0};
    for (;;) {
        long sig = syscall(SYS_rt_sigtimedwait, &all, NULL, &now, 8);
        if (sig < 0) {
            break;
        }
        if (sig < 32) {
            standard++;
        } else {
            realtime++;
        }
    }
    printf("standard %d realtime %d\n", standard, realtime);
    if (hold) {
        fflush(stdout);
        wait_for("/stop");
    }
    return 0;
}

static int storm(int child) {
    int sent = 0, full = 0, other = 0;
    printf("ready\n");
    fflush(stdout);
    wait_for("/go");
    for (int i = 0; i < 100000; i++) {
        int sig = 1 + i % 64;
        if (sig == SIGKILL || sig == SIGSTOP) {
            continue;
        }
        if (syscall(SYS_kill, child, sig) == 0) {
            sent++;
        } else if (errno == EAGAIN) {
            full++;
        } else {
            other++;
        }
        if (i % 4096 == 4095) {
            printf("storming\n");
            fflush(stdout);
        }
    }
    printf("sent %d full %d other %d\n", sent, full, other);
    fflush(stdout);
    wait_for("/end"); // its child ends with it
    return 0;
}

static int kept(void) {
    sigset_t usr1, now, pending;
    sigemptyset(&usr1);
    sigaddset(&usr1, SIGUSR1);
    sigprocmask(SIG_BLOCK, &usr1, NULL);
    raise(SIGUSR1);
    printf("ready\n");
    fflush(stdout);
    wait_for("/go");
    sigprocmask(SIG_BLOCK, NULL, &now);
    sigpending(&pending);
    printf("pid %d tid %ld blocked %d pending %d\n", getpid(), syscall(SYS_gettid),
           sigismember(&now, SIGUSR1), sigismember(&pending, SIGUSR1));
    return 0;
}

static int nap(void) {
    sigset_t usr1, pending;
    sigemptyset(&usr1);
    sigaddset(&usr1, SIGUSR1);
    sigprocmask(SIG_BLOCK, &usr1, NULL);
    printf("ready\n");
    fflush(stdout);
    usleep(100000);
    sigpending(&pending);
    printf("pending %d\n", sigismember(&pending, SIGUSR1));
    return 0;
}

static volatile sig_atomic_t usr1, rt, alarms, own, now, on_alt;
static char alt[32768];
static pid_t sender; // the cell itself: a resume may give it another number

static void on_state(int sig, siginfo_t *info, void *context) {
    char here;
    (void)context;
    if (sig == SIGALRM) {
        alarms++;
        return;
    }
    own += info->si_pid == sender && info->si_code == SI_USER;
    now += info->si_pid == getpid() && info->si_code == SI_USER;
    if (sig == SIGUSR1) {
        usr1++;
        on_alt = &here >= alt && &here < alt + sizeof alt;
    } else {
        rt++;
    }
}

static int state(int ms) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_state;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    stack_t ss = {.ss_sp = alt, .ss_size = sizeof alt};
    sigset_t held;
    sender = getpid();
    sigemptyset(&held);
    sigaddset(&held, SIGUSR1);
    sigaddset(&held, SIGRTMIN);
    struct itimerval timer = {.it_value = {ms / 1000, ms % 1000 * 1000}};
    if (sigaltstack(&ss, NULL) != 0 || sigaction(SIGUSR1, &sa, NULL) != 0 ||
        sigaction(SIGRTMIN, &sa, NULL) != 0 || sigaction(SIGALRM, &sa, NULL) != 0 ||
        sigprocmask(SIG_BLOCK, &held, NULL) != 0 || kill(getpid(), SIGUSR1) != 0 ||
        kill(getpid(), SIGRTMIN) != 0 || kill(getpid(), SIGRTMIN) != 0 ||
        setitimer(ITIMER_REAL, &timer, NULL) != 0) {
        printf("setup failed (errno %d)\n", errno);
        return 1;
    }
    printf("ready\n");
    fflush(stdout);
    int r = pause(), error = errno, early = usr1 + rt;
    sigprocmask(SIG_UNBLOCK, &held, NULL);
    printf("pause %d errno %d early %d alarms %d usr1 %d rt %d own %d now %d alt %d\n", r,
           error, early, (int)alarms, (int)usr1, (int)rt, (int)own, (int)now, (int)on_alt);
    return 0;
}

static void on_usr1(int sig) {
    (void)sig;
    hits++;
}

static int wait_in(const char *how) {
    static siginfo_t info;
    static int word;
    struct timespec far = {1000, 0}, left;
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = on_usr1;
    sigset_t usr2;
    sigemptyset(&usr2);
    sigaddset(&usr2, SIGUSR2);
    if (sigaction(SIGUSR1, &sa, NULL) != 0 || sigprocmask(SIG_BLOCK, &usr2, NULL) != 0) {
        printf("setup failed (errno %d)\n", errno);
        return 1;
    }
    printf("ready\n");
    fflush(stdout);
    long r = 0;
    if (strcmp(how, "nap") == 0) {
        r = nanosleep(&far, &left);
    } else if (strcmp(how, "take") == 0) {
        r = sigtimedwait(&usr2, &info, &far);
    } else if (strcmp(how, "futex") == 0) {
        r = syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0);
    } else if (strcmp(how, "input") == 0) {
        struct pollfd in = {0, POLLIN, 0};
        while ((r = poll(&in, 1, -1)) < 0 && errno == EINTR) {
        }
        char byte;
        r = r == 1 ? read(0, &byte, 1) : r;
    } else {
        while (hits == 0) {
        }
    }
    printf("%s %ld errno %d handled %d\n", how, r, r < 0 ? errno : 0, (int)hits);
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 2 && strcmp(argv[1], "wait") == 0) {
        return wait_in(argv[2]);
    }
    if (argc > 2 && strcmp(argv[1], "state") == 0) {
        return state(atoi(argv[2]));
    }
    if (argc > 1 && strcmp(argv[1], "nap") == 0) {
        return nap();
    }
    if (argc > 1 && strcmp(argv[1], "kept") == 0) {
        return kept();
    }
    if (argc > 1 && strcmp(argv[1], "target") == 0) {
        return target();
    }
    int sig = argc > 3 ? atoi(argv[3]) : SIGTERM;
    if (argc > 2 && strcmp(argv[1], "grant") == 0) {
        return through(argv[2], 0, sig);
    }
    if (argc > 2 && strcmp(argv[1], "hold") == 0) {
        return through(argv[2], 1, sig);
    }
    if (argc > 1 && strcmp(argv[1], "sink") == 0) {
        return sink(argc > 2 && strcmp(argv[2], "all") == 0);
    }
    if (argc > 1 && strcmp(argv[1], "blocker") == 0) {
        return blocker(argc > 2);
    }
    if (argc > 2 && strcmp(argv[1], "storm") == 0) {
        return storm(atoi(argv[2]));
    }
    if (argc > 2 && strcmp(argv[1], "sweep") == 0) {
        return sweep(atoi(argv[2]));
    }
    if (argc > 2 && strcmp(argv[1], "send") == 0) {
        int pid = atoi(argv[2]);
        send(pid);
        send(pid + 40);
        fflush(stdout);
        for (;;) {
            pause();
        }
    }
    return 2;
}
