# User interfaces

The `ui/*` modules provide Buri's reactive signals, UI tree constructors, styles, and themes.

They ship with [the standard library](../reference/standard-library.md) and need no `dependencies` entry. `platform/effect` declares `Watch`, `Ui`, and `Scope`. `ui/signal` provides `Signal<T>`, `signal`, and `watch`. `ui/prop` provides `Prop<T>` and `memo`. `platform/effect/testing` provides test doubles (`headless()`, `observer()`), `render`, and `snapshot`.

The JS backend implements `Ui` and `Watch` for platforms like `web` (`host.ui`, `host.watch`). Native targets run them in tests only.

A `Signal<T>` handle is plain data. Reading or writing it requires authority from `ctx`, so an event handler captures the signal and takes `ctx` as a parameter:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

/// The lambda captures the handle. The authority arrives as `c`.
export fn addOne<C: Ui>(clicks: Signal<Int>): Node<C> {
    ui.button({
        label: .Const("add one"),
        styles: [],
        onPress: .Some(fn(c) => { clicks.update(c, fn(n) => n + 1) }),
    })
}
```

| Operation | Cost |
|---|---|
| `signal(ctx, v)` | O(1) |
| `get` | O(1) outside a computation; O(k) inside one to deduplicate edges |
| `set`, `update` | O(n) to compare values, then O(d) across downstream subscribers if changed |
| `memo(ctx, f)` | O(1) to declare; runs lazily when read and recomputes only when dependencies change |
| `watch(ctx, f)` | Runs immediately, then once per batch when a dependency changes |

Dependency tracking runs fresh on every execution. A read inside an `if` subscribes only to the branch taken. Writing a value equal to the current one (using `Equal` or field-by-field comparison) triggers no updates.

## Derived values

A `Scope` grants `Watch` and `Allocator`, so a derived closure can map, filter, sort, or format data without needing a context from its enclosing function:

```buri
from "core/str" import * as str;
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

fn isEven(value: Int): Bool {
    value % 2 == 0
}

/// Filters a signal on each write and reconciles surviving rows by key.
export fn evens<C>(xs: Signal<[Int]>): Node<C> {
    ui.each(
        .Computed(fn(scope) => xs.get(scope).filter(scope, isEven)),
        fn(x) => "${x}",
        fn(c, x, index) => {
            ui.text({ content: .Computed(fn(s) => str.format(s, "${x}")) })
        },
    )
}
```

Derived closures cannot write signals. Calling `set` or `update` inside one fails to compile because `Scope` does not grant `Ui`. `Scope` allocates like a normal allocator and reclaims derived values when no references remain.

## The tree

`ui/node` defines `Node<C>`, `Role`, tree constructors, and `mount`. `ui/style` controls layout and appearance. Run `buri docs ui/node` and `buri docs ui/style` for the full API reference.

Two rules shape the tree API:

- Roles express semantics (`role: .Some(.List)`), and styles express layout (`.Layout(.Row)`).
- Required accessibility metadata is a required parameter (`alt` on `image`, `dest` on `link`, `label` on `field` and `toggle`).

Use `.Decorative` for icons whose meaning comes from surrounding text or a parent button:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// A check, as an icon set ships one: `currentColor` where the stroke goes.
let check: Str =
    "<svg viewBox='0 0 24 24' stroke='currentColor'><path d='M20 6 9 17l-5-5'/></svg>";

/// It paints in whatever colour the thing around it is painting in.
export fn saved<C>(): Node<C> {
    ui.image({
        source: .Const(check),
        alt: .Decorative,
        styles: [.Width(.Px(16)), .Height(.Px(16))],
    })
}
```

A `.Decorative` image inlines its `<svg>` so `currentColor` follows the element's `Foreground`. The compiler checks inline SVG literals and rejects scripts or external references (`icon-not-drawable`). An `.AccessibilityText` image renders as a standalone image source.

### Drawings

Use `ui.drawing` with typed shapes from `ui/shape` for data-driven graphics:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/shape" import * as shape;

export fn sparkline<C>(): Node<C> {
    ui.drawing({
        alt: .AccessibilityText("Sales this week"),
        size: .Const((100.0, 40.0)),
        styles: [.Width(.Px(200)), .Height(.Px(80))],
        shapes: [
            shape.path({
                segments: .Const([
                    .MoveTo(0.0, 32.0),
                    .LineTo(50.0, 6.0),
                    .LineTo(100.0, 10.0),
                ]),
                stroke: .Some(.Const(.Inherit)),
                strokeWidth: .Some(.Const(2.0)),
            }),
        ],
    })
}
```

`size` defines the drawing's coordinate space, which scales to its styled box. Shapes paint in list order. `fill` and `stroke` accept any `Color` (including `.Inherit` and design tokens), and every prop supports `.Cell` or `.Computed` for in-place updates.

Use `shape.each` for keyed shape lists and `shape.group` to offset child shapes:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/prop" import { Prop };
from "ui/shape" import * as shape;

export fn bars<C>(totals: Prop<[Float]>): Node<C> {
    ui.drawing({
        alt: .AccessibilityText("Sales by month"),
        size: .Const((30.0, 40.0)),
        styles: [.Width(.Px(150)), .Height(.Px(200))],
        shapes: [
            shape.each(totals, fn(t) => "${t}", fn(_c, t, i) => {
                shape.group({
                    offset: .Some(.Computed(fn(s) => (i.read(s).toF64() * 10.0, 0.0))),
                    shapes: [
                        shape.rect({
                            at: .Const((1.0, 40.0 - t)),
                            size: .Const((8.0, t)),
                            fill: .Some(.Const(.Inherit)),
                        }),
                        shape.circle({
                            center: .Const((5.0, 40.0 - t)),
                            radius: .Const(2.0),
                            fill: .Some(.Const(.Inherit)),
                        }),
                    ],
                })
            }),
        ],
    })
}
```

