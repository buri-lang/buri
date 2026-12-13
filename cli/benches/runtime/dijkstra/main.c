#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define V 1000000
#define DEG 5
#define SHIFT 21 /* heap entries pack (dist << SHIFT) | node */

typedef struct { int64_t *a; size_t len, cap; } Heap;
static void push(Heap *h, int64_t v) {
    if (h->len == h->cap) { h->cap = h->cap ? h->cap * 2 : 16; h->a = realloc(h->a, h->cap * sizeof(int64_t)); }
    size_t i = h->len++;
    while (i > 0) { size_t p = (i - 1) / 2; if (h->a[p] <= v) break; h->a[i] = h->a[p]; i = p; }
    h->a[i] = v;
}
static int64_t pop(Heap *h) {
    int64_t top = h->a[0], v = h->a[--h->len];
    size_t i = 0, n = h->len;
    for (;;) {
        size_t c = 2 * i + 1;
        if (c >= n) break;
        if (c + 1 < n && h->a[c + 1] < h->a[c]) c++;
        if (v <= h->a[c]) break;
        h->a[i] = h->a[c]; i = c;
    }
    if (n) h->a[i] = v;
    return top;
}

int main(void) {
    int32_t *to = malloc(sizeof(int32_t) * V * DEG);
    int32_t *w = malloc(sizeof(int32_t) * V * DEG);
    for (int64_t e = 0; e < (int64_t)V * DEG; e++) {
        to[e] = (int32_t)(next_rand() % V);
        w[e] = (int32_t)(1 + next_rand() % 1000);
    }
    int64_t *dist = malloc(sizeof(int64_t) * V);
    Heap h = {0};
    int64_t check = 0;
    for (int src = 0; src < 3; src++) {
        for (int i = 0; i < V; i++) dist[i] = INT64_MAX;
        int64_t s = src * 333333;
        dist[s] = 0;
        push(&h, s);
        while (h.len) {
            int64_t top = pop(&h);
            int64_t d = top >> SHIFT, u = top & ((1 << SHIFT) - 1);
            if (d > dist[u]) continue;
            for (int64_t e = u * DEG; e < (u + 1) * DEG; e++) {
                int64_t nd = d + w[e];
                if (nd < dist[to[e]]) { dist[to[e]] = nd; push(&h, (nd << SHIFT) | to[e]); }
            }
        }
        int64_t reached = 0, total = 0, far = 0;
        for (int i = 0; i < V; i++) if (dist[i] != INT64_MAX) { reached++; total += dist[i]; if (dist[i] > far) far = dist[i]; }
        printf("%lld %lld %lld\n", (long long)reached, (long long)total, (long long)far);
        check = (check * 31 + total) % 1000000007;
    }
    printf("%lld\n", (long long)check);
    free(to); free(w); free(dist); free(h.a);
    return 0;
}
