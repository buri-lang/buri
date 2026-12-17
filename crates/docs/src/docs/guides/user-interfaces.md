# User interfaces

The `ui/*` modules are the reactivity vocabulary. They are part of
[the standard library](../reference/standard-library.md), ship with the
toolchain, and are never listed in a `dependencies`.

`platform/effect` declares `Watch` and `Ui`, and the `Scope` a reactive closure is
handed — which reads the graph and allocates. They are the reactive engine, not
a browser's API, so the `JS` backend implements them and any `JS` platform may
offer them; `web` does, as `host.ui` and `host.watch`. Natively they run in
tests only. `ui/signal` is `Signal<T>` —
`get`, `set`, `update` — plus `signal` and `watch`. `ui/prop` is `Prop<T>` and
`memo`. `platform/effect/testing` holds the headless doubles, `headless()` and
`observer()`, a renderer for looking at what a tree became, and `snapshot`,
which paints one and holds it to a golden PNG. Only a test source may import it.

The whole of it rests on one idea: **a signal handle is inert data, and the
authority to read or write it travels through `ctx`**, the same split `Allocator`
and `Region` use. So an event handler may capture a `Signal<T>`, and takes its
context as a parameter rather than closing over one.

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

| | Cost |
|---|---|
| `signal(ctx, v)` | O(1) |
| `get` | O(1) outside a computation. Inside one, O(k) in that computation's dependencies so far, because the edge is recorded once and recording it looks first |
| `set`, `update` | O(n) in the value's size to compare it with the one already there, and then O(d) over what read the signal — transitively through memos — where the two differ |
| `memo(ctx, f)` | O(1) to declare — `f` does not run until something reads it, and then only after a signal it actually read has changed |
| `watch(ctx, f)` | runs once now, and once per batch in which something it read changed |

Tracking is automatic and exact: every run collects the dependencies afresh, so
a read behind an `if` subscribes to the branch taken and not the other. Writing
a value equal to the one already there re-runs nothing. Equal is the type's own
`Equal`, hand-written or derived, so two lists of the same elements are one
value however each was built. A type with no `Equal` is compared field by field,
each field through its own `Equal` where it has one.

## Derived values

A `Scope` grants `Watch` and `Allocator`, so a derivation may map, filter, sort
or format what it read. The `Scope` arrives as a parameter, so the function
building the derivation needs no context of its own.