When the list changes, keyed rows move in place and their `Prop<Int>` index updates automatically.

Use `shape.text` for plain-text labels centered on `x` with baseline at `y`:

```buri
from "ui/prop" import { Prop };
from "ui/shape" import * as shape;
from "ui/shape" import { Shape };

fn month<C>(name: Str, i: Prop<Int>): Shape<C> {
    shape.text({
        at: .Computed(fn(s) => (i.read(s).toF64() * 10.0 + 5.0, 47.0)),
        content: .Const(name),
    })
}
```

Giving a `shape.rect` a `label` adds it to the focus order and enables `onFocus`:

```buri
from "core/str" import * as str;
from "platform/effect" import { Ui };
from "ui/shape" import * as shape;
from "ui/shape" import { Shape };
from "ui/signal" import { Signal };

fn bar<C: Ui>(name: Str, total: Float, picked: Signal<Str>): Shape<C> {
    shape.rect({
        at: .Const((1.0, 40.0 - total)),
        size: .Const((8.0, total)),
        fill: .Some(.Const(.Inherit)),
        label: .Some(.Computed(fn(s) => str.format(s, "${name}: ${total}"))),
        onFocus: .Some(fn(c, now) => picked.set(c, if (now) { name } else { "" })),
    })
}
```

Pointer handlers on `ui.drawing` report coordinates in the drawing's own `size` units:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

fn readout<C: Ui>(pointerX: Signal<Float>): Node<C> {
    ui.drawing({
        alt: .AccessibilityText("Visitors over the last 30 days"),
        size: .Const((100.0, 40.0)),
        styles: [.Width(.Full), .Height(.Px(160))],
        shapes: [],
        onPointerMove: .Some(fn(c, at) => pointerX.set(c, at.x)),
    })
}
```

### Accessibility attributes

A `stack` accepts `isDecorative` to hide a subtree from screen readers and `isCurrent` to mark the active step or page:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn breadcrumb<C>(): Node<C> {
    ui.stack({
        styles: [.Layout(.Row), .Gap(.Px(6))],
        children: [
            ui.link({
                dest: .Const("/"),
                styles: [],
                children: [ui.text({ content: .Const("Home") })],
            }),
            ui.stack({
                styles: [],
                children: [ui.text({ content: .Const("/") })],
                isDecorative: .Some(true),
            }),
            ui.stack({
                styles: [],
                children: [ui.text({ content: .Const("Reports") })],
                isCurrent: .Some(.Const(true)),
            }),
        ],
        role: .Some(.Navigation),
    })
}
```

A decorative stack cannot also carry a `role` ([`decorative-with-role`](../reference/errors/decorative-with-role.md)). Tests inspect screen-reader output with `spoken()` and `isCurrent(name)`:

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui };
from "platform/effect/testing" import { headless, render };
from "ui/node" import * as ui;

test "the separator is drawn and never read out" {
    let ctx = context {
        Ui: headless(),
    };
    let page = render(
        ctx,
        ui.stack({
            styles: [],
            children: [
                ui.stack({
                    styles: [],
                    children: [ui.text({ content: .Const("/") })],
                    isDecorative: .Some(true),
                }),
                ui.stack({
                    styles: [],
                    children: [ui.text({ content: .Const("Reports") })],
                    isCurrent: .Some(.Const(true)),
                }),
            ],
        }),
    );
    assert.equal(page.text(), "/ Reports");
    assert.equal(page.spoken(), "Reports");
    assert.isTrue(page.isCurrent("Reports"));
}
```

A `stack` with a `role` accepts an optional `label` for its accessible name:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn chart<C>(bars: [Node<C>]): Node<C> {
    ui.stack({
        styles: [.Layout(.Layers)],
        children: bars,
        role: .Some(.Group),
        label: .Some(.Const("Value over the past year, from 12 to 40")),
    })
}
```

Setting `label` on a plain or decorative stack fails to compile ([`label-without-role`](../reference/errors/label-without-role.md)).

### Reactivity and events

Component functions run once. Reactivity lives in props and three structural constructors:

| Primitive | What updates |
|---|---|
| `Prop` on a leaf | One text node or attribute. `.Const` registers no subscription. |
| `choose(cond, then, otherwise)` | Swaps branches when `cond` changes and disposes the old subtree. |
| `computed(build)` | Rebuilds its subtree when any signal read by `build` changes. |
| `each(items, key, row)` | Moves surviving keyed rows in place without rebuilding them or losing focus. |

Handlers like `onPress` and `onSubmit` receive the mounted `ctx` and run inside a transaction, batching all signal writes into one update pass. `field` and `toggle` bind directly to a `Signal` instead of firing change events.

