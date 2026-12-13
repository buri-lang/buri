#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

/* Bottom-up merge sort, ping-ponging between the array and one buffer. */
static void merge_sort(int64_t *a, int64_t *tmp, size_t n) {
    int64_t *src = a, *dst = tmp;
    for (size_t width = 1; width < n; width *= 2) {
        for (size_t lo = 0; lo < n; lo += 2 * width) {
            size_t mid = lo + width < n ? lo + width : n;
            size_t hi = lo + 2 * width < n ? lo + 2 * width : n;
            size_t i = lo, j = mid, k = lo;
            while (i < mid && j < hi) dst[k++] = src[j] < src[i] ? src[j++] : src[i++];
            while (i < mid) dst[k++] = src[i++];
            while (j < hi) dst[k++] = src[j++];
        }
        int64_t *t = src; src = dst; dst = t;
    }
    if (src != a) memcpy(a, src, n * sizeof(int64_t));
}

int main(void) {
    size_t n = 3000000;
    int64_t *a = malloc(n * sizeof(int64_t)), *tmp = malloc(n * sizeof(int64_t));
    int64_t check = 0;
    for (int round = 0; round < 3; round++) {
        for (size_t i = 0; i < n; i++) a[i] = next_rand() % 1000000000;
        merge_sort(a, tmp, n);
        int64_t sorted = 1;
        for (size_t i = 1; i < n; i++) if (a[i - 1] > a[i]) sorted = 0;
        for (size_t i = 0; i < n; i += 1000) check = (check * 31 + a[i]) % 1000000007;
        check = (check + sorted) % 1000000007;
    }
    printf("%lld %lld %lld\n", (long long)a[0], (long long)a[n / 2], (long long)check);
    free(a); free(tmp);
    return 0;
}
