---
title: An output enters through a function its binary exports
message: '{package} exports no `{entry}`'
fix: export `{entry}` from its `main.buri`, or point this output at a function it does export
reproduction: none
---
# An output enters through a function its binary exports

```text
error: //cmd/site exports no `mainForNode` [unknown-entry-function]
```

```buri role=entry
from "node" import { NodeHost };
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    .Ok(())
}

export fn mainForNode(host: NodeHost): Result<(), Str> {
    .Ok(())
}
```

```textproto schema=build
binary {
    outputs: [
        { platform: "web" },
        {
            platform: "node"
            entries: [{ name: "main", function: "mainForNode" }]
        },
    ]
}
```

An output without an `entries` field defaults to `main`.
