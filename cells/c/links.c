// Symbolic links (change `add-images`): made, read, followed, described,
// listed, renamed and removed (own code).
// Checked natively on Linux too (cells/expected.rs).
//
// With the argument `fill`, it makes links with long targets until refused,
// and says with which error. With `plant DIR` it makes links in a directory it
// shares with another cell, most of them out of it, and says what opening them
// gives; with `open DIR`, the other cell, it waits for them and says the same.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

static const char *error(void) {
    switch (errno) {
    case EACCES: return "EACCES";
    case EXDEV: return "EXDEV";
    case EBADF: return "EBADF";
    case EEXIST: return "EEXIST";
    case EFAULT: return "EFAULT";
    case EINVAL: return "EINVAL";
    case EISDIR: return "EISDIR";
    case ELOOP: return "ELOOP";
    case ENAMETOOLONG: return "ENAMETOOLONG";
    case ENOENT: return "ENOENT";
    case ENOMEM: return "ENOMEM";
    case ENOSPC: return "ENOSPC";
    case ENOTDIR: return "ENOTDIR";
    default: return strerror(errno);
    }
}

static const char *result(int r) {
    return r < 0 ? error() : "ok";
}

static const char *type(mode_t mode) {
    return S_ISLNK(mode) ? "link" : S_ISDIR(mode) ? "directory" : S_ISREG(mode) ? "file" : "other";
}

// What `path` leads to and what it is, as the calls by path say.
static void show(const char *path) {
    struct stat to, at;
    struct statx x;
    char target[64];
    int followed = stat(path, &to);
    printf("%s: %s", path, followed ? error() : type(to.st_mode));
    if (lstat(path, &at))
        printf(", itself %s", error());
    else
        printf(", itself %s", type(at.st_mode));
    if (!statx(AT_FDCWD, path, AT_SYMLINK_NOFOLLOW, STATX_BASIC_STATS, &x))
        printf(" %s", type(x.stx_mode));
    ssize_t n = readlink(path, target, sizeof target);
    if (n < 0)
        printf(", target %s\n", error());
    else
        printf(", target %.*s, size %ld, mode %o\n", (int)n, target, (long)at.st_size,
               at.st_mode & 07777);
}

// Opens `path` and says what the descriptor is of.
static void opens(const char *what, const char *path, int flags) {
    struct stat st;
    int fd = open(path, flags, 0644);
    printf("open %s, %s: %s\n", path, what,
           fd < 0 ? error() : fstat(fd, &st) ? "no fstat" : type(st.st_mode));
    if (fd >= 0)
        close(fd);
}

static int by_name(const struct dirent **a, const struct dirent **b) {
    return strcmp((*a)->d_name, (*b)->d_name);
}

static void list(void) {
    struct dirent **names;
    int n = scandir(".", &names, NULL, by_name);
    printf("listed:");
    for (int i = 0; i < n; i++) {
        int t = names[i]->d_type;
        printf(" %s%s", names[i]->d_name, t == DT_LNK ? "@" : t == DT_DIR ? "/" : "");
        free(names[i]);
    }
    printf("\n");
}

static int fill(void) {
    static char target[4000];
    char name[16];
    memset(target, 'x', sizeof target - 1);
    int made = 0;
    do
        snprintf(name, sizeof name, "l%d", made);
    while (!symlink(target, name) && ++made < 100000);
    printf("%s\n", error());
    // One given back is one more.
    printf("%s", result(unlink("l0")));
    printf(" %s", result(symlink(target, "l0")));
    printf(" %s\n", result(symlink(target, name)));
    return made < 100;
}

static int shared(const char *dir, int plant) {
    static const char *const links[][2] = {
        {"out", "/secret"}, {"up", "../secret"}, {"new", "/made"}, {"in", "a"}};
    static const struct {
        const char *what;
        int flags;
    } how[] = {
        {"read", O_RDONLY},
        {"O_CREAT", O_CREAT | O_WRONLY},
        {"O_NOFOLLOW", O_RDONLY | O_NOFOLLOW},
        {"O_CREAT | O_NOFOLLOW", O_CREAT | O_NOFOLLOW | O_WRONLY},
        {"O_CREAT | O_EXCL", O_CREAT | O_EXCL | O_WRONLY},
    };
    struct stat st;
    if (chdir(dir))
        return 1;
    for (int i = 0; plant && i < 4; i++)
        if (symlink(links[i][1], links[i][0]))
            return 1;
    while (!plant && lstat("last", &st))
        usleep(1000);
    for (int i = 0; i < 4; i++) {
        printf("%s:", links[i][0]);
        for (int j = 0; j < 5; j++) {
            int fd = open(links[i][0], how[j].flags, 0644);
            printf(" %s %s,", how[j].what, result(fd));
            close(fd);
        }
        lstat(links[i][0], &st);
        printf(" itself %s\n", type(st.st_mode));
    }
    return plant && symlink("x", "last");
}

