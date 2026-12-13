#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define VOCAB 5000
#define WORDS 8000000

/* A string -> count table: open addressing, linear probing, FNV-1a. */
typedef struct { const char *key; size_t len; int64_t count; } Entry;
typedef struct { Entry *slots; size_t cap, size; } Map;

static uint64_t fnv1a(const char *s, size_t n) {
    uint64_t h = 14695981039346656037ull;
    for (size_t i = 0; i < n; i++) { h ^= (unsigned char)s[i]; h *= 1099511628211ull; }
    return h;
}

static void map_grow(Map *m);

static Entry *map_slot(Map *m, const char *key, size_t len) {
    if ((m->size + 1) * 2 > m->cap) map_grow(m);
    size_t mask = m->cap - 1, i = fnv1a(key, len) & mask;
    for (;;) {
        Entry *e = &m->slots[i];
        if (!e->key) { e->key = key; e->len = len; e->count = 0; m->size++; return e; }
        if (e->len == len && memcmp(e->key, key, len) == 0) return e;
        i = (i + 1) & mask;
    }
}

static void map_grow(Map *m) {
    Entry *old = m->slots;
    size_t oldcap = m->cap;
    m->cap = oldcap ? oldcap * 2 : 16;
    m->slots = calloc(m->cap, sizeof(Entry));
    m->size = 0;
    for (size_t i = 0; i < oldcap; i++)
        if (old[i].key) *map_slot(m, old[i].key, old[i].len) = old[i];
    free(old);
}

static int by_count(const void *a, const void *b) {
    const Entry *x = a, *y = b;
    if (x->count != y->count) return x->count > y->count ? -1 : 1;
    size_t n = x->len < y->len ? x->len : y->len;
    int c = memcmp(x->key, y->key, n);
    if (c) return c;
    return x->len < y->len ? -1 : x->len > y->len;
}

int main(void) {
    char vocab[VOCAB][12];
    size_t vlen[VOCAB];
    for (int i = 0; i < VOCAB; i++) {
        vlen[i] = 2 + next_rand() % 9;
        for (size_t j = 0; j < vlen[i]; j++) vocab[i][j] = (char)('a' + next_rand() % 26);
    }
    size_t cap = (size_t)WORDS * 12, len = 0;
    char *text = malloc(cap);
    for (int w = 0; w < WORDS; w++) {
        int64_t idx = next_rand() % (next_rand() % VOCAB + 1);
        memcpy(text + len, vocab[idx], vlen[idx]);
        len += vlen[idx];
        text[len++] = next_rand() % 12 == 0 ? '\n' : ' ';
    }

    Map m = {0};
    int64_t total = 0;
    size_t i = 0;
    while (i < len) {
        while (i < len && (text[i] == ' ' || text[i] == '\n')) i++;
        size_t start = i;
        while (i < len && text[i] != ' ' && text[i] != '\n') i++;
        if (i > start) { map_slot(&m, text + start, i - start)->count++; total++; }
    }

    Entry *all = malloc(sizeof(Entry) * m.size);
    size_t n = 0;
    for (size_t k = 0; k < m.cap; k++) if (m.slots[k].key) all[n++] = m.slots[k];
    qsort(all, n, sizeof(Entry), by_count);
    printf("%lld words, %zu distinct\n", (long long)total, n);
    for (size_t k = 0; k < 10; k++) printf("%.*s %lld\n", (int)all[k].len, all[k].key, (long long)all[k].count);
    free(all); free(m.slots); free(text);
    return 0;
}
