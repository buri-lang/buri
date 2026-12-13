// base64 from Roc's benchmarks: Roc's encoder (three bytes to a 24-bit word
// to four characters, padding with '=') and decoder, run as Roc's test does
// on "Hello World", then on a 1,000,000-byte generated buffer 200 times;
// the checksum covers the last round's encoded text.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct { uint8_t *data; size_t len, cap; } Buf;

static void push(Buf *b, uint8_t c) {
    if (b->len == b->cap) { b->cap = b->cap ? b->cap * 2 : 16; b->data = realloc(b->data, b->cap); }
    b->data[b->len++] = c;
}

static const char ALPHABET[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

static void bits_to_chars(Buf *out, uint32_t bits, int missing) {
    push(out, ALPHABET[bits >> 18]);
    push(out, ALPHABET[(bits >> 12) & 63]);
    push(out, missing >= 2 ? '=' : ALPHABET[(bits >> 6) & 63]);
    push(out, missing >= 1 ? '=' : ALPHABET[bits & 63]);
}

static Buf encode(const uint8_t *bytes, size_t len) {
    Buf out = {0};
    size_t i = 0;
    for (; len - i >= 3; i += 3)
        bits_to_chars(&out, (uint32_t)bytes[i] << 16 | (uint32_t)bytes[i + 1] << 8 | bytes[i + 2], 0);
    if (len - i == 2) bits_to_chars(&out, (uint32_t)bytes[i] << 16 | (uint32_t)bytes[i + 1] << 8, 1);
    else if (len - i == 1) bits_to_chars(&out, (uint32_t)bytes[i] << 16, 2);
    return out;
}

static uint32_t char_bits(uint8_t c) {
    if (c >= 'A' && c <= 'Z') return c - 'A';
    if (c >= 'a' && c <= 'z') return c - 'a' + 26;
    if (c >= '0' && c <= '9') return c - '0' + 52;
    if (c == '+') return 62;
    if (c == '/') return 63;
    return 0;
}

static Buf decode(const uint8_t *s, size_t len) {
    Buf out = {0};
    for (size_t i = 0; i + 4 <= len; i += 4) {
        uint32_t bits = char_bits(s[i]) << 18 | char_bits(s[i + 1]) << 12 | char_bits(s[i + 2]) << 6 | char_bits(s[i + 3]);
        push(&out, bits >> 16);
        if (s[i + 2] != '=') push(&out, (bits >> 8) & 255);
        if (s[i + 3] != '=') push(&out, bits & 255);
    }
    return out;
}

int main(void) {
    const char *hello = "Hello World";
    Buf e = encode((const uint8_t *)hello, strlen(hello));
    Buf d = decode(e.data, e.len);
    printf("encoded: %.*s\ndecoded: %.*s\n", (int)e.len, e.data, (int)d.len, d.data);
    free(e.data); free(d.data);

    const size_t n = 1000000;
    uint8_t *input = malloc(n);
    int64_t seed = 42;
    for (size_t i = 0; i < n; i++) { seed = seed * 48271 % 2147483647; input[i] = seed & 255; }
    uint32_t a = 1, b = 0;
    size_t encoded_len = 0, same = 1;
    for (int round = 0; round < 200; round++) {
        Buf enc = encode(input, n - round);
        Buf dec = decode(enc.data, enc.len);
        same &= dec.len == n - round && memcmp(dec.data, input, dec.len) == 0;
        encoded_len += enc.len;
        if (round == 199) for (size_t i = 0; i < enc.len; i++) { a = (a + enc.data[i]) % 65521; b = (b + a) % 65521; }
        free(enc.data); free(dec.data);
    }
    printf("encoded bytes: %zu\nchecksum: %u\nround trip: %s\n", encoded_len, b << 16 | a, same ? "ok" : "FAILED");
    free(input);
    return 0;
}
