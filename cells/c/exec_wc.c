/* A command served as an `exec` module (spec `cell-modules`, task 1.4 of
 * `add-cell-modules`): counts the lines, words and bytes of each file it
 * is given, or of its standard input, as `wc` prints them, and says on
 * standard error which files it cannot open (status 1). It also prints
 * how many times it has run in this program, which a module child keeps
 * between runs (design D1). Linked with `rhizo_mod.h`'s server: run with
 * `--rhizo-serve`, it is the module's server. */
#include "rhizo_mod.h"

static int runs;

static void count(FILE *f, const char *name) {
    long lines = 0, words = 0, bytes = 0;
    int c, in = 0;
    while ((c = getc(f)) != EOF) {
        bytes++;
        lines += c == '\n';
        int space = c == ' ' || c == '\n' || c == '\t';
        words += !space && !in;
        in = !space;
    }
    printf("%ld %ld %ld%s%s\n", lines, words, bytes, name ? " " : "", name ? name : "");
}

static int wc(int argc, char **argv) {
    int status = 0;
    printf("run %d\n", ++runs);
    if (argc < 2)
        count(stdin, NULL);
    for (int i = 1; i < argc; i++) {
        FILE *f = fopen(argv[i], "r");
        if (!f) {
            fprintf(stderr, "wc: %s: cannot open\n", argv[i]);
            status = 1;
            continue;
        }
        count(f, argv[i]);
        fclose(f);
    }
    return status;
}

int main(int argc, char **argv) {
    return rz_main(argc, argv, wc);
}
