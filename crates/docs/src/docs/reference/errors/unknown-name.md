---
title: Every name resolves to a declaration
message: there is nothing named `{name}` in scope
---
# Every name resolves to a declaration

```text
error: there is nothing named `duoble` in scope [unknown-name]
```

```buri fail code=unknown-name
fn twice(n: Int): Int {
    duoble(n)
}
```

```buri fail code=unknown-name
fn root(x: Float): Float {
    sqrt(x)
}
```

A module sees only what it declares, what its own imports name, and the
prelude, which is why the suggestion is trustworthy.
`buri docs reference/standard-library` lists what the prelude holds.
