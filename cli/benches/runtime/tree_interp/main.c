#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static const char *SOURCE = "let total = 0;\nlet i = 1;\nwhile (i < 300000) {\n  let x = i;\n  let steps = 0;\n  while (x != 1) {\n    if (x % 2 == 0) { x = x / 2; } else { x = 3 * x + 1; }\n    steps = steps + 1;\n  }\n  total = total + steps;\n  i = i + 1;\n}\nprint total;\nlet count = 0;\nlet n = 2;\nwhile (n < 40000) {\n  let d = 2;\n  let prime = 1;\n  while (d * d <= n && prime) {\n    if (n % d == 0) { prime = 0; }\n    d = d + 1;\n  }\n  count = count + prime;\n  n = n + 1;\n}\nprint count;\nprint -(total - count) * 2 + (7 > 3 || 0);\n";

/* ---- lexer ---- */
enum { T_NUM, T_IDENT, T_PUNCT, T_EOF };
typedef struct { int kind; const char *s; int len; int64_t value; } Token;

static Token *tokens;
static int ntokens, pos;

static void lex(const char *src) {
    int cap = 1024;
    tokens = malloc(sizeof(Token) * cap);
    const char *p = src;
    for (;;) {
        while (*p && isspace((unsigned char)*p)) p++;
        if (ntokens + 1 >= cap) { cap *= 2; tokens = realloc(tokens, sizeof(Token) * cap); }
        Token t = {T_EOF, p, 0, 0};
        if (!*p) { tokens[ntokens++] = t; return; }
        if (isdigit((unsigned char)*p)) {
            t.kind = T_NUM;
            while (isdigit((unsigned char)*p)) t.value = t.value * 10 + (*p++ - '0');
        } else if (isalpha((unsigned char)*p) || *p == '_') {
            t.kind = T_IDENT;
            while (isalnum((unsigned char)*p) || *p == '_') p++;
        } else {
            t.kind = T_PUNCT;
            static const char *two[] = {"==", "!=", "<=", ">=", "&&", "||"};
            int n = 1;
            for (int i = 0; i < 6; i++) if (p[0] == two[i][0] && p[1] == two[i][1]) n = 2;
            p += n;
        }
        t.len = (int)(p - t.s);
        tokens[ntokens++] = t;
    }
}

static int is(const char *text) {
    Token t = tokens[pos];
    return t.kind != T_NUM && t.len == (int)strlen(text) && memcmp(t.s, text, t.len) == 0;
}
static void expect(const char *text) {
    if (!is(text)) { fprintf(stderr, "expected %s\n", text); exit(1); }
    pos++;
}

/* ---- AST ---- */
enum { E_NUM, E_VAR, E_NEG, E_ADD, E_SUB, E_MUL, E_DIV, E_MOD, E_LT, E_LE, E_GT, E_GE, E_EQ, E_NE, E_AND, E_OR };
typedef struct Expr { int kind; int64_t value; struct Expr *l, *r; } Expr;

enum { S_ASSIGN, S_WHILE, S_IF, S_PRINT };
typedef struct Stmt Stmt;
typedef struct { Stmt **items; int len; } Block;
struct Stmt { int kind; int slot; Expr *e; Block body, other; };

static char *names[256];
static int nnames;

static int slot_of(Token t) {
    for (int i = 0; i < nnames; i++)
        if ((int)strlen(names[i]) == t.len && memcmp(names[i], t.s, t.len) == 0) return i;
    names[nnames] = strndup(t.s, t.len);
    return nnames++;
}

static Expr *node(int kind, int64_t value, Expr *l, Expr *r) {
    Expr *e = malloc(sizeof(Expr));
    *e = (Expr){kind, value, l, r};
    return e;
}

static Expr *expr(void);
static Expr *primary(void) {
    Token t = tokens[pos];
    if (t.kind == T_NUM) { pos++; return node(E_NUM, t.value, NULL, NULL); }
    if (t.kind == T_IDENT) { pos++; return node(E_VAR, slot_of(t), NULL, NULL); }
    expect("(");
    Expr *e = expr();
    expect(")");
    return e;
}
static Expr *unary(void) {
    if (is("-")) { pos++; return node(E_NEG, 0, unary(), NULL); }
    return primary();
}

