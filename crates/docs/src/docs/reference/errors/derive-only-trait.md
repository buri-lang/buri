---
title: Some traits are derived, never implemented
message: `{trait}` is derived, not implemented
note: '{reason}'
fix: write `derive {trait} for {type};` instead
---
# Some traits are derived, never implemented

```text
error: `ToJson` is derived, not implemented [derive-only-trait]
```

```buri fail code=derive-only-trait
# from "core/json" import { Json, ToJson };
# from "platform/effect" import { Allocator };

struct Point {
    export x: Int,
    export y: Int,
}

impl ToJson for Point {
    fn toJson<C: Allocator>(self, ctx: C): Json {
        Json.Num("0")
    }
}
```

`ToJson`, `FromJson`, `Flags`, and `Index` are always derived. To encode a different JSON shape, convert the value to another type first.
