---
title: A list separates its elements with `,`
message: {construct} ends with `,`
fix: write {written} here
---
# A list separates its elements with `,`

```text
error: a match arm ends with `,` [missing-comma]
```

```buri fail code=missing-comma
fn pick(n: Int): Int {
  match (n) {
    1 => 1
    _ => 0,
  }
}
```

Run `buri lint --fix` to insert the missing comma automatically. Match arms with block bodies still require a trailing `,`.
