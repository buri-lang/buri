---
title: There is no cast operator
message: there is no `as` cast
note: '`as` renames a name in an import, and nothing else'
---

Convert numbers with type methods such as `.toU8()`. Narrowing conversions return a `Result`.

```buri fail code=cast-operator
fn small(n: Int): U8 {
    n as U8
}
```
