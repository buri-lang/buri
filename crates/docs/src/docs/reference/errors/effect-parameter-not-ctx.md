---
title: An effect-carrying parameter is `self` or `ctx`
message: `{name}` carries an effect, so it must be named `ctx`
---
# An effect-carrying parameter is `self` or `ctx`

```text
error: `handle` carries an effect, so it must be named `ctx` [effect-parameter-not-ctx]
```

Rename `handle` to `ctx` and put it first, or remove the effect bound if the parameter is plain data.

```buri fail code=effect-parameter-not-ctx
# from "core/fs" import * as fs;
# from "core/fs" import { FileSystemRead, Path };

fn sneaky<C: FileSystemRead>(a: Int, handle: C, at: Path): Bool {
    fs.exists(handle, at)
}
```
