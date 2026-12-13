#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define INPUT (16 * 1024 * 1024)
#define HASH_BITS 15
#define WINDOW 65535
#define MIN_MATCH 4
#define MAX_MATCH 258
#define CHAIN 16

typedef struct { uint8_t *data; size_t len, cap; } Buf;
static void put(Buf *b, const uint8_t *s, size_t n) {
    if (b->len + n > b->cap) { b->cap = (b->cap + n) * 2; b->data = realloc(b->data, b->cap); }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}
static void put_byte(Buf *b, uint8_t c) { put(b, &c, 1); }
static void put_varint(Buf *b, size_t v) {
    while (v >= 0x80) { put_byte(b, (uint8_t)(v | 0x80)); v >>= 7; }
    put_byte(b, (uint8_t)v);
}

static uint32_t hash4(const uint8_t *p) {
    uint32_t v = (uint32_t)p[0] | (uint32_t)p[1] << 8 | (uint32_t)p[2] << 16 | (uint32_t)p[3] << 24;
    return (v * 2654435761u) >> (32 - HASH_BITS);
}

static Buf compress(const uint8_t *in, size_t n) {
    int32_t *head = malloc(sizeof(int32_t) << HASH_BITS);
    int32_t *prev = malloc(sizeof(int32_t) * 65536);
    for (size_t i = 0; i < (1u << HASH_BITS); i++) head[i] = -1;
    Buf out = {0};
    size_t i = 0, lit_start = 0;
    while (i < n) {
        size_t best = 0, best_off = 0;
        if (i + MIN_MATCH <= n) {
            uint32_t h = hash4(in + i);
            int64_t cand = head[h];
            size_t limit = n - i < MAX_MATCH ? n - i : MAX_MATCH;
            for (int depth = 0; depth < CHAIN && cand >= 0 && i - (size_t)cand <= WINDOW; depth++) {
                size_t len = 0;
                while (len < limit && in[cand + len] == in[i + len]) len++;
                if (len > best) { best = len; best_off = i - (size_t)cand; }
                int64_t next = prev[cand & 0xFFFF];
                if (next >= cand) break;
                cand = next;
            }
        }
        if (best >= MIN_MATCH) {
            put_varint(&out, i - lit_start);
            put(&out, in + lit_start, i - lit_start);
            put_varint(&out, best);
            put_byte(&out, (uint8_t)best_off);
            put_byte(&out, (uint8_t)(best_off >> 8));
            for (size_t end = i + best; i < end; i++) {
                if (i + MIN_MATCH <= n) {
                    uint32_t h = hash4(in + i);
                    prev[i & 0xFFFF] = head[h];
                    head[h] = (int32_t)i;
                }
            }
            lit_start = i;
        } else {
            if (i + MIN_MATCH <= n) {
                uint32_t h = hash4(in + i);
                prev[i & 0xFFFF] = head[h];
                head[h] = (int32_t)i;
            }
            i++;
        }
    }
    put_varint(&out, n - lit_start);
    put(&out, in + lit_start, n - lit_start);
    put_varint(&out, 0);
    free(head);
    free(prev);
    return out;
}

static size_t get_varint(const uint8_t *p, size_t *pos) {
    size_t v = 0;
    int shift = 0;
    for (;;) {
        uint8_t b = p[(*pos)++];
        v |= (size_t)(b & 0x7F) << shift;
        if (b < 0x80) return v;
        shift += 7;
    }
}

static Buf decompress(const Buf *c) {
    Buf out = {0};
    size_t pos = 0;
    for (;;) {
        size_t lits = get_varint(c->data, &pos);
        put(&out, c->data + pos, lits);
        pos += lits;
        size_t len = get_varint(c->data, &pos);
        if (len == 0) return out;
        size_t off = (size_t)c->data[pos] | (size_t)c->data[pos + 1] << 8;
        pos += 2;
        size_t from = out.len - off;
        for (size_t k = 0; k < len; k++) put_byte(&out, out.data[from + k]);
    }
}

int main(void) {
    char vocab[200][9];
    int vlen[200];
    for (int w = 0; w < 200; w++) {
        vlen[w] = 3 + (int)(next_rand() % 6);
        for (int j = 0; j < vlen[w]; j++) vocab[w][j] = (char)('a' + next_rand() % 26);
    }
    Buf in = {0};
    while (in.len < INPUT) {
        if (next_rand() % 50 == 0) {
            int64_t k = 1 + next_rand() % 8;
            for (int64_t j = 0; j < k; j++) put_byte(&in, (uint8_t)(next_rand() % 256));
        } else {
            int64_t w = next_rand() % 200;
            put(&in, (const uint8_t *)vocab[w], (size_t)vlen[w]);
            put_byte(&in, next_rand() % 10 == 0 ? '\n' : ' ');
        }
    }
    in.len = INPUT;

    uint64_t h = 14695981039346656037ull;
    size_t total = 0;
    int ok = 1;
    for (size_t round = 0; round < 3; round++) {
        in.data[round * 1000003] ^= 0x55;
        Buf c = compress(in.data, in.len);
        Buf d = decompress(&c);
        ok = ok && d.len == in.len && memcmp(d.data, in.data, in.len) == 0;
        for (size_t i = 0; i < c.len; i++) { h ^= c.data[i]; h *= 1099511628211ull; }
        total += c.len;
        free(c.data);
        free(d.data);
    }
    printf("input %zu compressed %zu hash %llu roundtrip %s\n", in.len, total, (unsigned long long)h, ok ? "ok" : "MISMATCH");
    free(in.data);
    return 0;
}
