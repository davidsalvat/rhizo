/* Modules from C (spec `cell-modules`, design D1 and D2 of
 * `add-cell-modules`): the client a C agent adds a module with, and the
 * server loop of the `exec` interface a command is linked with.
 *
 * Client. `rz_add(module, version, label)` sends an `add` request on the
 * cell's kernel endpoint, `/run/rhizo/kernel`, in the control protocol's
 * frames (written by hand, as `rhizo_module.py` writes them), and returns
 * the module child's number as this cell sees it, or a negated error
 * number. The module's channel is then `/run/rhizo/chan/<label>`: one JSON
 * request per message, one reply per message.
 *
 * Server. A command's `main` calls `rz_main(argc, argv, command)`: run as
 * `PROGRAM --rhizo-serve`, it prints `warm` and sleeps until it has a
 * parent, however late the host freezes it as the module's template; each
 * copy then serves its parent on `/run/rhizo/chan/parent` until end of
 * file. Otherwise it runs `command` once, as a plain program. A request is `{"id": N, "argv":
 * [TEXT...], "stdin": TEXT, "files": {PATH: TEXT}}` (all but `argv`
 * optional): the files are written, then `command` runs in this program
 * with that argv and standard input, and the reply is `{"id": N,
 * "stdout": TEXT, "stderr": TEXT, "status": N}`, each output kept up to
 * 16 KiB. A message that is no such request gets `{"id": N, "error":
 * TEXT}` (`id` null when it has none). What a run leaves behind stays for
 * the next (design D1); a command returns from `command`, and calling
 * `exit` ends the module child. */
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

/* A message's most bytes on a channel. */
#define RZ_MESSAGE 65536
/* Most bytes of each output a reply keeps, and most arguments. */
#define RZ_OUTPUT 16384
#define RZ_ARGS 64

static void rz_u32(unsigned char *p, uint32_t v) {
    for (int i = 0; i < 4; i++)
        p[i] = (unsigned char)(v >> (8 * i));
}

static size_t rz_field(unsigned char *p, const char *s) {
    size_t n = strlen(s);
    rz_u32(p, (uint32_t)n);
    memcpy(p + 4, s, n);
    return 4 + n;
}

/* Adds `module` at a version `version` is a prefix of (in whole parts;
 * "": any) as `label`, with the module's least limits. */
static long rz_add(const char *module, const char *version, const char *label) {
    static unsigned char frame[1024];
    if (strlen(module) + strlen(version) + strlen(label) > 900)
        return -EINVAL;
    size_t n = 12;
    n += rz_field(frame + n, module);
    n += rz_field(frame + n, version);
    n += rz_field(frame + n, label);
    memset(frame + n, 0, 24); /* limits: memory, CPU, sockets, cells */
    n += 24;
    memcpy(frame, "\x01Z\x0b\x27", 4); /* magic, version 11, `add` */
    rz_u32(frame + 4, 1);
    rz_u32(frame + 8, (uint32_t)(n - 12));
    int k = open("/run/rhizo/kernel", O_RDWR);
    if (k < 0)
        return -errno;
    unsigned char reply[64];
    long got = write(k, frame, n) == (ssize_t)n ? read(k, reply, sizeof reply) : -1;
    close(k);
    if (got >= 12 && memcmp(reply, "\x01Z\x0b", 3) == 0) {
        if (reply[3] == 0x81 && got == 16)
            return reply[12] | reply[13] << 8 | reply[14] << 16 | (long)reply[15] << 24;
        if (reply[3] == 0x82 && got == 14)
            return -(reply[12] | reply[13] << 8);
    }
    return -EPROTO;
}

/* A JSON reader over a message, decoding strings into `out`. */
struct rz_json {
    const char *p, *end;
    char *out, *out_end;
};

static void rz_space(struct rz_json *j) {
    while (j->p < j->end && (*j->p == ' ' || *j->p == '\t' || *j->p == '\n' || *j->p == '\r'))
        j->p++;
}

static int rz_eat(struct rz_json *j, char c) {
    rz_space(j);
    if (j->p < j->end && *j->p == c) {
        j->p++;
        return 1;
    }
    return 0;
}

