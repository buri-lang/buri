#include <stdio.h>
#include <stdlib.h>

/* Rabinowitz-Wagon spigot: n digits of pi with plain int64 arithmetic. */
int main(void) {
    long n = 10000;
    long len = n * 10 / 3 + 1;
    long *a = malloc(len * sizeof(long));
    char *digits = malloc(n + 16);
    long count = 0, nines = 0, predigit = 0;
    for (long i = 0; i < len; i++) a[i] = 2;
    for (long j = 1; j <= n; j++) {
        long q = 0;
        for (long i = len; i > 0; i--) {
            long x = 10 * a[i - 1] + q * i;
            a[i - 1] = x % (2 * i - 1);
            q = x / (2 * i - 1);
        }
        a[0] = q % 10;
        q /= 10;
        if (q == 9) {
            nines++;
        } else if (q == 10) {
            digits[count++] = (char)('0' + predigit + 1);
            for (long k = 0; k < nines; k++) digits[count++] = '0';
            predigit = 0;
            nines = 0;
        } else {
            if (j > 1) digits[count++] = (char)('0' + predigit);
            predigit = q;
            for (long k = 0; k < nines; k++) digits[count++] = '9';
            nines = 0;
        }
    }
    digits[count++] = (char)('0' + predigit);
    for (long i = 0; i < count; i += 10) {
        long m = count - i < 10 ? count - i : 10;
        printf("%.*s%*s\t:%ld\n", (int)m, digits + i, (int)(10 - m), "", i + m);
    }
    free(a);
    free(digits);
    return 0;
}
