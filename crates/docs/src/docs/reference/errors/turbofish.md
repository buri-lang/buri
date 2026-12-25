---
title: Type arguments are written without `::`
message: type arguments in an expression are written without `::`
note: `::` was needed when `<` in expression position was always a comparison; it no longer is
fix: remove the `::`, as in `list.empty<Int>()`
---
# Type arguments are written without `::`

```text
error: type arguments in an expression are written without `::` [turbofish]
```

```buri fail code=turbofish
# from "core/list" import * as list;
fn empty(): [Int] {
  list.empty::<Int>()
}
```

Run `buri lint --fix` or use your editor's quick fix to remove `::`.
