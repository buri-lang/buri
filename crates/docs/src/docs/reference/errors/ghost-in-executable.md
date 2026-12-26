---
title: 'Ghost fields cannot be read in executable code'
message: 'ghost field `{field}` cannot be read in executable code'
fix: 'move this read into a contract (`requires`, `ensures`, `invariant`) or a `ghost` field initializer'
---

```buri fail code=ghost-in-executable
struct Counter {
    value: Int,
    ghost seen: Int,
}

fn bad(c: Counter): Int {
    c.seen
}
```
