// Threads that start and end one after another on glibc's default stack
// (change `add-bun-workload`, design D8): each gives `MADV_DONTNEED` for
// nearly all of its 8 MiB as it ends, and the next one takes the stack
// from glibc's cache. One maps the stack; at `ready` the host may fork the
// cell and says go with a byte; then it runs as many as its argument says.
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

static void *nothing(void *arg) { return arg; }

static void one(void) {
    pthread_t t;
    if (pthread_create(&t, NULL, nothing, NULL) != 0 || pthread_join(t, NULL) != 0) {
        printf("no thread\n");
        exit(1);
    }
}

int main(int argc, char **argv) {
    char go;
    int n = argc > 1 ? atoi(argv[1]) : 1;
    one();
    if (write(1, "ready\n", 6) != 6 || read(0, &go, 1) != 1)
        return 1;
    for (int i = 0; i < n; i++)
        one();
    printf("%d threads\n", n);
    return 0;
}
