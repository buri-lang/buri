---
title: A value has the type its position expects
message: expected {expected}, found {found}
---
# A value has the type its position expects

```text
error: expected `I64`, found `I32` [type-mismatch]
  = expected: `I64`
  = actual: `I32`
```

```buri fail code=type-mismatch
fn widenByAccident(a: I32, b: I64): I64 {
    a + b
}
```

## Numbers don't convert on their own

Numeric types never convert implicitly. Use explicit conversions like `.toI64()` for widening or fallible narrowing methods that return `Result`, and annotate bare literals when needed (for example, `let x: U8 = 1`).

## Leading-dot variants

Leading-dot variants like `.Ok` infer their enum from the expected type. If the expected type is not an enum, the variant cannot resolve.
