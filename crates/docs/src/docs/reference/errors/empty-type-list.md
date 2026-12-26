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

`buri lint --fix` and the editor quick fix remove `<>`.
