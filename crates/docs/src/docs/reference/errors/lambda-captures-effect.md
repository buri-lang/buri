---
title: A lambda may not capture an effect
message: a lambda may not capture `{name}`, which carries an effect
note: a lambda that could close over authority would make the capture rule meaningless
fix: thread the context through a `*Ctx` combinator, which passes it in as a parameter instead: `paths.mapCtx(ctx, fn(c, p) => fs.readText(c, p))`
---
# A lambda may not capture an effect

```text
error: a lambda may not capture `ctx`, which carries an effect [lambda-captures-effect]
```

```buri fail code=lambda-captures-effect
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };
# from "platform/effect" import { Allocator };

fn checkAll<C: Allocator + FileSystemRead>(ctx: C, paths: [Path]): [Bool] {
    paths.map(ctx, fn(p) => fs.exists(ctx, p))
}
```
