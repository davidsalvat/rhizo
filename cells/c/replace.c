// A program starts itself again in its own place with `execve` (change
// `add-cell-processes`, task 1.3): what the new one finds of the old (own
// code). Its path is `argv[0]`.
//
// Checked natively on Linux too (cells/expected.rs).
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

#define SIZE (1 << 20)

static int data = 5, zero;

static void handler(int sig) { (void)sig; }

static void try(const char *what, const char *path, char **argv, char **envp) {
    int r = execve(path, argv, envp);
    printf("%s: %d, errno %d\n", what, r, errno);
}

static int is_open(int fd) { return fcntl(fd, F_GETFD) >= 0; }

// What is there of the program before: `argv` is path, step, pid, the read
// end of its pipe, the write end, and an address it had mapped.
static int second(int argc, char **argv, char **envp) {
    char byte;
    int fds[2], reader = atoi(argv[3]), writer = atoi(argv[4]);
    char *old = (char *)strtoul(argv[5], NULL, 16);
    struct sigaction usr1, hup;
    sigset_t blocked, pending;
    stack_t stack;

    printf("arguments: %d, last \"%s\", then \"%s\", environment %s\n", argc,
           argv[argc - 1], argv[argc - 2], envp[0]);
    printf("data %d, %d\n", data, zero);
    printf("same process: %d %d\n", getpid() == atoi(argv[2]),
           syscall(SYS_gettid) == getpid());
    printf("open: %d %d\n", is_open(reader), is_open(writer));
    printf("end of the pipe: %zd\n", read(reader, &byte, 1));
    if (pipe(fds) != 0)
        return 1;
    long r = write(fds[1], old, 1);
    printf("old memory: %ld, errno %d\n", r, errno);
    sigaction(SIGUSR1, NULL, &usr1);
    sigaction(SIGHUP, NULL, &hup);
    sigaltstack(NULL, &stack);
    printf("actions: %d %d, stack %d\n", usr1.sa_handler == SIG_DFL,
           hup.sa_handler == SIG_IGN, stack.ss_flags == SS_DISABLE);
    sigprocmask(SIG_SETMASK, NULL, &blocked);
    sigpending(&pending);
    printf("blocked %d, pending %d\n", sigismember(&blocked, SIGTERM),
           sigismember(&pending, SIGTERM));
    fflush(stdout);
    char *again[] = {argv[0], "again", "20", NULL};
    execve(argv[0], again, envp);
    return 1;
}

int main(int argc, char **argv, char **envp) {
    if (argc > 1 && strcmp(argv[1], "second") == 0)
        return second(argc, argv, envp);
    if (argc > 1) { // over and over
        int left = atoi(argv[2]);
        if (left == 0) {
            printf("the last one\n");
            return 7;
        }
        char next[12];
        snprintf(next, sizeof(next), "%d", left - 1);
        argv[2] = next;
        execve(argv[0], argv, envp);
        return 1;
    }

    int ends[2];
    if (pipe2(ends, 0) != 0 || fcntl(ends[1], F_SETFD, FD_CLOEXEC) != 0)
        return 1;
    char *mine = mmap(NULL, SIZE, PROT_READ | PROT_WRITE,
                      MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    memset(mine, 1, SIZE);
    data = zero = 9;
    struct sigaction caught = {.sa_handler = handler}, ignored = {.sa_handler = SIG_IGN};
    sigaction(SIGUSR1, &caught, NULL);
    sigaction(SIGHUP, &ignored, NULL);
    stack_t stack = {.ss_sp = mine, .ss_size = SIZE};
    sigaltstack(&stack, NULL);
    sigset_t term;
    sigemptyset(&term);
    sigaddset(&term, SIGTERM);
    sigprocmask(SIG_BLOCK, &term, NULL);
    raise(SIGTERM);

    char pid[12], reader[12], writer[12], address[20];
    snprintf(pid, sizeof(pid), "%d", getpid());
    snprintf(reader, sizeof(reader), "%d", ends[0]);
    snprintf(writer, sizeof(writer), "%d", ends[1]);
    snprintf(address, sizeof(address), "%lx", (unsigned long)mine);
    char *next[] = {argv[0], "second", pid, reader, writer, address, "", "last one", NULL};
    char *env[] = {"A=1", NULL};

    // What fails leaves this program as it was.
    try("no file", "/nothing/here", next, env);
    try("a directory", "/", next, env);
    try("no path", (char *)8, next, env);
    try("no arguments there", argv[0], (char **)8, env);
    printf("still here: %d %d %d, open %d\n", data, zero, mine[SIZE - 1],
           is_open(ends[1]));
    fflush(stdout);
    execve(argv[0], next, env);
    return 1;
}