Every element also accepts optional `onHover`, `onFocus`, `onScroll`, `onKey`, `onPressOutside`, `onPointerDown`, `onPointerMove`, `onPointerUp`, `onResize`, and `onVisible` handlers. For window scroll, use `scrollOffset` and `scrollTo` from `ui/web` (see [websites](websites.md#the-page-navigates-itself)).

`onResize` reports a box's `Bounds` on layout changes. `onVisible` reports when at least `share` of the box enters or leaves the viewport:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

fn visitors<C: Ui>(width: Signal<Float>): Node<C> {
    ui.drawing({
        alt: .AccessibilityText("Visitors over the last 30 days"),
        size: .Const((100.0, 40.0)),
        styles: [.Grow(1), .Height(.Px(160))],
        shapes: [],
        onResize: .Some(fn(c, at) => width.set(c, at.width)),
    })
}

fn footer<C: Ui>(seen: Signal<Bool>): Node<C> {
    ui.stack({
        styles: [.Height(.Px(200))],
        children: [],
        onVisible: .Some({ share: 0.5, run: fn(c, half) => seen.set(c, half) }),
    })
}
```

Use `ui.measure()` and `measure` to read an element's current viewport bounds on demand:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Measure, Node };
from "ui/signal" import { Signal };

fn anchor<C: Ui>(box: Measure, top: Signal<Float>): Node<C> {
    ui.stack({
        styles: [],
        children: [
            ui.stack({ styles: [.Height(.Px(40))], children: [], measure: .Some(box) }),
            ui.button({
                label: .Const("Where is it?"),
                styles: [],
                onPress: .Some(fn(c) => {
                    match (box.bounds(c)) {
                        .Some(at) => top.set(c, at.y),
                        .None => (),
                    }
                }),
            }),
        ],
    })
}
```

Headless `render` and snapshots perform no browser layout, so `onResize` and `onVisible` stay silent and `bounds` returns `.None`.

End a `form` with a button given `kind: .Some(.Submit)`. Pressing Enter in a field or clicking that button invokes the form's `onSubmit`:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn contact<C: Ui>(
    name: Signal<Str>,
    email: Signal<Str>,
    sent: Signal<Str>,
): Node<C> {
    ui.form({
        onSubmit: fn(c) => sent.set(c, "sent"),
        children: [
            ui.field({ label: .Const("Name"), kind: .Text, value: name, styles: [] }),
            ui.field({
                label: .Const("Email"),
                kind: .Email,
                value: email,
                styles: [],
            }),
            ui.button({ label: .Const("Send"), styles: [], kind: .Some(.Submit) }),
        ],
        styles: [],
    })
}
```

## Styling

`ui/style` provides 64 typed properties and five combinators. Spacing uses `Gap`, stacks, and `AlignCross` instead of margins. Edges and corners are logical (`.Start`, `.End`, `.TopStart`) for automatic right-to-left support.

`Length` supports `.Px`, `.Rem`, `.Em`, `.Percent`, `.Auto`, and `.Full`. Out-of-range values clamp safely at compile time and run time:

- Negative padding, gap, radius, size, text size, line height, border width, or blur clamps to zero.
- `.Auto` means zero for spacing, translates, letter spacing, and shadows; it means no limit for max sizes and inherited for font size.
- `.Percent` and `.Full` clamp to zero in border widths, blurs, and shadows.
- `.Span(0)` spans one track; negative `.Grow`, `.Shrink`, and track fractions clamp to zero; non-positive `.AspectRatio` disables the ratio.

### Layout, positioning, and animation

`Layout` supports `.Column` (the default), `.Row`, `.ColumnReverse`, `.RowReverse`, `.Grid`, `.Layers`, and `.Flow` (a wrapping row). Reversed stacks and `Order(Int)` change visual order while keeping screen-reader and tab order in tree order:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn inputsAndChart<C>(chart: Node<C>, form: Node<C>): Node<C> {
    ui.stack({
        styles: [.Layout(.Column), .At(.Large, [.Layout(.Row)])],
        children: [
            ui.stack({
                styles: [.Order(1), .At(.Large, [.Order(0)])],
                children: [chart],
            }),
            form,
        ],
    })
}
```

`Bleed(Edge, Length)` extends a child outward past its container's padding:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// A rule from one edge of a menu padded by four to the other. Without the
/// bleed it stops four short at each end.
export fn separator<C>(): Node<C> {
    ui.stack({
        styles: [.Height(.Px(1)), .Bleed(.Start, .Px(4)), .Bleed(.End, .Px(4))],
        children: [],
    })
}

/// An avatar that laps the one before it. The later one paints over the
/// earlier, the way a document stacks them.
export fn lapped<C>(letter: Str): Node<C> {
    ui.stack({
        styles: [
            .Width(.Px(32)),
            .Height(.Px(32)),
            .Radius(.Percent(50.0)),
            .Bleed(.Start, .Px(8)),
        ],
        children: [ui.text({ content: .Const(letter) })],
    })
}
```

Use `PinAnchor` with `Fallback` (`.FlipBlock`, `.FlipInline`, `.FlipBoth`), `FitRoom(Axis)`, and `Shift(Axis)` to keep anchored panels inside the viewport:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// A menu below its button that opens above it near the bottom of the page,
/// no taller than the room on the side it opens to, and slid left near the
/// page's end edge.
export fn menu<C>(items: [Node<C>]): Node<C> {
    ui.stack({
        styles: [
            .Position(.PinAnchor),
            .Pin(.Top, .Percent(100.0)),
            .Pin(.Start, .Px(0)),
            .Fallback(.FlipBlock),
            .FitRoom(.Y),
            .Shift(.X),
            .Scroll(.Y),
        ],
        children: items,
    })
}
```

`Clip(Bool)` clips overflow without creating a scroll container. `Scroll(Axis)` creates a scroll container, and `Overscroll(.Contain)` keeps scroll momentum inside it. `Passthrough(Bool)` lets pointer events pass through to elements behind. `BackdropBlur(Length)` blurs content behind an element.

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// A card whose banner runs edge to edge. Without the clip the picture squares
/// the corner the radius rounded.
export fn card<C>(banner: Node<C>, body: Node<C>): Node<C> {
    ui.stack({ styles: [.Radius(.Px(12)), .Clip(true)], children: [banner, body] })
}

/// A toaster dock pinned across the viewport. It must not intercept a press
/// meant for the page under it; each toast in it takes the pointer back.
export fn dock<C>(toasts: [Node<C>]): Node<C> {
    ui.stack({
        styles: [
            .Position(.PinViewport),
            .Pin(.Bottom, .Px(0)),
            .Width(.Full),
            .Passthrough(true),
        ],
        children: toasts,
    })
}

export fn toast<C>(text: Node<C>): Node<C> {
    ui.stack({ styles: [.Passthrough(false), .Padding(.Px(12))], children: [text] })
}
```

`Animation` supports `.Pulse` and `.Spin`. Animations pause automatically when the user enables reduced motion and in snapshots:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// A line of text that hasn't loaded yet.
export fn placeholder<C>(): Node<C> {
    ui.stack({
        styles: [
            .Width(.Px(240)),
            .Height(.Px(16)),
            .Background(.Rgb(228, 232, 240)),
            .Animation(.Pulse),
        ],
        children: [],
    })
}

/// A spinner is an indeterminate `progress`; the animation is only how it's drawn.
export fn spinner<C>(): Node<C> {
    ui.progress({
        label: .Const("Loading"),
        styles: [.Width(.Px(20)), .Height(.Px(20)), .Animation(.Spin)],
    })
}
```

### Static and computed styles

The compiler evaluates static styles into deduplicated atomic CSS classes in the output stylesheet. Pure helper functions (no `ctx` or effect-carrying `self`) fold into static styles automatically.

Three combinators live in the static tier:

- `On(State, [Style])` styles `.Hover`, `.Focus`, `.FocusWithin`, `.Active`, `.Disabled`, `.Checked`, and `.Invalid` without event handlers.
- `At(Screen, [Style])` applies mobile-first breakpoints. Base styles apply to the smallest screen, and larger tiers override smaller ones.
- `When(cond, then, otherwise)` precompiles both branches and swaps class strings when `cond` changes.

`Computed(fn(Scope) => [Style])` applies inline styles on every signal change. Reserve it for continuous values like drag offsets. Dynamic styles passed as function parameters also degrade to inline styles, except inside `On` and `At`, which require static styles ([`style-not-static`](../reference/errors/style-not-static.md)).

When two styles set the same property, the last one wins. Edge and corner properties (`Pin`, `PaddingEdge`, `BorderEdge`, `RadiusCorner`) compose across different edges:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

/// One button of a group welded to the one beside it.
export fn joined<C>(label: Str, first: Bool, onPress: fn(C) => ()): Node<C> {
    ui.button({
        label: .Const(label),
        styles: [
            .PaddingX(.Px(12)),
            .PaddingY(.Px(6)),
            .Radius(.Px(6)),
            .BorderWidth(.Px(1)),
            .Group(if (first) {
                []
            } else {
                [
                    .RadiusCorner(.TopStart, .Px(0)),
                    .RadiusCorner(.BottomStart, .Px(0)),
                    .BorderEdge(.Start, .Px(0)),
                ]
            }),
        ],
        onPress: .Some(onPress),
    })
}
```

`Shadow` draws one shadow, and `Shadows` layers multiple shadows from front to back:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/style" import { Shadow, Style };

let lift: Shadow = Shadow {
    x: .Px(0),
    y: .Px(4),
    blur: .Px(6),
    spread: .Px(-1),
    color: .Rgba(0, 0, 0, 0.1),
};

let near: Shadow = Shadow {
    x: .Px(0),
    y: .Px(2),
    blur: .Px(4),
    spread: .Px(-2),
    color: .Rgba(0, 0, 0, 0.1),
};

let ring: Shadow = Shadow {
    x: .Px(0),
    y: .Px(0),
    blur: .Px(0),
    spread: .Px(3),
    color: .Rgba(59, 130, 246, 0.5),
};

export fn card<C>(label: Str): Node<C> {
    ui.stack({
        styles: [
            .Radius(.Px(8)),
            .Shadows([lift, near]),
            .On(.Focus, [.Shadows([ring, lift, near])]),
        ],
        children: [ui.text({ content: .Const(label) })],
    })
}
```

Buri resets default browser chrome (button bevels, link underlines, list bullets, body margin) and uses `border-box` sizing. Defining an `On(.Focus, ...)` ring with `Shadow`, `Shadows`, `BorderWidth`, or `BorderEdge` replaces the browser's default focus outline. Use `ListMarker(.Disc)` or `ListMarker(.Decimal)` with start padding when a `.List` needs markers.

## Controls and widgets

Controls apply `styles` directly to their underlying interactive element, so state styles like `On(.Hover, ...)` and `On(.Disabled, ...)` target the control itself:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/prop" import { Prop };

export fn primary<C>(label: Str, onPress: fn(C) => (), busy: Prop<Bool>): Node<C> {
    ui.button({
        label: .Const(label),
        styles: [
            .PaddingX(.Px(12)),
            .PaddingY(.Px(6)),
            .Radius(.Px(6)),
            .Background(.Rgb(24, 24, 27)),
            .Foreground(.Rgb(255, 255, 255)),
            .On(.Hover, [.Opacity(0.9)]),
            .On(.Disabled, [.Opacity(0.5)]),
        ],
        onPress: .Some(onPress),
        isDisabled: .Some(busy),
    })
}

export fn avatar<C>(source: Str): Node<C> {
    ui.stack({
        styles: [.Width(.Px(32)), .Height(.Px(32)), .Radius(.Full)],
        children: [
            ui.image({
                source: .Const(source),
                alt: .AccessibilityText(""),
                styles: [.Width(.Full), .AspectRatio(1.0), .Radius(.Full)],
            }),
        ],
    })
}
```

`isDisabled: Prop<Bool>` removes a control from tab order, blocks activation, and triggers `On(.Disabled, ...)`. Use `Translate(x, y)` inside `On(.Active, ...)` to nudge a pressed button without reflowing siblings.

A `button` accepts optional `children` for icons or custom content while keeping `label` as its accessible name:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn entry<C>(mark: Node<C>, onPress: fn(C) => ()): Node<C> {
    ui.button({
        label: .Const("Overview"),
        styles: [.Gap(.Px(8)), .AlignCross(.Center), .On(.Hover, [.Opacity(0.9)])],
        children: .Some([mark, ui.text({ content: .Const("Overview") })]),
        onPress: .Some(onPress),
    })
}
```

`progress` announces completion (`0.0` to `1.0`, or indeterminate when `value` is omitted). `disclosure` renders a native expandable section bound to `isOpen: Signal<Bool>`. Buttons that open external popovers or menus take `isExpanded`.

`field` and `toggle` render an input inside a `<label>`. Put input styles in `styles` and outer layout styles (`Grow`, `Shrink`, `Span`, `Width`) in `around`:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

/// The addons keep their width and the field takes the rest.
export fn site<C>(value: Signal<Str>): Node<C> {
    ui.stack({
        styles: [.Layout(.Row), .Width(.Full)],
        children: [
            ui.stack({
                styles: [.Shrink(0)],
                children: [ui.text({ content: .Const("https://") })],
            }),
            ui.field({
                label: .Const("Site"),
                kind: .Text,
                value: value,
                styles: [.Width(.Full)],
                around: .Some([.Grow(1)]),
            }),
            ui.stack({
                styles: [.Shrink(0)],
                children: [ui.text({ content: .Const(".com") })],
            }),
        ],
    })
}
```

`field` also accepts an optional `hint` placeholder:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn search<C>(query: Signal<Str>): Node<C> {
    ui.field({
        label: .Const("Search"),
        kind: .Search,
        value: query,
        styles: [.Width(.Full)],
        hint: .Some(.Const("Type a command")),
        around: .Some([.Grow(1)]),
    })
}
```

`toggle` draws a `.Checkbox` or `.Switch` mark in its `Foreground` color and triggers `On(.Checked, ...)` from its `isOn` signal:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn notify<C>(value: Signal<Bool>): Node<C> {
    ui.toggle({
        label: .Const("Email me every week"),
        kind: .Switch,
        isOn: value,
        styles: [
            .Width(.Px(32)),
            .Height(.Px(18)),
            .Radius(.Full),
            .Padding(.Px(2)),
            .Background(.Rgb(200, 205, 215)),
            .Foreground(.Rgb(255, 255, 255)),
            .On(.Checked, [.Background(.Rgb(40, 120, 220))]),
        ],
    })
}
```

`slider` binds a `Signal<Float>` with required `min` and `max` bounds and an optional `step`:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn volume<C>(value: Signal<Float>): Node<C> {
    ui.slider({
        label: .Const("Volume"),
        value: value,
        min: 0.0,
        max: 100.0,
        styles: [.Width(.Px(180)), .Foreground(.Rgb(40, 50, 90))],
        step: .Some(1.0),
    })
}
```

`filePicker` lets the user choose a local UTF-8 text file in the browser and passes `Result<PickedFile, Str>` to `onPick`:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn importCsv<C: Ui>(rows: Signal<Str>, problem: Signal<Str>): Node<C> {
    ui.filePicker({
        label: .Const("Import a CSV"),
        accept: .Some([".csv", "text/csv"]),
        maxBytes: 5_000_000,
        onPick: fn(c, picked) => {
            match (picked) {
                .Ok(file) => rows.set(c, file.text),
                .Err(why) => problem.set(c, why),
            }
        },
        styles: [.PaddingX(.Px(14)), .PaddingY(.Px(8)), .Radius(.Px(6))],
    })
}
```

`onPick` returns `.Err` if the file fails the `accept` filter, exceeds `maxBytes`, or contains invalid UTF-8. Tests simulate selection with `pickFile`:

```buri role=test
from "core/bytes" import * as bytes;
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Ui, Watch };
from "platform/effect/testing" import { alloc, headless, observer, render };
from "ui/node" import * as ui;
from "ui/node" import { PickedFile };
from "ui/signal" import { Signal, signal };

