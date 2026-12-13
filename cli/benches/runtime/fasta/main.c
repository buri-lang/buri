#include <stdint.h>
#include <stdio.h>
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

/* The output sink: a buffer that is hashed whenever it fills. */
static char buf[65536];
static size_t len = 0;
static uint32_t hash = 0;
static uint64_t total = 0;

static void flush(void) {
    for (size_t i = 0; i < len; i++) hash = hash * 31 + (unsigned char)buf[i];
    total += len;
    len = 0;
}

static void put(const char *s, size_t n) {
    if (len + n > sizeof buf) flush();
    memcpy(buf + len, s, n);
    len += n;
}

static void repeat_fasta(const char *header, const char *s, long n) {
    put(header, strlen(header));
    size_t slen = strlen(s), pos = 0;
    char line[WIDTH + 1];
    while (n > 0) {
        long m = n < WIDTH ? n : WIDTH;
        for (long i = 0; i < m; i++) {
            line[i] = s[pos++];
            if (pos == slen) pos = 0;
        }
        line[m] = '\n';
        put(line, m + 1);
        n -= m;
    }
}

static void random_fasta(const char *header, Freq *f, int nf, long n) {
    put(header, strlen(header));
    double cum = 0;
    double cp[16];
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
        put(line, m + 1);
        n -= m;
    }
}

int main(void) {
    long n = 10000000;
    repeat_fasta(">ONE Homo sapiens alu\n", ALU, 2 * n);
    random_fasta(">TWO IUB ambiguity codes\n", IUB, 15, 3 * n);
    random_fasta(">THREE Homo sapiens frequency\n", HOMO, 4, 5 * n);
    flush();
    printf("%llu bytes, hash %u\n", (unsigned long long)total, hash);
    return 0;
}
