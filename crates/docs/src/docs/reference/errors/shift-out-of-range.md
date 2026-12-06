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

A shift moves bits within the value's width, so its count runs from zero to
one less than the width. Any other count aborts, so a literal one aborts every
time the line runs. A rotate takes any count, since it wraps around the width.