static int rz_put(struct rz_json *j, unsigned c) {
    unsigned char b[4];
    int n = c < 0x80 ? 1 : c < 0x800 ? 2 : 3;
    if (n == 1)
        b[0] = (unsigned char)c;
    else if (n == 2)
        b[0] = 0xc0 | c >> 6, b[1] = 0x80 | (c & 0x3f);
    else
        b[0] = 0xe0 | c >> 12, b[1] = 0x80 | (c >> 6 & 0x3f), b[2] = 0x80 | (c & 0x3f);
    if (j->out_end - j->out < n + 1)
        return 0;
    memcpy(j->out, b, (size_t)n);
    j->out += n;
    return 1;
}

/* A string, decoded and NUL-terminated; NULL if there is none. */
static char *rz_string(struct rz_json *j) {
    if (!rz_eat(j, '"'))
        return NULL;
    char *start = j->out;
    while (j->p < j->end && *j->p != '"') {
        unsigned c = (unsigned char)*j->p++;
        if (c == '\\') {
            if (j->p >= j->end)
                return NULL;
            char e = *j->p++;
            const char *from = "\"\\/bfnrt", *to = "\"\\/\b\f\n\r\t";
            const char *at = strchr(from, e);
            if (e == 'u') {
                if (j->end - j->p < 4)
                    return NULL;
                char hex[5] = {0};
                memcpy(hex, j->p, 4);
                char *rest;
                c = (unsigned)strtoul(hex, &rest, 16);
                if (*rest)
                    return NULL;
                j->p += 4;
            } else if (e && at) {
                c = (unsigned char)to[at - from];
            } else {
                return NULL;
            }
        }
        if (!rz_put(j, c))
            return NULL;
    }
    if (!rz_eat(j, '"'))
        return NULL;
    *j->out++ = 0;
    return start;
}

/* Appends `s` (`n` bytes) to `out` as a JSON string, keeping at most
 * `RZ_OUTPUT` bytes of it; returns the new end. */
static char *rz_quote(char *out, const char *s, size_t n) {
    size_t kept = n < RZ_OUTPUT ? n : RZ_OUTPUT;
    *out++ = '"';
    for (size_t i = 0; i < kept; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"' || c == '\\')
            out += sprintf(out, "\\%c", c);
        else if (c == '\n')
            out += sprintf(out, "\\n");
        else if (c < 0x20)
            out += sprintf(out, "\\u%04x", c);
        else
            *out++ = (char)c;
    }
    if (kept < n)
        out += sprintf(out, "\\n[%zu more bytes dropped]", n - kept);
    *out++ = '"';
    return out;
}

/* Writes `text` as the whole file `path`. */
static int rz_write_file(const char *path, const char *text) {
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0)
        return -1;
    size_t n = strlen(text);
    int ok = write(fd, text, n) == (ssize_t)n;
    close(fd);
    return ok ? 0 : -1;
}

/* The bytes written to `fd` since it was made, up to `cap`. */
static size_t rz_slurp(int fd, char *buf, size_t cap) {
    size_t n = 0;
    ssize_t got;
    lseek(fd, 0, SEEK_SET);
    while (n < cap && (got = read(fd, buf + n, cap - n)) > 0)
        n += (size_t)got;
    return n;
}

/* Runs one request `msg` (`len` bytes) with `command`; writes the reply
 * into `reply` and returns its length. */
