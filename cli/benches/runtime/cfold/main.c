// cfold from Roc's benchmarks (Koka's cfold): build an expression tree,
// reassociate and constant-fold it, and evaluate both versions.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

enum { ADD, MUL, VAL, VAR };

typedef struct Expr {
    int tag;
    int64_t v;
    struct Expr *l, *r;
} Expr;

// Nodes are shared between trees, so they come from a bump arena that is
// reset once per round instead of being freed one by one.
typedef struct Chunk { struct Chunk *next; size_t used; Expr nodes[65536]; } Chunk;
static Chunk *arena_head = NULL, *arena_free = NULL;

static Expr *node(int tag, int64_t v, Expr *l, Expr *r) {
    if (!arena_head || arena_head->used == 65536) {
        Chunk *c = arena_free;
        if (c) arena_free = c->next; else c = malloc(sizeof(Chunk));
        c->next = arena_head;
        c->used = 0;
        arena_head = c;
    }
    Expr *e = &arena_head->nodes[arena_head->used++];
    e->tag = tag; e->v = v; e->l = l; e->r = r;
    return e;
}

static void arena_reset(void) {
    while (arena_head) { Chunk *n = arena_head->next; arena_head->next = arena_free; arena_free = arena_head; arena_head = n; }
}

static Expr *mk_expr(int64_t n, int64_t v) {
    if (n == 0) return v == 0 ? node(VAR, 1, NULL, NULL) : node(VAL, v, NULL, NULL);
    return node(ADD, 0, mk_expr(n - 1, v + 1), mk_expr(n - 1, v - 1 > 0 ? v - 1 : 0));
}

static Expr *append_add(Expr *e1, Expr *e2) {
    if (e1->tag == ADD) return node(ADD, 0, e1->l, append_add(e1->r, e2));
    return node(ADD, 0, e1, e2);
}

static Expr *append_mul(Expr *e1, Expr *e2) {
    if (e1->tag == MUL) return node(MUL, 0, e1->l, append_mul(e1->r, e2));
    return node(MUL, 0, e1, e2);
}

static int64_t eval(Expr *e) {
    switch (e->tag) {
    case VAR: return 0;
    case VAL: return e->v;
    case ADD: return eval(e->l) + eval(e->r);
    default: return eval(e->l) * eval(e->r);
    }
}

static Expr *reassoc(Expr *e) {
    if (e->tag == ADD) return append_add(reassoc(e->l), reassoc(e->r));
    if (e->tag == MUL) return append_mul(reassoc(e->l), reassoc(e->r));
    return e;
}

static Expr *const_folding(Expr *e) {
    if (e->tag != ADD && e->tag != MUL) return e;
    Expr *x1 = const_folding(e->l), *x2 = const_folding(e->r);
    int t = e->tag;
    if (x1->tag == VAL) {
        int64_t a = x1->v;
        if (x2->tag == VAL) return node(VAL, t == ADD ? a + x2->v : a * x2->v, NULL, NULL);
        if (x2->tag == t && x2->l->tag == VAL) {
            int64_t b = x2->l->v;
            return node(t, 0, node(VAL, t == ADD ? a + b : a * b, NULL, NULL), x2->r);
        }
        if (x2->tag == t && x2->r->tag == VAL) {
            int64_t b = x2->r->v;
            return node(t, 0, node(VAL, t == ADD ? a + b : a * b, NULL, NULL), x2->l);
        }
    }
    return node(t, 0, x1, x2);
}

int main(void) {
    const int64_t n = 16, rounds = 200;
    int64_t unoptimized = 0, optimized = 0;
    for (int64_t i = 0; i < rounds; i++) {
        Expr *e = mk_expr(n, 1);
        unoptimized = eval(e);
        optimized = eval(const_folding(reassoc(e)));
        arena_reset();
    }
    printf("%lld & %lld\n", (long long)unoptimized, (long long)optimized);
    return 0;
}
