//! Static style extraction: `ui/style` literals in, atomic classes out.
//!
//! Two commitments decide the shape of this file. **Nothing is generated at run
//! time, ever** — so every class name and every rule in the stylesheet is
//! written here, at compile time. And **one atomic class per distinct property
//! value, deduped across the whole build** — so two modules that ask for the
//! same padding must arrive at the same class without having seen each other.
//!
//! ## Why a class name is derived rather than allocated
//!
//! A counter handing out `.c1`, `.c2` would make the name of a class depend on
//! what else the build contains, which is exactly the property that stops a
//! module from being compiled on its own. So a class is named after *what it
//! is*: the property, the condition it is scoped to, and an injective key for
//! the value. `.p-8` is eight pixels of padding wherever it was written, in
//! whichever module, in whichever order the build walked them. Dedup is then
//! not an algorithm at all — two identical rules are literally the same string
//! — and the link step is a merge that cannot disagree with itself, which is
//! what `buri build --check-reproducible` needs.
//!
//! ## Where a style is extracted
//!
//! Only where it reaches a node. To the rest of the program a `Style` is an
//! ordinary enum: a match on one, or a comparison, sees the variant the source
//! wrote. [`Flow`] finds the positions whose value a node is given: a field of
//! a `ui/node` literal, an argument to a `ui/node` function, and whatever flows
//! into one of those through a local, a parameter, a result or a constant.
//! A style that folds where a node is given it is extracted right there, so
//! the `let`, field or function it came from keeps the variant it names.
//!
//! A node given a parameter, a field or a result instead has it wrapped in
//! `ui/style/classify`'s `classify`, which names each class the way this pass does and
//! looks it up among the `(name, class)` pairs this pass found for the values
//! that can reach it. Which values are wrapped is decided by type, not by how
//! the value is written: a `Style`, a `[Style]`, and an `Option<[Style]>`
//! (through `classifyOption`) all are. Those values stay what the source
//! wrote, and the sheet holds their classes because [`survey`] counts each
//! one where it's written.
//! When the pass saw every value that can reach a `classify`, a test build
//! stops on a name it found no class for: that is a compiler bug.
//!
//! ## What the runtime is left with
//!
//! A style that folded is replaced, in the typed tree, by the
//! `Style::Extracted` variant: a `Classes`, holding a list of `(slot, class)`
//! pairs. `Classes` has a private field, so only `ui/style` and this pass can
//! build one, which is what keeps the variant unwritable. The *slot* is the
//! conflict key — the property, its condition, and the edge or corner where the
//! property names one — so the runtime's last-wins resolution is a scan over
//! compiler-assigned pairs, choosing between classes that are already in the
//! stylesheet. It never builds one.
//!
//! ## What is refused, and what merely degrades
//!
//! A style the interpreter cannot reduce degrades to the inline tier, which is
//! where `Computed` already lives; that is the design's documented default and
//! it is what lets folding get better wave by wave with no correctness window.
//! The tier keeps the value's place in the cascade either way. A property with
//! a finite set of values ships every value's class, and the node's `classify`
//! picks the one the value names at run time. Any other property writes only
//! its open part inline, as a `--buri-…` custom property its `-var` rule reads.
//! So a value handed through a parameter, a local, a result or a conditional
//! still gives way to an `At` or `On` rule, as one written in place does.
//!
//! `On` and `At` are the exception, because a pseudo-class and a media query
//! have nowhere to degrade *to*: there is no inline form of `:hover`. Styles
//! under one of those are statically known or the program is rejected
//! (`style-not-static`).

use crate::compiler::modules::Loaded;
use crate::compiler::semantics::consteval::{bound, Env, Folder, Value};
use crate::compiler::semantics::resolve::{own_fn, own_type, BodyMap, ConstMap, Scopes, Walked};
use crate::compiler::semantics::typed::{self, ExprKind, Magnitude};
use crate::compiler::semantics::types::{
    ConstId, FnId, FuncIdx, LocalId, MethodId, ModuleId, Tables, TraitId, Ty, TyConId, TyKind,
    VariantId,
};
use crate::diagnostics::{Diagnostic, Diagnostics, Span};
use crate::hash::{Map as HashMap, Set as HashSet};
use std::cell::{Cell, RefCell};

// ---------------------------------------------------------------------------
// The vocabulary's tag numbers.
//
// `ui/style`'s variant order is load-bearing and its module header says so:
// the JavaScript runtime reads a `Style` by its tag, and the stylesheet is
// written in property order so that a narrower property declared later
// overrides a broader one declared earlier. These constants are the other half
// of that contract.
// ---------------------------------------------------------------------------

const STYLE_GROUP: usize = 0;
const STYLE_ON: usize = 1;
const STYLE_AT: usize = 2;
const STYLE_WHEN: usize = 3;
const STYLE_COMPUTED: usize = 4;
const STYLE_EXTRACTED: usize = 5;
/// `Pin(Edge, Length)`.
const STYLE_PIN: usize = 15;
/// `Position(Position)`.
const STYLE_POSITION: usize = 16;
/// `PaddingEdge(Edge, Length)`.
const STYLE_PADDING_EDGE: usize = 23;
/// `BorderWidth(Length)`.
const STYLE_BORDER_WIDTH: usize = 33;
/// `BorderEdge(Edge, Length)`.
const STYLE_BORDER_EDGE: usize = 34;
/// `RadiusCorner(Corner, Length)`.
const STYLE_RADIUS_CORNER: usize = 38;
/// `Shadow(Shadow)`.
const STYLE_SHADOW: usize = 40;
/// `Shadows([Shadow])`, which writes the same declaration and so shares
/// `Shadow`'s conflict slot.
const STYLE_SHADOWS: usize = 41;
/// `Truncate(Int)`.
const STYLE_TRUNCATE: usize = 52;
/// `ListMarker(ListMarker)`.
const STYLE_LIST_MARKER: usize = 54;
/// `Bleed(Edge, Length)`, declared last because nothing else writes a margin.
const STYLE_BLEED: usize = 55;
/// `Animation`: the one property whose rules are guarded by the reader's motion
/// preference, and the one that needs keyframes beside its rules.
const STYLE_ANIMATION: usize = 62;
/// `Removed(Bool)`, whose unconditional rules `stylesheet` writes as width
/// ranges rather than one rule per class.
const STYLE_REMOVED: usize = 63;
/// `Style::Fallback` and `Style::FitRoom`, which [`popover_reset`] looks for.
const STYLE_FALLBACK: usize = 67;
const STYLE_FIT_ROOM: usize = 68;
/// `Style::Shift`.
const STYLE_SHIFT: usize = 69;

/// `ui/style`'s `Layout::Grid`, the one layout whose value is open-ended.
const LAYOUT_GRID: usize = 4;

/// `ui/style`'s `State::Focus`, which is `:focus-visible`. The one state the
/// sheet says anything about beyond the class that names it.
const STATE_FOCUS: u8 = 1;

/// `ui/style`'s `Color`, for the two variants that carry an alpha: `Rgba`, and
/// the `Faded` token `alpha` answers for one.
const COLOR_RGBA: usize = 1;
const COLOR_FADED: usize = 5;

// `ui/node`'s `NodeKind`, whose variant order is load-bearing for the same
// reason and says so in its own comment. Only the ones that lower to an
// element a browser paints chrome on are named here.
const NODE_HEADING: usize = 2;
const NODE_BUTTON: usize = 5;
/// An `<a>`. `link` and `routeLink` are one variant now — the anchor a route
/// link renders is a link's — so this one index carries the anchor reset for
/// both.
const NODE_LINK: usize = 6;
const NODE_IMAGE: usize = 7;
const NODE_ICON: usize = 8;
const NODE_FIELD: usize = 9;
/// A `<input type="range">`, which draws a track and a thumb of its own. The
/// range chrome-reset lives inside the field reset — it is what sized the old
/// `FieldKind.Range` — so a slider asks for the same `field` reset even where
/// the program builds no text field.
const NODE_SLIDER: usize = 10;
const NODE_TOGGLE: usize = 11;
/// A picker, whose options are `<input type="radio">` drawing a dot of their
/// own, so it takes the same radio-group reset.
const NODE_PICKER: usize = 12;
/// A form's action, which is a `<button>` like `button`'s and takes the same
/// reset.
const NODE_SUBMIT: usize = 14;
const NODE_DIALOG: usize = 15;
/// `progress` lowers to a plain `<div>`, which the container reset already
/// reaches, so it needs no chrome cleared and is not named here. `disclosure`
/// lowers to `<details>`/`<summary>`, which a browser paints a marker and a
/// block layout on by itself.
const NODE_DISCLOSURE: usize = 16;
/// A file picker, whose control is a `<button>` like `button`'s and takes the
/// same reset. Its `<input type="file">` is `hidden`, so it needs none.
const NODE_FILE_PICKER: usize = 23;
/// A tooltip, whose bubble a browser has to be told where to put and to hide:
/// the reset's `display` beats a browser's own `[hidden]`.
const NODE_TOOLTIP: usize = 24;
/// A drawing, an inlined `<svg>` like an icon's, which takes the same reset.
const NODE_DRAWING: usize = 25;

/// `ui/node`'s `Role::List` and `Role::Separator`, the two roles that lower to
/// an element a browser paints something on by itself. A role is written at the
/// call site rather than inside `region`, so these are the literals the walk
/// looks for.
const ROLE_LIST: usize = 7;
const ROLE_SEPARATOR: usize = 10;
/// `ui/node`'s `Role::Table`, which lowers to a real `<table>`. A browser's own
/// sheet leaves `border-collapse: separate; border-spacing: 2px` standing, so a
/// 1px border on each box paints two pixels from its neighbour's and the rule a
/// design system draws across a row comes out broken. The reset collapses the
/// borders, which is the continuous line the headless painter already draws and
/// what every design system's base layer does.
///
/// Every table role from `Table` to `Cell` asks for the reset: a program can
/// write a `.TableRow` or a `.Cell` with no `.Table`, and the runtime holds a
/// row outside a table in a `<table>` of its own.
const ROLE_TABLE: usize = 13;
const ROLE_CELL: usize = 17;

/// One rule in the emitted stylesheet.
///
/// Carries what it is scoped to as well as its text, because the sheet is
/// grouped by media query and ordered by property, and neither can be
/// recovered from a rendered rule.
#[derive(Clone, Debug)]
pub struct StyleRule {
    /// The class name, derived from the property, the condition and the value.
    pub class: String,
    /// The property's variant index in `Style`, which is the order rules are
    /// written in.
    pub property: u16,
    /// The pseudo-class this rule is scoped to, as a `State` variant index.
    pub state: Option<u8>,
    /// The breakpoint this rule is scoped to, as a `Screen` variant index.
    pub screen: Option<u8>,
    /// Selector suffix and declarations, one entry per rule the property needs.
    /// Almost always one entry with an empty suffix; `Layout(.Layers)` is the
    /// case that needs two, because stacking is a fact about the children.
    pub blocks: Vec<(&'static str, String)>,
}

/// A condition a style is scoped to. Both halves may be set at once —
/// `At(.Medium, [.On(.Hover, [...])])` is a hover rule inside a media query.
///
/// One state and one breakpoint, never two of either: a nested `On` replaces
/// the state it was nested in, which is what `ui/style`'s own documentation
/// says, because two pseudo-classes at once is a rule the vocabulary has no
/// way to name.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct Cond {
    state: Option<u8>,
    screen: Option<u8>,
}

impl Cond {
    fn is_plain(self) -> bool {
        self.state.is_none() && self.screen.is_none()
    }

    /// The class-name prefix: breakpoint first, then state, so that a reader
    /// scanning a class attribute sees the coarser scope first.
    fn prefix(self) -> String {
        let mut out = String::new();
        if let Some(s) = self.screen {
            out.push_str(SCREENS.get(s as usize).map_or("", |s| s.0));
            out.push('_');
        }
        if let Some(s) = self.state {
            out.push_str(STATES.get(s as usize).map_or("", |s| s.0));
            out.push('_');
        }
        out
    }

    /// The conflict slot's contribution. `0` in each half means "unconditional",
    /// so an unconditional rule and a hover rule never resolve against each
    /// other — which is the point: they apply at different times.
    fn code(self) -> u32 {
        let state = self.state.map_or(0, |s| u32::from(s).saturating_add(1));
        let screen = self.screen.map_or(0, |s| u32::from(s).saturating_add(1));
        state.saturating_mul(5).saturating_add(screen)
    }
}

/// How many conditions a property divides into: eight states counting "none",
/// by five breakpoints counting "none", which is what `Cond::code` numbers.
///
/// `ui/node`'s `slotState` divides a slot by this to read a condition back, so
/// a state added to `ui/style` moves both.
const CONDITIONS: u32 = 40;

/// How many sub-keys a property divides into: the four `Edge`s — which is also
/// the four `Corner`s — and the one a `Pin` keeps its `position` in.
const SUB_KEYS: u32 = 5;

/// The sub-key a `Pin`'s `position` sits in, past the four edges.
const PIN_FLOW: u32 = 4;

/// What `Position(.Flow)` writes after `position:`: in the flow, and the
/// anchor a `PinAnchor` panel inside it is placed against, scoped to its own
/// subtree so that a panel finds its nearest `Flow` ancestor.
const FLOW_ANCHOR: &str = "relative;anchor-name:--buri-flow;anchor-scope:--buri-flow";

/// What `Position(.PinAnchor)` writes after `position:`: fixed, which the
/// runtime lifts into the top layer, placed against the nearest `Flow`
/// ancestor. `position-area: center` makes the anchor's box the containing
/// block, so a pin is measured from it and a percentage is of its size. The
/// painter reads `position-anchor` as the same box: placed against the
/// nearest `anchor-name`, out of every clip, and painted in the top layer.
///
/// That area also centres the panel in each axis, pinned or not, so the
/// alignment in each axis comes from the pins the panel has (#360): see
/// [`PIN_ALIGNMENT`]. A `Fallback` or a `FitRoom` swaps the area for the room
/// past the anchor ([`ANCHOR_ROOM`]), which a browser needs to try a flip in.
const PIN_ANCHOR: &str = "fixed;position-anchor:--buri-flow;position-area:center;\
                          align-self:var(--buri-pin-y);justify-self:var(--buri-pin-x)";

/// What each `Pin` edge adds beside its inset, in `Edge`'s order, so that a
/// `PinAnchor` panel aligns the way a pinned box does: to the edge pinned in
/// an axis, stretched between two, and centred with none.
///
/// The alignment in an axis is `--buri-pin-y` (or `-x`). With the start edge
/// unpinned it reads `--buri-pin-y-end`, `center` unless the end edge is
/// pinned. The start edge points it at `--buri-pin-y-both` instead, `start`
/// unless the end edge is pinned too. [`ANCHOR_RESET`] sets the unpinned
/// values, under every class. A stretch of a box with a size is placed at the
/// start, as a box pinned at both edges is.
///
/// `--buri-area-y` (or `-x`) is the area [`ANCHOR_ROOM`] places the panel in,
/// chosen the same way: from the anchor's start edge to the viewport's end
/// with the start edge pinned, the other way with the end edge pinned, the
/// anchor's own box with both and the whole viewport with neither.
///
/// Each alignment but `stretch`, which can't take one, starts with
/// `--buri-over-y` (or `-x`): `unsafe` from [`ANCHOR_RESET`], so that a
/// browser leaves a panel that runs off the page where its pins put it, or
/// nothing under a [`SHIFTS`] class, so that it slides the panel back.
const PIN_ALIGNMENT: [&str; 4] = [
    "--buri-pin-y:var(--buri-pin-y-both);--buri-area-y:var(--buri-area-y-both)",
    "--buri-pin-y-end:var(--buri-over-y,) end;--buri-pin-y-both:stretch;\
     --buri-area-y-end:span-block-start;--buri-area-y-both:center",
    "--buri-pin-x:var(--buri-pin-x-both);--buri-area-x:var(--buri-area-x-both)",
    "--buri-pin-x-end:var(--buri-over-x,) end;--buri-pin-x-both:stretch;\
     --buri-area-x-end:span-inline-start;--buri-area-x-both:center",
];

/// The alignment a `PinAnchor` panel with no pin has, which its pins'
/// [`PIN_ALIGNMENT`] overrides, and the area and pin lengths [`ANCHOR_ROOM`]
/// reads. A custom property is inherited, so a panel inside a pinned box
/// starts from these rather than from the box's. [`TRY_RESET`] goes beside it.
const ANCHOR_RESET: &str = "--buri-pin-y:var(--buri-pin-y-end);\
                            --buri-pin-y-end:var(--buri-centre-y);\
                            --buri-pin-y-both:var(--buri-over-y,) start;\
                            --buri-pin-x:var(--buri-pin-x-end);\
                            --buri-pin-x-end:var(--buri-centre-x);\
                            --buri-pin-x-both:var(--buri-over-x,) start;\
                            --buri-centre-y:var(--buri-over-y,) center;\
                            --buri-centre-x:var(--buri-over-x,) center;\
                            --buri-over-y:unsafe;--buri-over-x:unsafe;\
                            --buri-area-y:var(--buri-area-y-end);--buri-area-y-end:span-all;\
                            --buri-area-y-both:span-block-end;\
                            --buri-area-x:var(--buri-area-x-end);--buri-area-x-end:span-all;\
                            --buri-area-x-both:span-inline-end";

/// Leaves each edge's `--buri-try-…` unset, for [`ANCHOR_RESET`] and for a box
/// with a `Fallback` or a `FitRoom` that isn't a `PinAnchor` panel.
const TRY_RESET: &str = "--buri-try-block-start:initial;--buri-try-block-end:initial;\
                         --buri-try-inline-start:initial;--buri-try-inline-end:initial";

/// What `Fallback` and `FitRoom` write: the panel placed in the area its pins
/// choose ([`PIN_ALIGNMENT`]) rather than in its anchor's box, so its inset
/// containing block is the room the viewport leaves on that side. That room is
/// what a browser checks a fallback against and what `FitRoom` measures. Each
/// inset is re-read from the pin's `--buri-try-…` ([`anchored`]), which
/// measures a percentage from the anchor still. An axis with no pin is centred
/// on the anchor across the whole viewport.
const ANCHOR_ROOM: &str = "position-area:var(--buri-area-y) var(--buri-area-x);\
                           --buri-centre-y:var(--buri-over-y,) anchor-center;\
                           --buri-centre-x:var(--buri-over-x,) anchor-center";

/// [`ANCHOR_ROOM`]'s insets, apart so that a tooltip's reset can give them
/// the weight of a class.
const ROOM_INSETS: &str = "inset-block-start:var(--buri-try-block-start);\
                           inset-block-end:var(--buri-try-block-end);\
                           inset-inline-start:var(--buri-try-inline-start);\
                           inset-inline-end:var(--buri-try-inline-end)";

/// What each `Fallback` adds to [`ANCHOR_ROOM`], in declaration order.
const FALLBACKS: [(&str, &str); 3] = [
    ("block", "flip-block"),
    ("inline", "flip-inline"),
    ("both", "flip-block,flip-inline,flip-block flip-inline"),
];

/// What `FitRoom` adds to [`ANCHOR_ROOM`] for each `Axis`: a maximum of the
/// room its area leaves past its pins, and, beside a `Fallback`, the side with
/// more of it first.
const ROOMS: [(&str, &str); 3] = [
    (
        "x",
        "max-width:calc(100% - var(--buri-try-inline-start,0px) - \
         var(--buri-try-inline-end,0px));position-try-order:most-inline-size",
    ),
    (
        "y",
        "max-height:calc(100% - var(--buri-try-block-start,0px) - \
         var(--buri-try-block-end,0px));position-try-order:most-block-size",
    ),
    (
        "both",
        "max-width:calc(100% - var(--buri-try-inline-start,0px) - \
         var(--buri-try-inline-end,0px));max-height:calc(100% - \
         var(--buri-try-block-start,0px) - var(--buri-try-block-end,0px));\
         position-try-order:most-block-size",
    ),
];

/// What `Shift` writes for each `Axis`: no `unsafe` before the alignment on
/// that axis ([`PIN_ALIGNMENT`]), which leaves a browser's default: a panel
/// that runs off the page slides back onto it.
const SHIFTS: [(&str, &str); 3] = [
    ("x", "--buri-over-x:initial"),
    ("y", "--buri-over-y:initial"),
    ("both", "--buri-over-x:initial;--buri-over-y:initial"),
];

/// A pin's length as [`ANCHOR_ROOM`] re-reads it: a percentage of the
/// anchor's size, `down` it or across it, whatever area the panel is placed
/// in, or of the containing block's where no anchor holds the box. Any other
/// length is as written. `ui_node.buri`'s `pinned` and `runtime.js`'s
/// `$tree_style_collect` write the same for a pin the compiler didn't fold.
fn anchored(length: &str, down: bool) -> String {
    match length.strip_suffix('%') {
        Some(n) => {
            let side = if down { "height" } else { "width" };
            format!("calc(anchor-size({side}, 100%) * {n} / 100)")
        }
        None => length.to_owned(),
    }
}

/// The conflict slot: the property, the sub-key where the property has one,
/// and the condition, packed into one number the runtime compares for equality.
///
/// The sub-key is what stops two `Pin`s from colliding. A property is usually
/// one declaration, so its variant is the whole key — but `Pin`, `PaddingEdge`
/// `BorderEdge` and `Bleed` name an *edge* and `RadiusCorner` names a *corner*,
/// and two of them naming different ones write different declarations and
/// compose. `ui/style` says so in each variant's documentation, and the sub-key
/// is how the slot says it too.
///
/// The one place the key is *not* the variant is `Shadows`, which writes the
/// same `box-shadow` `Shadow` does. Two spellings of one declaration are one
/// slot, so the last written wins rather than both landing on the element.
fn slot(variant: usize, sub: u32, cond: Cond) -> Option<u32> {
    let variant = if variant == STYLE_SHADOWS {
        STYLE_SHADOW
    } else {
        variant
    };
    let variant = u32::try_from(variant).ok()?;
    variant
        .checked_mul(SUB_KEYS)?
        .checked_add(sub)?
        .checked_mul(CONDITIONS)?
        .checked_add(cond.code())
}

/// The variable-backed rules for a dynamic value the compiler could not fold
/// (#195). A dynamic value is written inline as the custom property
/// `--buri-<name>`, and the rule on `.<name>-var` reads it out where `$` stands
/// below, so the property comes from the stylesheet like any other and an
/// `At`/`On` rule can still override it at its breakpoint, rather than an
/// inline declaration outranking every rule at every width.
///
/// The custom property holds only what's open about the value; the rest is in
/// the rule. A property keyed by an edge or a corner has a rule per edge or
/// corner, named after the CSS one where `@` stands (`pe-inline-start-var`),
/// since its CSS property isn't known until its value is. `Truncate` reads its
/// line count past zero, and at zero takes `trunc-0`, the class a zero written
/// in place takes: a line count of zero writes no `display`. `Shadows` shares
/// `Shadow`'s class, and `Layout`'s rule is a grid's, the one layout whose
/// value is open. Empty for a property of a few values, whose classes
/// [`every_value`] lists.
fn variable_rules(variant: usize) -> Vec<StyleRule> {
    const EDGES: [&str; 4] = ["block-start", "block-end", "inline-start", "inline-end"];
    const CORNERS: [&str; 4] = ["start-start", "start-end", "end-start", "end-end"];
    let (name, keys, declarations): (&str, &[&str], &str) = match variant {
        6 => ("lay", &[], "display:grid;grid-template-columns:$"),
        12 => ("grow", &[], "flex-grow:$"),
        13 => ("shrink", &[], "flex-shrink:$"),
        14 => ("span", &[], "grid-column:$"),
        STYLE_PIN => ("pin", &EDGES, "position:absolute;inset-@:$"),
        17 => ("gap", &[], "gap:$"),
        18 => ("gapx", &[], "column-gap:$"),
        19 => ("gapy", &[], "row-gap:$"),
        20 => ("p", &[], "padding:$"),
        21 => ("px", &[], "padding-inline:$"),
        22 => ("py", &[], "padding-block:$"),
        STYLE_PADDING_EDGE => ("pe", &EDGES, "padding-@:$"),
        24 => ("w", &[], "width:$"),
        25 => ("h", &[], "height:$"),
        26 => ("minw", &[], "min-width:$"),
        27 => ("maxw", &[], "max-width:$"),
        28 => ("minh", &[], "min-height:$"),
        29 => ("maxh", &[], "max-height:$"),
        30 => ("ar", &[], "aspect-ratio:$"),
        31 => ("bg", &[], "background-color:$"),
        32 => ("fg", &[], "color:$"),
        STYLE_BORDER_WIDTH => ("bw", &[], "border-style:solid;border-width:$"),
        STYLE_BORDER_EDGE => ("be", &EDGES, "border-@-style:solid;border-@-width:$"),
        35 => ("bc", &[], "border-color:$"),
        37 => ("r", &[], "border-radius:$"),
        STYLE_RADIUS_CORNER => ("rc", &CORNERS, "border-@-radius:$"),
        39 => ("op", &[], "opacity:$"),
        STYLE_SHADOW | STYLE_SHADOWS => ("sh", &[], "box-shadow:$"),
        42 => ("ff", &[], "font-family:$"),
        43 => ("fs", &[], "font-size:$"),
        46 => ("lh", &[], "line-height:$"),
        47 => ("ls", &[], "letter-spacing:$"),
        STYLE_TRUNCATE => (
            "trunc",
            &[],
            "display:-webkit-box;-webkit-box-orient:vertical;overflow:hidden;\
             -webkit-line-clamp:$",
        ),
        STYLE_BLEED => ("bleed", &EDGES, "margin-@:$"),
        56 => ("tr", &[], "transform:$"),
        59 => ("bdblur", &[], "backdrop-filter:$"),
        60 => ("caret", &[], "caret-color:$"),
        STYLE_ANIMATION => ("anim", &[], "animation:$"),
        66 => ("order", &[], "order:$"),
        _ => return Vec::new(),
    };
    // `Shadows` writes `Shadow`'s declaration, so its rule sorts as one.
    let folded = if variant == STYLE_SHADOWS {
        STYLE_SHADOW
    } else {
        variant
    };
    let rule = |name: String, declarations: String| StyleRule {
        blocks: vec![(
            "",
            declarations.replace('$', &format!("var(--buri-{name})")),
        )],
        class: format!("{name}-var"),
        property: u16::try_from(folded).unwrap_or(0),
        state: None,
        screen: None,
    };
    let mut rules: Vec<StyleRule> = if keys.is_empty() {
        vec![rule(name.to_owned(), declarations.to_owned())]
    } else {
        keys.iter()
            .zip(PIN_ALIGNMENT)
            .map(|(key, aligned)| {
                let mut declared = declarations.replace('@', key);
                if variant == STYLE_PIN {
                    declared = format!("{declared};{aligned}");
                }
                rule(format!("{name}-{key}"), declared)
            })
            .collect()
    };
    if variant == STYLE_TRUNCATE {
        let mut zero = Vec::new();
        let _ = property(variant, &[Value::Int(0)], Cond::default(), &mut zero);
        rules.extend(zero.into_iter().map(|(_, rule)| rule));
    }
    rules
}

