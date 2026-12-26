// Calls that wait, and signals that end them (change `add-signals`, task
// 2.3): a read of an empty pipe made again after a SA_RESTART handler and
// interrupted with EINTR without one, nanosleep interrupted with the time
// left, a futex wait and poll interrupted, sigsuspend taking a pending
// signal and waiting for one another thread sends, ppoll's mask, and
// sigtimedwait taking a blocked signal without its handler, or timing out.
// And FUTEX_REQUEUE (change `complete-blocking-calls`, task 1.1): alone, and
// under a condition variable that hands its waiters to the mutex one by one,
// as musl's does (own code).
//
// The signals come from a second thread while the first waits. Checked
// natively on Linux too (cells/expected.rs).
//
// With an argument, one part alone: `restart`, `nanosleep`, `suspend` or
// `timedwait`; or `pause` or `poll`, that call alone, to be ended by a signal
// from outside.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static volatile sig_atomic_t hits;
static pthread_t waiter;
static int fds[2];

static void fail(const char *what) {
    printf("%s failed (errno %d, hits %d)\n", what, errno, (int)hits);
    exit(1);
}

static void count(int sig) {
    (void)sig;
    hits++;
}

static void on(int sig, int flags) {
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = count;
    sa.sa_flags = flags;
    sigemptyset(&sa.sa_mask);
    if (sigaction(sig, &sa, NULL) != 0)
        fail("sigaction");
}

static void nap(long ms) {
    struct timespec ts = {ms / 1000, (ms % 1000) * 1000000};
    while (nanosleep(&ts, &ts) != 0)
        ;
}

// What the second thread does: after `delay` ms, sends `sig` to the waiting
// thread, then, after as long again, writes a byte to the pipe if `write`.
struct plan {
    long delay;
    int sig, write;
};

static void *sender(void *arg) {
    struct plan *p = arg;
    nap(p->delay);
    if (pthread_kill(waiter, p->sig) != 0)
        fail("pthread_kill");
    if (p->write) {
        nap(p->delay);
        if (write(fds[1], "x", 1) != 1)
            fail("write");
    }
    return NULL;
}

static pthread_t start(long delay, int sig, int write) {
    static struct plan p;
    p = (struct plan){delay, sig, write};
    pthread_t t;
    waiter = pthread_self();
    if (pthread_create(&t, NULL, sender, &p) != 0)
        fail("pthread_create");
    return t;
}

static void part_restart(void) {
    char c;
    on(SIGUSR1, SA_RESTART);
    hits = 0;
    pthread_t t = start(50, SIGUSR1, 1);
    if (read(fds[0], &c, 1) != 1 || c != 'x' || hits != 1)
        fail("restarted read");
    pthread_join(t, NULL);
    on(SIGUSR1, 0);
    hits = 0;
    t = start(50, SIGUSR1, 1);
    if (read(fds[0], &c, 1) != -1 || errno != EINTR || hits != 1)
        fail("interrupted read");
    pthread_join(t, NULL);
    if (read(fds[0], &c, 1) != 1)
        fail("read after");
    printf("restart ok\n");
}

static void part_nanosleep(void) {
    on(SIGUSR1, SA_RESTART);
    hits = 0;
    struct timespec req = {10, 0}, rem = {0, 0};
    pthread_t t = start(100, SIGUSR1, 0);
    if (nanosleep(&req, &rem) != -1 || errno != EINTR || hits != 1)
        fail("nanosleep");
    pthread_join(t, NULL);
    if (rem.tv_sec != 9)
        fail("time left");
    printf("nanosleep ok\n");
}

static void part_futex_poll(void) {
    on(SIGUSR1, 0);
    static int word = 7;
    hits = 0;
    pthread_t t = start(50, SIGUSR1, 0);
    if (syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 7, NULL) != -1 || errno != EINTR || hits != 1)
        fail("futex");
    pthread_join(t, NULL);
    on(SIGUSR1, SA_RESTART);
    hits = 0;
    struct pollfd p = {fds[0], POLLIN, 0};
    t = start(50, SIGUSR1, 0);
    // poll is never made again, SA_RESTART or not.
    if (poll(&p, 1, -1) != -1 || errno != EINTR || hits != 1)
        fail("poll");
    pthread_join(t, NULL);
    printf("futex and poll ok\n");
}

