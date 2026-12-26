---
title: A colour's alpha is a fraction from 0 to 1
message: a colour's alpha is {alpha}, and an alpha is a fraction from 0 to 1
fix: write an alpha between 0.0 and 1.0, or reach for `Opacity` to fade the whole element
---
# A colour's alpha is a fraction from 0 to 1

```text
error: a colour's alpha is 1.5, and an alpha is a fraction from 0 to 1 [alpha-out-of-range]
```

```buri fail code=alpha-out-of-range
# from "ui/style" import { Style };

// Half again as much of the colour as there is.
let ghost: Style = .Background(.Rgba(0, 0, 0, 1.5));
```

The compiler checks alpha values known at compile time in `Rgba` and `Color.alpha`. Runtime values pass unchecked.
