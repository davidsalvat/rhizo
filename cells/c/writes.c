// Blocking writes larger than a pipe or a socket holds (change
// `complete-blocking-calls`, task 2.1): 1 MiB to a slow reader, through a
// pipe, a Unix stream socket and a TCP one, in one buffer and in several, is
// written whole; a handler, a send timeout and a reader that goes end the
// call with what it wrote (own code).
//
// The reader is a second thread. Checked natively on Linux too
// (cells/expected.rs).
//
// With the argument `pipe`, one write alone, for the test that suspends and
// forks the cell in the middle of it.
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

#define SIZE (1 << 20)

static unsigned char data[SIZE], got[SIZE + 1];
static pthread_t writer;
static int from;
static long pause_ms = 1;

static void fail(const char *what) {
    printf("%s failed (errno %d)\n", what, errno);
    exit(1);
}

static void nap(long ms) {
    struct timespec ts = {0, ms * 1000000};
    while (nanosleep(&ts, &ts) != 0)
        ;
}

// Reads `from` to its end, asleep for `pause_ms` after every 64 KiB.
static void *reader(void *arg) {
    size_t at = 0, slept = 0;
    ssize_t n;
    (void)arg;
    while ((n = read(from, got + at, sizeof got - at)) > 0) {
        at += n;
        if (at - slept >= 64 << 10) {
            slept = at;
            nap(pause_ms);
        }
    }
    return (void *)at;
}

static void *interrupter(void *arg) {
    (void)arg;
    nap(50);
    pthread_kill(writer, SIGUSR1);
    return NULL;
}

static void *closer(void *arg) {
    (void)arg;
    nap(50);
    close(from);
    return NULL;
}

static void nothing(int sig) { (void)sig; }

static void start(pthread_t *t, void *(*f)(void *)) {
    if (pthread_create(t, NULL, f, NULL) != 0)
        fail("pthread_create");
}

static int is(const char *a, const char *b) { return strcmp(a, b) == 0; }

// The write end of a new pipe or connection; the read end is `from`.
static int ends(const char *kind) {
    int fds[2];
    if (is(kind, "pipe")) {
        if (pipe(fds) != 0)
            fail("pipe");
    } else if (is(kind, "unix")) {
        if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds) != 0)
            fail("socketpair");
    } else {
        struct sockaddr_in a = {.sin_family = AF_INET,
                                .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
        socklen_t len = sizeof a;
        int l = socket(AF_INET, SOCK_STREAM, 0);
        if (bind(l, (struct sockaddr *)&a, len) != 0 || listen(l, 1) != 0 ||
            getsockname(l, (struct sockaddr *)&a, &len) != 0)
            fail("listen");
        fds[1] = socket(AF_INET, SOCK_STREAM, 0);
        if (connect(fds[1], (struct sockaddr *)&a, len) != 0)
            fail("connect");
        fds[0] = accept(l, NULL, NULL);
        close(l);
    }
    from = fds[0];
    return fds[1];
}

static void whole(const char *kind, int parts) {
    struct iovec iov[3] = {{data, 5}, {data + 5, 300000}, {data + 300005, SIZE - 300005}};
    pthread_t t;
    void *read_back;
    int fd = ends(kind);
    memset(got, 0, sizeof got);
    start(&t, reader);
    ssize_t n = parts ? writev(fd, iov, 3) : write(fd, data, SIZE);
    close(fd);
    pthread_join(t, &read_back);
    close(from);
    printf("%s %s: wrote %zd, read %zu %s\n", kind, parts ? "writev" : "write", n,
           (size_t)read_back, memcmp(data, got, SIZE) == 0 ? "in order" : "wrong");
}

// 100 writes of 4,096 bytes of its own letter.
static void *letters(void *arg) {
    char block[4096];
    memset(block, *(char *)arg, sizeof block);
    for (int i = 0; i < 100; i++)
        if (write(from, block, sizeof block) != sizeof block)
            fail("write of a block");
    return NULL;
}

// Two threads write whole blocks to one pipe, read 1,000 bytes at a time.
static void two_writers(void) {
    int fds[2];
    pthread_t a, b;
    size_t at = 0, runs = 0;
    ssize_t n;
    if (pipe(fds) != 0)
        fail("pipe");
    from = fds[1];
    pthread_create(&a, NULL, letters, "a");
    pthread_create(&b, NULL, letters, "b");
    while (at < 200 * 4096 && (n = read(fds[0], got + at, 1000)) > 0)
        at += n;
    pthread_join(a, NULL);
    pthread_join(b, NULL);
    for (size_t i = 0; i < at; i += 4096)
        runs += memcmp(got + i, got + i + 1, 4095) == 0;
    printf("two writers: %zu whole blocks\n", runs);
}

// How a write that moved bytes and cannot go on ended.
static void part(const char *what, ssize_t n) {
    printf("%s: %s\n", what, n > 0 && n < SIZE ? "a part" : n < 0 ? strerror(errno) : "whole");
}

int main(int argc, char **argv) {
    for (int i = 0; i < SIZE; i++)
        data[i] = i / 256 * 31 + i;
    if (argc > 1) {
        printf("writing\n");
        fflush(stdout);
        pause_ms = 20; // long enough to be stopped there
        whole(argv[1], 0);
        return 0;
    }
    whole("pipe", 0);
    whole("pipe", 1);
    whole("unix", 0);
    whole("unix", 1);
    whole("tcp", 0);
    whole("tcp", 1);
    two_writers();

    pthread_t t;
    struct sigaction sa = {.sa_handler = nothing, .sa_flags = SA_RESTART};
    sigaction(SIGUSR1, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);
    writer = pthread_self();
    int fd = ends("pipe");
    start(&t, interrupter);
    part("handler", write(fd, data, SIZE));
    pthread_join(t, NULL);

    fd = ends("unix");
    struct timeval tv = {0, 50000};
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
    part("timeout", write(fd, data, SIZE));
    part("timeout again", write(fd, data, SIZE));

    fd = ends("pipe");
    start(&t, closer);
    part("no reader", write(fd, data, SIZE));
    part("no reader again", write(fd, data, SIZE));
    pthread_join(t, NULL);
    return 0;
}
