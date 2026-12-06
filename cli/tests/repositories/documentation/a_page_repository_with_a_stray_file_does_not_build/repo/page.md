# A stray file

A library and a file beside it that no rule lists.

```textproto file=lib/a/BUILD.buri
library {}
```

```buri file=lib/a/lib.buri
export fn a(): Int {
    1
}
```

```buri file=lib/a/stray.buri
export fn stray(): Int {
    2
}
```

A program beside it.

```textproto file=cmd/hello/BUILD.buri
binary {
    outputs: [{ platform: "native" }]
}
```

```buri file=cmd/hello/main.buri
from "native" import { NativeHost };

export fn main(host: NativeHost): Result<(), Str> {
    .Ok(())
}
```
