// Signals between cells (change `add-signals`, task 2.4), one part per
// argument; the in-kernel tests place the cells in the tree:
//
// - `target`: a SA_SIGINFO handler for SIGTERM, then prints `ready` and
//   waits for it; prints who sent it (`si_pid`, `si_code`), then, below a
//   root, sends SIGUSR1 to number 1 of its domain, its parent, and prints
//   the error;
// - `send N`: sends SIGTERM to number N of its domain, then to N + 40,
//   which no cell has, prints each result and waits to be ended (its
//   children end with it);
// - `grant LABEL`: opens `/run/rhizo/cell/LABEL` with O_PATH, prints what
//   reading it and opening it to observe and to give input return, then
//   sends SIGTERM with pidfd_send_signal and prints the result;
// - `hold LABEL`: the same, but prints `ready` once the descriptor is open
//   and waits for the file `/go` before sending.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

#ifndef SYS_pidfd_send_signal
#define SYS_pidfd_send_signal 424
#endif

static volatile sig_atomic_t hits;
static volatile pid_t from;
static volatile int code;

static void on_term(int sig, siginfo_t *info, void *context) {
    (void)sig;
    (void)context;
    from = info->si_pid;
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
    printf("SIGTERM from %d code %d\n", (int)from, code);
    if (getpid() != 1) {
        int r = kill(1, SIGUSR1);
        printf("kill parent: %d errno %d\n", r, r == 0 ? 0 : errno);
    }
    return 0;
}

static void result(const char *what, long r) {
    printf("%s: %ld errno %d\n", what, r, r < 0 ? errno : 0);
}

static int through(const char *label, int wait) {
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
        while (access("/go", F_OK) != 0) {
            usleep(1000);
        }
    }
    result("pidfd_send_signal", syscall(SYS_pidfd_send_signal, fd, SIGTERM, NULL, 0));
    return 0;
}

static void send(int pid) {
    int r = kill(pid, SIGTERM);
    printf("kill %d: %d errno %d\n", pid, r, r == 0 ? 0 : errno);
}

int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "target") == 0) {
        return target();
    }
    if (argc > 2 && strcmp(argv[1], "grant") == 0) {
        return through(argv[2], 0);
    }
    if (argc > 2 && strcmp(argv[1], "hold") == 0) {
        return through(argv[2], 1);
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
