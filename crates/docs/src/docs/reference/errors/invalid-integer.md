---
title: An integer's digits match its base prefix
message: '`{literal}` is not a valid base-{radix} integer'
fix: use only digits base-{radix} admits
---

```buri fail code=invalid-integer wrap=body
let n = 0b12;
```
