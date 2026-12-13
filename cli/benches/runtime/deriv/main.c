// deriv from Roc's benchmarks (Koka's deriv): repeatedly differentiate
// x^x symbolically, simplifying as the tree is built, and count its nodes.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { VAL, VAR, ADD, MUL, POW, LN };

typedef struct Expr {
    int tag;
    int64_t n;
    const char *name;
    struct Expr *l, *r;
} Expr;

// Subtrees are shared, so nodes come from a bump arena freed per round.
typedef struct Chunk { struct Chunk *next; size_t used; Expr nodes[65536]; } Chunk;
static Chunk *arena_head = NULL, *arena_free = NULL;

static Expr *mk(int tag, int64_t n, const char *name, Expr *l, Expr *r) {
    if (!arena_head || arena_head->used == 65536) {
        Chunk *c = arena_free;
        if (c) arena_free = c->next; else c = malloc(sizeof(Chunk));
        c->next = arena_head;
        c->used = 0;
        arena_head = c;
    }
    Expr *e = &arena_head->nodes[arena_head->used++];
    e->tag = tag; e->n = n; e->name = name; e->l = l; e->r = r;
    return e;
}

static void arena_reset(void) {
    while (arena_head) { Chunk *n = arena_head->next; arena_head->next = arena_free; arena_free = arena_head; arena_head = n; }
}

static Expr *val(int64_t n) { return mk(VAL, n, NULL, NULL, NULL); }
static Expr *bin(int tag, Expr *l, Expr *r) { return mk(tag, 0, NULL, l, r); }
static int is_val(Expr *e, int64_t n) { return e->tag == VAL && e->n == n; }

static int64_t pown(int64_t a, int64_t n) {
    if (n == 0) return 1;
    if (n == 1) return a;
    int64_t b = pown(a, n / 2);
    return b * b * (n % 2 == 0 ? 1 : a);
}

static Expr *add(Expr *a, Expr *b) {
    if (a->tag == VAL && b->tag == VAL) return val(a->n + b->n);
    if (is_val(a, 0)) return b;
    if (is_val(b, 0)) return a;
    if (b->tag == VAL) return add(b, a);
    if (a->tag == VAL && b->tag == ADD && b->l->tag == VAL) return add(val(a->n + b->l->n), b->r);
    if (b->tag == ADD && b->l->tag == VAL) return add(b->l, add(a, b->r));
    if (a->tag == ADD) return add(a->l, add(a->r, b));
    return bin(ADD, a, b);
}

static Expr *mul(Expr *a, Expr *b) {
    if (a->tag == VAL && b->tag == VAL) return val(a->n * b->n);
    if (is_val(a, 0)) return val(0);
    if (is_val(b, 0)) return val(0);
    if (is_val(a, 1)) return b;
    if (is_val(b, 1)) return a;
    if (b->tag == VAL) return mul(b, a);
    if (a->tag == VAL && b->tag == MUL && b->l->tag == VAL) return mul(val(a->n * b->l->n), b->r);
    if (b->tag == MUL && b->l->tag == VAL) return mul(b->l, mul(a, b->r));
    if (a->tag == MUL) return mul(a->l, mul(a->r, b));
    return bin(MUL, a, b);
}

static Expr *pow_(Expr *a, Expr *b) {
    if (a->tag == VAL && b->tag == VAL) return val(pown(a->n, b->n));
    if (is_val(b, 0)) return val(1);
    if (is_val(b, 1)) return a;
    if (is_val(a, 0)) return val(0);
    return bin(POW, a, b);
}

static Expr *ln(Expr *f) {
    if (is_val(f, 1)) return val(0);
    return bin(LN, f, NULL);
}

static Expr *d(const char *x, Expr *e) {
    switch (e->tag) {
    case VAL: return val(0);
    case VAR: return val(strcmp(x, e->name) == 0 ? 1 : 0);
    case ADD: return add(d(x, e->l), d(x, e->r));
    case MUL: return add(mul(e->l, d(x, e->r)), mul(e->r, d(x, e->l)));
    case POW: {
        Expr *f = e->l, *g = e->r;
        return mul(pow_(f, g), add(mul(mul(g, d(x, f)), pow_(f, val(-1))), mul(ln(f), d(x, g))));
    }
    default: return mul(d(x, e->l), pow_(e->l, val(-1)));
    }
}

static int64_t count(Expr *e) {
    switch (e->tag) {
    case VAL: case VAR: return 1;
    case LN: return count(e->l);
    default: return count(e->l) + count(e->r);
    }
}

int main(void) {
    const int64_t n = 10, rounds = 1;
    for (int64_t round = 0; round < rounds; round++) {
        Expr *x = mk(VAR, 0, "x", NULL, NULL);
        Expr *f = pow_(x, x);
        for (int64_t i = 0; i < n; i++) {
            f = d("x", f);
            if (round == 0) printf("%lld count: %lld\n", (long long)(i + 1), (long long)count(f));
        }
        arena_reset();
    }
    return 0;
}
