---
title: Every type can be built
message: '`{name}` can never be built: {reason}'
fix: '{fix}'
---
# Every type can be built

```text
error: `Loop` can never be built: it always contains another `Loop` (through `next`) [unconstructible-type]
```

```buri fail code=unconstructible-type
struct Loop {
    next: Loop,
}
```

Break the cycle with an `Option` field or a base variant. Empty enums and mutually recursive types without a base case also fail:

```buri fail code=unconstructible-type
enum Never {}

enum Ping {
    Ping(Pong),
}

enum Pong {
    Pong(Ping),
}
```

If a function cannot fail, return the value directly instead of a `Result` with an empty error type.
