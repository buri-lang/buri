#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

/* Open addressing, linear probing, backward-shift deletion. */
typedef struct { int64_t key; int64_t val; uint8_t used; } Slot;
typedef struct { Slot *slots; size_t cap, len; } Map;

static size_t slot_of(const Map *m, int64_t key) {
    return (size_t)(((uint64_t)key * 0x9E3779B97F4A7C15ull) >> 32) & (m->cap - 1);
}

static void map_grow(Map *m);

static int64_t *map_entry(Map *m, int64_t key) {
    if ((m->len + 1) * 4 > m->cap * 3) map_grow(m);
    size_t i = slot_of(m, key);
    while (m->slots[i].used) {
        if (m->slots[i].key == key) return &m->slots[i].val;
        i = (i + 1) & (m->cap - 1);
    }
    m->slots[i].used = 1; m->slots[i].key = key; m->slots[i].val = 0; m->len++;
    return &m->slots[i].val;
}

static void map_grow(Map *m) {
    Slot *old = m->slots; size_t oldcap = m->cap;
    m->cap = oldcap ? oldcap * 2 : 16;
    m->slots = calloc(m->cap, sizeof(Slot)); m->len = 0;
    for (size_t i = 0; i < oldcap; i++)
        if (old[i].used) *map_entry(m, old[i].key) = old[i].val;
    free(old);
}

static int64_t *map_get(const Map *m, int64_t key) {
    if (!m->cap) return NULL;
    size_t i = slot_of(m, key);
    while (m->slots[i].used) {
        if (m->slots[i].key == key) return &m->slots[i].val;
        i = (i + 1) & (m->cap - 1);
    }
    return NULL;
}

static int map_remove(Map *m, int64_t key) {
    if (!m->cap) return 0;
    size_t mask = m->cap - 1, i = slot_of(m, key);
    while (m->slots[i].used && m->slots[i].key != key) i = (i + 1) & mask;
    if (!m->slots[i].used) return 0;
    size_t j = i;
    for (;;) {
        j = (j + 1) & mask;
        if (!m->slots[j].used) break;
        size_t k = slot_of(m, m->slots[j].key);
        /* move j back to i unless its home k lies cyclically in (i, j] */
        if ((j > i && (k <= i || k > j)) || (j < i && (k <= i && k > j))) {
            m->slots[i] = m->slots[j];
            i = j;
        }
    }
    m->slots[i].used = 0; m->len--;
    return 1;
}

int main(void) {
    Map m = {0};
    for (int r = 0; r < 4000000; r++) {
        int64_t k = next_rand() % 1000000;
        *map_entry(&m, k) += 1;
    }
    size_t after_insert = m.len;
    int64_t sum = 0, hits = 0;
    for (int r = 0; r < 4000000; r++) {
        int64_t k = next_rand() % 2000000;
        int64_t *v = map_get(&m, k);
        if (v) { sum += *v; hits++; }
    }
    int64_t removed = 0;
    for (int64_t k = 0; k < 1000000; k += 3) removed += map_remove(&m, k);
    int64_t rest = 0;
    for (int64_t k = 0; k < 1000000; k++) {
        int64_t *v = map_get(&m, k);
        if (v) rest += *v * (k % 7);
    }
    printf("%zu %lld %lld %lld %zu %lld\n", after_insert, (long long)hits, (long long)sum,
           (long long)removed, m.len, (long long)rest);
    free(m.slots);
    return 0;
}
