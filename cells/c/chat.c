/* The static chat agent (spec `workloads`, "Static chat agent"; design D6
 * of `add-cell-modules`): the conversation mode of `agent_chat.py` without
 * CPython. It reads what the user types from its standard input, one
 * message per line, and answers each through an OpenAI-compatible
 * chat-completions API (HTTP/1.1, one kept-alive connection), calling its
 * tools as often as the model asks:
 *
 *     chat URL MODEL
 *
 * It sends the same requests as `agent_chat.py`, byte for byte (JSON as
 * Python's `json.dumps` writes it), and prints the same lines: the model's
 * answers, each tool call as `  [tool] NAME` with its arguments and result
 * indented below, `\x1eready` once it reads its input and
 * `\x1eturn model_ns=M agent_ns=A` after each answer. File tools run here;
 * the first Python snippet adds module `python` (`rz_add`, from
 * `rhizo_mod.h`) and every snippet goes to its `repl:python` session. A
 * fork of this cell finds its module's channel reset and adds the module
 * again, as it opens its connection to the model again. It ends at the
 * end of its input. */
#include "rhizo_mod.h"

#include <arpa/inet.h>
#include <dirent.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <stddef.h>
#include <stdarg.h>
#include <strings.h>
#include <sys/socket.h>
#include <sys/stat.h>

/* Most model requests per message (each tool round is one). */
#define STEPS 8
/* Most bytes of a file `read_file` returns. */
#define READ_CAP 16000
/* Deepest JSON nesting read. */
#define DEPTH 64

/* What `agent_chat.py` sends: its system prompt and its tools, as
 * `json.dumps` writes them. */
static const char SYSTEM[] =
    "\"You are a helpful agent running inside an isolated Rhizo cell. Your tools run inside the "
    "cell: Python snippets, and files in its own file system. Use them when they help, then "
    "answer briefly.\"";
static const char TOOLS[] =
    "[{\"type\": \"function\", \"function\": {\"name\": \"run_python\", \"description\": \"Run a "
    "short Python 3 snippet in the cell and return what it prints (4000 characters at most, 10 "
    "seconds at most).\", \"parameters\": {\"type\": \"object\", \"properties\": {\"code\": "
    "{\"type\": \"string\", \"description\": \"The Python code; print() what you need back (as in "
    "the REPL, a last expression's value is shown).\"}}, \"required\": [\"code\"]}}}, {\"type\": "
    "\"function\", \"function\": {\"name\": \"read_file\", \"description\": \"Read a text file of "
    "the cell.\", \"parameters\": {\"type\": \"object\", \"properties\": {\"path\": {\"type\": "
    "\"string\", \"description\": \"Its path.\"}}, \"required\": [\"path\"]}}}, {\"type\": "
    "\"function\", \"function\": {\"name\": \"write_file\", \"description\": \"Create or replace "
    "a text file of the cell.\", \"parameters\": {\"type\": \"object\", \"properties\": "
    "{\"path\": {\"type\": \"string\", \"description\": \"Its path.\"}, \"content\": {\"type\": "
    "\"string\", \"description\": \"Its text.\"}}, \"required\": [\"path\", \"content\"]}}}, "
    "{\"type\": \"function\", \"function\": {\"name\": \"list_dir\", \"description\": \"List a "
    "directory of the cell (`/` for the root).\", \"parameters\": {\"type\": \"object\", "
    "\"properties\": {\"path\": {\"type\": \"string\", \"description\": \"Its path.\"}}, "
    "\"required\": [\"path\"]}}}]";

/* A growable byte string, always NUL-terminated. */
struct buf {
    char *p;
    size_t n, cap;
};

static void put(struct buf *b, const void *s, size_t n) {
    if (b->n + n + 1 > b->cap) {
        b->cap = (b->n + n + 1) * 2;
        if (!(b->p = realloc(b->p, b->cap)))
            abort();
    }
    memcpy(b->p + b->n, s, n);
    b->n += n;
    b->p[b->n] = 0;
}

static void puts_(struct buf *b, const char *s) {
    put(b, s, strlen(s));
}

static void putf(struct buf *b, const char *fmt, ...) {
    char small[256];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(small, sizeof small, fmt, ap);
    va_end(ap);
    if (n < (int)sizeof small) {
        put(b, small, (size_t)n);
        return;
    }
    char *big = malloc((size_t)n + 1);
    va_start(ap, fmt);
    vsnprintf(big, (size_t)n + 1, fmt, ap);
    va_end(ap);
    put(b, big, (size_t)n);
    free(big);
}

/* A JSON value: strings decoded to UTF-8 (`s`, `n` bytes), numbers kept
 * as written; an object's members are `items` in pairs, key then value. */
enum { J_NULL, J_FALSE, J_TRUE, J_NUM, J_STR, J_ARR, J_OBJ };
struct val {
    int type;
    char *s;
    size_t n, count;
    struct val **items;
};

static void drop(struct val *v) {
    if (!v)
        return;
    for (size_t i = 0; i < v->count; i++)
        drop(v->items[i]);
    free(v->items);
    free(v->s);
    free(v);
}

