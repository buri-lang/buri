---
title: '`return` is legal only inside an `ensures` clause'
message: '`return` is legal only inside an `ensures` clause'
fix: Buri blocks return their last expression; remove `return` outside `ensures`
---

```buri fail code=return-outside-ensures
fn bad(n: Int): Int {
    return
}
```
