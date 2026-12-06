#include <stdio.h>
#include <stdlib.h>

int main(void) {
    long n = 260;
    long *a = malloc(sizeof(long) * n * n), *b = malloc(sizeof(long) * n * n);
    for (long x = 0; x < n * n; x++) { a[x] = x % 97; b[x] = x * 7 % 89; }
    long acc = 0;
    for (long i = 0; i < n; i++)
        for (long j = 0; j < n; j++) {
            long c = 0;
            for (long k = 0; k < n; k++) c += a[i * n + k] * b[k * n + j];
            acc = (acc + c) % 1000000007;
        }
    printf("%ld\n", acc);
    free(a);
    free(b);
    return 0;
}
