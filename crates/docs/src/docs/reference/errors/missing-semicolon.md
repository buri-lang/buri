---
title: A declaration ends with `;`
message: {construct} ends with `;`
fix: write {written} here
---
# A declaration ends with `;`

```text
error: a type alias ends with `;` [missing-semicolon]
```

```buri fail code=missing-semicolon
type Meters = Float

fn zero(): Meters {
  0.0
}
```

Declarations that do not end with `}` require `;` (`let`, `type`, `derive`, imports, and tuple structs). `buri lint --fix` and the editor quick fix insert it.
