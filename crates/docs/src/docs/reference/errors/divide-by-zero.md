---
title: A divisor is never a literal zero
message: dividing by a literal zero always aborts
---

```buri fail code=divide-by-zero wrap=body
let half = 7 / 0;
```

An integer division by zero aborts the program, so a literal zero divisor is
an abort every time the line runs. The same goes for `%` and for the division
functions in `core/number` and `Duration.divide`.

Divide by the value you meant, or check for zero first. A divisor that's only
known at run time still aborts when it's zero.
