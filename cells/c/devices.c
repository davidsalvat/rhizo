// The device files a cell finds in /dev (change `add-device-files`), and
// `utimensat` and `fchdir` (own code). Checked natively on Linux too
// (cells/expected.rs): it removes and replaces nothing in /dev.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <sys/uio.h>
#include <unistd.h>

#define SIZE (1 << 20)

static unsigned char a[SIZE], b[SIZE];

static int all(const unsigned char *p, size_t n, unsigned char c) {
    for (size_t i = 0; i < n; i++)
        if (p[i] != c)
            return 0;
    return 1;
}

static void device(const char *name) {
    char path[32];
    snprintf(path, sizeof path, "/dev/%s", name);
    struct stat st;
    if (stat(path, &st) != 0) {
        printf("%s: errno %d\n", name, errno);
        return;
    }
    int fd = open(path, O_RDWR | O_TRUNC | O_CREAT, 0666);
    memset(a, 1, sizeof a);
    ssize_t got = read(fd, a, sizeof a);
    errno = 0;
    ssize_t put = write(fd, b, sizeof b);
    struct pollfd p = {fd, POLLIN | POLLOUT, 0};
    poll(&p, 1, 0);
    printf("%s: %s %u,%u mode %o size %d, read %zd%s, wrote %zd errno %d, poll %d, seek %d\n",
           name, S_ISCHR(st.st_mode) ? "char" : "other", major(st.st_rdev),
           minor(st.st_rdev), st.st_mode & 0777, (int)st.st_size, got,
           got > 0 && all(a, got, 0) ? " zeros" : "", put, errno,
           (p.revents & POLLIN) != 0, (int)lseek(fd, 100, SEEK_SET));
    close(fd);
}

int main(void) {
    device("null");
    device("zero");
    device("full");
    device("random");
    device("urandom");

    int fd = open("/dev/urandom", O_RDONLY);
    struct iovec iov[2] = {{a, 1000}, {b, 1000}};
    printf("urandom twice: %zd, %s\n", readv(fd, iov, 2),
           memcmp(a, b, 1000) ? "differ" : "same");
    close(fd);

    fd = open("/dev/zero", O_RDWR);
    unsigned char *m = mmap(NULL, 8192, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    if (m == MAP_FAILED)
        printf("mmap: errno %d\n", errno);
    else {
        m[4096] = 7;
        printf("mmap zero: %d %d\n", m[0], m[4096]);
    }
    close(fd);

    // How a daemon and a shell drop what a program prints.
    fflush(stdout);
    int out = dup(1), null = open("/dev/null", O_WRONLY);
    dup2(null, 1);
    printf("nobody reads this\n");
    fflush(stdout);
    dup2(out, 1);

    int seen = 0;
    DIR *d = opendir("/dev");
    for (struct dirent *e; d && (e = readdir(d));)
        seen += !strcmp(e->d_name, "null") || !strcmp(e->d_name, "urandom");
    printf("listed: %d\n", seen);

    mkdir("/tmp", 0777);
    mkdir("/tmp/dir", 0777);
    int dir = open("/tmp/dir", O_RDONLY | O_DIRECTORY);
    char cwd[64];
    int moved = fchdir(dir);
    printf("fchdir: %d %s\n", moved, getcwd(cwd, sizeof cwd));
    printf("fchdir to a file: %d", fchdir(fd = open("f", O_CREAT | O_RDWR, 0666)));
    printf(" errno %d\n", errno);
    struct timespec now[2] = {{0, UTIME_NOW}, {0, UTIME_OMIT}};
    printf("touch: %d %d %d", utimensat(AT_FDCWD, "f", NULL, 0), futimens(fd, now),
           utimensat(dir, "none", now, 0));
    printf(" errno %d\n", errno);
    now[0].tv_nsec = 1000000000;
    printf("bad time: %d", futimens(fd, now));
    printf(" errno %d\n", errno);
    unlink("f");
    if (chdir("/") == 0 && rmdir("/tmp/dir") == 0)
        printf("devices ok\n");
    return 0;
}
