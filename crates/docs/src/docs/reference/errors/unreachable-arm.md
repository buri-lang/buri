---
title: Every arm must be reachable
message: this arm is unreachable
note: the arms before it already cover everything it matches
fix: delete it, or move it above the arm that subsumes it
---
# Every arm must be reachable

```text
error: this arm is unreachable [unreachable-arm]
```

```buri fail code=unreachable-arm
fn describe(o: Option<Int>): Int {
    match (o) {
        anything => 1,
        .None => 0,
    }
}
```

Guarded arms never make later arms unreachable because their guards can fail.