static void space(const char **p, const char *end) {
    while (*p < end && (**p == ' ' || **p == '\t' || **p == '\n' || **p == '\r'))
        (*p)++;
}

static int hex4(const char *p, const char *end, unsigned *out) {
    if (end - p < 4)
        return 0;
    *out = 0;
    for (int i = 0; i < 4; i++) {
        char c = p[i];
        int d = c >= '0' && c <= '9' ? c - '0' : c >= 'a' && c <= 'f' ? c - 'a' + 10 : c >= 'A' && c <= 'F' ? c - 'A' + 10 : -1;
        if (d < 0)
            return 0;
        *out = *out << 4 | (unsigned)d;
    }
    return 1;
}

static void utf8(struct buf *b, unsigned c) {
    unsigned char u[4];
    size_t n;
    if (c < 0x80)
        u[0] = (unsigned char)c, n = 1;
    else if (c < 0x800)
        u[0] = 0xc0 | c >> 6, u[1] = 0x80 | (c & 0x3f), n = 2;
    else if (c < 0x10000)
        u[0] = 0xe0 | c >> 12, u[1] = 0x80 | (c >> 6 & 0x3f), u[2] = 0x80 | (c & 0x3f), n = 3;
    else
        u[0] = 0xf0 | c >> 18, u[1] = 0x80 | (c >> 12 & 0x3f), u[2] = 0x80 | (c >> 6 & 0x3f),
        u[3] = 0x80 | (c & 0x3f), n = 4;
    put(b, u, n);
}

/* A string at `*p` (its opening quote), decoded as Python's `json` does
 * (strict: no raw control characters). */
static struct val *string(const char **p, const char *end) {
    struct buf b = {0};
    put(&b, "", 0);
    (*p)++;
    while (*p < end && **p != '"') {
        unsigned char c = (unsigned char)*(*p)++;
        if (c < 0x20)
            goto bad;
        if (c != '\\') {
            put(&b, &c, 1);
            continue;
        }
        if (*p >= end)
            goto bad;
        char e = *(*p)++;
        const char *from = "\"\\/bfnrt", *to = "\"\\/\b\f\n\r\t", *at = strchr(from, e);
        if (e == 'u') {
            unsigned u, low;
            if (!hex4(*p, end, &u))
                goto bad;
            *p += 4;
            if (u >= 0xd800 && u < 0xdc00 && end - *p >= 6 && (*p)[0] == '\\' && (*p)[1] == 'u' &&
                hex4(*p + 2, end, &low) && low >= 0xdc00 && low < 0xe000) {
                u = 0x10000 + ((u - 0xd800) << 10) + (low - 0xdc00);
                *p += 6;
            }
            utf8(&b, u);
        } else if (e && at) {
            put(&b, &to[at - from], 1);
        } else {
            goto bad;
        }
    }
    if (*p >= end)
        goto bad;
    (*p)++;
    struct val *v = calloc(1, sizeof *v);
    v->type = J_STR;
    v->s = b.p;
    v->n = b.n;
    return v;
bad:
    free(b.p);
    return NULL;
}

static struct val *value(const char **p, const char *end, int depth);

/* An array or object at `*p`, of values closed by `close`. */
static struct val *list(const char **p, const char *end, int depth, int type) {
    char close = type == J_ARR ? ']' : '}';
    struct val *v = calloc(1, sizeof *v);
    v->type = type;
    (*p)++;
    space(p, end);
    if (*p < end && **p == close) {
        (*p)++;
        return v;
    }
    for (;;) {
        v->items = realloc(v->items, (v->count + 2) * sizeof *v->items);
        if (type == J_OBJ) {
            space(p, end);
            if (*p >= end || **p != '"' || !(v->items[v->count] = string(p, end)))
                goto bad;
            v->count++;
            space(p, end);
            if (*p >= end || *(*p)++ != ':')
                goto bad;
        }
        if (!(v->items[v->count] = value(p, end, depth + 1)))
            goto bad;
        v->count++;
        space(p, end);
        if (*p < end && **p == ',') {
            (*p)++;
            continue;
        }
        if (*p < end && **p == close) {
            (*p)++;
            return v;
        }
        goto bad;
    }
bad:
    drop(v);
    return NULL;
}