/// The sub-key a property's value falls in: the edge or corner it names, or
/// nothing. Both are four values, so one numbering serves both.
fn sub_key(variant: usize, args: &[Value]) -> u32 {
    match variant {
        STYLE_PIN | STYLE_PADDING_EDGE | STYLE_BORDER_EDGE | STYLE_RADIUS_CORNER | STYLE_BLEED => {
            args.first()
                .and_then(Value::as_variant)
                .and_then(|(edge, _)| u32::try_from(edge).ok())
                .unwrap_or(0)
        }
        _ => 0,
    }
}

/// `(class prefix, selector, min-width)`, in `Screen`'s declaration order.
/// Mobile-first: every one of these is a floor, so a larger tier overrides a
/// smaller one by being written later.
const SCREENS: [(&str, &str); 4] = [
    ("sm", "40rem"),
    ("md", "48rem"),
    ("lg", "64rem"),
    ("xl", "80rem"),
];

/// `(class prefix, selector suffix)`, in `State`'s declaration order.
const STATES: [(&str, &str); 7] = [
    ("hover", ":hover"),
    // `:focus-visible` rather than `:focus`, so a mouse press does not draw a
    // focus ring — which is what the vocabulary's `Focus` promises.
    ("focus", ":focus-visible"),
    // The container's state rather than the element's: something inside it has
    // the keyboard, which is what an input group rings on.
    ("focuswithin", ":focus-within"),
    ("active", ":active"),
    ("disabled", ":disabled"),
    ("checked", ":checked"),
    // An attribute rather than a pseudo-class, and the one state that is: a
    // program marks a control invalid and `:invalid` is a browser's own
    // verdict on its own constraints, which no program can reach. The
    // attribute is what a reader is told too, so the ring and the
    // announcement are one fact.
    ("invalid", "[aria-invalid=true]"),
];

// ---------------------------------------------------------------------------
// The pass
// ---------------------------------------------------------------------------

/// What one run of the pass found, kept apart by where it was found.
///
/// Apart because a run over a compilation that opens with a base
/// (`resolve::Base`) walks only what came after it, and the rules have to come
/// out in the order one run over everything would have found them in:
/// constants before bodies, and each in id order, which puts the base's first
/// within each. [`Styled::after`] is that merge.
#[derive(Default)]
pub struct Styled {
    /// The rules the constants produced, in walk order.
    pub const_rules: Vec<StyleRule>,
    /// The rules the bodies produced, in walk order.
    pub body_rules: Vec<StyleRule>,
    /// The classes each style that folded where no node is given it stands
    /// for, by where it was written: what [`survey`] counts in its place.
    pub sources: Sources,
    /// What the base's constants and bodies are once the pass has rewritten
    /// them, where it did. Empty for a run that is not a base's.
    pub consts: ConstMap,
    pub bodies: BodyMap,
}

/// The classes a style left standing as a value stands for, by its span.
pub type Sources = HashMap<Span, Vec<String>>;

impl Styled {
    /// The rules of a run over what came after `base`, merged with the base's,
    /// with the base's rewrites put back into the maps the run left them out
    /// of, and the two runs' sources together.
    ///
    /// A class names itself, so a rule both runs found is one rule, kept
    /// where it was found first.
    pub fn after(
        self,
        base: &Styled,
        bodies: &mut BodyMap,
        consts: &mut ConstMap,
    ) -> (Vec<StyleRule>, Sources) {
        for (id, body) in &base.bodies {
            bodies.insert(id, std::sync::Arc::clone(body));
        }
        for (id, init) in &base.consts {
            consts.insert(id, init.clone());
        }
        let mut seen: HashSet<String> = HashSet::default();
        let rules = base
            .const_rules
            .iter()
            .chain(&self.const_rules)
            .chain(&base.body_rules)
            .chain(&self.body_rules)
            .filter(|r| seen.insert(r.class.clone()))
            .cloned()
            .collect();
        let mut sources = base.sources.clone();
        sources.extend(self.sources);
        (rules, sources)
    }
}

/// Extracts every static style that reaches a node.
///
/// Rewrites `bodies` and `consts` in place, and answers the rules the module's
/// styles produced, in walk order, constants' first. A build merges the answers of every module
/// it links; since a class names itself, merging is a dedupe and never a
/// renumbering.
///
/// A compilation none of whose own modules imports from `ui/` returns
/// immediately, which is every program that is not a user interface, test
/// builds included — so this costs nothing at all for the rest of the corpus.
///
/// `also` is run at every struct literal and update of every declaration
/// `walked` names, before anything is rewritten, by the walk that draws the
/// graph: a pass that only reports then needn't walk every body again. A run
/// that returns before drawing walks them for it.
pub fn run(
    loaded: &Loaded,
    tables: &Tables,
    scopes: &Scopes,
    (bodies, consts): (&mut BodyMap, &mut ConstMap),
    diags: &mut Diagnostics,
    walked: &Walked,
    (memory, also, written): (Memory<'_>, Option<Also<'_>>, Option<&mut Written>),
) -> (Styled, Option<TyConId>) {
    // `ui/style` declares all three, so a program has all or none.
    let (Some(style_con), Some(classes_con), Some(extracted)) = (
        own_type(loaded, scopes, "ui/style", "Style"),
        own_type(loaded, scopes, "ui/style", "Classes"),
        own_fn(loaded, scopes, "ui/style", "extracted"),
    ) else {
        also_alone(also, walked, tables, (bodies, consts));
        return (Styled::default(), None);
    };
    // Only a module of the program's own that imports from `ui/` can build a
    // node, and only such a program loads `classify`. A test build without
    // one still loads `ui/style` through the test platform, but no style can
    // reach a node there.
    // So does one program among the several a compilation holds.
    let Some([classify, classify_style, classify_option]) = classifiers(loaded, scopes)
        .filter(|[classify, ..]| walked.holds(tables.fn_info(*classify).module))
    else {
        also_alone(also, walked, tables, (bodies, consts));
        return (Styled::default(), Some(style_con));
    };

    // The interpreter reads bodies and constants as they were *before* this
    // pass rewrote any of them: folding a call into an already-extracted style
    // would produce a value the flattener cannot read back. So the maps stay
    // untouched while the walk reads them, each rewrite is made on a copy of
    // the one declaration it changes, and the copies go back in at the end.
    // Copying the maps instead held a second `Arc` to every body, which made
    // the rewrite deep-copy what it changed anyway, and deep-copied every
    // constant whether it changed or not.
    let (drawn, scanned, walks) = match memory {
        Memory::Off => (Side::Off, Side::Off, Side::Off),
        Memory::Record(r) => (
            Side::Record(&mut r.drawn),
            Side::Record(&mut r.scanned),
            Side::Record(&mut r.walks),
        ),
        Memory::Replay(r) => (
            Side::Replay(&r.drawn),
            Side::Replay(&r.scanned),
            Side::Replay(&r.walks),
        ),
        Memory::Relay(r, to) => (
            Side::Relay(&r.drawn, &mut to.drawn),
            Side::Relay(&r.scanned, &mut to.scanned),
            Side::Relay(&r.walks, &mut to.walks),
        ),
    };
    let flow = Flow::of(
        tables,
        (style_con, own_type(loaded, scopes, "ui/style", "Color")),
        loaded.find("ui/node"),
        walked,
        bodies,
        consts,
        (drawn, also),
    );
    let mut ex = Extractor {
        style_con,
        classes_con,
        classify,
        classify_style,
        classify_option,
        extracted,
        tables,
        original_bodies: bodies,
        original_consts: consts,
        rules: Vec::new(),
        recorded: HashSet::default(),
        diags,
        flow,
        owner: Owner::Fn(extracted),
        mode: Mode::Rewrite,
        wraps: false,
        directs: HashMap::default(),
        sources: HashMap::default(),
        tainted: HashSet::default(),
        wrapped: Vec::new(),
        leafy: HashSet::default(),
        scanned,
        walks,
        did: None,
        first_leaf: 0,
    };

    // In id order, which is the order the maps walk in, so the sheet's rule
    // order — and any diagnostic this reports — is the same on every run.
    //
    // A scoped analysis names the files it was asked about, and walks only
    // what they wrote. The rest of the closure is here to be *folded into*
    // those — which is what `original_bodies` above is — rather than to be
    // rewritten and reported on by a run that is not about it.
    //
    // Only what mentions a style is rewritten. Walking anything else changes
    // nothing, and leaving it alone keeps it shared rather than copied.
    let mut new_consts: Vec<(ConstId, typed::Expr)> = Vec::new();
    for (id, init) in walked.constants(tables, consts) {
        if ex.scan(Owner::Const(id), init) {
            new_consts.push((id, init.clone()));
        }
    }
    let mut new_bodies: Vec<(FnId, std::sync::Arc<typed::Body>)> = Vec::new();
    for (id, body) in walked.functions(tables, bodies) {
        if ex.scan(Owner::Fn(id), &body.expr) {
            new_bodies.push((id, std::sync::Arc::clone(body)));
        }
    }
    ex.walk(&mut new_consts, &mut new_bodies, true);
    ex.recorded.clear();
    let (const_rules, body_rules) = ex.walk(&mut new_consts, &mut new_bodies, false);
    // What each leaf reads goes in the graph after a node's reads were
    // found: only `fill` follows it from there.
    let mut edges = std::mem::replace(&mut ex.flow.edges, Edges::new(None));
    let leaves: Vec<u32> = (ex.wrapped.iter()).map(|leaf| edges.id(*leaf)).collect();
    edges.index();
    ex.fill(&mut new_consts, &mut new_bodies, &leaves, &mut edges);
    let styled = Styled {
        const_rules,
        body_rules,
        sources: ex.sources,
        ..Styled::default()
    };
    if let Some(written) = written {
        let was = |id: &ConstId| (*id, consts.get(id).cloned());
        written
            .consts
            .extend(new_consts.iter().map(|(id, _)| was(id)));
        let was = |id: &FnId| (*id, bodies.get(id).cloned());
        written
            .bodies
            .extend(new_bodies.iter().map(|(id, _)| was(id)));
    }
    for (id, init) in new_consts {
        consts.insert(id, init);
    }
    for (id, body) in new_bodies {
        bodies.insert(id, body);
    }
    (styled, Some(style_con))
}

/// The declarations [`run`] rewrote, as they were written.
#[derive(Default)]
pub struct Written {
    pub bodies: HashMap<FnId, Option<std::sync::Arc<typed::Body>>>,
    pub consts: HashMap<ConstId, Option<typed::Expr>>,
}

/// What [`run`] also does at each struct literal and update it walks first,
/// which is where a node is written, and passes over any other expression.
/// The bodies and constants it is handed are the ones the expression reads,
/// as nothing has rewritten them.
pub type Also<'a> = &'a dyn Fn(&typed::Expr, &BodyMap, &ConstMap);

/// Runs `also` over every expression of every declaration `walked` names,
/// for a [`run`] that draws no graph.
fn also_alone(
    also: Option<Also<'_>>,
    walked: &Walked,
    tables: &Tables,
    (bodies, consts): (&BodyMap, &ConstMap),
) {
    let Some(also) = also else { return };
    let each = |e: &typed::Expr| typed::walk(e, &mut |e| also(e, bodies, consts));
    for (_, init) in walked.constants(tables, consts) {
        each(init);
    }
    for (_, body) in walked.functions(tables, bodies) {
        each(&body.expr);
    }
}

/// How many times this process drew [`Flow`]'s graph of what reads what, over
/// every declaration a compilation reads, rather than over the few a round
/// draws again. `BURI_PROFILE` prints it, because
/// unlike instructions it is the same on every run.
static GRAPHS_DRAWN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`GRAPHS_DRAWN`].
pub fn graphs_drawn() -> u64 {
    GRAPHS_DRAWN.load(std::sync::atomic::Ordering::Relaxed)
}

/// How many declarations this process's runs walked rather than took from
/// [`Remembered`]. `BURI_PROFILE` prints it.
static WALKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`WALKED`].
pub fn declarations_walked() -> u64 {
    WALKED.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a run over a compilation several programs share found about each
/// declaration, so that a run over one of those programs does again only
/// what answers differently there.
///
/// A declaration's part of the graph, and each walk of it, read the
/// program only through a few questions: which functions the run reads,
/// which parameters escape, what a node reads and which declarations a
/// style extracted where it stands touches. Everything else they read —
/// the bodies, the tables, what a style folds to — is the same in every
/// program. So each is kept with the questions it asked and their answers,
/// and taken again wherever every answer is the same.
#[derive(Default)]
pub struct Remembered {
    drawn: Drawings,
    scanned: HashMap<Owner, Scanned>,
    walks: HashMap<(Owner, bool), Walk>,
}

impl Remembered {
    /// Takes what `found` kept as well, its parts' reads numbered here.
    #[expect(
        clippy::indexing_slicing,
        reason = "a read's number from `first` on is one `found`'s numbering gave"
    )]
    pub fn absorb(&mut self, found: Remembered) {
        self.scanned.extend(found.scanned);
        self.walks.extend(found.walks);
        // The first run's numbers go on from none, so they are kept as they are.
        if self.drawn.numbers.ids.is_empty() {
            self.drawn = found.drawn;
            return;
        }
        let Drawings { parts, numbers } = found.drawn;
        let into = &mut self.drawn.numbers;
        // `Edges` numbers a node first.
        into.id(Demand::Node);
        let mut renumber = |n: u32| {
            let (stopped, pending) = (n & STOPPED, n & PENDING != 0);
            let n = n & !(STOPPED | PENDING);
            match pending {
                false => match n.checked_sub(numbers.first) {
                    Some(i) => into.id(numbers.demands[i as usize]) | stopped,
                    None => n | stopped,
                },
                true => match n.checked_sub(numbers.pending_first) {
                    Some(i) => {
                        let at = into.pending.len() as u32;
                        into.pending.push(numbers.pending[i as usize]);
                        at | PENDING | stopped
                    }
                    None => n | PENDING | stopped,
                },
            }
        };
        for (owner, mut drawn) in parts {
            for read in drawn.iter_mut().flat_map(|d| &mut d.part.reads) {
                crate::profile::work(crate::profile::Work::StyleReadsRenumbered, 1);
                *read = (renumber(read.0), renumber(read.1));
            }
            self.drawn.parts.entry(owner).or_default().extend(drawn);
        }
    }
}

/// Whether a run keeps what it finds, takes what another kept, both, or
/// neither. A relayed run keeps what it couldn't take apart, for the
/// next run to [absorb](Remembered::absorb).
pub enum Memory<'m> {
    Off,
    Record(&'m mut Remembered),
    Replay(&'m Remembered),
    Relay(&'m Remembered, &'m mut Remembered),
}

/// One part of [`Memory`].
enum Side<'m, T> {
    Off,
    Record(&'m mut T),
    Replay(&'m T),
    Relay(&'m T, &'m mut T),
}

impl<'m, T> Side<'m, T> {
    /// What this run can take, including what it kept itself.
    fn kept(&self) -> Option<&T> {
        match self {
            Side::Off => None,
            Side::Record(m) => Some(&**m),
            Side::Replay(m) | Side::Relay(m, _) => Some(*m),
        }
    }

    /// What another run kept, for as long as this run lasts.
    fn taken(&self) -> Option<&'m T> {
        match self {
            Side::Replay(m) | Side::Relay(m, _) => Some(*m),
            Side::Off | Side::Record(_) => None,
        }
    }

    /// Where this run keeps what it finds.
    fn keeps(&mut self) -> Option<&mut T> {
        match self {
            Side::Record(m) | Side::Relay(_, m) => Some(&mut **m),
            Side::Off | Side::Replay(_) => None,
        }
    }
}

/// A question the graph or a walk asked of the program.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Query {
    /// Whether the run reads the function's body.
    Read(FnId),
    /// Whether a parameter is [`Flow::escaping`].
    Escapes(FnId, LocalId),
    Demanded(Demand),
    Reached(Demand),
    Touched(Owner),
}

/// Each question asked once, with its answer.
type Asked = Vec<(Query, bool)>;

/// One declaration's part of the graph, as drawn where it asked `asked`, its
/// reads numbered as [`Drawings::numbers`] numbers them.
struct Drawn {
    asked: Asked,
    part: Part<Read>,
    /// Where its reads went in the list of the run that drew it, whose walks
    /// number them there.
    at: usize,
}

/// The parts of the graph [`Remembered`] keeps, and the one numbering of
/// demands their reads share: a run that takes a part copies its reads as
/// they are, numbering only what it draws itself.
#[derive(Default)]
struct Drawings {
    parts: HashMap<Owner, Vec<Drawn>>,
    numbers: Numbers,
}

/// Demands numbered in the order first seen, from `first` on, and what the
/// reads no walk has followed read, from `pending_first` on.
#[derive(Default, Clone)]
struct Numbers {
    ids: HashMap<Demand, u32>,
    demands: Vec<Demand>,
    /// The number of the first demand in `demands`: where the numbering a
    /// relayed run took from ended, as its own numbers go on from there.
    first: u32,
    pending: Vec<Demand>,
    pending_first: u32,
}

impl Numbers {
    /// `d`'s number, given it now if it has none.
    fn id(&mut self, d: Demand) -> u32 {
        *self.ids.entry(d).or_insert_with(|| {
            let id = self.first.saturating_add(self.demands.len() as u32);
            self.demands.push(d);
            id
        })
    }

    /// The number after the last.
    fn end(&self) -> usize {
        (self.first as usize).saturating_add(self.demands.len())
    }

    /// The number of the next pending read.
    fn end_pending(&self) -> u32 {
        self.pending_first.saturating_add(self.pending.len() as u32)
    }
}

/// What [`Extractor::alphas`] reported in one declaration, and whether it
/// mentions a style.
struct Scanned {
    diags: Vec<Diagnostic>,
    mentions: bool,
}

/// One walk of one declaration.
struct Walk {
    asked: Asked,
    did: Did,
}

/// What a walk of one declaration changed, each leaf numbered from the
/// first that walk wrapped.
#[derive(Default)]
struct Did {
    diags: Vec<Diagnostic>,
    /// Each rule it put in the sheet or found already there, once.
    rules: Vec<StyleRule>,
    tainted: Vec<Demand>,
    directs: Vec<(Demand, Vec<(String, String)>)>,
    sources: Vec<(Span, Vec<String>)>,
    extra: Vec<(Demand, Demand, bool)>,
    wrapped: Vec<Demand>,
    /// What the rewriting walk made of it, before [`Extractor::fill`].
    rewritten: Option<Rewritten>,
}

enum Rewritten {
    Const(typed::Expr),
    Body(std::sync::Arc<typed::Body>),
}

/// `d`, with a leaf numbered `from` on renumbered `to`.
fn renumbered(d: Demand, from: usize, to: usize) -> Demand {
    match d {
        Demand::Leaf(n) => {
            Demand::Leaf((n as usize).saturating_sub(from).saturating_add(to) as u32)
        }
        d => d,
    }
}

/// `asked` with each question once, in the order first asked.
fn once(asked: Asked) -> Asked {
    let mut seen: HashSet<Query> = HashSet::default();
    asked.into_iter().filter(|(q, _)| seen.insert(*q)).collect()
}

/// `ui/style/classify`'s `classify`, `classifyStyle` and `classifyOption`:
/// what a style a node is given goes through where the compiler can't say
/// which value it is. Not there in a program none of whose own modules
/// imports from `ui/`.
pub fn classifiers(loaded: &Loaded, scopes: &Scopes) -> Option<[FnId; 3]> {
    let module = "ui/style/classify";
    Some([
        own_fn(loaded, scopes, module, "classify")?,
        own_fn(loaded, scopes, module, "classifyStyle")?,
        own_fn(loaded, scopes, module, "classifyOption")?,
    ])
}

struct Extractor<'a> {
    style_con: TyConId,
    /// `ui/style`'s `Classes`, the private-field wrapper an `Extracted`
    /// payload is: only this pass and `ui/style` can build one.
    classes_con: TyConId,
    /// `ui/style/classify`'s `classify`, for a list of styles,
    /// `classifyStyle`, for one, and `classifyOption`, for a list a node may
    /// be given or not.
    classify: FnId,
    classify_style: FnId,
    classify_option: FnId,
    /// `ui/style`'s `extracted`, which `classify` is handed to build the
    /// `Classes` it can't.
    extracted: FnId,
    tables: &'a Tables,
    original_bodies: &'a BodyMap,
    original_consts: &'a ConstMap,
    rules: Vec<StyleRule>,
    recorded: HashSet<String>,
    diags: &'a mut Diagnostics,
    flow: Flow<'a>,
    /// The declaration whose locals the walk is in.
    owner: Owner,
    mode: Mode,
    /// Whether a style a node is given here that is not a literal goes
    /// through `classify`: not while checking, and not inside `ui/node`, whose
    /// callers are where its styles are written.
    wraps: bool,
    /// The `(name, class)` pairs of each style that folded where it was read
    /// as a demand rather than given to a node, by that demand.
    directs: HashMap<Demand, Vec<(String, String)>>,
    sources: Sources,
    /// The demands a value the compiler did not see can reach: one built from
    /// a value known only at run time, or answered by a function this run
    /// does not read.
    tainted: HashSet<Demand>,
    /// Each leaf, in the order its `classify` was written.
    wrapped: Vec<Demand>,
    /// The declarations holding one.
    leafy: HashSet<Owner>,
    scanned: Side<'a, HashMap<Owner, Scanned>>,
    walks: Side<'a, HashMap<(Owner, bool), Walk>>,
    /// What the walk under way changed, while it is kept.
    did: Option<Did>,
    /// The first leaf the walk under way wrapped.
    first_leaf: usize,
}

/// What a walk does with the styles it reaches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Extracts what a node is given, and refuses what can't be.
    Rewrite,
    /// Refuses what [`Flow::reached`] says a node reads, and rewrites nothing.
    Checking,
    /// Extracts a declaration `Checking` walked, so refuses nothing.
    Quiet,
}

/// Where the value of an expression a walk visits goes.
#[derive(Clone, Copy)]
struct Sink {
    /// The demand it answers: [`Demand::Node`] where a node is given it.
    to: Demand,
    /// Whether a node is given it right where it is written, rather than
    /// through a local, a parameter, a result or a constant.
    site: bool,
}

