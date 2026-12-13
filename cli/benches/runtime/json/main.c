#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define OBJECTS 200000
#define ROUNDS 5

typedef struct { char *data; size_t len, cap; } Buf;
static void put(Buf *b, const char *s, size_t n) {
    if (b->len + n > b->cap) { b->cap = (b->cap + n) * 2; b->data = realloc(b->data, b->cap); }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}
static void puts_(Buf *b, const char *s) { put(b, s, strlen(s)); }
static void putc_(Buf *b, char c) { put(b, &c, 1); }
static void put_int(Buf *b, int64_t v) { char t[24]; put(b, t, (size_t)snprintf(t, sizeof t, "%lld", (long long)v)); }

/* ---- generator ---- */
static void gen_string(Buf *b) {
    putc_(b, '"');
    int64_t n = 2 + next_rand() % 10;
    for (int64_t i = 0; i < n; i++) {
        int64_t r = next_rand() % 40;
        if (r == 0) puts_(b, "\\\"");
        else if (r == 1) puts_(b, "\\\\");
        else if (r == 2) puts_(b, "\\n");
        else if (r == 3) puts_(b, "\\t");
        else if (r < 8) putc_(b, ' ');
        else putc_(b, (char)('a' + next_rand() % 26));
    }
    putc_(b, '"');
}
static void gen_object(Buf *b, int64_t id) {
    puts_(b, "{\"id\":"); put_int(b, id);
    puts_(b, ",\"name\":"); gen_string(b);
    puts_(b, ",\"tags\":[");
    int64_t k = next_rand() % 4;
    for (int64_t i = 0; i < k; i++) { if (i) putc_(b, ','); gen_string(b); }
    puts_(b, "],\"score\":"); put_int(b, next_rand() % 2000001 - 1000000);
    puts_(b, next_rand() % 2 ? ",\"active\":true" : ",\"active\":false");
    puts_(b, ",\"meta\":");
    if (next_rand() % 3 == 0) puts_(b, "null");
    else {
        puts_(b, "{\"x\":"); put_int(b, next_rand() % 1000);
        puts_(b, ",\"y\":[");
        int64_t m = 1 + next_rand() % 5;
        for (int64_t i = 0; i < m; i++) { if (i) putc_(b, ','); put_int(b, next_rand() % 100000 - 50000); }
        puts_(b, "]}");
    }
    putc_(b, '}');
}

/* ---- tree ---- */
enum { J_NULL, J_BOOL, J_INT, J_STR, J_ARR, J_OBJ };
typedef struct Value Value;
typedef struct Member Member;
struct Value {
    int kind;
    int64_t i;
    char *s; size_t slen;
    Value *items; Member *members; size_t n;
};
struct Member { char *key; size_t klen; Value value; };

typedef struct { const char *p; } Parser;
typedef struct { int64_t values, ints, string_bytes; } Stats;

static void skip_ws(Parser *ps) { while (*ps->p == ' ' || *ps->p == '\n' || *ps->p == '\t' || *ps->p == '\r') ps->p++; }

static char *parse_string(Parser *ps, size_t *len) {
    ps->p++;
    Buf b = {0};
    for (;;) {
        char c = *ps->p++;
        if (c == '"') break;
        if (c == '\\') {
            char e = *ps->p++;
            c = e == 'n' ? '\n' : e == 't' ? '\t' : e;
        }
        putc_(&b, c);
    }
    *len = b.len;
    return b.data;
}

