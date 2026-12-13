#include <stdio.h>
#include <stdlib.h>

#define W 1024
#define H 1024

int main(void) {
    unsigned char *cur = malloc(W * H), *next = malloc(W * H);
    long seed = 42;
    for (int i = 0; i < W * H; i++) {
        seed = seed * 48271 % 2147483647;
        cur[i] = seed % 10 < 3;
    }
    for (int gen = 0; gen < 300; gen++) {
        for (int y = 0; y < H; y++) {
            int ym = (y + H - 1) % H, yp = (y + 1) % H;
            for (int x = 0; x < W; x++) {
                int xm = (x + W - 1) % W, xp = (x + 1) % W;
                int n = cur[ym * W + xm] + cur[ym * W + x] + cur[ym * W + xp] + cur[y * W + xm] +
                        cur[y * W + xp] + cur[yp * W + xm] + cur[yp * W + x] + cur[yp * W + xp];
                next[y * W + x] = n == 3 || (n == 2 && cur[y * W + x]);
            }
        }
        unsigned char *t = cur;
        cur = next;
        next = t;
    }
    long alive = 0, hash = 0;
    for (int i = 0; i < W * H; i++) {
        alive += cur[i];
        hash = (hash * 31 + cur[i]) % 1000000007;
    }
    printf("%ld alive, hash %ld\n", alive, hash);
    free(cur);
    free(next);
    return 0;
}
