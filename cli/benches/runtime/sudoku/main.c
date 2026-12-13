#include <stdint.h>
#include <stdio.h>
#include <string.h>

static const char *PUZZLES[] = {
    "8..........36......7..9.2...5...7.......457.....1...3...1....68..85...1..9....4..",
    "4.....8.5.3..........7......2.....6.....8.4......1.......6.3.7.5..2.....1.4......",
    "52...6.........7.13...........4..8..6......5...........418.........3..2...87.....",
    "6.....8.3.4.7.................5.4.7.3..2.....1.6.......2.....5.....8.6......1....",
    "48.3............71.2.......7.5....6....2..8.............1.76...3.....4......5....",
    "....14....3....2...7..........9...3.6.1.............8.2.....1.4....5.6.....7.8...",
    ".......39.....1..5..3.5.8....8.9...6.7...2..1..4.......9.8..5..2....6..4..7......",
    "1....7.9..3..2...8..96..5....53..9...1..8...26....4...3......1..4......7..7...3..",
};
#define N_PUZZLES 8

/* Bitmask backtracking; always branches on the empty square with fewest candidates. */
typedef struct { int grid[81]; int rows[9], cols[9], boxes[9]; int64_t nodes; } Board;

static int popcount9(int x) { int c = 0; while (x) { x &= x - 1; c++; } return c; }

static int solve(Board *b) {
    b->nodes++;
    int best = -1, best_count = 10, best_mask = 0;
    for (int i = 0; i < 81; i++) {
        if (b->grid[i]) continue;
        int r = i / 9, c = i % 9, x = (r / 3) * 3 + c / 3;
        int mask = ~(b->rows[r] | b->cols[c] | b->boxes[x]) & 0x1FF;
        int count = popcount9(mask);
        if (count < best_count) { best = i; best_count = count; best_mask = mask; if (count <= 1) break; }
    }
    if (best < 0) return 1;
    if (best_count == 0) return 0;
    int r = best / 9, c = best % 9, x = (r / 3) * 3 + c / 3;
    for (int d = 0; d < 9; d++) {
        int bit = 1 << d;
        if (!(best_mask & bit)) continue;
        b->grid[best] = d + 1;
        b->rows[r] |= bit; b->cols[c] |= bit; b->boxes[x] |= bit;
        if (solve(b)) return 1;
        b->rows[r] &= ~bit; b->cols[c] &= ~bit; b->boxes[x] &= ~bit;
    }
    b->grid[best] = 0;
    return 0;
}

int main(void) {
    int64_t check = 0;
    for (int round = 0; round < 60; round++) {
        for (int p = 0; p < N_PUZZLES; p++) {
            Board b;
            memset(&b, 0, sizeof b);
            for (int i = 0; i < 81; i++) {
                char ch = PUZZLES[p][i];
                if (ch >= '1' && ch <= '9') {
                    int d = ch - '1', r = i / 9, c = i % 9;
                    b.grid[i] = d + 1;
                    b.rows[r] |= 1 << d; b.cols[c] |= 1 << d; b.boxes[(r / 3) * 3 + c / 3] |= 1 << d;
                }
            }
            int ok = solve(&b);
            int64_t h = 0;
            for (int i = 0; i < 81; i++) h = (h * 10 + b.grid[i]) % 1000000007;
            check = (check * 31 + h + b.nodes) % 1000000007;
            if (round == 0) {
                printf("%d %lld ", ok, (long long)b.nodes);
                for (int i = 0; i < 9; i++) printf("%d", b.grid[i]);
                printf("\n");
            }
        }
    }
    printf("%lld\n", (long long)check);
    return 0;
}
