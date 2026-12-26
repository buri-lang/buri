---
title: A method called on a value takes `self`
message: '`{name}` takes no `self`, so it is not called on a value'
fix: give `{name}` a `self` parameter, or call it without a receiver
---

```buri fail code=method-without-self
trait Make {
    fn make(): Int;
}

fn go<T: Make>(t: T): Int {
    t.make()
}
```

Call a trait function without `self` through its module instead, such as `number.maxValue<U8>()`.
