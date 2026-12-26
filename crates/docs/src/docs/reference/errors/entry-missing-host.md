---
title: An entry takes its platform's host
message: "`{entry}` must take its platform's host"
note: the host is the platform's effects, one field each, and the program binds the ones it needs
---
# An entry takes its platform's host

```text
error: `main` must take its platform's host [entry-missing-host]
fix: take the platform's host and bind its fields:
     export fn main(host: NativeHost): Result<(), Str> {
         run(context { Allocator: host.alloc, Stdout: host.stdout })
     }
```

```buri fail code=entry-missing-host
export fn main(): Result<(), Str> {
    .Ok(())
}
```

Import `NativeHost`, `NodeHost`, or `WebHost` from `"native"`, `"node"`, or `"web"` and accept it as the entry parameter:

```buri
from "core/io" import * as io;
from "native" import { NativeHost };
from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    io.println(ctx, "hello").mapErr(fn(_e) => "could not write")
}
```
