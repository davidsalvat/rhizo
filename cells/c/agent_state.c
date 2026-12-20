// An agent holding state (change `add-vm-comparison`, spec `comparisons`):
// the same executable runs as a Rhizo cell and as the `/init` of a Linux
// guest in Firecracker. It writes every word of its state (argument: MiB,
// default 1), prints `agent-ready <MiB>`, then answers every line on its
// standard input: a digest of one word of every page of its state (a
// resumed agent must have all of it back), after which it writes one byte
// of it, as a request changes an agent's memory. Exits 0 at end of file.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>

#define PAGE 4096

int main(int argc, char **argv) {
    long mib = argc > 1 ? atol(argv[1]) : 1;
    if (mib < 1) return 2;
    size_t size = (size_t)mib << 20;
    uint64_t *state = malloc(size);
    if (!state) return 2;
    for (size_t i = 0; i < size / 8; i++) state[i] = (i + 1) * 0x9e3779b97f4a7c15ull;
    printf("agent-ready %ld\n", mib);
    fflush(stdout);

    unsigned long answered = 0;
    char line[256];
    ssize_t n;
    while ((n = read(0, line, sizeof line)) > 0) {
        for (ssize_t i = 0; i < n; i++) {
            if (line[i] != '\n') continue;
            uint64_t digest = 0;
            for (size_t w = 0; w < size / 8; w += PAGE / 8) digest = (digest ^ state[w]) * 0x100000001b3ull;
            answered++;
            ((unsigned char *)state)[(answered * PAGE + 8) % size] ^= 1;
            printf("agent-answer %lu %016llx\n", answered, (unsigned long long)digest);
            fflush(stdout);
        }
    }
    return 0;
}
