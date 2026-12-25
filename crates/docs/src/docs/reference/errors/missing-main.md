---
title: A binary exports the entry its output fills
message: '{package} exports no `{entry}`'
fix: 'add `export fn {entry}(...)` to its `main.buri`, with the signature its platform declares'
reproduction: none
---
# A binary exports the entry its output fills

```text
error: //cmd/app exports no `main` [missing-main]
```

Export the entry function your platform expects (`main` for bundled platforms, or the custom `entry` name for a repository platform):

```buri
from "node" import { NodeHost };

export fn main(host: NodeHost): Result<(), Str> {
    .Ok(())
}
```