impl<'a> Extractor<'a> {
    fn folder(&self) -> Folder<'a> {
        Folder::new(self.tables, self.original_bodies, self.original_consts)
    }

    fn is_style(&self, ty: &Ty) -> bool {
        self.flow.is_style(ty)
    }

    fn is_style_list(&self, ty: &Ty) -> bool {
        self.flow.is_style_list(ty)
    }

    /// Refuses a style that has to be static and is not.
    ///
    /// One code, because it is one rule — `On` and `At` are compile-time only —
    /// and the message says which of the two ways a style failed to be static,
    /// because the fix differs: a closure has to move, a value has to be
    /// written out.
    fn refuse(&mut self, span: Span, message: &str) {
        if self.mode == Mode::Quiet {
            return;
        }
        let diag = Diagnostic::templated("style-not-static", span).with_bind("problem", message);
        if let Some(did) = &mut self.did {
            did.diags.push(diag.clone());
        }
        self.diags.items.push(diag);
    }

    /// Whether `e`, `owner`'s value, mentions a style, once
    /// [`Extractor::alphas`] has reported in it — in the same walk.
    fn scan(&mut self, owner: Owner, e: &typed::Expr) -> bool {
        let kept = self.scanned.taken().and_then(|kept| kept.get(&owner));
        if let Some(kept) = kept {
            self.diags.items.extend(kept.diags.iter().cloned());
            return kept.mentions;
        }
        let from = self.diags.items.len();
        // The graph walked every expression of it already, and where none
        // is a colour there is nothing to report, so what it saw says
        // whether it mentions a style.
        let seen = self.flow.seen_in.borrow().get(&owner).copied();
        let mentions = match seen {
            Some(seen) if !seen.colour => seen.style,
            _ => self.alphas(e, true),
        };
        if let Some(kept) = self.scanned.keeps() {
            let diags = (self.diags.items.get(from..))
                .map(<[Diagnostic]>::to_vec)
                .unwrap_or_default();
            kept.insert(owner, Scanned { diags, mentions });
        }
        mentions
    }

    /// Refuses every colour whose alpha is outside `0.0..=1.0`, where
    /// `report`, and answers whether anything under `e` is a style or a list
    /// of them: the only nodes [`Extractor::visit`] rewrites or reports on.
    ///
    /// Its own walk, before the extraction one, for two reasons. A colour has
    /// to be refused wherever it was written — inside a `Computed`'s closure
    /// as much as in a folded list — and the extraction walk reaches a folded
    /// style's colour only as part of the value it folded, which has no span
    /// of its own. And it fires **once**: nothing inside a colour that folded
    /// is reported, and a bare `Const` reference is left to the declaration
    /// that wrote it, so a module-level colour is reported where it is written rather than
    /// once more at every use.
    fn alphas(&mut self, e: &typed::Expr, mut report: bool) -> bool {
        let mut mentions = self.flow.holds_style(&e.ty);
        if report && self.flow.is_color(&e.ty) && !matches!(e.kind, ExprKind::Const(_)) {
            if let Some(value) = self.folder().eval(e, &Env::default()) {
                if let Some(a) = alpha_of(&value) {
                    if !(0.0..=1.0).contains(&a) {
                        self.diags.items.push(
                            Diagnostic::templated("alpha-out-of-range", e.span)
                                .with_bind("alpha", a.to_string()),
                        );
                    }
                }
                // Read for styles still, but reported once.
                report = false;
            }
        }
        typed::children(e, &mut |child| mentions |= self.alphas(child, report));
        mentions
    }

    /// One expression, given to `sink` when it goes where a node reads.
    ///
    /// What it does is decided by the expression's type, never by its shape:
    /// a style, a list of them and a list a node may be given or not each go
    /// through `classify` wherever a node is given a value the walk can't
    /// take apart, be it a parameter, a local, a field or a result.
    fn visit(&mut self, e: &mut typed::Expr, sink: Option<Sink>, cond: Cond) {
        if let Some(s) = sink {
            if self.is_style_list(&e.ty) {
                self.style_list(e, s, cond);
                return;
            }
            if self.is_style(&e.ty) {
                self.style(e, s, cond);
                return;
            }
            if self.flow.is_style_option(&e.ty) {
                self.style_option(e, s, cond);
                return;
            }
        }
        self.descend(e, sink, cond);
    }

    /// The children of `e`, each going where [`Flow::positions`] says.
    ///
    /// A condition may not escape into an expression that is not a style:
    /// `On(.Hover, [f(x)])` where `f` answers a `Style` is handled by `style`,
    /// and everything else under a condition has already been refused there.
    fn descend(&mut self, e: &mut typed::Expr, sink: Option<Sink>, cond: Cond) {
        if let Some(s) = sink {
            self.opaque(e, s);
        }
        let carries = carries(e);
        let all = self.mode == Mode::Checking;
        // Where each child goes is read before any is rewritten.
        let mut positions = self.flow.positions(e);
        let mut sinks = Vec::new();
        typed::children(e, &mut |_| {
            let pos = positions.next(&self.flow);
            sinks.push(self.flow.sink(self.owner, &pos, sink, carries, all));
        });
        let mut sinks = sinks.into_iter();
        typed::children_mut(e, &mut |child| {
            self.visit(child, sinks.next().flatten(), cond);
        });
    }

    /// Marks `s` as reachable by a value this run doesn't see, where `e` is a
    /// call whose answer it can't follow.
    fn opaque(&mut self, e: &typed::Expr, s: Sink) {
        let unseen = match &e.kind {
            ExprKind::Intrinsic { .. } => true,
            ExprKind::CallFn { func, .. } => self.flow.read(func.id).is_none(),
            _ => false,
        };
        if unseen {
            self.taint(s.to);
        }
    }

    fn taint(&mut self, d: Demand) {
        if let Some(did) = &mut self.did {
            did.tainted.push(renumbered(d, self.first_leaf, 0));
        }
        self.tainted.insert(d);
    }

    /// Walks every declaration that mentions a style, and answers the rules
    /// the constants put in the sheet and those the functions did.
    fn walk(
        &mut self,
        consts: &mut [(ConstId, typed::Expr)],
        bodies: &mut [(FnId, std::sync::Arc<typed::Body>)],
        checking: bool,
    ) -> (Vec<StyleRule>, Vec<StyleRule>) {
        for (id, init) in consts.iter_mut() {
            let owner = Owner::Const(*id);
            match self.replayed(owner, checking) {
                Some(Some(Rewritten::Const(kept))) => *init = kept.clone(),
                Some(_) => {}
                None => {
                    let module = self.tables.const_(*id).module;
                    self.keeping(owner, checking, |ex| {
                        ex.declaration(owner, Demand::Const(*id), module, init, checking);
                        (!checking && ex.did.is_some()).then(|| Rewritten::Const(init.clone()))
                    });
                }
            }
        }
        let const_rules = std::mem::take(&mut self.rules);
        for (id, body) in bodies.iter_mut() {
            let owner = Owner::Fn(*id);
            match self.replayed(owner, checking) {
                Some(Some(Rewritten::Body(kept))) => *body = std::sync::Arc::clone(kept),
                Some(_) => {}
                None => {
                    let module = self.tables.fn_info(*id).module;
                    self.keeping(owner, checking, |ex| {
                        let expr = &mut std::sync::Arc::make_mut(body).expr;
                        ex.declaration(owner, Demand::Ret(*id), module, expr, checking);
                        (!checking && ex.did.is_some())
                            .then(|| Rewritten::Body(std::sync::Arc::clone(body)))
                    });
                }
            }
        }
        (const_rules, std::mem::take(&mut self.rules))
    }

    /// What another run's walk of `owner` changed, made again here, where
    /// every question it asked answers the same: `None` where it doesn't,
    /// and otherwise what the rewriting walk made of `owner`.
    fn replayed(&mut self, owner: Owner, checking: bool) -> Option<Option<&'a Rewritten>> {
        let walk = self
            .walks
            .taken()
            .and_then(|walks| walks.get(&(owner, checking)));
        let did = &walk.filter(|walk| self.flow.answers(&walk.asked))?.did;
        let first = self.wrapped.len();
        let leaf = |d: Demand| renumbered(d, 0, first);
        self.diags.items.extend(did.diags.iter().cloned());
        for rule in &did.rules {
            if self.recorded.insert(rule.class.clone()) {
                self.rules.push(rule.clone());
            }
        }
        self.tainted.extend(did.tainted.iter().map(|d| leaf(*d)));
        for (d, pairs) in &did.directs {
            let to = self.directs.entry(leaf(*d)).or_default();
            to.extend(pairs.iter().cloned());
        }
        for (span, classes) in &did.sources {
            self.sources.insert(*span, classes.clone());
        }
        for (from, to, stopped) in &did.extra {
            self.flow.edges.add(leaf(*from), leaf(*to), *stopped);
        }
        self.wrapped.extend(did.wrapped.iter().map(|d| leaf(*d)));
        if !did.wrapped.is_empty() {
            self.leafy.insert(owner);
        }
        Some(did.rewritten.as_ref())
    }

    /// Runs `walk`, the walk of `owner`, keeping the questions it asks and
    /// what it changes where this run is recorded.
    fn keeping(
        &mut self,
        owner: Owner,
        checking: bool,
        walk: impl FnOnce(&mut Self) -> Option<Rewritten>,
    ) {
        let mut walks = std::mem::replace(&mut self.walks, Side::Off);
        let Some(kept) = walks.keeps() else {
            self.walks = walks;
            walk(self);
            return;
        };
        self.did = Some(Did::default());
        self.first_leaf = self.wrapped.len();
        self.flow.asking();
        let rewritten = walk(self);
        let asked = self.flow.asked();
        let mut did = self.did.take().unwrap_or_default();
        did.rewritten = rewritten;
        let mut ruled = HashSet::default();
        did.rules.retain(|rule| ruled.insert(rule.class.clone()));
        kept.insert((owner, checking), Walk { asked, did });
        self.walks = walks;
    }

    /// One declaration, whose value goes to `top`.
    ///
    /// A style extracted where a node is given it leaves what it read alone,
    /// but that still has to be a style the stylesheet can hold. So a
    /// declaration where that happens is walked twice: `checking` refuses what
    /// can't be, and then the extracting walk refuses nothing a second time.
    fn declaration(
        &mut self,
        owner: Owner,
        top: Demand,
        module: ModuleId,
        e: &mut typed::Expr,
        checking: bool,
    ) {
        let top = Pos::At(Some(top));
        let touched = self.flow.ask(Query::Touched(owner))
            || self.flow.reaches(owner, &top, false, true)
                != self.flow.reaches(owner, &top, false, false);
        self.mode = match (checking, touched) {
            (true, false) => return,
            (true, true) => Mode::Checking,
            (false, true) => Mode::Quiet,
            (false, false) => Mode::Rewrite,
        };
        WALKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.owner = owner;
        self.wraps = !checking && !self.flow.in_ui_node(module);
        let sink = self.flow.sink(owner, &top, None, false, checking);
        self.visit(e, sink, Cond::default());
    }

    /// A `[Style]` — the shape every widget takes and the shape both branches
    /// of a `When` have.
    fn style_list(&mut self, e: &mut typed::Expr, s: Sink, cond: Cond) {
        // Anything else here is a type error, already reported where it was written.
        if !self.is_style_list(&e.ty) {
            return;
        }
        if let Some(atoms) = self.fold_list(e, cond) {
            let span = e.span;
            // A list that extracted to nothing becomes nothing. `ui.row([], …)`
            // is the common case and it should cost the same as it did before
            // there was a stylesheet.
            if self.extracts_at(s) {
                let items = if atoms.is_empty() {
                    Vec::new()
                } else {
                    vec![self.extracted(&atoms, span)]
                };
                let elem = Ty::con(self.style_con, []);
                *e = typed::Expr::new(ExprKind::Array { elem, elems: items }, e.ty, span);
            }
            self.keep(e, s, atoms);
            return;
        }
        if let ExprKind::Array { elems: items, .. } = &mut e.kind {
            for item in items {
                self.style(item, s, cond);
            }
            return;
        }
        if !cond.is_plain() {
            self.refuse(
                e.span,
                "this list of styles is not statically known, and `On` and `At` \
                 exist only in the stylesheet",
            );
            return;
        }
        self.leaf_or_descend(e, s, cond, self.classify);
    }

    /// An `Option<[Style]>`, a list a node may be given or not. `.Some` of a
    /// list is taken apart, so the list is extracted or wrapped on its own;
    /// any other value goes through `classifyOption` whole.
    fn style_option(&mut self, e: &mut typed::Expr, s: Sink, cond: Cond) {
        if matches!(e.kind, ExprKind::EnumLit { .. }) {
            self.descend(e, Some(s), cond);
            return;
        }
        self.leaf_or_descend(e, s, cond, self.classify_option);
    }

    /// One `Style`.
    fn style(&mut self, e: &mut typed::Expr, s: Sink, cond: Cond) {
        if !self.is_style(&e.ty) {
            return;
        }
        if let Some(atoms) = self.fold_one(e, cond) {
            if self.extracts_at(s) {
                *e = self.extracted(&atoms, e.span);
            }
            self.keep(e, s, atoms);
            return;
        }
        // It did not fold whole. Take the composition apart and try the pieces:
        // `Group([.Padding(.Px(8)), .Computed(f)])` extracts its padding and
        // leaves the closure alone.
        let span = e.span;
        let property = match &mut e.kind {
            ExprKind::EnumLit { variant, args, .. } => {
                match self.composition(span, variant, args, s, cond) {
                    Composed::Done => return,
                    Composed::Property(variant) => Some(variant),
                    Composed::Closure => None,
                }
            }
            _ => None,
        };
        if !cond.is_plain() {
            self.refuse(
                e.span,
                "this style is not statically known, and `On` and `At` exist \
                 only in the stylesheet",
            );
            return;
        }
        match property {
            // A dynamic value under no condition does not fail: it is written
            // inline as a custom property that a stylesheet rule reads (#195).
            // This puts that rule in the sheet; the bare property is left
            // standing for the runtime, which writes the `--buri-…` value out
            // and takes the class.
            //
            // A property whose value is one of a few is the class the sheet
            // holds for that value instead, the way a value written in place
            // is. Its declarations alone can't be: `Layout(.Layers)` and every
            // `ListMarker` are rules about the children too, and a declaration
            // written inline outranks every `At` and `On` rule. So every value
            // it can have puts its rule in the sheet, and `classify` picks the
            // class when the program runs.
            Some(variant) => {
                self.variable_rule(variant);
                self.taint(s.to);
                let pairs = self.every_value(variant);
                if pairs.is_empty() || self.mode == Mode::Checking {
                    self.descend(e, Some(s), cond);
                } else if self.leaf_site(s) {
                    let leaf = Demand::Leaf(self.wrapped.len() as u32);
                    self.leaf_or_descend(e, s, cond, self.classify_style);
                    self.taint(leaf);
                    self.direct(leaf, pairs);
                } else {
                    self.direct(s.to, pairs);
                    self.descend(e, Some(s), cond);
                }
            }
            None => self.leaf_or_descend(e, s, cond, self.classify_style),
        }
    }

    /// Whether a style that folded where `s` says becomes classes right
    /// there: where a node is given it, and anywhere in `ui/node`. Anywhere
    /// else it stays the value it is, for a match or a comparison to read, and
    /// becomes classes where a node is given it.
    fn extracts_at(&self, s: Sink) -> bool {
        self.mode != Mode::Checking && (s.site || !self.wraps)
    }

    /// Notes what a style that folded and stays a value stands for: the
    /// classes [`survey`] counts where it's written, and the names `classify`
    /// looks them up by where it's read.
    fn keep(&mut self, e: &typed::Expr, s: Sink, atoms: Vec<Atom>) {
        if self.extracts_at(s) || self.mode == Mode::Checking {
            return;
        }
        let classes: Vec<String> = atoms.iter().map(|a| a.class.clone()).collect();
        // A constant is inlined where it's read, with the spans it was
        // written with, so that is where `survey` meets it.
        let init = match e.kind {
            ExprKind::Const(c) => self.original_consts.get(&c),
            _ => None,
        };
        let mut sources = Vec::new();
        if let Some(init) = init {
            sources.push((init.span, classes.clone()));
        }
        sources.push((e.span, classes));
        let pairs: Vec<(String, String)> = atoms.into_iter().map(|a| (a.name, a.class)).collect();
        if let Some(did) = &mut self.did {
            did.sources.extend(sources.iter().cloned());
        }
        self.sources.extend(sources);
        self.direct(s.to, pairs);
    }

    /// Notes that a value reaching `to` can be any of `pairs`, each a name
    /// `classify` looks a class up by and the class.
    fn direct(&mut self, to: Demand, pairs: Vec<(String, String)>) {
        if let Some(did) = &mut self.did {
            did.directs
                .push((renumbered(to, self.first_leaf, 0), pairs.clone()));
        }
        self.directs.entry(to).or_default().extend(pairs);
    }

    /// Puts the rule of every value a property of a few values can have in
    /// the sheet, and answers each one's name and class. Nothing for a
    /// property whose values are open-ended.
    fn every_value(&mut self, variant: usize) -> Vec<(String, String)> {
        every_value(variant)
            .into_iter()
            .map(|(atom, rule)| {
                self.put(rule);
                (atom.name, atom.class)
            })
            .collect()
    }

    /// A style a node is given whose value isn't known here: through
    /// `classify` where it can be, so each value it holds at run time becomes
    /// the classes the sheet has for it. A choice is descended rather than
    /// wrapped, so that each branch is extracted or wrapped on its own.
    fn leaf_or_descend(&mut self, e: &mut typed::Expr, s: Sink, cond: Cond, classify: FnId) {
        let choice = matches!(
            e.kind,
            ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Block { .. }
        );
        if !self.leaf_site(s) || choice {
            self.descend(e, Some(s), cond);
            return;
        }
        let to = Demand::Leaf(self.wrapped.len() as u32);
        let mut extra = Part::default();
        self.flow
            .edges(self.owner, e, Some(to), (false, None), &mut extra);
        let local = |d| renumbered(d, self.first_leaf, 0);
        for (from, read, stopped) in extra.reads {
            if let Some(did) = &mut self.did {
                did.extra.push((local(from), local(read), stopped));
            }
            self.flow.edges.add(from, read, stopped);
        }
        self.descend(e, Some(Sink { to, site: false }), cond);
        let span = e.span;
        let ty = e.ty;
        let value = std::mem::replace(e, typed::Expr::new(ExprKind::Error, ty, span));
        // `fill` writes the names it can be once every declaration is walked.
        *e = typed::Expr::new(
            ExprKind::CallFn {
                func: typed::Callee {
                    id: classify,
                    targs: Vec::new(),
                },
                args: vec![
                    value,
                    self.known(Vec::new(), span),
                    self.boolean(true, span),
                    self.make(span),
                ],
            },
            ty,
            span,
        );
        if let Some(did) = &mut self.did {
            did.wrapped.push(renumbered(to, self.first_leaf, 0));
        }
        self.wrapped.push(to);
        self.leafy.insert(self.owner);
    }

    /// Whether `f` is one of `ui/style/classify`'s, which [`Extractor::fill`]
    /// writes the names into.
    fn classifies(&self, f: FnId) -> bool {
        [self.classify, self.classify_style, self.classify_option].contains(&f)
    }

    /// Whether a style a node is given where `s` says, and that is not a
    /// literal, goes through `classify`.
    fn leaf_site(&self, s: Sink) -> bool {
        s.site && self.wraps
    }

    /// Writes into each `classify` the names a value reaching it can have,
    /// and whether the compiler saw every one of those values: `leaves` are
    /// the [wrapped](Extractor::wrapped) leaves' numbers in the graph.
    fn fill(
        &self,
        consts: &mut [(ConstId, typed::Expr)],
        bodies: &mut [(FnId, std::sync::Arc<typed::Body>)],
        leaves: &[u32],
        edges: &mut Edges<'_>,
    ) {
        let mut slots = Vec::new();
        for (_, init) in
            (consts.iter_mut()).filter(|(id, _)| self.leafy.contains(&Owner::Const(*id)))
        {
            self.slots_in(init, &mut slots);
        }
        for (_, body) in (bodies.iter_mut()).filter(|(id, _)| self.leafy.contains(&Owner::Fn(*id)))
        {
            self.slots_in(&mut std::sync::Arc::make_mut(body).expr, &mut slots);
        }
        let mut reads = Reads::default();
        for ((names, strictness), leaf) in slots.into_iter().zip(leaves) {
            let (known, strict) = self.names(*leaf, &mut reads, edges);
            let span = names.span;
            *names = self.known(known, span);
            *strictness = self.boolean(strict, span);
        }
        for (_, init) in
            (consts.iter_mut()).filter(|(id, _)| self.leafy.contains(&Owner::Const(*id)))
        {
            self.unwrap_unknown(init);
        }
        for (_, body) in (bodies.iter_mut()).filter(|(id, _)| self.leafy.contains(&Owner::Fn(*id)))
        {
            self.unwrap_unknown(&mut std::sync::Arc::make_mut(body).expr);
        }
    }

    /// The names and strictness of each `classify` under `e`, in the order
    /// [`Extractor::leaf_or_descend`] wrote them: each one's children first.
    /// Only a declaration that holds one is filled in, so `classify` is
    /// loaded whenever this runs.
    fn slots_in<'e>(
        &self,
        e: &'e mut typed::Expr,
        out: &mut Vec<(&'e mut typed::Expr, &'e mut typed::Expr)>,
    ) {
        let classify = match &e.kind {
            ExprKind::CallFn { func, .. } => self.classifies(func.id),
            _ => false,
        };
        let mut children: Vec<&'e mut typed::Expr> = Vec::new();
        typed::children_mut(e, &mut |child| children.push(child));
        // Both take the style, the names, strictness and `make`.
        match (classify, <[&mut typed::Expr; 4]>::try_from(children)) {
            (true, Ok([value, names, strictness, make])) => {
                self.slots_in(value, out);
                self.slots_in(make, out);
                out.push((names, strictness));
            }
            (_, Ok(children)) => children.into_iter().for_each(|c| self.slots_in(c, out)),
            (_, Err(children)) => children.into_iter().for_each(|c| self.slots_in(c, out)),
        }
    }

    /// Every `classify` under `e` that names nothing and isn't strict, as the
    /// value it was given: nothing the compiler saw can get there, so there
    /// is nothing to look up, and the value is the one the runtime writes
    /// inline.
    fn unwrap_unknown(&self, e: &mut typed::Expr) {
        typed::children_mut(e, &mut |child| self.unwrap_unknown(child));
        let (span, ty) = (e.span, e.ty);
        let value = match &mut e.kind {
            ExprKind::CallFn { func, args } => {
                match (self.classifies(func.id), args.as_mut_slice()) {
                    (
                        true,
                        [value, typed::Expr {
                            kind: ExprKind::Array { elems: known, .. },
                            ..
                        }, typed::Expr {
                            kind: ExprKind::Bool(false),
                            ..
                        }, _],
                    ) => known.is_empty().then(|| {
                        std::mem::replace(value, typed::Expr::new(ExprKind::Error, ty, span))
                    }),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(value) = value {
            *e = value;
        }
    }

    /// The names a leaf's values can have, each with its class, and whether
    /// those are all the values it can hold.
    fn names(
        &self,
        leaf: u32,
        reads: &mut Reads,
        edges: &mut Edges<'_>,
    ) -> (Vec<(String, String)>, bool) {
        let c = reads.of(self, edges, leaf);
        let (named, loose) = reads.summary(edges, c);
        let mut known: Vec<(String, String)> = named
            .filter_map(|d| self.directs.get(&d))
            .flatten()
            .cloned()
            .collect();
        known.sort();
        known.dedup();
        (known, !loose)
    }

    /// `[(name, class), …]`, as a typed expression.
    fn known(&self, pairs: Vec<(String, String)>, span: Span) -> typed::Expr {
        let text = self
            .tables
            .prim(crate::compiler::semantics::types::Prim::Str);
        let pair = Ty::tuple([text, text]);
        let items = pairs
            .into_iter()
            .map(|(name, class)| {
                typed::Expr::new(
                    ExprKind::Tuple(vec![
                        typed::Expr::new(ExprKind::Str(name.as_str().into()), text, span),
                        typed::Expr::new(ExprKind::Str(class.as_str().into()), text, span),
                    ]),
                    pair,
                    span,
                )
            })
            .collect();
        typed::Expr::new(
            ExprKind::Array {
                elem: pair,
                elems: items,
            },
            Ty::array(pair),
            span,
        )
    }

    fn boolean(&self, value: bool, span: Span) -> typed::Expr {
        let ty = self
            .tables
            .prim(crate::compiler::semantics::types::Prim::Bool);
        typed::Expr::new(ExprKind::Bool(value), ty, span)
    }

    /// `ui/style`'s `extracted`, as the `fn([(Int, Str)]) => Style` that
    /// `classify` builds its `Classes` with.
    fn make(&self, span: Span) -> typed::Expr {
        let info = self.tables.fn_info(self.extracted);
        let ty = Ty::func(info.params.iter().map(|p| p.ty), info.ret);
        typed::Expr::new(
            ExprKind::FnRef(typed::Callee {
                id: self.extracted,
                targs: Vec::new(),
            }),
            ty,
            span,
        )
    }

    /// Records the variable-backed rules a dynamic value at no condition can
    /// need (#195), once per class: [`variable_rules`].
    fn variable_rule(&mut self, variant: usize) {
        for rule in variable_rules(variant) {
            self.put(rule);
        }
    }

    /// Puts `rule` in the sheet unless it is there already, noting it for
    /// the walk under way.
    fn put(&mut self, rule: StyleRule) {
        if let Some(did) = &mut self.did {
            did.rules.push(rule.clone());
        }
        if !self.recorded.contains(&rule.class) {
            self.recorded.insert(rule.class.clone());
            self.rules.push(rule);
        }
    }

    /// Descends one composition variant, the `Style` literal at `span`.
    fn composition(
        &mut self,
        span: Span,
        variant: &mut VariantId,
        args: &mut Vec<typed::Expr>,
        s: Sink,
        cond: Cond,
    ) -> Composed {
        match variant.index() {
            STYLE_GROUP => {
                let Some(list) = args.first_mut() else {
                    return Composed::Done;
                };
                self.style_list(list, s, cond);
                Composed::Done
            }
            STYLE_ON | STYLE_AT => {
                // The condition is absorbed into whatever the list extracts to,
                // so where a node is given it the node itself is replaced by an
                // ordinary group. A `When` inside one survives: its two
                // branches carry the condition.
                let chosen = args
                    .first()
                    .and_then(|selector| self.folder().eval(selector, &Env::default()))
                    .and_then(|value| value.as_variant().map(|(index, _)| index))
                    .and_then(|index| u8::try_from(index).ok());
                let Some(chosen) = chosen else {
                    self.refuse(
                        span,
                        "which state or screen this applies to is not statically \
                         known",
                    );
                    return Composed::Done;
                };
                let inner = if variant.index() == STYLE_ON {
                    Cond {
                        state: Some(chosen),
                        screen: cond.screen,
                    }
                } else {
                    Cond {
                        state: cond.state,
                        screen: Some(chosen),
                    }
                };
                if let Some(list) = args.get_mut(1) {
                    self.style_list(list, s, inner);
                }
                if self.extracts_at(s) {
                    *variant = VariantId::declared(STYLE_GROUP);
                    args.remove(0);
                }
                Composed::Done
            }
            STYLE_WHEN => {
                let mut rest = args.iter_mut();
                // The `Prop<Bool>` is ordinary reactive data and may hold a
                // closure with styles of its own.
                if let Some(condition) = rest.next() {
                    self.visit(condition, None, Cond::default());
                }
                for branch in rest {
                    self.style_list(branch, s, cond);
                }
                Composed::Done
            }
            STYLE_COMPUTED => {
                if !cond.is_plain() {
                    self.refuse(
                        span,
                        "a `Computed` style may not appear under `On` or `At`: a \
                         closure cannot be scoped to a pseudo-class or to a media \
                         query",
                    );
                    return Composed::Done;
                }
                // A closure written here is extracted inside. One that comes
                // from elsewhere goes through `classify` whole, which wraps
                // it in one that extracts what it answers.
                let written =
                    matches!(args.first().map(|f| &f.kind), Some(ExprKind::Lambda { .. }));
                if !written && self.leaf_site(s) {
                    return Composed::Closure;
                }
                for arg in args {
                    self.visit(arg, Some(s), Cond::default());
                }
                Composed::Done
            }
            other => Composed::Property(other),
        }
    }

    /// `Style::Extracted(pairs)`, as a typed expression.
    fn extracted(&self, atoms: &[Atom], span: Span) -> typed::Expr {
        let int = self
            .tables
            .prim(crate::compiler::semantics::types::Prim::I64);
        let text = self
            .tables
            .prim(crate::compiler::semantics::types::Prim::Str);
        let pair = Ty::tuple([int, text]);
        let items: Vec<typed::Expr> = atoms
            .iter()
            .map(|a| {
                typed::Expr::new(
                    ExprKind::Tuple(vec![
                        typed::Expr::new(
                            ExprKind::Int(Magnitude::new(u128::from(a.slot)), false),
                            int,
                            span,
                        ),
                        typed::Expr::new(ExprKind::Str(a.class.as_str().into()), text, span),
                    ]),
                    pair,
                    span,
                )
            })
            .collect();
        let list = typed::Expr::new(
            ExprKind::Array {
                elem: pair,
                elems: items,
            },
            Ty::array(pair),
            span,
        );
        // The payload is a `Classes`, whose one field is private to
        // `ui/style`. Writing it here is what a program cannot do.
        let classes = typed::Expr::new(
            ExprKind::StructLit {
                con: self.classes_con,
                targs: Vec::new(),
                fields: vec![list],
            },
            Ty::con(self.classes_con, []),
            span,
        );
        typed::Expr::new(
            ExprKind::EnumLit {
                con: self.style_con,
                targs: Vec::new(),
                variant: VariantId::declared(STYLE_EXTRACTED),
                args: vec![classes],
            },
            Ty::con(self.style_con, []),
            span,
        )
    }

    fn fold_one(&mut self, e: &typed::Expr, cond: Cond) -> Option<Vec<Atom>> {
        let value = self.flow.fold(self.owner, e)?;
        let mut atoms = Vec::new();
        flatten(&value, cond, &mut atoms)?;
        Some(self.record(atoms))
    }

    fn fold_list(&mut self, e: &typed::Expr, cond: Cond) -> Option<Vec<Atom>> {
        let Value::Array(items) = self.flow.fold(self.owner, e)? else {
            return None;
        };
        let mut atoms = Vec::new();
        for item in &items {
            flatten(item, cond, &mut atoms)?;
        }
        Some(self.record(atoms))
    }

    /// Puts each atom's rule in the sheet, once per class.
    fn record(&mut self, atoms: Vec<(Atom, StyleRule)>) -> Vec<Atom> {
        let atoms = atoms
            .into_iter()
            .map(|(atom, rule)| {
                self.put(rule);
                atom
            })
            .collect();
        resolve_conflicts(atoms)
    }
}

/// What [`Extractor::composition`] made of a `Style` literal.
enum Composed {
    /// It handled it.
    Done,
    /// A property, which didn't fold.
    Property(usize),
    /// A `Computed` a node is given whose closure was written elsewhere.
    Closure,
}

/// Whether a child of `e` that goes wherever `e` goes is given to a node
/// right there when `e` is: a part of a value `e` builds, or a branch of the
/// choice `e` is.
fn carries(e: &typed::Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Array { .. }
            | ExprKind::Tuple(_)
            | ExprKind::EnumLit { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Block { .. }
    )
}

/// One folded `Style` value into the atoms it is.
fn flatten(v: &Value, cond: Cond, out: &mut Vec<(Atom, StyleRule)>) -> Option<()> {
    let (variant, args) = v.as_variant()?;
    match variant {
        STYLE_GROUP => {
            let Value::Array(items) = args.first()? else {
                return None;
            };
            for item in items {
                flatten(item, cond, out)?;
            }
            Some(())
        }
        STYLE_ON => {
            let (state, _) = args.first()?.as_variant()?;
            let Value::Array(items) = args.get(1)? else {
                return None;
            };
            let inner = Cond {
                state: Some(u8::try_from(state).ok()?),
                screen: cond.screen,
            };
            for item in items {
                flatten(item, inner, out)?;
            }
            Some(())
        }
        STYLE_AT => {
            let (screen, _) = args.first()?.as_variant()?;
            let Value::Array(items) = args.get(1)? else {
                return None;
            };
            let inner = Cond {
                state: cond.state,
                screen: Some(u8::try_from(screen).ok()?),
            };
            for item in items {
                flatten(item, inner, out)?;
            }
            Some(())
        }
        // A `When` is a runtime choice between two static lists, and an
        // already-extracted style has no value left to read. Both make the
        // enclosing fold give up so that the descent handles them.
        STYLE_WHEN | STYLE_COMPUTED | STYLE_EXTRACTED => None,
        // Every other variant is one property with one value.
        _ => property(variant, args, cond, out),
    }
}

/// One property value: the classes it needs, each in its own slot, and the
/// rules they put in the sheet.
fn property(
    variant: usize,
    args: &[Value],
    cond: Cond,
    out: &mut Vec<(Atom, StyleRule)>,
) -> Option<()> {
    // Out of the flow is one fact about the element rather than one per
    // edge, so a pin keeps its `position` in a class of its own. Four pins
    // then write four insets and one `position`, and `Position` — the
    // property that owns `position`, declared after `Pin` and so written
    // later in the sheet — overrides it wherever an element has both.
    if variant == STYLE_PIN {
        let flow = (
            "pin",
            "out".to_owned(),
            vec![("", "position:absolute".to_owned())],
        );
        out.push(atom(variant, PIN_FLOW, cond, flow, "out")?);
    }
    let sub = sub_key(variant, args);
    let (Some(declared), Some((_, name, _))) = (
        declaration(variant, args, digest),
        declaration(variant, args, preimage),
    ) else {
        return None;
    };
    out.push(atom(variant, sub, cond, declared, &name)?);
    Some(())
}

/// Every class a property of a few values can be at no condition, each with
/// its rule: the classes a value of it the compiler couldn't fold may need.
/// Empty for a property whose values are open-ended, and for `Animation`,
/// whose `anim-var` rule already reads any value.
///
/// A `Layout` is one of a few unless it's a `Grid`, whose tracks are
/// open-ended, so a grid it can't fold takes the `lay-var` rule instead.
fn every_value(variant: usize) -> Vec<(Atom, StyleRule)> {
    let enumerated = |count: usize| -> Vec<Value> {
        (0..count)
            .map(|index| Value::Variant {
                variant: VariantId::declared(index),
                args: Vec::new(),
            })
            .collect()
    };
    let values = match variant {
        6 => enumerated(7)
            .into_iter()
            .filter(|v| {
                v.as_variant()
                    .is_some_and(|(which, _)| which != LAYOUT_GRID)
            })
            .collect(),
        // `Align`, along the axis and across it, and a text's.
        7 | 8 | 9 | 48 => enumerated(7),
        // `Wrap`, `Italic`, `Clip`, `Passthrough` and `Removed`.
        10 | 45 | 57 | 58 | STYLE_REMOVED => vec![Value::Bool(false), Value::Bool(true)],
        11 | 50 | 54 | 36 | STYLE_FALLBACK | STYLE_FIT_ROOM | STYLE_SHIFT => enumerated(3),
        16 | 44 | 49 | 51 | 53 => enumerated(4),
        64 | 65 => enumerated(2),
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for value in values {
        let _ = property(
            variant,
            std::slice::from_ref(&value),
            Cond::default(),
            &mut out,
        );
    }
    out
}

/// One class: its name, its slot, and the rule it puts in the sheet. `name` is
/// what `ui/style` spells the value as, which differs from the class's key
/// only where that holds a digest.
fn atom(
    variant: usize,
    sub: u32,
    cond: Cond,
    (abbreviation, key, blocks): Declaration,
    name: &str,
) -> Option<(Atom, StyleRule)> {
    let class = format!("{}{}-{}", cond.prefix(), abbreviation, key);
    let rule = StyleRule {
        class: class.clone(),
        property: u16::try_from(variant).ok()?,
        state: cond.state,
        screen: cond.screen,
        blocks,
    };
    let name = format!("{}{}-{}", cond.prefix(), abbreviation, name);
    Some((
        Atom {
            slot: slot(variant, sub, cond)?,
            class,
            name,
        },
        rule,
    ))
}

/// One read of [`Edges`]: what reads, by number, and what it reads, the
/// latter with [`STOPPED`] set where it's under a style extracted where it
/// stands: by number, or with [`PENDING`] set, by its place in
/// [`Edges::pending`] until a walk follows the read.
type Read = (u32, u32);

/// Set in what a read reads where it's under a style extracted where it
/// stands.
const STOPPED: u32 = 1 << 31;

/// Set in what a read reads until it's numbered.
const PENDING: u32 = 1 << 30;

/// What reads in a read [`Edges::forget`] took out.
const GONE: u32 = u32::MAX;

/// What reads what, each read marked when it's under a style extracted where
/// it stands.
///
/// Each demand that reads is numbered the first time it is seen, and what it
/// reads the first time a walk follows the read: most of what a graph reads,
/// no node reaches. The reads are kept in one list, in the order drawn, so a
/// declaration's are side by side, and sorted by what reads only before a
/// walk follows them.
struct Edges<'m> {
    /// The numbering of the parts this run takes from [`Remembered`], which
    /// `own` goes on from.
    base: Option<&'m Numbers>,
    /// `base`'s demands and pending reads, empty where there is none.
    base_demands: &'m [Demand],
    base_pending: &'m [Demand],
    own: Numbers,
    /// Every read drawn, [`GONE`] where taken out again.
    list: Vec<Read>,
    /// The places in `list` of its first `indexed` reads, by what reads:
    /// each demand's are in `at` from `start` at its number to `start` at
    /// the next.
    start: Vec<u32>,
    at: Vec<u32>,
    indexed: usize,
    /// The demands, by number, that reads taken out of `at`'s places came
    /// from, each once a read.
    gone: Vec<u32>,
    /// The declarations holding such a style.
    stops: HashSet<Owner>,
    /// The functions a call names, each once.
    called: Vec<FnId>,
    /// Which functions are in `called`, by their index.
    calls: Vec<bool>,
    /// The functions read as values, which can then be called from anywhere,
    /// by their index.
    referenced: Vec<bool>,
    /// The locals a `let` or a pattern binds.
    bound: Vec<(Owner, LocalId)>,
    /// The declarations calling each function with a `Param::Passed`
    /// parameter: the only ones that read differently once it escapes.
    callers: HashMap<FnId, HashSet<Owner>>,
}

#[expect(
    clippy::indexing_slicing,
    reason = "every number is one `Edges::id` gave, every place one `list` holds, and `index` sizes `start` past the last"
)]
impl<'m> Edges<'m> {
    /// A graph whose numbers go on from `base`'s, a node's first.
    fn new(base: Option<&'m Numbers>) -> Self {
        let mut edges = Edges {
            base,
            base_demands: base.map_or(&[], |b| &b.demands),
            base_pending: base.map_or(&[], |b| &b.pending),
            own: Numbers {
                first: base.map_or(0, |b| b.end() as u32),
                pending_first: base.map_or(0, Numbers::end_pending),
                ..Numbers::default()
            },
            list: Vec::new(),
            start: Vec::new(),
            at: Vec::new(),
            indexed: 0,
            gone: Vec::new(),
            stops: HashSet::default(),
            called: Vec::new(),
            calls: Vec::new(),
            referenced: Vec::new(),
            bound: Vec::new(),
            callers: HashMap::default(),
        };
        edges.id(Demand::Node);
        edges
    }

