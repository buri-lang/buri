---
title: `if` is an expression, so it needs an `else`
message: `if` requires an `else` branch
note: `if` is an expression, so both branches must produce a value of the same type
fix: add `else {{ ... }}`; an `if` is an expression, so it has a value either way
---
# `if` is an expression, so it needs an `else`

```text
error: `if` requires an `else` branch [missing-else]
```

```buri fail code=missing-else
fn sign(n: Int): Int {
  let label = if (n > 0) { 1 };
  label
}
```
