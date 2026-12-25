---
title: A comparator over a primitive is already in `core/order`
severity: warning
message: this is `{comparator}`, written out
note: "`core/order` keeps one comparator per primitive — `order.int`, `order.float`, `order.bool`, `order.char`, `order.str` — and a comparator value is what `sortBy` and an `Ordered` impl both take"
fix: call `{comparator}` with the two operands, and delete the chain
---
```buri lint code=hand-rolled-comparator
# from "core/order" import { Order };

fn compareInts(left: Int, right: Int): Order {
    if (left < right) { .Less } else if (left > right) { .Greater } else { .Equal }
}
```

Use `order.reverse(cmp)` for descending sorts, and `Order.then(next)` for tie-breakers.

This rule skips:

- chains with `.Less` and `.Greater` swapped
- chains with a fourth branch, such as custom `NaN` ordering
- `Float` chains that check `==` first
- narrower integer types like `U8` or `I32`, which `order.int` does not accept
