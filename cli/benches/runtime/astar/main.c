// astar from Roc's benchmarks: Roc's A* (an open set sorted by cost with
// Roc's quicksort on every step, a cost dict, a came-from dict, and a
// reconstructed path for every cost update). Roc runs it on a 4-node graph;
// this runs it on a generated grid with walls so it is long enough to time.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define N 200

// Hash map from int64 keys to an int64 or a double (libc has no map).
typedef struct { int64_t key; int64_t i; double f; int used; } Slot;
typedef struct { Slot *slots; size_t cap, len; } Map;

static size_t slot_of(const Map *m, int64_t key) {
    size_t mask = m->cap - 1, h = (size_t)((uint64_t)key * 0x9E3779B97F4A7C15ull >> 32) & mask;
    while (m->slots[h].used && m->slots[h].key != key) h = (h + 1) & mask;
    return h;
}

static Slot *map_get(const Map *m, int64_t key) {
    if (!m->cap) return NULL;
    Slot *s = &m->slots[slot_of(m, key)];
    return s->used ? s : NULL;
}

static Slot *map_put(Map *m, int64_t key) {
    if ((m->len + 1) * 2 > m->cap) {
        Map bigger = {calloc(m->cap ? m->cap * 2 : 16, sizeof(Slot)), m->cap ? m->cap * 2 : 16, 0};
        for (size_t i = 0; i < m->cap; i++)
            if (m->slots[i].used) { bigger.slots[slot_of(&bigger, m->slots[i].key)] = m->slots[i]; bigger.len++; }
        free(m->slots);
        *m = bigger;
    }
    Slot *s = &m->slots[slot_of(m, key)];
    if (!s->used) { s->used = 1; s->key = key; m->len++; }
    return s;
}

// The open set keeps insertion order; removal swaps the last element in.
typedef struct { int64_t *items; size_t len, cap; } List;
static void list_push(List *l, int64_t x) {
    if (l->len == l->cap) { l->cap = l->cap ? l->cap * 2 : 16; l->items = realloc(l->items, l->cap * sizeof(int64_t)); }
    l->items[l->len++] = x;
}
static int list_index(const List *l, int64_t x) {
    for (size_t i = 0; i < l->len; i++) if (l->items[i] == x) return (int)i;
    return -1;
}

typedef struct { double cost; int64_t position; } Candidate;

// Roc's Quicksort.sort_by(.cost): Lomuto partition, LT and EQ go left.
static size_t partition(Candidate *a, size_t low, size_t high) {
    double pivot = a[high].cost;
    size_t i = low;
    for (size_t j = low; j < high; j++)
        if (a[j].cost <= pivot) { Candidate t = a[i]; a[i] = a[j]; a[j] = t; i++; }
    Candidate t = a[i]; a[i] = a[high]; a[high] = t;
    return i;
}
static void quicksort(Candidate *a, size_t low, size_t high) {
    if (low < high) {
        size_t p = partition(a, low, high);
        quicksort(a, low, p > 0 ? p - 1 : 0);
        quicksort(a, p + 1, high);
    }
}

static unsigned char wall[N * N];

static double heuristic(int64_t p, int64_t goal) {
    return (double)(llabs(p % N - goal % N) + llabs(p / N - goal / N));
}

static int neighbours(int64_t p, int64_t out[4]) {
    int64_t x = p % N, y = p / N;
    int n = 0;
    if (y > 0 && !wall[p - N]) out[n++] = p - N;
    if (y < N - 1 && !wall[p + N]) out[n++] = p + N;
    if (x > 0 && !wall[p - 1]) out[n++] = p - 1;
    if (x < N - 1 && !wall[p + 1]) out[n++] = p + 1;
    return n;
}

static int64_t path_length(const Map *came_from, int64_t goal) {
    int64_t len = 0;
    for (Slot *s = map_get(came_from, goal); s; s = map_get(came_from, s->i)) len++;
    return len;
}

int main(void) {
    int64_t seed = 42;
    for (int i = 0; i < N * N; i++) { seed = seed * 48271 % 2147483647; wall[i] = seed % 100 < 25; }
    int64_t start = 0, goal = N * N - 1;
    wall[start] = wall[start + 1] = wall[start + N] = 0;
    wall[goal] = wall[goal - 1] = wall[goal - N] = 0;

    Map costs = {0}, came_from = {0}, evaluated = {0};
    List open = {0};
    Candidate *candidates = NULL;
    size_t candidates_cap = 0;
    list_push(&open, start);
    map_put(&costs, start)->f = 0;
    int64_t steps = 0, found = -1;
    while (open.len > 0) {
        // cheapest_open
        if (open.len > candidates_cap) { candidates_cap = open.len * 2; candidates = realloc(candidates, candidates_cap * sizeof(Candidate)); }
        size_t nc = 0;
        for (size_t i = 0; i < open.len; i++) {
            Slot *c = map_get(&costs, open.items[i]);
            if (c) { candidates[nc].cost = c->f + heuristic(open.items[i], goal); candidates[nc].position = open.items[i]; nc++; }
        }
        if (nc == 0) break;
        quicksort(candidates, 0, nc - 1);
        int64_t current = candidates[0].position;
        steps++;
        if (current == goal) { found = path_length(&came_from, goal); break; }
        int at = list_index(&open, current);
        open.items[at] = open.items[--open.len];
        map_put(&evaluated, current);
        int64_t next[4];
        int nn = neighbours(current, next);
        for (int i = 0; i < nn; i++) {
            int64_t nb = next[i];
            if (map_get(&evaluated, nb)) continue;
            if (list_index(&open, nb) < 0) list_push(&open, nb);
            // update_cost: the distance is the length of the path through current.
            Slot *prev_from = map_get(&came_from, nb);
            int64_t old_from = prev_from ? prev_from->i : -1;
            map_put(&came_from, nb)->i = current;
            double distance = (double)path_length(&came_from, nb);
            Slot *prev = map_get(&costs, nb);
            if (prev && !(distance < prev->f)) {
                if (old_from >= 0) map_get(&came_from, nb)->i = old_from;
            } else {
                map_put(&costs, nb)->f = distance;
            }
        }
    }
    printf("steps: %lld\npath length: %lld\n", (long long)steps, (long long)found);
    return 0;
}
