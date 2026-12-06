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

That function is `order.int`, character for character, and so is the chain
that asks `left == right` first. Hand-written comparators
tend to multiply, and the `Float` one usually disagrees with the others about
`NaN`. `core/order` has the whole set:

- `order.int(a, b)`, `order.float(a, b)`, `order.bool(a, b)` with `false` below
  `true`, `order.char(a, b)` by scalar value, and `order.str(a, b)`, which is
  `a.compare(b)`.
- `order.reverse(cmp)` flips any of them for a descending sort.
- `Order.then(next)` chains a tie-break, and `Order.flip`, `Order.isLess` and
  `Order.isEqual` read a result back.

`a.compare(b)` is the method and `order.int(a, b)` the free function. Both
answer an `Order`, but `sortBy` wants the free function, and for `Int`, `Bool`,
`Float` and `Char` it only lives in `core/order`.

The rule doesn't fire on:

- the chain with `.Less` and `.Greater` swapped, which is a reversed order
  (`order.reverse` says it better);
- a chain with a fourth branch, such as a float order that sorts `NaN` on
  purpose;
- a float chain that asks `==` first, since `NaN` falls through to its last
  branch;
- types without an exact comparator, like `U8` or `I32`, since `order.int`
  takes an `Int`.
