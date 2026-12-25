---
title: A platform's entry is filled, not called
message: '`{entry}` is the entry of the {platform} platform, and nothing calls it'
note: a platform declares its entries without a body; the program exports one of the same name, and the platform calls that
fix: import the host type instead, and export your own `{entry}`
---
# A platform's entry is filled, not called

```text
error: `main` is the entry of the native platform, and nothing calls it [entry-declaration-imported]
```

```buri
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    .Ok(())
}
```

To share code between an entry and its tests, move it into a helper function that takes `ctx`.

```buri fail code=entry-declaration-imported
from "native" import { main };
```