test "a CSV is imported" {
    let ctx = context {
        Allocator: alloc(),
        Ui: headless(),
        Watch: observer(),
    };
    let picked: Signal<Result<PickedFile, Str>> = signal(ctx, .Err("none yet"));
    let page = render(
        ctx,
        ui.filePicker({
            label: .Const("Import"),
            maxBytes: 100,
            onPick: fn(c, file) => picked.set(c, file),
            styles: [],
        }),
    );
    let _ = page.pickFile("Import", "a.csv", "text/csv", bytes.toUtf8(ctx, "id\n1"));
    assert.equal(picked.get(ctx), .Ok(PickedFile { name: "a.csv", text: "id\n1" }));
}
```

`text` takes an optional `headingLevel` (1 to 6) for document outline semantics while styles control its size and weight:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn title<C>(text: Str): Node<C> {
    ui.text({
        content: .Const(text),
        headingLevel: .Some(2),
        styles: .Some([.FontSize(.Px(28)), .FontWeight(.Bold)]),
    })
}
```

### Overlays, focus, drag, and pickers

`dialog` renders a modal with focus trapping, inert background, Escape dismissal, and a two-way `isOpen: Signal<Bool>`:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn confirm<C: Ui>(open: Signal<Bool>, question: Str): Node<C> {
    ui.dialog({
        isOpen: open,
        label: .Const(question),
        children: [
            ui.text({
                content: .Const(question),
                headingLevel: .Some(2),
                styles: .Some([.FontWeight(.Semibold)]),
            }),
            ui.button({
                label: .Const("Cancel"),
                styles: [],
                onPress: .Some(fn(c) => open.set(c, false)),
            }),
        ],
        styles: [.Width(.Px(320)), .Padding(.Px(16)), .Radius(.Px(10)), .Gap(.Px(10))],
    })
}
```

Opening a dialog focuses its first focusable child; closing it restores focus to the previous element. `styles` target the dialog panel, and `scrimStyles` style the backdrop:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn tinted<C: Ui>(open: Signal<Bool>): Node<C> {
    ui.dialog({
        isOpen: open,
        label: .Const("Settings"),
        children: [],
        styles: [],
        scrimStyles: .Some([
            .Background(.Rgba(0, 0, 160, 0.25)),
            .BackdropBlur(.Px(6)),
        ]),
    })
}
```

