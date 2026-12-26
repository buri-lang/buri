---
title: A literal shift count fits the width
message: a shift by {count} always aborts
---

```buri fail code=shift-out-of-range
from "core/bits" import * as bits;

export fn byte(x: U8): U8 {
    bits.shiftLeftU8(x, 8)
}
```

Shift counts must be less than the value's bit width. Use a rotate if you want the count to wrap around.
