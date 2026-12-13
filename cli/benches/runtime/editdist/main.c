#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

static size_t random_dna(char *s) {
    size_t len = 5000 + (size_t)(next_rand() % 2000);
    for (size_t i = 0; i < len; i++) s[i] = "acgt"[next_rand() % 4];
    return len;
}

/* Levenshtein distance with two rolling rows. */
static int32_t distance(const char *a, size_t n, const char *b, size_t m, int32_t *prev, int32_t *cur) {
    for (size_t j = 0; j <= m; j++) prev[j] = (int32_t)j;
    for (size_t i = 1; i <= n; i++) {
        cur[0] = (int32_t)i;
        for (size_t j = 1; j <= m; j++) {
            int32_t best = prev[j - 1] + (a[i - 1] != b[j - 1]);
            if (prev[j] + 1 < best) best = prev[j] + 1;
            if (cur[j - 1] + 1 < best) best = cur[j - 1] + 1;
            cur[j] = best;
        }
        int32_t *t = prev; prev = cur; cur = t;
    }
    return prev[m];
}

int main(void) {
    char *a = malloc(7000), *b = malloc(7000);
    int32_t *prev = malloc(sizeof(int32_t) * 7001), *cur = malloc(sizeof(int32_t) * 7001);
    int64_t total = 0;
    for (int round = 0; round < 10; round++) {
        size_t n = random_dna(a), m = random_dna(b);
        int32_t d = distance(a, n, b, m, prev, cur);
        total += d;
        if (round < 3) printf("%zu %zu %d\n", n, m, d);
    }
    printf("%lld\n", (long long)total);
    free(a); free(b); free(prev); free(cur);
    return 0;
}
