---
title: Static verification could not prove a contract obligation
message: 'could not prove {obligation}'
fix: strengthen a `requires` clause, add a guard (`if`/`match`), or check the bounds
reproduction: none
---
# Static verification could not prove a contract obligation

`buri verify` and `buri build --release` check every `requires`, `ensures`, `invariant`, `recurses`, `terminates`, and integer division obligation statically.

```buri
fn bad(xs: [Int], i: Int): Int {
    // Fails `buri verify`: `0 <= i && i < xs.length()` is not proven.
    xs.at(i)
}
```

Guard the access or declare the precondition:

```buri
fn good(xs: [Int], i: Int): Int
    requires (0 <= i && i < xs.length())
{
    xs.at(i)
}
```
