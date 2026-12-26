---
title: A private declaration is private to its module
message: {declaration} is private to its module
---
# A private declaration is private to its module

```text
error: field `0` of `Scope` is private to its module [private-to-module]
```

```buri fail code=private-to-module
# from "platform/effect" import { Scope };
# from "ui/signal" import { Signal };

fn peek(n: Signal<Int>): Int {
    n.get(Scope(0))
}
```

Add `export` to the declaration, or use a public constructor or method on the type. A struct with any private field cannot be constructed outside its module, though functional updates still work.