```buri
from "core/str" import * as str;
from "ui/node" import * as ui;
from "ui/node" import { Node };
from "ui/signal" import { Signal };

fn isEven(value: Int): Bool {
    value % 2 == 0
}

/// A filtered view of a signal, re-filtered on every write and reconciled by
/// key — the rows that survive are moved rather than rebuilt.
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

It cannot write. `Ui` is the effect that writes, and a closure that wrote a
signal it read would be a loop the runtime schedules rather than a value it
caches — so `set` and `update` inside a derivation are a compile error.

Nothing is counted. `allocate` on a `Scope` answers the bytes it was asked for,
as the host's own allocator does: a derived value is reclaimed when the last
reference to it goes, and there is no budget on a computation.

## The tree

`ui/node` is what an interface *is*: `Node<C>`, eighteen `Role`s, and the
twenty-one functions that build one. `ui/style` is how a container arranges and
paints what is inside it. `mount`, the twenty-second function, puts a tree on the
screen. Two rules run through the vocabulary.

**Meaning is the role and arrangement is the style.** A `stack` given a
`role: .Some(.List)` says what a group of children *is*, so a screen reader
announces a list of five items. `.Layout(.Row)` says only how it is arranged. No
constructor is named after an HTML element, and there is no tag-string escape
hatch.

**A parameter an assistive technology cannot do without is a parameter.**
`image` takes its `alt`, `link` its `dest`, and `field` and `toggle` their
`label`. A field with no label is not something this vocabulary can express,
which is what makes the commonest accessibility failure on the web a compile
error. A decorative `image` — one whose `alt` is `.Decorative` — is the other
side of that rule: it carries no name at all, because what it means is said by
the button or the link it is inside.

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

A `.Decorative` `image` puts the artwork **in** the tree, as an `<svg>`, which is
what lets `currentColor` in it be the element's own `Foreground`: the glyph
follows the text beside it and turns over with a theme, for nothing. An
`.AccessibilityText` image cannot — its source is a document of its own, so a
data URI paints whatever colour was baked into it. The decorative artwork is
written out at the call site because the compiler reads it: an `<svg>` and the
shapes inside it, and a script or a reference to somewhere else is
`icon-not-drawable` rather than something the renderer quietly drops.

**Artwork whose geometry comes from data is a `drawing`.** It holds typed
shapes from `ui/shape`, so there's no markup string to build:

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

`size` sets the drawing's own units, and the drawing stretches them over the
box its styles give it. Shapes paint in order, each over the ones before it.
A path's `fill` and `stroke` take any `Color`, and `.Inherit` is the colour of
the text around it. A design token follows the theme, faded or not, and one no
theme sets is the colour of the text. A fill or stroke left out paints nothing.
`alt` works as it does for an `image`.

Every prop can be a `.Cell` or a `.Computed`: when the size, the segments or a
colour changes, the drawing updates in place.

**A chart is one shape per item.** `shape.each` draws a row for every item,
keyed the way `ui.each` is, and a `group` moves the shapes inside it by its
`offset`:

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

When the list changes, the rows whose keys stay keep their elements and move
into the new order, in a browser and in `render` alike. A row's index is a
`Prop<Int>` that follows its place in the list, so a row placed by its index
moves with it. A key that repeats gives each repeat its own row, and the second
row with a key keeps the row the second one had.

**A label is a `shape.text`.** It's centred on its point's `x`, with its
baseline on `y`, 5 units tall, in the colour of the text around the drawing:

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

The words stay words: `<b>` in `content` is drawn as `<b>`, never read as
markup.

**A rect with a `label` is one a reader can Tab to.** It joins the focus
order, and a screen reader reads it by its label. `onFocus` runs as the focus
arrives and leaves:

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

**A drawing hears the pointer in its own units.** So `at.x` maps straight back
to the data, however wide the drawing is laid out:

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

**A box can be decorative too, and it can be the current page.** A `stack`'s
`isDecorative` hides it and everything in it from a screen reader: the slash
between two breadcrumb steps, or a caption that repeats a field's name. It's
the subtree form of a `.Decorative` image, so text can be decorative as well.
`isCurrent` is the field `button` and `link` already take, for the step the
reader is on, which isn't a link.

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

On the web they're `aria-hidden` and `aria-current`, the second written only
while it's `true`. A picture is the same either way. A decorative stack takes
no `role`, because a hidden element has nothing to announce
([`decorative-with-role`](../reference/errors/decorative-with-role.md)).

A test reads both off the rendered tree. `spoken()` is what a screen reader
hears: each element's name where it sits, then what's in it, with nothing a
decorative stack hides. A button is heard by its label alone. `isCurrent(name)`
asks about the element with that name:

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

**A stack with a role can take a name.** `label` is what a reader hears for a
group, or for one of two landmarks of the same kind. A chart drawn from plain
stacks is heard as one summary:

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

On the web it's `aria-label`, and a test names the stack by it, the way it
names a button. A plain or decorative stack takes no label, because nothing
announces it ([`label-without-role`](../reference/errors/label-without-role.md)).

A component is an ordinary function and it runs **once**. Three constructors
put reactivity in the tree, and each re-runs the smallest thing it can:

| | What re-runs |
|---|---|
| a `Prop` on a leaf | one run of text, or one attribute. Nothing else in the tree is touched, and a `Prop.Const` registers nothing at all |
| `choose(cond, then, otherwise)` | one of two subtrees, when the condition changes. The subtree that goes is disposed, and the computations inside it go with it |
| `computed(build)` | the subtree `build` answers, when anything `build` read changes. The coarse instrument: reach for a `Prop` on a leaf when only a string is changing |
| `each(items, key, row)` | O(n) in the list, and **no row that is still there**: a row is keyed, so a reorder moves it and never rebuilds it. That is what keeps the focus, the scroll position and the computations inside a row alive |

The conditional is `choose` rather than `when`, because `when` is a reserved
word and no function may be called one.

Handlers — `button`'s `onPress` and `form`'s `onSubmit` — take their context as
their one parameter, because a lambda may not capture one, and the runtime hands
each the very context the tree was mounted with. There is no event object: a
press handler is `fn(C) => ()`. Everything one press writes is one update: the
handler runs inside a transaction, so three writes cause one pass over the
watchers rather than three. A field and a toggle have no change event at all —
they are bound to a `Signal`, and what the reader typed is in it.

Every element node carries ten more handlers, each an omittable `onX`:
`onHover`, `onFocus`, `onScroll`, `onKey`, `onPressOutside`, `onPointerDown`,
`onPointerMove`, `onPointerUp`, `onResize` and `onVisible`. They are how a box
learns about the pointer, focus, scrolling, a keypress, a press that landed
elsewhere, a drag, its size, or the viewport, without any of them being a
required parameter. There is no
generic `onTap`: activating something is a `button`'s or a `link`'s job.
`onScroll` reads how far a box has scrolled; a page reads the window's offset
with `ui/web`'s [`scrollOffset`](websites.md#the-page-navigates-itself) and
scrolls it with `scrollTo`.

**A box hears its own layout.** `onResize` gets the box's `Bounds` once the
browser lays it out, then again each time its width or height changes, even
when the window didn't. `onVisible` says whether the viewport shows at least
`share` of the box, once and then at each change, whether a scroll or a layout
moved it:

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

**A `Measure` reads where a box is right now.** Make one with `ui.measure`,
hand it to the box's `measure`, and call `bounds` from a handler. It answers
the box's place in the viewport after any scroll, or `.None` while the box
isn't mounted:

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

Only a browser lays a page out, so `platform/effect/testing`'s `render` and a
snapshot run neither handler, and `bounds` answers `.None` there.

**A form ends in a `.Submit` button.** Enter in a field is the browser's own
dispatch, and the browser's own rule comes with it: a form is submitted
implicitly through its submit button unless it's disabled, and a form with none is submitted only
while it holds exactly one field. So a `button` given `kind: .Some(.Submit)`
carries no handler of its own — the form's `onSubmit` is its handler — and an
ordinary `button` beside it stays the Cancel it was written as.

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

## Styling, and the two tiers a style can be in

`ui/style` is 64 properties and five ways of composing them. Every property is
one value applied to one element, none is named after a CSS declaration, and
there is no `margin`: `Gap`, stacks and `AlignCross` replace it. Edges are
logical (`.Start`, `.End`) rather than left and right, so a right-to-left page is
right by construction, and a corner is the two edges that meet at it
(`.TopStart`). What matters is where a style *goes*.

A distance is a `Length`: `.Px`, `.Rem`, `.Em`, `.Percent`, `.Auto`, `.Full`. A
rem follows the root's text size and an em follows the element's own, which is
what tracking wants — `.LetterSpacing(.Em(-0.025))` is right at every size the
type is ever set at, and the rem that matches it at sixteen pixels is wrong at
every other.

A value a property can't take becomes the nearest one it can, whether you
write it in place or it arrives at run time:

- A negative padding, gap, radius, size, text size, line height, border width
  or blur is zero. A translate, letter spacing and shadow offset can be negative.
- `.Auto` is none for spacing, a translate, letter spacing and a shadow. A
  maximum of `.Auto` is no limit, and a text size of `.Auto` is the inherited one.
- A percentage or `.Full` is zero in a border width, a blur or a shadow.
- `.Span(0)` covers one track, a negative `.Grow`, `.Shrink` or track fraction
  is zero, and an `.AspectRatio` of zero or less keeps no proportion.

`Layout` is `.Column`, `.Row`, `.ColumnReverse`, `.RowReverse`, `.Grid`,
`.Layers` and `.Flow`. A flow is a row that wraps, the way words do, and a
caller's `Layout` replaces the wrap along with the row. A reversed stack paints its children backwards and leaves the
document's order alone — the order the caller wrote, and the order a screen
reader and the tab ring read — so a toaster grows from the bottom and a dialog
footer puts the confirming action on top without the caller reordering anything.
A grid does not reverse: its children go in the tracks the container named.

`Order(Int)` moves one child of a stack or a grid instead of all of them:
lowest first, `0` by default. Inside `At`, it puts a chart after its form on a
phone and back in tree order from `.Large` up. Like a reversed stack, it moves
only the layout and the paint, so a screen reader and the tab ring still read
the tree's order.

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

`Bleed(Edge, Length)` is the one way *out* of the box a container put a child
in, and it is a distance outwards rather than a margin: `.Auto` and a negative
length bleed nothing, so the space between things still belongs to the
container. Two bleeds naming different edges compose.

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

`Clip(Bool)` cuts what runs past the box, corners included, and makes no scroll
container while it does — that is the whole of what separates it from
`Scroll(Axis)`. `Clip(false)` is no clip at all, so it never cancels a `Scroll`.
`Passthrough(Bool)` says the pointer goes to whatever is behind
this element instead. Both inherit the way the platform does, so a subtree opts
out and a child opts back in.

`Overscroll(.Contain)` keeps a scroll box's scroll once it reaches its end, so
a side rail scrolls to its bottom while the page behind it stays still.
`.Chain`, the default, hands the rest on to the page.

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

`Fallback` keeps a `PinAnchor` panel on the page: when it runs past the edge,
it moves to the mirrored side of its anchor, if it fits there. `.FlipBlock`
tries above and below, `.FlipInline` before and after, and `.FlipBoth` every
side and corner. A tooltip's bubble does `.FlipBoth` on its own. `FitRoom(Axis)`
caps the panel to the room the page leaves on its side, and beside a `Fallback`
it opens on the roomier side. Under either one, a percentage size along an axis
pinned at one edge is of that room, so pin both side edges to match the
anchor's width. `Shift(Axis)` slides the panel along that axis, just far
enough to keep it on the page, so a menu near the end edge moves back past its
anchor's start. A panel wider than the page sits at its start edge.

`BackdropBlur(Length)` blurs the page behind an element, so a modal scrim
separates its panel from the page by softening it rather than by hiding it under
a heavy wash — a tenth of black over a blurred page, the way Basecoat's dialog
does it, instead of a half of black over a sharp one. The length is the blur
radius, so `.Px(0)` blurs nothing. It is `backdrop-filter: blur()`: only the
page is blurred, and the element's own background paints over the blur.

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

`Animation(Animation)` moves an element forever. `.Pulse` fades it out and back,
and `.Spin` turns it a full circle.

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

Each variant is a class plus keyframes in the stylesheet, so nothing runs per
frame in your program. When the platform's reduce-motion setting is on, the
element is drawn still, and a snapshot draws it still too. It works inside `On`
and `At`, and the last `Animation` on an element wins. The set is closed: a
variant is added when a component needs one.

**Static — everything except `Computed`.** The compiler evaluates it, turns each
distinct property value into one atomic class, and writes the classes into a
stylesheet that ships with the artifact. `.Padding(.Px(8))` is `.p-8` wherever it
was written, in whichever module, so two packages that ask for the same padding
get one class and one rule. Nothing is generated at run time.

Two constructors exist only in this tier, because neither has an inline form:

- `On(State, [Style])` is a state — hover, focus, focus-within, pressed,
  disabled, checked, invalid. **This is why hover is not an event.** It costs
  nothing, needs no signal write on a mouse move, and maps to a native pressed
  or focused trait. `Focus` is the element's own keyboard attention and
  `FocusWithin` is a container's: the wrapper of an input group owns the
  hairline and the ring, and the control inside it stays bare. Four of the
  seven are the platform's own. `Invalid` and `Disabled` are the two a program
  enters, by passing a control an `invalid` or a `disabled` — which write the
  `aria-invalid` and the `disabled` a reader is told about and the rules hang
  off, so the ring and the announcement are one fact. `Checked` is neither: a
  toggle's own signal is the answer, so a page holds one that is on and one
  that is off and each paints its own.
- `At(Screen, [Style])` is a breakpoint, from one of four widths upwards.
  Mobile-first: the media queries are written in ascending order, so a larger
  tier overrides a smaller one by position, and there is never a maximum-width
  query. What is outside every `At` is the smallest screen's.

`When(cond, then, otherwise)` is static on both sides. Both branches go in the
stylesheet, and when `cond` changes the runtime picks one of two precomputed
class strings.

**Computed — `Computed(fn(Scope) => [Style])`.** For a value a signal drives: a
drag or a cursor-follow. It is applied inline and re-serialised on
every change, and never reaches the stylesheet. Reach for it last.

A style the compiler cannot evaluate — one built out of a function's parameters,
or out of a value it had to read — is **not an error**. It degrades to the same
inline application `Computed` gets. `On` and `At` are the exception, because
they have nowhere to degrade to: a style under one of them is statically known,
or the compiler rejects the program
([`style-not-static`](../reference/errors/style-not-static.md)).

**Conflicts resolve per property, last wins.** When both sides are literals the
compiler resolves them, and the element carries one class rather than two that
fight. When a style *arrives as a parameter* — the overridable-component case —
the runtime resolves it with a scan over `(slot, class)` pairs the compiler
assigned, which can only choose between classes already in the sheet. Between
two *different* properties that touch the same declaration, say `Padding` and
`PaddingX`, the order the variants are declared in decides, and the narrower
property is always declared later.

**Four properties name one edge or one corner**, and two of them naming
different ones compose rather than fighting: `Pin`, `PaddingEdge`,
`BorderEdge(Edge, Length)` and `RadiusCorner(Corner, Length)`. A border's colour
and style stay whole-box, so `BorderEdge` is the row rule under a table row and
the guide line down a submenu, and nothing has to invent a one-pixel element to
draw one. `RadiusCorner` is how a caller that already knows where a child sits
squares the side that meets its neighbour — a joined button group maps over its
own children, so the parent decides and the child carries plain styles.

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

**An element casts one `box-shadow`, and it may have layers.** `Shadow(Shadow)`
is one; `Shadows([Shadow])` is a list, painted first over last. Every elevation
worth having is two — a wide soft layer, and a tight one that keeps the near
edge crisp — and a focus ring is a spread shadow beside them, so a card that is
raised *and* focused wants three. The two spellings are one conflict slot, so
whichever is written last is the element's shadow; reach for `Shadow` when there
is one layer.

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

**A control carries its own styles.** `button`, `link`, `image`, `field` and
`toggle` take a `[Style]`, and it lands on the element itself — so
`On(.Hover, ...)`, `On(.Focus, ...)` and `On(.Disabled, ...)` fire. A wrapper
around a button is none of those things. A field's and a toggle's styles go on
the input rather than on the label around it, for the same reason, and a
picture's go on the picture: only the picture can be told to fill its box, to
crop square, or to take a corner.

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

`Translate(Length, Length)` moves an element after it has been laid out, so
nothing around it shifts. That is what a press is:
`On(.Active, [.Translate(.Px(0), .Px(1))])` sinks a button by a pixel and leaves
the row it is in alone, where a padding would reflow the row.

**A state a widget holds is the widget's answer, not the snapshot's.**
Every control takes an `isDisabled: Prop<Bool>`, and it is an
attribute rather than a style: it takes the control out of the tab order,
refuses the press before the handler runs, and tells a reader the control is
unavailable rather than absent. Dimming it is `On(.Disabled, ...)`, which the
flag is what fires. A control given the flag answers for itself in a snapshot
too, so a `.Disabled` snapshot only reaches controls given none.
`On(.Checked, ...)` needs no flag at all — a toggle's own
signal says whether it is checked, the same signal its mark is drawn from, so a
page holds one toggle that is on and one that is off and each paints its own
answer.

**A button holds children, and one with none shows its label.** So a mark and a
word are one element: the wash that says hovered, or says current page, covers
both, because there is one thing to wash. The label stays a parameter and the
markup carries it as `aria-label`, so what a reader hears is never the glyphs.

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

**A labelled control takes two style lists.** `field` and `toggle` render an
input inside a `<label>`, and the label is the box a surrounding row lays out.
`styles` lands on the input, `around` lands on the label — so `Grow`, `Shrink`,
`AlignSelf`, `Span` and `Width` belong in `around`, and everything the input is
belongs in `styles`.

**`progress` and `disclosure` are widgets, because the semantics are the
component.** A `progress` is a bar that says how far along a task has come: set
`value` and it runs from `0.0` to `1.0` and lowers to `aria-valuenow`, a whole
number of hundredths, beside `aria-valuemin="0"` and `aria-valuemax="100"`, with
`label` the accessible name; **leave `value` out and the bar is indeterminate**,
the shape a spinner takes. The fill is the caller's own `children` — the widget
adds the announcement a pair of nested `stack`s never made and nothing to the
picture. A `disclosure` is a section that opens and shuts: it lowers to
`<details><summary>`, so the open state, the Enter and Space that toggle it, and
what a reader is told are the browser's own, and `isOpen` is a `Signal` because
the reader opens and shuts it without asking. Where a trigger opens something
that is *not* its own child — a menu, a popover, a select — the button carries
`isExpanded`, which lowers to `aria-expanded` and, like `aria-invalid`, is
written only when it is `true`.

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

**A `field` takes a hint**, which is the sample value inside its own empty
box — a search line's `Type a command`, a combobox's `Search the docs`. It is
`aria-placeholder`-shaped: a screen reader announces it *after* the label
rather than instead of it, so the label stays required beside it, and it is
gone the moment there is a value. That is why it is a parameter and not a
`Style` — it is content, not decoration, the same rule that makes `label` and
`alt` parameters. Leaving `hint` out is no hint at all, the way an `image`'s
`.Decorative` alt names nothing, and a slider takes none because it has no box
to put a word in.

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

**A toggle draws its own mark**, and `ToggleKind` picks which: a `Checkbox` has
a tick when it is on, a `Switch` has a thumb that sits at the near end of its
track when off and at the far end when on. Both are painted in the box's
`Foreground`, so that is the colour that marks it.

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

**A number picked off a track is a `slider`, not a field.** Its value is a
number, so it binds a `Signal<Float>` and takes `min`, `max` and an optional
`step`, rather than dressing a text field up as something it is not. `min` and
`max` are required because a reader is told the range they are dragging inside,
so by the rule above they are parameters rather than attributes somebody may
remember to set — and the one `type="range"` it lowers to buys the thumb, the
drag, the arrow and Home/End keys and the `role="slider"` announcement without a
line of your own. The bar and the thumb are the control's `Foreground`; a
`Background` sits behind them.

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

The value is a `Signal<Float>`, because a slider's value is a number and not
text: the signal holds the number directly, and there is nothing to parse on the
way in or out.

**A file the reader chooses comes in through `filePicker`.** It reads one local
file as text, and the file never leaves the page.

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

`onPick` runs once per chosen file with a `Result<PickedFile, Str>`. A
`PickedFile` is the file's `name` and its `text`. The `.Err` is a sentence you
can show the reader:

- **No `accept` entry matches.** `.csv` matches a name's ending, `text/csv` a
  type and `text/*` a type family, ignoring case. A browser's chooser only
  suggests the filter, so the picker checks it again. Leave `accept` out to take
  any file.
- **The file is over `maxBytes`.** It's refused without being read.
- **The bytes aren't UTF-8.** Decoding is strict, so a Latin-1 export is an
  error rather than text full of `�`. A leading byte-order mark is dropped.

On the web it's a `<button>` that opens a hidden `<input type="file">`. The
button is what a reader focuses and hears, and what `styles` and `isDisabled`
land on. A snapshot paints it as that button, showing its label.

A test chooses the file with `pickFile`, handing over the name, the type a
browser would report and the bytes:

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

`text` takes a `headingLevel` to become a heading. The level is the document's
outline, so the size and the weight are the styles' — an unstyled heading reads
at the size of the text around it.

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

**A modal is `dialog`, not a stack with a pin.** Three of the things a modal
needs are the platform's and nothing in `ui/style` says any of them: the page
behind it has to stop scrolling, what is behind has to go inert, and the focus
has to stay inside. A `<dialog>` opened with `showModal()` has all three, and
Escape with them.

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

The `isOpen` is a `Signal` and not a `Prop`, because the platform writes it: the
reader presses Escape and the browser shuts the panel without asking, so a
one-way value would leave the program holding a dialog nobody can see. Write
`true` to open it and `false` to shut it. A headless test's
`page.key("Escape")` shuts it the same way, as every key a browser handles by
itself does what it does there. Opening the dialog moves the focus to the first
thing inside it that takes the focus. However the dialog shuts, the focus goes
back to the element that had it before the dialog opened.

The `styles` land on the panel, so a dialog is a card you drew. The scrim behind
it is a box over the whole viewport that holds the panel, black at half
strength and centring the panel. `scrimStyles` land on that box, after its own
look:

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

A tint, a blur, an `Opacity` that fades the panel with the scrim, and an
`AlignCross` or `Padding` that moves the panel all draw the same in a browser
and in a picture. A dialog opened inside an open one sits on top of it, its
scrim over the outer panel. A shut dialog draws nothing at all; an open
one is pinned to the viewport, so like every other pin it never decides how tall
a page is.

An open dialog is modal only while what holds it is drawn. Inside a stack that
`Removed` takes out, directly, under `At` or through a signal, it stays shut and
leaves the page alone, and it opens again when the stack comes back. Its
`isOpen` stays `true` the whole time. Nothing else hides a dialog: it sits above
every box, so a `VisuallyHidden`, see-through or clipped stack still shows it.

A test presses outside an open dialog with `pressOutside(label)`. `press` can't
do it, because everything behind the dialog is inert:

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

It presses the scrim, so it reaches only the dialog on top, the one Escape
shuts.

**An overlay that is not modal dismisses itself with `onPressOutside`.** A
dialog gets Escape and a backdrop press from the platform, but a menu, a popover
or a select does not — nothing watches for a press that lands elsewhere.
`onPressOutside` is one of the generic handlers every element node carries,
so set it on the panel — or on a `stack` around it — and write the overlay shut
there:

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

On the web it lowers to one document-level pointer listener, registered while
the element is mounted and taken away with it — so a node inside a `choose` that
shuts leaves no listener behind. A press *inside* the element is not one it
fires on: the reader presses once, and that press both dismisses the overlay and
acts on whatever it landed on, which is what the full-viewport scrim you might
reach for instead cannot do — it swallows the press and costs a focusable
element in the tab order besides. It adds no element of its own, so a picture is
a picture of the node's children, and a native painter, having no pointer to
press with, leaves the handler inert.

**A description that shows on hover is `tooltip`.** `onHover` and `onFocus`
could draw a bubble, but nothing would tie its text to the trigger, so a screen
reader would announce the trigger without it. A `tooltip` wraps the trigger, and
its `text` is announced with it.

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

It shows while the trigger is hovered or focused, and Escape hides it until
the pointer and the focus have both left. An `onKey` that claims the Escape
keeps it showing. The bubble sits under the trigger at its start edge, over
the rest of the page rather than pushing it down; `styles` land on it, so a
`Pin` moves it. It holds text and nothing else, so nothing in it can be pressed or
focused. Interactive content belongs in a `dialog`.

On the web the bubble is a `role="tooltip"` the trigger names with
`aria-describedby`. A browser's own `title` shows on hover only, never on
focus, so it isn't used. A snapshot in `.Hover` or `.Active` draws every
bubble on the page, `.Focus` and `.FocusWithin` draw the bubbles over a
trigger the keyboard can reach, and any other state draws none.

A test reads the description with `description(name)`, hovers with
`pointerMove`, focuses with `focus(name)` and presses a key with `key(name)`:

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

The document the test renders knows what the pointer and the focus are on,
so it draws the bubble only while they're on the trigger. That's the one place
`markup()` differs from `describe` in `.Hover`.

**The focus is a two-way signal.** `button`, `link`, `field`, `toggle`,
`picker`, `slider`, `filePicker`, `disclosure` and `stack` take a
`hasFocus: Signal<Bool>`, the shape
`Field.selection` has: the platform writes it as the focus moves, and writing
`true` moves the focus there. That's how a menu hands the focus back to its
trigger when Escape shuts it:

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

The same signal puts the focus inside a panel as it opens: write it before the
panel mounts, and the element takes the focus when it does. It keeps the focus
in an editor too, when a pressed suggestion row unmounts: the row's handler
writes the editor's signal. An element that unmounts with the focus has its
signal written `false`. If several signals are written `true` in one update,
the last one written gets the focus, wherever it is in the tree. A picker's is
its group's, true while any option has the focus, and a disclosure's is its
summary's.

`isInFocusOrder: Prop<Bool>` says whether Tab reaches an element. Left out, a
control is in the order and a stack isn't. Out of the order, `hasFocus` still
focuses it, which is roving focus: one tab, menu item or listbox option is in
the order, and the arrow keys write the next one's `hasFocus`. On the web
they're `tabindex`, `focus()` and `blur()`. When the window loses the focus,
the signal turns `false` but the element keeps it, so the focus comes back
with the window.

A snapshot reads the signal as the control's answer, the way a toggle's is for
`checked`: a field whose `hasFocus` is `true` paints its `On(.Focus, ...)` in
every picture, and one whose signal is `false` paints it in none.

A test moves the focus the way a reader does. `focus(name)` clicks into an
element, `tab()` and `shiftTab()` press Tab, `key(name)` presses any other key,
and `focused()` says what has the focus. In a field that keeps a `selection`,
the arrows, Home and End move the caret. `press` focuses the button it presses,
the way a browser's click does:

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

**Drag and drop is `onPointerDown`, `onPointerMove` and `onPointerUp`.** Each is
an omittable `fn(C, PointerAt) => ()` on every element. Here a reader picks a
row up and drops it onto another, which takes its place:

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

The press captures the pointer, the way `setPointerCapture` does, so the moves
and the release reach the pressed element even once the pointer outruns it.
Only `onPointerDown` and `onPointerUp` capture: `onPointerMove` alone just
follows the pointer. A press on a button or a link inside the element captures
at its first move, so a button works as a drag handle and still clicks when
pressed without moving. A field never hands its press over, so it keeps its
caret and drag selection.
`PointerAt` has the position against the element (`x`, `y`) and against the
viewport (`viewportX`, `viewportY`). It also has `overRow`: the key of the row
under the pointer, in the `each` the element is a row of. So a drop reads as
"onto row X" without measuring a single box. It looks through the element's
own row, so a row that follows the pointer still reports the row beneath it.

In a test, `drag(label, to)` picks up one element and drops it on another.
`pointerDown`, `pointerMove` and `pointerUp` take a name and a position, for a
test that cares where the pointer is. A test document has no layout, so the
name says what the pointer is over, and an element's `x` equals its
`viewportX`. A native painter has no pointer, so it leaves all three inert.

**A single choice is a `picker`, not a stack of buttons.** A radio group is
the browser's own model — one tab stop for the group, the arrow keys that move
*and* select, Space to select, `aria-checked` and the roving `tabindex` — and
all of it comes free the moment the options are `<input type="radio">` inside a
`role="radiogroup"`. A stack of buttons reaches none of it: a reader tabs
through every option and is told they are buttons. So `picker` is the one choice
primitive, and its `ChoiceStyle` picks the shape — `.Radio` (the default),
`.Segmented`, `.Menu` or `.Dropdown` — without changing the accessible model,
the way `field`'s `kind` picks an input's shape. It is a widget rather than a
`Role` and a `FieldKind` for the reason `form` and `dialog` are: a bare
`role="radiogroup"` would leave the options something other than radios, and a
`field` binds its `Signal<Str>` to one input, where a radio's value is the
group's.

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

Each option is a `(key, content)`: the key is what the signal holds when that
option is picked, and the content is any node drawn beside it — a `ui.text` for
a plain caption, or something richer when a plan wants a price under its name.
The signal holds the selected key, so the option whose key matches it is checked
and picking another writes its key back — two-way binding replaces a change
event the way it does for a `field`. A key no option carries checks nothing,
which is what an unset picker is. The styles land on the group, the box a row
lays out; the options are the widget's own elements sharing one `name`, and a
checked radio draws its dot — the reset's `:checked::before`, in the group's own
`Foreground`.

The sheet opens by dropping what a browser paints on one of these by itself —
the bevel on a button, the blue underline on a link, the border and the inner
shadow on a field, the size, the weight and the margins on a heading, the inset
border on a separator, the baseline a picture or an icon sits on — so your
styles are all there is. Those rules are `:where(...)`, which weighs nothing in
the cascade,
and only the elements the program actually builds get one. The same rules lay a
labelled control's `<label>` out as a row, give a checkbox its box and
its mark, and give a range its track, its bar and its thumb, and a class on any
of them beats them.

Three of the opening rules are about the page rather than about one element:

- **A size is the whole box.** `box-sizing: border-box`, so a `Width` beside a
  `Padding` or a `BorderWidth` counts them inside it and a full-width padded
  child stays inside its parent. It is what the headless painter measures too.
- **A container with no `Layout` is a column**, which is what `Layout`'s default
  says it is. `AlignMain` and `AlignCross` therefore mean something on a bare
  `stack`. The four table elements keep a browser's own table layout, because
  that is what the scene document mirrors for them.
- **The document carries no margin.** A browser puts eight pixels around
  `<body>`, which is where `mount` renders, so without this every page sits in a
  band of the browser's white. Nothing a program writes could reach it: this
  vocabulary has no margin at all.

## Mount inside a page you don't own

`mountIn` puts a tree inside the element with a given `id` and leaves the rest
of the page alone:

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

The opening rules above reach only inside the target, so the article keeps its
own layout. Themes land on the target too, not on `<body>`. Two trees in two
targets update on their own. A page with no element of that `id` gets an
`.Err`, and nothing on it changes.

**A designed focus ring replaces the platform's.** A browser paints its own
`outline` over anything you put on the focused element, so the sheet takes it
away from exactly the elements that draw a ring of their own — an
`On(.Focus, ...)` carrying a `Shadow`, `Shadows`, `BorderWidth` or `BorderEdge`.
A control that styles nothing keeps the platform's ring, and so does one whose
ring only starts at a breakpoint, because there is a width at which it paints
nothing.

**A list region is reset the same way.** A `stack` with a `.List` role is a
`ul`, and a browser marks and indents one by itself, so the sheet drops the disc, the
indent and the margin — a rail, a menu and a tab strip are all lists, and none
of them wants a bullet. `ListMarker(.Disc)` or `ListMarker(.Decimal)` asks for
marks back. They hang outside the item, as a browser's do, so give the list a
`PaddingEdge(.Start, ...)` for them to sit in.

Constant folding is what makes design tokens work. `.Background(Token.Surface.color())`
is a *call*, not a literal, and it still reaches the stylesheet: the extractor
inlines any function that is pure by its signature — no `ctx`, no
effect-carrying `self`, no allocator.

## Design tokens, and why exhaustiveness is the whole contract

A design token is a name whose value the app decides. Every package that uses
tokens declares its own closed vocabulary as an ordinary enum, with a
constructor answering a colour:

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

`style.token` answers a `Color.Token`, which holds an opaque reference and
nothing else, so a library's styles name only its own vocabulary and
`.Background(Token.Surface.color())` cannot name a token that does not exist. The
app closes the loop at mount, with **one theme per package it uses**: the
package's `themed` applied to the app's mapping, all of them in the list `mount`
takes.

**Exhaustiveness is the compatibility contract.** The day `cardlib` adds a
token, that `match` stops covering its type, and every consumer fails to compile
until it says what the new token is worth
([`match-not-exhaustive`](../reference/errors/match-not-exhaustive.md)). No
registry, no schema language, no default.

Chains resolve at mount, in one step: a library's token to the app's token to a
colour is followed until it reaches a value.

**A faded token is still that token.** `color.alpha(f)` answers the same colour
at `f` of its opacity, and on a token it stays a token:
`.BorderColor(Token.Ring.color().alpha(0.5))` is
`color-mix(in srgb, var(--cardlib-ring) 50%, transparent)`, so the theme still
decides the hue. That is what saves a design system from minting a
`var(--cardlib-ringSoft)` beside `var(--cardlib-ring)` and hand-blending the
pair in every theme, where the two drift apart the day one of them moves. A
colour written out
has nothing to defer and fades to a plain `Rgba`; `.Transparent` and `.Inherit`
answer themselves. The fraction is `0.0` to `1.0` and anything else is refused
([`alpha-out-of-range`](../reference/errors/alpha-out-of-range.md)),
because a `color-mix` percentage outside 0 to 100 makes the whole declaration
invalid and the element loses the colour rather than gaining a louder one.

`Opacity` is the other instrument and a different one: it fades the whole
element, content included, and `alpha` fades one of its colours.

**On the web, a token is a namespaced custom property.** A class in the
stylesheet reads `var(--cardlib-surface)`, where the namespace is the package,
so a library's tokens and an app's can never collide. The class therefore does
not depend on what the token turns out to be worth, and a theme is a `:root`
block of values written once at mount.

That is what makes dark mode free. `theme.switching(condition, whenTrue,
whenFalse)` takes a `Prop<Bool>`: a signal the app writes, a stored preference,
a media query bridged into one. When it changes the runtime writes the block of
values again. No class changes, no element is touched.

`theme.scheme(.Dark)` is a theme that binds no token and says only which scheme
the page is in — `color-scheme`, in the same `:root` block. It is what the
platform paints its own things in: a native control, the document scrollbar, a
date picker, the form autofill. Without it a page painted near-black still
reports itself light, and every one of those glares white. It belongs to the
app rather than to a package, and `switching` takes one on either side.

```buri
from "ui/prop" import { Prop };
from "ui/theme" import * as theme;
from "ui/theme" import { Theme };

export fn schemeFor(dark: Prop<Bool>): Theme {
    theme.switching(dark, theme.scheme(.Dark), theme.scheme(.Light))
}
```

`theme.page(background, foreground)` is the other one, and it says what the page
itself is painted in:

```buri
from "ui/theme" import * as theme;
from "ui/theme" import { Theme };

export fn ground(): Theme {
    theme.page(.Rgb(10, 10, 10), .Rgb(250, 250, 250))
}
```

That lands on the document — `background-color` and `color` on `body`, in the
same block — so the window is the ground colour to its edges and every box
inherits the text colour. A box inside the page cannot do this: it paints only
as far as it reaches, leaving the browser's white behind an overscroll and
anywhere the root box does not cover. Either colour may be a token, read the way
a class reads one, so switching the values switches the page.

## Snapshots

`platform/effect/testing`'s `snapshot` paints a tree and compares the PNG, byte for byte,
against a golden checked in beside the suite:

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

The last argument is `mount`'s, and it means the same thing: one theme per
package whose tokens the tree uses. The painter resolves them before it puts a
colour anywhere, so two calls with two theme lists give a component a light
golden and a dark one.

```sh
buri test //lib/cardlib --update    record test/__snapshots__/card.png
buri test //lib/cardlib             compare against it
```

A mismatch fails the test:

```text
the snapshot "card" changed: see test/__snapshots__/card.diff.png
```

That file is the golden washed out, with every differing pixel in magenta. The
next `--update` clears it.

**The toolchain paints it — no browser, no window, and no markup anywhere near
a snapshot file.** `taffy` lays out, `cosmic-text` shapes, `tiny-skia` paints,
and three Roboto faces ship with the toolchain. No system font is ever loaded,
hinting is off, layout rounds in exactly one place, and the PNG encoder is
written for this. So the same tree paints the same bytes on Linux and on macOS,
the comparison needs no tolerance, and a golden is worth checking in.

**Snapshots run natively.** A suite that says `test { backends: [JS] }` fails
the call, because the JavaScript runtime has no painter:

```text
the snapshot "card" was not painted: snapshots run natively, and this suite is JS
```

The graph runs there too: `signal`, `memo`, `watch` and the `Recorder` are all
native, so a suite that reads and writes signals needs no `backends: [JS]`
either. `platform/effect/testing`'s `render` is the part that still does — it wants a
document, and only a browser has one.

The rest is short:

- The context binds `Allocator` as well as `Ui`, because building the scene builds a
  string. The signature is
  `snapshot<C: Allocator + Ui>(ctx: C, name: Str, root: Node<C>, state: PaintState, themes: [Theme]): ()`.
- `state` is `ui/node`'s `PaintState`: `.Rest`, or one of `ui/style`'s
  `State`s. **A state reaches only an element a browser could put in it.**
  `.Hover` and `.Active` reach every element. `.Focus` reaches controls, links
  and boxes in the focus order, and `.FocusWithin` the elements holding one.
  `.Disabled` reaches controls given no `isDisabled` flag, and `.Checked`
  reaches nothing, because a toggle's own signal answers. A hovered card and a
  resting one are two snapshots of one tree.
- **The picture is the size of what is in it.** The page is 800 CSS pixels
  across and as tall as the paint came to, never less than one line. So a
  snapshot of a button is the size of a button, and a page taller than a screen
  is painted whole rather than stopping half way down. Where paint runs past
  the page sideways — a dock pinned wider than it, a bleed, a translate off the
  edge — the picture is wider too, and the layout still ran against the 800.
- **800 across is stated because things resolve against it.** `At(.Small)` and
  every percentage width are measured from the page, so its width may not
  depend on what the tree turned out to hold. `snapshotWide` is the same call
  with that width stated:

  ```text
  snapshotWide(ctx, "card-narrow", card(.Const("Ada")), .Hover, [], 390);
  ```

  which is how one tree is painted either side of a breakpoint. Only the width
  is stated: the height is still the paint's, because a height a test picks is
  a height that cuts something off.
- **To paint a page after a press, snapshot what `render` answered:**

  ```text
  let page = render(ctx, rows());
  page.press("Open");
  page.snapshot("rows-open", []);
  ```

  The free `snapshot` builds its tree again, so a `signal` an `each` row makes
  starts over and the menu paints shut. `page.snapshot` paints the page the
  presses, fills and focus moves went to, and `page.snapshotWide(name, themes,
  width)` does it at another width. Neither takes a state: the page is painted
  at rest.
- A snapshot name is a file name: never empty, never holding a path separator.
  It names one golden, and the first test in a run to use it takes it. A
  later call with the name, `--update` or not, must paint the same picture,
  which is how a scene and its plainer twin share a golden. One that paints
  another fails:

  ```text
  the snapshot "card" was already taken by lib/cardlib/test/card.buri "the card"
  ```
- `.FontSize` and `.LineHeight` bottom out at one pixel. Zero is a size a
  program may ask for and not a picture anyone can compare.
- **A decorative image's `currentColor` is the colour its element paints in**,
  so a golden shows a glyph following the `Foreground` around it and turning over
  between two themes. An `.AccessibilityText` image's is black whatever the page
  says, because its source is a document of its own.
- **A snapshot fetches nothing**, so an image paints from its source or not at
  all. A `data:` URI holding a PNG paints at its own pixel size, and one holding
  an SVG is drawn at whatever size the box is — shapes, paths, transforms and
  text, but no `tspan`, gradients or CSS. Every other source — an address, a
  path, an interlaced PNG — paints a framed grey placeholder at the size the box
  around it declared.
- `.Position(.PinViewport)` is measured against the page, so a dock pinned to
  the bottom right lands in the bottom right however deep it was written, and it
  paints over everything else. The page it is measured against is the flow's:
  the tree settles how tall the picture is, and the pin is placed on it — so a
  bottom-pinned dock sits on the last row of the tree rather than a screenful
  below it. Inside a box with a `.Translate` or a `.BackdropBlur`, it is
  measured from the nearest such box, as a browser does.
- `.Position(.PinAnchor)` hangs from its `Flow` box and paints over the whole
  page, out of every clip, the way a browser's top layer does. So does a
  tooltip's bubble. Its pins place it the way a plain `Pin` would, and an axis
  with no pin is centred on the anchor. With no `Flow` box around it, it is
  measured from the page. A `.Translate` around it, or on its `Flow` box,
  doesn't move it, and neither does one around an open dialog. A `Fallback`, a
  `FitRoom` or a `Shift` measures the room the page leaves it, and the page is
  the whole picture.
- A pinned box with no `.Width` and one side pinned shrinks to fit its content
  in the room between that pin and the far side of the box it is measured
  from, as a browser does. It is never narrower than its widest child. A
  child's percentage width counts as no width while it fits, then takes its
  share of the width that came out.
- A `.Clip` or a `.Scroll` is measured at its own box. It cuts what is under
  it, so what a reader would have to scroll to see is not what the picture is
  tall enough to show.
- `.Table` stacks its rows and a `.TableRow` divides into one equal column per
  child, so a column lines up down the table. `.ColumnHeader` and `.RowHeader`
  are bold and centred, which is what a browser does to a `<th>`.
- A table entry stacks its children like a column, in a browser too. Any
  child written straight into a `.TableRow` gets a column of its own, and one
  in a `.Table` gets a row. A `.TableRow` with no `.Table` is a table of one
  row. A shut or open dialog takes no column. A pinned box and one held to the
  viewport keep an empty column, as a browser gives them one, and a pinned box
  is measured from its row. A `.Cell`, `.ColumnHeader` or `.RowHeader` outside
  any row is a plain box, with the header still bold and centred.
- **A `.Password` field's value is never painted.** It is one • per
  character, the way a browser draws `<input type="password">`, so a recorded
  golden holds the width of the secret and none of it. `.Multiline` is the one
  kind that wraps; the other four paint alike, because the reset takes away the
  chrome a browser would tell them apart by.
- **A `slider` is painted as the slider it is**: a bar across the middle
  of the track and a round thumb on it at the value, both in the control's
  `Foreground`. Its value never appears as text — a browser draws no number for
  one either. A value outside the bounds is clamped into them, which is what HTML
  says a `value` attribute is worth. On a track shorter than one line the
  thumb shrinks to fit the box.
- **A `filePicker` is painted as its button**: the label in the picker's
  styles. The hidden file input draws nothing.
- `ui/node`'s `describe(ctx, root, state)` answers the scene document `snapshot`
  paints — every prop read, every style expanded, every child in order. Print it
  when a snapshot surprises you.

A `box-shadow`'s blur is three integer box passes over a coverage mask — the
approximation the SVG filter specification writes down for a Gaussian, and what
a browser does for a shadow. Integers, so the bytes are the same bytes on every
machine.
