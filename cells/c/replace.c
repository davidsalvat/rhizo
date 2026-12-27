// A program starts itself again in its own place with `execve` (change
// `add-cell-processes`, task 1.3): what the new one finds of the old (own
// code). Its path is `argv[0]`. Checked natively on Linux too
// (cells/expected.rs). With arguments, for tests of the kernel:
//
// - `run PATH ARG...`: starts PATH with those arguments, PATH among them,
//   its registers full of values of its own; prints the error if it fails;
// - `when GO PATH ARG...`: the same, once there is a file GO;
// - `hop N`: N programs one after another, each of which reads its own
//   bytes at the addresses of the last, giving up the CPU between;
// - `close GO`: once there is a file GO, starts itself again with descriptors
//   of each kind marked close-on-exec, and says what is left of them.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/socket.h>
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

// Finds its own bytes, not those the program before had just used at the same
// addresses, on whichever CPU it runs; then starts itself again.
static int hop(char **argv, char **envp) {
    static volatile char own[16][4096];
    volatile int *first = &data;
    int left = atoi(argv[2]);
    for (int turn = 0; turn < 12; turn++) {
        int want = turn == 0 ? 0 : left;
        if (*first != (turn == 0 ? 5 : left)) {
            printf("data %d at turn %d of %d\n", *first, turn, left);
            return 1;
        }
        for (int page = 0; page < 16; page++) {
            if (own[page][7] != want) {
                printf("page %d: %d at turn %d of %d\n", page, own[page][7], turn, left);
                return 1;
            }
            own[page][7] = left;
        }
        *first = left;
        if (turn % 4 == 3)
            usleep(200);
        else
            sched_yield();
    }
    if (left == 1) {
        printf("own bytes\n");
        return 0;
    }
    static char next[12];
    snprintf(next, sizeof(next), "%d", left - 1);
    argv[2] = next;
    // This CPU has them all at hand as the next program starts.
    int sum = *first;
    for (int page = 0; page < 16; page++)
        sum += own[page][7];
    if (sum == 17 * left)
        execve(argv[0], argv, envp);
    return 1;
}

// Puts values in the vector and x87 registers and the segment selectors a
// program may write.
static void fill(void) {
#ifdef __x86_64__
    static const unsigned mxcsr = 0x3f80;
    __asm__ volatile("mov %0, %%ds; mov %0, %%es; mov %0, %%gs" ::"r"(0x2b));
    __asm__ volatile("movd %0, %%xmm0; movd %0, %%xmm7; movd %0, %%xmm15" ::"r"(77)
                     : "xmm0", "xmm7", "xmm15");
    __asm__ volatile("fld1; fldpi; ldmxcsr %0" ::"m"(mxcsr));
#else
    __asm__ volatile("fmov d0, %0; fmov d8, %0; fmov d31, %0; msr fpcr, %1"
                     ::"r"(77L), "r"(1L << 22)
                     : "d0", "d8", "d31");
#endif
}

static void wait_for(const char *path) {
    while (access(path, F_OK) != 0)
        usleep(1000);
}

static int listen_on(int port) {
    int one = 1, fd = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in at = {.sin_family = AF_INET, .sin_port = htons(port)};
    at.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof(one));
    return bind(fd, (void *)&at, sizeof(at)) || listen(fd, 4) ? -1 : fd;
}

#define PORT 18237

// Descriptors 20 to 25: an epoll instance and the end of a pipe it watches,
// kept; the pipe's other end, a listener, a removed file and an end of a pipe
// in the epoll list, marked.
static int closing(char **argv, char **envp) {
    int a[2], b[2], list = epoll_create1(0);
    struct epoll_event in = {.events = EPOLLIN, .data.fd = 21};
    int file = open("removed", O_CREAT | O_RDWR, 0600);
    if (pipe(a) || pipe(b) || file < 0 || unlink("removed") || write(file, argv, 8) != 8)
        return 1;
    dup2(list, 20);
    dup2(a[0], 21);
    dup3(a[1], 22, O_CLOEXEC);
    dup3(listen_on(PORT), 23, O_CLOEXEC);
    dup3(file, 24, O_CLOEXEC);
    dup3(b[0], 25, O_CLOEXEC);
    epoll_ctl(20, EPOLL_CTL_ADD, 21, &in);
    in.data.fd = 25;
    epoll_ctl(20, EPOLL_CTL_ADD, 25, &in);
    if (write(b[1], "x", 1) != 1)
        return 1;
    for (int fd = 3; fd < 20; fd++)
        close(fd);
    printf("ready\n");
    fflush(stdout);
    wait_for(argv[2]);
    char *next[] = {argv[0], "closed", NULL};
    execve(argv[0], next, envp);
    printf("execve: errno %d, open %d\n", errno, is_open(22) && is_open(25));
    return 9;
}

static int closed(void) {
    struct epoll_event got[4];
    printf("left:");
    for (int fd = 20; fd < 26; fd++)
        printf(" %d", is_open(fd));
    int n = epoll_wait(20, got, 4, 0);
    printf("\nready: %d, %d, end %d\n", n, got[0].data.fd, got[0].events == EPOLLHUP);
    printf("the port again: %d\n", listen_on(PORT) >= 0);
    return 0;
}

int main(int argc, char **argv, char **envp) {
    int when = argc > 3 && strcmp(argv[1], "when") == 0;
    if (when)
        wait_for(argv[2]);
    if (when || (argc > 2 && strcmp(argv[1], "run") == 0)) {
        char **next = argv + 2 + when;
        fill();
        execve(next[0], next, envp);
        printf("execve: errno %d\n", errno);
        return 9;
    }
    if (argc > 2 && strcmp(argv[1], "hop") == 0)
        return hop(argv, envp);
    if (argc > 2 && strcmp(argv[1], "close") == 0)
        return closing(argv, envp);
    if (argc > 1 && strcmp(argv[1], "closed") == 0)
        return closed();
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
