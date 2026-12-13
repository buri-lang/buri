#include <stdio.h>
#include <stdlib.h>

int main(void) {
    int n = 4000;
    int row_bytes = (n + 7) / 8;
    unsigned char *bits = calloc((size_t)row_bytes * n, 1);
    for (int y = 0; y < n; y++) {
        double ci = 2.0 * y / n - 1.0;
        for (int x = 0; x < n; x++) {
            double cr = 2.0 * x / n - 1.5;
            double zr = 0, zi = 0, tr = 0, ti = 0;
            int i = 0;
            for (; i < 50 && tr + ti <= 4.0; i++) {
                zi = 2.0 * zr * zi + ci;
                zr = tr - ti + cr;
                tr = zr * zr;
                ti = zi * zi;
            }
            if (tr + ti <= 4.0) bits[y * row_bytes + x / 8] |= (unsigned char)(0x80 >> (x % 8));
        }
    }
    long hash = 0, ones = 0;
    for (long i = 0; i < (long)row_bytes * n; i++) {
        hash = (hash * 31 + bits[i]) % 1000000007;
        ones += __builtin_popcount(bits[i]);
    }
    printf("P4 %d %d\n%ld %ld\n", n, n, ones, hash);
    free(bits);
    return 0;
}
