// Closing ranges of descriptors (change `add-cell-processes`, task 1.1):
// what a program does before it starts another (own code).
//
// Checked natively on Linux too (cells/expected.rs).
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CLOEXEC 4

static long range(unsigned first, unsigned last, unsigned flags) {
    return syscall(SYS_close_range, first, last, flags);
}

// Prints the descriptors open from 3 to 63, `*` after those marked
// close-on-exec.
static void show(const char *what) {
    printf("%s:", what);
    for (int fd = 3; fd < 64; fd++) {
        int flags = fcntl(fd, F_GETFD);
        if (flags >= 0)
            printf(" %d%s", fd, flags & FD_CLOEXEC ? "*" : "");
    }
    printf("\n");
}

int main(void) {
    int ends[2];
    char byte;
    // A test runner may leave some open.
    range(3, ~0u, 0);
    if (pipe(ends) != 0)
        return 1;
    while (dup(0) < 12)
        ;
    range(5, 8, CLOEXEC);
    show("marked");
    range(ends[1], 7, 0);
    show("closed");
    printf("end of the pipe: %zd\n", read(ends[0], &byte, 1));
    range(3, ~0u, 0);
    show("all");
    long refused = range(4, 3, 0);
    printf("backwards: %ld, errno %d\n", refused, errno);
    return 0;
}
