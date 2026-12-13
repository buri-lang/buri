// nqueens from Roc's benchmarks (Koka's nqueens): build every solution as a
// cons list of queen positions, sharing tails between solutions.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

typedef struct Row { int64_t q; struct Row *next; } Row;          // ConsList I64
typedef struct Sol { Row *row; struct Sol *next; } Sol;           // ConsList (ConsList I64)

// Solutions share their tails, so cells come from a bump arena.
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

static Row *row_cons(int64_t q, Row *next) { Row *r = alloc(sizeof *r); r->q = q; r->next = next; return r; }
static Sol *sol_cons(Row *row, Sol *next) { Sol *s = alloc(sizeof *s); s->row = row; s->next = next; return s; }

static int safe(int64_t queen, int64_t diagonal, Row *xs) {
    for (; xs; xs = xs->next, diagonal++) {
        int64_t q = xs->q;
        if (!(queen != q && queen != q + diagonal && queen != q - diagonal)) return 0;
    }
    return 1;
}

static Sol *append_safe(int64_t k, Row *soln, Sol *solns) {
    for (; k > 0; k--)
        if (safe(k, 1, soln)) solns = sol_cons(row_cons(k, soln), solns);
    return solns;
}

static Sol *extend(int64_t n, Sol *acc, Sol *solutions) {
    for (; solutions; solutions = solutions->next) acc = append_safe(n, solutions->row, acc);
    return acc;
}

static Sol *find_solutions(int64_t n, int64_t k) {
    if (k <= 0) return sol_cons(NULL, NULL);
    return extend(n, NULL, find_solutions(n, k - 1));
}

int main(void) {
    const int64_t n = 13;
    int64_t len = 0;
    for (Sol *s = find_solutions(n, n); s; s = s->next) len++;
    printf("%lld\n", (long long)len);
    return 0;
}
