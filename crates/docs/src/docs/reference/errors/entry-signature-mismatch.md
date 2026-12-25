---
title: An entry has the signature its platform declares
message: '`{entry}` must {requirement}'
---
# An entry has the signature its platform declares

```text
error: `main` must declare no generic parameters [entry-signature-mismatch]
```

Match the entry signature declared in your platform's `platform.buri`:

| Platform | The entry |
|---|---|
| `native` | `fn main(host: NativeHost): Result<(), Str>` |
| `node` | `fn main(host: NodeHost): Result<(), Str>` |
| `web` | `fn main(host: WebHost): Result<(), Str>` |
| `//platform/<name>` | the signature its `platform.buri` declares |

```buri fail code=entry-signature-mismatch
from "native" import { NativeHost };

export fn main<T>(host: NativeHost): Result<(), Str> {
    .Ok(())
}
```
