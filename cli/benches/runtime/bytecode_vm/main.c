#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

enum { HALT, PUSH, LOAD, STORE, ADD, SUB, MUL, MOD, LT, JMP, JZ, CALL, RET };

/* fib(32), recursive: main at 0, fib at 6 */
static const int64_t FIB[] = {1, 32, 11, 6, 1, 0, 2, 0, 1, 2, 8, 10, 16, 2, 0, 12, 2, 0, 1, 1, 5, 11, 6, 1, 2, 0, 1, 2, 5, 11, 6, 1, 4, 12};
/* sum of i*i % 7 for i below 30,000,000 */
static const int64_t LOOP[] = {1, 0, 1, 0, 2, 0, 1, 30000000, 8, 10, 33, 2, 1, 2, 0, 2, 0, 6, 1, 7, 7, 4, 3, 1, 2, 0, 1, 1, 4, 3, 0, 9, 4, 2, 1, 0};

typedef struct { int64_t ret, fp; } Frame;

static int64_t run(const int64_t *code) {
    int64_t *stack = malloc(sizeof(int64_t) * 65536);
    Frame *frames = malloc(sizeof(Frame) * 65536);
    int64_t sp = 0, fp = 0, pc = 0, nframes = 0;
    for (;;) {
        switch (code[pc]) {
        case HALT: { int64_t v = stack[sp - 1]; free(stack); free(frames); return v; }
        case PUSH: stack[sp++] = code[pc + 1]; pc += 2; break;
        case LOAD: stack[sp++] = stack[fp + code[pc + 1]]; pc += 2; break;
        case STORE: stack[fp + code[pc + 1]] = stack[--sp]; pc += 2; break;
        case ADD: sp--; stack[sp - 1] += stack[sp]; pc++; break;
        case SUB: sp--; stack[sp - 1] -= stack[sp]; pc++; break;
        case MUL: sp--; stack[sp - 1] *= stack[sp]; pc++; break;
        case MOD: sp--; stack[sp - 1] %= stack[sp]; pc++; break;
        case LT: sp--; stack[sp - 1] = stack[sp - 1] < stack[sp]; pc++; break;
        case JMP: pc = code[pc + 1]; break;
        case JZ: pc = stack[--sp] == 0 ? code[pc + 1] : pc + 2; break;
        case CALL:
            frames[nframes++] = (Frame){pc + 3, fp};
            fp = sp - code[pc + 2];
            pc = code[pc + 1];
            break;
        case RET: {
            int64_t v = stack[sp - 1];
            sp = fp;
            Frame f = frames[--nframes];
            pc = f.ret;
            fp = f.fp;
            stack[sp++] = v;
            break;
        }
        }
    }
}

int main(void) {
    printf("%lld\n", (long long)run(FIB));
    printf("%lld\n", (long long)run(LOOP));
    return 0;
}
