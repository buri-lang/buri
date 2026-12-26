---
title: A `match` covers every case
message: this `match` does not cover `{witness}`
label: not covered
---
# A `match` covers every case

```text
error: this `match` does not cover `.Empty` [match-not-exhaustive]
```

```buri fail code=match-not-exhaustive
enum Shape {
    Circle(Int),
    Square(Int),
    Empty,
}

fn describe(s: Shape): Int {
    match (s) {
        .Circle(r) => r,
        .Square(n) => n,
    }
}
```

Add an arm for the missing case, or add a `_` arm to match all remaining cases.