static struct val *value(const char **p, const char *end, int depth) {
    space(p, end);
    if (*p >= end || depth > DEPTH)
        return NULL;
    char c = **p;
    if (c == '"')
        return string(p, end);
    if (c == '[')
        return list(p, end, depth, J_ARR);
    if (c == '{')
        return list(p, end, depth, J_OBJ);
    static const char *words[] = {"null", "false", "true"};
    for (int t = J_NULL; t <= J_TRUE; t++) {
        size_t n = strlen(words[t]);
        if ((size_t)(end - *p) >= n && !memcmp(*p, words[t], n)) {
            *p += n;
            struct val *v = calloc(1, sizeof *v);
            v->type = t;
            return v;
        }
    }
    /* -?(0|[1-9][0-9]*)(.[0-9]+)?([eE][+-]?[0-9]+)? */
    const char *s = *p;
    if (*p < end && **p == '-')
        (*p)++;
    if (*p >= end || **p < '0' || **p > '9')
        return NULL;
    if (*(*p)++ != '0')
        while (*p < end && **p >= '0' && **p <= '9')
            (*p)++;
    if (*p + 1 < end && **p == '.' && (*p)[1] >= '0' && (*p)[1] <= '9')
        for ((*p)++; *p < end && **p >= '0' && **p <= '9';)
            (*p)++;
    if (*p < end && (**p == 'e' || **p == 'E')) {
        const char *e = *p + 1;
        if (e < end && (*e == '+' || *e == '-'))
            e++;
        if (e < end && *e >= '0' && *e <= '9') {
            for (*p = e; *p < end && **p >= '0' && **p <= '9';)
                (*p)++;
        }
    }
    struct val *v = calloc(1, sizeof *v);
    v->type = J_NUM;
    v->n = (size_t)(*p - s);
    v->s = strndup(s, v->n);
    return v;
}

/* The whole of `text` as one JSON value (spaces around it allowed). */
static struct val *parse(const char *text, size_t n) {
    const char *p = text, *end = text + n;
    struct val *v = value(&p, end, 0);
    space(&p, end);
    if (v && p != end) {
        drop(v);
        return NULL;
    }
    return v;
}

/* Member `key` of object `v`, or NULL. */
static struct val *get(const struct val *v, const char *key) {
    if (!v || v->type != J_OBJ)
        return NULL;
    for (size_t i = 0; i < v->count; i += 2)
        if (v->items[i]->n == strlen(key) && !memcmp(v->items[i]->s, key, v->items[i]->n))
            return v->items[i + 1];
    return NULL;
}

/* The next code point of UTF-8 `s` (`*i` moved past it); an invalid byte
 * reads as U+FFFD, as Python decodes with `errors="replace"`. */
static unsigned next_char(const unsigned char *s, size_t n, size_t *i) {
    unsigned c = s[(*i)++];
    int more = c >= 0xf0 && c < 0xf5 ? 3 : c >= 0xe0 ? 2 : c >= 0xc2 && c < 0xe0 ? 1 : 0;
    if (c < 0x80)
        return c;
    if (!more || *i + (size_t)more > n)
        return 0xfffd;
    unsigned u = c & (0x3f >> more);
    for (int k = 0; k < more; k++) {
        if ((s[*i + (size_t)k] & 0xc0) != 0x80)
            return 0xfffd;
        u = u << 6 | (s[*i + (size_t)k] & 0x3f);
    }
    if ((more == 2 && u < 0x800) || (more == 3 && (u < 0x10000 || u > 0x10ffff)))
        return 0xfffd;
    *i += (size_t)more;
    return u;
}

/* `s` (`n` bytes of UTF-8) as a JSON string, as `json.dumps` writes it
 * (`ensure_ascii`). */
static void dump_str(struct buf *b, const char *s, size_t n) {
    put(b, "\"", 1);
    for (size_t i = 0; i < n;) {
        unsigned c = next_char((const unsigned char *)s, n, &i);
        const char *from = "\"\\\n\r\t\b\f", *to = "\"\\nrtbf", *at = c ? strchr(from, (int)c) : NULL;
        if (c < 0x80 && at) {
            char e[2] = {'\\', to[at - from]};
            put(b, e, 2);
        } else if (c >= 0x20 && c < 0x80) {
            char ch = (char)c;
            put(b, &ch, 1);
        } else if (c < 0x10000) {
            putf(b, "\\u%04x", c);
        } else {
            c -= 0x10000;
            putf(b, "\\u%04x\\u%04x", 0xd800 + (c >> 10), 0xdc00 + (c & 0x3ff));
        }
    }
    put(b, "\"", 1);
}

/* `v` as `json.dumps` writes it (numbers as they were written). */
static void dump(struct buf *b, const struct val *v) {
    static const char *words[] = {"null", "false", "true"};
    switch (v ? v->type : J_NULL) {
    case J_NULL:
    case J_FALSE:
    case J_TRUE:
        puts_(b, words[v ? v->type : J_NULL]);
        break;
    case J_NUM:
        put(b, v->s, v->n);
        break;
    case J_STR:
        dump_str(b, v->s, v->n);
        break;
    default: {
        int obj = v->type == J_OBJ;
        put(b, obj ? "{" : "[", 1);
        for (size_t i = 0; i < v->count; i += obj ? 2 : 1) {
            if (i)
                puts_(b, ", ");
            if (obj) {
                dump(b, v->items[i]);
                puts_(b, ": ");
            }
            dump(b, v->items[i + (size_t)obj]);
        }
        put(b, obj ? "}" : "]", 1);
    }
    }
}

/* What `str(v)` gives for a tool argument: a string itself, `True`,
 * `False` and `None` as Python names them, anything else as JSON. */
