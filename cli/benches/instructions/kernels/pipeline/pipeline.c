#include <stdio.h>

int main(void) {
    long acc = 0;
    for (long k = 500; k > 0; k--) {
        long s = 0;
        for (long x = 0; x < 20000; x++) {
            long y = x * 3 + k;
            if (y % 2 == 0) s += y / 2 + 1;
        }
        acc = (acc + s) % 1000000007;
    }
    printf("%ld\n", acc);
    return 0;
}
