---
title: Contract expressions must be pure
message: 'contract expressions cannot use `ctx` or call effectful functions'
fix: move the effectful call outside the contract, or pass its result as a parameter
---

```buri fail code=effect-in-contract
from "platform/effect" import { Clock };

fn check<C: Clock>(ctx: C, n: Int): Int
    requires (ctx == ctx)
{
    n
}
```
