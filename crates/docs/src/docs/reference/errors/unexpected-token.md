---
title: The grammar expected something else here
message: expected {expected}, found {found}
---
# The grammar expected something else here

```text
error: expected a declaration, found `1` [unexpected-token]
```

```buri fail code=unexpected-token
fn one(): Int {
  1
}

1
```
