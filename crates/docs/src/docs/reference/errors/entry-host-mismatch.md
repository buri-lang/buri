---
title: An entry takes the host of the platform it is built for
message: '`{entry}` takes {taken}, and the {platform} platform hands its entry a {wanted}'
---
# An entry takes the host of the platform it is built for

```text
error: `main` takes `NativeHost`, and the node platform hands its entry a `NodeHost` [entry-host-mismatch]
```

```buri fail code=entry-host-mismatch platform=node
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    .Ok(())
}
```

Take the host type for the target platform:

```buri
from "node" import { NodeHost };

export fn main(host: NodeHost): Result<(), Str> {
    .Ok(())
}
```

For multiple platforms, give each output its own entry function:

```textproto schema=build
binary {
    outputs: [
        { platform: "native", variant: "linux-arm64" },
        {
            platform: "node"
            entries: [{ name: "main", function: "mainForNode" }]
        },
    ]
}
```