Tests dismiss the top dialog with `page.key("Escape")` or `page.pressOutside(label)`:

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui, Watch };
from "platform/effect/testing" import { headless, observer, render };
from "ui/node" import * as ui;
from "ui/signal" import { signal };

test "a press outside the dialog shuts it" {
    let ctx = context {
        Ui: headless(),
        Watch: observer(),
    };
    let open = signal(ctx, true);
    let page = render(
        ctx,
        ui.dialog({
            isOpen: open,
            label: .Const("Details"),
            children: [],
            styles: [],
            onPressOutside: .Some(fn(c) => open.set(c, false)),
        }),
    );
    let _ = page.pressOutside("Details");
    assert.isFalse(open.get(ctx));
}
```

For non-modal overlays like menus or popovers, attach `onPressOutside` to dismiss the panel when the user clicks elsewhere:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn dismissable<C: Ui>(open: Signal<Bool>, panel: Node<C>): Node<C> {
    ui.stack({
        styles: [],
        children: [panel],
        onPressOutside: .Some(fn(c) => open.set(c, false)),
    })
}
```

`tooltip` binds a text description to its trigger, showing on hover or focus and hiding on Escape:

```buri
from "ui/node" import * as ui;
from "ui/node" import { Node };

export fn copy<C>(onPress: fn(C) => ()): Node<C> {
    ui.tooltip({
        text: .Const("Copy to clipboard"),
        styles: [
            .PaddingX(.Px(6)),
            .Radius(.Px(4)),
            .Background(.Rgb(24, 24, 27)),
            .Foreground(.Rgb(250, 250, 250)),
        ],
        children: [
            ui.button({ label: .Const("Copy"), styles: [], onPress: .Some(onPress) }),
        ],
    })
}
```

