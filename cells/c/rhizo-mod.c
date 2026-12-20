/* `rhizo-mod`, modules for shells and other languages (spec
 * `cell-modules`, design D2 of `add-cell-modules`): a static command that
 * adds a module and talks to it in JSON, so that no program has to encode
 * the control protocol's frames.
 *
 *     rhizo-mod add MODULE[@VERSION] LABEL [REQUEST...]
 *
 * adds `MODULE` (at a version `VERSION` is a prefix of, in whole parts) as
 * `LABEL` and prints `added N`, the module child's number; then sends each
 * `REQUEST`, one JSON message as given, on `/run/rhizo/chan/LABEL` and
 * prints each reply on a line of its own. A refused add prints `refused:`
 * and the reason, and exits with status 1; a module that ends before it
 * replies, `ended`, with status 1. The module stays while this cell
 * lives, and ends with it. */
#include "rhizo_mod.h"

int main(int argc, char **argv) {
    static char reply[RZ_MESSAGE];
    if (argc < 4 || strcmp(argv[1], "add")) {
        fprintf(stderr, "usage: rhizo-mod add MODULE[@VERSION] LABEL [REQUEST...]\n");
        return 2;
    }
    char *version = strchr(argv[2], '@');
    if (version)
        *version++ = 0;
    long cell = rz_add(argv[2], version ? version : "", argv[3]);
    if (cell < 0) {
        printf("refused: %s\n", strerror((int)-cell));
        return 1;
    }
    printf("added %ld\n", cell);
    char path[128];
    snprintf(path, sizeof path, "/run/rhizo/chan/%s", argv[3]);
    int ch = open(path, O_RDWR);
    for (int i = 4; i < argc; i++) {
        ssize_t n = (ssize_t)strlen(argv[i]);
        if (ch < 0 || write(ch, argv[i], (size_t)n) != n || (n = read(ch, reply, sizeof reply)) <= 0) {
            printf("ended\n");
            return 1;
        }
        printf("%.*s\n", (int)n, reply);
    }
    return 0;
}
