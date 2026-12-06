---
title: A module namespace is not a value
message: '`{name}` is a module namespace, not a value'
---

A namespace import such as `import * as io` names a module, not a value. Reach
a value through it, as in `io.println`.

```buri fail code=namespace-not-value
from "core/io" import * as io;

fn go(): Int {
    let a = io;
    1
}
```