static void parse_value(Parser *ps, Value *v) {
    skip_ws(ps);
    memset(v, 0, sizeof *v);
    char c = *ps->p;
    if (c == '{') {
        v->kind = J_OBJ;
        ps->p++;
        size_t cap = 0;
        skip_ws(ps);
        if (*ps->p == '}') { ps->p++; return; }
        for (;;) {
            if (v->n == cap) { cap = cap ? cap * 2 : 4; v->members = realloc(v->members, cap * sizeof(Member)); }
            Member *m = &v->members[v->n++];
            skip_ws(ps);
            m->key = parse_string(ps, &m->klen);
            skip_ws(ps);
            ps->p++; /* : */
            parse_value(ps, &m->value);
            skip_ws(ps);
            if (*ps->p++ == '}') return;
        }
    } else if (c == '[') {
        v->kind = J_ARR;
        ps->p++;
        size_t cap = 0;
        skip_ws(ps);
        if (*ps->p == ']') { ps->p++; return; }
        for (;;) {
            if (v->n == cap) { cap = cap ? cap * 2 : 4; v->items = realloc(v->items, cap * sizeof(Value)); }
            parse_value(ps, &v->items[v->n++]);
            skip_ws(ps);
            if (*ps->p++ == ']') return;
        }
    } else if (c == '"') {
        v->kind = J_STR;
        v->s = parse_string(ps, &v->slen);
    } else if (c == 't') { v->kind = J_BOOL; v->i = 1; ps->p += 4; }
    else if (c == 'f') { v->kind = J_BOOL; v->i = 0; ps->p += 5; }
    else if (c == 'n') { v->kind = J_NULL; ps->p += 4; }
    else {
        v->kind = J_INT;
        int neg = c == '-';
        if (neg) ps->p++;
        int64_t x = 0;
        while (*ps->p >= '0' && *ps->p <= '9') x = x * 10 + (*ps->p++ - '0');
        v->i = neg ? -x : x;
    }
}

static void write_string(Buf *b, const char *s, size_t n) {
    putc_(b, '"');
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (c == '"') puts_(b, "\\\"");
        else if (c == '\\') puts_(b, "\\\\");
        else if (c == '\n') puts_(b, "\\n");
        else if (c == '\t') puts_(b, "\\t");
        else putc_(b, c);
    }
    putc_(b, '"');
}

static void serialize(Buf *b, const Value *v, Stats *st) {
    st->values++;
    switch (v->kind) {
    case J_NULL: puts_(b, "null"); break;
    case J_BOOL: puts_(b, v->i ? "true" : "false"); break;
    case J_INT: st->ints += v->i; put_int(b, v->i); break;
    case J_STR: st->string_bytes += (int64_t)v->slen; write_string(b, v->s, v->slen); break;
    case J_ARR:
        putc_(b, '[');
        for (size_t i = 0; i < v->n; i++) { if (i) putc_(b, ','); serialize(b, &v->items[i], st); }
        putc_(b, ']');
        break;
    case J_OBJ:
        putc_(b, '{');
        for (size_t i = 0; i < v->n; i++) {
            if (i) putc_(b, ',');
            st->string_bytes += (int64_t)v->members[i].klen;
            write_string(b, v->members[i].key, v->members[i].klen);
            putc_(b, ':');
            serialize(b, &v->members[i].value, st);
        }
        putc_(b, '}');
        break;
    }
}

static void free_value(Value *v) {
    free(v->s);
    for (size_t i = 0; v->kind == J_ARR && i < v->n; i++) free_value(&v->items[i]);
    for (size_t i = 0; v->kind == J_OBJ && i < v->n; i++) { free(v->members[i].key); free_value(&v->members[i].value); }
    free(v->items);
    free(v->members);
}

int main(void) {
    Buf doc = {0};
    putc_(&doc, '[');
    for (int64_t i = 0; i < OBJECTS; i++) { if (i) putc_(&doc, ','); gen_object(&doc, i); }
    putc_(&doc, ']');
    putc_(&doc, '\0');
    doc.len--;

    Stats st = {0};
    int ok = 1;
    size_t outlen = 0;
    for (int r = 0; r < ROUNDS; r++) {
        Parser ps = {doc.data};
        Value root;
        parse_value(&ps, &root);
        Buf out = {0};
        serialize(&out, &root, &st);
        ok = ok && out.len == doc.len && memcmp(out.data, doc.data, doc.len) == 0;
        outlen = out.len;
        free(out.data);
        free_value(&root);
    }
    printf("bytes %zu values %lld ints %lld string_bytes %lld roundtrip %s\n", outlen, (long long)st.values,
           (long long)st.ints, (long long)st.string_bytes, ok ? "ok" : "MISMATCH");
    free(doc.data);
    return 0;
}
