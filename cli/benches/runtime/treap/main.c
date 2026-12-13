#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

typedef struct Node { int64_t key, val, pri; struct Node *l, *r; } Node;

static void split(Node *t, int64_t key, Node **l, Node **r) {
    if (!t) { *l = *r = NULL; return; }
    if (t->key < key) { split(t->r, key, &t->r, r); *l = t; }
    else { split(t->l, key, l, &t->l); *r = t; }
}

static Node *merge(Node *l, Node *r) {
    if (!l) return r;
    if (!r) return l;
    if (l->pri > r->pri) { l->r = merge(l->r, r); return l; }
    r->l = merge(l, r->l);
    return r;
}

static Node *insert(Node *t, Node *n) {
    if (!t) return n;
    if (n->pri > t->pri) { split(t, n->key, &n->l, &n->r); return n; }
    if (n->key < t->key) t->l = insert(t->l, n); else t->r = insert(t->r, n);
    return t;
}

static Node *erase(Node *t, int64_t key, int *found) {
    if (!t) return NULL;
    if (t->key == key) {
        Node *m = merge(t->l, t->r);
        free(t);
        *found = 1;
        return m;
    }
    if (key < t->key) t->l = erase(t->l, key, found); else t->r = erase(t->r, key, found);
    return t;
}

static Node *find(Node *t, int64_t key) {
    while (t && t->key != key) t = key < t->key ? t->l : t->r;
    return t;
}

static void walk(Node *t, int64_t *h, int64_t *n) {
    if (!t) return;
    walk(t->l, h, n);
    *h = (*h * 31 + t->key + t->val) % 1000000007;
    (*n)++;
    walk(t->r, h, n);
}

static void destroy(Node *t) {
    if (!t) return;
    destroy(t->l); destroy(t->r); free(t);
}

int main(void) {
    Node *root = NULL;
    for (int i = 0; i < 1000000; i++) {
        int64_t key = next_rand() % 4000000, pri = next_rand();
        Node *f = find(root, key);
        if (f) { f->val += 1; continue; }
        Node *n = malloc(sizeof(Node));
        n->key = key; n->val = 1; n->pri = pri; n->l = n->r = NULL;
        root = insert(root, n);
    }
    int64_t hits = 0, sum = 0;
    for (int i = 0; i < 1000000; i++) {
        Node *f = find(root, next_rand() % 4000000);
        if (f) { hits++; sum += f->val; }
    }
    int64_t removed = 0;
    for (int i = 0; i < 500000; i++) {
        int found = 0;
        root = erase(root, next_rand() % 4000000, &found);
        removed += found;
    }
    int64_t h = 0, n = 0;
    walk(root, &h, &n);
    printf("%lld %lld %lld %lld %lld\n", (long long)hits, (long long)sum, (long long)removed,
           (long long)n, (long long)h);
    destroy(root);
    return 0;
}
