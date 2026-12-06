---
title: A float literal is finite
message: '`{literal}` is too large for any float type'
fix: 'write a smaller exponent; `F64` holds values up to about `1.8e308`'
---

```buri fail code=float-too-large wrap=body
let x = 1e999;
```