static void part_suspend(void) {
    sigset_t usr1, none, now;
    sigemptyset(&usr1);
    sigaddset(&usr1, SIGUSR1);
    sigemptyset(&none);
    on(SIGUSR1, 0);
    hits = 0;
    // Blocked and raised: pending, its handler not run.
    sigprocmask(SIG_BLOCK, &usr1, NULL);
    raise(SIGUSR1);
    sigpending(&now);
    if (hits != 0 || !sigismember(&now, SIGUSR1))
        fail("pending");
    // sigsuspend unblocks it: its handler runs, then the mask is back.
    if (sigsuspend(&none) != -1 || errno != EINTR || hits != 1)
        fail("sigsuspend pending");
    sigprocmask(SIG_BLOCK, NULL, &now);
    if (!sigismember(&now, SIGUSR1))
        fail("mask after sigsuspend");
    // Nothing pending: it waits for one another thread sends.
    pthread_t t = start(50, SIGUSR1, 0);
    if (sigsuspend(&none) != -1 || errno != EINTR || hits != 2)
        fail("sigsuspend waits");
    pthread_join(t, NULL);
    // ppoll waits with its own mask, and puts the thread's back.
    struct pollfd p = {fds[0], POLLIN, 0};
    t = start(50, SIGUSR1, 0);
    if (ppoll(&p, 1, NULL, &none) != -1 || errno != EINTR || hits != 3)
        fail("ppoll");
    pthread_join(t, NULL);
    sigprocmask(SIG_BLOCK, NULL, &now);
    if (!sigismember(&now, SIGUSR1))
        fail("mask after ppoll");
    sigprocmask(SIG_UNBLOCK, &usr1, NULL);
    // pause waits with the thread's own mask.
    t = start(50, SIGUSR1, 0);
    if (pause() != -1 || errno != EINTR || hits != 4)
        fail("pause");
    pthread_join(t, NULL);
    printf("suspend ok\n");
}

static void part_timedwait(void) {
    sigset_t usr2;
    siginfo_t info;
    sigemptyset(&usr2);
    sigaddset(&usr2, SIGUSR2);
    on(SIGUSR2, 0);
    hits = 0;
    sigprocmask(SIG_BLOCK, &usr2, NULL);
    struct timespec second = {1, 0}, short_wait = {0, 10000000};
    pthread_t t = start(100, SIGUSR2, 0);
    memset(&info, 0, sizeof info);
    if (sigtimedwait(&usr2, &info, &second) != SIGUSR2)
        fail("sigtimedwait");
    pthread_join(t, NULL);
    if (info.si_signo != SIGUSR2 || info.si_pid != getpid() || hits != 0)
        fail("siginfo");
    if (sigtimedwait(&usr2, &info, &short_wait) != -1 || errno != EAGAIN)
        fail("timeout");
    printf("timedwait ok\n");
}

static long futex(int *word, int op, int val, long more, int *to, int expected) {
    return syscall(SYS_futex, word, op | FUTEX_PRIVATE_FLAG, val, more, to, expected);
}

static int first, second;

static void *wait_once(void *word) {
    if (futex(word, FUTEX_WAIT, 0, 0, NULL, 0) != 0)
        fail("wait");
    return NULL;
}

// Waits until `n` threads wait on `word`: moving them to where they are
// counts them.
static void until_waiting(int *word, long n) {
    while (futex(word, FUTEX_REQUEUE, 0, 100, word, 0) != n)
        nap(1);
}

static int mutex, waiting, ready, done;
// Closed (1) until the waiter's turn comes, in the order they came.
static int gates[4] = {1, 1, 1, 1};

static void acquire(void) {
    // 2: held, and others may wait.
    while (__atomic_exchange_n(&mutex, 2, __ATOMIC_ACQUIRE) != 0)
        futex(&mutex, FUTEX_WAIT, 2, 0, NULL, 0);
}

