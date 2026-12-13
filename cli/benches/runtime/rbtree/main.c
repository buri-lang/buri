// rbtree, Koka's rbtree benchmark as Roc's rbtree-ck writes its insert:
// insert 4,200,000 keys into a functional red-black tree, then count the
// true values. The tree is never shared, so a node taken apart is put on a
// free list and the next node built reuses it (what Perceus reuse does).
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

enum { RED, BLACK };
typedef struct Node { int color; bool v; int64_t k; struct Node *l, *r; } Node;

static Node *free_list = NULL;

static void consume(Node *t) { t->l = free_list; free_list = t; }

static Node *mk(int color, Node *l, int64_t k, bool v, Node *r) {
    Node *t = free_list;
    if (t) free_list = t->l; else t = malloc(sizeof *t);
    t->color = color; t->l = l; t->k = k; t->v = v; t->r = r;
    return t;
}

static bool is_red(Node *t) { return t && t->color == RED; }

static Node *balance1(int64_t kv, bool vv, Node *t, Node *tree2) {
    Node *l = tree2->l, *r = tree2->r;
    int64_t k2 = tree2->k;
    bool v2 = tree2->v;
    consume(tree2);
    if (is_red(l)) {
        Node *ll = l->l, *lr = l->r; int64_t lk = l->k; bool lv = l->v;
        consume(l);
        return mk(RED, mk(BLACK, ll, lk, lv, lr), k2, v2, mk(BLACK, r, kv, vv, t));
    }
    if (is_red(r)) {
        Node *rl = r->l, *rr = r->r; int64_t rk = r->k; bool rv = r->v;
        consume(r);
        return mk(RED, mk(BLACK, l, k2, v2, rl), rk, rv, mk(BLACK, rr, kv, vv, t));
    }
    return mk(BLACK, mk(RED, l, k2, v2, r), kv, vv, t);
}

static Node *balance2(Node *t, int64_t kv, bool vv, Node *tree2) {
    Node *l = tree2->l, *r = tree2->r;
    int64_t k2 = tree2->k;
    bool v2 = tree2->v;
    consume(tree2);
    if (is_red(l)) {
        Node *ll = l->l, *lr = l->r; int64_t lk = l->k; bool lv = l->v;
        consume(l);
        return mk(RED, mk(BLACK, t, kv, vv, ll), lk, lv, mk(BLACK, lr, k2, v2, r));
    }
    if (is_red(r)) {
        Node *rl = r->l, *rr = r->r; int64_t rk = r->k; bool rv = r->v;
        consume(r);
        return mk(RED, mk(BLACK, t, kv, vv, l), k2, v2, mk(BLACK, rl, rk, rv, rr));
    }
    return mk(BLACK, t, kv, vv, mk(RED, l, k2, v2, r));
}

static Node *ins(Node *t, int64_t kx, bool vx) {
    if (!t) return mk(RED, NULL, kx, vx, NULL);
    Node *a = t->l, *b = t->r;
    int64_t ky = t->k;
    bool vy = t->v;
    int color = t->color;
    consume(t);
    if (color == RED) {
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
    bool red = is_red(t);
    Node *r = ins(t, k, v);
    if (red) r->color = BLACK;  // set_black on a node nothing else holds
    return r;
}

static int64_t fold_count(Node *t, int64_t acc) {
    while (t) {
        acc = fold_count(t->l, acc) + (t->v ? 1 : 0);
        t = t->r;
    }
    return acc;
}

int main(void) {
    const int64_t total = 4200000;
    Node *m = NULL;
    for (int64_t n = total; n > 0; n--) m = insert(m, n, n % 10 == 0);
    printf("%lld\n", (long long)fold_count(m, 0));
    return 0;
}
