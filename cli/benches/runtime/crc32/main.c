#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

static uint32_t table[256];

static void make_table(void) {
    for (uint32_t n = 0; n < 256; n++) {
        uint32_t c = n;
        for (int k = 0; k < 8; k++) c = (c & 1) ? 0xEDB88320u ^ (c >> 1) : c >> 1;
        table[n] = c;
    }
}

static uint32_t crc32(const uint8_t *buf, size_t len) {
    uint32_t c = 0xFFFFFFFFu;
    for (size_t i = 0; i < len; i++) c = table[(c ^ buf[i]) & 0xFF] ^ (c >> 8);
    return c ^ 0xFFFFFFFFu;
}

int main(void) {
    const size_t len = 16 * 1024 * 1024;
    uint8_t *buf = malloc(len);
    for (size_t i = 0; i < len; i++) buf[i] = (uint8_t)(next_rand() & 0xFF);
    make_table();
    uint32_t acc = 0;
    for (int pass = 0; pass < 25; pass++) {
        buf[pass * 7919] ^= 1;
        uint32_t c = crc32(buf, len);
        acc = (acc ^ c) * 16777619u;
    }
    printf("%u %u\n", crc32(buf, len), acc);
    free(buf);
    return 0;
}
