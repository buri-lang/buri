---
title: A type has finitely many instantiations
message: '`{name}` needs endless instantiations: {growth}'
fix: '{fix}'
---
# A type has finitely many instantiations

```text
error: `Grow` needs endless instantiations: `Grow<T>` contains `Grow<Option<T>>`, which contains `Grow<Option<Option<T>>>`, and so on [endless-type]
```

```buri fail code=endless-type
enum Grow<T> {
    Deeper(Grow<Option<T>>),
    Here(T),
}
```

A recursive generic type must pass its own type parameters unchanged, such as `List<T>` holding `List<T>`. Reordering them is also allowed, such as `Pair<B, A>` inside `Pair<A, B>`.
