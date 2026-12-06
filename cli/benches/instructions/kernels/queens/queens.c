#include <stdio.h>
#include <stdlib.h>

static long solve(long *placed, long row, long n) {
    if (row == n) return 1;
    long found = 0;
    for (long col = 0; col < n; col++) {
        int ok = 1;
        for (long i = 0; i < row; i++) {
            long c = placed[i], d = row - i;
            if (c == col || c - col == d || col - c == d) { ok = 0; break; }
        }
        if (ok) { placed[row] = col; found += solve(placed, row + 1, n); }
    }
    return found;
}

int main(void) {
    long n = 12;
    long *placed = malloc(sizeof(long) * n);
    printf("%ld\n", solve(placed, 0, n));
    free(placed);
    return 0;
}
