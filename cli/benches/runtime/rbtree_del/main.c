// rbtree_del from Roc's benchmarks (Koka's rbtree-del): insert keys into a
// functional red-black tree, deleting an earlier key every 4th step, then
// count the true values. The tree is never shared, so a node taken apart
// goes on a free list and the next node built reuses it (Perceus reuse).
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#define TOTAL 4200000

enum { RED, BLACK };
typedef struct Node { int color; bool v; int64_t k; struct Node *l, *r; } Node;
typedef struct { Node *t; bool f; } Del;
typedef struct { Del d; int64_t k; bool v; } DelMin;

static Node *free_list = NULL;
static void consume(Node *t) { t->l = free_list; free_list = t; }
static Node *mk(int color, Node *l, int64_t k, bool v, Node *r) {
    Node *t = free_list;
    if (t) free_list = t->l; else t = malloc(sizeof *t);
    t->color = color; t->l = l; t->k = k; t->v = v; t->r = r;
    return t;
}

// Taking a node apart: copy its fields out, then hand the cell back.
#define TAKE(N_, C_, L_, K_, V_, R_) int C_ = (N_)->color; Node *L_ = (N_)->l; int64_t K_ = (N_)->k; bool V_ = (N_)->v; Node *R_ = (N_)->r; consume(N_)

static bool is_red(Node *t) { return t && t->color == RED; }
static Del del_(Node *t, bool f) { Del d = {t, f}; return d; }

static Node *set_color(Node *t, int color) {
    if (!t) return t;
    TAKE(t, c, l, k, v, r); (void)c;
    return mk(color, l, k, v, r);
}

static Node *balance_left(Node *l, int64_t k, bool v, Node *r) {
    if (!l) return NULL;
    TAKE(l, c0, ll, lk, lv, lr); (void)c0;
    if (is_red(ll)) {
        TAKE(ll, c1, lx, kx, vx, rx); (void)c1;
        return mk(RED, mk(BLACK, lx, kx, vx, rx), lk, lv, mk(BLACK, lr, k, v, r));
    }
    if (is_red(lr)) {
        TAKE(lr, c1, lx, kx, vx, rx); (void)c1;
        return mk(RED, mk(BLACK, ll, lk, lv, lx), kx, vx, mk(BLACK, rx, k, v, r));
    }
    return mk(BLACK, mk(RED, ll, lk, lv, lr), k, v, r);
}

static Node *balance_right(Node *l, int64_t k, bool v, Node *r) {
    if (!r) return NULL;
    TAKE(r, c0, rl, rk, rv, rr); (void)c0;
    if (is_red(rl)) {
        TAKE(rl, c1, lx, kx, vx, rx); (void)c1;
        return mk(RED, mk(BLACK, l, k, v, lx), kx, vx, mk(BLACK, rx, rk, rv, rr));
    }
    if (is_red(rr)) {
        TAKE(rr, c1, ly, ky, vy, ry); (void)c1;
        return mk(RED, mk(BLACK, l, k, v, rl), rk, rv, mk(BLACK, ly, ky, vy, ry));
    }
    return mk(BLACK, l, k, v, mk(RED, rl, rk, rv, rr));
}

static Node *ins(Node *t, int64_t kx, bool vx) {
    if (!t) return mk(RED, NULL, kx, vx, NULL);
    TAKE(t, c, a, ky, vy, b);
    if (c == RED) {
        if (kx < ky) return mk(RED, ins(a, kx, vx), ky, vy, b);
        return mk(RED, a, ky, vy, ins(b, kx, vx));
    }
    if (kx < ky) {
        if (is_red(a)) return balance_left(ins(a, kx, vx), ky, vy, b);
        return mk(BLACK, ins(a, kx, vx), ky, vy, b);
    }
    if (kx > ky) {
        if (is_red(b)) return balance_right(a, ky, vy, ins(b, kx, vx));
        return mk(BLACK, a, ky, vy, ins(b, kx, vx));
    }
    return mk(BLACK, a, kx, vx, b);
}

static Node *insert(Node *t, int64_t k, bool v) {
    if (is_red(t)) return set_color(ins(t, k, v), BLACK);
    return ins(t, k, v);
}

static Del make_black(Node *t) {
    if (is_red(t)) return del_(set_color(t, BLACK), false);
    return del_(t, true);
}

static Del rebalance_left(int c, Node *l, int64_t k, bool v, Node *r) {
    if (l && l->color == BLACK) return del_(balance_left(set_color(l, RED), k, v, r), c == BLACK);
    if (l && l->color == RED) {
        TAKE(l, c1, lx, kx, vx, rx); (void)c1;
        return del_(mk(BLACK, lx, kx, vx, balance_left(set_color(rx, RED), k, v, r)), false);
    }
    abort();
}

static Del rebalance_right(int c, Node *l, int64_t k, bool v, Node *r) {
    if (r && r->color == BLACK) return del_(balance_right(l, k, v, set_color(r, RED)), c == BLACK);
    if (r && r->color == RED) {
        TAKE(r, c1, lx, kx, vx, rx); (void)c1;
        return del_(mk(BLACK, balance_right(l, k, v, set_color(lx, RED)), kx, vx, rx), false);
    }
    abort();
}

static DelMin del_min(Node *t) {
    DelMin m;
    if (!t) { m.d = del_(t, false); m.k = 0; m.v = false; return m; }
    if (!t->l) {
        TAKE(t, c, l, k, v, r); (void)l;
        if (c == BLACK) m.d = r ? del_(set_color(r, BLACK), false) : del_(NULL, true);
        else m.d = del_(r, false);
        m.k = k; m.v = v;
        return m;
    }
    TAKE(t, c, l, k, v, r);
    DelMin x = del_min(l);
    m.k = x.k; m.v = x.v;
    m.d = x.d.f ? rebalance_right(c, x.d.t, k, v, r) : del_(mk(c, x.d.t, k, v, r), false);
    return m;
}

static Del del(Node *t, int64_t k) {
    if (!t) return del_(NULL, false);
    TAKE(t, cx, lx, kx, vx, rx);
    if (k < kx) {
        Del d = del(lx, k);
        return d.f ? rebalance_right(cx, d.t, kx, vx, rx) : del_(mk(cx, d.t, kx, vx, rx), false);
    }
    if (k > kx) {
        Del d = del(rx, k);
        return d.f ? rebalance_left(cx, lx, kx, vx, d.t) : del_(mk(cx, lx, kx, vx, d.t), false);
    }
    if (!rx) return cx == BLACK ? make_black(lx) : del_(lx, false);
    DelMin m = del_min(rx);
    return m.d.f ? rebalance_left(cx, lx, m.k, m.v, m.d.t) : del_(mk(cx, lx, m.k, m.v, m.d.t), false);
}

static Node *delete(Node *t, int64_t k) { return set_color(del(t, k).t, BLACK); }

static int64_t fold_count(Node *t, int64_t acc) {
    while (t) {
        acc = fold_count(t->l, acc) + (t->v ? 1 : 0);
        t = t->r;
    }
    return acc;
}

int main(void) {
    const int64_t total = TOTAL;
    Node *m = NULL;
    for (int64_t n = total; n > 0; n--) {
        int64_t n1 = n - 1;
        Node *t1 = insert(m, n, n % 10 == 0);
        m = n % 4 == 0 ? delete(t1, n1 + (total - n1) / 5) : t1;
    }
    printf("%lld\n", (long long)fold_count(m, 0));
    return 0;
}
