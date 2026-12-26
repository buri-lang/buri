---
title: A binding is given its value once
message: there is no assignment; a binding is given its value once, where it is declared
fix: bind the new value to a new name with `let`, or return it from the expression that computes it
---
# A binding is given its value once

```text
error: there is no assignment; a binding is given its value once, where it is declared [reassignment]
```

```buri fail code=reassignment
fn total(): Int {
  let n = 1;
  n = 2;
  n
}
```

To update a value across iterations, use recursion or a fold.
