#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

#define TOKENS 10000000

static const char *KEYWORDS[] = {"if", "else", "while", "for", "return", "let", "fn"};
static const char *OPS[] = {"==", "!=", "<=", ">=", "&&", "||", "->", "+=", "-=", "+", "-", "*", "/", "%",
                            "=", "<", ">", "!", "&", "|", "(", ")", "{", "}", "[", "]", ";", ",", "."};
enum { IDENT, KEYWORD, INT, STRING, COMMENT, OP, NKINDS };
static const char *KIND_NAMES[] = {"ident", "keyword", "int", "string", "comment", "op"};

typedef struct { char *data; size_t len, cap; } Buf;
static void put(Buf *b, const char *s, size_t n) {
    if (b->len + n > b->cap) { b->cap = (b->cap + n) * 2; b->data = realloc(b->data, b->cap); }
    memcpy(b->data + b->len, s, n);
    b->len += n;
}
static void putc_(Buf *b, char c) { put(b, &c, 1); }
static void word(Buf *b) {
    int64_t n = 1 + next_rand() % 8;
    for (int64_t i = 0; i < n; i++) putc_(b, (char)('a' + next_rand() % 26));
}

typedef struct { int kind; uint32_t start, len; } Token;

static int is_alpha(char c) { return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || c == '_'; }
static int is_digit(char c) { return c >= '0' && c <= '9'; }

int main(void) {
    Buf src = {0};
    char num[24];
    for (int64_t t = 0; t < TOKENS; t++) {
        int64_t r = next_rand() % 100;
        if (r < 30) {
            int64_t n = 1 + next_rand() % 10;
            putc_(&src, (char)('a' + next_rand() % 26));
            for (int64_t i = 1; i < n; i++) {
                int64_t c = next_rand() % 38;
                putc_(&src, c < 26 ? (char)('a' + c) : c < 36 ? (char)('0' + c - 26) : '_');
            }
        } else if (r < 40) {
            const char *k = KEYWORDS[next_rand() % 7];
            put(&src, k, strlen(k));
        } else if (r < 55) {
            put(&src, num, (size_t)snprintf(num, sizeof num, "%lld", (long long)(next_rand() % 100000)));
        } else if (r < 60) {
            putc_(&src, '"');
            word(&src);
            if (next_rand() % 4 == 0) put(&src, "\\\"", 2);
            putc_(&src, ' ');
            word(&src);
            putc_(&src, '"');
        } else if (r < 62) {
            put(&src, "// ", 3);
            word(&src);
            putc_(&src, ' ');
            word(&src);
            putc_(&src, '\n');
        } else {
            const char *o = OPS[next_rand() % 29];
            put(&src, o, strlen(o));
        }
        putc_(&src, next_rand() % 10 == 0 ? '\n' : ' ');
    }

    /* tokenize into a token array */
    size_t cap = 1024, ntok = 0;
    Token *toks = malloc(sizeof(Token) * cap);
    const char *s = src.data;
    size_t n = src.len, i = 0;
    while (i < n) {
        char c = s[i];
        if (c == ' ' || c == '\n' || c == '\t') { i++; continue; }
        size_t start = i;
        int kind;
        if (is_alpha(c)) {
            while (i < n && (is_alpha(s[i]) || is_digit(s[i]))) i++;
            kind = IDENT;
            for (int k = 0; k < 7; k++)
                if (strlen(KEYWORDS[k]) == i - start && memcmp(KEYWORDS[k], s + start, i - start) == 0) kind = KEYWORD;
        } else if (is_digit(c)) {
            while (i < n && is_digit(s[i])) i++;
            kind = INT;
        } else if (c == '"') {
            i++;
            while (s[i] != '"') i += s[i] == '\\' ? 2 : 1;
            i++;
            kind = STRING;
        } else if (c == '/' && i + 1 < n && s[i + 1] == '/') {
            while (i < n && s[i] != '\n') i++;
            kind = COMMENT;
        } else {
            kind = OP;
            i++;
            if (i < n) {
                char d = s[i];
                if ((d == '=' && (c == '=' || c == '!' || c == '<' || c == '>' || c == '+' || c == '-')) ||
                    (c == '&' && d == '&') || (c == '|' && d == '|') || (c == '-' && d == '>'))
                    i++;
            }
        }
        if (ntok == cap) { cap *= 2; toks = realloc(toks, sizeof(Token) * cap); }
        toks[ntok++] = (Token){kind, (uint32_t)start, (uint32_t)(i - start)};
    }

    int64_t counts[NKINDS] = {0}, int_sum = 0, ident_bytes = 0, two_char_ops = 0;
    for (size_t k = 0; k < ntok; k++) {
        Token t = toks[k];
        counts[t.kind]++;
        if (t.kind == INT) {
            int64_t v = 0;
            for (uint32_t j = 0; j < t.len; j++) v = v * 10 + (s[t.start + j] - '0');
            int_sum += v;
        } else if (t.kind == IDENT) ident_bytes += t.len;
        else if (t.kind == OP && t.len == 2) two_char_ops++;
    }
    printf("bytes %zu tokens %zu\n", n, ntok);
    for (int k = 0; k < NKINDS; k++) printf("%s %lld\n", KIND_NAMES[k], (long long)counts[k]);
    printf("int_sum %lld ident_bytes %lld two_char_ops %lld\n", (long long)int_sum, (long long)ident_bytes,
           (long long)two_char_ops);
    free(toks);
    free(src.data);
    return 0;
}
