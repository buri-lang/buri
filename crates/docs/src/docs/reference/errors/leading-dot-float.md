---
title: A float literal starts with a digit
message: a float literal starts with a digit, so `.` then a number is not one
fix: write `{literal}`
---

```buri fail code=leading-dot-float
fn half(): Float {
    .5
}
```