Tests inspect tooltips with `description(name)`, `focus(name)`, `pointerMove`, and `key("Escape")`:

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui };
from "platform/effect/testing" import { headless, render };
from "ui/node" import * as ui;

test "the description shows on focus and Escape hides it" {
    let ctx = context {
        Ui: headless(),
    };
    let page = render(
        ctx,
        ui.tooltip({
            text: .Const("Copy to clipboard"),
            styles: [],
            children: [
                ui.button({
                    label: .Const("Copy"),
                    styles: [],
                    onPress: .Some(fn(_c) => ()),
                }),
            ],
        }),
    );
    assert.equal(page.description("Copy"), "Copy to clipboard");
    let _ = page.focus("Copy");
    assert.equal(page.text(), "Copy Copy to clipboard");
    let _ = page.key("Escape");
    assert.equal(page.text(), "Copy");
}
```

Controls and stacks accept a two-way `hasFocus: Signal<Bool>` and `isInFocusOrder: Prop<Bool>` for programmatic and roving focus:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn menu<C: Ui>(
    open: Signal<Bool>,
    trigger: Signal<Bool>,
    items: [Node<C>],
): Node<C> {
    ui.stack({
        styles: [],
        children: [
            ui.button({
                label: .Const("Actions"),
                styles: [],
                onPress: .Some(fn(c) => open.set(c, true)),
                isExpanded: .Some(.Cell(open)),
                hasFocus: .Some(trigger),
            }),
            ui.choose(
                .Cell(open),
                ui.stack({
                    styles: [],
                    children: items,
                    role: .Some(.Group),
                    onKey: .Some(fn(c, key) => {
                        if (key == "Escape") {
                            let _ = open.set(c, false);
                            let _ = trigger.set(c, true);
                            true
                        } else {
                            false
                        }
                    }),
                }),
                ui.empty(),
            ),
        ],
    })
}
```

Writing `true` to `hasFocus` focuses the element even if `isInFocusOrder` excludes it from Tab navigation. Tests move focus with `focus(name)`, `tab()`, `shiftTab()`, and read it with `focused()`:

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Ui, Watch };
from "platform/effect/testing" import { headless, observer, render };
from "ui/node" import * as ui;
from "ui/signal" import { signal };