static void release(void) {
    __atomic_store_n(&mutex, 0, __ATOMIC_RELEASE);
    futex(&mutex, FUTEX_WAKE, 1, 0, NULL, 0);
}

static void *cond_waiter(void *arg) {
    (void)arg;
    acquire();
    int mine = waiting++;
    release();
    while (__atomic_load_n(&gates[mine], __ATOMIC_ACQUIRE))
        futex(&gates[mine], FUTEX_WAIT, 1, 0, NULL, 0);
    acquire();
    // The next one waits for the mutex from here on.
    __atomic_store_n(&gates[mine + 1], 0, __ATOMIC_RELEASE);
    if (futex(&gates[mine + 1], FUTEX_REQUEUE, 0, 1, &mutex, 0) < 0)
        fail("hand over");
    if (!ready)
        fail("ready");
    done++;
    release();
    return NULL;
}

static void part_requeue(void) {
    pthread_t t[4];
    for (int i = 0; i < 4; i++)
        if (pthread_create(&t[i], NULL, wait_once, &first) != 0)
            fail("pthread_create");
    // An error here would be waited out for ever.
    if (futex(&first, FUTEX_REQUEUE, 0, 0, &second, 0) != 0)
        fail("requeue");
    until_waiting(&first, 4);
    if (futex(&first, FUTEX_CMP_REQUEUE, 1, 100, &second, 7) != -1 || errno != EAGAIN)
        fail("word changed");
    if (futex(&first, FUTEX_REQUEUE, -1, 1, &second, 0) != -1 || errno != EINVAL)
        fail("negative count");
    long moved = futex(&first, FUTEX_CMP_REQUEUE, 1, 100, &second, 0);
    long left = futex(&first, FUTEX_WAKE, 100, 0, NULL, 0);
    long woken = futex(&second, FUTEX_WAKE, 100, 0, NULL, 0);
    for (int i = 0; i < 4; i++)
        pthread_join(t[i], NULL);
    printf("requeue %ld, left %ld, woken %ld\n", moved, left, woken);

    for (int i = 0; i < 3; i++)
        if (pthread_create(&t[i], NULL, cond_waiter, NULL) != 0)
            fail("pthread_create");
    for (int i = 0; i < 3; i++)
        until_waiting(&gates[i], 1);
    acquire();
    ready = 1;
    // Broadcast: the first waiter goes, and each lets the next one go.
    __atomic_store_n(&gates[0], 0, __ATOMIC_RELEASE);
    futex(&gates[0], FUTEX_WAKE, 1, 0, NULL, 0);
    release();
    for (int i = 0; i < 3; i++)
        pthread_join(t[i], NULL);
    printf("broadcast woke %d\n", done);
}

// A call that only a SIGUSR1 from outside ends, whatever SA_RESTART says.
static void part_outside(int polls) {
    on(SIGUSR1, SA_RESTART);
    printf("ready\n");
    int r = polls ? poll(NULL, 0, -1) : pause();
    printf("%d errno %d hits %d\n", r, errno, (int)hits);
}

int main(int argc, char **argv) {
    setvbuf(stdout, NULL, _IONBF, 0);
    const char *part = argc > 1 ? argv[1] : "";
    if (pipe(fds) != 0)
        fail("pipe");
    if (strcmp(part, "restart") == 0) {
        part_restart();
        return 0;
    }
    if (strcmp(part, "nanosleep") == 0) {
        part_nanosleep();
        return 0;
    }
    if (strcmp(part, "suspend") == 0) {
        part_suspend();
        return 0;
    }
    if (strcmp(part, "timedwait") == 0) {
        part_timedwait();
        return 0;
    }
    if (strcmp(part, "pause") == 0 || strcmp(part, "poll") == 0) {
        part_outside(part[1] == 'o');
        return 0;
    }
    part_restart();
    part_nanosleep();
    part_futex_poll();
    part_suspend();
    part_timedwait();
    part_requeue();
    return 0;
}
