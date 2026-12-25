---
title: Every `ignore` of a `Result` is reported
severity: warning
message: this discards a `Result`
note: "`ignore` is the one way to drop a `Result`, so every place a failure is deliberately unhandled is one of these"
fix: handle the error with `match`, propagate it with `?`, or keep `ignore` if dropping it is deliberate
---
```buri lint code=ignored-result
# from "core/io" import * as io;
# from "platform/effect" import { Stdout };

fn say<C: Stdout>(ctx: C, line: Str): () {
    io.println(ctx, line).ignore()
}
```

A bare `Result` statement or `let _ = ...` is already a `result-discarded` type error. `Stdout` and `Stderr` return `Result<(), IoError>`, so ignored prints trigger this rule too.

Writing out the drop as a `match` triggers `hand-rolled-ignore` instead:

```buri lint code=hand-rolled-ignore
# from "core/io" import * as io;
# from "platform/effect" import { Stdout };

fn say<C: Stdout>(ctx: C, line: Str): () {
    match (io.println(ctx, line)) {
        .Ok(_written) => (),
        .Err(_error) => (),
    }
}
```