test "the skipped button is out of the order, and its signal still focuses it" {
    let ctx = context {
        Ui: headless(),
        Watch: observer(),
    };
    let skipped = signal(ctx, false);
    let page = render(
        ctx,
        ui.stack({
            styles: [],
            children: [
                ui.button({
                    label: .Const("First"),
                    styles: [],
                    onPress: .Some(fn(_c) => ()),
                }),
                ui.button({
                    label: .Const("Skipped"),
                    styles: [],
                    onPress: .Some(fn(_c) => ()),
                    hasFocus: .Some(skipped),
                    isInFocusOrder: .Some(.Const(false)),
                }),
                ui.button({
                    label: .Const("Last"),
                    styles: [],
                    onPress: .Some(fn(_c) => ()),
                }),
            ],
        }),
    );
    let _ = page.tab();
    let _ = page.tab();
    assert.equal(page.focused(), "Last");
    skipped.set(ctx, true);
    assert.equal(page.focused(), "Skipped");
    let _ = page.focus("First");
    assert.isFalse(skipped.get(ctx));
}
```

Build drag-and-drop with `onPointerDown`, `onPointerMove`, and `onPointerUp`. Each handler receives a `PointerAt` containing element coordinates (`x`, `y`), viewport coordinates (`viewportX`, `viewportY`), and `overRow` (the key of the `ui.each` row under the pointer):

```buri role=test
from "core/testing/assert" import * as assert;
from "platform/effect" import { Allocator, Ui, Watch };
from "platform/effect/testing" import { alloc, headless, observer, render };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal, signal };

fn fruits<C: Allocator + Ui + Watch>(items: Signal<[Str]>, held: Signal<Str>): Node<C> {
    ui.stack({
        styles: [],
        children: [
            ui.each(.Cell(items), fn(item) => item, fn(_c, item, _index) => {
                ui.stack({
                    styles: [],
                    children: [ui.text({ content: .Const(item) })],
                    role: .Some(.ListItem),
                    onPointerDown: .Some(fn(c, _at) => held.set(c, item)),
                    onPointerUp: .Some(fn(c, at) => {
                        match (at.overRow) {
                            .Some(onto) => {
                                items.set(c, moved(c, items.get(c), held.get(c), onto))
                            },
                            .None => {},
                        }
                    }),
                })
            }),
        ],
        role: .Some(.List),
    })
}

/// `picked` taken out of `items` and put back where `onto` stood.
fn moved<C: Allocator>(ctx: C, items: [Str], picked: Str, onto: Str): [Str] {
    match (items.indexOf(onto)) {
        .Some(at) => {
            items.filter(ctx, fn(key) => key != picked).insertAt(ctx, at, picked)
        },
        .None => items,
    }
}

test "a row dropped onto another takes its place" {
    let ctx = context {
        Allocator: alloc(),
        Ui: headless(),
        Watch: observer(),
    };
    let items = signal(ctx, ["Apples", "Pears", "Cherries"]);
    let page = render(ctx, fruits(items, signal(ctx, "")));
    let _ = page.drag("Apples", "Cherries");
    assert.equal(page.text(), "Pears Cherries Apples");
}
```

`onPointerDown` and `onPointerUp` capture the pointer so release events still fire outside the element. Tests simulate dragging with `drag(from, to)` or individual `pointerDown`, `pointerMove`, and `pointerUp` calls.

`picker` renders a single-choice group (`.Radio`, `.Segmented`, `.Menu`, or `.Dropdown`) bound to a `Signal<Str>`:

```buri
from "platform/effect" import { Ui };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

export fn plan<C: Ui>(choice: Signal<Str>): Node<C> {
    ui.picker({
        label: .Const("Plan"),
        options: [
            ("free", ui.text({ content: .Const("Free") })),
            ("pro", ui.text({ content: .Const("Pro") })),
        ],
        value: choice,
        styles: [.Gap(.Px(6))],
    })
}
```

Each option pairs a string key with any content node. The signal holds the selected key and updates both ways.

## Mount inside a page you don't own

`mountIn` mounts a tree into a specific element `id` without touching the rest of the page:

```html
<article>
  <p>First paragraph</p>
  <div id="counter"></div>
  <p>Last paragraph</p>
</article>
```

```buri
from "core/str" import * as str;
from "platform/effect" import { Allocator, Ui };
from "ui/node" import * as ui;
from "ui/signal" import { signal };
from "web" import { WebHost };

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
    };
    let count = signal(ctx, 0);
    ui.mountIn(
        ctx,
        "counter",
        ui.button({
            label: .Computed(fn(s) => str.format(s, "Pressed ${count.get(s)}")),
            styles: [],
            onPress: .Some(fn(c) => count.update(c, fn(n) => n + 1)),
        }),
        [],
    )
}
```

Resets and themes scope to the target element, and multiple `mountIn` trees update independently. If no element matches the `id`, `mountIn` returns `.Err`.

## Design tokens

Packages declare design tokens as enums and export a `themed` helper. Applications map every token variant at `mount`:

```buri
from "platform/effect" import { Allocator, Scope, Ui, Watch };
from "ui/node" import * as ui;
from "ui/style" import * as style;
from "ui/style" import { Color };
from "ui/theme" import * as theme;
from "ui/theme" import { Theme };
from "web" import { WebHost };

/// `cardlib`'s vocabulary, and the constructor that names each of its tokens.
export enum Token {
    Surface,
    OnSurface,
    Danger,
}

impl Token {
    export fn color(self): Color {
        match (self) {
            .Surface => style.token("cardlib", "surface"),
            .OnSurface => style.token("cardlib", "onSurface"),
            .Danger => style.token("cardlib", "danger"),
        }
    }
}