static void as_text(struct buf *b, const struct val *v) {
    static const char *names[] = {"None", "False", "True"};
    if (v->type == J_STR)
        put(b, v->s, v->n);
    else if (v->type <= J_TRUE)
        puts_(b, names[v->type]);
    else
        dump(b, v);
}

static uint64_t now_ns(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000u + (uint64_t)t.tv_nsec;
}

/* The model: its address, path and name, and the kept-alive connection. */
static struct {
    struct sockaddr_in addr;
    char host[96], path[256];
    const char *name;
    int sock;
    struct buf in;
    size_t at;
    uint64_t waited;
} model = {.sock = -1};

/* Why the last request failed. */
static char failure[512];

static int fail(const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(failure, sizeof failure, fmt, ap);
    va_end(ap);
    return -1;
}

/* Reads `URL` (`http://IP:PORT`, a path ending in `/v1` or not) as
 * `agent_loop.py`'s `Model` does. */
static int model_url(const char *url) {
    const char *rest = strstr(url, "://");
    rest = rest ? rest + 3 : url;
    const char *slash = strchr(rest, '/');
    size_t hostport = slash ? (size_t)(slash - rest) : strlen(rest);
    char hp[96];
    if (hostport >= sizeof hp)
        return -1;
    memcpy(hp, rest, hostport);
    hp[hostport] = 0;
    char *colon = strchr(hp, ':');
    long port = 80;
    if (colon) {
        *colon = 0;
        port = strtol(colon + 1, NULL, 10);
    }
    snprintf(model.host, sizeof model.host, "%s", hp);
    model.addr.sin_family = AF_INET;
    model.addr.sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, hp, &model.addr.sin_addr) != 1 || port <= 0 || port > 65535)
        return -1;
    /* "/" + the path without its outer slashes, then `/v1` unless it
     * ends so. */
    char path[200] = "/";
    const char *p = slash ? slash : "";
    while (*p == '/')
        p++;
    snprintf(path + 1, sizeof path - 5, "%s", p);
    size_t n = strlen(path);
    while (n > 1 && path[n - 1] == '/')
        path[--n] = 0;
    if (n < 3 || strcmp(path + n - 3, "/v1"))
        strcpy(path + (n == 1 ? 0 : n), "/v1");
    snprintf(model.path, sizeof model.path, "%s/chat/completions", path);
    return 0;
}

static void disconnect(void) {
    if (model.sock >= 0)
        close(model.sock);
    model.sock = -1;
}

static int connect_model(void) {
    disconnect();
    int s = socket(AF_INET, SOCK_STREAM, 0);
    if (s < 0)
        return fail("[Errno %d] %s", errno, strerror(errno));
    if (connect(s, (struct sockaddr *)&model.addr, sizeof model.addr)) {
        int e = errno;
        close(s);
        return fail("[Errno %d] %s", e, strerror(e));
    }
    int one = 1;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
    model.sock = s;
    model.in.n = model.at = 0;
    return 0;
}

/* More bytes from the model into `model.in`; -1 when the connection is
 * gone (then the request is sent again on a new one). */
static int receive(void) {
    char chunk[65536];
    ssize_t n = read(model.sock, chunk, sizeof chunk);
    if (n < 0)
        return fail("[Errno %d] %s", errno, strerror(errno));
    if (n == 0)
        return fail("the model closed the connection");
    put(&model.in, chunk, (size_t)n);
    return 0;
}

/* The next line the model sent, without its CRLF (into `line`). */
static int line(struct buf *out) {
    char *end;
    while (!(end = memmem(model.in.p + model.at, model.in.n - model.at, "\r\n", 2)))
        if (receive())
            return -1;
    out->n = 0;
    put(out, model.in.p + model.at, (size_t)(end - model.in.p - (ptrdiff_t)model.at));
    model.at = (size_t)(end - model.in.p) + 2;
    return 0;
}

static int take(struct buf *out, size_t n) {
    while (model.in.n - model.at < n)
        if (receive())
            return -1;
    put(out, model.in.p + model.at, n);
    model.at += n;
    return 0;
}

/* One request with `body`: 0 and the answer's JSON in `*answer`; -1 when
 * the connection failed (`failure` says why), -2 when the model's answer
 * is no answer. */
