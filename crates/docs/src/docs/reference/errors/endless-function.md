---
title: A function has finitely many instantiations
message: '`{name}` needs endless instantiations: {growth}'
fix: '{fix}'
---
# A function has finitely many instantiations

```text
error: `nest` needs endless instantiations: `nest<T>` calls `nest<Option<T>>`, which calls `nest<Option<Option<T>>>`, and so on [endless-function]
```

```buri fail code=endless-function
fn nest<T>(x: T, n: Int): Int {
    if (n == 0) { 0 } else { nest(Option.Some(x), n - 1) + 1 }
}
```

Recursive generic calls must pass the same type parameters (or a permutation of them) instead of wrapping them in larger types.