    /// `d`'s number, given it now if it has none.
    fn id(&mut self, d: Demand) -> u32 {
        match self.base.and_then(|b| b.ids.get(&d)) {
            Some(n) => *n,
            None => self.own.id(d),
        }
    }

    /// `d`'s number, if it has one.
    fn get(&self, d: Demand) -> Option<u32> {
        let base = self.base.and_then(|b| b.ids.get(&d));
        base.or_else(|| self.own.ids.get(&d)).copied()
    }

    /// The demand numbered `n`.
    fn demand(&self, n: u32) -> Demand {
        match n.checked_sub(self.own.first) {
            Some(i) => self.own.demands[i as usize],
            None => self.base_demands[n as usize],
        }
    }

    /// What the pending read numbered `n` reads.
    fn pending(&self, n: u32) -> Demand {
        match n.checked_sub(self.own.pending_first) {
            Some(i) => self.own.pending[i as usize],
            None => self.base_pending[n as usize],
        }
    }

    /// How many demands are numbered.
    fn count(&self) -> usize {
        self.own.end()
    }

    fn add(&mut self, from: Demand, to: Demand, stopped: bool) {
        crate::profile::work(crate::profile::Work::StyleReadsNumbered, 1);
        let read = (
            self.id(from),
            self.id(to) | if stopped { STOPPED } else { 0 },
        );
        self.list.push(read);
    }

    /// Takes out what some declarations read, as `parts` has them: where in
    /// the list the parts they were last drawn with went.
    /// Sorts the list first, so no read taken out is in a tail `index`
    /// hasn't sorted.
    fn forget(&mut self, parts: impl Iterator<Item = (Owner, std::ops::Range<usize>)>) {
        self.index();
        for (owner, reads) in parts {
            for read in &mut self.list[reads] {
                self.gone.push(std::mem::replace(&mut read.0, GONE));
            }
            self.stops.remove(&owner);
        }
    }

    /// Adds `owner`'s part, after what this reads, numbering what each read
    /// reads only when a walk follows it.
    fn merge(
        &mut self,
        owner: Owner,
        part: &Part,
        parts: &mut HashMap<Owner, std::ops::Range<usize>>,
    ) {
        let first = self.list.len();
        self.list.reserve(part.reads.len());
        // A walk reads one position's children in a row, so a read most often
        // comes from where the one before it did.
        let mut last: Option<(Demand, u32)> = None;
        let mut pending = self.own.end_pending();
        for &(from, to, stopped) in &part.reads {
            let id = match last {
                Some((d, id)) if d == from => id,
                _ => self.id(from),
            };
            let read = pending | PENDING | if stopped { STOPPED } else { 0 };
            pending = pending.wrapping_add(1);
            self.own.pending.push(to);
            self.list.push((id, read));
            last = Some((from, id));
        }
        self.rest(owner, part, first, parts);
    }

    /// Adds `owner`'s part as [`Edges::merge`] does, and gives it back as
    /// it went in, to be kept.
    fn keep(
        &mut self,
        owner: Owner,
        part: Part,
        parts: &mut HashMap<Owner, std::ops::Range<usize>>,
    ) -> Part<Read> {
        let first = self.list.len();
        self.merge(owner, &part, parts);
        Part {
            reads: self.list[first..].to_vec(),
            stops: part.stops,
            called: part.called,
            referenced: part.referenced,
            bound: part.bound,
            calls_passing: part.calls_passing,
        }
    }

    /// Adds `owner`'s part as [`Remembered`] keeps it: numbered as this
    /// graph's base is.
    fn take(
        &mut self,
        owner: Owner,
        part: &Part<Read>,
        parts: &mut HashMap<Owner, std::ops::Range<usize>>,
    ) {
        let first = self.list.len();
        self.list.extend_from_slice(&part.reads);
        self.rest(owner, part, first, parts);
    }

    /// Adds what of `owner`'s part isn't its reads, which went in `list` from
    /// `first`. A part that calls a function with a `Param::Passed` parameter
    /// goes in `parts` too, as it may have to come out again.
    fn rest<R>(
        &mut self,
        owner: Owner,
        part: &Part<R>,
        first: usize,
        parts: &mut HashMap<Owner, std::ops::Range<usize>>,
    ) {
        if part.stops {
            self.stops.insert(owner);
        }
        mark(&mut self.calls, &part.called, |f| self.called.push(f));
        mark(&mut self.referenced, &part.referenced, |_| {});
        self.bound.extend(part.bound.iter().copied());
        for f in &part.calls_passing {
            self.callers.entry(*f).or_default().insert(owner);
        }
        if !part.calls_passing.is_empty() {
            parts.insert(owner, first..self.list.len());
        }
    }

    /// Sorts the list by what reads, unless it is already. Reads added
    /// since the last sort that all come from demands numbered since then,
    /// as a leaf's do, go after the sorted ones; after any other change,
    /// each demand's places go in again as they were, less those taken out,
    /// followed by the new ones.
    fn index(&mut self) {
        let tail = self.list[self.indexed..].iter();
        let lo = match self.start.len().checked_sub(1) {
            None => 0,
            Some(k) if !self.gone.is_empty() => return self.reindex(k),
            Some(_) if self.indexed == self.list.len() => return,
            Some(k) if tail.clone().all(|&(f, _)| f as usize >= k) => k,
            Some(k) => return self.reindex(k),
        };
        let reads = &self.list[self.indexed..];
        crate::profile::work(crate::profile::Work::StyleReadsSorted, reads.len());
        let mut next = vec![0u32; self.count().saturating_sub(lo).saturating_add(1)];
        for &(from, _) in reads {
            let n = &mut next[(from as usize).saturating_sub(lo)];
            *n = n.saturating_add(1);
        }
        let mut at = self.at.len() as u32;
        for s in &mut next {
            let count = *s;
            *s = at;
            at = at.saturating_add(count);
        }
        self.start.truncate(lo);
        self.start.extend_from_slice(&next);
        self.at.resize(at as usize, 0);
        for (place, &(from, _)) in (self.indexed..).zip(reads) {
            let i = &mut next[(from as usize).saturating_sub(lo)];
            self.at[*i as usize] = place as u32;
            *i = i.saturating_add(1);
        }
        self.indexed = self.list.len();
    }

    /// Indexes the list again when `start` holds the first `k` demands'
    /// places, keeping the order those were in: each demand's old places,
    /// less any taken out, then its new ones, as sorting it all would. The
    /// places of the demands neither change touches move as they are, a
    /// run at a time.
    fn reindex(&mut self, k: usize) {
        const TOOK: u32 = 1 << 31;
        let tail = &self.list[self.indexed..];
        let count = self.count();
        // Each demand's new reads, with `TOOK` set where one was taken out.
        let mut next = vec![0u32; count];
        let mut touched = Vec::new();
        for &(from, _) in tail {
            let n = &mut next[from as usize];
            if *n == 0 {
                touched.push(from);
            }
            *n = n.saturating_add(1);
        }
        for &from in &self.gone {
            next[from as usize] |= TOOK;
        }
        touched.extend_from_slice(&self.gone);
        touched.sort_unstable();
        touched.dedup();
        let mut sorted = tail.len();
        let old = std::mem::take(&mut self.at);
        let mut at = Vec::with_capacity(old.len().saturating_add(tail.len()));
        let start = &mut self.start;
        start.resize(count.saturating_add(1), start[k]);
        // Moves the places of the demands from `from` to `to` as they are,
        // and their starts with them.
        let run = |start: &mut [u32], at: &mut Vec<u32>, from: usize, to: usize| {
            let (lo, hi) = (start[from] as usize, start[to] as usize);
            let by = (at.len() as u32).wrapping_sub(start[from]);
            at.extend_from_slice(&old[lo..hi]);
            if by != 0 {
                for s in &mut start[from..to] {
                    *s = s.wrapping_add(by);
                }
            }
        };
        let mut moved = 0;
        for d in touched {
            let d = d as usize;
            run(start, &mut at, moved, d);
            let places = &old[start[d] as usize..start[d.saturating_add(1)] as usize];
            start[d] = at.len() as u32;
            let n = next[d];
            if n & TOOK != 0 {
                sorted = sorted.saturating_add(places.len());
                let list = &self.list;
                at.extend(places.iter().filter(|&&p| list[p as usize].0 != GONE));
            } else {
                at.extend_from_slice(places);
            }
            next[d] = at.len() as u32;
            at.resize(at.len().saturating_add((n & !TOOK) as usize), 0);
            moved = d.saturating_add(1);
        }
        run(start, &mut at, moved, count);
        start[count] = at.len() as u32;
        for (place, &(from, _)) in (self.indexed..).zip(tail) {
            let i = &mut next[from as usize];
            at[*i as usize] = place as u32;
            *i = i.saturating_add(1);
        }
        crate::profile::work(crate::profile::Work::StyleReadsSorted, sorted);
        self.at = at;
        self.gone.clear();
        self.indexed = self.list.len();
    }

    /// Where in `at` the places of `d`'s reads are. The list must be
    /// [indexed](Edges::index).
    fn reads(&self, d: u32) -> std::ops::Range<usize> {
        match (self.start.get(d as usize), self.start.get(d as usize + 1)) {
            (Some(&from), Some(&to)) => from as usize..to as usize,
            _ => 0..0,
        }
    }

    /// What the read at `i` in `at` reads, numbering it if it isn't yet.
    fn follow(&mut self, i: usize) -> u32 {
        self.number(self.at[i] as usize)
    }

    /// What the read at `place` in `list` reads, numbering it if it isn't
    /// yet.
    fn number(&mut self, place: usize) -> u32 {
        let to = self.list[place].1;
        if to & PENDING == 0 {
            return to;
        }
        crate::profile::work(crate::profile::Work::StyleReadsNumbered, 1);
        let stopped = to & STOPPED;
        let n = self.id(self.pending(to & !(PENDING | STOPPED))) | stopped;
        self.list[place].1 = n;
        n
    }

    /// What the read at `i` in `at` reads, numbered if a walk followed it.
    fn followed(&self, i: usize) -> u32 {
        self.list[self.at[i] as usize].1
    }

    /// Each demand a node reads, through the marked reads too when `all`,
    /// by its number.
    fn read_by_node(&mut self, all: bool) -> Vec<bool> {
        self.index();
        let mut found = vec![false; self.count()];
        let mut work: Vec<u32> = self.get(Demand::Node).into_iter().collect();
        while let Some(d) = work.pop() {
            found.resize(self.count(), false);
            if std::mem::replace(&mut found[d as usize], true) {
                continue;
            }
            for i in self.reads(d) {
                let to = self.follow(i);
                if all || to & STOPPED == 0 {
                    work.push(to & !STOPPED);
                }
            }
        }
        found.resize(self.count(), false);
        found
    }

    /// Whether `marks` marks `d`, by its number.
    fn marked(&self, marks: &[bool], d: Demand) -> bool {
        let id = self.get(d);
        id.and_then(|id| marks.get(id as usize)).is_some_and(|m| *m)
    }
}

/// Marks each of `fns` in `marks`, by its index, showing `new` each one it
/// marks first.
fn mark(marks: &mut Vec<bool>, fns: &[FnId], mut new: impl FnMut(FnId)) {
    for f in fns {
        let i = f.index();
        if marks.len() <= i {
            marks.resize(i.saturating_add(1), false);
        }
        if marks
            .get_mut(i)
            .is_some_and(|m| !std::mem::replace(m, true))
        {
            new(*f);
        }
    }
}

/// One declaration's part of [`Edges`], as [`Flow::edges`] walks it: kept in
/// the order it was found, since only the whole graph is ever looked up.
struct Part<R = (Demand, Demand, bool)> {
    reads: Vec<R>,
    /// Whether it holds a style extracted where a node is given it.
    stops: bool,
    called: Vec<FnId>,
    referenced: Vec<FnId>,
    bound: Vec<(Owner, LocalId)>,
    /// The functions it calls with a `Param::Passed` parameter.
    calls_passing: Vec<FnId>,
}

impl<R> Default for Part<R> {
    fn default() -> Self {
        Part {
            reads: Vec::new(),
            stops: false,
            called: Vec::new(),
            referenced: Vec::new(),
            bound: Vec::new(),
            calls_passing: Vec::new(),
        }
    }
}

impl Part {
    fn add(&mut self, from: Demand, to: Demand, stopped: bool) {
        self.reads.push((from, to, stopped));
    }

    fn clear(&mut self) {
        self.reads.clear();
        self.stops = false;
        self.called.clear();
        self.referenced.clear();
        self.bound.clear();
        self.calls_passing.clear();
    }
}

/// What each demand a leaf reads goes on to read, past the marked reads,
/// summed up: the demands there that hold a style's names, and whether any is
/// a value the compiler didn't see. A program's leaves mostly read the same
/// demands, often most of the program, so each demand is walked once for all
/// of them rather than once per leaf: Tarjan's walk, summing each strongly
/// connected component as it closes.
#[derive(Default)]
struct Reads {
    /// By number in [`Edges`]: the number here, [`UNSEEN`] until walked.
    ids: Vec<u32>,
    /// Each demand walked, by number in [`Edges`], numbered here in the
    /// order it was first reached.
    demands: Vec<u32>,
    /// By number: the earliest demand on `stack` it reaches.
    low: Vec<u32>,
    /// By number: its component, once that has closed.
    component: Vec<Option<u32>>,
    /// By number: what it and what it reads have found so far.
    found: Vec<Summary>,
    /// The demands whose component hasn't closed, in the order reached.
    stack: Vec<u32>,
    /// By component: what it reads, all of it.
    summaries: Vec<Summary>,
}

/// A demand [`Reads`] hasn't walked.
const UNSEEN: u32 = u32::MAX;

/// The demands holding names, by number in [`Reads`], sorted, each once,
/// and whether any demand read is one the compiler didn't see.
#[derive(Default)]
struct Summary {
    named: Vec<u32>,
    loose: bool,
}

impl Summary {
    fn add(&mut self, other: &Summary) {
        self.loose |= other.loose;
        if other.named.is_empty() || self.named == other.named {
            return;
        }
        self.named.extend_from_slice(&other.named);
        self.named.sort_unstable();
        self.named.dedup();
    }
}

#[expect(
    clippy::indexing_slicing,
    reason = "`visit` numbers a demand as it grows `low`, `component` and `found`, `of` sizes `ids` to the graph and numbers a component as it pushes its summary"
)]
impl Reads {
    /// The component of `from`, by number in [`Edges`], whose summary is
    /// what `from` reads, `from` included. No demand reads a leaf, so a leaf
    /// is new here.
    fn of(&mut self, ex: &Extractor<'_>, edges: &mut Edges<'_>, from: u32) -> u32 {
        self.ids.resize(edges.count(), UNSEEN);
        let depth = self.stack.len();
        let root = self.visit(ex, edges, from);
        let mut frames = vec![(root, depth, edges.reads(from))];
        while let Some((v, depth, around)) = frames.last_mut() {
            let (v, depth) = (*v, *depth);
            if let Some(i) = around.next() {
                let to = edges.follow(i);
                if to & STOPPED != 0 {
                    continue;
                }
                self.ids.resize(edges.count(), UNSEEN);
                match self.ids[to as usize] {
                    UNSEEN => {
                        let depth = self.stack.len();
                        let w = self.visit(ex, edges, to);
                        frames.push((w, depth, edges.reads(to)));
                    }
                    w => match self.component[w as usize] {
                        None => self.low[v as usize] = self.low[v as usize].min(w),
                        Some(c) => self.found[v as usize].add(&self.summaries[c as usize]),
                    },
                }
                continue;
            }
            frames.pop();
            if self.low[v as usize] == v {
                let c = self.summaries.len() as u32;
                let mut summary = Summary::default();
                for w in self.stack.drain(depth..) {
                    self.component[w as usize] = Some(c);
                    summary.add(&std::mem::take(&mut self.found[w as usize]));
                }
                self.summaries.push(summary);
            }
            if let Some(&(p, ..)) = frames.last() {
                match self.component[v as usize] {
                    Some(c) => self.found[p as usize].add(&self.summaries[c as usize]),
                    None => self.low[p as usize] = self.low[p as usize].min(self.low[v as usize]),
                }
            }
        }
        self.component[root as usize].unwrap_or_default()
    }

