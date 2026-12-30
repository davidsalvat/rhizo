// PROBE: /init of a guest running the compiled Bun program, unchanged.
// Its "generation" file changes when the host writes a line to the console.
#include <fcntl.h>
#include <stdio.h>
#include <signal.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <termios.h>
#include <unistd.h>
static void put(const char *s) {
    int f = open("/run/rhizo/generation", O_CREAT | O_WRONLY | O_TRUNC, 0644);
    if (f < 0 || write(f, s, 8) != 8) { puts("PROBE no generation"); fflush(stdout); }
    close(f);
}
int main(void) {
    char *const args[] = {"/app/demo", "wait", "stay", NULL};
    char *const env[] = {"MIMALLOC_ARENA_EAGER_COMMIT=0", "BUN_JSC_structureHeapSizeInKB=8192",
                         "BUN_JSC_markedBlockCageSizeInMB=64", NULL};
    struct termios t;
    mkdir("/proc", 0755); mount("proc", "/proc", "proc", 0, NULL);
    mkdir("/run", 0755); mkdir("/run/rhizo", 0755);
    if (tcgetattr(0, &t) == 0) { t.c_lflag &= ~ECHO; tcsetattr(0, TCSANOW, &t); }
    put("aaaaaaaa");
    pid_t pid = fork();
    if (pid == 0) {
        int n = open("/dev/null", O_RDONLY); dup2(n, 0);
        execve(args[0], args, env); puts("PROBE exec failed"); fflush(stdout); _exit(1);
    }
    char b[64];
    ssize_t r;
    // Stopped past its 50 ms timer, so a copy has no rest of it to wait for.
    do r = read(0, b, sizeof b); while (r <= 0 || !memchr(b, 's', r));
    kill(pid, SIGSTOP);
    puts("stopped"); fflush(stdout);
    do r = read(0, b, sizeof b); while (r <= 0 || !memchr(b, 'g', r));
    // In place, so that no reader finds the file empty.
    int f = open("/run/rhizo/generation", O_WRONLY);
    if (write(f, "bbbbbbbb", 8) != 8) puts("PROBE");
    kill(pid, SIGCONT);
    for (;;) pause();
}
