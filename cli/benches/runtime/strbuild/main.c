#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define LINES 2000000

typedef struct { char *data; size_t len, cap; } Buf;
static void put(Buf *b, const char *s, size_t n) {
    if (b->len + n > b->cap) { b->cap = (b->cap + n) * 2; b->data = realloc(b->data, b->cap); }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}

static Buf replace_all(const Buf *s, const char *from, const char *to) {
    Buf out = {0};
    size_t fl = strlen(from), tl = strlen(to), i = 0, last = 0;
    while (i + fl <= s->len) {
        if (memcmp(s->data + i, from, fl) == 0) {
            put(&out, s->data + last, i - last);
            put(&out, to, tl);
            i += fl;
            last = i;
        } else i++;
    }
    put(&out, s->data + last, s->len - last);
    return out;
}

int main(void) {
    Buf s = {0};
    char line[128];
    for (int64_t i = 0; i < LINES; i++) {
        int64_t r = next_rand();
        int n = snprintf(line, sizeof line, "row %lld: key%lld -> %lld (%s)\n", (long long)i, (long long)(r % 1000),
                         (long long)r, r % 2 ? "odd" : "even");
        put(&s, line, (size_t)n);
    }
    Buf t = replace_all(&s, " -> ", " => ");
    Buf u = replace_all(&t, "(even)", "[EVEN]");
    uint64_t h = 14695981039346656037ull;
    int64_t lines = 0;
    for (size_t i = 0; i < u.len; i++) {
        h ^= (unsigned char)u.data[i];
        h *= 1099511628211ull;
        lines += u.data[i] == '\n';
    }
    printf("%zu %zu %zu lines %lld hash %llu\n", s.len, t.len, u.len, (long long)lines, (unsigned long long)h);
    free(s.data); free(t.data); free(u.data);
    return 0;
}