typedef struct { const char *text; int kind; } OpSpec;
static const OpSpec LEVELS[6][5] = {
    {{"||", E_OR}},
    {{"&&", E_AND}},
    {{"==", E_EQ}, {"!=", E_NE}},
    {{"<", E_LT}, {"<=", E_LE}, {">", E_GT}, {">=", E_GE}},
    {{"+", E_ADD}, {"-", E_SUB}},
    {{"*", E_MUL}, {"/", E_DIV}, {"%", E_MOD}},
};
static Expr *binary(int level) {
    if (level == 6) return unary();
    Expr *l = binary(level + 1);
    for (;;) {
        int kind = -1;
        for (int i = 0; i < 5 && LEVELS[level][i].text; i++)
            if (is(LEVELS[level][i].text)) kind = LEVELS[level][i].kind;
        if (kind < 0) return l;
        pos++;
        l = node(kind, 0, l, binary(level + 1));
    }
}
static Expr *expr(void) { return binary(0); }

static Stmt *stmt(void);
static Block block_until(const char *end) {
    Block b = {NULL, 0};
    int cap = 0;
    while (!(end ? is(end) : tokens[pos].kind == T_EOF)) {
        if (b.len == cap) { cap = cap ? cap * 2 : 4; b.items = realloc(b.items, sizeof(Stmt *) * cap); }
        b.items[b.len++] = stmt();
    }
    return b;
}
static Block block(void) {
    expect("{");
    Block b = block_until("}");
    expect("}");
    return b;
}
static Stmt *stmt(void) {
    Stmt *s = calloc(1, sizeof(Stmt));
    if (is("let")) pos++;
    if (is("while")) {
        pos++; expect("("); s->kind = S_WHILE; s->e = expr(); expect(")"); s->body = block();
    } else if (is("if")) {
        pos++; expect("("); s->kind = S_IF; s->e = expr(); expect(")"); s->body = block();
        if (is("else")) { pos++; s->other = block(); }
    } else if (is("print")) {
        pos++; s->kind = S_PRINT; s->e = expr(); expect(";");
    } else {
        s->kind = S_ASSIGN; s->slot = slot_of(tokens[pos++]); expect("="); s->e = expr(); expect(";");
    }
    return s;
}

/* ---- evaluator ---- */
static int64_t env[256];

static int64_t eval(const Expr *e) {
    switch (e->kind) {
    case E_NUM: return e->value;
    case E_VAR: return env[e->value];
    case E_NEG: return -eval(e->l);
    case E_AND: return eval(e->l) != 0 && eval(e->r) != 0;
    case E_OR: return eval(e->l) != 0 || eval(e->r) != 0;
    }
    int64_t a = eval(e->l), b = eval(e->r);
    switch (e->kind) {
    case E_ADD: return a + b;
    case E_SUB: return a - b;
    case E_MUL: return a * b;
    case E_DIV: return a / b;
    case E_MOD: return a % b;
    case E_LT: return a < b;
    case E_LE: return a <= b;
    case E_GT: return a > b;
    case E_GE: return a >= b;
    case E_EQ: return a == b;
    default: return a != b;
    }
}

static void exec_block(Block b);
static void exec(const Stmt *s) {
    switch (s->kind) {
    case S_ASSIGN: env[s->slot] = eval(s->e); break;
    case S_WHILE: while (eval(s->e) != 0) exec_block(s->body); break;
    case S_IF: if (eval(s->e) != 0) exec_block(s->body); else exec_block(s->other); break;
    case S_PRINT: printf("%lld\n", (long long)eval(s->e)); break;
    }
}
static void exec_block(Block b) {
    for (int i = 0; i < b.len; i++) exec(b.items[i]);
}

int main(void) {
    lex(SOURCE);
    Block program = block_until(NULL);
    exec_block(program);
    return 0;
}
