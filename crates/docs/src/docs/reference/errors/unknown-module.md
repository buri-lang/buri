---
title: A module path names exactly one file
message: '{problem}'
---
# A module path names exactly one file

```text
error: there is no module "core/lists" [unknown-module]
```

```buri fail code=unknown-module
from "core/lists" import * as lists;
```

```buri fail code=unknown-module repo=cli/tests/example
from "native" import { NativeHost };
from "//lib/nope" import { Nope };

export fn main(host: NativeHost): Result<(), Str> {
    .Ok(())
}
```

```text
error: `//lib/money` has no lib/money/lib.buri, the file a library is rooted at [unknown-module]
 --> cmd/app/BUILD.buri:2:20
```

Each rule requires its root file: `main.buri` for a binary, `lib.buri` for a library, `tool.buri` for a tool, and `platform.buri` for a platform.
