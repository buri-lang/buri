---
title: A `.Variant` needs a known expected type
message: `.{variant}` needs a known expected type
fix: write the qualified form, as in `Option.{variant}(...)`, or annotate what this value is being used as
---
# A `.Variant` needs a known expected type

```text
error: `.Some` needs a known expected type [untyped-variant]
```

```buri fail code=untyped-variant
fn mystery(): Int {
    let v = .Some(3);
    match (v) {
        .Some(n) => n,
        .None => 0,
    }
}
```

Shorthand `.Variant` syntax requires an expected enum type from the surrounding context. Unannotated `let` bindings and untyped closure returns do not supply one.