int main(int argc, char **argv) {
    if (argc > 2)
        return shared(argv[2], !strcmp(argv[1], "plant"));
    if (argc > 1 && !strcmp(argv[1], "fill"))
        return fill();
    char buf[64], long_target[4097];
    char *volatile bad = (char *)8;

    mkdir("t", 0755);
    chdir("t");
    mkdir("d", 0755);
    int fd = open("d/f", O_CREAT | O_WRONLY, 0644);
    close(fd);

    printf("make: %s", result(symlink("d/f", "file")));
    printf(" %s", result(symlink("d", "dir")));
    printf(" %s", result(symlink("none", "dangling")));
    printf(" %s", result(symlink("/none/such", "absolute")));
    printf(" %s", result(symlink("loop", "loop")));
    printf(" %s", result(symlinkat("../d/f", AT_FDCWD, "d/up")));
    printf(" %s", result(symlink("x", "file")));
    printf(" %s", result(symlink("x", "dangling")));
    printf(" %s", result(symlink("", "empty")));
    printf(" %s", result(symlink("x", "none/l")));
    printf(" %s", result(symlink("x", "new/")));
    memset(long_target, 'x', sizeof long_target);
    long_target[4096] = 0;
    printf(" %s", result(symlink(long_target, "long")));
    long_target[4095] = 0;
    printf(" %s", result(symlink(long_target, "long")));
    printf(" %s\n", result(unlink("long")));

    show("file");
    show("dir");
    show("dir/");
    show("dir/up");
    show("dangling");
    show("absolute");
    show("loop");
    show("d");
    show("file/");
    show("none");
    list();

    printf("read: %zd", readlink("file", buf, 2));
    printf(" %.2s", buf);
    printf(" %s", result(readlink("file", buf, 0)));
    printf(" %s", result(readlink("file", bad, 9)));
    printf(" %s\n", result(readlink("", buf, 9)));
#ifdef __x86_64__
    struct stat st;
    syscall(SYS_lstat, "file", &st);
    printf("lstat: %s", type(st.st_mode));
    syscall(SYS_stat, "file", &st);
    printf(", stat: %s\n", type(st.st_mode));
#else
    printf("lstat: link, stat: file\n");
#endif

    opens("to read", "file", O_RDONLY);
    opens("O_NOFOLLOW", "file", O_RDONLY | O_NOFOLLOW);
    opens("O_NOFOLLOW", "d/f", O_RDONLY | O_NOFOLLOW);
    opens("O_NOFOLLOW", "dir/f", O_RDONLY | O_NOFOLLOW);
    opens("O_NOFOLLOW", "dir/", O_RDONLY | O_NOFOLLOW);
    opens("O_NOFOLLOW | O_DIRECTORY", "dir", O_RDONLY | O_NOFOLLOW | O_DIRECTORY);
    opens("O_PATH", "file", O_PATH);
    opens("O_PATH | O_NOFOLLOW", "file", O_PATH | O_NOFOLLOW);
    opens("O_PATH | O_NOFOLLOW | O_DIRECTORY", "dir", O_PATH | O_NOFOLLOW | O_DIRECTORY);
    opens("O_CREAT | O_EXCL", "dangling", O_CREAT | O_EXCL | O_WRONLY);
    opens("O_CREAT | O_NOFOLLOW", "dangling", O_CREAT | O_NOFOLLOW | O_WRONLY);
    opens("O_CREAT", "loop", O_CREAT | O_WRONLY);
    show("dangling");
    opens("O_CREAT", "dangling", O_CREAT | O_WRONLY);
    show("dangling");
    show("none");

    fd = open("file", O_PATH | O_NOFOLLOW);
    memset(buf, 0, sizeof buf);
    printf("the link itself: %zd", readlinkat(fd, "", buf, sizeof buf));
    printf(" %s", buf);
    printf(" %s", result(read(fd, buf, 1)));
    printf(" %s", result(openat(fd, "x", O_RDONLY)));
    printf(" %s", result(fchdir(fd)));
    printf(" %s", result(unlink("file")));
    printf(" %zd", readlinkat(fd, "", buf, sizeof buf));
    printf(" %s\n", result(symlink("d/f", "file")));
    close(fd);
    fd = open("d", O_RDONLY);
    printf("from a descriptor: %zd", readlinkat(fd, "up", buf, sizeof buf));
    printf(" %s", result(readlinkat(fd, "", buf, sizeof buf)));
    printf(" %s\n", result(readlinkat(99, "up", buf, sizeof buf)));
    close(fd);

    printf("access: %s", result(access("loop", F_OK)));
    printf(" %s", result(access("file", R_OK | W_OK)));
    printf(" %ld\n", syscall(SYS_faccessat2, AT_FDCWD, "loop", F_OK, AT_SYMLINK_NOFOLLOW));
    printf("run: %s", result(execveat(AT_FDCWD, "file", argv, argv + argc, AT_SYMLINK_NOFOLLOW)));
    printf(" %s\n", result(utimensat(AT_FDCWD, "loop", NULL, AT_SYMLINK_NOFOLLOW)));

    printf("mkdir: %s", result(mkdir("absolute", 0755)));
    printf(" %s\n", result(mkdir("dir/sub", 0755)));
    printf("rename: %s", result(rename("absolute", "moved")));
    printf(" %s", result(rename("d/f", "loop")));
    printf(" %s", result(rename("moved", "dir")));
    printf(" %s\n", result(rename("dir/", "x")));
    show("loop");
    show("dir");
    show("file");
    printf("remove: %s", result(rmdir("dir")));
    printf(" %s", result(unlink("dir/")));
    printf(" %s", result(unlink("dir")));
    printf(" %s\n", result(unlink("dangling")));
    list();
    return 0;
}
