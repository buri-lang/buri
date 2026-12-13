#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define IM 139968
#define IA 3877
#define IC 29573

static long last = 42;
static double rnd(double max) {
    last = (last * IA + IC) % IM;
    return max * last / IM;
}

/* Generates the fasta ">THREE" sequence for n, uppercased: the RNG first
   advances past the 3n draws of the ">TWO" section. */
static char *generate(long n, long *len) {
    static const char sym[4] = {'A', 'C', 'G', 'T'};
    static const double p[4] = {0.3029549426680, 0.1979883004921, 0.1975473066391, 0.3015094502008};
    double cp[4], cum = 0;
    for (int i = 0; i < 4; i++) { cum += p[i]; cp[i] = cum; }
    for (long i = 0; i < 3 * n; i++) rnd(1.0);
    *len = 5 * n;
    char *s = malloc(*len);
    for (long i = 0; i < *len; i++) {
        double r = rnd(1.0);
        int j = 0;
        while (j < 3 && r >= cp[j]) j++;
        s[i] = sym[j];
    }
    return s;
}

/* A minimal open-addressing hash map from k-mer code to count. */
typedef struct { uint64_t key; uint32_t count; uint32_t used; } Slot;
typedef struct { Slot *slots; size_t cap, len; } Map;

static size_t slot_of(const Map *m, uint64_t key) {
    size_t i = (size_t)((key * 0x9E3779B97F4A7C15ULL) >> 32) & (m->cap - 1);
    while (m->slots[i].used && m->slots[i].key != key) i = (i + 1) & (m->cap - 1);
    return i;
}

static void map_grow(Map *m) {
    Slot *old = m->slots;
    size_t oldcap = m->cap;
    m->cap = oldcap ? oldcap * 2 : 16;
    m->slots = calloc(m->cap, sizeof(Slot));
    for (size_t i = 0; i < oldcap; i++)
        if (old[i].used) m->slots[slot_of(m, old[i].key)] = old[i];
    free(old);
}

static void map_increment(Map *m, uint64_t key) {
    if ((m->len + 1) * 2 > m->cap) map_grow(m);
    size_t i = slot_of(m, key);
    if (!m->slots[i].used) { m->slots[i] = (Slot){key, 0, 1}; m->len++; }
    m->slots[i].count++;
}

static uint32_t map_get(const Map *m, uint64_t key) {
    size_t i = slot_of(m, key);
    return m->slots[i].used ? m->slots[i].count : 0;
}

static int code(char c) { return c == 'A' ? 0 : c == 'C' ? 1 : c == 'G' ? 2 : 3; }

static Map count(const char *s, long len, int k) {
    Map m = {0};
    uint64_t mask = k == 32 ? ~0ULL : (1ULL << (2 * k)) - 1, key = 0;
    for (long i = 0; i < len; i++) {
        key = ((key << 2) | (uint64_t)code(s[i])) & mask;
        if (i >= k - 1) map_increment(&m, key);
    }
    return m;
}

static int by_count(const void *a, const void *b) {
    const Slot *x = a, *y = b;
    if (x->count != y->count) return x->count > y->count ? -1 : 1;
    return x->key < y->key ? -1 : x->key > y->key;
}

static void frequencies(const char *s, long len, int k) {
    Map m = count(s, len, k);
    Slot *items = malloc(m.len * sizeof(Slot));
    size_t n = 0;
    for (size_t i = 0; i < m.cap; i++) if (m.slots[i].used) items[n++] = m.slots[i];
    qsort(items, n, sizeof(Slot), by_count);
    long total = len - k + 1;
    for (size_t i = 0; i < n; i++) {
        char name[33];
        for (int j = 0; j < k; j++) name[j] = "ACGT"[(items[i].key >> (2 * (k - 1 - j))) & 3];
        name[k] = 0;
        printf("%s %.3f\n", name, 100.0 * items[i].count / total);
    }
    printf("\n");
    free(items);
    free(m.slots);
}

static void specific(const char *s, long len, const char *pattern) {
    int k = (int)strlen(pattern);
    Map m = count(s, len, k);
    uint64_t key = 0;
    for (int i = 0; i < k; i++) key = (key << 2) | (uint64_t)code(pattern[i]);
    printf("%u\t%s\n", map_get(&m, key), pattern);
    free(m.slots);
}

int main(void) {
    long len;
    char *s = generate(2500000, &len);
    frequencies(s, len, 1);
    frequencies(s, len, 2);
    const char *patterns[] = {"GGT", "GGTA", "GGTATT", "GGTATTTTAATT", "GGTATTTTAATTTATAGT"};
    for (int i = 0; i < 5; i++) specific(s, len, patterns[i]);
    free(s);
    return 0;
}
