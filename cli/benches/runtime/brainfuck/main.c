#include <stdio.h>
#include <stdlib.h>
#include <string.h>

/* kostya/benchmarks bf/bench.b */
static const char *SOURCE = ">++[<+++++++++++++>-]<[[>+>+<<-]>[<+>-]++++++++[>++++++++<-]>.[-]<<>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[-]<-]<-]<-]<-]<-]<-]<-]++++++++++.";

enum { ADD, MOVE, OPEN, CLOSE, OUT };
typedef struct { int op; long arg; } Op;

int main(void) {
    size_t n = strlen(SOURCE);
    Op *ops = malloc(sizeof(Op) * n);
    long *stack = malloc(sizeof(long) * n);
    size_t len = 0, depth = 0;
    for (size_t i = 0; i < n; i++) {
        char c = SOURCE[i];
        if (c == '+' || c == '-') {
            long d = c == '+' ? 1 : -1;
            if (len > 0 && ops[len - 1].op == ADD) ops[len - 1].arg += d;
            else ops[len++] = (Op){ADD, d};
        } else if (c == '>' || c == '<') {
            long d = c == '>' ? 1 : -1;
            if (len > 0 && ops[len - 1].op == MOVE) ops[len - 1].arg += d;
            else ops[len++] = (Op){MOVE, d};
        } else if (c == '[') {
            stack[depth++] = (long)len;
            ops[len++] = (Op){OPEN, 0};
        } else if (c == ']') {
            long open = stack[--depth];
            ops[open].arg = (long)len;
            ops[len++] = (Op){CLOSE, open};
        } else if (c == '.') {
            ops[len++] = (Op){OUT, 0};
        }
    }
    unsigned char tape[30000] = {0};
    char out[256];
    size_t outlen = 0, ptr = 0;
    for (size_t pc = 0; pc < len; pc++) {
        Op o = ops[pc];
        switch (o.op) {
        case ADD: tape[ptr] = (unsigned char)(tape[ptr] + o.arg); break;
        case MOVE: ptr += o.arg; break;
        case OPEN: if (tape[ptr] == 0) pc = (size_t)o.arg; break;
        case CLOSE: if (tape[ptr] != 0) pc = (size_t)o.arg; break;
        case OUT: out[outlen++] = (char)tape[ptr]; break;
        }
    }
    fwrite(out, 1, outlen, stdout);
    free(ops);
    free(stack);
    return 0;
}