static int chat_request(const struct buf *body, struct val **answer) {
    struct buf head = {0}, text = {0}, l = {0}, req = {0};
    int status = -1, chunked = 0, r = -1;
    size_t length = 0;
    putf(&req,
         "POST %s HTTP/1.1\r\nHost: %s:%u\r\nContent-Type: application/json\r\nContent-Length: "
         "%zu\r\n\r\n",
         model.path, model.host, ntohs(model.addr.sin_port), body->n);
    put(&req, body->p, body->n);
    uint64_t t0 = now_ns();
    for (size_t sent = 0; sent < req.n;) {
        ssize_t n = write(model.sock, req.p + sent, req.n - sent);
        if (n <= 0) {
            fail("[Errno %d] %s", errno, strerror(errno));
            goto out;
        }
        sent += (size_t)n;
    }
    /* The model's buffer starts afresh with each answer. */
    memmove(model.in.p, model.in.p + model.at, model.in.n - model.at);
    model.in.n -= model.at;
    model.at = 0;
    if (line(&head))
        goto out;
    char *sp = strchr(head.p, ' ');
    status = sp ? atoi(sp + 1) : -1;
    for (;;) {
        if (line(&l))
            goto out;
        if (!l.n)
            break;
        char *colon = strchr(l.p, ':');
        if (!colon)
            continue;
        *colon = 0;
        char *v = colon + 1;
        while (*v == ' ' || *v == '\t')
            v++;
        if (!strcasecmp(l.p, "content-length"))
            length = (size_t)strtoull(v, NULL, 10);
        if (!strcasecmp(l.p, "transfer-encoding") && !strncasecmp(v, "chunked", 7))
            chunked = 1;
    }
    if (chunked) {
        /* Chunks until one of size 0, then trailers until an empty line. */
        for (;;) {
            if (line(&l))
                goto out;
            size_t size = (size_t)strtoull(l.p, NULL, 16);
            if (!size)
                break;
            if (take(&text, size) || line(&l))
                goto out;
        }
        do {
            if (line(&l))
                goto out;
        } while (l.n);
    } else if (take(&text, length)) {
        goto out;
    }
    model.waited += now_ns() - t0;
    if (status != 200) {
        fail("%s: %.300s", head.p, text.p ? text.p : "");
        r = -2;
        goto out;
    }
    if (!(*answer = parse(text.p ? text.p : "", text.n))) {
        fail("the answer is not JSON");
        r = -2;
        goto out;
    }
    r = 0;
out:
    free(head.p);
    free(text.p);
    free(l.p);
    free(req.p);
    return r;
}

/* The conversation: its messages as JSON, one after another, and where
 * each starts and whether it is the user's. */
static struct buf convo;
static size_t starts[4096];
static char by_user[4096];
static size_t messages;

static void append(const struct buf *message, int user) {
    if (messages == sizeof starts / sizeof *starts)
        abort();
    starts[messages] = convo.n;
    by_user[messages++] = (char)user;
    if (messages > 1)
        puts_(&convo, ", ");
    put(&convo, message->p, message->n);
}

/* Drops the last user message and every message after it. */
static void forget_turn(void) {
    while (messages && !by_user[messages - 1])
        messages--;
    if (messages)
        messages--;
    size_t cut = messages ? starts[messages] : 0;
    convo.n = cut;
    if (convo.p)
        convo.p[cut] = 0;
}

/* One request with the conversation, on a new connection if the last one
 * is gone: as `agent_chat.py`'s `ask`. */
static int ask(struct val **answer) {
    struct buf body = {0};
    puts_(&body, "{\"model\": ");
    dump_str(&body, model.name, strlen(model.name));
    puts_(&body, ", \"messages\": [");
    put(&body, convo.p ? convo.p : "", convo.n);
    puts_(&body, "], \"tools\": ");
    puts_(&body, TOOLS);
    puts_(&body, "}");
    int r = -1;
    for (int attempt = 0; attempt < 2 && r == -1; attempt++) {
        if (model.sock < 0 && connect_model())
            continue;
        r = chat_request(&body, answer);
        if (r == -1)
            disconnect();
    }
    free(body.p);
    return r;
}

/* Module `python`, added at the first snippet: its channel, the number of
 * its next request, and how many were added (each takes a label of its
 * own, so that a copy adds one beside its reset channel). */
static int python = -1;
static long next_id = 1, added;

/* A snippet's result from the module's `repl:python` session. */
static void run_python(struct buf *out, const char *code) {
    static char reply[RZ_MESSAGE];
    for (int attempt = 0; attempt < 2; attempt++) {
        if (python < 0) {
            char label[32], path[64];
            snprintf(label, sizeof label, "python-%ld", ++added);
            long cell = rz_add("python", "", label);
            if (cell < 0) {
                putf(out, "error: cannot add module python: %s", strerror((int)-cell));
                return;
            }
            snprintf(path, sizeof path, "/run/rhizo/chan/%s", label);
            if ((python = open(path, O_RDWR)) < 0) {
                putf(out, "error: %s: %s", path, strerror(errno));
                return;
            }
        }
        struct buf req = {0};
        long id = next_id++;
        putf(&req, "{\"code\": ");
        dump_str(&req, code, strlen(code));
        putf(&req, ", \"id\": %ld}", id);
        ssize_t n = req.n > RZ_MESSAGE ? -1 : write(python, req.p, req.n);
        int too_long = req.n > RZ_MESSAGE;
        free(req.p);
        if (too_long) {
            puts_(out, "error: the snippet is too long");
            return;
        }
        if (n > 0)
            n = read(python, reply, sizeof reply);
        if (n <= 0) {
            /* The module ended, or this is a copy and its channel reads
             * as reset: add it again, once. */
            close(python);
            python = -1;
            continue;
        }
        struct val *r = parse(reply, (size_t)n);
        struct val *output = get(r, "output"), *error = get(r, "error"), *rid = get(r, "id");
        if (output && output->type == J_STR) {
            put(out, output->s, output->n);
        } else if (error && error->type == J_STR) {
            puts_(out, "error: ");
            put(out, error->s, error->n);
        } else {
            putf(out, "error: reply %.*s to request %ld", rid && rid->s ? (int)rid->n : 4,
                 rid && rid->s ? rid->s : "None", id);
        }
        drop(r);
        return;
    }
    puts_(out, "error: module python ended");
}

