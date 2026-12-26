---
title: Every delimiter a construct opens is closed
message: this {construct} is missing its closing {token}
fix: write {written} here
---
# Every delimiter a construct opens is closed

```text
error: this `match` is missing its closing `}` [unclosed-delimiter]
```

```buri fail code=unclosed-delimiter
fn seeds(): [Int] {
  [1, 2, 3
}
```

Close the delimiter first, since the compiler suppresses further errors inside an unclosed block.
