---
title: A string hole holds a renderable value
message: '`{type}` cannot be interpolated'
note: a hole holds a primitive — `Int`, `Float`, `Bool`, `Char`, `Str` — or a value whose `Show` is derived
fix: render it first, for instance with `.show(ctx)`
---

```buri fail code=not-interpolatable
struct Point {
    export x: Int,
    export y: Int,
}

fn go(p: Point): Str {
    "the point is ${p}"
}
```

Add `derive Show for Point;` in `Point`'s module to interpolate it directly. For a hand-written `impl Show`, call `.show(ctx)` inside the hole:

```buri
# from "core/str" import * as str;
# from "platform/effect" import { Allocator };
#
# enum Suit {
#     Hearts,
#     Spades,
# }
#
# impl Show for Suit {
#     fn show<C: Allocator>(self, ctx: C): Str {
#         match (self) {
#             .Hearts => "hearts",
#             .Spades => "spades",
#         }
#     }
# }
#
fn describe<C: Allocator>(ctx: C, suit: Suit): Str {
    str.format(ctx, "the suit is ${suit.show(ctx)}")
}
```