/* Python's `str(OSError)` for `path`. */
static void os_error(struct buf *out, const char *path) {
    putf(out, "error: [Errno %d] %s: '%s'", errno, strerror(errno), path);
}

static void read_file(struct buf *out, const char *path) {
    int fd = open(path, O_RDONLY);
    struct stat st;
    if (fd >= 0 && !fstat(fd, &st) && S_ISDIR(st.st_mode)) {
        close(fd);
        errno = EISDIR;
        fd = -1;
    }
    if (fd < 0) {
        os_error(out, path);
        return;
    }
    static char data[READ_CAP + 1];
    size_t n = 0;
    ssize_t got;
    while (n < sizeof data && (got = read(fd, data + n, sizeof data - n)) > 0)
        n += (size_t)got;
    close(fd);
    /* Decoded with `errors="replace"`: an invalid byte reads as U+FFFD. */
    size_t kept = n < READ_CAP ? n : READ_CAP;
    for (size_t i = 0; i < kept;) {
        size_t from = i;
        unsigned c = next_char((const unsigned char *)data, n, &i);
        if (c == 0xfffd && i - from == 1 && (unsigned char)data[from] >= 0x80)
            put(out, "\xef\xbf\xbd", 3);
        else
            put(out, data + from, i - from);
    }
    if (n > READ_CAP)
        puts_(out, "\n[truncated]");
}

/* The directories of `path` made, as `os.makedirs(..., exist_ok=True)`. */
static int make_dirs(char *path) {
    for (char *p = path + 1; *p; p++) {
        if (*p != '/')
            continue;
        *p = 0;
        int r = mkdir(path, 0755);
        *p = '/';
        if (r && errno != EEXIST)
            return -1;
    }
    if (mkdir(path, 0755) && errno != EEXIST)
        return -1;
    return 0;
}

static void write_file(struct buf *out, const char *path, const char *content) {
    char *dir = strdup(path), *slash = strrchr(dir, '/');
    int fd = -1;
    if (slash && slash != dir) {
        *slash = 0;
        if (make_dirs(dir)) {
            os_error(out, dir);
            free(dir);
            return;
        }
    }
    free(dir);
    size_t n = strlen(content), chars = 0;
    fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0666);
    if (fd < 0 || write(fd, content, n) != (ssize_t)n) {
        os_error(out, path);
        if (fd >= 0)
            close(fd);
        return;
    }
    close(fd);
    for (size_t i = 0; i < n;)
        next_char((const unsigned char *)content, n, &i), chars++;
    putf(out, "wrote %zu characters to %s", chars, path);
}

static int by_name(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}

static void list_dir(struct buf *out, const char *path) {
    const char *dir = *path ? path : "/";
    DIR *d = opendir(dir);
    if (!d) {
        os_error(out, dir);
        return;
    }
    char **names = NULL;
    size_t count = 0;
    struct dirent *e;
    while ((e = readdir(d))) {
        if (!strcmp(e->d_name, ".") || !strcmp(e->d_name, ".."))
            continue;
        names = realloc(names, (count + 1) * sizeof *names);
        names[count++] = strdup(e->d_name);
    }
    closedir(d);
    qsort(names, count, sizeof *names, by_name);
    for (size_t i = 0; i < count; i++) {
        struct buf full = {0};
        struct stat st;
        putf(&full, "%s/%s", dir, names[i]);
        putf(out, "%s%s%s", i ? "\n" : "", names[i], !stat(full.p, &st) && S_ISDIR(st.st_mode) ? "/" : "");
        free(full.p);
        free(names[i]);
    }
    free(names);
    if (!count)
        puts_(out, "(empty)");
}

/* The tools: their names and parameters, in order. */
static const struct {
    const char *name, *params[2];
} TOOL[] = {
    {"run_python", {"code"}},
    {"read_file", {"path"}},
    {"write_file", {"path", "content"}},
    {"list_dir", {"path"}},
};
#define TOOL_COUNT (sizeof TOOL / sizeof *TOOL)

static int tool_named(const char *name, size_t n) {
    for (size_t t = 0; t < TOOL_COUNT; t++)
        if (strlen(TOOL[t].name) == n && !memcmp(TOOL[t].name, name, n))
            return (int)t;
    return -1;
}

/* Runs tool `t` with arguments `args` (an object) into `out`, as Python
 * calls it with keyword arguments: an unknown one, then a missing one,
 * is an error the model reads. */