static size_t rz_run(const char *msg, size_t len, int (*command)(int, char **), char *reply) {
    static char strings[RZ_MESSAGE + 1];
    static char out[RZ_OUTPUT + 1], err[RZ_OUTPUT + 1];
    struct rz_json j = {msg, msg + len, strings, strings + sizeof strings};
    char *argv[RZ_ARGS + 1], *input = "", *why = "not a request";
    int argc = -1;
    long id = -1;
    if (!rz_eat(&j, '{'))
        goto bad;
    if (!rz_eat(&j, '}')) {
        do {
            char *key = rz_string(&j);
            if (!key || !rz_eat(&j, ':'))
                goto bad;
            rz_space(&j);
            if (!strcmp(key, "id")) {
                char *rest;
                id = strtol(j.p, &rest, 10);
                if (rest == j.p || id < 0 || rest > j.end)
                    goto bad;
                j.p = rest;
            } else if (!strcmp(key, "argv")) {
                argc = 0;
                if (!rz_eat(&j, '['))
                    goto bad;
                if (!rz_eat(&j, ']')) {
                    do {
                        why = "too many arguments";
                        if (argc == RZ_ARGS || !(argv[argc++] = rz_string(&j)))
                            goto bad;
                    } while (rz_eat(&j, ','));
                    why = "not a request";
                    if (!rz_eat(&j, ']'))
                        goto bad;
                }
            } else if (!strcmp(key, "stdin")) {
                if (!(input = rz_string(&j)))
                    goto bad;
            } else if (!strcmp(key, "files")) {
                if (!rz_eat(&j, '{'))
                    goto bad;
                if (!rz_eat(&j, '}')) {
                    do {
                        char *path = rz_string(&j), *text;
                        if (!path || !rz_eat(&j, ':') || !(text = rz_string(&j)))
                            goto bad;
                        why = "cannot write a file";
                        if (rz_write_file(path, text))
                            goto bad;
                        why = "not a request";
                    } while (rz_eat(&j, ','));
                    if (!rz_eat(&j, '}'))
                        goto bad;
                }
            } else {
                why = "unknown field";
                goto bad;
            }
        } while (rz_eat(&j, ','));
        if (!rz_eat(&j, '}'))
            goto bad;
    }
    rz_space(&j);
    why = "no argv";
    if (j.p != j.end || argc < 1)
        goto bad;
    argv[argc] = NULL;
    /* Standard input from a file of its own; output and errors into
     * files, read back once the command returns. */
    why = "cannot redirect";
    if (rz_write_file(".rz-stdin", input) || !freopen(".rz-stdin", "r", stdin))
        goto bad;
    fflush(stdout);
    fflush(stderr);
    int o = open(".rz-stdout", O_RDWR | O_CREAT | O_TRUNC, 0600);
    int e = open(".rz-stderr", O_RDWR | O_CREAT | O_TRUNC, 0600);
    int saved[2] = {dup(1), dup(2)};
    dup2(o, 1);
    dup2(e, 2);
    int status = command(argc, argv);
    fflush(stdout);
    fflush(stderr);
    dup2(saved[0], 1);
    dup2(saved[1], 2);
    close(saved[0]);
    close(saved[1]);
    size_t no = rz_slurp(o, out, sizeof out), ne = rz_slurp(e, err, sizeof err);
    close(o);
    close(e);
    char *r = reply + sprintf(reply, "{\"id\": %ld, \"stdout\": ", id);
    r = rz_quote(r, out, no);
    r += sprintf(r, ", \"stderr\": ");
    r = rz_quote(r, err, ne);
    r += sprintf(r, ", \"status\": %d}", status);
    return (size_t)(r - reply);
bad:
    if (id < 0)
        return (size_t)sprintf(reply, "{\"id\": null, \"error\": \"%s\"}", why);
    return (size_t)sprintf(reply, "{\"id\": %ld, \"error\": \"%s\"}", id, why);
}

/* Serves `exec` requests with `command` (see the top of this file). */
static int rz_serve(int (*command)(int, char **)) {
    static char msg[RZ_MESSAGE], reply[RZ_MESSAGE];
    printf("warm\n");
    fflush(stdout);
    /* A copy starts to serve at the end of the sleep it was frozen in, so
     * the step is short. A server never frozen wakes up at each until its
     * host ends it: a builder's life is short. */
    int ch;
    do {
        nanosleep(&(struct timespec){0, 50000000}, NULL);
        ch = open("/run/rhizo/chan/parent", O_RDWR);
    } while (ch < 0 && errno == ENOENT); /* no copy yet */
    if (ch < 0) {
        perror("/run/rhizo/chan/parent");
        return 1;
    }
    ssize_t n;
    while ((n = read(ch, msg, sizeof msg)) > 0) {
        size_t len = rz_run(msg, (size_t)n, command, reply);
        if (write(ch, reply, len) != (ssize_t)len)
            return 1;
    }
    return 0;
}

/* A command's `main`: the `exec` server with `--rhizo-serve`, or else the
 * command run once. */
static int rz_main(int argc, char **argv, int (*command)(int, char **)) {
    if (argc == 2 && !strcmp(argv[1], "--rhizo-serve"))
        return rz_serve(command);
    return command(argc, argv);
}
