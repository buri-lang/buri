---
title: A block comment is closed
message: unterminated block comment
fix: close it with `*/`; block comments nest, so each `/*` needs one
---
# A block comment is closed

```text
error: unterminated block comment [unterminated-comment]
```

```buri fail code=unterminated-comment
/* opened and never closed
export fn area(side: Int): Int { side * side }
```

The error points to the opening `/*` that lacks a matching `*/`.
