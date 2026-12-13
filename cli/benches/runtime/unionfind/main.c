#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define N 4000000
static int32_t parent[N], size_[N];

static int32_t find(int32_t x) {
    while (parent[x] != x) {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    return x;
}

static int unite(int32_t a, int32_t b) {
    a = find(a); b = find(b);
    if (a == b) return 0;
    if (size_[a] < size_[b]) { int32_t t = a; a = b; b = t; }
    parent[b] = a;
    size_[a] += size_[b];
    return 1;
}

int main(void) {
    for (int32_t i = 0; i < N; i++) { parent[i] = i; size_[i] = 1; }
    int64_t components = N, same = 0, check = 0;
    for (int round = 0; round < 4; round++) {
        for (int i = 0; i < 1000000; i++) {
            int32_t a = (int32_t)(next_rand() % N), b = (int32_t)(next_rand() % N);
            components -= unite(a, b);
        }
        for (int i = 0; i < 2000000; i++) {
            int32_t a = (int32_t)(next_rand() % N), b = (int32_t)(next_rand() % N);
            if (find(a) == find(b)) same++;
        }
        check = (check * 31 + components) % 1000000007;
    }
    int64_t largest = 0;
    for (int32_t i = 0; i < N; i++) if (parent[i] == i && size_[i] > largest) largest = size_[i];
    printf("%lld %lld %lld %lld\n", (long long)components, (long long)same, (long long)largest, (long long)check);
    return 0;
}
