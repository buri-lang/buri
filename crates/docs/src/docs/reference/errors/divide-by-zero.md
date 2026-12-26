---
title: A divisor is never a literal zero
message: dividing by a literal zero always aborts
---

```buri fail code=divide-by-zero wrap=body
let half = 7 / 0;
```

This also applies to `%`, the division functions in `core/number`, and `Duration.divide`. Check for zero before dividing if the divisor comes from runtime input.
