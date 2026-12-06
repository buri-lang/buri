#include <stdio.h>
#include <stdlib.h>
#include <string.h>

int main(void) {
    size_t len = 0, cap = 0;
    char *s = NULL, digits[24];
    for (long i = 0; i < 1000000; i++) {
        int n = snprintf(digits, sizeof digits, "%ld", i);
        if (len + n > cap) { cap = cap ? cap * 2 : 64; s = realloc(s, cap); }
        memcpy(s + len, digits, n);
        len += n;
    }
    printf("%zu\n", len);
    free(s);
    return 0;
}
