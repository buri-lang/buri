---
title: Type arguments qualify a function, not a value
message: explicit type arguments qualify a function or a call
fix: attach the type arguments to the call, as in `{function}<Str>(x)`
---
# Type arguments qualify a function, not a value

```text
error: explicit type arguments qualify a function or a call [type-arguments-on-value]
```

```buri fail code=type-arguments-on-value
fn f(a: Int, c: Int): Bool {
    a<Int>(c)
}
```

Buri does not chain comparisons, so `a < b > c` parses as type arguments. Write `a < b && b > c` instead.
