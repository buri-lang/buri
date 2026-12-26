---
title: A labelled stack has a role
message: a `stack` with a `label` takes a `role`, because a name has to name something a reader is told about
fix: give the stack a `role`, or drop the `label`
---
# A labelled stack has a role

```text
error: a `stack` with a `label` takes a `role`, because a name has to name something a reader is told about [label-without-role]
```

```buri fail code=label-without-role
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

// A plain box isn't announced, so its name never is either.
fn chart<C>(bars: [Node<C>]): Node<C> {
    ui.stack({
        styles: [.Layout(.Layers)],
        children: bars,
        label: .Some(.Const("Value over the past year, from 12 to 40")),
    })
}
```

Add a `role`:

```buri
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

fn chart<C>(bars: [Node<C>]): Node<C> {
    ui.stack({
        styles: [.Layout(.Layers)],
        children: bars,
        role: .Some(.Group),
        label: .Some(.Const("Value over the past year, from 12 to 40")),
    })
}
```

Decorative stacks cannot take a `label` or `role` (see [`decorative-with-role`](decorative-with-role.md)).
