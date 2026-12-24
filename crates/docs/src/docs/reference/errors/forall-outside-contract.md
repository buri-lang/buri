---
title: '`forall` is legal only inside a contract clause'
message: '`forall` is legal only inside a contract clause'
fix: use `xs.all(...)` in executable code, or move `forall` into `requires`, `ensures`, or `invariant`
---

```buri fail code=forall-outside-contract
fn bad(xs: [Int]): Bool {
    forall (i: Int) (0 <= i && i < xs.length() => xs.at(i) >= 0)
}
```
