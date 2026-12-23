// Signals between cells (change `add-signals`, task 2.4), one part per
// argument; the in-kernel tests place the cells in the tree:
//
// - `target`: a SA_SIGINFO handler for SIGTERM, then prints `ready` and
//   waits for it; prints who sent it (`si_pid`, `si_code`), then sends
//   SIGUSR1 to number 1 of its domain, its parent, and prints the error;
// - `send N`: sends SIGTERM to number N of its domain, then to N + 40,
//   which no cell has, prints each result and waits to be ended (its
//   children end with it).
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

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
    int r = kill(1, SIGUSR1);
    printf("kill parent: %d errno %d\n", r, r == 0 ? 0 : errno);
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
