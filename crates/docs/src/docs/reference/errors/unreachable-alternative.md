---
title: Every alternative of an or-pattern must be reachable
message: this alternative is unreachable
note: {why}
fix: delete this alternative
---
# Every alternative of an or-pattern must be reachable

```text
error: this alternative is unreachable [unreachable-alternative]
```

```buri fail code=unreachable-alternative
enum Hello {
    World,
    Now(Bool),
}

fn greeting(h: Hello): Str {
    match (h) {
        .Now(_) => "hello world",
        .Now(_) | .World => "now",
    }
}
```

This also applies to nested alternatives, such as `true` in `.Some(true | false)` after `.Some(true)`. If the entire arm is dead, Buri reports `unreachable-arm` instead.
