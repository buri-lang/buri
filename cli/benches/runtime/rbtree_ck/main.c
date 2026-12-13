// rbtree_ck from Roc's benchmarks (Koka's rbtree-ck): insert n keys into a
// persistent red-black tree, keeping every 5th version alive, then count
// the true values in the final tree.
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define N 1000000

enum { RED, BLACK };
typedef struct Node { int color; bool v; int64_t k; struct Node *l, *r; } Node;
typedef struct Versions { Node *map; struct Versions *next; } Versions;

// Versions share nodes, so everything comes from a bump arena.
static char *arena_ptr = NULL, *arena_end = NULL;
static void *alloc(size_t size) {
    if (arena_ptr + size > arena_end) {
        size_t chunk = 1 << 20;
        arena_ptr = malloc(chunk);
        arena_end = arena_ptr + chunk;
    }
    void *p = arena_ptr;
    arena_ptr += size;
    return p;
}

static Node *mk(int color, Node *l, int64_t k, bool v, Node *r) {
    Node *t = alloc(sizeof *t);
    t->color = color; t->l = l; t->k = k; t->v = v; t->r = r;
    return t;
}

static bool is_red(Node *t) { return t && t->color == RED; }

static Node *balance1(int64_t kv, bool vv, Node *t, Node *tree2) {
    Node *l = tree2->l, *r = tree2->r;
    if (is_red(l))
        return mk(RED, mk(BLACK, l->l, l->k, l->v, l->r), tree2->k, tree2->v, mk(BLACK, r, kv, vv, t));
    if (is_red(r))
        return mk(RED, mk(BLACK, l, tree2->k, tree2->v, r->l), r->k, r->v, mk(BLACK, r->r, kv, vv, t));
    return mk(BLACK, mk(RED, l, tree2->k, tree2->v, r), kv, vv, t);
}

static Node *balance2(Node *t, int64_t kv, bool vv, Node *tree2) {
    Node *l = tree2->l, *r = tree2->r;
    if (is_red(l))
        return mk(RED, mk(BLACK, t, kv, vv, l->l), l->k, l->v, mk(BLACK, l->r, tree2->k, tree2->v, r));
    if (is_red(r))
        return mk(RED, mk(BLACK, t, kv, vv, l), tree2->k, tree2->v, mk(BLACK, r->l, r->k, r->v, r->r));
    return mk(BLACK, t, kv, vv, mk(RED, l, tree2->k, tree2->v, r));
}

static Node *ins(Node *t, int64_t kx, bool vx) {
    if (!t) return mk(RED, NULL, kx, vx, NULL);
    Node *a = t->l, *b = t->r;
    int64_t ky = t->k;
    bool vy = t->v;
    if (t->color == RED) {
        if (kx < ky) return mk(RED, ins(a, kx, vx), ky, vy, b);
        return mk(RED, a, ky, vy, ins(b, kx, vx));
    }
    if (kx < ky) {
        if (is_red(a)) return balance1(ky, vy, b, ins(a, kx, vx));
        return mk(BLACK, ins(a, kx, vx), ky, vy, b);
    }
    if (ky < kx) {
        if (is_red(b)) return balance2(a, ky, vy, ins(b, kx, vx));
        return mk(BLACK, a, ky, vy, ins(b, kx, vx));
    }
    return mk(BLACK, a, kx, vx, b);
}

static Node *insert(Node *t, int64_t k, bool v) {
    if (is_red(t)) {
        Node *r = ins(t, k, v);
        return mk(BLACK, r->l, r->k, r->v, r->r);
    }
    return ins(t, k, v);
}

static int64_t fold_count(Node *t, int64_t acc) {
    while (t) {
        acc = fold_count(t->l, acc) + (t->v ? 1 : 0);
        t = t->r;
    }
    return acc;
}

int main(void) {
    const int64_t freq = 5;
    Node *m = NULL;
    Versions *acc = NULL;
    for (int64_t n = N; n > 0; n--) {
        Node *m1 = insert(m, n, n % 10 == 0);
        if (n % freq == 0) {
            Versions *v = alloc(sizeof *v);
            v->map = m1; v->next = acc;
            acc = v;
        }
        m = m1;
    }
    Versions *head = alloc(sizeof *head);
    head->map = m; head->next = acc;
    printf("%lld\n", (long long)fold_count(head->map, 0));
    return 0;
}
