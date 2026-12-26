// What a program reads of itself under /proc (change `add-bun-workload`):
// its executable, which nobody may write while it runs, and its main
// thread's stack, which glibc reads from the memory map. With the argument
// `wait` it prints `ready` and sleeps 50 ms first, as `hello` does.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static const char *exe(void) {
    char head[4] = "";
    int fd = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        return errno == ENOENT ? "absent" : "refused";
    ssize_t n = read(fd, head, sizeof head);
    close(fd);
    if (n != sizeof head || memcmp(head, "\177ELF", sizeof head) != 0)
        return "another file";
    if (open("/proc/self/exe", O_WRONLY) >= 0 || errno != ETXTBSY)
        return "writable";
    return "found";
}

static const char *stack(void) {
    pthread_attr_t attr;
    void *base;
    size_t size;
    if (pthread_getattr_np(pthread_self(), &attr) != 0 ||
        pthread_attr_getstack(&attr, &base, &size) != 0)
        return "unknown";
    char *here = (char *)&attr;
    return here >= (char *)base && here < (char *)base + size ? "known" : "elsewhere";
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "wait") == 0) {
        puts("ready");
        fflush(stdout);
        struct timespec pause = {0, 50 * 1000 * 1000};
        nanosleep(&pause, NULL);
    }
    printf("executable %s, stack %s\n", exe(), stack());
    return 0;
}
