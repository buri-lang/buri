#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    size_t len = 0, cap = 0;
    char *s = NULL;
    for (long i = 0; i < 3000000; i++) {
        if (len + 2 > cap) { cap = cap ? cap * 2 : 64; s = realloc(s, cap); }
        memcpy(s + len, "ab", 2);
        len += 2;
    }
    printf("%zu\n", len);
    free(s);
    return 0;
}
