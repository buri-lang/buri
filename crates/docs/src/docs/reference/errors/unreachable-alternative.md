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

The usual cause is a pattern in the wrong place, and dead text in an arm reads
as handled. An arm with no live alternative is an `unreachable-arm` instead.

An alternation nested in a constructor is checked the same way. After
`.Some(true) => 1`, the `true` in `.Some(true | false) => 2` is unreachable.
