#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define ROWS 1500000
static const char *CATEGORIES[8] = {"books", "games", "garden", "kitchen", "music", "office", "sports", "toys"};

typedef struct { char *data; size_t len, cap; } Buf;
static void put(Buf *b, const char *s, size_t n) {
    if (b->len + n > b->cap) { b->cap = (b->cap + n) * 2; b->data = realloc(b->data, b->cap); }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}
static void puts_(Buf *b, const char *s) { put(b, s, strlen(s)); }
static void putc_(Buf *b, char c) { put(b, &c, 1); }
static void word(Buf *b) {
    int64_t n = 3 + next_rand() % 6;
    for (int64_t i = 0; i < n; i++) putc_(b, (char)('a' + next_rand() % 26));
}

/* category -> count, open addressing on FNV-1a */
typedef struct { char *key; size_t len; int64_t count; } Entry;
static Entry slots[64];
static Entry *category(const char *k, size_t len) {
    uint64_t h = 14695981039346656037ull;
    for (size_t i = 0; i < len; i++) { h ^= (unsigned char)k[i]; h *= 1099511628211ull; }
    for (size_t i = h & 63;; i = (i + 1) & 63) {
        if (!slots[i].key) { slots[i].key = strndup(k, len); slots[i].len = len; return &slots[i]; }
        if (slots[i].len == len && memcmp(slots[i].key, k, len) == 0) return &slots[i];
    }
}
static int by_key(const void *a, const void *b) {
    const Entry *x = a, *y = b;
    return strcmp(x->key ? x->key : "\x7f", y->key ? y->key : "\x7f");
}

int main(void) {
    Buf text = {0};
    puts_(&text, "id,name,amount,price,category,comment\n");
    char num[32];
    for (int64_t r = 0; r < ROWS; r++) {
        snprintf(num, sizeof num, "%lld,", (long long)r);
        puts_(&text, num);
        if (next_rand() % 5 == 0) { putc_(&text, '"'); word(&text); puts_(&text, ", "); word(&text); putc_(&text, '"'); }
        else word(&text);
        int64_t amount = next_rand() % 200001 - 100000;
        int64_t price = next_rand() % 100000;
        snprintf(num, sizeof num, ",%lld,%lld.%02lld,", (long long)amount, (long long)(price / 100), (long long)(price % 100));
        puts_(&text, num);
        puts_(&text, CATEGORIES[next_rand() % 8]);
        putc_(&text, ',');
        if (next_rand() % 4 == 0) { puts_(&text, "\"say \"\""); word(&text); puts_(&text, "\"\" ok\""); }
        else word(&text);
        putc_(&text, '\n');
    }

    /* parse: one row at a time into a byte buffer plus field end offsets */
    Buf row = {0};
    size_t ends[16];
    int64_t rows = 0, amount_sum = 0, cents_sum = 0, quoted = 0, text_bytes = 0;
    size_t i = 0;
    const char *t = text.data;
    int header = 1;
    while (i < text.len) {
        row.len = 0;
        int nf = 0;
        for (;;) {
            if (t[i] == '"') {
                quoted++;
                i++;
                for (;;) {
                    if (t[i] == '"') {
                        if (t[i + 1] == '"') { putc_(&row, '"'); i += 2; }
                        else { i++; break; }
                    } else putc_(&row, t[i++]);
                }
            } else {
                size_t s = i;
                while (t[i] != ',' && t[i] != '\n') i++;
                put(&row, t + s, i - s);
            }
            ends[nf++] = row.len;
            if (t[i++] == '\n') break;
        }
        if (header) { header = 0; continue; }
        rows++;
        const char *f2 = row.data + ends[1], *f2e = row.data + ends[2];
        int neg = *f2 == '-';
        int64_t v = 0;
        for (const char *p = f2 + neg; p < f2e; p++) v = v * 10 + (*p - '0');
        amount_sum += neg ? -v : v;
        int64_t c = 0;
        for (const char *p = row.data + ends[2]; p < row.data + ends[3]; p++)
            if (*p != '.') c = c * 10 + (*p - '0');
        cents_sum += c;
        category(row.data + ends[3], ends[4] - ends[3])->count++;
        text_bytes += (int64_t)(ends[1] - ends[0]) + (int64_t)(ends[5] - ends[4]);
    }
    printf("rows %lld amount %lld cents %lld quoted %lld text %lld\n", (long long)rows, (long long)amount_sum,
           (long long)cents_sum, (long long)quoted, (long long)text_bytes);
    qsort(slots, 64, sizeof(Entry), by_key);
    for (int k = 0; k < 64 && slots[k].key; k++) printf("%s %lld\n", slots[k].key, (long long)slots[k].count);
    return 0;
}