    /// Numbers `n` and puts it on the stack.
    fn visit(&mut self, ex: &Extractor<'_>, edges: &Edges<'_>, n: u32) -> u32 {
        crate::profile::work(crate::profile::Work::StyleDemandsSummed, 1);
        let d = edges.demand(n);
        let v = self.demands.len() as u32;
        self.ids[n as usize] = v;
        self.demands.push(n);
        self.low.push(v);
        self.component.push(None);
        self.stack.push(v);
        self.found.push(Summary {
            named: ex
                .directs
                .contains_key(&d)
                .then_some(v)
                .into_iter()
                .collect(),
            loose: ex.tainted.contains(&d) || ex.flow.open(d),
        });
        v
    }

    /// Component `c`'s demands holding names, and whether it reads a value
    /// the compiler didn't see.
    fn summary<'e>(
        &'e self,
        edges: &'e Edges<'_>,
        c: u32,
    ) -> (impl Iterator<Item = Demand> + 'e, bool) {
        let summary = &self.summaries[c as usize];
        let named = (summary.named.iter()).map(|v| edges.demand(self.demands[*v as usize]));
        (named, summary.loose)
    }
}

/// A local of a function, with its number in [`Edges`].
type Root = (u32, FnId, LocalId);

/// What [`Flow::escaping`] found in the rounds before.
#[derive(Default)]
struct Escapes {
    /// By number.
    found: Vec<bool>,
    /// Each function's roots, and the demands a walk from them found.
    fns: HashMap<FnId, (Vec<Root>, Vec<u32>)>,
    /// How many of [`Reach::roots`] the rounds before walked from.
    roots: usize,
    /// The functions redrawn since.
    redrawn: Vec<FnId>,
}

/// What a node reads in [`Edges`], through the marked reads too, as the
/// escape loop draws it, and each local of a function in `fns` read there
/// from outside that function: not by its result or another of its locals.
///
/// Each round only follows the reads drawn since the one before, from what
/// it had found. A redraw takes reads out as well, which this goes on
/// following: what it finds can only grow, so a parameter it finds escaping
/// stays found, as it did when each round read the whole graph again.
#[derive(Default)]
struct Reach {
    /// By number.
    found: Vec<bool>,
    roots: Vec<Root>,
    /// How much of [`Edges::list`] the rounds before followed.
    followed: usize,
}

#[expect(
    clippy::indexing_slicing,
    reason = "every number is one `Edges::id` gave, and `grow` sizes `found` to them"
)]
impl Reach {
    /// Follows the reads drawn since the last call.
    fn grow(&mut self, edges: &mut Edges<'_>, fns: &HashSet<FnId>) {
        edges.index();
        self.found.resize(edges.count(), false);
        let mut work = Vec::new();
        let mut followed = 0usize;
        // Before the first round finds a node, no read comes from what it
        // found.
        let drawn = match self.found[0] {
            true => self.followed,
            false => edges.list.len(),
        };
        let scanned = edges.list.len().saturating_sub(drawn);
        crate::profile::work(crate::profile::Work::StyleReadsScanned, scanned);
        for place in drawn..edges.list.len() {
            let from = edges.list[place].0;
            if self.found.get(from as usize) == Some(&true) {
                let to = edges.number(place) & !STOPPED;
                self.follow(edges, fns, from, to, &mut work);
                followed = followed.saturating_add(1);
            }
        }
        self.followed = edges.list.len();
        if !self.found[0] {
            // Numbered first.
            work.push(0);
        }
        while let Some(d) = work.pop() {
            if !std::mem::replace(&mut self.found[d as usize], true) {
                let reads = edges.reads(d);
                followed = followed.saturating_add(reads.len());
                for i in reads {
                    let to = edges.follow(i) & !STOPPED;
                    self.follow(edges, fns, d, to, &mut work);
                }
            }
        }
        crate::profile::work(crate::profile::Work::StyleReadsReached, followed);
    }

    /// The read of `to` by `d`.
    fn follow(
        &mut self,
        edges: &Edges<'_>,
        fns: &HashSet<FnId>,
        d: u32,
        to: u32,
        work: &mut Vec<u32>,
    ) {
        work.push(to);
        if self.found.len() <= to as usize {
            self.found.resize(edges.count(), false);
        }
        let Demand::Local(Owner::Fn(f), l) = edges.demand(to) else {
            return;
        };
        if !fns.contains(&f) {
            return;
        }
        let from = edges.demand(d);
        let inside =
            from == Demand::Ret(f) || matches!(from, Demand::Local(Owner::Fn(g), _) if g == f);
        if !inside {
            self.roots.push((to, f, l));
        }
    }
}

/// Whether `e` reads a local, a constant or a function: what a style
/// extracted where it stands would otherwise demand.
fn reads(e: &typed::Expr) -> bool {
    let mut found = matches!(
        e.kind,
        ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::CallFn { .. }
            | ExprKind::FnRef(_)
            | ExprKind::CallTrait { .. }
    );
    typed::children(e, &mut |child| found = found || reads(child));
    found
}

/// What [`Flow::edges`] saw in one declaration: whether any expression is a
/// style or a list of them, and whether any is a colour
/// [`Extractor::alphas`] reads.
#[derive(Clone, Copy, Default)]
struct Seen {
    style: bool,
    colour: bool,
}

/// What decides whether a position's value reaches a node.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Demand {
    /// A node is given it.
    Node,
    /// A local of one declaration, a parameter among them.
    Local(Owner, LocalId),
    /// A function's result.
    Ret(FnId),
    Const(ConstId),
    /// A trait method's result, whichever `impl` answers it.
    Method(TraitId, MethodId),
    /// A style a node is given whose value goes through `classify`.
    Leaf(u32),
}

/// The declaration a local belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Owner {
    Fn(FnId),
    Const(ConstId),
}

/// Where one child's value goes, next to its parent's.
#[derive(Clone, Copy)]
enum Pos<'e> {
    /// Wherever the parent's goes.
    Same,
    /// To this, or nowhere a node reads.
    At(Option<Demand>),
    /// Into the locals these bind: a `let`'s value, or a match's scrutinee.
    Bound(Binds<'e>),
}

/// The patterns a value is bound by, read where the tree holds them rather
/// than listed: the walk meets one at every `let` and `match`.
#[derive(Clone, Copy)]
enum Binds<'e> {
    Let(&'e typed::Pattern),
    Arms(&'e [typed::Arm]),
}

impl Binds<'_> {
    /// Each local bound, in [`typed::Pattern::binds`]' order, arm by arm.
    fn each(self, f: &mut impl FnMut(LocalId)) {
        match self {
            Binds::Let(pattern) => pattern.each_bind(f),
            Binds::Arms(arms) => arms.iter().for_each(|arm| arm.pattern.each_bind(f)),
        }
    }

    /// The first local bound, which stands for the value they were all
    /// bound from.
    fn first(self) -> Option<LocalId> {
        let mut first = None;
        self.each(&mut |l| {
            first.get_or_insert(l);
        });
        first
    }
}

/// Where each child of an expression sends its value, in
/// [`typed::children`]'s order: [`Flow::positions`]' answer, read one child
/// at a time by [`Positions::next`].
///
/// None holds a list: the walk asks once per expression of every body, so a
/// list each time was most of what it allocated.
enum Positions<'e> {
    /// Every child to the same place.
    Each(Pos<'e>),
    /// The first child to one place and every other to another: an `if`'s
    /// condition and branches, an index's base and index.
    First(Pos<'e>, Pos<'e>),
    /// A call's arguments, each to its parameter of the function where that
    /// one is followed, and nowhere a node reads past the last parameter.
    Params(FnId, std::slice::Iter<'e, (LocalId, Param)>),
    /// A block's statements, then its tail.
    Block(std::slice::Iter<'e, typed::Stmt>),
    /// A match's scrutinee, then each arm's guard and body. `body` is
    /// whether the arm under way has yet to give its body.
    Match {
        arms: &'e [typed::Arm],
        rest: std::slice::Iter<'e, typed::Arm>,
        started: bool,
        body: bool,
    },
}

impl<'e> Positions<'e> {
    /// Where the next child's value goes.
    fn next(&mut self, flow: &Flow) -> Pos<'e> {
        match self {
            Positions::Each(pos) => *pos,
            Positions::First(first, rest) => std::mem::replace(first, *rest),
            Positions::Params(f, params) => match params.next() {
                Some(&(l, kind)) if flow.follows(*f, l, kind) => {
                    Pos::At(Some(Demand::Local(Owner::Fn(*f), l)))
                }
                Some(_) => Pos::Same,
                None => Pos::At(None),
            },
            Positions::Block(stmts) => match stmts.next() {
                Some(typed::Stmt::Let { pattern, .. }) => Pos::Bound(Binds::Let(pattern)),
                Some(typed::Stmt::Expr(_)) => Pos::At(None),
                None => Pos::Same,
            },
            Positions::Match {
                arms,
                rest,
                started,
                body,
            } => {
                if !*started {
                    *started = true;
                    return Pos::Bound(Binds::Arms(arms));
                }
                if *body {
                    *body = false;
                    return Pos::Same;
                }
                match rest.next() {
                    Some(arm) if arm.guard.is_some() => {
                        *body = true;
                        Pos::At(None)
                    }
                    _ => Pos::Same,
                }
            }
        }
    }
}

/// What a parameter stands for at a call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Param {
    /// Every argument it is given: its type isn't generic.
    Fixed,
    /// Each call's own argument, until it is found to go further than its
    /// function's result: its type is generic and may hold a style.
    Passed,
    /// Each call's own argument: its type is generic and holds no style a
    /// node hasn't been given, or its function is in `ui/node`.
    Opaque,
}

/// The pattern a `let` binds and the value it binds it to.
type Let<'a> = (&'a typed::Pattern, &'a typed::Expr);

/// Which values reach a node, found before anything is rewritten.
///
/// It reads backwards from each node. A node's argument is demanded, and so is
/// whatever an expression in a demanded position reads: a local's value, a
/// called function's result, a parameter's argument at every call. A call
/// through a trait bound reads every `impl` of the method.
///
/// A style a node is given that folds where it's given is extracted right
/// there, so it demands nothing: a `let`, a field or a function it reads stays
/// an ordinary value for the rest of the program to match on.
struct Flow<'a> {
    tables: &'a Tables,
    /// `Style`, a list of them, and such a list a node may be given or not.
    /// `Style` takes no type arguments, so each is one interned type, and
    /// asking whether a type is one is a compare that reads nothing.
    style: Ty,
    style_list: Ty,
    style_option: Ty,
    /// `ui/style`'s `Color`, which takes no type arguments either.
    color: Option<Ty>,
    ui_node: Option<ModuleId>,
    bodies: &'a BodyMap,
    consts: &'a ConstMap,
    /// The parameters of each body this run reads.
    params: HashMap<FnId, Vec<(LocalId, Param)>>,
    /// The parameters of a generic type that go further than their
    /// function's result, as [`Flow::escaping`] finds them.
    escaping: HashSet<(FnId, LocalId)>,
    /// Each `let`-bound local of the declarations a fold has read: the pattern
    /// that binds it, and its value.
    lets: RefCell<HashMap<(Owner, LocalId), Let<'a>>>,
    /// The declarations whose `let`s are in `lets`.
    indexed: RefCell<HashSet<Owner>>,
    /// The value each local a fold has read folded to, if it did.
    statics: RefCell<HashMap<(Owner, LocalId), Option<Value>>>,
    /// What a node reads, past the styles extracted where a node is given
    /// them, by number in `edges`.
    demanded: Vec<bool>,
    /// What a node reads through those as well, by number in `edges`: every
    /// one of them still has to be a style the stylesheet can hold, so
    /// [`Mode::Checking`] walks these.
    reached: Vec<bool>,
    /// The declarations holding such a style, or a local only it reads.
    touched: HashSet<Owner>,
    /// What reads what.
    edges: Edges<'a>,
    /// What [`Flow::edges`] saw in each declaration it walked, so
    /// [`Extractor::scan`] need not walk it again, and in the one it walks
    /// now.
    seen_in: RefCell<HashMap<Owner, Seen>>,
    seen: Cell<Seen>,
    /// The locals every value of which this run sees bound: a `let`'s or a
    /// pattern's, and the parameters of a function called only by name.
    bound: HashSet<(Owner, LocalId)>,
    /// The functions with a parameter that is `Param::Passed`.
    passing: HashSet<FnId>,
    /// The questions [`Remembered`] keeps, as they are asked, while it is
    /// keeping them.
    asked: RefCell<Asked>,
    /// Whether `asked` is keeping them: read on every question, so it costs
    /// one load where nothing is kept, which is every run but the first.
    keeping: Cell<bool>,
}

