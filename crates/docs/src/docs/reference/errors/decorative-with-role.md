---
title: A decorative stack has no role
message: a `stack` that is decorative takes no `role`, because a hidden element has nothing to announce
fix: drop the `role`, or the `isDecorative`
---
# A decorative stack has no role

```text
error: a `stack` that is decorative takes no `role`, because a hidden element has nothing to announce [decorative-with-role]
```

```buri fail code=decorative-with-role
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

// A list nobody is told about is not a list.
fn crumbs<C>(): Node<C> {
    ui.stack({
        styles: [],
        children: [ui.text({ content: .Const("/") })],
        role: .Some(.List),
        isDecorative: .Some(true),
    })
}
```

Wrap the decorative part in its own nested stack inside the element that carries the role:

```buri
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

fn crumb<C>(name: Str): Node<C> {
    ui.stack({
        styles: [.Layout(.Row)],
        children: [
            ui.text({ content: .Const(name) }),
            ui.stack({
                styles: [],
                children: [ui.text({ content: .Const("/") })],
                isDecorative: .Some(true),
            }),
        ],
        role: .Some(.ListItem),
    })
}
```

Pass statically known values for both fields so the compiler can verify they do not conflict.
