#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int64_t seed = 42;
static int64_t next_rand(void) { seed = seed * 48271 % 2147483647; return seed; }

/* Array-backed trie: children are indices into one node array, 0 = none. */
typedef struct { int32_t child[26]; int32_t prefix; int32_t ends; } Node;
static Node *nodes;
static size_t n_nodes, cap_nodes;

static int32_t new_node(void) {
    if (n_nodes == cap_nodes) { cap_nodes = cap_nodes ? cap_nodes * 2 : 1024; nodes = realloc(nodes, cap_nodes * sizeof(Node)); }
    Node z = {0};
    nodes[n_nodes] = z;
    return (int32_t)n_nodes++;
}

static int random_word(char *w) {
    int len = 3 + (int)(next_rand() % 8);
    for (int i = 0; i < len; i++) w[i] = (char)('a' + next_rand() % 7);
    return len;
}

int main(void) {
    new_node();
    char w[16];
    for (int i = 0; i < 400000; i++) {
        int len = random_word(w);
        int32_t at = 0;
        nodes[at].prefix++;
        for (int j = 0; j < len; j++) {
            int c = w[j] - 'a';
            if (!nodes[at].child[c]) { int32_t n = new_node(); nodes[at].child[c] = n; }
            at = nodes[at].child[c];
            nodes[at].prefix++;
        }
        nodes[at].ends++;
    }
    int64_t prefix_total = 0, found = 0;
    for (int i = 0; i < 4000000; i++) {
        int len = random_word(w);
        int exact = i % 2 == 0;
        if (!exact) len = 1 + len / 2;
        int32_t at = 0;
        for (int j = 0; j < len && at >= 0; j++) {
            int32_t n = nodes[at].child[w[j] - 'a'];
            at = n ? n : -1;
        }
        if (at < 0) continue;
        if (exact) found += nodes[at].ends; else prefix_total += nodes[at].prefix;
    }
    printf("%zu %lld %lld\n", n_nodes, (long long)found, (long long)prefix_total);
    free(nodes);
    return 0;
}
