#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define IM 139968
#define IA 3877
#define IC 29573
#define WIDTH 60

static const char *ALU =
    "GGCCGGGCGCGGTGGCTCACGCCTGTAATCCCAGCACTTTGGGAGGCCGAGGCGGGCGGATCACCTGAGGTCAGGAGTTCGAGACCAGCCTGGCCAACATGG"
    "TGAAACCCCGTCTCTACTAAAAATACAAAAATTAGCCGGGCGTGGTGGCGCGCGCCTGTAATCCCAGCTACTCGGGAGGCTGAGGCAGGAGAATCGCTTGAA"
    "CCCGGGAGGCGGAGGTTGCAGTGAGCCGAGATCGCGCCACTGCACTCCAGCCTGGGCGACAGAGCGAGACTCCGTCTCAAAAA";

typedef struct { char c; double p; } Freq;
static Freq IUB[] = {{'a', 0.27}, {'c', 0.12}, {'g', 0.12}, {'t', 0.27}, {'B', 0.02}, {'D', 0.02},
                     {'H', 0.02}, {'K', 0.02}, {'M', 0.02}, {'N', 0.02}, {'R', 0.02}, {'S', 0.02},
                     {'V', 0.02}, {'W', 0.02}, {'Y', 0.02}};
static Freq HOMO[] = {{'a', 0.3029549426680}, {'c', 0.1979883004921}, {'g', 0.1975473066391}, {'t', 0.3015094502008}};

static long last = 42;
static double rnd(double max) {
    last = (last * IA + IC) % IM;
    return max * last / IM;
}

typedef struct { char *data; size_t len, cap; } Buf;

static void put(Buf *b, const char *s, size_t n) {
    if (b->len + n > b->cap) {
        while (b->len + n > b->cap) b->cap = b->cap ? b->cap * 2 : 4096;
        b->data = realloc(b->data, b->cap);
    }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}

static void repeat_fasta(Buf *out, const char *header, const char *s, long n) {
    put(out, header, strlen(header));
    size_t slen = strlen(s), pos = 0;
    char line[WIDTH + 1];
    while (n > 0) {
        long m = n < WIDTH ? n : WIDTH;
        for (long i = 0; i < m; i++) {
            line[i] = s[pos++];
            if (pos == slen) pos = 0;
        }
        line[m] = '\n';
        put(out, line, m + 1);
        n -= m;
    }
}

static void random_fasta(Buf *out, const char *header, Freq *f, int nf, long n) {
    put(out, header, strlen(header));
    double cum = 0, cp[16];
    for (int i = 0; i < nf; i++) { cum += f[i].p; cp[i] = cum; }
    char line[WIDTH + 1];
    while (n > 0) {
        long m = n < WIDTH ? n : WIDTH;
        for (long i = 0; i < m; i++) {
            double r = rnd(1.0);
            int j = 0;
            while (j < nf - 1 && r >= cp[j]) j++;
            line[i] = f[j].c;
        }
        line[m] = '\n';
        put(out, line, m + 1);
        n -= m;
    }
}

static unsigned char comp[256];

/* Reverse-complements every sequence of a fasta text, re-wrapped at 60. */
static Buf revcomp(const Buf *in) {
    Buf out = {0}, seq = {0};
    size_t i = 0;
    while (i < in->len) {
        size_t h = i;
        while (in->data[i] != '\n') i++;
        i++;
        put(&out, in->data + h, i - h);
        size_t start = i;
        while (i < in->len && in->data[i] != '>') i++;
        seq.len = 0;
        if (seq.cap < i - start) { seq.cap = i - start; seq.data = realloc(seq.data, seq.cap); }
        for (size_t j = i; j > start; j--) {
            char c = in->data[j - 1];
            if (c != '\n') seq.data[seq.len++] = (char)comp[(unsigned char)c];
        }
        for (size_t j = 0; j < seq.len; j += WIDTH) {
            size_t m = seq.len - j < WIDTH ? seq.len - j : WIDTH;
            put(&out, seq.data + j, m);
            put(&out, "\n", 1);
        }
    }
    free(seq.data);
    return out;
}

static uint32_t hash(const Buf *b) {
    uint32_t h = 0;
    for (size_t i = 0; i < b->len; i++) h = h * 31 + (unsigned char)b->data[i];
    return h;
}

int main(void) {
    for (int i = 0; i < 256; i++) comp[i] = (unsigned char)i;
    const char *from = "ACGTUMRWSYKVHDBN", *to = "TGCAAKYWSRMBDHVN";
    for (int i = 0; from[i]; i++) {
        comp[(unsigned char)from[i]] = (unsigned char)to[i];
        comp[(unsigned char)(from[i] - 'A' + 'a')] = (unsigned char)to[i];
    }
    long n = 5000000;
    Buf text = {0};
    repeat_fasta(&text, ">ONE Homo sapiens alu\n", ALU, 2 * n);
    random_fasta(&text, ">TWO IUB ambiguity codes\n", IUB, 15, 3 * n);
    random_fasta(&text, ">THREE Homo sapiens frequency\n", HOMO, 4, 5 * n);
    printf("input %zu bytes, hash %u\n", text.len, hash(&text));
    for (int pass = 1; pass <= 4; pass++) {
        Buf next = revcomp(&text);
        free(text.data);
        text = next;
        printf("pass %d: %zu bytes, hash %u\n", pass, text.len, hash(&text));
    }
    free(text.data);
    return 0;
}
