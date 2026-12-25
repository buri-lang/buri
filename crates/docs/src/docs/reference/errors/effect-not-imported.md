---
title: A context binding names an effect this file imports
message: `{name}` is an effect, but this file does not import it
fix: import it: `{import}`
---
# A context binding names an effect this file imports

```text
error: `Allocator` is an effect, but this file does not import it [effect-not-imported]
```

```buri fail code=effect-not-imported
# from "core/io" import * as io;
# from "native" import { NativeHost };
from "platform/effect" import { Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let _ = io.println(ctx, "ready").ignore();
    .Ok(())
}
```

Import every effect you bind in a `context`, even when the value comes from `host`.
