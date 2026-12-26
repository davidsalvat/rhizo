// `flock` and the record locks of `fcntl` on a cell's own files (change
// `add-file-locks`): who excludes whom, how ranges are cut and joined, when
// they go, and waiting (own code). Checked natively on Linux too
// (cells/expected.rs).
//
// With the argument `hold`, it takes a lock of each kind, says so, sleeps and
// says which it still has, for the test that suspends and forks the cell
// meanwhile. `count`, `keep`, `stay` and `take` are for cells that share a file.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <time.h>
#include <unistd.h>

static const char *result(int r) {
    if (r == 0)
        return "ok";
    switch (errno) {
    case EAGAIN: return "EAGAIN";
    case EBADF: return "EBADF";
    case EINVAL: return "EINVAL";
    case EINTR: return "EINTR";
    case ENOLCK: return "ENOLCK";
    case EOVERFLOW: return "EOVERFLOW";
    default: return strerror(errno);
    }
}

static struct flock at(int type, int whence, long start, long len) {
    struct flock l;
    memset(&l, 0, sizeof l);
    l.l_type = type;
    l.l_whence = whence;
    l.l_start = start;
    l.l_len = len;
    return l;
}

static const char *set(int fd, int cmd, int type, int whence, long start, long len) {
    struct flock l = at(type, whence, start, len);
    return result(fcntl(fd, cmd, &l));
}

// What an open description of its own would meet from `start` on.
static void ask(int fd, long start) {
    struct flock l = at(F_WRLCK, SEEK_SET, start, 0);
    int r = fcntl(fd, F_OFD_GETLK, &l);
    if (r != 0 || l.l_type == F_UNLCK)
        printf(" %ld: %s", start, r ? result(r) : "free");
    else
        printf(" %ld: %s %ld+%ld %s", start, l.l_type == F_RDLCK ? "read" : "write",
               (long)l.l_start, (long)l.l_len,
               l.l_pid == -1 ? "description" : l.l_pid == getpid() ? "own" : "other");
}

static void nap(long ms) {
    struct timespec ts = {0, ms * 1000000};
    nanosleep(&ts, NULL);
}

static int waits_on;
static volatile int freed;

static void *waiter(void *arg) {
    int r = arg ? flock(waits_on, LOCK_EX) : -1;
    if (!arg) {
        struct flock l = at(F_WRLCK, SEEK_SET, 0, 10);
        r = fcntl(waits_on, F_OFD_SETLKW, &l);
    }
    printf("waited: %s, freed %d\n", result(r), freed);
    return NULL;
}

static void handler(int sig) { (void)sig; }

static void *interrupter(void *arg) {
    nap(20);
    pthread_kill(*(pthread_t *)arg, SIGUSR1);
    return NULL;
}

// `/w/n` holds a number, for which cells take a lock of kind `range` or not.
static const char *number_lock(int fd, int range, int type) {
    if (range)
        return set(fd, F_SETLKW, type, SEEK_SET, 0, 0);
    return result(flock(fd, type == F_UNLCK ? LOCK_UN : LOCK_EX));
}

static const char *add(int fd) {
    long n;
    if (pread(fd, &n, sizeof n, 0) != sizeof n)
        return result(-1);
    n++;
    return result(pwrite(fd, &n, sizeof n, 0) == sizeof n ? 0 : -1);
}