static void run_tool(struct buf *out, int t, const struct val *args) {
    const char *given[2] = {NULL, NULL};
    struct buf text[2] = {{0}, {0}};
    for (size_t i = 0; i < args->count; i += 2) {
        const struct val *k = args->items[i];
        int p = -1;
        for (int j = 0; j < 2 && TOOL[t].params[j]; j++)
            if (strlen(TOOL[t].params[j]) == k->n && !memcmp(TOOL[t].params[j], k->s, k->n))
                p = j;
        if (p < 0) {
            putf(out, "error: %s() got an unexpected keyword argument '%s'", TOOL[t].name, k->s);
            goto out;
        }
        text[p].n = 0;
        put(&text[p], "", 0);
        as_text(&text[p], args->items[i + 1]);
        given[p] = text[p].p;
    }
    int missing = 0;
    for (int j = 0; j < 2 && TOOL[t].params[j]; j++)
        missing += !given[j];
    if (missing) {
        putf(out, "error: %s() missing %d required positional argument%s: ", TOOL[t].name, missing,
             missing > 1 ? "s" : "");
        for (int j = 0, said = 0; j < 2 && TOOL[t].params[j]; j++)
            if (!given[j])
                putf(out, "%s'%s'", said++ ? " and " : "", TOOL[t].params[j]);
        goto out;
    }
    switch (t) {
    case 0:
        run_python(out, given[0]);
        break;
    case 1:
        read_file(out, given[0]);
        break;
    case 2:
        write_file(out, given[0], given[1]);
        break;
    default:
        list_dir(out, given[0]);
    }
out:
    free(text[0].p);
    free(text[1].p);
}

/* Prints `text` with every line indented by `prefix`, as `indented`
 * does (`splitlines`; an empty text is one empty line). */
static void indented(const char *text, size_t n, const char *prefix) {
    size_t i = 0;
    if (!n) {
        printf("%s\n", prefix);
        return;
    }
    while (i < n) {
        size_t j = i;
        while (j < n && text[j] != '\n' && text[j] != '\r')
            j++;
        printf("%s%.*s\n", prefix, (int)(j - i), text + i);
        if (j < n && text[j] == '\r' && j + 1 < n && text[j + 1] == '\n')
            j++;
        i = j + 1;
    }
}

/* Prints a name the model chose, without what starts this agent's own lines. */
static void put_name(const char *name) {
    for (; *name; name++)
        if (*name != '\x1e')
            putchar(*name);
}

/* The call a model wrote into its text instead of `tool_calls`: the first
 * JSON object in `text` that parses, names a tool and has an object for
 * arguments, as a call (`agent_chat.py`'s `text_call`). */
static struct val *text_call(const char *text, size_t n) {
    for (const char *at = memchr(text, '{', n); at; at = memchr(at + 1, '{', (size_t)(text + n - at - 1))) {
        const char *p = at;
        struct val *found = value(&p, text + n, 0);
        struct val *name = get(found, "name"), *args = get(found, "arguments");
        if (name && name->type == J_STR && tool_named(name->s, name->n) >= 0 && args &&
            args->type == J_OBJ) {
            struct buf call = {0}, a = {0};
            puts_(&call, "[{\"id\": \"call_text\", \"type\": \"function\", \"function\": {\"name\": ");
            dump(&call, name);
            puts_(&call, ", \"arguments\": ");
            dump(&a, args);
            dump_str(&call, a.p, a.n);
            puts_(&call, "}}]");
            struct val *calls = parse(call.p, call.n);
            free(call.p);
            free(a.p);
            drop(found);
            return calls;
        }
        drop(found);
        if (at + 1 >= text + n)
            break;
    }
    return NULL;
}

/* Strips what Python's `str.strip` strips of ASCII. */
static void strip(const char **s, size_t *n) {
    const char *ws = " \t\n\r\v\f\x1c\x1d\x1e\x1f";
    while (*n && memchr(ws, (*s)[0], 10))
        (*s)++, (*n)--;
    while (*n && memchr(ws, (*s)[*n - 1], 10))
        (*n)--;
}

/* Model requests and tool calls until the model answers in text: 0, or
 * -1 when the model failed (`failure` says why). */