impl<'a> Flow<'a> {
    fn of(
        tables: &'a Tables,
        (style_con, color_con): (TyConId, Option<TyConId>),
        ui_node: Option<ModuleId>,
        walked: &Walked,
        bodies: &'a BodyMap,
        consts: &'a ConstMap,
        (mut drawn, also): (Side<'a, Drawings>, Option<Also<'_>>),
    ) -> Flow<'a> {
        let style = Ty::con(style_con, []);
        let mut flow = Flow {
            tables,
            style,
            style_list: Ty::array(style),
            style_option: Ty::con(TyConId::OPTION, [Ty::array(style)]),
            color: color_con.map(|con| Ty::con(con, [])),
            ui_node,
            bodies,
            consts,
            params: HashMap::default(),
            escaping: HashSet::default(),
            lets: RefCell::default(),
            indexed: RefCell::default(),
            statics: RefCell::default(),
            demanded: Vec::new(),
            reached: Vec::new(),
            touched: HashSet::default(),
            edges: Edges::new(None),
            seen_in: RefCell::default(),
            seen: Cell::default(),
            bound: HashSet::default(),
            passing: HashSet::default(),
            asked: RefCell::default(),
            keeping: Cell::new(false),
        };
        for (id, body) in walked.unsettled(tables, bodies) {
            let info = tables.fn_info(id);
            let ui = flow.in_ui_node(info.module);
            let kinds = body.params.iter().zip(&info.params).map(|(l, p)| {
                let kind = if !p.ty.has_params() {
                    Param::Fixed
                } else if !ui && flow.may_hold_style(p.ty) {
                    flow.passing.insert(id);
                    Param::Passed
                } else {
                    Param::Opaque
                };
                (*l, kind)
            });
            let kinds = kinds.collect();
            flow.params.insert(id, kinds);
        }
        // A generic parameter found to go further than its function's result
        // is given each of its callers' arguments too, so the declarations
        // calling its function are drawn again following it: no other reads
        // anything differently. That can send one of theirs further, so this
        // runs until nothing more does.
        //
        // Only those callers read anything differently, so each keeps the
        // part it was last drawn with, which comes out of the graph as the
        // new one goes in.
        GRAPHS_DRAWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut edges = Edges::new(drawn.taken().map(|d| &d.numbers));
        let mut parts: HashMap<Owner, std::ops::Range<usize>> = HashMap::default();
        let mut reach = Reach::default();
        let mut escapes = Escapes::default();
        let mut redrawn = false;
        let into = (&mut edges, &mut parts);
        flow.graph(walked, None, (&mut drawn, also), into);
        loop {
            reach.grow(&mut edges, &flow.passing);
            let grown = flow.escaping(&edges, &reach.roots, &mut escapes);
            if grown.is_empty() {
                break;
            }
            redrawn = true;
            let mut owners: Vec<Owner> = grown
                .iter()
                .flat_map(|(f, _)| edges.callers.get(f))
                .flatten()
                .copied()
                .collect();
            owners.sort_unstable_by_key(|o| match o {
                Owner::Const(id) => (false, id.index()),
                Owner::Fn(id) => (true, id.index()),
            });
            owners.dedup();
            let stale: Vec<(Owner, std::ops::Range<usize>)> = owners
                .iter()
                .filter_map(|o| parts.remove_entry(o))
                .collect();
            edges.forget(stale.into_iter());
            escapes
                .redrawn
                .extend(owners.iter().filter_map(|o| match o {
                    Owner::Fn(f) => Some(*f),
                    Owner::Const(_) => None,
                }));
            flow.escaping.extend(grown);
            let into = (&mut edges, &mut parts);
            flow.graph(walked, Some(&owners), (&mut drawn, None), into);
        }
        // What the rounds found reads through what a redraw took out too, so
        // after one, a node's reads are read again.
        flow.reached = match redrawn {
            true => edges.read_by_node(true),
            false => reach.found,
        };
        flow.demanded = edges.read_by_node(false);
        // What this run kept is numbered as its graph is, each read a walk
        // followed with what it reads.
        if let Some(keeps) = drawn.keeps() {
            for drawn in keeps.parts.values_mut().flatten() {
                let list = edges.list.iter().skip(drawn.at);
                for (read, now) in drawn.part.reads.iter_mut().zip(list) {
                    read.1 = now.1;
                }
            }
            keeps.numbers = edges.own.clone();
        }
        flow.touched = std::mem::take(&mut edges.stops);
        let marks = flow.reached.iter().zip(&flow.demanded);
        for (n, _) in (0..).zip(marks).filter(|(_, (r, d))| **r & !**d) {
            if let Demand::Local(owner, _) = edges.demand(n) {
                flow.touched.insert(owner);
            }
        }
        // A function no one reads as a value is called only where its name is
        // written, so every argument it is given is one this run sees. A
        // method can be called through a bound from code this run doesn't
        // read, and a generic parameter only its result reads is not followed
        // at all.
        let referenced = |i: usize| edges.referenced.get(i).is_some_and(|r| *r);
        let closed = (edges.called.iter())
            .filter(|id| !referenced(id.index()))
            .filter(|id| tables.fn_info(**id).impl_of.is_none())
            .filter_map(|id| flow.params.get(id).map(|params| (*id, params)));
        let this = &flow;
        let seen: Vec<(Owner, LocalId)> = closed
            .flat_map(|(id, params)| {
                let followed = params
                    .iter()
                    .filter(move |(l, kind)| this.follows(id, *l, *kind));
                followed.map(move |(l, _)| (Owner::Fn(id), *l))
            })
            .collect();
        flow.bound
            .reserve(seen.len().saturating_add(edges.bound.len()));
        flow.bound.extend(seen);
        flow.bound.extend(edges.bound.drain(..));
        flow.edges = edges;
        flow
    }

    /// What reads what, across the declarations this run reads, or only
    /// those in `only`, sorted as these are walked: constants first, each in
    /// id order. It runs `also` at each expression of those `walked` names.
    ///
    /// A declaration whose part `kept` holds isn't walked, so a run that
    /// takes from [`Remembered`] is given no `also`.
    fn graph(
        &self,
        walked: &Walked,
        only: Option<&[Owner]>,
        (kept, also): (&mut Side<'_, Drawings>, Option<Also<'_>>),
        (edges, parts): (&mut Edges<'_>, &mut HashMap<Owner, std::ops::Range<usize>>),
    ) {
        type Each<'i, T> = Box<dyn Iterator<Item = T> + 'i>;
        let (consts, bodies): (Each<'_, (ConstId, &typed::Expr)>, Each<'_, (FnId, &_)>) = match only
        {
            None => (
                Box::new(walked.unsettled_constants(self.tables, self.consts)),
                Box::new(walked.unsettled(self.tables, self.bodies)),
            ),
            Some(only) => (
                Box::new(only.iter().filter_map(|o| match o {
                    Owner::Const(id) => Some((*id, self.consts.get(id)?)),
                    Owner::Fn(_) => None,
                })),
                Box::new(only.iter().filter_map(|o| match o {
                    Owner::Fn(id) => Some((*id, self.bodies.get(id)?)),
                    Owner::Const(_) => None,
                })),
            ),
        };
        let mut part = Part::default();
        for (id, init) in consts {
            let owner = Owner::Const(id);
            let also = also.filter(|_| walked.wants(self.tables.const_(id).span.file));
            self.draw(owner, kept, (edges, &mut part, parts), |out| {
                self.seeing(owner, || {
                    self.edges(owner, init, Some(Demand::Const(id)), (false, also), out);
                });
            });
        }
        for (id, body) in bodies {
            let owner = Owner::Fn(id);
            let info = self.tables.fn_info(id);
            let also = also.filter(|_| walked.wants(info.span.file));
            self.draw(owner, kept, (edges, &mut part, parts), |out| {
                if let Some((t, m)) = info.impl_of {
                    out.add(Demand::Method(t, m), Demand::Ret(id), false);
                }
                self.seeing(owner, || {
                    self.edges(owner, &body.expr, Some(Demand::Ret(id)), (false, also), out);
                });
            });
        }
    }

    /// Runs `walk` over `owner`, keeping what [`Flow::edges`] saw there.
    fn seeing(&self, owner: Owner, walk: impl FnOnce()) {
        self.seen.set(Seen::default());
        walk();
        self.seen_in.borrow_mut().insert(owner, self.seen.get());
    }

    /// `owner`'s part of the graph, added to `into`: as `kept` has it where
    /// every question it was drawn asking answers the same here, and drawn
    /// by `draw` otherwise.
    fn draw(
        &self,
        owner: Owner,
        kept: &mut Side<'_, Drawings>,
        (into, scratch, parts): (
            &mut Edges<'_>,
            &mut Part,
            &mut HashMap<Owner, std::ops::Range<usize>>,
        ),
        draw: impl FnOnce(&mut Part),
    ) {
        let found = kept
            .kept()
            .and_then(|kept| kept.parts.get(&owner))
            .and_then(|drawn| drawn.iter().find(|d| self.answers(&d.asked)));
        crate::profile::work(crate::profile::Work::StylePartsDrawn, 1);
        if let Some(found) = found {
            into.take(owner, &found.part, parts);
            return;
        }
        let Some(kept) = kept.keeps() else {
            scratch.clear();
            draw(scratch);
            into.merge(owner, scratch, parts);
            return;
        };
        let mut part = Part::default();
        self.asking();
        draw(&mut part);
        let asked = self.asked();
        let at = into.list.len();
        let part = into.keep(owner, part, parts);
        let drawn = kept.parts.entry(owner).or_default();
        drawn.push(Drawn { asked, part, at });
    }

    /// Starts keeping the questions asked.
    fn asking(&self) {
        self.asked.borrow_mut().clear();
        self.keeping.set(true);
    }

    /// The questions asked since [`Flow::asking`], each once.
    fn asked(&self) -> Asked {
        self.keeping.set(false);
        once(std::mem::take(&mut *self.asked.borrow_mut()))
    }

    /// The answer to `q`, kept where questions are.
    #[inline]
    fn ask(&self, q: Query) -> bool {
        let answer = self.answer(q);
        self.note(q, answer);
        answer
    }

    /// Keeps `q`'s answer where questions are.
    #[inline]
    fn note(&self, q: Query, answer: bool) {
        if self.keeping.get() {
            self.asked.borrow_mut().push((q, answer));
        }
    }

    #[inline]
    fn answer(&self, q: Query) -> bool {
        match q {
            Query::Read(f) => self.params.contains_key(&f),
            Query::Escapes(f, l) => !self.escaping.is_empty() && self.escaping.contains(&(f, l)),
            Query::Demanded(d) => self.edges.marked(&self.demanded, d),
            Query::Reached(d) => self.edges.marked(&self.reached, d),
            Query::Touched(o) => self.touched.contains(&o),
        }
    }

    /// Whether every question in `asked` answers the same here.
    fn answers(&self, asked: &Asked) -> bool {
        asked.iter().all(|(q, a)| self.answer(*q) == *a)
    }

    /// The parameters of `f`, where this run reads its body.
    #[inline]
    fn read(&self, f: FnId) -> Option<&Vec<(LocalId, Param)>> {
        let params = self.params.get(&f);
        self.note(Query::Read(f), params.is_some());
        params
    }

    /// Whether `d` is in what a node reads, through a style extracted where
    /// it's given too when `all`.
    #[inline]
    fn holds(&self, all: bool, d: Demand) -> bool {
        self.ask(if all {
            Query::Reached(d)
        } else {
            Query::Demanded(d)
        })
    }

    /// The parameters of a generic type, not yet escaping, that a node reads
    /// through something other than their own function's result: a node
    /// itself, a constant, or another function's local, directly (`roots`, by number)
    /// or through a local of their own function. Such a parameter is given
    /// every caller's argument wherever those go, as one whose type is not
    /// generic is.
    ///
    /// A walk from a function's roots stays in its locals, which only its own
    /// part reads from. So each round walks from the roots `rounds` hasn't
    /// seen, and from all of a function's again only where it was redrawn.
    #[expect(
        clippy::indexing_slicing,
        reason = "every number is one `Edges::id` gave, and `found` is sized to them"
    )]
    fn escaping(
        &self,
        edges: &Edges<'_>,
        roots: &[Root],
        rounds: &mut Escapes,
    ) -> HashSet<(FnId, LocalId)> {
        let found = &mut rounds.found;
        found.resize(edges.count(), false);
        let mut work: Vec<Root> = Vec::new();
        for f in rounds.redrawn.drain(..) {
            if let Some((from, walked)) = rounds.fns.get_mut(&f) {
                for d in walked.drain(..) {
                    found[d as usize] = false;
                }
                work.extend_from_slice(from);
            }
        }
        for root in roots.get(rounds.roots..).unwrap_or_default() {
            rounds.fns.entry(root.1).or_default().0.push(*root);
            work.push(*root);
        }
        rounds.roots = roots.len();
        let mut grown = HashSet::default();
        while let Some((d, f, l)) = work.pop() {
            if std::mem::replace(&mut found[d as usize], true) {
                continue;
            }
            crate::profile::work(crate::profile::Work::StyleLocalsWalkedForEscapes, 1);
            rounds.fns.entry(f).or_default().1.push(d);
            let passed = |ps: &Vec<(LocalId, Param)>| ps.contains(&(l, Param::Passed));
            if !self.escaping.contains(&(f, l)) && self.params.get(&f).is_some_and(passed) {
                grown.insert((f, l));
            }
            work.extend(edges.reads(d).filter_map(|i| {
                let n = edges.followed(i) & !STOPPED;
                match edges.demand(n) {
                    Demand::Local(Owner::Fn(g), m) if g == f => Some((n, f, m)),
                    _ => None,
                }
            }));
        }
        grown
    }

    /// Whether a value of `ty` can hold a style no node has been given yet:
    /// not a bare type parameter, which only a generic helper's result
    /// hands on, and not a `ui/node` type, which a node built already.
    fn may_hold_style(&self, ty: Ty) -> bool {
        match ty.kind() {
            TyKind::Con(id, _) => !self.in_ui_node(self.tables.tycon(*id).module),
            TyKind::Array(elem) => self.may_hold_style(*elem),
            TyKind::Tuple(items) => items.iter().any(|t| self.may_hold_style(*t)),
            TyKind::Fn(_, ret) => self.may_hold_style(*ret),
            _ => false,
        }
    }

    /// Whether parameter `l` of `f` stands for every argument it is given
    /// rather than passing each call's on.
    fn follows(&self, f: FnId, l: LocalId, kind: Param) -> bool {
        match kind {
            Param::Fixed => true,
            Param::Passed => self.ask(Query::Escapes(f, l)),
            Param::Opaque => false,
        }
    }

    /// Whether `d` is a local some value of which this run doesn't see.
    fn open(&self, d: Demand) -> bool {
        matches!(d, Demand::Local(o, l) if !self.bound.contains(&(o, l)))
    }

    /// Whether `e` is a style, or a list of them, that reads something and
    /// extracts whole where it stands.
    fn extracts(&self, owner: Owner, e: &typed::Expr) -> bool {
        if !(self.is_style(&e.ty) || self.is_style_list(&e.ty)) || !reads(e) {
            return false;
        }
        let Some(value) = self.fold(owner, e) else {
            return false;
        };
        // A list folds to an array, and a style never does.
        let items = match &value {
            Value::Array(items) => &items[..],
            one => std::slice::from_ref(one),
        };
        let mut atoms = Vec::new();
        items
            .iter()
            .all(|v| flatten(v, Cond::default(), &mut atoms).is_some())
    }

    fn is_style(&self, ty: &Ty) -> bool {
        *ty == self.style
    }

    fn is_style_list(&self, ty: &Ty) -> bool {
        *ty == self.style_list
    }

    fn is_style_option(&self, ty: &Ty) -> bool {
        *ty == self.style_option
    }

    /// Whether a value of `ty` is a style, a list of them, or such a list
    /// a node may be given or not: what a node's field can hold.
    fn holds_style(&self, ty: &Ty) -> bool {
        self.is_style(ty) || self.is_style_list(ty) || self.is_style_option(ty)
    }

    fn is_color(&self, ty: &Ty) -> bool {
        Some(*ty) == self.color
    }

    /// The value `e` denotes at compile time, reading the `let`s of `owner`.
    fn fold(&self, owner: Owner, e: &typed::Expr) -> Option<Value> {
        let lets = |l| self.static_local(owner, l);
        Folder::new(self.tables, self.bodies, self.consts).eval(e, &Env::reading(&lets))
    }

    fn static_local(&self, owner: Owner, l: LocalId) -> Option<Value> {
        let key = (owner, l);
        if let Some(known) = self.statics.borrow().get(&key) {
            return known.clone();
        }
        if self.indexed.borrow_mut().insert(owner) {
            let root = match owner {
                Owner::Fn(id) => self.bodies.get(&id).map(|body| &body.expr),
                Owner::Const(id) => self.consts.get(&id),
            };
            root.into_iter().for_each(|root| self.index(owner, root));
        }
        let (pattern, value) = *self.lets.borrow().get(&key)?;
        // A closure that names its own `let` gives up rather than recursing.
        self.statics.borrow_mut().insert(key, None);
        let folded = self.fold(owner, value).and_then(|v| bound(pattern, &v, l));
        self.statics.borrow_mut().insert(key, folded.clone());
        folded
    }

    fn index(&self, owner: Owner, e: &'a typed::Expr) {
        if let ExprKind::Block { stmts, .. } = &e.kind {
            for stmt in stmts {
                if let typed::Stmt::Let { pattern, value, .. } = stmt {
                    pattern.each_bind(&mut |l| {
                        self.lets.borrow_mut().insert((owner, l), (pattern, value));
                    });
                }
            }
        }
        typed::children(e, &mut |child| self.index(owner, child));
    }

    /// Records what `e` reads when its value goes to `ctx`, and the same for
    /// everything under it, running `also` at each. Under a style `stopped`
    /// where a node is given it, only [`Flow::reached`] reads it.
    fn edges(
        &self,
        owner: Owner,
        e: &typed::Expr,
        ctx: Option<Demand>,
        (stopped, also): (bool, Option<Also<'_>>),
        out: &mut Part,
    ) {
        if let (Some(also), ExprKind::StructLit { .. } | ExprKind::StructUpdate { .. }) =
            (also, &e.kind)
        {
            also(e, self.bodies, self.consts);
        }
        let stops = !stopped && ctx.is_some() && self.extracts(owner, e);
        if stops {
            out.stops = true;
        }
        let stopped = stopped || stops;
        let seen = self.seen.get();
        self.seen.set(Seen {
            style: seen.style || self.holds_style(&e.ty),
            colour: seen.colour || (self.is_color(&e.ty) && !matches!(e.kind, ExprKind::Const(_))),
        });
        match &e.kind {
            ExprKind::CallFn { func, .. } => {
                out.called.push(func.id);
                if self.passing.contains(&func.id) {
                    out.calls_passing.push(func.id);
                }
            }
            ExprKind::FnRef(func) => {
                out.referenced.push(func.id);
            }
            _ => {}
        }
        if let Some(d) = ctx {
            let read = match &e.kind {
                ExprKind::Local(l) => Some(Demand::Local(owner, *l)),
                ExprKind::Const(c) => Some(Demand::Const(*c)),
                ExprKind::CallFn { func, .. } | ExprKind::FnRef(func) => {
                    let f = func.id;
                    self.read(f).is_some().then_some(Demand::Ret(f))
                }
                ExprKind::CallTrait {
                    trait_id, method, ..
                } => Some(Demand::Method(*trait_id, *method)),
                _ => None,
            };
            if let Some(read) = read {
                out.add(d, read, stopped);
            }
        }
        let mut positions = self.positions(e);
        typed::children(e, &mut |child| {
            let child_ctx = match positions.next(self) {
                Pos::Same => ctx,
                Pos::At(d) => d,
                // Any one of them demanded demands the first, which stands for
                // the value they were all bound from.
                Pos::Bound(binds) => binds.first().map(|first| {
                    let first = Demand::Local(owner, first);
                    let mut rest = false;
                    binds.each(&mut |l| {
                        out.bound.push((owner, l));
                        if rest {
                            out.add(Demand::Local(owner, l), first, stopped);
                        }
                        rest = true;
                    });
                    first
                }),
            };
            self.edges(owner, child, child_ctx, (stopped, also), out);
        });
    }

    /// Whether a child at `pos` reaches a node, given whether its parent's
    /// value does: through a style extracted where it's given too when `all`.
    fn reaches(&self, owner: Owner, pos: &Pos, sink: bool, all: bool) -> bool {
        match pos {
            Pos::Same => sink,
            Pos::At(d) => d.is_some_and(|d| self.holds(all, d)),
            Pos::Bound(binds) => binds
                .first()
                .is_some_and(|l| self.holds(all, Demand::Local(owner, l))),
        }
    }

    /// Where a child at `pos` sends its value when its parent's goes to
    /// `parent`, if a node reads it: through a style extracted where it's
    /// given too when `all`. A child a node is given right where its parent
    /// is, `carries` says, is given it right there too.
    fn sink(
        &self,
        owner: Owner,
        pos: &Pos,
        parent: Option<Sink>,
        carries: bool,
        all: bool,
    ) -> Option<Sink> {
        match pos {
            Pos::Same => parent.map(|p| Sink {
                to: p.to,
                site: p.site && carries,
            }),
            Pos::At(d) => d.filter(|d| self.holds(all, *d)).map(|to| Sink {
                to,
                site: to == Demand::Node,
            }),
            Pos::Bound(binds) => binds
                .first()
                .map(|l| Demand::Local(owner, l))
                .filter(|d| self.holds(all, *d))
                .map(|to| Sink { to, site: false }),
        }
    }

    fn in_ui_node(&self, module: ModuleId) -> bool {
        self.ui_node == Some(module)
    }

    /// Where each child of `e` sends its value, in [`typed::children`]'s
    /// order.
    fn positions<'e>(&'e self, e: &'e typed::Expr) -> Positions<'e> {
        let built = |con: TyConId| {
            if self.in_ui_node(self.tables.tycon(con).module) {
                Pos::At(Some(Demand::Node))
            } else {
                Pos::Same
            }
        };
        match &e.kind {
            // A closure answers what its body does, which may be any of its
            // arguments.
            ExprKind::CallValue { .. } => Positions::Each(Pos::Same),
            ExprKind::CallFn { func, .. } => {
                let f = func.id;
                let info = self.tables.fn_info(f);
                if self.in_ui_node(info.module) {
                    return Positions::Each(Pos::At(Some(Demand::Node)));
                }
                match self.read(f) {
                    // A parameter whose type is generic carries every caller's
                    // values, so where only its result reads it, it can't say
                    // which of them reach a node. It passes this call's on,
                    // the way an unread function does.
                    Some(params) => Positions::Params(f, params.iter()),
                    // A function this run doesn't read: what it answers may
                    // be any of its arguments.
                    None => Positions::Each(Pos::Same),
                }
            }
            // A method called through a bound answers what its `impl` does,
            // which may be any of its arguments.
            ExprKind::CallTrait { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Try { .. }
            | ExprKind::Lambda { .. } => Positions::Each(Pos::Same),
            ExprKind::StructLit { con, .. }
            | ExprKind::EnumLit { con, .. }
            | ExprKind::StructUpdate { con, .. } => Positions::Each(built(*con)),
            ExprKind::Index { .. } => Positions::First(Pos::Same, Pos::At(None)),
            ExprKind::Block { stmts, .. } => Positions::Block(stmts.iter()),
            ExprKind::If { .. } => Positions::First(Pos::At(None), Pos::Same),
            ExprKind::Match { arms, .. } => Positions::Match {
                arms,
                rest: arms.iter(),
                started: false,
                body: false,
            },
            // Nothing else hands a child's value on: a condition, an
            // operator, a template, a context.
            _ => Positions::Each(Pos::At(None)),
        }
    }
}

/// One `(slot, class)` pair, which is what reaches the runtime.
#[derive(Clone, Debug)]
struct Atom {
    slot: u32,
    class: String,
    /// What `ui/style` names the class by.
    name: String,
}

/// Last wins, per slot, resolved here rather than at run time — which is what
/// the design means by "when both sides of a merge are literals it resolves at
/// compile time".
fn resolve_conflicts(atoms: Vec<Atom>) -> Vec<Atom> {
    let mut out: Vec<Atom> = Vec::with_capacity(atoms.len());
    for atom in atoms {
        match out.iter_mut().find(|a| a.slot == atom.slot) {
            Some(existing) => *existing = atom,
            None => out.push(atom),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The stylesheet
// ---------------------------------------------------------------------------

/// The whole stylesheet, from every module's rules.
///
/// Three orderings, and each is a decision rather than a convenience:
///
/// * **By breakpoint, ascending, unconditional first.** Mobile-first: a rule
///   inside `@media (min-width: 48rem)` overrides the same property outside one
///   because it is written later, so a program never needs a max-width query.
/// * **By property, in `Style`'s declaration order.** Atomic classes all have
///   the same specificity, so between two properties that touch the same CSS
///   declaration — `Padding` and `PaddingX` — position in the sheet is what
///   decides. `ui/style` declares the narrower one later for exactly this.
/// * **By class name within a property**, so the sheet is a stable text.
///
/// A [`Reset`] opens it, where the program builds one of those elements.
pub fn stylesheet(rules: &[StyleRule], used: &HashSet<String>, reset: Reset) -> String {
    // `rules` names each class once: one extractor records a class once, and
    // `Styled::after` dedupes a base's rules against the run's.
    let mut unique: Vec<&StyleRule> = Vec::new();
    for rule in rules {
        // A rule nobody reaches is not shipped. Extraction walks every checked
        // body, including the ones monomorphization then drops, and a
        // stylesheet carrying a library's unused styles is the thing atomic
        // classes exist to avoid.
        if used.contains(&rule.class) {
            unique.push(rule);
        }
    }
    unique.sort_by(|a, b| {
        (a.screen, a.property, a.state, &a.class).cmp(&(b.screen, b.property, b.state, &b.class))
    });

    let mut out = reset.rules();
    out.push_str(&popover_reset(&unique, reset));
    out.push_str(&focus_ring(&unique));
    out.push_str(&marker_anchor(&unique));
    out.push_str(&keyframes(&unique));
    let mut open: Option<Option<u8>> = None;
    for &rule in &unique {
        if rule.property as usize == STYLE_REMOVED && rule.state.is_none() {
            continue;
        }
        if open != Some(rule.screen) {
            if open.is_some_and(|s| s.is_some()) {
                out.push_str("}\n");
            }
            if let Some(screen) = rule.screen {
                let width = SCREENS.get(screen as usize).map_or("0", |s| s.1);
                out.push_str(&format!("@media (min-width:{width}){{\n"));
            }
            open = Some(rule.screen);
        }
        let state = rule
            .state
            .and_then(|s| STATES.get(s as usize))
            .map_or("", |s| s.1);
        for (suffix, declarations) in &rule.blocks {
            let text = format!(".{}{state}{suffix}{{{declarations}}}", rule.class);
            // An animation runs only for a reader who has not asked for less
            // motion. One line, so the painter skips it whole.
            if rule.property as usize == STYLE_ANIMATION {
                out.push_str(&format!("{MOTION_ALLOWED}{{{text}}}\n"));
            } else {
                out.push_str(&text);
                out.push('\n');
            }
        }
    }
    if open.is_some_and(|s| s.is_some()) {
        out.push_str("}\n");
    }
    out.push_str(&removals(&unique));
    out
}

/// The rules that take an element out of the page, last so they beat every
/// other `display`.
///
/// `Removed(false)` inside a wider `At` puts back whatever display the element
/// had, which no single declaration can name. So a removal never applies past
/// the next width that puts the element back: each `rm-on` class is one rule
/// per width range, and the rule for a range skips an element carrying an
/// `rm-off` that starts inside it. One line each, so the painter skips them and
/// reads the classes itself.
fn removals(rules: &[&StyleRule]) -> String {
    let class = |screen: Option<usize>, key: &str| match screen.and_then(|s| SCREENS.get(s)) {
        Some((prefix, _)) => format!(".{prefix}_rm-{key}"),
        None => format!(".rm-{key}"),
    };
    let mut out = String::new();
    for rule in rules {
        if rule.property as usize != STYLE_REMOVED || rule.state.is_some() {
            continue;
        }
        if !rule.class.ends_with("rm-on") {
            continue;
        }
        let from = rule.screen.map(usize::from);
        let first = from.map_or(0, |s| s.saturating_add(1));
        let floor = from.and_then(|s| SCREENS.get(s)).map(|s| s.1);
        let mut skipped = String::new();
        for end in first..=SCREENS.len() {
            let ceiling = SCREENS.get(end).map(|s| s.1);
            let query = match (floor, ceiling) {
                (None, Some(to)) => format!("(width<{to})"),
                (Some(at), Some(to)) => format!("({at}<=width<{to})"),
                (Some(at), None) => format!("(min-width:{at})"),
                (None, None) => String::new(),
            };
            let restored = ceiling.map_or(String::new(), |_| class(Some(end), "off"));
            let selector = format!("{}{restored}{skipped}", class(from, "on"));
            let text = format!("{selector}{{display:none!important}}");
            if query.is_empty() {
                out.push_str(&text);
            } else {
                out.push_str(&format!("@media {query}{{{text}}}"));
            }
            out.push('\n');
            skipped.push_str(&format!(":not({})", class(Some(end), "off")));
        }
    }
    out
}

/// Takes a browser's own look away from a popover, where the page has one: a
/// `PinAnchor` panel or a tooltip's bubble, which the runtime shows in the top
/// layer as a `popover="manual"`. A browser's is a bordered, padded,
/// `Canvas`-white box held to every edge of the viewport and centred by
/// automatic margins; the panel is drawn by its own styles and placed by its
/// pins. `:where()` keeps it weightless, so every class wins over it.
fn popover_reset(rules: &[&StyleRule], reset: Reset) -> String {
    let anchored = rules
        .iter()
        .any(|r| r.property as usize == STYLE_POSITION && r.class.ends_with("pos-anchor"));
    // A box with a `Fallback` or a `FitRoom` reads each edge's `--buri-try-…`,
    // which it would otherwise inherit from a pinned box around it.
    let rooms: Vec<String> = rules
        .iter()
        .filter(|r| matches!(r.property as usize, STYLE_FALLBACK | STYLE_FIT_ROOM))
        .map(|r| format!(".{}", r.class))
        .collect();
    let mut out = String::new();
    if !rooms.is_empty() {
        out.push_str(&format!(":where({}){{{TRY_RESET}}}\n", rooms.join(",")));
    }
    if !anchored && !reset.tooltip {
        return out;
    }
    out.push_str(
        ":where([popover]){inset:auto;margin:0;border:0;padding:0;width:auto;\
         height:auto;overflow:visible;color:inherit;background:none}\n",
    );
    // A tooltip's bubble starts pinned below its trigger, which the tooltip
    // reset says, even when a class makes it a `PinAnchor` panel too.
    if anchored {
        out.push_str(&format!(
            ":where([class*=pos-anchor]:not([role=tooltip])){{{ANCHOR_RESET};{TRY_RESET}}}\n"
        ));
    }
    out
}

/// Takes the platform's focus ring away from the elements that draw one of
/// their own, and from no others.
///
/// A browser paints its own `outline` on whatever is focused, over anything a
/// program put there — so a designed ring and Chrome's blue rectangle render at
/// once, and `ui/style` has no `Outline` to turn one of them off with. Naming
/// the classes rather than writing `:where(:focus-visible){outline:none}` is
/// what keeps a control that styles nothing visibly focusable, which is the
/// whole reason `State.Focus` is `:focus-visible` in the first place.
///
/// A ring is a shadow or a border: the two things this vocabulary can draw one
/// with. A focus style that only fades or recolours adds to the platform's ring
/// rather than replacing it, so the platform's stays. So does a ring that only
/// applies from a breakpoint upwards, because there is a width at which it
/// paints nothing.
///
/// `State::FocusWithin` is deliberately not here. The platform's outline lands
/// on the descendant that has the keyboard, not on the container that rings
/// itself around it, so taking it away needs a descendant selector — a shape
/// this sheet writes nowhere else. An input group therefore rings twice, once
/// around the group and once around the field inside it.
fn focus_ring(rules: &[&StyleRule]) -> String {
    let mut classes: Vec<&str> = rules
        .iter()
        .filter(|r| r.state == Some(STATE_FOCUS) && r.screen.is_none())
        .filter(|r| {
            matches!(
                r.property as usize,
                STYLE_BORDER_WIDTH | STYLE_BORDER_EDGE | STYLE_SHADOW | STYLE_SHADOWS
            )
        })
        .map(|r| r.class.as_str())
        .collect();
    if classes.is_empty() {
        return String::new();
    }
    classes.sort_unstable();
    let selectors = classes
        .iter()
        .map(|c| format!(".{c}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(":where({selectors}):focus-visible{{outline:none}}\n")
}

/// Makes each child of a marked list the box its `::after` marker hangs from.
/// `:where()` keeps it weightless, so a child's own `Position` still wins.
fn marker_anchor(rules: &[&StyleRule]) -> String {
    let mut classes: Vec<&str> = rules
        .iter()
        .filter(|r| r.property as usize == STYLE_LIST_MARKER)
        .filter(|r| r.class.ends_with("lm-disc") || r.class.ends_with("lm-decimal"))
        .map(|r| r.class.as_str())
        .collect();
    if classes.is_empty() {
        return String::new();
    }
    classes.sort_unstable();
    let selectors = classes
        .iter()
        .map(|c| format!(".{c}"))
        .collect::<Vec<_>>()
        .join(",");
    format!(":where({selectors})>*{{position:relative}}\n")
}

/// The keyframes the sheet's animations name, each once, and only those a rule
/// runs. A variable-backed rule (`anim-var`) can run either, so it asks for both.
fn keyframes(rules: &[&StyleRule]) -> String {
    let animated: Vec<&str> = rules
        .iter()
        .filter(|r| r.property as usize == STYLE_ANIMATION)
        .map(|r| r.class.as_str())
        .collect();
    ANIMATIONS
        .iter()
        .filter(|(key, _, _)| {
            animated
                .iter()
                .any(|class| class.ends_with("anim-var") || class.ends_with(&format!("anim-{key}")))
        })
        .map(|(_, _, frames)| format!("{frames}\n"))
        .collect()
}

/// Everything a browser paints on an element by itself that no atomic class
/// can get under: the size, the weight and the margins on a heading, the bevel
/// on a button, the blue underline on a link, the border and the inner shadow
/// on a field, the disc and the forty-pixel indent on a list, the inset border
/// on a separator, and the baseline a picture sits on.
///
/// A class says what one property is and nothing about the rest, so the sheet
/// has to say it once, up front, for the elements the program actually builds.
/// `:where()` holds the selectors, which makes the reset weigh nothing in the
/// cascade — every class beats it, whatever order they land in.
///
/// One rule is about the box model rather than about any element: a `Width` is
/// the whole box, which is the box the headless painter measures.
///
/// What comes out is also what the headless painter already draws: no padding
/// nobody asked for, the surrounding font, no margin the scene document has
/// no counterpart for, and no marker beside a list item. A toggle's box is
/// cleared like every other control now that the widget draws its own mark:
/// `appearance:none` erases a browser's tick, and the two rules below put back
/// a tick and a thumb this vocabulary can paint.
#[derive(Clone, Copy, Default, Debug)]
pub struct Reset {
    /// The artifact builds a tree at all. The box model belongs to the
    /// vocabulary rather than to any one element, so it is asked once.
    pub tree: bool,
    pub heading: bool,
    pub button: bool,
    pub link: bool,
    pub field: bool,
    pub toggle: bool,
    pub list: bool,
    pub separator: bool,
    pub image: bool,
    pub dialog: bool,
    pub radiogroup: bool,
    pub disclosure: bool,
    pub table: bool,
    pub tooltip: bool,
    pub drawing: bool,
}

/// The declarations a control drops. `font` and `color` are inherited rather
/// than cleared, because a control that does not say what it looks like should
/// look like the text around it, and its text starts where a stack's does.
const CONTROL_RESET: &str =
    "appearance:none;background:none;border:0;padding:0;font:inherit;color:inherit;text-align:start";

/// A slider's track: a bar a quarter of the control's height, across the
/// middle of it, in the control's own colour.
///
/// A background image rather than a background colour, so a `Background` on the
/// range is the box behind the bar rather than a fight with it. The painter
/// draws the same rectangle, unrounded, because a gradient has no corners.
const TRACK_BAR: &str = "background-image:linear-gradient(currentColor,currentColor);\
    background-size:100% 25%;background-repeat:no-repeat;background-position:center";

/// A slider's thumb: a disc one line across, in the control's own colour, and
/// no taller than the track.
///
/// A percentage height on a slider thumb resolves against nothing in either
/// engine, so the range is a size container and the thumb reads its height
/// as `100cqh`. The painter draws the same disc.
const THUMB: &str = "appearance:none;-webkit-appearance:none;\
    width:min(1rem,100cqh);height:min(1rem,100cqh);\
    border-radius:9999px;background-color:currentColor";

/// How much of the element's own foreground a hint is painted at. The painter
/// carries the same number as `PLACEHOLDER_FADE`, because a browser's default
/// placeholder colour differs by engine and neither is one a golden may rest
/// on.
const PLACEHOLDER_FADE: &str = "0.5";

/// A checkbox's tick, as the shape that masks the box's own colour.
///
/// A mask rather than a picture, because the mark takes the control's
/// `Foreground` and a picture would carry a colour of its own. The geometry is
/// the painter's `mark:tick` exactly — a stroke through the same three points
/// of the same sixteen-unit square — so the two renderers draw one tick.
const TICK_MASK: &str = "mask-image:url(\"data:image/svg+xml,\
    %3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'%3E\
    %3Cpath d='M3.5 8.5 6.5 11.5 12.5 4.5' fill='none' stroke='%23000' \
    stroke-width='2.5' stroke-linecap='round' stroke-linejoin='round'/%3E\
    %3C/svg%3E\");mask-size:contain;mask-repeat:no-repeat;mask-position:center";

/// A checked radio's dot: a disc half the box across, centred, in the control's
/// own colour. Half rather than the whole box because a radio's mark sits inside
/// its ring, which is what tells it apart from a checkbox at a glance. The
/// painter draws the same disc from the scene's `mark:dot`, so a browser and it
/// draw one dot.
const DOT: &str = "width:50%;height:50%;border-radius:9999px;background-color:currentColor";

impl Reset {
    fn rules(self) -> String {
        let mut out = String::new();
        if self.tree {
            // A `Width` is the whole box, padding and border inside it — which
            // is what the headless painter lays out and what every design
            // system this vocabulary is aimed at is written against. CSS's own
            // initial `content-box` would hang a padded, bordered child out of
            // its parent by exactly its padding.
            out.push_str("*,*::before,*::after{box-sizing:border-box}\n");
            // A border is off until a program gives an edge a width. CSS's
            // initial `border-width: medium` is 3px, held back only by the
            // initial `border-style: none`, so the moment a program sets a
            // style — a whole-box `BorderStyle(.Dashed)` beside a single
            // `BorderEdge`, say — every edge that was never given a width draws
            // a 3px line the caller never asked for, where the headless painter
            // draws a border only on the edge that has a width. Zeroing the
            // width here is what Tailwind's Preflight does for the same reason:
            // a style alone is nothing, and only a `Width`/`BorderEdge` draws a
            // line, on both renderers.
            out.push_str("*,*::before,*::after{border-width:0}\n");
            // A word too long for its box breaks mid-word rather than running
            // past the edge. The headless painter has broken one that way all
            // along — it shapes with a glyph-level fallback once a word will
            // not fit — where CSS's own initial `overflow-wrap: normal` lets
            // the word overflow, so the two renderers drew a long word two
            // different ways. `break-word` rather than `anywhere` because the
            // min-content width stays the longest word, not the widest letter:
            // the painter measures the same, so an `fr` track holds open to its
            // widest word rather than collapsing to a letter.
            out.push_str("*{overflow-wrap:break-word}\n");
            // The document is what the tree is mounted into, and a browser's
            // own sheet puts eight pixels around it. Nothing a program writes
            // can reach that: this vocabulary has no margin, a margin is not
            // inherited, and `mount` renders into `<body>` rather than into a
            // box the program made. Left alone it frames every page, on every
            // route, in a band of the browser's white.
            out.push_str(":where(body){margin:0}\n");
            // `Layout`'s documented default: a container that names none
            // stacks its children downwards, because a document is a column.
            // Without this a container is CSS's `display:block`, where
            // `AlignMain` and `AlignCross` are computed and do nothing — and
            // the headless painter has laid a container out as a flex column
            // all along. The four table elements are left out: a browser's own
            // table layout is what the scene document mirrors for them.
            out.push_str(
                ":where(div,nav,main,header,footer,aside,article,search,ul,li,hr,form,a,\
                 button){display:flex;flex-direction:column}\n",
            );
        }
        if self.heading {
            // A level is an outline position, not a size, so the size and the
            // weight belong to the styles and the margin to nobody: this
            // vocabulary has no margins, and the scene document the headless
            // painter reads has no counterpart for one.
            out.push_str(
                ":where(h1,h2,h3,h4,h5,h6){font-size:inherit;font-weight:inherit;margin:0}\n",
            );
        }
        if self.button {
            out.push_str(&format!(":where(button){{{CONTROL_RESET}}}\n"));
        }
        if self.link {
            out.push_str(":where(a){color:inherit;text-decoration:none}\n");
        }
        if self.field {
            // A checkbox is a toggle's, never a field's: it has a reset of its
            // own below, because it is the one control that draws a mark.
            out.push_str(&format!(
                ":where(input:not([type=checkbox]),textarea){{{CONTROL_RESET}}}\n"
            ));
            // A browser draws a grip in a textarea's corner and lets a reader
            // drag the box to another size, which `appearance:none` leaves in
            // place. The painter draws no grip, and a dragged field leaves
            // what is laid out with it behind (#375), so neither renderer has
            // one: the field is the size its styles give it.
            out.push_str(":where(textarea){resize:none}\n");
            // A range is the other control that draws itself. The line above
            // has already taken a browser's own slider away, so these put back
            // one this vocabulary can paint: a track twelve lines wide and one
            // line tall, a bar a quarter of that height across the middle of
            // it, and a round thumb the browser slides along it. All three are
            // `currentColor`, so `Foreground` is the one property that paints a
            // slider, and the painter draws the same three from the scene's
            // `range:` — which is why the sizes are here rather than left to a
            // browser, whose own differ by a few pixels each.
            out.push_str(&format!(
                ":where(input[type=range]){{width:12rem;height:1rem;flex-shrink:0;\
                 container-type:size;{TRACK_BAR}}}\n"
            ));
            // Two rules and not one selector list: an unknown pseudo-element
            // throws the whole selector away, so a browser that knows only one
            // of these has to meet it on its own.
            out.push_str(&format!(
                ":where(input[type=range])::-webkit-slider-thumb{{{THUMB}}}\n"
            ));
            out.push_str(&format!(
                ":where(input[type=range])::-moz-range-thumb{{border:0;{THUMB}}}\n"
            ));
            // The hint inside an empty box. A browser's own placeholder colour
            // is its own — grey in one engine, a faded text colour in another
            // — and neither is a colour the painter can guess, so the sheet
            // pins it: the element's own foreground at `PLACEHOLDER_FADE`. The
            // painter multiplies the same fraction into the same colour, which
            // is what makes the two renderers draw one hint.
            out.push_str(&format!(
                ":where(input,textarea)::placeholder{{color:inherit;opacity:{PLACEHOLDER_FADE}}}\n"
            ));
        }
        if self.field || self.toggle || self.radiogroup {
            // The `<label>` wrapping a control and its text. A browser lays it
            // out as an inline box, which is not a box a surrounding row can
            // measure and not a box the headless painter has any flow for. One
            // row says the same thing to both, and `around` beats it — every
            // class does. A radio group's options are labels of this shape too.
            // The wrap comes with the wrapper's `Flow` class, so a caller's
            // layout replaces it; here it would outlive a column (#367).
            out.push_str(":where(label){display:flex;flex-direction:row;align-items:center}\n");
        }
        if self.toggle {
            // The box the widget draws its mark in. It is a row that centres
            // what is in it, one line square, and it does not shrink — with
            // `appearance:none` a browser gives an unsized checkbox no size at
            // all, and an invisible control is worse than a browser's own.
            out.push_str(&format!(
                ":where(input[type=checkbox]){{{CONTROL_RESET};display:flex;\
                 flex-direction:row;align-items:center;justify-content:flex-start;\
                 width:1rem;height:1rem;flex-shrink:0}}\n"
            ));
            // Where the mark sits. It is what makes a switch's thumb travel,
            // and it is nothing to a tick, which fills the box.
            out.push_str(":where(input[type=checkbox]:checked){justify-content:flex-end}\n");
            // The two marks. A switch always has its thumb; a checkbox has its
            // tick only when it is on. Both take the box's own colour, which is
            // the one property that paints them.
            out.push_str(
                ":where(input[type=checkbox][role=switch])::before{content:\"\";\
                 height:100%;aspect-ratio:1;border-radius:9999px;\
                 background-color:currentColor}\n",
            );
            out.push_str(&format!(
                ":where(input[type=checkbox]:not([role=switch]):checked)::before\
                 {{content:\"\";width:100%;height:100%;\
                 background-color:currentColor;{TICK_MASK}}}\n"
            ));
        }
        if self.radiogroup {
            // A radio draws a mark like a checkbox, so it clears the same chrome
            // and takes the same box: one line square, centred, and no shrink,
            // because with `appearance:none` a browser gives an unsized radio no
            // size at all. The one thing it keeps is the round outline a radio
            // has always had — the ring the dot sits in.
            out.push_str(&format!(
                ":where(input[type=radio]){{{CONTROL_RESET};display:flex;\
                 flex-direction:row;align-items:center;justify-content:center;\
                 width:1rem;height:1rem;flex-shrink:0;border-radius:9999px}}\n"
            ));
            // The dot, only when it is on. It takes the box's own colour, the
            // one property that paints it, and the painter draws the same disc
            // from the scene's `mark:dot`.
            out.push_str(&format!(
                ":where(input[type=radio]:checked)::before{{content:\"\";{DOT}}}\n"
            ));
        }
        if self.list {
            // `ListMarker` is how a list asks for a marker back, and it is a
            // class, so it beats this wherever the two meet.
            out.push_str(":where(ul,ol){margin:0;padding:0;list-style:none}\n");
        }
        if self.separator {
            // A browser's `<hr>` is a 1px `inset` border on all four edges and
            // an automatic inline margin, so a separator asked for one pixel
            // paints three in two tones and shrinks inside a column. A break
            // between sections is a rule the caller paints.
            out.push_str(":where(hr){border:0;margin:0}\n");
        }
        if self.dialog {
            // A `<dialog>` is the scrim, a box over the whole viewport with the
            // panel inside it, drawn from `ui/node`'s `scrim` and the caller's
            // `scrimStyles`. A browser's own is a bordered, padded,
            // `canvas`-white card, centred by automatic margins at a width
            // and a height nobody asked for; what it keeps is the half no
            // style can say, the top layer `showModal` puts it in.
            // `overflow:visible` undoes the UA's `dialog:modal{overflow:auto}`,
            // which clips focus rings and pinned panels the painter draws whole.
            out.push_str(
                ":where(dialog){border:0;padding:0;margin:0;width:auto;height:auto;\
                 background:none;color:inherit;max-width:none;max-height:none;\
                 overflow:visible}\n",
            );
            // Open, it is a container like every other one. Shut, it keeps a
            // browser's `display:none`, which is why this hangs off `[open]`
            // rather than joining the reset's own list of containers, and why
            // the shut one's rule outweighs the class a scrim's layout is.
            out.push_str(":where(dialog[open]){display:flex;flex-direction:column}\n");
            out.push_str("dialog:not([open]){display:none}\n");
            // The scrim is the dialog's own box, so a browser's `::backdrop`
            // would be a second layer under it.
            out.push_str(":where(dialog)::backdrop{background:none}\n");
        }
        if self.disclosure {
            // A `<details>` is a block and a `<summary>` is a `list-item` with
            // a triangle a browser draws for itself — none of which the scene
            // document has a counterpart for. So both become containers like
            // every other one, and the marker is taken away in the two spellings
            // a browser has for it: `list-style` reaches one engine and the
            // pseudo-element the other. What is left is the summary's text and
            // the caller's own children, which is what the painter draws.
            out.push_str(":where(details,summary){display:flex;flex-direction:column}\n");
            out.push_str(":where(summary){list-style:none}\n");
            out.push_str(":where(summary)::-webkit-details-marker{display:none}\n");
        }
        if self.tooltip {
            // The bubble sits below its trigger at the start edge, out of the
            // flow so it covers what follows rather than moving it, on one
            // line — `ui/node`'s `bubbleScene` says the same to the painter.
            // The wrapper is what it is placed against, the way a `PinAnchor`
            // panel is placed against its `Flow` box, and the runtime shows the
            // bubble in the top layer, over every box around it (#351).
            out.push_str(&format!(
                ":where(:has(>[role=tooltip])){{position:{FLOW_ANCHOR}}}\n"
            ));
            // Its two pins align it the way a `Pin` class's would, and a
            // caller's `Pin` class overrides either. It flips to whichever
            // side of its trigger fits, as a `Fallback(.FlipBoth)` panel does.
            // Its insets have a class's weight, so they re-read a caller's pin
            // from the anchor as well as its own.
            let [top, _, start, _] = PIN_ALIGNMENT;
            let (_, flips) = FALLBACKS[2];
            out.push_str(&format!(
                ":where([role=tooltip]){{position:{PIN_ANCHOR};text-wrap:nowrap;\
                 {ANCHOR_RESET};{TRY_RESET};{top};{start};{ANCHOR_ROOM};\
                 --buri-try-block-start:{};--buri-try-inline-start:0;\
                 position-try-fallbacks:{flips}}}\n\
                 [role=tooltip][role]{{{ROOM_INSETS}}}\n",
                anchored("100%", true)
            ));
            // Hidden is hidden whatever a class says its `display` is.
            out.push_str("[role=tooltip][hidden]{display:none!important}\n");
        }
        if self.table {
            // A browser's own sheet rules a table `border-collapse: separate`
            // with a 2px `border-spacing`, so a 1px border on each box sits two
            // pixels from its neighbour's and a rule drawn across a row comes
            // out broken. Collapsing the borders joins each box's edge to the
            // next, which is the continuous line the headless painter draws
            // edge to edge. There is no way back: a collapsed table is what a
            // data table is, and no style names `border-spacing`.
            out.push_str(":where(table){border-collapse:collapse}\n");
            // A browser pads each `<td>` and `<th>` by a pixel and centres or
            // baseline-aligns what is in it. The painter does neither.
            out.push_str(":where(td,th){padding:0;vertical-align:top}\n");
            // The scene has no `<tbody>`, so a table with its own `Layout` lays
            // its rows out by that, as the painter does.
            out.push_str(":where(tbody){display:contents}\n");
            // A table entry stacks its children, as the painter does. Every
            // child but a text's `<span>` is a block already.
            out.push_str(":where(td,th)>:where(span){display:block}\n");
            // A header outside any table row is a `<div>` with its role, and
            // the painter draws it bold and centred as a browser draws a `<th>`.
            out.push_str(":where([role=columnheader],[role=rowheader]){font-weight:bold;text-align:center}\n");
        }
        if self.image {
            // A picture and an inlined `<svg>` are the two leaves a browser
            // leaves inline, so each sits on the text baseline with a descender
            // gap under it. Every other leaf here is a block, and the headless
            // painter has no inline flow at all.
            out.push_str(":where(img,svg){display:block}\n");
        }
        out
    }
}

/// Which of those elements an enum literal builds.
///
/// The same question as [`Reached::themes`] and asked the same way: `NodeKind`
/// is `ui/node`'s private enum, so a literal of it was written inside that
/// module's own constructors and nowhere else. A list is the exception —
/// `region` takes its role as a parameter, so what names one is a `Role::List`
/// literal, and that is written at the call site.
fn reset_in(
    con: TyConId,
    variant: usize,
    node_con: TyConId,
    role_con: Option<TyConId>,
    out: &mut Reset,
) {
    if con == node_con {
        out.tree = true;
        match variant {
            NODE_HEADING => out.heading = true,
            NODE_BUTTON => out.button = true,
            NODE_LINK => out.link = true,
            // A slider is a `<input type="range">`, whose track and thumb
            // the field reset clears and re-draws, so it asks for the same
            // reset a field does.
            NODE_FIELD | NODE_SLIDER => out.field = true,
            NODE_TOGGLE => out.toggle = true,
            NODE_IMAGE | NODE_ICON => out.image = true,
            NODE_SUBMIT | NODE_FILE_PICKER => out.button = true,
            NODE_DIALOG => out.dialog = true,
            NODE_PICKER => out.radiogroup = true,
            NODE_DISCLOSURE => out.disclosure = true,
            NODE_TOOLTIP => out.tooltip = true,
            NODE_DRAWING => {
                out.image = true;
                out.drawing = true;
            }
            _ => {}
        }
    }
    if Some(con) == role_con {
        match variant {
            ROLE_LIST => out.list = true,
            ROLE_SEPARATOR => out.separator = true,
            ROLE_TABLE..=ROLE_CELL => out.table = true,
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Property -> CSS
// ---------------------------------------------------------------------------

/// What one property lowers to: the class abbreviation that names it, the
/// injective key for its value, and the `(selector suffix, declarations)`
/// blocks it renders to.
type Declaration = (&'static str, String, Vec<(&'static str, String)>);

/// How a key names a value with no bounded spelling: [`digest`] in a class,
/// [`preimage`] in the name `ui/style`'s `classify` looks the class up by.
type Digest = fn(&str) -> String;

/// A property's class abbreviation, the injective key for its value, and the
/// blocks it renders to.
///
/// Every key here is injective *within its property*, and the abbreviation is
/// unique across properties, so two different styles can never be handed the
/// same class name. Where a value is open-ended — a font name, a grid's tracks,
/// a shadow — the key is a hash of the rendered declaration, which is injective
/// by the same argument every content-addressed name in this toolchain rests
/// on.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per property in `ui/style`, in the same order, so that \
              the vocabulary and its lowering are read side by side. Splitting \
              it by section would put the ordering contract in two places."
)]
fn declaration(variant: usize, args: &[Value], digest: Digest) -> Option<Declaration> {
    let one = |property: &str, value: &str| vec![("", format!("{property}:{value}"))];
    let first = args.first();
    match variant {
        // arrangement
        6 => {
            let (which, inner) = first?.as_variant()?;
            match which {
                0 => Some((
                    "lay",
                    "col".into(),
                    one("display", "flex;flex-direction:column"),
                )),
                1 => Some((
                    "lay",
                    "row".into(),
                    one("display", "flex;flex-direction:row"),
                )),
                // Reversed: the document keeps the order it was written in and
                // only the paint runs backwards, which is the whole reason a
                // component that is handed its children can ask for one.
                2 => Some((
                    "lay",
                    "colrev".into(),
                    one("display", "flex;flex-direction:column-reverse"),
                )),
                3 => Some((
                    "lay",
                    "rowrev".into(),
                    one("display", "flex;flex-direction:row-reverse"),
                )),
                4 => {
                    let Value::Array(tracks) = inner.first()? else {
                        return None;
                    };
                    // The key is the tracks as written, the one `classify` names.
                    let mut written = Vec::new();
                    let mut rendered = Vec::new();
                    for track in tracks {
                        written.push(track_value(track, false)?);
                        rendered.push(track_value(track, true)?);
                    }
                    let columns = rendered.join(" ");
                    Some((
                        "lay",
                        format!("grid-{}", digest(&written.join(" "))),
                        one("display", &format!("grid;grid-template-columns:{columns}")),
                    ))
                }
                6 => Some((
                    "lay",
                    "flow".into(),
                    one("display", "flex;flex-direction:row;flex-wrap:wrap"),
                )),
                _ => Some((
                    "lay",
                    "layers".into(),
                    // Children share one cell, and the order they were written
                    // in is the order they stack in. The second block is why a
                    // rule carries a selector suffix at all.
                    vec![("", "display:grid".into()), (">*", "grid-area:1/1".into())],
                )),
            }
        }
        7 => {
            let (css, key) = align(first?)?;
            Some(("am", key.into(), one("justify-content", css)))
        }
        8 => {
            let (css, key) = cross_align(first?)?;
            Some(("ac", key.into(), one("align-items", css)))
        }
        9 => {
            let (css, key) = cross_align(first?)?;
            Some(("as", key.into(), one("align-self", css)))
        }
        10 => {
            let on = first?.as_bool()?;
            let css = if on { "wrap" } else { "nowrap" };
            Some(("wrap", css.into(), one("flex-wrap", css)))
        }
        11 => {
            let (which, _) = first?.as_variant()?;
            match which {
                0 => Some(("scroll", "x".into(), one("overflow-x", "auto"))),
                1 => Some(("scroll", "y".into(), one("overflow-y", "auto"))),
                _ => Some(("scroll", "both".into(), one("overflow", "auto"))),
            }
        }
        12 => count("grow", "flex-grow", first?),
        13 => count("shrink", "flex-shrink", first?),
        // A span covers one track at least.
        14 => {
            let n = first?.as_int()?;
            Some((
                "span",
                integer_key(n),
                one("grid-column", &format!("span {}", n.max(1))),
            ))
        }
        // Only the inset: the `position` a pin needs is the `pin-out` class
        // `property` writes beside this one, so that four edges compose.
        15 => {
            let (property, edge) = edge_property("inset", first?)?;
            let (length, key) = length(args.get(1)?, AS_WRITTEN)?;
            let (which, _) = first?.as_variant()?;
            // `--buri-try-…` is the inset as `ANCHOR_ROOM` re-reads it.
            let aligned = format!(
                "{length};{};--buri-try{}:{}",
                PIN_ALIGNMENT.get(which)?,
                property.strip_prefix("inset")?,
                anchored(&length, which < 2)
            );
            Some(("pin", format!("{edge}-{key}"), one(&property, &aligned)))
        }
        16 => {
            let (which, _) = first?.as_variant()?;
            match which {
                // A `Flow` box is the anchor a `PinAnchor` panel inside it is
                // placed against. The scope keeps the name to the box's own
                // subtree, so a panel finds its nearest `Flow` ancestor and
                // never another row's.
                0 => Some(("pos", "flow".into(), one("position", FLOW_ANCHOR))),
                1 => Some(("pos", "sticky".into(), one("position", "sticky"))),
                2 => Some(("pos", "viewport".into(), one("position", "fixed"))),
                // `PinAnchor`: `position: fixed`, which the runtime puts in
                // the top layer (#351), placed against the nearest `Flow`
                // ancestor (#352). `position-area: center` makes that
                // anchor's box the containing block, so the panel's pins are
                // measured from it the way a `Pin`'s are from its `Flow` box.
                _ => Some(("pos", "anchor".into(), one("position", PIN_ANCHOR))),
            }
        }

        // spacing
        17 => spacing("gap", "gap", SPACE, first?),
        18 => spacing("gapx", "column-gap", SPACE, first?),
        19 => spacing("gapy", "row-gap", SPACE, first?),
        20 => spacing("p", "padding", SPACE, first?),
        21 => spacing("px", "padding-inline", SPACE, first?),
        22 => spacing("py", "padding-block", SPACE, first?),
        23 => {
            let (property, edge) = edge_property("padding", first?)?;
            let (length, key) = length(args.get(1)?, SPACE)?;
            Some(("pe", format!("{edge}-{key}"), one(&property, &length)))
        }

        // size
        24 => spacing("w", "width", SIZE, first?),
        25 => spacing("h", "height", SIZE, first?),
        26 => spacing("minw", "min-width", SIZE, first?),
        27 => spacing("maxw", "max-width", LIMIT, first?),
        28 => spacing("minh", "min-height", SIZE, first?),
        29 => spacing("maxh", "max-height", LIMIT, first?),
        // A ratio of zero or less keeps no proportion.
        30 => {
            let value = first?.as_float()?;
            let ratio = number(value)?;
            let css = if value > 0.0 { ratio.as_str() } else { "auto" };
            Some(("ar", number_key(&ratio), one("aspect-ratio", css)))
        }

        // paint
        31 => {
            let (css, key) = colour(first?, digest)?;
            Some(("bg", key, one("background-color", &css)))
        }
        32 => {
            let (css, key) = colour(first?, digest)?;
            Some(("fg", key, one("color", &css)))
        }
        33 => {
            let (css, key) = length(first?, THICKNESS)?;
            // A width on its own draws a solid border; `BorderStyle` is
            // declared later and overrides this.
            Some((
                "bw",
                key,
                one("border-style", &format!("solid;border-width:{css}")),
            ))
        }
        // The same solid a whole-box width implies, on one edge. `BorderStyle`
        // is written later and overrides it, exactly as it does for `bw`.
        34 => {
            let (property, edge) = edge_property("border", first?)?;
            let (css, key) = length(args.get(1)?, THICKNESS)?;
            Some((
                "be",
                format!("{edge}-{key}"),
                one(
                    &format!("{property}-style"),
                    &format!("solid;{property}-width:{css}"),
                ),
            ))
        }
        35 => {
            let (css, key) = colour(first?, digest)?;
            Some(("bc", key, one("border-color", &css)))
        }
        36 => {
            let (which, _) = first?.as_variant()?;
            let css = ["none", "solid", "dashed"].get(which)?;
            Some(("bs", (*css).into(), one("border-style", css)))
        }
        37 => {
            let (css, key) = radius_length(first?)?;
            Some(("r", key, one("border-radius", &css)))
        }
        38 => {
            let (property, corner) = corner_property(first?)?;
            let (css, key) = radius_length(args.get(1)?)?;
            Some(("rc", format!("{corner}-{key}"), one(property, &css)))
        }
        39 => {
            let value = number(first?.as_float()?)?;
            Some(("op", number_key(&value), one("opacity", &value)))
        }
        // The key is the shadow as written, the one `classify` names.
        40 => {
            let css = shadow(first?, true)?;
            Some((
                "sh",
                digest(&shadow(first?, false)?),
                one("box-shadow", &css),
            ))
        }
        // The layers in the order they were written, which is the order a
        // browser paints them — first over last. One layer here renders what
        // `Shadow` renders, so the two arrive at one class and one rule.
        41 => {
            let Value::Array(layers) = first? else {
                return None;
            };
            let mut written = Vec::with_capacity(layers.len());
            let mut rendered = Vec::with_capacity(layers.len());
            for layer in layers {
                written.push(shadow(layer, false)?);
                rendered.push(shadow(layer, true)?);
            }
            let css = rendered.join(",");
            Some(("sh", digest(&written.join(",")), one("box-shadow", &css)))
        }

        // text
        42 => {
            let (which, inner) = first?.as_variant()?;
            let stack = match which {
                0 => "ui-sans-serif,system-ui,sans-serif".to_string(),
                1 => "ui-serif,Georgia,serif".to_string(),
                2 => "ui-monospace,SFMono-Regular,monospace".to_string(),
                _ => {
                    let name = inner.first()?.as_str()?;
                    // A name that would need escaping is refused rather than
                    // escaped: it degrades to an inline style, which the
                    // program escapes as it writes it, and the stylesheet
                    // never contains text this did not construct.
                    if name.is_empty()
                        || !name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || " _-".contains(c))
                    {
                        return None;
                    }
                    let behind = match inner.get(1)?.as_variant()?.0 {
                        0 => "ui-sans-serif,sans-serif",
                        1 => "ui-serif,serif",
                        _ => "ui-monospace,monospace",
                    };
                    format!("\"{name}\",{behind}")
                }
            };
            Some(("ff", digest(&stack), one("font-family", &stack)))
        }
        43 => spacing("fs", "font-size", TEXT_SIZE, first?),
        44 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [
                ("400", "regular"),
                ("500", "medium"),
                ("600", "semibold"),
                ("700", "bold"),
            ]
            .get(which)
            .copied()?;
            Some(("fw", key.into(), one("font-weight", css)))
        }
        45 => {
            let on = first?.as_bool()?;
            let css = if on { "italic" } else { "normal" };
            Some(("it", css.into(), one("font-style", css)))
        }
        46 => {
            let value = first?.as_float()?;
            let height = number(value)?;
            let css = if value < 0.0 { "0" } else { height.as_str() };
            Some(("lh", number_key(&height), one("line-height", css)))
        }
        47 => spacing("ls", "letter-spacing", SHIFT, first?),
        48 => {
            let (_, key) = align(first?)?;
            // Text has no leftover room to distribute, so every distribution
            // means justified.
            let css = match key {
                "start" | "center" | "end" => key,
                _ => "justify",
            };
            Some(("ta", key.into(), one("text-align", css)))
        }
        49 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [
                ("none", "aswritten"),
                ("uppercase", "upper"),
                ("lowercase", "lower"),
                ("capitalize", "capitalize"),
            ]
            .get(which)
            .copied()?;
            Some(("tc", key.into(), one("text-transform", css)))
        }
        50 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [
                ("none", "none"),
                ("underline", "underline"),
                ("line-through", "strike"),
            ]
            .get(which)
            .copied()?;
            Some(("tl", key.into(), one("text-decoration-line", css)))
        }
        51 => {
            let (which, _) = first?.as_variant()?;
            let css = ["wrap", "nowrap", "balance", "pretty"].get(which)?;
            Some(("tw", (*css).into(), one("text-wrap", css)))
        }
        52 => {
            let lines = first?.as_int()?;
            if lines <= 0 {
                return Some((
                    "trunc",
                    "0".into(),
                    one("-webkit-line-clamp", "none;overflow:visible"),
                ));
            }
            Some((
                "trunc",
                integer_key(lines),
                one(
                    "display",
                    &format!(
                        "-webkit-box;-webkit-box-orient:vertical;\
                         -webkit-line-clamp:{lines};overflow:hidden"
                    ),
                ),
            ))
        }

        // interaction
        53 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [
                ("auto", "default"),
                ("pointer", "pointer"),
                ("text", "text"),
                ("not-allowed", "notallowed"),
            ]
            .get(which)
            .copied()?;
            Some(("cur", key.into(), one("cursor", css)))
        }

        // lists
        54 => {
            let (which, _) = first?.as_variant()?;
            // The type, not the shorthand: the reset already cleared the
            // indent, and a marker asked for here must not put it back.
            //
            // A browser draws `::marker` only on `display:list-item`, and the
            // reset makes every item a flex box. So `::after` draws the
            // painter's marker instead, sized by its MARKER_DISC and MARKER_GAP.
            let blocks = match which {
                0 => vec![
                    ("", "list-style-type:none".into()),
                    (">*::after", "content:none".into()),
                ],
                1 => vec![
                    ("", "list-style-type:disc".into()),
                    (
                        ">*::after",
                        "content:\"\";position:absolute;top:calc(0.5lh - 0.175em);\
                         right:calc(100% + 0.4em);width:0.35em;height:0.35em;\
                         border-radius:9999px;background-color:currentColor;\
                         white-space:normal"
                            .into(),
                    ),
                ],
                2 => vec![
                    ("", "list-style-type:decimal;counter-reset:buri-item".into()),
                    (">*", "counter-increment:buri-item".into()),
                    (
                        ">*::after",
                        "content:counter(buri-item) \".\";position:absolute;top:0;\
                         right:calc(100% + 0.4em);width:auto;height:auto;\
                         border-radius:0;background-color:transparent;white-space:nowrap"
                            .into(),
                    ),
                ],
                _ => return None,
            };
            let key = *["none", "disc", "decimal"].get(which)?;
            Some(("lm", key.into(), blocks))
        }

        // out of the box the container put the child in
        55 => {
            let (property, edge) = edge_property("margin", first?)?;
            let value = args.get(1)?;
            let (_, key) = length(value, AS_WRITTEN)?;
            Some((
                "bleed",
                format!("{edge}-{key}"),
                one(&property, &outwards(value)?),
            ))
        }

        // transform
        56 => {
            let (x, x_key) = length(first?, SHIFT)?;
            let (y, y_key) = length(args.get(1)?, SHIFT)?;
            // A `-` separates the two keys, and no length's key holds one, so
            // the pair is injective the way each half is.
            Some((
                "tr",
                format!("{x_key}-{y_key}"),
                one("transform", &format!("translate({x},{y})")),
            ))
        }

        // what is painted outside the box, and what the pointer does with it
        57 => {
            let on = first?.as_bool()?;
            // `clip` rather than `hidden`: both stop the paint, and only
            // `hidden` also makes a scroll container a keyboard can land in.
            // `false` declares nothing, so it never cancels a `Scroll`.
            if !on {
                return Some(("clip", "visible".into(), Vec::new()));
            }
            Some(("clip", "clip".into(), one("overflow", "clip")))
        }
        58 => {
            let on = first?.as_bool()?;
            let css = if on { "none" } else { "auto" };
            Some(("pass", css.into(), one("pointer-events", css)))
        }
        // The blur that separates a modal's panel from the page behind it. Only
        // what is painted behind the box is blurred; the box paints over it.
        59 => {
            let (css, key) = length(first?, THICKNESS)?;
            Some((
                "bdblur",
                key,
                one("backdrop-filter", &format!("blur({css})")),
            ))
        }
        // The caret on its own, so a field with transparent text — the mirror a
        // syntax-highlighted `<input>` is drawn under — still has a visible one.
        // A colour like `Foreground`'s, which is the property that otherwise
        // reaches the caret.
        60 => {
            let (css, key) = colour(first?, digest)?;
            Some(("caret", key, one("caret-color", &css)))
        }
        // Out of sight, in the tree: the "sr-only" clip. A one-pixel box out of
        // the flow with its overflow clipped away, so the element paints
        // nothing and takes no space while its text stays for the accessible
        // name. The `--buri-visually-hidden` marker — a custom property a
        // browser ignores — is what tells the snapshot painter to paint nothing
        // rather than a clipped pixel (#188).
        61 => Some((
            "vh",
            "on".into(),
            vec![(
                "",
                "position:absolute;width:1px;height:1px;padding:0;margin:-1px;\
                 overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0;\
                 --buri-visually-hidden:1"
                    .to_owned(),
            )],
        )),
        // How the element moves. The keyframes are not here: `stylesheet`
        // writes each one once, beside the rules that run it, and guards those
        // rules by the reader's motion preference.
        STYLE_ANIMATION => {
            let (which, _) = first?.as_variant()?;
            let (key, css, _) = *ANIMATIONS.get(which)?;
            Some(("anim", key.into(), one("animation", css)))
        }
        // `!important`, so a removal beats a `Layout` written inline. `false`
        // writes nothing: it only stops a narrower removal (`removals`).
        STYLE_REMOVED => {
            if first?.as_bool()? {
                Some(("rm", "on".into(), one("display", "none!important")))
            } else {
                Some(("rm", "off".into(), Vec::new()))
            }
        }
        64 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [
                ("proportional-nums", "proportional"),
                ("tabular-nums", "tabular"),
            ]
            .get(which)
            .copied()?;
            Some(("fig", key.into(), one("font-variant-numeric", css)))
        }
        65 => {
            let (which, _) = first?.as_variant()?;
            let (css, key) = [("auto", "chain"), ("contain", "contain")]
                .get(which)
                .copied()?;
            Some(("overscroll", key.into(), one("overscroll-behavior", css)))
        }
        // Negative too: it places a box ahead of its siblings.
        66 => {
            let n = first?.as_int()?;
            Some(("order", integer_key(n), one("order", &n.to_string())))
        }
        // Placed in the room its pins face, and tried on the other side of
        // its anchor when it doesn't fit there.
        STYLE_FALLBACK => {
            let (which, _) = first?.as_variant()?;
            let (key, flips) = *FALLBACKS.get(which)?;
            let css = format!("{ANCHOR_ROOM};{ROOM_INSETS};position-try-fallbacks:{flips}");
            Some(("try", key.into(), vec![("", css)]))
        }
        STYLE_FIT_ROOM => {
            let (which, _) = first?.as_variant()?;
            let (key, room) = *ROOMS.get(which)?;
            let css = format!("{ANCHOR_ROOM};{ROOM_INSETS};{room}");
            Some(("room", key.into(), vec![("", css)]))
        }
        STYLE_SHIFT => {
            let (which, _) = first?.as_variant()?;
            let (key, css) = *SHIFTS.get(which)?;
            Some(("shift", key.into(), vec![("", css.to_owned())]))
        }
        _ => None,
    }
}

