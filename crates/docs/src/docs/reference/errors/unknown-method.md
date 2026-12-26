---
title: A method is one its type declares
message: `{type}` has no method `{method}`
fix: check the spelling, or declare it in `impl {type} {{ ... }}` in that type's own module
---
# A method is one its type declares

```text
error: `Square` has no method `area` [unknown-method]
```

```buri fail code=unknown-method use=errors wrap=body
let _ = io.println(ctx, "${Square { side: 3 }.perimeter()}").ignore();
```

```buri fail code=unknown-method use=errors wrap=body
let greeting = "hello";
let _ = io.println(ctx, "${greeting.len()}").ignore();
```

Only the module that defines a type can add methods to it.