static int answer(void) {
    for (int step = 0; step < STEPS; step++) {
        struct val *reply = NULL;
        if (ask(&reply)) {
            return -1;
        }
        struct val *choices = get(reply, "choices");
        struct val *message = choices && choices->type == J_ARR && choices->count ? get(choices->items[0], "message") : NULL;
        if (!message) {
            drop(reply);
            fail("%s", choices ? "'message'" : "'choices'");
            return -1;
        }
        struct val *calls = get(message, "tool_calls"), *content = get(message, "content");
        struct val *made = NULL;
        const char *text = content && content->type == J_STR ? content->s : "";
        size_t text_n = content && content->type == J_STR ? content->n : 0;
        if (calls && (calls->type != J_ARR || !calls->count))
            calls = NULL;
        if (!calls && (made = text_call(text, text_n))) {
            /* Kept as a real call, which its result answers; the text is
             * not an answer. */
            calls = made;
            content = NULL;
        }
        struct buf m = {0};
        if (!calls) {
            puts_(&m, "{\"role\": \"assistant\", \"content\": ");
            dump_str(&m, text, text_n);
            puts_(&m, "}");
            append(&m, 0);
            free(m.p);
            struct buf shown = {0};
            for (size_t i = 0; i < text_n; i++)
                if (text[i] != '\x1e')
                    put(&shown, &text[i], 1);
            const char *s = shown.p ? shown.p : "";
            size_t n = shown.n;
            strip(&s, &n);
            if (n)
                printf("%.*s\n", (int)n, s);
            else
                printf("(no answer)\n");
            free(shown.p);
            drop(reply);
            return 0;
        }
        puts_(&m, "{\"role\": \"assistant\", \"content\": ");
        dump(&m, content);
        puts_(&m, ", \"tool_calls\": ");
        dump(&m, calls);
        puts_(&m, "}");
        append(&m, 0);
        free(m.p);
        for (size_t c = 0; c < calls->count; c++) {
            const struct val *call = calls->items[c], *function = get(call, "function");
            const struct val *name = get(function, "name"), *raw = get(function, "arguments");
            struct buf result = {0}, nm = {0};
            struct val *parsed = NULL;
            const struct val *args = NULL;
            if (name && name->type == J_STR)
                put(&nm, name->s, name->n);
            else
                put(&nm, "", 0);
            if (raw && raw->type == J_OBJ)
                args = raw;
            else if (!raw || (raw->type == J_STR && !raw->n) || raw->type <= J_FALSE)
                args = parsed = parse("{}", 2);
            else if (raw->type == J_STR)
                args = parsed = parse(raw->s, raw->n);
            int t = tool_named(nm.p, nm.n);
            static const struct val none = {.type = J_OBJ};
            if (!args || args->type != J_OBJ) {
                puts_(&result, "error: the arguments are not a JSON object");
                args = &none;
            } else if (t < 0) {
                puts_(&result, "error: no tool named ");
                struct buf q = {0};
                dump_str(&q, nm.p, nm.n);
                q.p[0] = q.p[q.n - 1] = '\'';
                put(&result, q.p, q.n);
                free(q.p);
            } else {
                run_tool(&result, t, args);
            }
            put(&result, "", 0);
            printf("  [tool] ");
            put_name(nm.p);
            putchar('\n');
            for (size_t i = 0; i < args->count; i += 2) {
                struct buf v = {0};
                put(&v, "", 0);
                as_text(&v, args->items[i + 1]);
                if (args->count == 2) {
                    indented(v.p, v.n, "      ");
                } else {
                    printf("    ");
                    put_name(args->items[i]->s);
                    printf(":\n");
                    indented(v.p, v.n, "      ");
                }
                free(v.p);
            }
            printf("  [tool] ->\n");
            indented(result.p, result.n, "      ");
            struct buf tm = {0};
            const struct val *id = get(call, "id");
            puts_(&tm, "{\"role\": \"tool\", \"tool_call_id\": ");
            if (id)
                dump(&tm, id);
            else
                puts_(&tm, "\"call\"");
            puts_(&tm, ", \"content\": ");
            dump_str(&tm, result.p, result.n);
            puts_(&tm, "}");
            append(&tm, 0);
            free(tm.p);
            free(result.p);
            free(nm.p);
            drop(parsed);
        }
        drop(made);
        drop(reply);
    }
    printf("[agent] stopped after %d model requests\n", STEPS);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: chat URL MODEL\n");
        return 2;
    }
    if (model_url(argv[1])) {
        fprintf(stderr, "chat: %s: not http://IP:PORT\n", argv[1]);
        return 2;
    }
    model.name = argv[2];
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct buf m = {0};
    puts_(&m, "{\"role\": \"system\", \"content\": ");
    puts_(&m, SYSTEM);
    puts_(&m, "}");
    append(&m, 0);
    printf("\x1eready\n");
    char *in = NULL;
    size_t cap = 0;
    ssize_t got;
    while ((got = getline(&in, &cap, stdin)) > 0) {
        uint64_t t0 = now_ns();
        model.waited = 0;
        const char *text = in;
        size_t n = (size_t)got;
        strip(&text, &n);
        if (n) {
            m.n = 0;
            puts_(&m, "{\"role\": \"user\", \"content\": ");
            dump_str(&m, text, n);
            puts_(&m, "}");
            append(&m, 1);
            if (answer()) {
                /* The model or its server failed: its words on one line. */
                struct buf why = {0};
                for (const char *p = failure; *p; p++) {
                    int blank = *p == ' ' || *p == '\n' || *p == '\t' || *p == '\r';
                    if (!blank)
                        put(&why, p, 1);
                    else if (why.n && why.p[why.n - 1] != ' ')
                        put(&why, " ", 1);
                }
                while (why.n && why.p[why.n - 1] == ' ')
                    why.p[--why.n] = 0;
                printf("[agent] the model failed: %.300s\n", why.p ? why.p : "");
                free(why.p);
                forget_turn();
            }
        }
        printf("\x1eturn model_ns=%llu agent_ns=%llu\n", (unsigned long long)model.waited,
               (unsigned long long)(now_ns() - t0));
    }
    return 0;
}
