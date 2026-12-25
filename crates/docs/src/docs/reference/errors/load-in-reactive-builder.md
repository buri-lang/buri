---
title: A reactive builder is synchronous, so it may not `load`
message: a reactive builder may not `load` — `{builder}`'s body must be synchronous
fix: move the `load` onto the press or the route that reaches this subtree, and hand the builder what it loaded
---
# A reactive builder is synchronous, so it may not `load`

```text
error: a reactive builder may not `load` — `ui.computed`'s body must be synchronous [load-in-reactive-builder]
```

```buri fail code=load-in-reactive-builder
# from "core/lazy" import * as lazy;
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

fn page<C>(): Node<C> {
    ui.text({ content: .Const("page") })
}

// `computed` builds its subtree synchronously, so a `load` in it makes the
// builder answer a promise the renderer cannot render.
fn body<C>(): Node<C> {
    ui.computed(fn(_scope) => {
        let build = lazy.load(page);
        build()
    })
}
```

This applies to `ui.computed`, `ui.each`, `ui.rebuild`, and `shape.each`. Call `lazy.load` in an event handler or route match instead, then read the result from a signal.
