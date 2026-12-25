---
title: A token the grammar has no use for
message: unexpected {found}
fix: delete it
---
# A token the grammar has no use for

```text
error: unexpected `@` [stray-token]
```

```buri fail code=stray-token
fn add(left: Int, right: Int): Int {
  left + right
}

fn four(): Int {
  add @(2, 2)
}
```

`buri lint --fix` and the editor quick fix remove it.
