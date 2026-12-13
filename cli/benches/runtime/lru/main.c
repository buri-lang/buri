#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

/* Hash map int64 -> int64: open addressing, linear probing, backward-shift deletion. */
typedef struct { int64_t key; int64_t val; uint8_t used; } Slot;
typedef struct { Slot *slots; size_t cap, len; } Map;

static size_t slot_of(const Map *m, int64_t key) {
    return (size_t)(((uint64_t)key * 0x9E3779B97F4A7C15ull) >> 32) & (m->cap - 1);
}
static void map_grow(Map *m);
static void map_put(Map *m, int64_t key, int64_t val) {
    if ((m->len + 1) * 4 > m->cap * 3) map_grow(m);
    size_t i = slot_of(m, key);
    while (m->slots[i].used) {
        if (m->slots[i].key == key) { m->slots[i].val = val; return; }
        i = (i + 1) & (m->cap - 1);
    }
    m->slots[i].used = 1; m->slots[i].key = key; m->slots[i].val = val; m->len++;
}
static void map_grow(Map *m) {
    Slot *old = m->slots; size_t oldcap = m->cap;
    m->cap = oldcap ? oldcap * 2 : 16;
    m->slots = calloc(m->cap, sizeof(Slot)); m->len = 0;
    for (size_t i = 0; i < oldcap; i++) if (old[i].used) map_put(m, old[i].key, old[i].val);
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
static void map_remove(Map *m, int64_t key) {
    size_t mask = m->cap - 1, i = slot_of(m, key);
    while (m->slots[i].used && m->slots[i].key != key) i = (i + 1) & mask;
    if (!m->slots[i].used) return;
    size_t j = i;
    for (;;) {
        j = (j + 1) & mask;
        if (!m->slots[j].used) break;
        size_t k = slot_of(m, m->slots[j].key);
        if ((j > i && (k <= i || k > j)) || (j < i && (k <= i && k > j))) { m->slots[i] = m->slots[j]; i = j; }
    }
    m->slots[i].used = 0; m->len--;
}

#define CAP 100000
/* Entries live in fixed arrays; a doubly linked list orders them by recency. */
static int64_t keys[CAP], vals[CAP];
static int32_t prev_[CAP], next_[CAP];
static int32_t head = -1, tail = -1, used = 0;

static void unlink_e(int32_t e) {
    if (prev_[e] >= 0) next_[prev_[e]] = next_[e]; else head = next_[e];
    if (next_[e] >= 0) prev_[next_[e]] = prev_[e]; else tail = prev_[e];
}
static void push_front(int32_t e) {
    prev_[e] = -1; next_[e] = head;
    if (head >= 0) prev_[head] = e; else tail = e;
    head = e;
}

int main(void) {
    Map m = {0};
    int64_t hits = 0, misses = 0, check = 0;
    for (int i = 0; i < 6000000; i++) {
        int64_t key = next_rand() % 200000;
        int64_t *slot = map_get(&m, key);
        if (slot) {
            int32_t e = (int32_t)*slot;
            hits++;
            check = (check + vals[e]) % 1000000007;
            vals[e] += 1;
            unlink_e(e); push_front(e);
        } else {
            misses++;
            int32_t e;
            if (used < CAP) e = used++;
            else { e = tail; unlink_e(e); map_remove(&m, keys[e]); }
            keys[e] = key; vals[e] = key % 1000;
            push_front(e);
            map_put(&m, key, e);
        }
    }
    int64_t order = 0;
    int n = 0;
    for (int32_t e = head; e >= 0 && n < 1000; e = next_[e], n++) order = (order * 31 + keys[e]) % 1000000007;
    printf("%lld %lld %lld %lld\n", (long long)hits, (long long)misses, (long long)check, (long long)order);
    free(m.slots);
    return 0;
}
