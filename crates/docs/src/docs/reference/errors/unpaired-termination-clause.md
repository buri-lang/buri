---
title: '`recurses` and `terminates` must appear together'
message: '`{have}` requires a matching `{missing}` clause on the same function'
fix: add `{missing} (...)` beside `{have} (...)`
---

```buri fail code=unpaired-termination-clause
fn down(n: Int): Int
    recurses (n decreases)
{
    if (n <= 0) { 0 } else { down(n - 1) }
}
```
