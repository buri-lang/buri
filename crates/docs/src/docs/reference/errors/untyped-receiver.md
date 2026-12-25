---
title: A member is read from a value of known type
message: '`.{member}` needs a value whose type is known'
fix: annotate the value, as in `fn(q: Str) => ...` for a closure's parameter
---

```buri fail code=untyped-receiver
fn go(): Int {
    let size = fn(q) => q.length();
    size("four")
}
```
