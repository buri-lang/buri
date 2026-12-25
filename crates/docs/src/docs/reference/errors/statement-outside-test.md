---
title: An expression statement is legal only in a test
message: an expression statement is legal only in a test source
note: a block is `let`s followed by a result expression
fix: bind its `()`: `let () = ...;`, or make it the block's result expression
---
# An expression statement is legal only in a test

```text
error: an expression statement is legal only in a test source [statement-outside-test]
```

```buri fail code=statement-outside-test wrap=body effects=Stdout,Allocator
io.println(ctx, "ready");
```

Only test files allow bare `()` statements such as `assert.equal(...)`. Outside tests, call `.ignore()` on a `Result` before binding it to `let () = ...;`:

```buri role=entry
# from "core/io" import * as io;
# from "native" import { NativeHost };
# from "platform/effect" import { Allocator, Stdout };

export fn main(host: NativeHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Stdout: host.stdout,
    };
    let () = io.println(ctx, "ready").ignore();
    .Ok(())
}
```