static int shared(const char *what, int range) {
    int fd = open("/w/n", O_RDWR);
    if (!strcmp(what, "count")) {
        for (int i = 0; i < 1000; i++) {
            const char *l = number_lock(fd, range, F_WRLCK), *a = add(fd);
            const char *u = number_lock(fd, range, F_UNLCK);
            if (strcmp(l, "ok") || strcmp(a, "ok") || strcmp(u, "ok"))
                return printf("%d: %s %s %s\n", i, l, a, u), 1;
        }
        printf("counted\n");
    } else if (!strcmp(what, "take")) {
        printf("taken %s", number_lock(fd, range, F_WRLCK));
        printf(", added %s\n", add(fd));
    } else { // keep, or stay for the holder that is killed
        number_lock(fd, range, F_WRLCK);
        printf("holding\n");
        fflush(stdout);
        while (!strcmp(what, "stay"))
            nap(900);
        nap(200);
        printf("added %s", add(fd));
        fd = open("/w/n", O_RDWR);
        printf(", taken %s", number_lock(fd, range, F_WRLCK));
        printf(", added %s\n", add(fd));
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 2)
        return shared(argv[1], !strcmp(argv[2], "range"));
    int a = open("db", O_RDWR | O_CREAT, 0644), b = open("db", O_RDWR);
    int ro = open("db", O_RDONLY);
    pthread_t t, me = pthread_self();

    if (argc > 1 && !strcmp(argv[1], "hold")) {
        flock(a, LOCK_EX);
        set(a, F_OFD_SETLK, F_WRLCK, SEEK_SET, 0, 10);
        printf("holding\n");
        fflush(stdout);
        nap(200);
        printf("flock %s\n", result(flock(b, LOCK_EX | LOCK_NB)));
        printf("range %s\n", set(b, F_OFD_SETLK, F_WRLCK, SEEK_SET, 0, 10));
        return 0;
    }

    printf("flock: %s", result(flock(a, LOCK_SH)));
    printf(" %s", result(flock(b, LOCK_SH)));
    printf(" %s", result(flock(b, LOCK_EX | LOCK_NB)));
    printf(" %s", result(flock(a, LOCK_EX | LOCK_NB)));
    printf(" %s", result(flock(b, LOCK_SH | LOCK_NB)));
    printf(" %s", result(flock(a, LOCK_UN)));
    printf(" %s", result(flock(b, LOCK_EX | LOCK_NB)));
    printf(" %s\n", result(flock(b, 0)));

    // The two kinds do not see each other.
    printf("ranges: %s", set(a, F_SETLK, F_WRLCK, SEEK_SET, 0, 100));
    printf(" %s", set(b, F_SETLK, F_WRLCK, SEEK_SET, 50, 100));
    printf(" %s", set(a, F_SETLK, F_RDLCK, SEEK_SET, 20, 10));
    printf(" %s", set(a, F_SETLK, F_UNLCK, SEEK_SET, 40, 10));
    printf(" %s\n", set(b, F_OFD_SETLK, F_WRLCK, SEEK_SET, 140, 20));
    printf("held:");
    ask(b, 0), ask(b, 20), ask(b, 40), ask(b, 150);
    printf("\n");
    printf("errors: %s", set(ro, F_SETLK, F_WRLCK, SEEK_SET, 0, 1));
    printf(" %s", set(a, F_SETLK, F_WRLCK, SEEK_SET, -1, 1));
    printf(" %s", set(a, F_SETLK, F_WRLCK, 7, 0, 1));
    printf(" %s", set(a, F_SETLK, 9, SEEK_SET, 0, 1));
    printf(" %s", set(a, F_SETLK, F_WRLCK, SEEK_SET, 0x7fffffffffffffff, 2));
    printf(" %s\n", set(99, F_SETLK, F_WRLCK, SEEK_SET, 0, 1));

    // Closing any descriptor of the file leaves the process's ranges.
    close(ro);
    printf("after a close:");
    ask(b, 0);
    if (write(a, "0123456789", 10) != 10)
        return 1;
    printf("\nfrom the offset and the end: %s", set(a, F_OFD_SETLK, F_RDLCK, SEEK_CUR, -4, 4));
    printf(" %s", set(a, F_OFD_SETLK, F_RDLCK, SEEK_END, 0, 0));
    ask(b, 0);
    printf(" %s", set(a, F_OFD_SETLK, F_WRLCK, SEEK_SET, 0, 1));
    printf(" %s\n", set(a, F_OFD_SETLK, F_UNLCK, SEEK_SET, 0, 0));

    // Waiting for another thread.
    for (int kind = 0; kind < 2; kind++) {
        waits_on = b;
        flock(b, LOCK_UN);
        kind ? flock(a, LOCK_EX) : 0;
        set(a, F_OFD_SETLK, F_WRLCK, SEEK_SET, 5, 10);
        freed = 0;
        pthread_create(&t, NULL, waiter, kind ? &t : NULL);
        nap(20);
        freed = 1;
        kind ? flock(a, LOCK_UN) : 0;
        set(a, F_OFD_SETLK, F_UNLCK, SEEK_SET, 0, 0);
        pthread_join(t, NULL);
    }

    // `b` holds both now: a signal ends the wait.
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_handler = handler;
    sigaction(SIGUSR1, &sa, NULL);
    pthread_create(&t, NULL, interrupter, &me);
    printf("interrupted: %s", result(flock(a, LOCK_EX)));
    pthread_join(t, NULL);
    pthread_create(&t, NULL, interrupter, &me);
    printf(" %s\n", set(a, F_OFD_SETLKW, F_WRLCK, SEEK_SET, 0, 1));
    pthread_join(t, NULL);
    close(b);
    printf("after the last close: %s", result(flock(a, LOCK_EX | LOCK_NB)));
    printf(" %s\n", set(a, F_OFD_SETLK, F_WRLCK, SEEK_SET, 0, 0));
    unlink("db");
    return 0;
}