/// `cardlib`'s half of the loop: the one function only it can write, because
/// only it knows what its tokens are.
export fn themed(f: fn(Token) => Color): Theme {
    theme.themed([
        (Token.Surface.color(), f(.Surface)),
        (Token.OnSurface.color(), f(.OnSurface)),
        (Token.Danger.color(), f(.Danger)),
    ])
}

/// The consumer's half. This `match` is the compatibility check: a colour
/// written out, or another package's token, which is a chain.
fn cardTheme(t: Token): Color {
    match (t) {
        .Surface => .Rgb(240, 240, 245),
        .OnSurface => .Rgb(24, 24, 27),
        .Danger => .Rgb(220, 38, 38),
    }
}

export fn main(host: WebHost): Result<(), Str> {
    let ctx = context {
        Allocator: host.alloc,
        Ui: host.ui,
        Watch: host.watch,
    };
    ui.mount(
        ctx,
        ui.stack({ styles: [.Background(Token.Surface.color())], children: [] }),
        [themed(cardTheme)],
    )
}
```

Exhaustive `match` checks enforce theme compatibility. When a library adds a token, every consumer fails to compile until it maps the new variant ([`match-not-exhaustive`](../reference/errors/match-not-exhaustive.md)).

Tokens compile to namespaced CSS custom properties (`var(--cardlib-surface)`), so changing themes updates the `:root` block without re-rendering elements. Token chains (mapping one package's token to another) resolve at mount.

`color.alpha(f)` adjusts opacity for a single color or token (`0.0` to `1.0`; values outside fail with [`alpha-out-of-range`](../reference/errors/alpha-out-of-range.md)) while keeping theme switching intact. `Opacity` fades an entire element and its contents.

Use `theme.switching(condition, whenTrue, whenFalse)` to toggle themes reactively. `theme.scheme` sets the browser color scheme for native controls and scrollbars:

```buri
from "ui/prop" import { Prop };
from "ui/theme" import * as theme;
from "ui/theme" import { Theme };

export fn schemeFor(dark: Prop<Bool>): Theme {
    theme.switching(dark, theme.scheme(.Dark), theme.scheme(.Light))
}
```

`theme.page(background, foreground)` paints the document background and default text color:

```buri
from "ui/theme" import * as theme;
from "ui/theme" import { Theme };

export fn ground(): Theme {
    theme.page(.Rgb(10, 10, 10), .Rgb(250, 250, 250))
}
```

## Snapshots

`platform/effect/testing`'s `snapshot` paints a tree natively and compares the PNG byte-for-byte against a checked-in golden:

```buri role=test
from "platform/effect" import { Allocator, Ui };
from "platform/effect/testing" import { alloc, headless, snapshot };
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/prop" import { Prop };

fn card<C>(name: Prop<Str>): Node<C> {
    ui.stack({ styles: [.Padding(.Px(8))], children: [ui.text({ content: name })] })
}

test "the card" {
    let ctx = context {
        Allocator: alloc(),
        Ui: headless(),
    };
    snapshot(ctx, "card", card(.Const("Ada")), .Hover, []);
}
```

Pass the same theme list you pass to `mount` to snapshot light and dark themes. Record and verify goldens with `buri test`:

```sh
buri test //lib/cardlib --update    record test/__snapshots__/card.png
buri test //lib/cardlib             compare against it
```

A mismatch fails the test and writes a magenta diff image, which the next `--update` clears:

```text
the snapshot "card" changed: see test/__snapshots__/card.diff.png
```

Buri paints snapshots natively using bundled Roboto fonts for identical bytes on macOS and Linux. Suites restricted to `backends: [JS]` fail snapshot calls:

```text
the snapshot "card" was not painted: snapshots run natively, and this suite is JS
```

Signals, memos, and watchers also run natively. Only `render` requires the JS backend when testing DOM interactions.

Key snapshot behaviors:

- **Signature and state:** `snapshot<C: Allocator + Ui>(ctx, name, root, state, themes)` takes a `PaintState` (`.Rest`, `.Hover`, `.Active`, `.Focus`, `.FocusWithin`, `.Disabled`). Each state applies only to elements that support it; controls with `isDisabled`, `isOn`, or `hasFocus` signals use their own values.
- **Viewport width:** Snapshots lay out at 800 CSS pixels wide and grow vertically to fit the full tree. Use `snapshotWide` to test breakpoints at another width:

  ```text
  snapshotWide(ctx, "card-narrow", card(.Const("Ada")), .Hover, [], 390);
  ```

- **Interactive snapshots:** Call `page.snapshot(name, themes)` or `page.snapshotWide(name, themes, width)` on a rendered page to paint the state after presses or input:

  ```text
  let page = render(ctx, rows());
  page.press("Open");
  page.snapshot("rows-open", []);
  ```

- **Unique names:** Snapshot names must be valid file names without path separators. Two calls with the same name must produce identical bytes, or the second fails:

  ```text
  the snapshot "card" was already taken by lib/cardlib/test/card.buri "the card"
  ```

- **Images:** Snapshots make no network requests. Inline PNG and SVG `data:` URIs render directly (decorative SVGs inherit `Foreground`). External URLs paint a framed placeholder.
- **Controls and clipping:** `.Password` fields mask text with `•`. `slider` paints its track and thumb, and `filePicker` paints its button. `.Clip` and `.Scroll` clip overflow to their box bounds.
- **Debugging:** Call `ui/node`'s `describe(ctx, root, state)` to inspect the expanded scene document that `snapshot` paints.
