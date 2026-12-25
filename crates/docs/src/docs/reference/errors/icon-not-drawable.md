---
title: An icon's artwork is written out, and holds only shapes
message: {problem}
fix: write the artwork out at the call site, and keep it to an `<svg>` and the shapes inside it
---
# An icon's artwork is written out, and holds only shapes

```text
error: an icon may hold only an `<svg>` and the shapes inside it, and this one holds a `<script>` [icon-not-drawable]
```

```buri fail code=icon-not-drawable
# from "ui/node" import * as ui;
# from "ui/node" import { Node };

// A picture that points somewhere else is not artwork this can draw.
fn logo<C>(): Node<C> {
    ui.image({
        source: .Const("<svg viewBox='0 0 24 24'><image href='/logo.png'/></svg>"),
        alt: .Decorative,
        styles: [],
    })
}
```

Decorative `<svg>` icons allow only `g`, `path`, `rect`, `circle`, `ellipse`, `line`, `polyline`, and `polygon` elements with drawing attributes. Write the SVG source as a literal at the call site or in a module-level `let`.
