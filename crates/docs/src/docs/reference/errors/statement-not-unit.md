---
title: A statement's value is used or bound
message: 'this statement has type `{type}`, not `()`'
note: only an expression whose type is `()` may stand alone
fix: use the value, or delete the statement
---

```buri fail code=statement-not-unit role=test
test "counts" {
    let n = 1;
    n + 1;
}
```

Only a test source allows expression statements; elsewhere the error is
`statement-outside-test`.
