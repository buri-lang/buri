---
title: A list in angle brackets holds one type or more
message: a {list} holds one type or more
fix: drop the `<>`
---
# A list in angle brackets holds one type or more

```text
error: a type argument list holds one type or more [empty-type-list]
```

```buri fail code=empty-type-list
fn same<T>(x: T): T {
  x
}

fn one(): Int {
  same<>(1)
}
```

A generic parameter list, and the type arguments written to a type or a
call, name at least one type. A type or function that takes none is written
without the angle brackets: `same(1)`, `fn one(): Int`, `Int`. An editor's
quick fix and `buri lint --fix` both drop the `<>`.
