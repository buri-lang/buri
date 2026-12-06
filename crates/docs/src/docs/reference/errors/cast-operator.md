---
title: There is no cast operator
message: there is no `as` cast
note: '`as` renames a name in an import, and nothing else'
---

A number converts through a method of its type, such as `.toU8()`. A widening
conversion is exact, and a narrowing one returns a `Result`, because not every
value fits.

```buri fail code=cast-operator
fn small(n: Int): U8 {
    n as U8
}
```
