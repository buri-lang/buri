#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

static int cmp_int(const void *a, const void *b) {
    int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
    return (x > y) - (x < y);
}

static int cmp_str(const void *a, const void *b) {
    return strcmp(*(char *const *)a, *(char *const *)b);
}

int main(void) {
    size_t n = 4000000;
    int64_t *a = malloc(n * sizeof(int64_t));
    for (size_t i = 0; i < n; i++) a[i] = next_rand() % 1000000000;
    qsort(a, n, sizeof(int64_t), cmp_int);
    int64_t check = 0;
    for (size_t i = 0; i < n; i += 997) check = (check * 31 + a[i]) % 1000000007;

    size_t m = 1000000;
    char **s = malloc(m * sizeof(char *));
    for (size_t i = 0; i < m; i++) {
        int len = 6 + (int)(next_rand() % 10);
        s[i] = malloc(len + 1);
        for (int j = 0; j < len; j++) s[i][j] = (char)('a' + next_rand() % 26);
        s[i][len] = 0;
    }
    qsort(s, m, sizeof(char *), cmp_str);
    for (size_t i = 0; i < m; i += 997) check = (check * 31 + (unsigned char)s[i][0] * 7 + strlen(s[i])) % 1000000007;
    printf("%lld %lld %s %s %lld\n", (long long)a[0], (long long)a[n - 1], s[0], s[m / 2], (long long)check);
    for (size_t i = 0; i < m; i++) free(s[i]);
    free(s); free(a);
    return 0;
}
