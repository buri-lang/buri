---
title: '`old(...)` is legal only inside an `ensures` clause'
message: '`old(...)` is legal only inside an `ensures` clause'
fix: 'move `old(...)` into an `ensures` postcondition'
---

```buri fail code=old-outside-ensures
fn bad(x: Int): Int
    requires (old(x) >= 0)
{
    x
}
```
