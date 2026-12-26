---
title: A call resolves to a concrete type
message: '{function} is called at a type nothing determines'
fix: annotate the call with type arguments, as in `f<Str>(x)`
---

```buri fail code=undetermined-type
from "core/list" import * as list;

export fn go(): Int {
    let nothing = list.empty();
    7
}
```

Pass explicit type arguments (such as `list.empty<Int>()`) or annotate the binding where you use the result.
