---
title: A recursive function called inside a contract must prove termination
message: '`{name}` is recursive and called from a contract without `recurses` and `terminates`'
fix: add `recurses (...)` and `terminates (...)` to `{name}`
---

```buri fail code=non-terminating-in-contract
fn count(n: Int): Int {
    if (n <= 0) { 0 } else { 1 + count(n - 1) }
}

fn check(n: Int): Int
    requires (count(n) >= 0)
{
    n
}
```