/// Each `Animation`, in declaration order: its class key, the `animation` it
/// lowers to, and the keyframes that animation names. `ui/node`'s `declare` and
/// `runtime.js`'s `$TREE_MOTION` write the same values.
///
/// `Pulse` is Tailwind's `animate-pulse`. `Spin` turns with `rotate` rather than
/// `transform`, so it composes with a `Translate` instead of replacing it.
const ANIMATIONS: [(&str, &str, &str); 2] = [
    (
        "pulse",
        "buri-pulse 2s cubic-bezier(0.4,0,0.6,1) infinite",
        "@keyframes buri-pulse{50%{opacity:0.5}}",
    ),
    (
        "spin",
        "buri-spin 1s linear infinite",
        "@keyframes buri-spin{to{rotate:360deg}}",
    ),
];

/// The query an animation rule sits inside, so a reader whose platform asks for
/// reduced motion sees the element still.
const MOTION_ALLOWED: &str = "@media (prefers-reduced-motion:no-preference)";

/// A bleed's length, as the margin it writes.
///
/// A bleed is a distance *outwards*, so the margin is its negation. Nothing
/// goes the other way: an inward margin is the space between things, which
/// belongs to the container, so a negative distance and `.Auto` — which is no
/// distance at all — both bleed nothing.
fn outwards(value: &Value) -> Option<String> {
    let (which, args) = value.as_variant()?;
    let out = |n: f64, unit: &str| -> Option<String> {
        let rendered = number(n)?;
        Some(if n > 0.0 {
            format!("-{rendered}{unit}")
        } else {
            "0px".to_owned()
        })
    };
    match which {
        0 => {
            let n = args.first()?.as_int()?;
            Some(if n > 0 {
                format!("-{n}px")
            } else {
                "0px".to_owned()
            })
        }
        1 => out(args.first()?.as_float()?, "rem"),
        2 => out(args.first()?.as_float()?, "em"),
        3 => out(args.first()?.as_float()?, "%"),
        4 => Some("0px".to_owned()),
        5 => Some("-100%".to_owned()),
        _ => None,
    }
}

