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

Check the spelling or import the name into this module. See `buri docs reference/standard-library` for names available in the prelude.
