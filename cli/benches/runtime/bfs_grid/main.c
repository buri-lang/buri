#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define W 2000
#define H 2000

int main(void) {
    uint8_t *wall = malloc(W * H);
    for (int i = 0; i < W * H; i++) wall[i] = next_rand() % 100 < 30;
    int32_t *dist = malloc(sizeof(int32_t) * W * H);
    int32_t *queue = malloc(sizeof(int32_t) * W * H);
    static const int dx[4] = {1, -1, 0, 0}, dy[4] = {0, 0, 1, -1};
    int64_t check = 0;
    for (int round = 0; round < 12; round++) {
        int start = (int)(next_rand() % (W * H));
        wall[start] = 0;
        for (int i = 0; i < W * H; i++) dist[i] = -1;
        size_t head = 0, tail = 0;
        dist[start] = 0;
        queue[tail++] = start;
        int64_t reached = 0, total = 0, far = 0;
        while (head < tail) {
            int at = queue[head++];
            int x = at % W, y = at / W, d = dist[at];
            reached++; total += d; if (d > far) far = d;
            for (int k = 0; k < 4; k++) {
                int nx = x + dx[k], ny = y + dy[k];
                if (nx < 0 || nx >= W || ny < 0 || ny >= H) continue;
                int n = ny * W + nx;
                if (wall[n] || dist[n] >= 0) continue;
                dist[n] = d + 1;
                queue[tail++] = n;
            }
        }
        check = (check * 31 + reached * 7 + total + far) % 1000000007;
        if (round == 0) printf("%lld %lld %lld\n", (long long)reached, (long long)total, (long long)far);
    }
    printf("%lld\n", (long long)check);
    free(wall); free(dist); free(queue);
    return 0;
}