/// A colour's alpha, where it has one. `Rgb`, `Transparent` and `Inherit` do
/// not, and a token's is decided by whatever theme is installed.
fn alpha_of(colour: &Value) -> Option<f64> {
    let (which, args) = colour.as_variant()?;
    match which {
        COLOR_RGBA => args.get(3)?.as_float(),
        COLOR_FADED => args.get(1)?.as_float(),
        _ => None,
    }
}

/// One `Shadow`, as the four lengths and the colour a `box-shadow` layer is:
/// `fit`ted, or as written.
fn shadow(value: &Value, fit: bool) -> Option<String> {
    let Value::Struct(fields) = value else {
        return None;
    };
    let len = |v: Option<&Value>, f: Fit| length(v?, if fit { f } else { AS_WRITTEN });
    let (x, _) = len(fields.first(), OFFSET)?;
    let (y, _) = len(fields.get(1), OFFSET)?;
    let (blur, _) = len(fields.get(2), THICKNESS)?;
    let (spread, _) = len(fields.get(3), OFFSET)?;
    let (colour, _) = colour(fields.get(4)?, digest)?;
    Some(format!("{x} {y} {blur} {spread} {colour}"))
}

/// A property whose only value is a `Length`.
fn spacing(
    abbreviation: &'static str,
    property: &str,
    fit: Fit,
    value: &Value,
) -> Option<Declaration> {
    let (css, key) = length(value, fit)?;
    Some((abbreviation, key, vec![("", format!("{property}:{css}"))]))
}

/// A property whose only value is a count, which is zero at least.
fn count(abbreviation: &'static str, property: &str, value: &Value) -> Option<Declaration> {
    let n = value.as_int()?;
    Some((
        abbreviation,
        integer_key(n),
        vec![("", format!("{property}:{}", n.max(0)))],
    ))
}

/// One logical edge, as the CSS property it names under a prefix.
fn edge_property(prefix: &str, value: &Value) -> Option<(String, &'static str)> {
    let (which, _) = value.as_variant()?;
    let (suffix, key) = [
        ("block-start", "top"),
        ("block-end", "bottom"),
        ("inline-start", "start"),
        ("inline-end", "end"),
    ]
    .get(which)
    .copied()?;
    Some((format!("{prefix}-{suffix}"), key))
}

/// One logical corner, as the CSS radius property it names.
///
/// CSS spells a corner as the two logical edges that meet at it, block edge
/// first: `border-start-end-radius` is the top edge's end. `Corner` says the
/// same thing in the same order, so this is a rename rather than a mapping.
fn corner_property(value: &Value) -> Option<(&'static str, &'static str)> {
    let (which, _) = value.as_variant()?;
    [
        ("border-start-start-radius", "topstart"),
        ("border-start-end-radius", "topend"),
        ("border-end-start-radius", "bottomstart"),
        ("border-end-end-radius", "bottomend"),
    ]
    .get(which)
    .copied()
}

/// A `Length` as the radius it names.
///
/// `.Full` is a pill on every box — `9999px`, the way Tailwind's `rounded-full`
/// is — rather than the `100%` a length would otherwise lower to. A percentage
/// radius resolves per axis, so `100%` is an ellipse of the box on anything not
/// square, which is never what a caller reaching for a pill means. Every other
/// length is the radius it is, so `Percent(50)` stays the ellipse for a caller
/// who wants one.
fn radius_length(value: &Value) -> Option<(String, String)> {
    if value.as_variant()?.0 == 5 {
        return Some(("9999px".into(), "full".into()));
    }
    length(value, SPACE)
}

/// What a property writes for a length it can't take.
///
/// A browser drops an invalid declaration in a class, so an earlier rule
/// applies, but resets the property when it reads one from a `var()`. So every
/// path writes the nearest value the property takes instead: `ui/node`'s
/// `fitCss` and `runtime.js`'s `$tree_fit` write the same.
#[derive(Clone, Copy)]
struct Fit {
    /// A negative length is `0px`.
    floor: bool,
    /// What `.Auto` writes.
    auto: &'static str,
    /// A percentage and `.Full` are `0px`: the property takes no share of
    /// anything.
    absolute: bool,
}

/// Gaps, padding and radii.
const SPACE: Fit = Fit {
    floor: true,
    auto: "0px",
    absolute: false,
};
/// Widths, heights, their minimums and fixed grid tracks.
const SIZE: Fit = Fit {
    floor: true,
    auto: "auto",
    absolute: false,
};
/// Maximum widths and heights: `.Auto` is no limit.
const LIMIT: Fit = Fit {
    floor: true,
    auto: "none",
    absolute: false,
};
/// A text size: `.Auto` is the size the text inherits.
const TEXT_SIZE: Fit = Fit {
    floor: true,
    auto: "1em",
    absolute: false,
};
/// Translates and letter spacing, which go either way.
const SHIFT: Fit = Fit {
    floor: false,
    auto: "0px",
    absolute: false,
};
/// A shadow's offsets and spread.
const OFFSET: Fit = Fit {
    floor: false,
    auto: "0px",
    absolute: true,
};
/// Border widths and blur radii.
const THICKNESS: Fit = Fit {
    floor: true,
    auto: "0px",
    absolute: true,
};

/// A length as written: what `classify` names, and what a value that isn't a
/// style writes.
const AS_WRITTEN: Fit = Fit {
    floor: false,
    auto: "auto",
    absolute: false,
};

/// A `Length` as `fit` writes it, and its key. The key is the length's as
/// written, the one `classify` names.
fn length(value: &Value, fit: Fit) -> Option<(String, String)> {
    let (which, args) = value.as_variant()?;
    let zero = || String::from("0px");
    match which {
        0 => {
            let n = args.first()?.as_int()?;
            let css = if fit.floor && n < 0 {
                zero()
            } else {
                format!("{n}px")
            };
            Some((css, integer_key(n)))
        }
        1..=3 => {
            let v = args.first()?.as_float()?;
            let n = number(v)?;
            let (unit, prefix) = match which {
                1 => ("rem", "r"),
                2 => ("em", "e"),
                _ => ("%", "pc"),
            };
            let key = format!("{prefix}{}", number_key(&n));
            if (fit.floor && v < 0.0) || (which == 3 && fit.absolute) {
                Some((zero(), key))
            } else {
                Some((format!("{n}{unit}"), key))
            }
        }
        4 => Some((fit.auto.into(), "auto".into())),
        5 if fit.absolute => Some((zero(), "full".into())),
        5 => Some(("100%".into(), "full".into())),
        _ => None,
    }
}

fn colour(value: &Value, digest: Digest) -> Option<(String, String)> {
    let (which, args) = value.as_variant()?;
    let channel = |v: Option<&Value>| -> Option<u8> { u8::try_from(v?.as_int()?).ok() };
    match which {
        0 => {
            let (r, g, b) = (
                channel(args.first())?,
                channel(args.get(1))?,
                channel(args.get(2))?,
            );
            Some((
                format!("rgb({r},{g},{b})"),
                format!("{r:02x}{g:02x}{b:02x}"),
            ))
        }
        1 => {
            let (r, g, b) = (
                channel(args.first())?,
                channel(args.get(1))?,
                channel(args.get(2))?,
            );
            let a = number(args.get(3)?.as_float()?)?;
            Some((
                format!("rgba({r},{g},{b},{a})"),
                format!("{r:02x}{g:02x}{b:02x}a{}", number_key(&a)),
            ))
        }
        // A design token. It lowers to a custom property rather than to a
        // colour, which is the whole of what makes a theme cost nothing: the
        // class is decided here, at compile time, and installing or switching a
        // theme only ever changes what `var(--cardlib-surface)` reads as.
        2 => {
            let Value::Struct(parts) = args.first()? else {
                return None;
            };
            let namespace = parts.first()?.as_str()?;
            let name = parts.get(1)?.as_str()?;
            Some((
                format!("var(--{namespace}-{name})"),
                token_key(namespace, name, digest),
            ))
        }
        3 => Some(("transparent".into(), "none".into())),
        4 => Some(("inherit".into(), "inherit".into())),
        // A token, faded. Blending it here is impossible — nothing knows what
        // a token is worth until a theme is installed — so the token stays a
        // token inside a `color-mix` and follows the theme like any `var()`.
        5 => {
            let Value::Struct(parts) = args.first()? else {
                return None;
            };
            let namespace = parts.first()?.as_str()?;
            let name = parts.get(1)?.as_str()?;
            let a = number(args.get(1)?.as_float()?)?;
            // `color-mix` takes no share outside 0% to 100%.
            let percent = number(args.get(1)?.as_float()?.clamp(0.0, 1.0) * 100.0)?;
            Some((
                format!("color-mix(in srgb,var(--{namespace}-{name}) {percent}%,transparent)"),
                format!("{}a{}", token_key(namespace, name, digest), number_key(&a)),
            ))
        }
        _ => None,
    }
}

/// A token reference as a class-name fragment.
///
/// A namespace and a name that are plain letters and digits become part of the
/// class, so that `.bg-t_cardlib_surface` says what it is on sight. Anything
/// else falls back to a digest of the pair, because a class name has a smaller
/// alphabet than a string does and two different tokens must never be handed
/// one class. The separator is a byte no Buri identifier holds, so the digest
/// cannot be made to collide by choosing names that run together.
fn token_key(namespace: &str, name: &str, digest: Digest) -> String {
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric());
    if plain(namespace) && plain(name) {
        format!("t_{namespace}_{name}")
    } else {
        format!("t_{}", digest(&format!("{namespace}\u{1}{name}")))
    }
}

fn align(value: &Value) -> Option<(&'static str, &'static str)> {
    let (which, _) = value.as_variant()?;
    [
        ("flex-start", "start"),
        ("center", "center"),
        ("flex-end", "end"),
        ("stretch", "stretch"),
        ("space-between", "between"),
        ("space-around", "around"),
        ("space-evenly", "evenly"),
    ]
    .get(which)
    .copied()
}

/// The cross-axis reading of an `Align`, for `AlignCross` and `AlignSelf`.
///
/// The three distributions — `space-between`, `space-around`, `space-evenly` —
/// have no cross-axis meaning: `align-items:space-between` is not a legal
/// declaration, so a browser drops it and `align-items` stays `normal`, which
/// for a flex container is stretch. The extractor writes the stretch a browser
/// lands on rather than a declaration a browser will throw away, so the sheet,
/// the scene document and the painter all agree by construction. The four that
/// do have a cross-axis meaning are themselves.
fn cross_align(value: &Value) -> Option<(&'static str, &'static str)> {
    match align(value)? {
        ("space-between" | "space-around" | "space-evenly", _) => Some(("stretch", "stretch")),
        pair => Some(pair),
    }
}

/// One grid track, `fit`ted or as written.
fn track_value(value: &Value, fit: bool) -> Option<String> {
    let (which, args) = value.as_variant()?;
    match which {
        0 => {
            let n = args.first()?.as_int()?;
            Some(format!("{}fr", if fit { n.max(0) } else { n }))
        }
        1 => Some(length(args.first()?, if fit { SIZE } else { AS_WRITTEN })?.0),
        _ => Some("auto".into()),
    }
}

/// A float, rendered the one way this compiler renders one.
///
/// Not finite means not foldable: there is no CSS for a NaN, and picking one
/// would be inventing a value the program did not write.
fn number(v: f64) -> Option<String> {
    v.is_finite().then(|| format!("{v}"))
}

/// A rendered number as a class-name fragment: a decimal point is not legal in
/// a class name unescaped, and a minus sign reads as a range.
fn number_key(rendered: &str) -> String {
    rendered.replace('.', "_").replace('-', "n")
}

fn integer_key(n: i128) -> String {
    if n < 0 {
        format!("n{}", n.unsigned_abs())
    } else {
        format!("{n}")
    }
}

/// Eight hex digits of the declaration, for a value with no bounded spelling.
fn digest(text: &str) -> String {
    let full = crate::build::sha256::hash_bytes(text.as_bytes());
    full.get(..8).unwrap_or(&full).to_string()
}

/// What `ui/style` names a digested value by, since it has no hash of its own:
/// the text, behind a `#` no class holds.
fn preimage(text: &str) -> String {
    format!("#{text}")
}

// ---------------------------------------------------------------------------
// Walking
// ---------------------------------------------------------------------------

/// The `ui` types a walk over a program reads, each `None` where the
/// compilation did not load it.
#[derive(Clone, Copy)]
pub struct UiTypes {
    pub style: Option<TyConId>,
    pub theme: Option<TyConId>,
    pub node: Option<TyConId>,
    pub role: Option<TyConId>,
}

/// What a walk over the functions a program kept found out about its user
/// interface.
#[derive(Default)]
pub struct Reached {
    /// The classes the program's already-extracted styles name, so that the
    /// stylesheet holds the rules a program reaches and no others.
    pub classes: HashSet<String>,
    /// Whether any style in the program can reach the **inline tier** — the
    /// run-time lowering of one property to a `style=` declaration, which the
    /// runtime spells `$tree_declare` and which is a few KB of an artifact.
    ///
    /// True for a `Computed`, whose list is built per run and so cannot be
    /// extracted, and for any bare property left standing: extraction rewrites
    /// a style a node is given and it could evaluate *in place* into an
    /// `Extracted`, so a property variant that survives to here is one no node
    /// is given, or one the compiler could not fold and which degrades to
    /// inline rather than failing.
    ///
    /// An over-approximation is safe and an under-approximation is not, so the
    /// question is asked of the tags rather than of what a tag might hold: a
    /// property inside a `Computed`'s closure is one of these too, and counting
    /// it twice costs nothing. Complete because a `Style` has no constructor
    /// but an enum literal — a value reaching a `Computed` from anywhere at all
    /// was written down somewhere in the program.
    pub inline: bool,
    /// Whether an `Animation` is among those, asked the same way. Only then
    /// does the inline lowering need to know one.
    pub inline_animations: bool,
    /// Whether the program builds a `ui/theme` `Theme`.
    ///
    /// Asked the way [`Reached::inline`] is: a `Theme` is an opaque struct
    /// with a private field, wrapping a private enum, and the only two
    /// literals of it are written inside `themed` and `switching`. A program
    /// that monomorphized neither can hand `mount` nothing but an empty list,
    /// and the whole theme half of the runtime — resolution, rendering, the
    /// `:root` block, the switch's computation — is unreachable.
    pub themes: bool,
    /// Whether the program can build an icon.
    ///
    /// Asked the way `themes` is, and for the same reason: the renderer
    /// reaches `$tree_icon` through a hole rather than by name, so the parser
    /// and the two allow lists — 2.5 KB of them — ship only in an artifact
    /// that has artwork in it. `NodeKind` is `ui/node`'s private enum, so a
    /// literal of it was written inside that module's own constructors and
    /// nowhere else.
    pub icons: bool,
    /// Which elements a browser paints something on the program builds, which
    /// is which reset rules the sheet opens with.
    pub reset: Reset,
}

/// Reads an expression and everything under it into `out`: the styles it
/// names, and whether it builds a theme, an icon, or which elements.
///
/// Read after monomorphization, over the functions a program actually kept.
/// One walk for every question, each asked only of a type the compilation
/// loaded, so a program that is not a user interface finds nothing.
///
/// A style left standing as a value, which [`run`] noted in `sources`, counts
/// as the classes it stands for. A call to a `classify` in `unchecked` is told
/// the compiler did not see every value it can be given, so a build that is
/// not a test's never stops on one.
pub fn survey(
    e: &mut typed::Expr,
    ui: UiTypes,
    sources: &Sources,
    unchecked: &[FuncIdx],
    out: &mut Reached,
) {
    if let Some(classes) = sources.get(&e.span) {
        out.classes.extend(classes.iter().cloned());
        return;
    }
    match &mut e.kind {
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            if Some(*con) == ui.style {
                collect(variant.index(), args, out);
            }
            if let Some(node_con) = ui.node {
                out.icons |= *con == node_con && variant.index() == NODE_ICON;
                reset_in(*con, variant.index(), node_con, ui.role, &mut out.reset);
            }
        }
        ExprKind::StructLit { con, .. } if Some(*con) == ui.theme => out.themes = true,
        ExprKind::CallFunc { func: f, args } => {
            // `classify` takes the style, the names, strictness and `make`.
            if let (true, [_, _, strict, _]) = (unchecked.contains(f), args.as_mut_slice()) {
                strict.kind = ExprKind::Bool(false);
            }
        }
        _ => {}
    }
    typed::children_mut(e, &mut |child| survey(child, ui, sources, unchecked, out));
}

/// The styles one `Style` literal names, gathered for [`Reached`].
fn collect(variant: usize, args: &[typed::Expr], out: &mut Reached) {
    match variant {
        STYLE_EXTRACTED => {
            // `Extracted(Classes([(slot, class), …]))`: one field, and
            // the list is inside it.
            let list = match args.first() {
                Some(typed::Expr {
                    kind: ExprKind::StructLit { fields, .. },
                    ..
                }) => fields.first(),
                _ => None,
            };
            if let Some(typed::Expr {
                kind: ExprKind::Array { elems: items, .. },
                ..
            }) = list
            {
                // A `Classes` literal is the extractor's: a program cannot
                // write one, its field being private.
                // Each item is a `(slot, class)` pair.
                let classes = items.iter().filter_map(|item| match &item.kind {
                    ExprKind::Tuple(pair) => match pair.as_slice() {
                        [_, typed::Expr {
                            kind: ExprKind::Str(class),
                            ..
                        }] => Some(class.to_string()),
                        _ => None,
                    },
                    _ => None,
                });
                out.classes.extend(classes);
            }
        }
        // `Group` is transparent and `When` holds two lists that were
        // extracted like any other; neither is a property of its own.
        // `On` and `At` exist only in the stylesheet: one a node is given is
        // extracted, or goes through `classify`, which makes it classes.
        STYLE_GROUP | STYLE_WHEN | STYLE_ON | STYLE_AT => {}
        other => {
            out.inline = true;
            out.inline_animations |= other == STYLE_ANIMATION;
            // A dynamic value that lowers to a variable-backed rule
            // (#195) names that rule's class here, so the sheet keeps it
            // the way it keeps a class an `Extracted` pair names.
            out.classes
                .extend(variable_rules(other).into_iter().map(|rule| rule.class));
            // A property of a few values takes the class of whichever it
            // holds, so the sheet keeps them all.
            out.classes
                .extend(every_value(other).into_iter().map(|(atom, _)| atom.class));
        }
    }
}
