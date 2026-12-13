#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

/* Binary min-heap. */
typedef struct { int64_t *a; size_t len, cap; } Heap;

static void push(Heap *h, int64_t v) {
    if (h->len == h->cap) { h->cap = h->cap ? h->cap * 2 : 16; h->a = realloc(h->a, h->cap * sizeof(int64_t)); }
    size_t i = h->len++;
    while (i > 0) {
        size_t p = (i - 1) / 2;
        if (h->a[p] <= v) break;
        h->a[i] = h->a[p];
        i = p;
    }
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
        h->a[i] = h->a[c];
        i = c;
    }
    if (n) h->a[i] = v;
    return top;
}

int main(void) {
    Heap h = {0};
    for (int i = 0; i < 1000000; i++) push(&h, next_rand() % 1000000000);
    int64_t check = 0;
    for (int i = 0; i < 6000000; i++) {
        int64_t p = pop(&h);
        check = (check * 31 + p) % 1000000007;
        push(&h, p + next_rand() % 100000);
        if (i % 3 == 0) push(&h, p + next_rand() % 1000000);
        else if (i % 3 == 1) check = (check + pop(&h)) % 1000000007;
    }
    int64_t last = 0;
    while (h.len) last = pop(&h);
    printf("%lld %lld\n", (long long)check, (long long)last);
    free(h.a);
    return 0;
}
