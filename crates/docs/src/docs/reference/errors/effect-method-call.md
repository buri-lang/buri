---
title: An effect is performed through a function, not a method
message: '`{effect}` is an effect, so `{method}` is not called on a context'
label: called as a method
fix: 'call it through the module that wraps the effect: `io.println(ctx, text)`'
---
# An effect is performed through a function, not a method

```text
error: `Stdout` is an effect, so `println` is not called on a context [effect-method-call]
```

```buri fail code=effect-method-call wrap=body effects=Stdout
let _ = ctx.println("ready");
```

Pass the context to the module wrapper instead, such as `io.println(ctx, "hi")` or `fs.readText(ctx, p)`. Only standard library wrappers and `impl E for T` blocks call effect methods directly.
