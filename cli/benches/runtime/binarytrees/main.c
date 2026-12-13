#include <stdio.h>
#include <stdlib.h>

typedef struct Node { struct Node *left, *right; } Node;

static Node *make(int depth) {
    Node *n = malloc(sizeof(Node));
    if (depth > 0) { n->left = make(depth - 1); n->right = make(depth - 1); }
    else { n->left = n->right = NULL; }
    return n;
}

static long check(const Node *n) {
    return n->left ? 1 + check(n->left) + check(n->right) : 1;
}

static void destroy(Node *n) {
    if (n->left) { destroy(n->left); destroy(n->right); }
    free(n);
}

int main(void) {
    int n = 18, min_depth = 4, max_depth = n;
    int stretch = max_depth + 1;
    Node *t = make(stretch);
    printf("stretch tree of depth %d\t check: %ld\n", stretch, check(t));
    destroy(t);
    Node *long_lived = make(max_depth);
    for (int d = min_depth; d <= max_depth; d += 2) {
        long iterations = 1L << (max_depth - d + min_depth);
        long sum = 0;
        for (long i = 0; i < iterations; i++) {
            Node *x = make(d);
            sum += check(x);
            destroy(x);
        }
        printf("%ld\t trees of depth %d\t check: %ld\n", iterations, d, sum);
    }
    printf("long lived tree of depth %d\t check: %ld\n", max_depth, check(long_lived));
    destroy(long_lived);
    return 0;
}
