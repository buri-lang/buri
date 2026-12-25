---
title: No type implements both an effect and a trait
message: `{type}` cannot implement both the effect `{effect}` and the trait `{trait}`
fix: split it in two: a type is either part of the world or part of your data
---
# No type implements both an effect and a trait

```text
error: `SilentOut` cannot implement both the effect `Stdout` and the trait `Show` [effect-and-trait]
```

```buri fail code=effect-and-trait
# from "core/order" import { Show };
# from "platform/effect" import { Allocator, IoError, Stdout };

struct SilentOut {}

impl Stdout for SilentOut {
    fn print(self, text: Template): Result<(), IoError> {
        .Ok(())
    }

    fn println(self, text: Template): Result<(), IoError> {
        .Ok(())
    }

    fn writeBytes(self, b: [U8]): Result<(), IoError> {
        .Ok(())
    }
}

impl Show for SilentOut {
    fn show<C: Allocator>(self, ctx: C): Str {
        "silent"
    }
}
```
