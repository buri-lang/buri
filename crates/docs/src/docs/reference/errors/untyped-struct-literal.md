---
title: An untyped literal needs an expected type
message: nothing here says what this literal builds
note: a `{{ ... }}` with no type in front of it is given one by what it is checked against, and that is the only place it looks
---
# An untyped literal needs an expected type

```text
error: nothing here says what this literal builds [untyped-struct-literal]
```

```buri fail code=untyped-struct-literal
struct World {
    export hi: Str,
}

fn build(): Int {
    let w = { hi: "hi" };
    w.hi.length()
}
```

Write the struct name before `{` (`World { hi: "hi" }`) or annotate the binding (`let w: World = { hi: "hi" };`). Shorthand-first literals like `World { hi, hello }` always require the type name.
