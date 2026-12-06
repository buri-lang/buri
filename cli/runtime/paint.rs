//! The painter: a scene document and a stylesheet in, PNG bytes out.
//!
//! ```text
//! buri-scene 1
//! viewport 800 fit
//! e 0 class:p-8 bg-slate;background-color:rgb(255,255,255)
//! e 1 font-size:20px
//! t 2 Ada
//! ```
//!
//! [`render`] answers the PNG of that tree. [`diff`] compares two PNGs and
//! answers the picture of where they disagree. `buri test` calls both, through
//! `snapshot.rs`, and never sees a window or a browser.
//!
//! # How large the picture is
//!
//! **Across is stated and down is what the paint came to.** The viewport line
//! carries the page's inline size — 800 unless the suite asked for another one
//! — and that number is a viewport width in the sense every layout engine
//! means: percentages and `@media` breakpoints resolve against it
//! ([`resolve`]), so it may not depend on what the tree turned out to hold.
//!
//! The height is the word `fit`, and the page is then the flow's own painted
//! extent: the lowest pixel a box, a shadow's blur or a translate puts down,
//! never less than one line ([`SHORTEST`]) so that a tree drawing nothing
//! still has a picture. The canvas grows *across* too, but only where paint
//! ran past the page — a dock pinned wider than it, a bleed, a translate off
//! the edge — and the layout is never re-run against the wider number. So
//! nothing a scene draws is cut off, and a picture of a small component is the
//! size of the component.
//!
//! Two shapes are measured by rule rather than by their content, and both
//! rules are what a browser does:
//!
//! * **A `position: fixed` box is measured against the page**, which is the
//!   inline size across and the *flow's* height down. It is added after that
//!   height has settled, so a dock pinned to the bottom lands on the last row
//!   of the tree and a pin can never decide the height it is pinned to. Where
//!   the pinned box itself runs past the page, the canvas grows to hold it and
//!   the pin stays where the page put it.
//! * **A `Clip` or a `Scroll` is measured at its own box.** Any `overflow` but
//!   `visible` cuts what is under it, and the page is measured on what is
//!   left: a scroll container five hundred pixels deep inside a forty-pixel
//!   box is a forty-pixel box on the page, because forty pixels is all of it
//!   that is ever painted.
//!
//! A height written as a number instead is exactly the page, and nothing about
//! it grows. `describe` never writes one; the painter's own tests do, and it
//! is what a canvas of a stated size means.
//!
//! # The one thing this file is for
//!
//! **The same scene must produce the same bytes on Linux and on macOS.** A
//! snapshot that drifts by one grey pixel between two developers' laptops is
//! not a test, it is a nuisance, so every choice below is the one that removes
//! a source of divergence:
//!
//! * The fonts are bundled and nothing else is ever loaded. No system font
//!   enumeration, no fontconfig, no locale — [`font_system`] builds an empty
//!   `fontdb` and hands it three faces.
//! * Hinting is off in both places it can be on: `Hinting::Disabled` for
//!   layout, `CacheKeyFlags::DISABLE_HINTING` for the rasterizer. A hinted
//!   glyph is a glyph whose outline depends on the grid it was fitted to.
//! * **Layout rounds in exactly one place**, [`px`], and it rounds the
//!   *absolute* edge of a box. `taffy` computes in `f32` and its own rounding
//!   is turned off, so no number is rounded twice and no box is ever a pixel
//!   wider than the gap it was given.
//! * The PNG is written here, by [`encode`] — one fixed row filter, a
//!   fixed-Huffman deflate over a fixed-distance match finder, and a
//!   hand-rolled CRC-32 and Adler-32. Two zlib versions cannot disagree about a
//!   byte that no zlib produced.
//! * Nothing in the output path iterates a hash map.
//!
//! # Why the encoder looks the way it does
//!
//! The determinism above is the *reason* the encoder is hand-rolled; **speed**
//! is why it is shaped the way it is now. Encoding was four fifths of a paint —
//! trialling five row filters a row and walking a hundred-deep hash chain a
//! position — for compression a snapshot does not need, on a file no one waits
//! to download. So two things changed, and both keep the byte-for-byte
//! determinism a golden rests on:
//!
//! * **One row filter, `Up`, every row** ([`filter_rows`]) rather than the
//!   cheapest of five. A flat UI on a white page filters to runs of zeroes
//!   under `Up`, which is what the next stage wants; there is no per-row
//!   heuristic to compute and no tie to break.
//! * **A fixed-distance match finder** ([`longest_match`]) rather than a hash
//!   chain: three distances — 1, one pixel (4 bytes), and the row stride — cover
//!   the run-length, pixel-repeat and vertical-repeat that a filtered raster is
//!   almost entirely made of, at a handful of comparisons a position and no
//!   allocation. It is the shape `fdeflate` and `fpnge` use for the same reason.
//!
//! The cost is a slightly larger `IDAT` — a snapshot is a few kilobytes either
//! way — and a snapshot *records* faster and, because [`raster`] lets the
//! compare path skip the encoder entirely, *compares* without touching it at
//! all. [`crc32`] is table-driven for the same reason: the encoder still runs
//! when a golden is recorded or a diff is drawn, and a byte a step beats a bit
//! a step over a whole `IDAT`.
//!
//! # What it paints, and what it does not
//!
//! The properties [`apply`] names, and no others: flexbox and grid, padding,
//! the outward margin a `Bleed` writes, sizing, background, border, radius,
//! shadow, the backdrop blur a scrim casts, opacity, the text properties, and
//! the one transform the vocabulary has — a translate. They are the same CSS
//! `semantics::styles::declaration`
//! writes into the stylesheet and `$tree_declare` writes inline, so a style
//! that folded and one that did not paint alike. Anything else parses and is
//! ignored, which is what lets the vocabulary grow without breaking a scene.
//!
//! A margin is negative wherever the vocabulary wrote one, so boxes overlap:
//! the child reaches back over its parent's padding, or a sibling over the one
//! before it. [`Painter::draw`] walks children in document order, so the later
//! one is painted over the earlier one — which is what the page does with the
//! same markup.
//!
//! A translate is the other way a box leaves where it was put, and the two are
//! not the same: a margin is read by the layout and moves everything after it,
//! while a translate is applied to the box after the layout has finished and
//! moves nothing else at all.
//!
//! A border is four widths and four styles and a radius is four corners, so a
//! rule may name one edge or one corner as well as the whole box. Four equal
//! edges are one stroke around the box; anything else is the ring between the
//! border box and the padding box, which [`stroke_edges`] draws and which is
//! exact here because a border's colour is whole-box.
//!
//! An `e` line may also carry `field:<kind>`, which says what an input accepts:
//! the `type` its markup carries, or `multiline` for the `textarea` that has
//! none. Three of the seven paint differently, and they are the three a browser
//! draws differently under this stylesheet's reset. A **password's value is
//! never painted** — one `•` per character, the way `<input type="password">`
//! is drawn, so a golden holds the width of the secret and none of it. And only
//! `multiline` wraps, because an `<input>` is one line whatever is typed into
//! it.
//!
//! The third is `range`, which carries `range:<min> <max> <value>` beside its
//! kind and no run of text under it: a browser draws a slider and never the
//! number behind one. It paints a bar a quarter of the box's height across the
//! middle, and a round thumb one line across whose centre runs between half a
//! thumb inside either end — the same two shapes, at the same sizes, that the
//! sheet's reset paints with a gradient and a `::-webkit-slider-thumb`. The
//! track is two colours: the run up to the thumb is the element's `Foreground`
//! and the remainder is its `Background`, so a slider shows how far along it is
//! and not only where its knob sits; the thumb is the `Foreground`. The value
//! is sanitized the way HTML says a `value` attribute is: clamped into the
//! bounds, and the middle when it is not a number at all.
//!
//! An `e` line may also carry `placeholder:<hint>`, which is the sample value
//! a field shows inside its own box. It is drawn by the run under the input
//! and **only while that run is empty** — a browser keeps the attribute and
//! stops drawing it the moment there is a value, so a box that is cleared
//! shows the hint again. It is painted in the element's own foreground at
//! [`PLACEHOLDER_FADE`], which is the fraction the sheet's `::placeholder`
//! rule writes; and it is never masked, because a browser draws a password's
//! placeholder as it was written and bullets only what was typed.
//!
//! An `e` line may also carry `icon:<artwork>`, which makes the box a drawing
//! written into the scene itself. Its `currentColor` is the colour the element
//! paints in, so an icon follows the `Foreground` around it and turns over
//! between themes — which an `image` cannot, its source being a document of its
//! own, where `currentColor` is black whatever the page says. For the same
//! reason a `var()` in it is worth what the themes say.
//!
//! An `e` line may also carry `mark:<shape>`, which makes the box a mark a
//! widget draws for itself rather than a container: `thumb`, the disc a switch
//! moves from one end of its track to the other; `tick`, the stroke a checkbox
//! holds when it is on; and `dot`, the disc a checked radio holds, in a box the
//! scene sized to half the control. None is a box, which is why none is a
//! `ui/style` property — there is no radius that makes a tick and no background
//! that draws one. Each takes the element's own **foreground**, so the colour
//! that paints the mark is the colour that paints the text beside it, and each
//! is drawn inside whatever box the layout gave the line. The sheet's reset
//! draws the tick and the dot on `input[type=checkbox]::before` and
//! `input[type=radio]:checked::before`.
//!
//! An `e` line may also carry `image:<source>`, which makes the box a picture
//! rather than a container. **The painter loads nothing** — no network, no
//! disk — so the only source it can read is a `data:` URI, and [`image`] is
//! what reads one: any PNG, and enough SVG to draw an icon. Every other source
//! — an `http` URL, a path, an interlaced PNG, a media type that module does
//! not decode — paints a **placeholder**: a framed grey box at the size the
//! scene declared for it, or filling the box around it when the scene declared
//! none. A picture that is not there is better shown as a box than as nothing,
//! which is what an image with no source used to be.
//!
//! An `e` line may also carry what the element answers about its own state.
//! Four of the six pseudo-classes are things a pointer or a keyboard does, and
//! the request's `state` names one of those for the whole scene. The other two
//! are the tree's own, and a widget writes its answer down.
//! `checked:<true|false>` is a toggle's value: a rule scoped to `:checked`
//! reaches that box when the value says so and never otherwise, which is what
//! lets one page hold a toggle that is on and one that is off.
//! `disabled:true` is a control whose flag is set, and it only ever adds — a
//! scene with no `disabled:` on it still answers a `disabled` request the way
//! it always did. `focused:<true|false>` is a control bound to a `hasFocus`
//! signal, and like `checked:` it is the answer: a page holds one field with
//! the focus and one without, and only the first paints its ring.
//!
//! The sheet is read as class rules, plus **one shape of descendant rule**:
//! `.<class>>*`, which is what `Layout(.Layers)` is written as. Every child of
//! an element carrying the class takes the rule's declarations, so
//! `.lay-layers>*{grid-area:1/1}` puts all of a layer stack's children in the
//! same grid cell rather than in a column of their own rows.
//!
//! Two deliberate simplifications, each visible in a snapshot:
//!
//! * An element with no `display` lays out as a column of its children, which
//!   is `Layout`'s documented default and what the sheet's own reset gives a
//!   container in a browser.
//! * `list-style-type` is drawn by the element that carries it, beside each of
//!   its own boxes, rather than inherited down to whatever a browser calls a
//!   list item. The sheet's `.lm-*>*::after` rules draw the same marks in a
//!   browser; a list nested inside one carries its own.
//!
//! `opacity` fades an element as one picture, the way a browser composites a
//! group. The element and everything it holds are painted onto a layer at full
//! strength, and the layer is laid on the page at the opacity, so two
//! overlapping children of a half-faded stack read as one grey; fading each
//! child on its own would darken where they overlap. The layer holds what the
//! element's stacking context holds, its pinned and fixed descendants and its
//! list marks included, and a backdrop blur on the element reads the page
//! under the layer.
//!
//! `position: fixed` is honoured the way the page does it: the element leaves
//! the flow, is laid out against the **page** rather than against whatever it
//! was written inside, and escapes every ancestor's clip. Which page that is,
//! on a picture whose height nobody stated, is written above. Inside a
//! translated or backdrop-blurred box it is laid out against the nearest such
//! box instead, as in a browser.
//!
//! **Boxes paint in a browser's order** (CSS 2.1 Appendix E). A stacking
//! context paints its own box, then its flow in tree order, then its
//! positioned boxes and the stacking contexts inside it in tree order, then
//! those with a `z-index` above zero, lowest first. A fixed box is one more of
//! these, so a box pinned after it covers it. A box pinned inside a pinned box
//! belongs to the same context as its wrapper and paints right after it, before
//! the wrapper's later siblings (#347). An open dialog's scrim says it is in
//! the top layer, and so does a box placed against an anchor
//! (`position-anchor`, which `Position(.PinAnchor)` and a tooltip's bubble
//! write): they paint after the whole page, in tree order (#351).
//!
//! A run of text answers all three intrinsic-width questions a layout engine
//! asks it, so `grid-template-columns: 1fr 2fr` divides the room the other
//! tracks left the way a browser divides it rather than sizing each track to
//! its own sentence. [`paint_with`]'s measure closure is where the three are
//! told apart.
//!
//! `box-shadow`'s blur is three integer box passes over a coverage mask, which
//! is what the SVG filter specification writes down for a Gaussian and what a
//! browser does for a shadow; a `backdrop-filter: blur` runs the same passes
//! over the page already painted behind the box, clipped to the box; any
//! `overflow` but `visible` — the `clip` a
//! `Clip` writes and the `auto` a `Scroll` writes alike — clips to the box's
//! own rounded shape, which is what lets a card cut a full-bleed child to its
//! corners. Both are stated at [`blur`] and [`intersect`]. A pinned box is
//! cut where the box it is measured from is cut, and not by a clipping box
//! between the two, as in a browser.
//!
//! # Errors
//!
//! [`render`] never panics. Every refusal is one sentence naming what it could
//! not read.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here is pixel geometry and colour: coordinates clamped to the canvas, \
              8-bit channels widened before they multiply, and row offsets inside a mask sized for \
              them"
)]

use std::borrow::Cow;
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, CacheKey, CacheKeyFlags, Command, Family, Feature, FeatureTag, FontFeatures,
    FontSystem, Hinting, Metrics, Shaping, SwashCache, Weight, Wrap, fontdb,
};
use taffy::prelude::*;
use taffy::{Overflow, Point, TaffyTree, compute_leaf_layout};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, LineCap, LineJoin, Mask, Paint, PathBuilder, Pixmap,
    PixmapPaint, PremultipliedColorU8, Stroke, StrokeDash, Transform,
};

/// What an image source paints: the PNG reader, the SVG subset, and the rule
/// that sizes both. A child module rather than a sibling so that it can reach
/// the painter's own box, blending and deflate tables.
#[path = "image.rs"]
mod image;

#[cfg(test)]
use image::decode;
use image::{Picture, pixel_bytes};

// ---------------------------------------------------------------------------
// The bundled family
// ---------------------------------------------------------------------------

/// The proportional family the painter draws with. Every `font-family` but
/// `monospace` resolves to it — `ui-serif` included — because a face this
/// archive does not carry is a face no snapshot may depend on.
const FAMILY: &str = "Roboto";

/// The fixed-pitch family, for a `font-family` a browser sets in a monospace
/// face — `FontFamily(.Mono)`, whose stylesheet declaration names `monospace`.
/// A code box, a diff, a log, a table of amounts or a keyboard shortcut lines
/// up on a constant advance, and a golden of any of them is a picture of a
/// thing the reader never sees unless the painter has the face too (#173).
///
/// **It lives in its own [`FontSystem`], never in the proportional one.** A
/// fixed-pitch face put in the shared database would compete with [`FALLBACK`]
/// for the scripts they both cover — Cyrillic, combining marks — and
/// `cosmic_text`'s fallback tries every face in the database, so the tie would
/// resolve one way on macOS and another on Linux and a golden with no
/// monospace in it (the Cyrillic `снимок`) would move between hosts. Kept
/// apart, the proportional path is byte-for-byte what it was, and monospace
/// text is set in this face.
const MONO_FAMILY: &str = "DejaVu Sans Mono";

/// Roboto, Latin subset, under the SIL Open Font License — `fonts/LICENSE`.
const REGULAR: &[u8] = include_bytes!("fonts/Roboto-Regular.ttf");
const BOLD: &[u8] = include_bytes!("fonts/Roboto-Bold.ttf");
const ITALIC: &[u8] = include_bytes!("fonts/Roboto-Italic.ttf");

/// DejaVu Sans Mono, under the DejaVu Fonts License — the same permissive
/// licence as the fallback face below, so `fonts/DejaVu-LICENSE` covers both.
/// A single fixed-pitch weight: a snapshot's monospace text is set in one
/// face, and a bold or an italic run of it falls back to synthesising from
/// this the way the proportional bold and italic do not have to.
const MONO: &[u8] = include_bytes!("fonts/DejaVuSansMono.ttf");

/// DejaVu Sans, under the DejaVu Fonts License (a permissive, Bitstream Vera
/// derivative) — `fonts/DejaVu-LICENSE`. Broad Unicode coverage in one face:
/// Latin, Greek, Cyrillic, the arrows, the Geometric Shapes, the Dingbats'
/// check marks, and the mathematical operators, which is what a snapshot needs a
/// fallback for.
const FALLBACK: &[u8] = include_bytes!("fonts/DejaVuSans.ttf");

/// One rem, always. A snapshot has no reader preference to follow.
const REM: f32 = 16.0;

/// The font size an element inherits when nothing set one.
const ROOT_FONT_SIZE: f32 = 16.0;

/// `line-height: normal`, as a multiple of the font size.
const NORMAL_LINE_HEIGHT: f32 = 1.2;

/// The shortest page a `fit` scene is painted on: one line at the root's own
/// size. A tree that draws nothing still gets a picture, and a canvas of no
/// height is not an image at all.
const SHORTEST: f32 = ROOT_FONT_SIZE * NORMAL_LINE_HEIGHT;

/// A list marker's distance from the item it marks, and a disc's diameter,
/// both as a multiple of the item's font size. What a browser draws.
const MARKER_GAP: f32 = 0.4;
const MARKER_DISC: f32 = 0.35;

/// A slider's bar, as a fraction of the control's height. The sheet paints the
/// same one with `background-size: 100% 25%`.
const TRACK_HEIGHT: f32 = 0.25;

/// How much of the element's own foreground a hint is painted at. The sheet
/// writes the same number into its `::placeholder` rule, because a browser's
/// own placeholder colour differs by engine and neither is one a golden may
/// rest on.
const PLACEHOLDER_FADE: f32 = 0.5;

/// The largest viewport the painter will allocate a canvas for.
const MAX_VIEWPORT: u32 = 8192;

/// The device pixels a snapshot paints per CSS pixel. The layout runs in CSS
/// pixels — an 800-wide page is 800 wide to `taffy` — and the raster is this
/// many times larger, so an 800-CSS-px page is a 1600px PNG. A browser paints
/// the same page the same way at `devicePixelRatio` 2, and the goldens are then
/// crisp on a high-DPI display rather than a 1x picture the viewer blurs up.
///
/// Vectors stay crisp because the paths are built in CSS pixels and drawn
/// through [`to_device`] — `tiny_skia` rasterizes the transformed path at the
/// target resolution — and box edges, rounded here to whole CSS pixels, land on
/// even device pixels. Text stays crisp because it is *rasterized* at the CSS
/// size times this, not a 1x glyph bitmap scaled up: [`Painter::text`] shapes
/// with the font size and the wrapping width both multiplied through.
const DEVICE_SCALE: f32 = 2.0;

/// The transform every vector fill and stroke is drawn through: the paths are
/// built in CSS pixels and this maps them to the device pixels the canvas is
/// sized in.
fn to_device() -> Transform {
    Transform::from_scale(DEVICE_SCALE, DEVICE_SCALE)
}

// ---------------------------------------------------------------------------
// The public surface
// ---------------------------------------------------------------------------

/// What to paint.
pub struct Request<'a> {
    pub scene: &'a str,
    pub stylesheet: &'a str,
    /// "rest", "hover", "focus", "focus-within", "active", "disabled",
    /// "checked" or "invalid".
    pub state: &'a str,
    /// The custom-property block the snapshot's themes resolved to — one or
    /// more `:root{--name:value;…}` blocks, exactly what `mount` installs.
    ///
    /// A declaration reading `var(--name)` is worth what this says it is worth,
    /// and is left as it stands where this says nothing about it. Empty is a
    /// program with no design tokens, which is most of them.
    pub variables: &'a str,
}

/// Lays out, shapes and paints one scene. Answers PNG bytes.
///
/// # Errors
/// Answers `Err` with one sentence for any scene, stylesheet or state it
/// cannot read.
#[cfg(test)]
pub fn render(request: &Request) -> Result<Vec<u8>, String> {
    Ok(encode_png(&raster(request)?))
}

/// Lays out, shapes and paints one scene, and hands back the raster **without
/// encoding it**.
///
/// [`render`] is this plus [`encode_png`], and the split is the point:
/// `snapshot.rs` compares a fresh raster against the golden's *decoded* pixels,
/// so the passing path — every snapshot that did not change — never spends the
/// PNG encoder ([`encode`]), which is four fifths of what a paint used to cost.
/// The encoder runs only where a file has to be written: recording a golden, or
/// the `.diff.png` of a snapshot that changed.
///
/// # Errors
/// Answers `Err` with one sentence for any scene, stylesheet or state it
/// cannot read.
pub fn raster(request: &Request) -> Result<Pixmap, String> {
    let mut scene = Scene::parse(request.scene)?;
    scene.drop_removed();
    let state = State::parse(request.state)?;
    let sheet = parse_stylesheet(request.stylesheet);
    let variables = parse_variables(request.variables);
    let page = parse_page(request.variables, &variables);
    // An icon's artwork is in the tree, so a token in a drawing's paint is
    // worth what the themes say, as it is in a declaration.
    for node in &mut scene.nodes {
        if let Some(Art::Artwork(artwork)) = &mut node.picture
            && let Cow::Owned(resolved) = substitute(artwork, &variables)
        {
            *artwork = resolved;
        }
    }

    let styles = resolve(&scene, &sheet, state, &variables, page.ink);
    // A flex or grid container lays out and paints its items in their
    // `order`, and items of one order in the tree's.
    for (node, style) in scene.nodes.iter_mut().zip(&styles) {
        if matches!(style.flow, Flow::Flex | Flow::Grid) {
            node.children
                .sort_by_key(|&child| styles.get(child).map_or(0, |c| c.order));
        }
    }
    paint(&scene, &styles, page.background)
}

/// The PNG bytes of a raster [`raster`] handed back. The one place the encoder
/// runs on a snapshot that is being recorded.
pub fn encode_png(pixmap: &Pixmap) -> Vec<u8> {
    encode(pixmap.width(), pixmap.height(), &straight(pixmap))
}

/// Compares a golden PNG against a fresh raster **by pixels**, and answers the
/// diff image where they disagree.
///
/// `None` when the golden decodes to exactly the raster's pixels — the passing
/// path, which inflates the golden but never encodes the fresh one. `Some` is
/// the PNG of the diff, the same picture [`diff`] paints, and it is the only
/// path on a comparison that touches the encoder.
///
/// This compares *pixels* rather than the file bytes [`diff`] compares, which
/// is a truer question and the same answer: [`encode`] is deterministic, so a
/// golden this painter wrote is byte-equal to a re-encode of the same pixels.
///
/// **The passing path does not put the golden's rows back.** A golden this
/// painter wrote holds eight-bit RGBA rows behind the `Up` filter
/// ([`filter_rows`]), and filtering is one-to-one, so the fresh raster's rows,
/// filtered the same way, equal the golden's inflated bytes exactly when the
/// pixels are equal ([`same_filtered`]). Anything else — another filter,
/// another colour type, a difference — is decoded in full and compared pixel
/// by pixel, which is the answer that decides.
///
/// A golden this painter can *write* but not *read* — a picture taller than the
/// decoder's cap — is compared by the bytes it would write instead, because the
/// pixels cannot be got back to compare directly. The encoder is deterministic,
/// so byte-equal is pixel-equal; a changed one cannot be shown as a diff (neither
/// side decodes) and reports the read failure.
///
/// # Errors
/// Answers `Err` when the golden is not a PNG this painter can read *and* the
/// bytes it would write for the fresh raster do not match it.
pub fn compare(golden: &[u8], pixmap: &Pixmap) -> Result<Option<Vec<u8>>, String> {
    let (width, height) = (pixmap.width(), pixmap.height());
    let inflated = image::inflated(golden);
    if let Some(rows) = inflated
        .as_ref()
        .ok()
        .and_then(|found| found.rgba_rows(width, height))
        && same_filtered(rows, pixmap)
    {
        return Ok(None);
    }
    let recorded = match inflated.and_then(image::Inflated::decode) {
        Ok(image) => image,
        // The decode cap matches the largest canvas the painter paints, so a
        // golden this painter recorded always decodes and is diffed below. A
        // golden it could not have written — corrupt, or from some other tool —
        // is compared by the bytes it would write, the answer a match on such a
        // picture always was.
        Err(why) => {
            return if encode_png(pixmap) == golden {
                Ok(None)
            } else {
                Err(why)
            };
        }
    };
    if recorded.width == width && recorded.height == height && same_pixels(&recorded.rgba, pixmap) {
        return Ok(None);
    }
    let actual = image::Image {
        width,
        height,
        rgba: straight(pixmap),
    };
    Ok(Some(diff_image(&recorded, &actual)?))
}

/// One row of the premultiplied canvas as the straight bytes a PNG holds. An
/// opaque pixel is the same four bytes either way, so the row is copied and
/// only a translucent pixel is demultiplied.
fn straight_row(premultiplied: &[u8], out: &mut [u8]) {
    out.copy_from_slice(premultiplied);
    demultiply(out);
}

/// Premultiplied RGBA bytes made straight in place. An opaque pixel is the
/// same four bytes either way, so only a translucent one is touched, and a run
/// of opaque pixels is passed over without looking at each one.
fn demultiply(out: &mut [u8]) {
    // Sixteen pixels at a time: one test of all their alphas, which is the
    // whole of the work where a picture is opaque.
    for run in out.chunks_mut(BPP * 16) {
        if !opaque(run) {
            demultiply_each(run);
        }
    }
}

fn demultiply_each(out: &mut [u8]) {
    for pixel in out.as_chunks_mut::<4>().0 {
        if pixel[3] != 255 {
            let p = PremultipliedColorU8::from_rgba(pixel[0], pixel[1], pixel[2], pixel[3])
                .map_or(tiny_skia::ColorU8::from_rgba(0, 0, 0, 0), |p| {
                    p.demultiply()
                });
            pixel.copy_from_slice(&[p.red(), p.green(), p.blue(), p.alpha()]);
        }
    }
}

/// Whether every pixel of RGBA bytes has an alpha of 255: the alphas folded
/// together with no branch, so the test is a few vector instructions a row.
fn opaque(rgba: &[u8]) -> bool {
    let all = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .fold(u32::MAX, |all, pixel| all & u32::from_le_bytes(*pixel));
    all >> 24 == 255
}

/// The straight bytes of one premultiplied row: the row itself where it is
/// opaque, which is most rows, and otherwise demultiplied into `scratch`.
fn straight_or<'a>(line: &'a [u8], scratch: &'a mut [u8]) -> &'a [u8] {
    if opaque(line) {
        line
    } else {
        straight_row(line, scratch);
        scratch
    }
}

/// Whether straight RGBA bytes are the raster's pixels, a row at a time.
fn same_pixels(rgba: &[u8], pixmap: &Pixmap) -> bool {
    let stride = pixmap.width() as usize * BPP;
    if rgba.len() != pixmap.data().len() || stride == 0 {
        return false;
    }
    let mut row = vec![0_u8; stride];
    rgba.chunks_exact(stride)
        .zip(pixmap.data().chunks_exact(stride))
        .all(|(want, line)| straight_or(line, &mut row) == want)
}

/// Whether a golden's inflated rows — a filter byte and the row, each — are
/// the raster's pixels behind the `Up` filter [`filter_rows`] writes: every
/// filter byte `2`, and every byte the difference from the byte above it.
///
/// An opaque row is compared as it stands in the raster, with no copy; only a
/// translucent one is made straight first, into one of two rows kept for it.
fn same_filtered(rows: &[u8], pixmap: &Pixmap) -> bool {
    let stride = pixmap.width() as usize * BPP;
    if rows.len() != (stride + 1) * pixmap.height() as usize || stride == 0 {
        return false;
    }
    // The straight row above, when it was translucent; `above` borrows the
    // raster's own row when it was opaque. The first row's is zeroes.
    let (mut kept, mut scratch) = (vec![0_u8; stride], vec![0_u8; stride]);
    let mut above_line: Option<&[u8]> = None;
    for (filtered, line) in rows
        .chunks_exact(stride + 1)
        .zip(pixmap.data().chunks_exact(stride))
    {
        let (kind, filtered) = filtered.split_at(1);
        if kind != [2] {
            return false;
        }
        let here_opaque = opaque(line);
        if !here_opaque {
            straight_row(line, &mut scratch);
        }
        let here: &[u8] = if here_opaque { line } else { &scratch };
        let above: &[u8] = above_line.unwrap_or(&kept);
        if !same_up(filtered, here, above) {
            return false;
        }
        if here_opaque {
            above_line = Some(line);
        } else {
            std::mem::swap(&mut kept, &mut scratch);
            above_line = None;
        }
    }
    true
}

/// Whether `filtered` is `here` less `above`, byte by byte. Every byte's
/// disagreement in a block is folded into one, so the rows are read with
/// vector instructions and a branch a block rather than a byte.
fn same_up(filtered: &[u8], here: &[u8], above: &[u8]) -> bool {
    const BLOCK: usize = 128;
    let differs = |f: &[u8], x: &[u8], up: &[u8]| {
        f.iter()
            .zip(x.iter().zip(up))
            .fold(0_u8, |seen, (&f, (&x, &up))| {
                seen | (f ^ x.wrapping_sub(up))
            })
    };
    let (f_blocks, f_rest) = filtered.as_chunks::<BLOCK>();
    let (x_blocks, x_rest) = here.as_chunks::<BLOCK>();
    let (up_blocks, up_rest) = above.as_chunks::<BLOCK>();
    f_blocks
        .iter()
        .zip(x_blocks.iter().zip(up_blocks))
        .all(|(f, (x, up))| differs(f, x, up) == 0)
        && differs(f_rest, x_rest, up_rest) == 0
}

/// The custom properties a `:root` block declares, each name without its
/// dashes.
///
/// The text is what `cli/runtime/ui.rs` wrote, so this reads that rather than
/// CSS in general: `:root{` opens a block, `;` separates declarations, and a
/// name starts with `--`. A later block wins, which is the order the themes
/// were passed in.
fn parse_variables(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for block in text.split(":root{").skip(1) {
        let Some((body, _)) = block.split_once('}') else {
            continue;
        };
        for entry in body.split(';') {
            let Some((name, value)) = entry.split_once(':') else {
                continue;
            };
            let Some(name) = name.trim().strip_prefix("--") else {
                continue;
            };
            let value = value.trim().to_string();
            match out.iter_mut().find(|(k, _)| k == name) {
                Some(slot) => slot.1 = value,
                None => out.push((name.to_string(), value)),
            }
        }
    }
    // What a page does with a token at the root: `inherit` has nothing above
    // it to inherit, and a token that reads one with no value has none either.
    // Both are unbound, so a `var()` reading one takes its fallback, and a
    // declaration with none is a token nothing bound.
    out.retain(|(_, value)| value != "inherit");
    loop {
        let bound = out.clone();
        out.retain(|(_, value)| !substitute(value, &bound).contains("var("));
        if out.len() == bound.len() {
            break;
        }
    }
    out
}

/// A page theme's own two colours: the ground the canvas takes and the ink the
/// text starts at.
///
/// `ui/theme.page` renders to a `body{background-color:<ground>;color:<ink>}`
/// block, which the snapshot installs beside the `:root{...}` token blocks — so
/// it arrives in the same string [`parse_variables`] reads, and names the
/// document's own ground rather than a token any element carries. Empty is a
/// program with no page theme, which paints on white with black text the way it
/// always did.
#[derive(Clone, Copy, Default)]
struct Page {
    background: Option<Rgba>,
    ink: Option<Rgba>,
}

/// The page theme's colours, out of the `body{...}` block `ui/theme.page`
/// renders. A `var()` inside one is followed through the same tokens an
/// element's declaration would, so a page whose ground is a token still lands.
///
/// A later block wins, the order the themes were passed in — the rule
/// [`parse_variables`] follows for the token blocks beside it.
fn parse_page(text: &str, variables: &[(String, String)]) -> Page {
    let mut page = Page::default();
    for block in text.split("body{").skip(1) {
        let Some((body, _)) = block.split_once('}') else {
            continue;
        };
        for entry in body.split(';') {
            let Some((name, value)) = entry.split_once(':') else {
                continue;
            };
            let resolved = substitute(value.trim(), variables);
            let parsed = match colour(&resolved) {
                Some(Spec::Value(c)) => Some(c),
                Some(Spec::Transparent) => Some(Rgba::CLEAR),
                // An unbound token or an unreadable value leaves the colour as
                // it stood, which is white and black where nothing set it.
                _ => None,
            };
            match name.trim() {
                "background-color" if parsed.is_some() => page.background = parsed,
                "color" if parsed.is_some() => page.ink = parsed,
                _ => {}
            }
        }
    }
    page
}

/// A colour composited over opaque white, as a `tiny_skia` colour. A page whose
/// ground is translucent lands on the white a canvas is before anything paints,
/// which is what a browser shows for a translucent `body` background.
fn over_white(colour: Rgba) -> tiny_skia::Color {
    let a = colour.a.clamp(0.0, 1.0);
    let blend = |channel: u8| (f32::from(channel) * a + 255.0 * (1.0 - a)) / 255.0;
    tiny_skia::Color::from_rgba(blend(colour.r), blend(colour.g), blend(colour.b), 1.0)
        .unwrap_or(tiny_skia::Color::WHITE)
}

/// A declaration's value with every `var(--name)` in it replaced by what the
/// themes said the name was worth.
///
/// A name the themes did not bind is left as it stands, so an unresolved token
/// still reads as one and each property's own arm decides what that means —
/// which is what the painter did before a theme could reach it at all.
///
/// A value a theme bound may hold a `var()` of its own — `Color.alpha` on a
/// token binds one to `color-mix(in srgb, var(--other) 50%, transparent)` — so
/// substitution repeats until nothing moves. The budget is the number of
/// bindings there are, which is [`crate::ui::render`]'s rule for a chain: one
/// that closes on itself stops instead of hanging.
///
/// Borrowed where there is nothing to do, which is every declaration in a
/// program with no design tokens.
fn substitute<'a>(value: &'a str, variables: &[(String, String)]) -> Cow<'a, str> {
    let mut out = substitute_once(value, variables);
    for _ in 0..variables.len() {
        if !out.contains("var(") {
            break;
        }
        let next = substitute_once(&out, variables).into_owned();
        if next == out {
            break;
        }
        out = Cow::Owned(next);
    }
    out
}

fn substitute_once<'a>(value: &'a str, variables: &[(String, String)]) -> Cow<'a, str> {
    if !value.contains("var(") {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find("var(") {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let Some((inside, after)) = from.strip_prefix("var(").and_then(|f| f.split_once(')'))
        else {
            out.push_str(from);
            return Cow::Owned(out);
        };
        // `var(--name, fallback)`: the fallback is what a browser paints when
        // nothing bound the name, and it is what this paints too.
        let (name, fallback) = match inside.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inside.trim(), None),
        };
        let bound = name
            .strip_prefix("--")
            .and_then(|n| variables.iter().find(|(k, _)| k == n))
            .map(|(_, v)| v.as_str());
        match bound.or(fallback) {
            Some(text) => out.push_str(text),
            None => {
                out.push_str("var(");
                out.push_str(inside);
                out.push(')');
            }
        }
        rest = after;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Compares two PNGs. `None` when the bytes are equal; otherwise the PNG of a
/// diff image.
///
/// Byte equality decides, with no tolerance. The diff is as large as the larger
/// input: a pixel that matches is the golden's colour, greyed and lightened; a
/// pixel that differs, or that only one image has, is magenta.
///
/// # Errors
/// Answers `Err` when either input is not a PNG this painter wrote.
#[cfg(test)]
pub fn diff(golden: &[u8], actual: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if golden == actual {
        return Ok(None);
    }
    let a = decode(golden)?;
    let b = decode(actual)?;
    Ok(Some(diff_image(&a, &b)?))
}

/// The diff picture of two decoded images: a pixel that matches is the golden's
/// colour, greyed and lightened; a pixel that differs, or that only one image
/// has, is magenta. As large as the larger input.
fn diff_image(a: &image::Image, b: &image::Image) -> Result<Vec<u8>, String> {
    let width = a.width.max(b.width);
    let height = a.height.max(b.height);
    let mut out = vec![0_u8; pixel_bytes(width, height)?];
    let stride = width as usize * 4;
    if stride == 0 {
        return Ok(encode(width, height, &out));
    }
    // A row at a time: each image's pixels on row `y`, as many as it has
    // there, and every pixel of the diff's row decided from the two.
    for (y, row) in (0_u32..).zip(out.chunks_exact_mut(stride)) {
        let golden = a.row(y);
        let fresh = b.row(y);
        let row = row.as_chunks_mut::<4>().0;
        for (pixel, (g, n)) in row.iter_mut().zip(golden.iter().zip(fresh)) {
            *pixel = if g == n { faded(*g) } else { MAGENTA };
        }
        // Past the end of the narrower image's row, only one image has a
        // pixel, or neither does.
        let both = golden.len().min(fresh.len());
        row.iter_mut().skip(both).for_each(|pixel| *pixel = MAGENTA);
    }
    Ok(encode(width, height, &out))
}

/// A pixel that differs, or that only one image has.
const MAGENTA: [u8; 4] = [255, 0, 255, 255];

/// A matching pixel, greyed and lightened, so the magenta reads as the subject.
fn faded(p: [u8; 4]) -> [u8; 4] {
    let [r, g, b, _] = p;
    // Rec. 601 luma in integers: the coefficients sum to 256, so the shift is
    // exact and the answer cannot leave a byte.
    let luma = (u32::from(r) * 54 + u32::from(g) * 183 + u32::from(b) * 19) >> 8;
    let light = (luma / 2 + 128).min(255);
    let v = u8::try_from(light).unwrap_or(255);
    [v, v, v, 255]
}

// ---------------------------------------------------------------------------
// The scene document
// ---------------------------------------------------------------------------

/// What a box answers for a state it may be in, off its `checked:`,
/// `disabled:` or `focused:` declaration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hold {
    /// No declaration: a browser never puts the box in the state.
    Never,
    /// `open`: the box can be in it, and the request says whether it is.
    Open,
    /// `true` or `false`: the box's own answer, whatever the request asks.
    Is(bool),
}

impl Hold {
    fn read(value: Option<String>) -> Self {
        match value.as_deref() {
            None => Self::Never,
            Some("open") => Self::Open,
            Some(v) => Self::Is(v == "true"),
        }
    }

    /// Whether the box is in `rule` when the request asked for `requested`.
    fn holds(self, rule: State, requested: State) -> bool {
        match self {
            Self::Never => false,
            Self::Open => rule == requested,
            Self::Is(on) => on,
        }
    }

    /// Whether the box has, or may be given, the focus.
    fn may_focus(self) -> bool {
        matches!(self, Self::Open | Self::Is(true))
    }
}

/// One line of the scene: a box, a picture, or a run of text inside one.
struct Node {
    /// `Some` for a `t` line. A text run has no children and no declarations.
    text: Option<String>,
    /// `Some` for a box whose declarations named an `image` or an `icon`. A
    /// picture holds no children either: what is inside it is the source.
    picture: Option<Art>,
    /// What the box answers for `:checked`: a toggle's or a radio's value.
    checked: Hold,
    /// What the box answers for `:disabled`: a control's own flag, or `Open`
    /// for one the request decides.
    disabled: Hold,
    /// What the box answers for `:focus-visible`: a `hasFocus` signal, or
    /// `Open` for a control, a link or a box in the order, which the request
    /// decides.
    focused: Hold,
    classes: Vec<String>,
    declarations: Vec<(String, String)>,
    children: Vec<usize>,
}

/// Where a picture's paint comes from.
///
/// The distinction is the whole of what an `icon` is for. An image's source is
/// a document of its own, so `currentColor` in it is that document's initial
/// colour and no rule on the page reaches it. An icon's artwork is *in* the
/// tree, so `currentColor` is the colour the element itself paints in.
enum Art {
    /// `image:<source>` — read only where the source is a `data:` URI.
    Source(String),
    /// `icon:<artwork>` — the drawing itself, written into the scene.
    Artwork(String),
}

struct Scene {
    /// The page's inline size, and the number every percentage and every
    /// breakpoint resolves against. Never the canvas's width, which may be
    /// larger where something painted past the edge.
    width: u32,
    /// The page's height, or `None` for the `fit` the scene document writes:
    /// the height is then what the paint came to.
    height: Option<u32>,
    nodes: Vec<Node>,
    roots: Vec<usize>,
}

impl Scene {
    fn parse(source: &str) -> Result<Self, String> {
        let mut lines = source.lines();
        let head = lines.next().unwrap_or_default();
        if head != "buri-scene 1" {
            return Err("the scene does not start with `buri-scene 1`".to_string());
        }
        let (width, height) = parse_viewport(lines.next().unwrap_or_default())?;

        let mut nodes: Vec<Node> = Vec::new();
        let mut roots: Vec<usize> = Vec::new();
        // `open[d]` is the node the next line at depth `d + 1` belongs to.
        let mut open: Vec<usize> = Vec::new();

        for line in lines {
            if line.is_empty() {
                continue;
            }
            let (kind, rest) = line.split_at_checked(2).unwrap_or((line, ""));
            let (depth, body) = match kind {
                "e " | "t " => split_depth(rest)?,
                _ => {
                    return Err(format!(
                        "the scene line `{line}` is neither an `e` nor a `t`"
                    ));
                }
            };
            if depth > open.len() {
                return Err(format!(
                    "the scene jumps from depth {} to {depth}",
                    open.len()
                ));
            }
            open.truncate(depth);

            let index = nodes.len();
            let node = if kind == "t " {
                Node {
                    text: Some(unescape(body)),
                    picture: None,
                    checked: Hold::Never,
                    disabled: Hold::Never,
                    focused: Hold::Never,
                    classes: Vec::new(),
                    declarations: Vec::new(),
                    children: Vec::new(),
                }
            } else {
                let (classes, declarations) = parse_declarations(body)?;
                let named = |want: &str| {
                    declarations
                        .iter()
                        .find(|(name, _)| name == want)
                        .map(|(_, v)| v.clone())
                };
                let picture = named("image")
                    .map(Art::Source)
                    .or_else(|| named("icon").map(Art::Artwork));
                let checked = Hold::read(named("checked"));
                let focused = Hold::read(named("focused"));
                let disabled = Hold::read(named("disabled"));
                Node {
                    text: None,
                    picture,
                    checked,
                    disabled,
                    focused,
                    classes,
                    declarations,
                    children: Vec::new(),
                }
            };
            nodes.push(node);

            match open.last() {
                None => roots.push(index),
                Some(&parent) => {
                    let Some(holder) = nodes.get_mut(parent) else {
                        return Err("the scene names a parent that is not there".to_string());
                    };
                    if holder.text.is_some() {
                        return Err(
                            "a scene `t` line has a child, and a text run has none".to_string()
                        );
                    }
                    holder.children.push(index);
                }
            }
            open.push(index);
        }

        Ok(Self {
            width,
            height,
            nodes,
            roots,
        })
    }

    fn node(&self, index: usize) -> Option<&Node> {
        self.nodes.get(index)
    }

    /// Takes every element `Removed` at this width out of the tree, so it
    /// takes no space and paints nothing, and nor does anything inside it.
    fn drop_removed(&mut self) {
        let width = self.width as f32;
        let gone: Vec<bool> = self.nodes.iter().map(|n| removed(n, width)).collect();
        let kept = |i: &usize| !gone.get(*i).copied().unwrap_or(false);
        self.roots.retain(kept);
        for node in &mut self.nodes {
            node.children.retain(kept);
        }
    }
}

/// The breakpoints `ui/style`'s `Screen` names, as the class prefix and the
/// width in rem the sheet's `@media` floors use.
const SCREENS: [(&str, f32); 4] = [("sm", 40.0), ("md", 48.0), ("lg", 64.0), ("xl", 80.0)];

/// Whether `Removed` takes `node` out of a page `width` pixels across: an
/// inline `display:none`, or the `rm-on`/`rm-off` class of the widest
/// breakpoint that applies. The sheet writes these as width ranges, which
/// [`parse_stylesheet`] doesn't read.
fn removed(node: &Node, width: f32) -> bool {
    if node
        .declarations
        .iter()
        .any(|(n, v)| n == "display" && v == "none")
    {
        return true;
    }
    let mut widest: Option<(f32, bool)> = None;
    for class in &node.classes {
        let (floor, rest) = match class.split_once('_') {
            Some((prefix, rest)) => match SCREENS.iter().find(|s| s.0 == prefix) {
                Some(&(_, rem)) => (rem * REM, rest),
                None => continue,
            },
            None => (0.0, class.as_str()),
        };
        let on = match rest {
            "rm-on" => true,
            "rm-off" => false,
            _ => continue,
        };
        if floor <= width && widest.is_none_or(|(w, _)| floor >= w) {
            widest = Some((floor, on));
        }
    }
    widest.is_some_and(|(_, on)| on)
}

/// `viewport <width> <height>`, where the height may be the word `fit`.
///
/// The width is always a number. A percentage and a breakpoint resolve against
/// the page's inline size, so it may not depend on what the tree turned out to
/// hold; the height has nothing resolving against it and is the one that may
/// be left to the paint.
fn parse_viewport(line: &str) -> Result<(u32, Option<u32>), String> {
    let mut parts = line.split(' ');
    let bad = || format!("the scene's second line `{line}` is not a viewport");
    if parts.next() != Some("viewport") {
        return Err(bad());
    }
    let width: u32 = parts.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
    let down = parts.next().ok_or_else(bad)?;
    let height = match down {
        "fit" => None,
        number => Some(number.parse::<u32>().map_err(|_| bad())?),
    };
    if parts.next().is_some() {
        return Err(bad());
    }
    let stated = height.unwrap_or(1);
    if width == 0 || stated == 0 || width > MAX_VIEWPORT || stated > MAX_VIEWPORT {
        return Err(format!(
            "the viewport {width}x{down} is not between 1x1 and 8192x8192"
        ));
    }
    Ok((width, height))
}

/// `<depth> <rest>`, or `<depth>` when the rest is empty.
fn split_depth(rest: &str) -> Result<(usize, &str), String> {
    let (digits, body) = match rest.split_once(' ') {
        Some((digits, body)) => (digits, body),
        None => (rest, ""),
    };
    let depth: usize = digits
        .parse()
        .map_err(|_| format!("the scene line depth `{digits}` is not a number"))?;
    Ok((depth, body))
}

/// `\\` is a backslash, `\n` a newline, `\r` a carriage return. No other
/// escape exists, so anything else keeps both characters.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The classes a declaration list named, and everything else it said.
type Declarations = (Vec<String>, Vec<(String, String)>);

/// A declaration list, split on the semicolons that separate it, with `\;` and
/// `\\` put back as the characters they stand for.
///
/// Anything else after a backslash keeps both characters, which is the rule
/// [`unescape`] follows for a text run.
fn entries(body: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        let last = match out.last_mut() {
            Some(entry) => entry,
            None => return out,
        };
        match c {
            ';' => out.push(String::new()),
            '\\' => match chars.next() {
                Some(escaped @ ('\\' | ';')) => last.push(escaped),
                Some(other) => {
                    last.push('\\');
                    last.push(other);
                }
                None => last.push('\\'),
            },
            _ => last.push(c),
        }
    }
    out
}

/// `name:value` pairs joined by `;`, with `class` lifted out.
///
/// A value may hold the separator, escaped: `\;` is a semicolon and `\\` a
/// backslash. One value needs it — an image source is a data URI, and a data
/// URI is full of both — and every other value in a scene or a sheet is
/// written without a backslash, so nothing else changes shape.
fn parse_declarations(body: &str) -> Result<Declarations, String> {
    let mut classes = Vec::new();
    let mut declarations = Vec::new();
    for entry in entries(body) {
        if entry.is_empty() {
            continue;
        }
        let Some((name, value)) = entry.split_once(':') else {
            return Err(format!("the scene declaration `{entry}` has no `:`"));
        };
        if name == "class" {
            classes.extend(
                value
                    .split(' ')
                    .filter(|c| !c.is_empty())
                    .map(ToString::to_string),
            );
        } else {
            declarations.push((name.to_string(), value.to_string()));
        }
    }
    Ok((classes, declarations))
}

// ---------------------------------------------------------------------------
// The stylesheet
// ---------------------------------------------------------------------------

/// The snapshot's state, as `styles.rs` spells it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Rest,
    Hover,
    Focus,
    /// The container's own: something inside it has the keyboard. A whole
    /// document is painted in it, the way every other state is.
    FocusWithin,
    Active,
    Disabled,
    Checked,
    Invalid,
}

impl State {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "rest" => Ok(Self::Rest),
            "hover" => Ok(Self::Hover),
            "focus" => Ok(Self::Focus),
            "focus-within" => Ok(Self::FocusWithin),
            "active" => Ok(Self::Active),
            "disabled" => Ok(Self::Disabled),
            "checked" => Ok(Self::Checked),
            "invalid" => Ok(Self::Invalid),
            _ => Err(format!("`{name}` is not a snapshot state")),
        }
    }

    /// What a rule's selector carries after the class: a pseudo-class, or the
    /// one attribute selector the sheet writes. A program marks a control
    /// invalid rather than a browser judging it, so `Invalid` hangs off
    /// `aria-invalid` and every other state is a pseudo-class.
    fn suffix(suffix: &str) -> Option<Self> {
        match suffix {
            ":hover" => Some(Self::Hover),
            ":focus-visible" => Some(Self::Focus),
            ":focus-within" => Some(Self::FocusWithin),
            ":active" => Some(Self::Active),
            ":disabled" => Some(Self::Disabled),
            ":checked" => Some(Self::Checked),
            "[aria-invalid=true]" => Some(Self::Invalid),
            _ => None,
        }
    }
}

/// One class rule of the sheet, in the order the sheet wrote it.
struct Rule {
    class: String,
    state: Option<State>,
    /// `.<class>>*` rather than `.<class>`: the declarations land on every
    /// child of an element carrying the class, and on the element itself never.
    child: bool,
    /// The `@media (min-width:)` floor in pixels; `0` outside a query.
    min_width: f32,
    declarations: Vec<(String, String)>,
}

/// Reads the sheet `semantics::styles::stylesheet` writes.
///
/// A line it cannot read is skipped rather than refused: the sheet is the
/// compiler's own output, and a painter that stopped on a rule it had not
/// learned yet would fail a test for a property it does not even paint.
fn parse_stylesheet(source: &str) -> Vec<Rule> {
    let mut rules = Vec::new();
    let mut min_width = 0.0_f32;
    for line in source.lines() {
        let line = line.trim();
        if line == "}" {
            min_width = 0.0;
            continue;
        }
        // A snapshot is one deterministic frame, so what moves is drawn still:
        // the frame a reader with reduced motion sees, and where each
        // `Animation` starts. Its rule and its keyframes are one line each.
        if line.starts_with("@media (prefers-reduced-motion:") || line.starts_with("@keyframes ") {
            continue;
        }
        if let Some(query) = line.strip_prefix("@media (min-width:") {
            if let Some(width) = query
                .strip_suffix("rem){")
                .and_then(|n| n.parse::<f32>().ok())
            {
                min_width = width * REM;
            }
            continue;
        }
        let Some((selector, body)) = line.split_once('{') else {
            continue;
        };
        let Some(body) = body.strip_suffix('}') else {
            continue;
        };
        let Some((class, state, child)) = parse_selector(selector) else {
            continue;
        };
        let Ok((_, declarations)) = parse_declarations(body) else {
            continue;
        };
        rules.push(Rule {
            class,
            state,
            child,
            min_width,
            declarations,
        });
    }
    rules
}

/// `.<class><state?>`, or the same followed by `>*`, which is the one rule
/// about descendants the sheet writes: `Layout(.Layers)` is a `display:grid` on
/// the container and a `grid-area:1/1` on each of its children, and the pair is
/// the only way that value is expressed. The state is a pseudo-class or the
/// `[aria-invalid=true]` an `Invalid` writes, and it is read whole: anything
/// else after the class — a descendant combinator, a second pseudo-class, a
/// named child — is `None`, because [`State::suffix`] does not name it.
///
/// The third answer is whether the rule is the children's.
fn parse_selector(selector: &str) -> Option<(String, Option<State>, bool)> {
    let (selector, child) = match selector.trim_end().strip_suffix('*') {
        Some(head) => (head.trim_end().strip_suffix('>')?.trim_end(), true),
        None => (selector, false),
    };
    let mut chars = selector.chars();
    if chars.next()? != '.' {
        return None;
    }
    let mut class = String::new();
    let mut suffix = String::new();
    while let Some(c) = chars.next() {
        if !suffix.is_empty() {
            suffix.push(c);
            continue;
        }
        match c {
            // A class name that holds a `:` writes it `\:`.
            '\\' => class.push(chars.next()?),
            ':' | '[' => suffix.push(c),
            _ if c.is_whitespace() || c == '>' || c == '*' => return None,
            _ => class.push(c),
        }
    }
    if class.is_empty() {
        return None;
    }
    if suffix.is_empty() {
        return Some((class, None, child));
    }
    State::suffix(&suffix).map(|state| (class, Some(state), child))
}

// ---------------------------------------------------------------------------
// The resolved style
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Len {
    Auto,
    Px(f32),
    Percent(f32),
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: f32,
}

impl Rgba {
    const CLEAR: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0.0,
    };
    const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 1.0,
    };

    fn visible(self) -> bool {
        self.a > 0.0
    }
}

/// What a colour declaration said, before the property decides what `inherit`
/// and an unresolved `var()` mean for it.
enum Spec {
    Value(Rgba),
    Transparent,
    Inherit,
    Token,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flow {
    Flex,
    Grid,
    /// `role:table`: a grid of one column per box in its widest row, each
    /// column sized over every row, the way a browser's automatic table layout
    /// sizes one. See [`build_table`].
    Table,
    /// `role:table-row`: inside a table, a box whose children are placed in
    /// the table's columns. Anywhere else, a table of one row.
    TableRow,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Decoration {
    None,
    Underline,
    LineThrough,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Case {
    None,
    Upper,
    Lower,
    Capitalize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Border {
    None,
    Solid,
    Dashed,
}

/// Which editor a field control holds, which a browser sizes by the control's
/// face whatever is typed into it ([`editor_size`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Editor {
    /// Not inside a field.
    None,
    /// An `<input>`'s: one line.
    Line,
    /// A `textarea`'s: two lines, the `rows` a browser gives one by default.
    Lines,
}

/// The button a browser puts at the end of a single-line field's editor,
/// which takes its room from the editor whether or not it shows: it shows
/// only while the field is hovered or focused, but a browser lays it out all
/// the same ([`button_room`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FieldButton {
    /// None: every kind but these two.
    None,
    /// A number field's spin button.
    Spin,
    /// A search field's clear button.
    Clear,
}

/// What marks each item of a list — `ui/style`'s `ListMarker`, which is the
/// only way a list gets one. The reset in the sheet cleared the browser's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Marker {
    None,
    Disc,
    Decimal,
}

/// A slider, as the scene's `range:<min> <max> <value>` gives it: the bounds
/// the program wrote, and where the thumb sits between them.
///
/// The value is sanitized here rather than by whoever wrote the scene, because
/// HTML's own rule is the one a browser applies to the `value` attribute: a
/// number outside the bounds is clamped into them, and text that is not a
/// number at all is the middle.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Slider {
    min: f32,
    max: f32,
    value: f32,
}

impl Slider {
    /// The scene's three words, or nothing when the first two are not numbers.
    fn read(value: &str) -> Option<Self> {
        let mut parts = value.splitn(3, ' ');
        let min: f32 = parts.next()?.trim().parse().ok()?;
        let max: f32 = parts.next()?.trim().parse().ok()?;
        if !min.is_finite() || !max.is_finite() || max < min {
            return None;
        }
        let middle = min + (max - min) / 2.0;
        let value = parts
            .next()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(middle, |v| v.clamp(min, max));
        Some(Self { min, max, value })
    }

    /// How far along the track the thumb sits, from nought to one. A range with
    /// no width to it is at the start, which is where a browser puts it.
    fn fraction(self) -> f32 {
        if self.max <= self.min {
            0.0
        } else {
            (self.value - self.min) / (self.max - self.min)
        }
    }
}

/// What a widget draws inside its own box — `mark:<shape>` in the scene, and
/// the reset's `::before` in a browser. Not inherited: it belongs to the one
/// line that named it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mark {
    None,
    /// A switch's thumb: the box, fully rounded, filled.
    Thumb,
    /// A checkbox's tick: a stroke through three points of the box's largest
    /// centred square.
    Tick,
    /// A checked radio's dot: a disc filling the box it was given, which the
    /// scene sizes to half the control. The same shape as a thumb, drawn in a
    /// smaller box.
    Dot,
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Shadow {
    x: f32,
    y: f32,
    blur: f32,
    spread: f32,
    colour: Rgba,
}

/// Every property the painter honours, resolved for one node.
#[derive(Clone, Debug)]
struct Computed {
    flow: Flow,
    column: bool,
    /// `column-reverse` or `row-reverse`: the children are laid out backwards
    /// and the document keeps the order it was written in.
    reverse: bool,
    wrap: bool,
    justify: Option<AlignContent>,
    align_items: Option<AlignItems>,
    align_self: Option<AlignItems>,
    grow: f32,
    shrink: f32,
    /// `order`: where a flex or grid item is placed among its siblings,
    /// lowest first. Not inherited.
    order: i32,
    tracks: Vec<Len>,
    span: Option<u16>,
    /// `grid-area: <row>/<column>`, as the two lines the box starts at. The
    /// sheet writes one of these — `1/1`, for a layer stack's children.
    area: Option<(i16, i16)>,
    gap_column: Len,
    gap_row: Len,
    padding: [Len; 4],
    /// `margin-*`, which the vocabulary writes only as a `Bleed`: how far past
    /// its parent's edge the child reaches, so every one of these is negative
    /// or nothing. Zero everywhere else, the way the reset leaves a page.
    margin: [Len; 4],
    size: [Len; 2],
    min: [Len; 2],
    max: [Len; 2],
    aspect: Option<f32>,
    absolute: bool,
    /// `position: fixed`. Absolute as well, and measured against the viewport
    /// rather than against the box it was written in.
    fixed: bool,
    /// `position: sticky`. In the flow, and the inset it carries is a
    /// threshold rather than an offset — see [`taffy_style`].
    sticky: bool,
    /// `position: relative`, which `Position(.Flow)` writes: in the flow, and
    /// still positioned, so it paints with the pinned boxes rather than with
    /// the flow ([`Computed::lifted`]).
    relative: bool,
    /// `Position(.PinAnchor)` or a tooltip's bubble: a box in the top layer,
    /// placed against its nearest `Flow` ancestor's border box, or the page
    /// with none ([`repinned`]), so a panel pinned to a trigger hangs below
    /// the trigger, over the rest of the page and out of every ancestor's
    /// clip (#168, #351, #352). Absolute rather than fixed —
    /// it keeps the origin a pin has — and the stylesheet writes it as
    /// `position: fixed` plus the `position-anchor` this reads.
    escape: bool,
    /// `position: fixed` inside a translated or backdrop-blurred box, which a
    /// browser measures it from: absolute, measured from the nearest such box
    /// ([`repinned`]), and a stacking context as every fixed box is.
    viewport: bool,
    /// `anchor-name`, which `Position(.Flow)` writes: the box a `PinAnchor`
    /// panel inside it is placed against ([`repinned`]).
    anchor: bool,
    /// `VisuallyHidden`: paint nothing, but stay in the scene so the text
    /// counts towards the accessible name. The stylesheet writes the sr-only
    /// clip a browser hides the box with; this marker is what stops the painter
    /// drawing the one clipped pixel it would otherwise leave (#188).
    hidden: bool,
    inset: [Len; 4],
    /// `position-try-fallbacks`, which `Fallback` writes: whether an
    /// [`escape`](Computed::escape) box that runs off the page is tried
    /// mirrored across its anchor in the block axis, the inline axis, or
    /// both ([`tried`]).
    flips: Flips,
    /// A `max-width` or `max-height` of the room left past the pins, which
    /// `FitRoom` writes, inline then block ([`tried`]).
    room: [bool; 2],
    /// `position-try-order`: the axis whose room orders the tries, roomiest
    /// first, inline (`0`) or block (`1`).
    try_order: Option<usize>,
    /// `--buri-over-x` and `--buri-over-y` unset, which `Shift` writes:
    /// whether an [`escape`](Computed::escape) box that runs off the page
    /// slides back onto it, inline then block ([`shifted`]).
    shift: [bool; 2],
    /// `overflow` on each axis, inline then block, is anything but `visible`.
    clipped: [bool; 2],
    /// `overflow` on each axis is `clip`, which cuts without making the box
    /// a scroll container ([`Computed::scroller`]).
    clip: [bool; 2],

    background: Rgba,
    colour: Rgba,
    /// One width per edge, in the order the padding and the inset use:
    /// inline-start, inline-end, block-start, block-end. `BorderWidth` sets
    /// all four and `BorderEdge` sets one.
    border_width: [Len; 4],
    /// `None` is CSS's initial `currentColor`: the stroke takes the element's
    /// own `colour`, whichever order the two were written in. Whole-box, so a
    /// border painted two colours is not expressible.
    border_colour: Option<Rgba>,
    /// One style per edge, in the same order. An edge whose style is `None`
    /// paints nothing, whatever its width.
    border_style: [Border; 4],
    /// One radius per corner: start-start, start-end, end-start, end-end —
    /// which is top-left, top-right, bottom-left, bottom-right on a
    /// left-to-right page.
    radii: [Len; 4],
    /// This element's own `opacity`, not inherited: the box and everything
    /// under it are painted as one picture first and that picture is laid
    /// down at this opacity, which is what [`Painter::draw`] does with it.
    opacity: f32,
    /// Every `box-shadow` layer, in the order they were written — the first
    /// painted over the ones after it.
    shadow: Vec<Shadow>,
    /// `backdrop-filter: blur()`, in device pixels: how far the page already
    /// painted behind this box is blurred before the box paints over it. Zero
    /// is no blur, and it is not inherited — the blur is the box's own.
    backdrop_blur: f32,
    /// `transform: translate(x, y)`, applied after the layout, so nothing
    /// around the box moves with it. A percentage is of the box's own size.
    translate: Option<(Len, Len)>,
    /// `z-index`, where one was written: `None` is `auto`. It orders a
    /// positioned box among its stacking context's other positioned boxes
    /// ([`Computed::level`]), and makes the box a stacking context of its own.
    z: Option<i32>,
    /// The scene-only `top-layer:true` an open dialog's scrim carries: the
    /// box is in the top layer a browser puts a `showModal` dialog in, so it
    /// paints after the whole page, over everything written after it too.
    top: bool,
    marker: Marker,
    mark: Mark,
    /// A slider, and where its thumb sits. Not inherited: it belongs to the
    /// one line that named it, the way a mark does.
    range: Option<Slider>,

    font_size: f32,
    weight: u16,
    italic: bool,
    /// `font-family: monospace`: set the run in the bundled fixed-pitch face
    /// rather than the proportional one. Inherited, the way `font-family` is.
    mono: bool,
    /// `font-variant-numeric`: the OpenType feature that picks the digits'
    /// widths, `tnum` or `pnum`, or `None` for the face's own. Inherited.
    figures: Option<FeatureTag>,
    line_height: f32,
    letter_spacing: f32,
    align_text: cosmic_text::Align,
    case: Case,
    decoration: Decoration,
    nowrap: bool,
    /// `text-wrap: balance`: break the run into the lines it would take
    /// anyway, evened out.
    balance: bool,
    /// `text-wrap: pretty`: break the run where `wrap` would, except that the
    /// last line is never one word alone.
    pretty: bool,
    /// `-webkit-line-clamp`: show at most this many lines and end the last one
    /// in an ellipsis. `None` is no limit.
    clamp: Option<usize>,
    /// A password's text: painted as bullets, never as itself. Inherited, so
    /// that the run inside the input carries it.
    masked: bool,
    /// Whether this box is a field control — an `<input>` or a `<textarea>`.
    /// Not inherited: it is the control's own box that centres its line, not
    /// the run under it. A single-line field (`nowrap`) distributes the height
    /// of its box above and below its one line the way a browser centres an
    /// `<input>`'s editor, which no `justify-content` in the vocabulary reaches
    /// (#165).
    field: bool,
    /// A field's hint, which the run inside an empty input draws instead of
    /// nothing. Inherited for the reason the mask is: the declaration is on
    /// the input and the run is a line under it.
    placeholder: Option<String>,
    /// How the run inside a field control is sized when the control names no
    /// width of its own, as a browser sizes the control's editor. Inherited for
    /// the reason the mask is.
    editor: Editor,
    /// The button at the end of a single-line field's editor. Inherited for
    /// the reason the mask is.
    button: FieldButton,
}

impl Computed {
    /// The style a scene's outermost box inherits.
    fn root() -> Self {
        Self {
            flow: Flow::Flex,
            column: true,
            reverse: false,
            wrap: false,
            justify: None,
            align_items: None,
            align_self: None,
            grow: 0.0,
            shrink: 1.0,
            order: 0,
            tracks: Vec::new(),
            span: None,
            area: None,
            gap_column: Len::Px(0.0),
            gap_row: Len::Px(0.0),
            padding: [Len::Px(0.0); 4],
            margin: [Len::Px(0.0); 4],
            size: [Len::Auto; 2],
            min: [Len::Auto; 2],
            max: [Len::Auto; 2],
            aspect: None,
            absolute: false,
            fixed: false,
            sticky: false,
            relative: false,
            escape: false,
            viewport: false,
            anchor: false,
            hidden: false,
            inset: [Len::Auto; 4],
            flips: Flips::None,
            room: [false; 2],
            try_order: None,
            shift: [false; 2],
            clipped: [false; 2],
            clip: [false; 2],
            background: Rgba::CLEAR,
            colour: Rgba::BLACK,
            border_width: [Len::Px(0.0); 4],
            border_colour: None,
            border_style: [Border::Solid; 4],
            radii: [Len::Px(0.0); 4],
            opacity: 1.0,
            shadow: Vec::new(),
            backdrop_blur: 0.0,
            translate: None,
            z: None,
            top: false,
            marker: Marker::None,
            mark: Mark::None,
            range: None,
            font_size: ROOT_FONT_SIZE,
            weight: 400,
            italic: false,
            mono: false,
            figures: None,
            line_height: NORMAL_LINE_HEIGHT,
            letter_spacing: 0.0,
            align_text: cosmic_text::Align::Left,
            case: Case::None,
            decoration: Decoration::None,
            nowrap: false,
            balance: false,
            pretty: false,
            clamp: None,
            masked: false,
            field: false,
            placeholder: None,
            editor: Editor::None,
            button: FieldButton::None,
        }
    }

    /// The width each edge actually paints, in device pixels.
    ///
    /// A style of `none` is a width of zero whatever the declaration said, and
    /// a border-width in anything but pixels is not a width CSS accepts. Both
    /// the layout and the painter ask this, so neither can disagree about
    /// which edges are there.
    /// The hint this run draws in place of nothing, or `None` when the run has
    /// something in it.
    ///
    /// That is the whole of "gone the moment there is a value": a browser
    /// keeps the attribute and stops drawing it, so a box that is cleared
    /// shows the hint again.
    fn hint<'a>(&'a self, text: &str) -> Option<&'a str> {
        if text.is_empty() {
            self.placeholder.as_deref()
        } else {
            None
        }
    }

    fn border_widths(&self) -> [f32; 4] {
        let mut out = [0.0; 4];
        for (i, slot) in out.iter_mut().enumerate() {
            let present = self.border_style.get(i).copied().unwrap_or(Border::None);
            if present != Border::None
                && let Some(Len::Px(n)) = self.border_width.get(i).copied()
            {
                *slot = n.max(0.0);
            }
        }
        out
    }

    /// Whether the element paints with its stacking context's positioned
    /// boxes, in tree order after the context's flow, rather than with the
    /// flow: CSS 2.1 Appendix E step 8. A positioned box does, and so does a
    /// box that is a stacking context of its own ([`Computed::isolates`]),
    /// whether or not it is positioned.
    fn lifted(&self) -> bool {
        self.positioned() || self.isolates()
    }

    /// Whether the element is positioned: pinned, held to the viewport, or
    /// `relative` or `sticky` in the flow.
    fn positioned(&self) -> bool {
        self.absolute || self.relative || self.sticky
    }

    /// Where the element paints among its stacking context's lifted boxes:
    /// those at a level above zero paint after every other one, lowest first,
    /// and those at one level in tree order (CSS 2.1 Appendix E steps 8 and
    /// 9). A `z-index` orders only a positioned box. Nothing writes one below
    /// zero, so the levels a browser paints under the flow do not arise.
    fn level(&self) -> i32 {
        if self.positioned() {
            self.z.unwrap_or(0)
        } else {
            0
        }
    }

    /// Whether the element is a stacking context of its own, which paints
    /// whole: what is positioned inside it paints inside it, rather than with
    /// the context it sits in. A fixed or sticky box is one, and so is a box
    /// in the top layer, and a positioned box
    /// with a `z-index`; so is a box with an opacity under one, a transform or
    /// a backdrop filter. A box that is only pinned, or only positioned in the
    /// flow, is not one: what is pinned inside it paints in tree order with it
    /// and its siblings.
    fn isolates(&self) -> bool {
        self.fixed
            || self.viewport
            || self.sticky
            || self.escape
            || (self.positioned() && self.z.is_some())
            || self.opacity < 1.0
            || self.translate.is_some()
            || self.backdrop_blur > 0.0
    }

    /// A fresh style holding only what CSS inherits from `self`.
    fn inherit(&self) -> Self {
        let mut child = Self::root();
        child.colour = self.colour;
        child.font_size = self.font_size;
        child.weight = self.weight;
        child.italic = self.italic;
        child.mono = self.mono;
        child.figures = self.figures;
        child.line_height = self.line_height;
        child.letter_spacing = self.letter_spacing;
        child.align_text = self.align_text;
        child.case = self.case;
        child.decoration = self.decoration;
        child.nowrap = self.nowrap;
        child.balance = self.balance;
        child.pretty = self.pretty;
        // CSS puts the clamp on the block and counts the lines of the inline
        // content inside it. The painter's inline content is a `t` node one
        // level down, so the clamp has to reach it the way an inherited
        // property does.
        child.clamp = self.clamp;
        child.masked = self.masked;
        child.placeholder = self.placeholder.clone();
        child.editor = self.editor;
        child.button = self.button;
        // A single-line field's editor never sets its line tighter than its
        // type: where the line height, cut to a whole pixel, is no taller
        // than the font size, Blink gives the editor `line-height: normal`
        // (`TextControlInnerEditorElement::CustomStyleForLayoutObject`), and
        // the field is that line tall. It does the same where the field's
        // height is a percentage, or a length taller than that line, which
        // moves the value to where a `normal` line centres it.
        let line = (self.font_size * self.line_height).floor();
        if self.field
            && self.editor == Editor::Line
            && (line <= self.font_size
                || matches!(self.size[1], Len::Percent(_))
                || matches!(self.size[1], Len::Px(height) if height > line))
        {
            child.line_height = normal_line(self) / self.font_size.max(1.0);
        }
        child
    }

    /// The same style with every text metric multiplied, so a run shaped from
    /// it is rasterized at the device resolution rather than a 1x bitmap scaled
    /// up. The size scales the glyphs and the leading; the letter spacing
    /// scales with it because [`shape`] passes it as a fraction of the size,
    /// which the larger em then reads back at the larger absolute width.
    fn scaled(&self, scale: f32) -> Self {
        let mut out = self.clone();
        out.font_size *= scale;
        out.letter_spacing *= scale;
        out
    }
}

/// Where a tooltip's bubble sits until a class says otherwise, as the sheet's
/// `[role=tooltip]` reset places it in a browser: below its trigger at the
/// start edge, against the trigger's `Flow` box, on one line.
const TOOLTIP: [(&str, &str); 6] = [
    ("position", "fixed"),
    ("position-anchor", "--buri-flow"),
    ("inset-block-start", "100%"),
    ("inset-inline-start", "0"),
    ("text-wrap", "nowrap"),
    (
        "position-try-fallbacks",
        "flip-block,flip-inline,flip-block flip-inline",
    ),
];

/// Resolves every node's style: matching class rules in sheet order, then the
/// element's own declarations, over what the parent passed down.
fn resolve(
    scene: &Scene,
    sheet: &[Rule],
    state: State,
    variables: &[(String, String)],
    ink: Option<Rgba>,
) -> Vec<Computed> {
    // A page theme's `color` is the ink text starts at, so the canvas seeds the
    // inheritance with it rather than black — the way a browser's `body{color:}`
    // reaches every run under it that did not name its own colour.
    let mut root = Computed::root();
    if let Some(ink) = ink {
        root.colour = ink;
    }
    let mut styles = vec![root.clone(); scene.nodes.len()];
    let within = focus_inside(scene);
    let mut stack: Vec<(usize, Option<usize>, Computed)> = scene
        .roots
        .iter()
        .rev()
        .map(|&i| (i, None, root.clone()))
        .collect();

    while let Some((index, holder, parent)) = stack.pop() {
        let Some(node) = scene.node(index) else {
            continue;
        };
        let mut style = parent.inherit();
        if node.text.is_none() {
            let width = scene.width as f32;
            // A `.<class>>*` rule is the enclosing box's class rather than this
            // one's, so a child rule is matched against the node above.
            let holder = holder.and_then(|i| scene.node(i));
            // A dynamic value sets a `--buri-…` custom property inline and a
            // class reads it with `var(…)` (#195). The element's own custom
            // properties join the theme's so that read lands on the value
            // written beside it and not on nothing — the theme block on its own
            // never names one. Keyed without the `--`, the way `parse_variables`
            // reads the theme block and `substitute` looks a name up.
            let has_local = node
                .declarations
                .iter()
                .any(|(name, _)| name.starts_with("--"));
            let local: Vec<(String, String)> = if has_local {
                let mut merged = variables.to_vec();
                for (name, value) in &node.declarations {
                    if let Some(stripped) = name.strip_prefix("--") {
                        merged.push((stripped.to_string(), value.clone()));
                    }
                }
                merged
            } else {
                Vec::new()
            };
            let vars: &[(String, String)] = if has_local { &local } else { variables };
            // A role stands in for a browser's own sheet, so it comes before
            // every rule: a `display` from a class or inline beats a table's,
            // and a `Pin` beats where a tooltip's bubble sits by default.
            for (name, value) in &node.declarations {
                if name == "role" {
                    match value.as_str() {
                        "table" => style.flow = Flow::Table,
                        "table-row" => style.flow = Flow::TableRow,
                        "tooltip" => {
                            for (name, value) in TOOLTIP {
                                apply(&mut style, name, value, &parent);
                            }
                        }
                        _ => {}
                    }
                }
            }
            let mut declarations: Vec<(&str, Cow<'_, str>)> = Vec::new();
            for rule in sheet {
                let named = if rule.child {
                    holder.is_some_and(|h| h.classes.contains(&rule.class))
                } else {
                    node.classes.contains(&rule.class)
                };
                if rule.min_width <= width
                    && rule.state.is_none_or(|s| {
                        holds(node, s, state, within.get(index).copied().unwrap_or(false))
                    })
                    && named
                {
                    for (name, value) in &rule.declarations {
                        declarations.push((name, substitute(value, vars)));
                    }
                }
            }
            for (name, value) in &node.declarations {
                declarations.push((name, substitute(value, vars)));
            }
            // **`font-size` is computed before everything beside it**, because
            // every `em` on this element is a multiple of the size the element
            // ends up at — and the sheet writes `gap` and `padding` before
            // `font-size`, which is a rule about *conflicting* declarations and
            // says nothing about this. The last one wins, and it is itself a
            // multiple of the parent's size, which is what CSS resolves an `em`
            // in a `font-size` against.
            if let Some((name, value)) = declarations.iter().rev().find(|(n, _)| *n == "font-size")
            {
                apply(&mut style, name, value, &parent);
            }
            for (name, value) in &declarations {
                if *name != "font-size" {
                    apply(&mut style, name, value, &parent);
                }
            }
        }
        for &child in node.children.iter().rev() {
            stack.push((child, Some(index), style.clone()));
        }
        if let Some(slot) = styles.get_mut(index) {
            *slot = style;
        }
    }
    contain_fixed(scene, &mut styles);
    styles
}

/// Turns each fixed box inside a translated or backdrop-blurred box into a box
/// measured from the nearest such box ([`Computed::viewport`]), the way a
/// browser measures it. The top layer is measured from the viewport whatever
/// holds it.
fn contain_fixed(scene: &Scene, styles: &mut [Computed]) {
    let mut stack: Vec<(usize, bool)> = scene.roots.iter().map(|&root| (root, false)).collect();
    while let Some((index, under)) = stack.pop() {
        let (Some(node), Some(style)) = (scene.node(index), styles.get_mut(index)) else {
            continue;
        };
        if under && style.fixed && !style.top {
            style.fixed = false;
            style.viewport = true;
        }
        let holds = under || style.translate.is_some() || style.backdrop_blur > 0.0;
        stack.extend(node.children.iter().map(|&child| (child, holds)));
    }
}

/// Whether an element is in the state a rule is scoped to, as a browser could
/// put it there.
///
/// The pointer's states are the request's to answer, because nothing in a
/// scene hovers or presses, and they reach every element. The others reach
/// only an element that declares it can be in them, and an element's own
/// answer wins over the request. `within` says whether something in the
/// element's subtree has, or may be given, the focus.
fn holds(node: &Node, rule: State, requested: State, within: bool) -> bool {
    match rule {
        State::Checked => node.checked.holds(rule, requested),
        State::Focus => node.focused.holds(rule, requested),
        State::Disabled => node.disabled.holds(rule, requested),
        State::FocusWithin => requested == State::FocusWithin && within,
        other => other == requested,
    }
}

/// For each node, whether it or anything inside it has, or may be given, the
/// focus. A child always comes after its parent in the scene, so one pass from
/// the end sees every child before its parent.
fn focus_inside(scene: &Scene) -> Vec<bool> {
    let mut inside: Vec<bool> = scene.nodes.iter().map(|n| n.focused.may_focus()).collect();
    for (index, node) in scene.nodes.iter().enumerate().rev() {
        let any = node
            .children
            .iter()
            .any(|&child| inside.get(child).copied().unwrap_or(false));
        if let (true, Some(slot)) = (any, inside.get_mut(index)) {
            *slot = true;
        }
    }
    inside
}

/// One declaration, folded into the style. An unknown property is ignored.
#[allow(
    clippy::too_many_lines,
    reason = "one arm per property, in the order the design lists them, so the \
              vocabulary and its reading are read side by side"
)]
fn apply(style: &mut Computed, name: &str, value: &str, parent: &Computed) {
    let font_size = style.font_size;
    let len = |v: &str| length(v, font_size);
    match name {
        "display" => match value {
            "grid" => style.flow = Flow::Grid,
            // `-webkit-box` is the line clamp, which lays out as a column.
            "flex" | "-webkit-box" => style.flow = Flow::Flex,
            _ => {}
        },
        "flex-direction" => {
            style.column = !value.starts_with("row");
            style.reverse = value.ends_with("-reverse");
        }
        "flex-wrap" => style.wrap = value == "wrap",
        "justify-content" => style.justify = alignment(value),
        "align-items" => style.align_items = item_alignment(value),
        "align-self" => style.align_self = item_alignment(value),
        "flex-grow" => {
            if let Ok(n) = value.parse() {
                style.grow = n;
            }
        }
        "flex-shrink" => {
            if let Ok(n) = value.parse() {
                style.shrink = n;
            }
        }
        "order" => {
            if let Ok(n) = value.parse() {
                style.order = n;
            }
        }
        "grid-template-columns" => {
            style.tracks = value
                .split(' ')
                .filter(|t| !t.is_empty())
                .map(|t| track(t, font_size))
                .collect();
        }
        "grid-column" => {
            style.span = value
                .strip_prefix("span ")
                .and_then(|n| n.trim().parse().ok());
        }
        "grid-area" => style.area = grid_area(value).or(style.area),
        "gap" => {
            if let Some(l) = len(value) {
                style.gap_column = l;
                style.gap_row = l;
            }
        }
        "column-gap" => style.gap_column = len(value).unwrap_or(style.gap_column),
        "row-gap" => style.gap_row = len(value).unwrap_or(style.gap_row),
        "padding" => set_sides(&mut style.padding, [0, 1, 2, 3], len(value)),
        "padding-inline" => set_sides(&mut style.padding, [0, 1], len(value)),
        "padding-block" => set_sides(&mut style.padding, [2, 3], len(value)),
        "padding-inline-start" => set_sides(&mut style.padding, [0], len(value)),
        "padding-inline-end" => set_sides(&mut style.padding, [1], len(value)),
        "padding-block-start" => set_sides(&mut style.padding, [2], len(value)),
        "padding-block-end" => set_sides(&mut style.padding, [3], len(value)),
        "margin-inline-start" => set_sides(&mut style.margin, [0], len(value)),
        "margin-inline-end" => set_sides(&mut style.margin, [1], len(value)),
        "margin-block-start" => set_sides(&mut style.margin, [2], len(value)),
        "margin-block-end" => set_sides(&mut style.margin, [3], len(value)),
        "width" => set_sides(&mut style.size, [0], len(value)),
        "height" => set_sides(&mut style.size, [1], len(value)),
        "min-width" => set_sides(&mut style.min, [0], len(value)),
        "min-height" => set_sides(&mut style.min, [1], len(value)),
        // `none`, no limit, is what a maximum of `Auto` writes.
        // `FitRoom`'s maximum is the room past the pins, which [`tried`]
        // measures and which takes the place of any other.
        "max-width" | "max-height" if value.starts_with("calc(100% -") => {
            let axis = usize::from(name == "max-height");
            if let Some(room) = style.room.get_mut(axis) {
                *room = true;
            }
            set_sides(&mut style.max, [axis], Some(Len::Auto));
        }
        "max-width" => set_sides(&mut style.max, [0], limit(value, font_size)),
        "max-height" => set_sides(&mut style.max, [1], limit(value, font_size)),
        "position-try-fallbacks" => {
            style.flips = match value {
                "flip-block" => Flips::Block,
                "flip-inline" => Flips::Inline,
                "none" => Flips::None,
                _ => Flips::Both,
            }
        }
        "position-try-order" => {
            style.try_order = match value {
                "most-inline-size" => Some(0),
                "most-block-size" => Some(1),
                _ => None,
            }
        }
        // `Shift` unsets the `unsafe` the sheet puts before a `PinAnchor`
        // panel's alignment, so a browser slides the panel onto the page.
        "--buri-over-x" | "--buri-over-y" if value == "initial" => {
            if let Some(shift) = style.shift.get_mut(usize::from(name == "--buri-over-y")) {
                *shift = true;
            }
        }
        "aspect-ratio" => style.aspect = value.parse().ok().filter(|r: &f32| *r > 0.0),
        "position" => {
            style.fixed = value == "fixed";
            style.absolute = style.fixed || value == "absolute";
            style.sticky = value == "sticky";
            style.relative = value == "relative";
            // A box in the flow is placed against no anchor.
            style.escape = false;
        }
        // `Position(.PinAnchor)` and a tooltip's bubble: the stylesheet writes
        // `position: fixed` and then the anchor the box is placed against,
        // its nearest `Flow` box ([`repinned`]) — absolute, not fixed — out
        // of every ancestor's clip and in the top layer
        // (#168, #351, #352). Declared after `position`, so it wins over the
        // `fixed` that line set.
        "position-anchor" => {
            if value != "auto" && style.absolute {
                style.fixed = false;
                style.escape = true;
            }
        }
        // `Position(.PinAnchor)`'s sibling from the other side: `VisuallyHidden`
        // paints nothing. The stylesheet's sr-only clip would leave one pixel;
        // this marker makes the painter draw the subtree not at all, while the
        // node stays in the scene for the accessible name (#188).
        "--buri-visually-hidden" => style.hidden = true,
        "anchor-name" => style.anchor = value != "none",
        // An integer, or `auto`, which parses as none.
        "z-index" => style.z = value.parse().ok(),
        "top-layer" => style.top = value == "true",
        "inset-inline-start" => set_sides(&mut style.inset, [0], len(value)),
        "inset-inline-end" => set_sides(&mut style.inset, [1], len(value)),
        "inset-block-start" => set_sides(&mut style.inset, [2], len(value)),
        "inset-block-end" => set_sides(&mut style.inset, [3], len(value)),
        // A textarea reads `visible` as `auto`, so it always clips: Blink's
        // `StyleAdjuster` makes it a scroll container whatever it was given.
        "overflow" => {
            style.clipped = [value != "visible" || scrolls(style); 2];
            style.clip = [value == "clip"; 2];
        }
        "overflow-x" => {
            style.clipped[0] = value != "visible" || scrolls(style);
            style.clip[0] = value == "clip";
        }
        "overflow-y" => {
            style.clipped[1] = value != "visible" || scrolls(style);
            style.clip[1] = value == "clip";
        }

        "background-color" => {
            style.background = match colour(value) {
                Some(Spec::Value(c)) => c,
                Some(Spec::Inherit) => parent.background,
                _ => Rgba::CLEAR,
            };
        }
        "color" => {
            style.colour = match colour(value) {
                Some(Spec::Value(c)) => c,
                Some(Spec::Transparent) => Rgba::CLEAR,
                _ => parent.colour,
            };
        }
        "border-width" => set_sides(&mut style.border_width, [0, 1, 2, 3], len(value)),
        "border-inline-start-width" => set_sides(&mut style.border_width, [0], len(value)),
        "border-inline-end-width" => set_sides(&mut style.border_width, [1], len(value)),
        "border-block-start-width" => set_sides(&mut style.border_width, [2], len(value)),
        "border-block-end-width" => set_sides(&mut style.border_width, [3], len(value)),
        "border-color" => {
            style.border_colour = match colour(value) {
                Some(Spec::Value(c)) => Some(c),
                Some(Spec::Transparent) => Some(Rgba::CLEAR),
                // `inherit`, and a `var()` nothing defined: back to the
                // element's own colour, which is where a border with no
                // declaration starts.
                _ => None,
            };
        }
        "border-style" => style.border_style = [border(value); 4],
        "border-inline-start-style" => style.border_style[0] = border(value),
        "border-inline-end-style" => style.border_style[1] = border(value),
        "border-block-start-style" => style.border_style[2] = border(value),
        "border-block-end-style" => style.border_style[3] = border(value),
        "border-radius" => set_sides(&mut style.radii, [0, 1, 2, 3], len(value)),
        "border-start-start-radius" => set_sides(&mut style.radii, [0], len(value)),
        "border-start-end-radius" => set_sides(&mut style.radii, [1], len(value)),
        "border-end-start-radius" => set_sides(&mut style.radii, [2], len(value)),
        "border-end-end-radius" => set_sides(&mut style.radii, [3], len(value)),
        "opacity" => {
            if let Ok(o) = value.parse::<f32>() {
                style.opacity = o.clamp(0.0, 1.0);
            }
        }
        "box-shadow" => style.shadow = shadows(value, font_size),
        // `blur(<length>)`, the one backdrop filter the vocabulary writes. A
        // radius in anything but a length is no blur, so it stays zero.
        "backdrop-filter" => {
            if let Some(Len::Px(n)) = value
                .strip_prefix("blur(")
                .and_then(|v| v.strip_suffix(')'))
                .and_then(|v| length(v.trim(), font_size))
            {
                style.backdrop_blur = n.max(0.0);
            }
        }
        // The one transform the vocabulary writes. An unreadable one is
        // ignored, which is what a browser does with a declaration it cannot
        // parse.
        "transform" => style.translate = translate(value, font_size).or(style.translate),
        "list-style-type" => {
            style.marker = match value {
                "disc" => Marker::Disc,
                "decimal" => Marker::Decimal,
                _ => Marker::None,
            };
        }

        "font-size" => {
            style.font_size = match len(value) {
                Some(Len::Px(n)) => n.max(0.0),
                Some(Len::Percent(p)) => parent.font_size * p / 100.0,
                _ => style.font_size,
            };
        }
        "font-weight" => style.weight = value.parse().unwrap_or(style.weight),
        "font-style" => style.italic = value == "italic",
        "font-variant-numeric" => {
            style.figures = match value {
                "tabular-nums" => Some(FeatureTag::new(b"tnum")),
                "proportional-nums" => Some(FeatureTag::new(b"pnum")),
                _ => None,
            };
        }
        "line-height" => style.line_height = value.parse().unwrap_or(style.line_height),
        "letter-spacing" => {
            if let Some(Len::Px(n)) = len(value) {
                style.letter_spacing = n;
            }
        }
        "text-align" => {
            style.align_text = match value {
                "center" => cosmic_text::Align::Center,
                "end" => cosmic_text::Align::End,
                "justify" => cosmic_text::Align::Justified,
                _ => cosmic_text::Align::Left,
            };
        }
        "text-transform" => {
            style.case = match value {
                "uppercase" => Case::Upper,
                "lowercase" => Case::Lower,
                "capitalize" => Case::Capitalize,
                _ => Case::None,
            };
        }
        "text-decoration-line" => {
            style.decoration = match value {
                "underline" => Decoration::Underline,
                "line-through" => Decoration::LineThrough,
                _ => Decoration::None,
            };
        }
        "text-wrap" => {
            style.nowrap = value == "nowrap";
            style.balance = value == "balance";
            style.pretty = value == "pretty";
        }
        // `none` is the value `Truncate(0)` writes, and it parses to no limit.
        "-webkit-line-clamp" => style.clamp = value.parse().ok().filter(|&n| n > 0),
        // What a widget draws for itself. Unknown shapes draw nothing, which is
        // the rule every other property here follows.
        "mark" => {
            style.mark = match value {
                "thumb" => Mark::Thumb,
                "tick" => Mark::Tick,
                "dot" => Mark::Dot,
                _ => Mark::None,
            };
        }
        // What the input accepts. A secret is masked; an `<input>` is one line
        // and a `textarea` is the one kind that is not, so the rest is the
        // difference the sheet's own reset leaves — which is none.
        "field" => {
            style.field = true;
            style.masked = value == "password";
            style.nowrap = value != "multiline";
            style.editor = if value == "multiline" {
                Editor::Lines
            } else {
                Editor::Line
            };
            style.button = match value {
                "number" => FieldButton::Spin,
                "search" => FieldButton::Clear,
                _ => FieldButton::None,
            };
            // A textarea scrolls: it cuts its lines off at its padding box.
            if scrolls(style) {
                style.clipped = [true; 2];
                style.clip = [false; 2];
            }
        }
        // A slider's bounds and where its thumb sits. Bounds that are not two
        // numbers leave the box a box, which is the rule an unreadable image
        // source and an unknown mark both follow.
        "range" => style.range = Slider::read(value),
        // The hint an empty field draws. The scene writes one only where there
        // is one to write, so an empty value here is a hint of nothing rather
        // than a hint that is blank.
        "placeholder" => {
            style.placeholder = (!value.is_empty()).then(|| value.to_string());
        }
        // `font-family` picks between the two bundled families: the fixed-pitch
        // one where a browser would set a monospace face — `FontFamily(.Mono)`,
        // whose stack names `monospace` — and the proportional one for
        // everything else, `ui-serif` included, since the archive carries no
        // serif face (#173). `cursor` paints nothing. Both parse so a scene
        // keeps them.
        "font-family" => style.mono = monospace(value),
        _ => {}
    }
}

/// Whether a browser would set a `font-family` list in a monospace face, given
/// only the generic families: the first generic family the list names decides.
///
/// A quoted family is a name, whatever it says, and the painter carries no
/// named face, so it falls through to the next family, the way a browser
/// without the face does (buri#356). A name may hold a comma or an escaped
/// quote, so the list is read the way CSS reads it rather than split.
fn monospace(value: &str) -> bool {
    let mut chars = value.chars();
    loop {
        // A quoted name stands in the family as its opening quote, which no
        // generic family matches.
        let mut family = String::new();
        while let Some(c) = chars.next() {
            match c {
                ',' => break,
                '"' | '\'' => {
                    family.push(c);
                    while let Some(inner) = chars.next() {
                        match inner {
                            '\\' => {
                                chars.next();
                            }
                            _ if inner == c => break,
                            _ => {}
                        }
                    }
                }
                _ => family.push(c),
            }
        }
        if family.is_empty() {
            return false;
        }
        match family.trim() {
            "monospace" | "ui-monospace" => return true,
            "serif" | "sans-serif" | "ui-serif" | "ui-sans-serif" | "system-ui" => return false,
            _ => {}
        }
    }
}

fn border(value: &str) -> Border {
    match value {
        "none" => Border::None,
        "dashed" => Border::Dashed,
        _ => Border::Solid,
    }
}

fn set_sides<const N: usize>(sides: &mut [Len], which: [usize; N], value: Option<Len>) {
    let Some(value) = value else { return };
    for i in which {
        if let Some(slot) = sides.get_mut(i) {
            *slot = value;
        }
    }
}

fn length(value: &str, font_size: f32) -> Option<Len> {
    if value == "auto" {
        return Some(Len::Auto);
    }
    if let Some(n) = value.strip_suffix("px") {
        return n.parse().ok().map(Len::Px);
    }
    if let Some(n) = value.strip_suffix("rem") {
        return n.parse::<f32>().ok().map(|n| Len::Px(n * REM));
    }
    // After `rem`, which ends in the same two letters. An em is the element's
    // own text size, and the caller passes the size in force where the
    // declaration was written — so a `font-size` in em reads the size it
    // inherited, exactly as CSS resolves one.
    if let Some(n) = value.strip_suffix("em") {
        return n.parse::<f32>().ok().map(|n| Len::Px(n * font_size));
    }
    if let Some(n) = value.strip_suffix('%') {
        return n.parse().ok().map(Len::Percent);
    }
    // A pin's percentage as a `Fallback` or a `FitRoom` re-reads it, of the
    // anchor's size: the anchor is the box a percentage is measured from here.
    if let Some(n) = value
        .strip_prefix("calc(anchor-size(")
        .and_then(|rest| rest.split_once(", 100%) * "))
        .and_then(|(_, n)| n.strip_suffix(" / 100)"))
    {
        return n.parse().ok().map(Len::Percent);
    }
    value.parse().ok().map(Len::Px)
}

/// A maximum: a length, or `none`.
fn limit(value: &str, font_size: f32) -> Option<Len> {
    if value == "none" {
        return Some(Len::Auto);
    }
    length(value, font_size)
}

/// `translate(<length>,<length>)`, the one transform the sheet writes.
fn translate(value: &str, font_size: f32) -> Option<(Len, Len)> {
    let inner = value.trim().strip_prefix("translate(")?.strip_suffix(')')?;
    let (x, y) = inner.split_once(',')?;
    Some((length(x.trim(), font_size)?, length(y.trim(), font_size)?))
}

fn track(value: &str, font_size: f32) -> Len {
    if let Some(n) = value.strip_suffix("fr") {
        // A `fr` track shares the leftover room; the painter carries the share
        // as a percentage of it, which is what one track of `n` fr resolves to
        // once the tracks are summed.
        return n.parse().ok().map_or(Len::Auto, |n: f32| Len::Percent(-n));
    }
    length(value, font_size).unwrap_or(Len::Auto)
}

/// `grid-area: <row>/<column>`, the one shorthand the sheet writes. Both halves
/// are line numbers, so `1/1` is the first cell — and the end of each span is
/// left to the row and column the box starts in, which is what CSS does with a
/// two-value `grid-area` too.
fn grid_area(value: &str) -> Option<(i16, i16)> {
    let (row, column) = value.split_once('/')?;
    Some((row.trim().parse().ok()?, column.trim().parse().ok()?))
}

fn alignment(value: &str) -> Option<AlignContent> {
    match value {
        "flex-start" => Some(AlignContent::FLEX_START),
        "center" => Some(AlignContent::CENTER),
        "flex-end" => Some(AlignContent::FLEX_END),
        "stretch" => Some(AlignContent::STRETCH),
        "space-between" => Some(AlignContent::SPACE_BETWEEN),
        "space-around" => Some(AlignContent::SPACE_AROUND),
        "space-evenly" => Some(AlignContent::SPACE_EVENLY),
        _ => None,
    }
}

/// The same seven as content alignment, read on the cross axis. `space-*` has
/// no item meaning: `align-items:space-between` is not a legal declaration, so
/// a browser drops it and `align-items` stays `normal`, which for a flex
/// container is stretch. The painter lands on the same stretch a browser does,
/// so a scene document that still carries the raw distribution paints the way
/// the sheet's `stretch` does.
fn item_alignment(value: &str) -> Option<AlignItems> {
    match value {
        "flex-start" => Some(AlignItems::FLEX_START),
        "center" => Some(AlignItems::CENTER),
        "flex-end" => Some(AlignItems::FLEX_END),
        "stretch" | "space-between" | "space-around" | "space-evenly" => Some(AlignItems::STRETCH),
        _ => None,
    }
}

/// Splits on a separator that is not inside brackets.
///
/// `color-mix(in srgb,rgb(1,2,3) 50%,transparent)` has commas in two meanings
/// and spaces inside a function, so neither `split(',')` nor `split(' ')` can
/// read one. Everything the painter takes apart by hand goes through this.
fn split_top(text: &str, separator: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if c == separator && depth == 0 => {
                out.push(text.get(start..at).unwrap_or(""));
                start = at + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(text.get(start..).unwrap_or(""));
    out
}

fn colour(value: &str) -> Option<Spec> {
    colour_at(value, 0)
}

/// How many `color-mix`es may nest. A theme can bind a token to a *faded*
/// token, so a chain of them nests one deep per link; past this a declaration
/// reads as a colour the painter does not know rather than as a recursion.
const MIX_DEPTH: usize = 4;

/// A colour declaration, with the nesting `color-mix` puts in bounded by
/// [`MIX_DEPTH`].
fn colour_at(value: &str, depth: usize) -> Option<Spec> {
    let value = value.trim();
    match value {
        "transparent" => return Some(Spec::Transparent),
        "inherit" => return Some(Spec::Inherit),
        _ => {}
    }
    // `Color.alpha` on a token: the token still decides the hue, and the
    // percentage decides how much of it there is. Read *after* the themes were
    // substituted, so what is left inside is a colour or an unbound name.
    if let Some(rest) = value.strip_prefix("color-mix(in srgb,") {
        if depth >= MIX_DEPTH {
            return None;
        }
        let inner = rest.strip_suffix(')')?;
        let [mixed, rest] = split_top(inner, ',')[..] else {
            return None;
        };
        if rest.trim() != "transparent" {
            return None;
        }
        let [base, share] = split_top(mixed.trim(), ' ')[..] else {
            return None;
        };
        let fraction = share.trim().strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
        return match colour_at(base, depth + 1)? {
            Spec::Value(c) => Some(Spec::Value(Rgba {
                a: (c.a * fraction).clamp(0.0, 1.0),
                ..c
            })),
            // Nothing bound the token, so the mix is a colour that is not
            // there — which is what every property already does with one.
            Spec::Token => Some(Spec::Token),
            Spec::Transparent => Some(Spec::Transparent),
            Spec::Inherit => None,
        };
    }
    if value.starts_with("var(") {
        return Some(Spec::Token);
    }
    let inner = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))?;
    let inner = inner.strip_suffix(')')?;
    let mut parts = inner.split(',').map(str::trim);
    let r = parts.next()?.parse().ok()?;
    let g = parts.next()?.parse().ok()?;
    let b = parts.next()?.parse().ok()?;
    let a = match parts.next() {
        Some(a) => a.parse::<f32>().ok()?.clamp(0.0, 1.0),
        None => 1.0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(Spec::Value(Rgba { r, g, b, a }))
}

/// Every layer of a `box-shadow`, in the order they were written.
///
/// A layer this cannot read drops the whole declaration, which is what a
/// browser does with one invalid value in a list — and what the unbound-token
/// picture in `sweep_themes_tokens` already pins for the one-layer spelling.
fn shadows(value: &str, font_size: f32) -> Vec<Shadow> {
    let mut out = Vec::new();
    for layer in split_top(value, ',') {
        match shadow(layer.trim(), font_size) {
            Some(one) => out.push(one),
            None => return Vec::new(),
        }
    }
    out
}

/// `<x> <y> <blur> <spread> <colour>`.
fn shadow(value: &str, font_size: f32) -> Option<Shadow> {
    let mut parts = split_top(value, ' ').into_iter().filter(|p| !p.is_empty());
    let px = |v: Option<&str>| match length(v?, font_size) {
        Some(Len::Px(n)) => Some(n),
        _ => Some(0.0),
    };
    let x = px(parts.next())?;
    let y = px(parts.next())?;
    let blur = px(parts.next())?;
    let spread = px(parts.next())?;
    let colour = match colour(parts.next()?)? {
        Spec::Value(c) => c,
        _ => return None,
    };
    Some(Shadow {
        x,
        y,
        blur,
        spread,
        colour,
    })
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// **The one rounding policy.** A layout number becomes a device pixel here and
/// nowhere else, and what is rounded is the box's *absolute* edge — its left
/// and its right, never its width — so two boxes that share an edge share a
/// pixel column. Half rounds up, which is one add and one floor and therefore
/// the same instruction sequence on both platforms.
fn px(v: f32) -> i32 {
    if v.is_nan() {
        0
    } else {
        (v + 0.5).floor() as i32
    }
}

fn dimension(len: Len) -> Dimension {
    match len {
        Len::Auto => Dimension::auto(),
        Len::Px(n) => Dimension::length(n),
        Len::Percent(p) => Dimension::percent(p / 100.0),
    }
}

fn dimension_auto(len: Len) -> LengthPercentageAuto {
    match len {
        Len::Auto => LengthPercentageAuto::auto(),
        Len::Px(n) => LengthPercentageAuto::length(n),
        Len::Percent(p) => LengthPercentageAuto::percent(p / 100.0),
    }
}

fn spacing(len: Len) -> LengthPercentage {
    match len {
        Len::Auto | Len::Px(0.0) => LengthPercentage::length(0.0),
        Len::Px(n) => LengthPercentage::length(n),
        Len::Percent(p) => LengthPercentage::percent(p / 100.0),
    }
}

/// Whether a wrapping column's own styles give it a height to break against.
///
/// A `flex-direction:column;flex-wrap:wrap` box breaks into side-by-side tracks
/// only against a *definite* height, or against its `max-height` when its
/// height is not definite. A browser keeps a grown or content-sized column's
/// height indefinite and lays its children out in one track, where `taffy`
/// breaks one against whatever room its parent leaves; so a column grown by
/// the label reset wrapped where Chrome does not (buri#162).
///
/// A pixel height or maximum is one whatever holds the box, and so is a
/// percentage or a pair of block insets on a box out of the flow, whose
/// containing block has a size by the time it is laid out.
fn breaks_alone(c: &Computed) -> bool {
    definite_alone(c) || matches!(c.max[1], Len::Px(_))
}

/// Turns `flex-wrap` on for each wrapping column whose height the box holding
/// it makes definite, where [`breaks_alone`] left it off. A browser breaks
/// such a column against that height:
///
///  * a percentage height, of a parent whose height is definite;
///  * stretched across a single-line flex row, or a grid, of definite height;
///  * flexed in a column, with a minimum height of its own or a clipped
///    overflow. Blink fixes a flex item's main size before laying it out, so
///    it breaks against the height it flexed to even where the column's
///    height is not definite. Its `min-height: auto` otherwise keeps it as
///    tall as its one track, which never breaks.
///
/// And against a maximum height, a pixel one or a percentage of a definite
/// parent's. Answers the columns that break against a maximum with no
/// definite height, each after every one inside it, for [`settle_maximums`],
/// and the columns flexed in a column whose height is not definite, which
/// `taffy` breaks only once their height is, for [`hold_flexed`].
///
/// Also drops each percentage height, minimum or maximum of a box whose
/// parent is flexed in a column with a height that is not definite, or is
/// held by [`settle_maximums`]: a height becomes `auto`, a minimum zero and a
/// maximum none, as Blink resolves a percentage of an indefinite height. Such
/// a parent's height is not definite in a browser (Blink's
/// `is_initial_block_size_indefinite`: neither the column's height nor the
/// parent's flex basis is), where `taffy` resolves a percentage against the
/// height it flexed to.
///
/// The page itself is not definite: a browser's body grows with its content.
fn wrap_columns(
    scene: &Scene,
    styles: &[Computed],
    tree: &mut TaffyTree<usize>,
    ids: &[Option<NodeId>],
) -> Result<(Vec<NodeId>, Vec<NodeId>), String> {
    let fail = |e| format!("layout: {e}");
    let mut capped_alone = Vec::new();
    let mut flexed = Vec::new();
    // Each node beside its parent's style, or `None` for the page, an
    // unstyled column; whether that parent's height is definite; and whether
    // it is a flex item of a column whose height is not definite.
    let mut stack: Vec<(usize, Option<&Computed>, bool, bool)> = scene
        .roots
        .iter()
        .map(|&root| (root, None, false, false))
        .collect();
    while let Some((index, parent, held, loose)) = stack.pop() {
        let Some(c) = styles.get(index) else {
            continue;
        };
        let out = c.absolute || c.fixed;
        let held = held && !out;
        let definite = definite_alone(c) || held && parent.is_some_and(|p| holds_definite(p, c));
        let capped = match c.max[1] {
            Len::Px(_) => true,
            Len::Percent(_) => held,
            Len::Auto => false,
        };
        let in_column = !out && parent.is_none_or(|p| p.flow == Flow::Flex && p.column);
        let auto = match c.size[1] {
            Len::Auto => true,
            Len::Percent(_) => !held && !out,
            Len::Px(_) => false,
        };
        let grows_past = in_column && auto && c.min[1] == Len::Auto && !c.scroller();
        let id = ids.get(index).copied().flatten();
        let percent = |len: Len| matches!(len, Len::Percent(_));
        let resolves = percent(c.size[1]) || percent(c.min[1]) || percent(c.max[1]);
        if let Some(id) = id.filter(|_| loose && !out && resolves) {
            let mut style = tree.style(id).map_err(fail)?.clone();
            if percent(c.size[1]) {
                style.size.height = Dimension::auto();
            }
            if percent(c.min[1]) {
                style.min_size.height = LengthPercentageAuto::length(0.0);
            }
            if percent(c.max[1]) {
                style.max_size.height = LengthPercentageAuto::auto();
            }
            tree.set_style(id, style).map_err(fail)?;
        }
        if let Some(id) = id.filter(|_| c.column && c.wrap) {
            if capped || definite_alone(c) || (definite || in_column) && !grows_past {
                let mut style = tree.style(id).map_err(fail)?.clone();
                style.flex_wrap = FlexWrap::Wrap;
                tree.set_style(id, style).map_err(fail)?;
            }
            if capped && !definite {
                capped_alone.push(id);
            } else if !definite && in_column && !grows_past {
                flexed.push(id);
            }
        }
        if let Some(node) = scene.node(index) {
            let loose = !definite && (in_column || capped);
            stack.extend(
                node.children
                    .iter()
                    .map(|&child| (child, Some(c), definite, loose)),
            );
        }
    }
    capped_alone.reverse();
    Ok((capped_alone, flexed))
}

/// Whether a box's own styles make its height definite: a pixel height, or a
/// percentage or a pair of block insets on a box out of the flow.
fn definite_alone(c: &Computed) -> bool {
    let out = c.absolute || c.fixed;
    matches!(c.size[1], Len::Px(_))
        || (out && c.size[1] != Len::Auto)
        || (out && c.inset[2] != Len::Auto && c.inset[3] != Len::Auto)
}

/// Whether a parent `p` whose height is definite makes its child `c`'s height
/// definite too: a percentage of it, a column's flexed item, or an item
/// stretched across a single-line row or a grid.
fn holds_definite(p: &Computed, c: &Computed) -> bool {
    let stretched = matches!(
        c.align_self.or(p.align_items),
        None | Some(AlignItems::STRETCH)
    );
    match c.size[1] {
        Len::Px(_) | Len::Percent(_) => true,
        Len::Auto => match p.flow {
            Flow::Flex => p.column || (!p.wrap && stretched),
            Flow::Grid => stretched,
            Flow::Table | Flow::TableRow => false,
        },
    }
}

fn taffy_style(c: &Computed) -> Style {
    // `taffy` gives `Hidden` no automatic minimum and keeps it for `Clip`
    // and `Visible`, as a browser does for a scroll container and for a box
    // that only cuts.
    let overflow = |clipped: bool| {
        if c.scroller() {
            Overflow::Hidden
        } else if clipped {
            Overflow::Clip
        } else {
            Overflow::Visible
        }
    };
    Style {
        display: match c.flow {
            Flow::Flex => Display::Flex,
            Flow::Grid | Flow::Table | Flow::TableRow => Display::Grid,
        },
        flex_direction: match (c.column, c.reverse) {
            (true, false) => FlexDirection::Column,
            (true, true) => FlexDirection::ColumnReverse,
            (false, false) => FlexDirection::Row,
            (false, true) => FlexDirection::RowReverse,
        },
        // A column wraps here only where its own styles give it a height to
        // break against; [`wrap_columns`] turns it on where the box holding it
        // does.
        flex_wrap: if c.wrap && (!c.column || breaks_alone(c)) {
            FlexWrap::Wrap
        } else {
            FlexWrap::NoWrap
        },
        // A single-line field centres its one line down its box: a browser
        // distributes an `<input>`'s content-box height above and below the
        // editor whatever the box's height, which is why a 36px control with no
        // block padding reads centred. The control lowers to a flex column, so
        // its main axis is the block one and `justify-content: center` is where
        // that centring lives — a lever the `ui/style` vocabulary does not
        // expose, so the painter supplies it for the control it recognises
        // (#165). A multiline field keeps its lines at the top, and an author's
        // own `justify-content` still wins.
        justify_content: c
            .justify
            .or((c.field && c.nowrap && c.column).then_some(AlignContent::CENTER)),
        align_items: c.align_items,
        align_self: c.align_self,
        flex_grow: c.grow,
        flex_shrink: c.shrink,
        // A flex item sizes from its content rather than from `auto` meaning
        // zero, which is what a box holding one text run wants.
        flex_basis: Dimension::auto(),
        grid_template_columns: c.tracks.iter().map(|t| grid_track(*t)).collect(),
        grid_row: match c.area {
            Some((row, _)) => Line::from_line_index(row),
            None => Line::from_span(1),
        },
        grid_column: match c.area {
            Some((_, column)) => Line::from_line_index(column),
            None => c.span.map_or(Line::from_span(1), Line::from_span),
        },
        gap: Size {
            width: spacing(c.gap_column),
            height: spacing(c.gap_row),
        },
        padding: Rect {
            left: spacing(c.padding[0]),
            right: spacing(c.padding[1]),
            top: spacing(c.padding[2]),
            bottom: spacing(c.padding[3]),
        },
        // A margin the vocabulary writes is a `Bleed`, so it is negative:
        // the child reaches past its parent's edge and overlaps whatever it
        // finds there.
        // The run in a single-line field is its editor, which stops short of
        // the field's button ([`button_room`]).
        margin: Rect {
            left: dimension_auto(c.margin[0]),
            right: if !c.field && c.editor == Editor::Line && c.button != FieldButton::None {
                LengthPercentageAuto::length(button_room(c))
            } else {
                dimension_auto(c.margin[1])
            },
            top: dimension_auto(c.margin[2]),
            bottom: dimension_auto(c.margin[3]),
        },
        border: {
            let w = c.border_widths();
            Rect {
                left: LengthPercentage::length(w[0]),
                right: LengthPercentage::length(w[1]),
                top: LengthPercentage::length(w[2]),
                bottom: LengthPercentage::length(w[3]),
            }
        },
        size: Size {
            width: dimension(c.size[0]),
            height: dimension(c.size[1]),
        },
        min_size: Size {
            width: dimension_auto(c.min[0]),
            height: dimension_auto(c.min[1]),
        },
        max_size: Size {
            width: dimension_auto(c.max[0]),
            height: dimension_auto(c.max[1]),
        },
        aspect_ratio: c.aspect,
        position: if c.absolute {
            Position::Absolute
        } else {
            Position::Relative
        },
        // **A sticky box keeps its static position.** Its inset is the edge it
        // would be held at once a scrollport crossed it, and a snapshot has no
        // scrolling, so a browser applies none of it — while `taffy`, which
        // has only `relative` and `absolute`, would take the same numbers as a
        // relative offset and move the box.
        inset: if c.sticky {
            Rect::auto()
        } else {
            Rect {
                left: dimension_auto(c.inset[0]),
                right: dimension_auto(c.inset[1]),
                top: dimension_auto(c.inset[2]),
                bottom: dimension_auto(c.inset[3]),
            }
        },
        overflow: Point {
            x: overflow(c.clipped[0]),
            y: overflow(c.clipped[1]),
        },
        ..Style::default()
    }
}

fn grid_track(len: Len) -> GridTemplateComponent<String> {
    let sizing = match len {
        // A negative percent is how `track` carries `<n>fr`, `-0` for `0fr`.
        Len::Percent(p) if p.is_sign_negative() => TrackSizingFunction {
            min: MinTrackSizingFunction::AUTO,
            max: MaxTrackSizingFunction::fr(-p),
        },
        Len::Percent(p) => TrackSizingFunction::from_percent(p / 100.0),
        Len::Px(n) => TrackSizingFunction::from_length(n),
        Len::Auto => TrackSizingFunction::AUTO,
    };
    GridTemplateComponent::Single(sizing)
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

/// A `FontSystem` with the bundled faces in it and nothing else: the three
/// weights of the primary family, and the one fallback face.
///
/// **The fallback is what turns a missing glyph into a glyph rather than a
/// `.notdef` box.** A run is shaped in [`FAMILY`] first; a scalar it does not
/// carry — a chevron, a check mark, a bullet — is one `cosmic_text` then looks
/// for in a fallback face. Its fallback search ends by trying **every face in
/// the database** for the missing scalar, so putting the fallback face in the
/// database is the whole of what makes it reachable: the primary family is
/// tried first and the fallback only where the primary comes up short, which is
/// the order a CSS `font-family: Roboto, "DejaVu Sans"` stack states.
///
/// `new_with_locale_and_db` rather than `new_with_fonts`, for two reasons: the
/// second reads the machine's locale, and neither calls `load_system_fonts`.
/// What the platform still contributes is a list of fallback family *names* —
/// "Noto Sans", "Apple Symbols" — and none of them is in this database, so they
/// resolve to nothing on every host and the two bundled families are the only
/// faces a glyph can come from. That is what keeps a golden the same on Linux
/// and on macOS: the fallback a missing glyph reaches is the bundled face,
/// whichever host paints it.
fn font_system() -> FontSystem {
    let mut db = fontdb::Database::new();
    for face in [REGULAR, BOLD, ITALIC, FALLBACK] {
        db.load_font_source(fontdb::Source::Binary(Arc::new(face)));
    }
    db.set_sans_serif_family(FAMILY);
    db.set_serif_family(FAMILY);
    db.set_monospace_family(FAMILY);
    FontSystem::new_with_locale_and_db("en-US".to_string(), db)
}

/// The monospace `FontSystem`, kept apart from the proportional one: the one
/// fixed-pitch face, and [`FALLBACK`] for the scalars it does not carry.
///
/// **Kept apart is the whole of the cross-host safety.** A run set in
/// [`MONO_FAMILY`] is shaped in the mono face first and reaches [`FALLBACK`]
/// only for a glyph the mono face lacks; because this database holds no face
/// that overlaps [`FALLBACK`] on a shared script, the fallback a missing glyph
/// reaches is the same face on every host. The proportional [`font_system`]
/// never sees this face, so nothing that is not monospace can be pulled onto
/// it — the Cyrillic `снимок` golden, and every other non-mono picture, is
/// byte-for-byte what it was before the fixed-pitch face was bundled.
fn mono_font_system() -> FontSystem {
    let mut db = fontdb::Database::new();
    for face in [MONO, FALLBACK] {
        db.load_font_source(fontdb::Source::Binary(Arc::new(face)));
    }
    db.set_sans_serif_family(MONO_FAMILY);
    db.set_serif_family(MONO_FAMILY);
    db.set_monospace_family(MONO_FAMILY);
    FontSystem::new_with_locale_and_db("en-US".to_string(), db)
}

/// The proportional and monospace shapers and glyph rasterizers, side by side.
///
/// A run set in a monospace `font-family` is shaped and rasterized against
/// [`mono_font_system`]; every other run against the proportional
/// [`font_system`]. Two `FontSystem`s rather than one shared database because a
/// shared one lets `cosmic_text`'s fallback pull the fixed-pitch face onto a
/// glyph a non-mono run needed, and that choice is not stable across hosts
/// (#173). Selection is by the run's inherited `mono` flag: [`system`] for a
/// measure, [`pair`] for a paint, which draws the glyphs through the same
/// system's cache the shaping used.
///
/// [`system`]: Fonts::system
/// [`pair`]: Fonts::pair
struct Fonts {
    prop: FontSystem,
    prop_cache: SwashCache,
    mono: FontSystem,
    mono_cache: SwashCache,
}

impl Fonts {
    fn new() -> Self {
        Self {
            prop: font_system(),
            prop_cache: SwashCache::new(),
            mono: mono_font_system(),
            mono_cache: SwashCache::new(),
        }
    }

    /// The `FontSystem` a run of this kind is shaped in.
    fn system(&mut self, mono: bool) -> &mut FontSystem {
        if mono { &mut self.mono } else { &mut self.prop }
    }

    /// The `FontSystem` and its `SwashCache`, for a paint that shapes and then
    /// rasterizes: both must be the same kind, so a glyph is drawn from the
    /// face it was shaped in.
    fn pair(&mut self, mono: bool) -> (&mut FontSystem, &mut SwashCache) {
        if mono {
            (&mut self.mono, &mut self.mono_cache)
        } else {
            (&mut self.prop, &mut self.prop_cache)
        }
    }
}

thread_local! {
    /// The shaper and the glyph rasterizer, kept for the life of the thread.
    ///
    /// **Reuse, not state.** Both are caches over an immutable font database — a
    /// shaped run keyed by its text and attributes, a glyph image keyed by its
    /// cache key — so the second render of a scene reads what the first computed
    /// and answers the same bytes. What it saves is real: parsing the three faces
    /// and warming the caches is most of the cost of painting one small tree, and a
    /// suite paints one per `test` block.
    ///
    /// A thread local rather than a static, because `SwashCache` is not `Sync` and
    /// nothing here wants a lock on the paint path. A suite paints on the thread
    /// that ran the block, so the cache is warm exactly where the work is.
    ///
    /// `the_same_scene_renders_to_the_same_bytes_twice` is the assertion that
    /// reuse is invisible, and every golden in `cli/tests/repositories/ui/` is the
    /// same assertion at fourteen scenes at once: a cache that changed an answer
    /// would move a picture.
    static FACES: std::cell::RefCell<Fonts> = std::cell::RefCell::new(Fonts::new());
}

/// What a blurred shadow's coverage bytes are a function of: the region it is
/// computed in, where the shape sits inside it, the shape's size, its corner
/// radii and the blur radius. Floats are held by their bits so the key is
/// `Eq` and `Hash` and two shapes that are the same shape hit the same entry.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ShadowKey {
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    rw: i32,
    rh: i32,
    radii: [[u32; 2]; 4],
    radius: u32,
}

/// A canvas-sized mask, zeroed, that goes back to [`SPARES`] when it is
/// dropped rather than to the allocator.
///
/// A paint asks for a canvas-sized mask for every clipped box, every border
/// that is not one stroke and every shadow, and each one written over only
/// the few rows its box covers. Allocating and freeing one each time is a
/// fresh run of zeroed pages from the system per box; reusing one is zeroing
/// the rows the last box wrote. `dirty` is that stretch (device pixels) and
/// every write to the mask must land inside it — the runtime's own tests check
/// the whole mask is zero again before it is kept.
struct Spare {
    mask: Option<Mask>,
    dirty: Box2,
}

impl Spare {
    fn new(width: u32, height: u32, dirty: Box2) -> Option<Self> {
        let len = (width as usize).checked_mul(height as usize)?;
        let kept = SPARES.with_borrow_mut(|spares| {
            let at = spares.iter().position(|data| data.len() == len)?;
            Some(spares.swap_remove(at))
        });
        let mask = match kept {
            Some(data) => Mask::from_vec(data, tiny_skia::IntSize::from_wh(width, height)?)?,
            None => Mask::new(width, height)?,
        };
        Some(Self {
            mask: Some(mask),
            dirty,
        })
    }
}

impl std::ops::Deref for Spare {
    type Target = Mask;
    #[expect(clippy::expect_used, reason = "only `drop` takes the mask")]
    fn deref(&self) -> &Mask {
        self.mask
            .as_ref()
            .expect("a spare holds its mask until it is dropped")
    }
}

impl std::ops::DerefMut for Spare {
    #[expect(clippy::expect_used, reason = "only `drop` takes the mask")]
    fn deref_mut(&mut self) -> &mut Mask {
        self.mask
            .as_mut()
            .expect("a spare holds its mask until it is dropped")
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        let Some(mask) = self.mask.take() else { return };
        let (w, h) = (mask.width() as i32, mask.height() as i32);
        let mut data = mask.take();
        let dirty = self.dirty;
        let (l, r) = (dirty.l.clamp(0, w) as usize, dirty.r.clamp(0, w) as usize);
        let (t, b) = (dirty.t.clamp(0, h) as usize, dirty.b.clamp(0, h) as usize);
        if l < r {
            for y in t..b {
                if let Some(row) = data.get_mut(y * w as usize + l..y * w as usize + r) {
                    row.fill(0);
                }
            }
        }
        #[cfg(test)]
        assert!(
            data.iter().all(|&b| b == 0),
            "a spare mask was written outside its dirty stretch"
        );
        SPARES.with_borrow_mut(|spares| {
            // Spares of another canvas's size are no use to this one.
            spares.retain(|kept| kept.len() == data.len());
            if (spares.len() + 1) * data.len() <= SPARE_BYTES {
                spares.push(data);
            }
        });
    }
}

/// The most [`SPARES`] keeps, all told.
const SPARE_BYTES: usize = 64 << 20;

thread_local! {
    /// Zeroed canvas-sized masks waiting for a [`Spare`] to take them.
    static SPARES: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Blurred shadow coverage by the shape it was blurred from.
type Shadows = std::collections::HashMap<ShadowKey, std::rc::Rc<[u8]>>;

/// A text run's `(width, height)` by its node, the width it was asked at and
/// its wrap mode.
type Measures = std::collections::HashMap<(usize, u64, u8), (f32, f32)>;

/// The most blurred-shadow coverage [`SHADOW_CACHE`] holds at once: a few
/// hundred card-sized shadows, and a small fraction of one full-page canvas.
const SHADOW_CACHE_BYTES: usize = 16 << 20;

thread_local! {
    /// Blurred shadow coverage, cached for the life of the thread. A design
    /// system draws the same button dozens of times in a scene and the same
    /// card in every scene of a suite, and the blur is the same bytes each
    /// time, so it is worth computing once — the bytes are a function of the
    /// key alone, which is what lets an entry outlive the paint that made it.
    ///
    /// The value is the region's coverage bytes, not a canvas-sized mask, so an
    /// entry is the size of one shadow, and the second number is all of them
    /// together: past [`SHADOW_CACHE_BYTES`] the map starts again rather than
    /// growing with the suite. The map is never iterated — it is a keyed
    /// lookup — so it keeps the file's rule that nothing on the output path
    /// depends on hash order.
    static SHADOW_CACHE: std::cell::RefCell<(Shadows, usize)> =
        std::cell::RefCell::new((Shadows::new(), 0));

    /// A text run's laid-out extent, cached for the life of a paint.
    ///
    /// `taffy` asks the same run how large it is many times over — a flex or
    /// grid track resolves a run's size several ways in one pass, and a `fit`
    /// page runs the whole layout twice — so [`shape`] used to run hundreds of
    /// times for a few dozen runs. The layout only ever reads the `(width,
    /// height)` back, so that is what is cached, keyed by the node, the width
    /// it was asked at and the wrap mode. The style and text a node carries do
    /// not change inside a paint, so the node index names them.
    static MEASURE_CACHE: std::cell::RefCell<Measures> = std::cell::RefCell::new(Measures::new());
}

/// The characters a run is shaped from: the hint where there is nothing to
/// show, the mask where it is a password's, and otherwise what `text-transform`
/// made of it.
///
/// **A hint is never masked.** A browser draws a password's placeholder as it
/// was written and bullets only what was typed, which is the difference
/// between a prompt and a secret.
///
/// One bullet per `char`, which is what a browser draws and what keeps the box
/// the width the secret would have taken without the box holding it.
fn transformed(text: &str, style: &Computed) -> String {
    if let Some(hint) = style.hint(text) {
        return cased(hint, style.case);
    }
    if style.masked {
        return "\u{2022}".repeat(text.chars().count());
    }
    cased(text, style.case)
}

/// `text-transform`, applied.
fn cased(text: &str, case: Case) -> String {
    match case {
        Case::None => text.to_string(),
        Case::Upper => text.to_uppercase(),
        Case::Lower => text.to_lowercase(),
        Case::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut fresh = true;
            for c in text.chars() {
                if fresh {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                fresh = c.is_whitespace();
            }
            out
        }
    }
}

/// One run of text, shaped into a buffer at the given width, breaking where
/// `wrap` says it may.
///
/// `wrap` is [`Wrap::WordOrGlyph`] everywhere a picture is being laid out or
/// drawn, and [`Wrap::Word`] in the one place a run is asked how narrow it can
/// be made. A `.TextWrap(.NoWrap)` run overrides both: it has no break in it to
/// take.
///
/// **Both metrics are held to a device pixel**, and the line box's is the one
/// that matters: `.LineHeight(0.0)` is a style a program may write, `0` is a
/// value CSS accepts, and a shaper handed a zero line height panics rather than
/// laying anything out. A line box shorter than a pixel is not a picture either
/// way, so the floor is the honest answer and it is the same floor the size
/// takes.
fn shape(
    fonts: &mut FontSystem,
    text: &str,
    style: &Computed,
    width: Option<f32>,
    wrap: Wrap,
) -> Buffer {
    let size = style.font_size.max(1.0);
    let leading = (size * style.line_height).max(1.0);
    let mut buffer = Buffer::new(fonts, Metrics::new(size, leading));
    buffer.set_hinting(Hinting::Disabled);
    buffer.set_wrap(if style.nowrap { Wrap::None } else { wrap });
    buffer.set_size(width, None);

    let mut attrs = Attrs::new()
        .family(Family::Name(if style.mono { MONO_FAMILY } else { FAMILY }))
        .weight(Weight(style.weight))
        .cache_key_flags(CacheKeyFlags::DISABLE_HINTING);
    if style.italic {
        attrs = attrs.style(cosmic_text::Style::Italic);
    }
    if let Some(tag) = style.figures {
        attrs = attrs.font_features(FontFeatures {
            features: vec![Feature { tag, value: 1 }],
        });
    }
    if style.letter_spacing != 0.0 {
        attrs = attrs.letter_spacing(style.letter_spacing / size);
    }
    let mut content = transformed(text, style);
    lay(fonts, &mut buffer, &content, &attrs, style.align_text);

    // A clamp and a balance are answers about the run at the width it will
    // take. Width `Some(0.0)` is the one place a run is asked how narrow it
    // can be *made*, and neither changes that answer — the longest word is
    // still the longest word; `None` is max-content, which is one line
    // already.
    if let Some(room) = width.filter(|&w| w > 0.0) {
        if let Some(limit) = style.clamp {
            content = clamp(
                fonts,
                &mut buffer,
                &content,
                &attrs,
                style.align_text,
                limit,
            );
        }
        if style.balance {
            balance(fonts, &mut buffer, &content, &attrs, style.align_text, room);
        }
        if style.pretty {
            pretty(fonts, &mut buffer, &content, &attrs, style.align_text);
        }
    }
    buffer
}

/// A text run's laid-out `(width, height)` at a given width and wrap, shaping
/// it at most once per distinct question through [`MEASURE_CACHE`].
///
/// This is what the layout's measure closure asks, and the layout reads nothing
/// of a run but its extent — so the shaped [`Buffer`] never has to survive the
/// call, and a repeated question is a map lookup rather than a re-shape. The
/// key is the node (which fixes its text and style for the life of the paint),
/// the width, and the wrap mode; the answer is a pure function of those, so the
/// cache changes no layout it serves.
fn measured(
    fonts: &mut FontSystem,
    index: usize,
    text: &str,
    style: &Computed,
    width: Option<f32>,
    wrap: Wrap,
) -> (f32, f32) {
    let key = (
        index,
        width.map_or(u64::MAX, |w| u64::from(w.to_bits())),
        match wrap {
            Wrap::Word => 0,
            Wrap::WordOrGlyph => 1,
            _ => 2,
        },
    );
    if let Some(found) = MEASURE_CACHE.with(|cache| cache.borrow().get(&key).copied()) {
        return found;
    }
    let extent = extent(&shape(fonts, text, style, width, wrap));
    MEASURE_CACHE.with(|cache| cache.borrow_mut().insert(key, extent));
    extent
}

/// The size a browser gives the editor inside a field whose control names no
/// width, `(width, height)`: Chromium's `TextFieldIntrinsicInlineSize` and
/// `TextAreaIntrinsicInlineSize`, with `size` and `cols` at their default 20.
///
/// The width is twenty of the face's average characters, the average rounded
/// only where that rounds it up; an `<input>` adds what the face's glyph box
/// runs past one average character, rounded to a pixel. A textarea's
/// scrollbar takes no room, because the painter's scrollbars overlay. The
/// height is one line, or a textarea's two, whatever the value holds.
///
/// The face is the one the run is set in: the fixed-pitch one, else the
/// italic, else the bold for a weight past 500, the way font matching picks
/// among the faces bundled.
///
/// The run is the editor, so a single-line field's leaves room at its end for
/// the field's button ([`button_room`]), which a browser counts inside those
/// twenty characters: `TextFieldIntrinsicInlineSize` adds the spin button only
/// for a number field with a `min` and a `max`, which no field here has.
fn editor_size(style: &Computed) -> (f32, f32) {
    let [average, widest, units] = if style.mono {
        MONO_WIDTHS
    } else if style.italic {
        ITALIC_WIDTHS
    } else if style.weight > 500 {
        BOLD_WIDTHS
    } else {
        REGULAR_WIDTHS
    };
    let size = style.font_size.max(1.0);
    let average = average * size / units;
    let average = average.max(average.round());
    let leading = (size * style.line_height).max(1.0);
    match style.editor {
        Editor::Lines => ((average * 20.0).ceil(), leading * 2.0),
        _ => (
            ((average * 19.0 + (widest * size / units).round()).ceil() - button_room(style))
                .max(0.0),
            leading,
        ),
    }
}

/// Whether `style` is a textarea's, which a browser makes a scroll container
/// whatever its `overflow`: it cuts its lines off at its padding box, and as
/// a flex item it has no automatic minimum size.
impl Computed {
    /// Whether the box is a scroll container: `overflow` hidden, scroll or
    /// auto on either axis, which a flex item gives no automatic minimum.
    /// The other axis follows, `visible` computing to `auto` and `clip` to
    /// `hidden` (CSS Overflow 3 §3.1), so it is both axes or neither. `clip`
    /// alone cuts without making one.
    fn scroller(&self) -> bool {
        self.clipped
            .iter()
            .zip(self.clip)
            .any(|(&clipped, clip)| clipped && !clip)
    }

    /// The axes the box cuts what it holds on, inline then block. `clip`
    /// beside `visible` cuts its own axis alone; any other `overflow` but
    /// `visible` cuts both, the `visible` beside it computing to `auto` or
    /// `hidden` (CSS Overflow 3 §3.1). A single-line field cuts both
    /// whatever its `overflow`: the user-agent sheet gives an `<input>`
    /// `overflow: clip !important`.
    fn cuts(&self) -> [bool; 2] {
        if self.field && self.editor == Editor::Line {
            return [true; 2];
        }
        match (self.clipped, self.clip) {
            ([true, false], [true, _]) => [true, false],
            ([false, true], [_, true]) => [false, true],
            ([false, false], _) => [false; 2],
            _ => [true; 2],
        }
    }
}

fn scrolls(style: &Computed) -> bool {
    style.field && style.editor == Editor::Lines
}

/// The room a single-line field's button takes at the end of its editor, in
/// pixels, from Chromium. A spin button is as wide as the native theme's
/// `kInnerSpinButton` part, 15px. A clear button is 9px at 13px type, scaled
/// with the type, rounded and held to 5 to 21 (`LayoutThemeDefault`), with
/// the 1px and 3px margins the user-agent sheet gives it on either side.
fn button_room(style: &Computed) -> f32 {
    match style.button {
        FieldButton::None => 0.0,
        FieldButton::Spin => 15.0,
        FieldButton::Clear => (9.0 * style.font_size / 13.0).clamp(5.0, 21.0).round() + 4.0,
    }
}

/// `line-height: normal` for `style`'s face and size, in pixels: Blink's
/// line spacing, the face's `hhea` ascender, descender and line gap each
/// scaled and rounded to a pixel (`SimpleFontData`). No bundled face sets
/// `USE_TYPO_METRICS`, so the `hhea` figures are the ones a browser reads.
fn normal_line(style: &Computed) -> f32 {
    let [ascender, descender, gap, units] = if style.mono { MONO_LINE } else { ROBOTO_LINE };
    let size = style.font_size.max(1.0);
    [ascender, descender, gap]
        .iter()
        .map(|figure| (figure * size / units).round())
        .sum()
}

/// The bundled faces' `hhea` ascender, descender (as a depth) and line gap,
/// and their units per em: one set for Roboto's three faces, which share
/// them, and one for the fixed-pitch face. A test reads them off the files.
const ROBOTO_LINE: [f32; 4] = [1900.0, 500.0, 0.0, 2048.0];
const MONO_LINE: [f32; 4] = [1901.0, 483.0, 0.0, 2048.0];

/// What a browser reads off each bundled face to size a field, in font
/// units: the OS/2 table's average character width, the width of the head
/// table's glyph box, and the units per em. A test reads them off the files.
const REGULAR_WIDTHS: [f32; 3] = [1073.0, 2893.0, 2048.0];
const BOLD_WIDTHS: [f32; 3] = [1095.0, 2934.0, 2048.0];
const ITALIC_WIDTHS: [f32; 3] = [1042.0, 2845.0, 2048.0];
const MONO_WIDTHS: [f32; 3] = [1233.0, 2612.0, 2048.0];

/// Puts a string in the buffer and shapes it.
fn lay(
    fonts: &mut FontSystem,
    buffer: &mut Buffer,
    text: &str,
    attrs: &Attrs,
    align: cosmic_text::Align,
) {
    buffer.set_text(text, attrs, Shaping::Advanced, Some(align));
    buffer.shape_until_scroll(fonts, false);
}

/// How many lines the buffer laid out.
fn line_count(buffer: &Buffer) -> usize {
    buffer.layout_runs().count()
}

/// Cuts the run down to `limit` lines and ends the last one in an ellipsis —
/// `-webkit-line-clamp`, which is what `.Truncate(n)` lowers to.
///
/// Where a browser cuts is where the shaper broke, so the cut is found by
/// asking the shaper rather than by counting characters: the longest prefix
/// that still lays out in `limit` lines once the ellipsis is on the end of it.
/// A prefix only ever needs more lines as it grows, so that is a binary search
/// over the run's character boundaries — a handful of re-shapes rather than
/// one per character.
fn clamp(
    fonts: &mut FontSystem,
    buffer: &mut Buffer,
    text: &str,
    attrs: &Attrs,
    align: cosmic_text::Align,
    limit: usize,
) -> String {
    if line_count(buffer) <= limit {
        return text.to_string();
    }
    let cuts: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let ellipsised = |head: &str| format!("{}…", head.trim_end());
    // The empty prefix always fits: an ellipsis on its own is one line.
    let (mut lo, mut hi) = (0_usize, cuts.len().saturating_sub(1));
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo).div_ceil(2));
        let head = cuts.get(mid).and_then(|&at| text.get(..at)).unwrap_or(text);
        lay(fonts, buffer, &ellipsised(head), attrs, align);
        if line_count(buffer) <= limit {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    let head = cuts.get(lo).and_then(|&at| text.get(..at)).unwrap_or(text);
    let cut = ellipsised(head);
    lay(fonts, buffer, &cut, attrs, align);
    cut
}

/// Evens the line lengths out — `text-wrap: balance`, the way a browser
/// approximates it.
///
/// The run keeps the number of lines it took at its full width, and takes them
/// at the narrowest width that still does: a heading whose last line was one
/// short word comes out as lines of a length. Which width that is comes from
/// the shaper, by binary search over whole pixels, because a run only ever
/// needs more lines as its room shrinks.
///
/// The breaks are then written back into the run as newlines and it is laid
/// out in the room it was actually given. Setting the buffer to the narrow
/// width and leaving it there would balance the lines and then align them
/// inside that width, so a centred heading would sit left of centre in its
/// box.
fn balance(
    fonts: &mut FontSystem,
    buffer: &mut Buffer,
    text: &str,
    attrs: &Attrs,
    align: cosmic_text::Align,
    room: f32,
) {
    let target = line_count(buffer);
    if target <= 1 {
        return;
    }
    // `hi` is the room the run already fits in, so it always satisfies the
    // search; `lo` climbs until the two meet on the narrowest width that does.
    let (mut lo, mut hi) = (1_u32, room.ceil().max(1.0) as u32);
    while lo < hi {
        let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
        buffer.set_size(Some(mid as f32), None);
        lay(fonts, buffer, text, attrs, align);
        if line_count(buffer) <= target {
            hi = mid;
        } else {
            lo = mid.saturating_add(1);
        }
    }
    buffer.set_size(Some(lo as f32), None);
    lay(fonts, buffer, text, attrs, align);

    let broken = broken(buffer, text);
    buffer.set_size(Some(room), None);
    lay(fonts, buffer, &broken, attrs, align);
}

/// Keeps the last line from being one word alone — `text-wrap: pretty`, the
/// way a browser treats a short paragraph.
///
/// A run of two lines or more whose last line is one word takes the last word
/// of the line before it down too. That is kept only if the run still takes as
/// many lines: the two words have to fit on one.
fn pretty(
    fonts: &mut FontSystem,
    buffer: &mut Buffer,
    text: &str,
    attrs: &Attrs,
    align: cosmic_text::Align,
) {
    let target = line_count(buffer);
    let broken = broken(buffer, text);
    let mut lines: Vec<&str> = broken.split('\n').collect();
    let (Some(last), Some(before)) = (lines.pop(), lines.pop()) else {
        return;
    };
    if last.contains(char::is_whitespace) {
        return;
    }
    let Some((kept, word)) = before
        .rsplit_once(char::is_whitespace)
        .filter(|(kept, _)| !kept.trim().is_empty())
    else {
        return;
    };
    let moved = format!("{word} {last}");
    lines.push(kept.trim_end());
    lines.push(&moved);
    lay(fonts, buffer, &lines.join("\n"), attrs, align);
    if line_count(buffer) != target {
        lay(fonts, buffer, text, attrs, align);
    }
}

/// The run with a newline wherever the shaper broke it, so the same breaks
/// survive being laid out in a wider box.
fn broken(buffer: &Buffer, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for run in buffer.layout_runs() {
        let Some((from, to)) = run
            .glyphs
            .iter()
            .map(|g| (g.start, g.end))
            .reduce(|(a, b), (c, d)| (a.min(c), b.max(d)))
        else {
            continue;
        };
        let line = text.get(from..to).unwrap_or_default().trim_end();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// A run of text as one outline, `size` units tall in the regular face, and how
/// far it advances. Its baseline is on `y = 0` and it starts at `x = 0`.
///
/// `image.rs` fills one where a drawing's `text` stands. The outline is the
/// face's own, unhinted, rather than a glyph image, so a drawing stretched over
/// any box draws its text as sharp as its other shapes, and stretched the same
/// way. `None` for a run with nothing to draw.
fn lettering(faces: &mut Fonts, text: &str, size: f32) -> Option<(tiny_skia::Path, f32)> {
    if text.is_empty() || !size.is_finite() || size <= 0.0 {
        return None;
    }
    let (fonts, cache) = faces.pair(false);
    let mut buffer = Buffer::new(fonts, Metrics::new(size, size));
    buffer.set_hinting(Hinting::Disabled);
    buffer.set_wrap(Wrap::None);
    buffer.set_size(None, None);
    let attrs = Attrs::new()
        .family(Family::Name(FAMILY))
        .cache_key_flags(CacheKeyFlags::DISABLE_HINTING);
    lay(fonts, &mut buffer, text, &attrs, cosmic_text::Align::Left);
    let mut builder = PathBuilder::new();
    let mut advance = 0.0_f32;
    for run in buffer.layout_runs() {
        advance = advance.max(run.line_w);
        for glyph in run.glyphs {
            let (key, _, _) = CacheKey::new(
                glyph.font_id,
                glyph.glyph_id,
                glyph.font_size,
                (0.0, 0.0),
                glyph.font_weight,
                glyph.cache_key_flags,
            );
            let Some(commands) = cache.get_outline_commands(fonts, key) else {
                continue;
            };
            // The pen, and the outline's y turned down the page: a face
            // measures up from its baseline.
            let pen_x = glyph.x + glyph.font_size * glyph.x_offset;
            let pen_y = glyph.y - glyph.font_size * glyph.y_offset;
            let at = |x: f32, y: f32| (pen_x + x, pen_y - y);
            for command in commands {
                match *command {
                    Command::MoveTo(p) => {
                        let (x, y) = at(p.x, p.y);
                        builder.move_to(x, y);
                    }
                    Command::LineTo(p) => {
                        let (x, y) = at(p.x, p.y);
                        builder.line_to(x, y);
                    }
                    Command::QuadTo(c, p) => {
                        let ((cx, cy), (x, y)) = (at(c.x, c.y), at(p.x, p.y));
                        builder.quad_to(cx, cy, x, y);
                    }
                    Command::CurveTo(c1, c2, p) => {
                        let (a, b, (x, y)) = (at(c1.x, c1.y), at(c2.x, c2.y), at(p.x, p.y));
                        builder.cubic_to(a.0, a.1, b.0, b.1, x, y);
                    }
                    Command::Close => builder.close(),
                }
            }
        }
    }
    Some((builder.finish()?, advance))
}

/// The width and height a shaped buffer occupies.
fn extent(buffer: &Buffer) -> (f32, f32) {
    let mut width = 0.0_f32;
    let mut height = 0.0_f32;
    for run in buffer.layout_runs() {
        width = width.max(run.line_w);
        height = run.line_top + run.line_height;
    }
    (width, height)
}

// ---------------------------------------------------------------------------
// Paint
// ---------------------------------------------------------------------------

/// Lays the scene out and draws it onto an opaque white canvas.
///
/// White rather than transparent because a snapshot is a picture of a page, and
/// a page has a colour before anything is drawn on it.
fn paint(scene: &Scene, styles: &[Computed], ground: Option<Rgba>) -> Result<Pixmap, String> {
    FACES.with_borrow_mut(|fonts| paint_with(scene, styles, ground, fonts))
}

/// [`paint`], with the shapers and the glyph caches handed in.
fn paint_with(
    scene: &Scene,
    styles: &[Computed],
    ground: Option<Rgba>,
    fonts: &mut Fonts,
) -> Result<Pixmap, String> {
    // The measured-extent cache lives for one paint: a scene asks a run its
    // size many times and shapes it once, and its key is a node of this scene,
    // so the next scene starts clean. The blurred-shadow cache is keyed by the
    // shape alone and is bounded by its own size instead ([`SHADOW_CACHE`]).
    MEASURE_CACHE.with(|cache| cache.borrow_mut().clear());

    let mut tree: TaffyTree<usize> = TaffyTree::new();
    tree.disable_rounding();

    // Every source read once, before the layout asks any of them how large it
    // is. `None` beside a node that has an `image` is the placeholder.
    let pictures: Vec<Option<Picture>> = scene
        .nodes
        .iter()
        .map(|node| node.picture.as_ref().and_then(|art| picture(art, fonts)))
        .collect();

    let mut built = Built {
        ids: vec![None; scene.nodes.len()],
        fixed: Vec::new(),
        tables: Vec::new(),
    };
    let roots = build(
        scene,
        styles,
        &pictures,
        &mut tree,
        &scene.roots,
        &mut built,
    )?;
    let Built {
        ids,
        fixed,
        mut tables,
    } = built;
    let (capped, flexed) = wrap_columns(scene, styles, &mut tree, &ids)?;
    measure_tables(&mut tree, &mut tables, scene, styles, fonts)?;
    // **The canvas is an unstyled `stack`, sized to the page**, and that is
    // load-bearing rather than tidy: wrapping a tree in `ui.stack([], [...])`
    // must not move a pixel. An unstyled `stack` lowers to `display: flex;
    // flex-direction: column` (the `lay-col` class) and takes flexbox's own
    // `align-items: stretch`, so the canvas has to be the same thing. `taffy`'s
    // default is a *row*, whose cross axis is vertical, and a canvas left at it
    // stretches its child's height — which the same child one `stack` deeper
    // would not do.
    let across = scene.width as f32;
    let page = |down: Dimension| Style {
        flex_direction: FlexDirection::Column,
        size: Size {
            width: Dimension::length(across),
            height: down,
        },
        ..Style::default()
    };
    // The flow on its own to begin with, and with nothing holding the page
    // open downwards: a pin is measured *against* the page, so it cannot be
    // part of what decides how tall the page is.
    let root = tree
        .new_with_children(page(Dimension::auto()), &roots)
        .map_err(|e| format!("layout: {e}"))?;
    let across_page = AvailableSpace::Definite(across);

    // A table narrower than its content learns so only from a layout, and its
    // new columns can narrow a table inside it, so this repeats until settled.
    for _ in 0..tables.len() {
        lay_out(
            &mut tree,
            root,
            scene,
            styles,
            fonts,
            across_page,
            AvailableSpace::MaxContent,
        )?;
        if !settle_tables(&mut tree, &mut tables)? {
            break;
        }
    }
    if !capped.is_empty() || !flexed.is_empty() {
        lay_out(
            &mut tree,
            root,
            scene,
            styles,
            fonts,
            across_page,
            AvailableSpace::MaxContent,
        )?;
        hold_flexed(&mut tree, &flexed)?;
        settle_maximums(&mut tree, &capped, scene, styles, fonts)?;
    }
    // Each pinned box measured from a box other than its parent, placed there
    // before the page's height is read off the flow, so a pin that hangs below
    // the flow still makes the page taller.
    let pins = repinned(scene, styles);
    let open = (across_page, AvailableSpace::MaxContent);
    if !pins.is_empty() {
        lay_out(&mut tree, root, scene, styles, fonts, open.0, open.1)?;
        lay_out_pins(&mut tree, root, scene, styles, fonts, &ids, &pins, open)?;
    }

    // **How tall the page is.** A scene that states a height is painted at
    // exactly that one. One that says `fit` takes the flow's own painted
    // extent — the lowest pixel a box, a shadow or a translate puts down —
    // and never less than one line, because a page with nothing on it is
    // still a page and a canvas of no height is not an image.
    let down = match scene.height {
        Some(stated) => stated as f32,
        None => {
            lay_out(
                &mut tree,
                root,
                scene,
                styles,
                fonts,
                across_page,
                AvailableSpace::MaxContent,
            )?;
            let flow = reach_of(scene, styles, &tree, &ids, &[], &pins);
            // **Rounded up, never to the nearest.** A flex item's
            // `flex-shrink` is 1, so a page half a pixel shorter than the flow
            // it holds squeezes the whole tree by half a pixel — and [`px`]
            // rounds absolute edges, so half a pixel of squeeze moves a border
            // a whole one somewhere down the page. The paint's own extent is
            // already whole pixels; the layout's height is not.
            let laid = tree.layout(root).map_or(0.0, |l| l.size.height);
            (flow.b as f32).max(laid.ceil()).max(px(SHORTEST) as f32)
        }
    };

    // A fixed element is measured against the page, so it hangs off the canvas
    // rather than off whatever it was written inside — and it comes last, so
    // it is laid out over the page and painted over it.
    let mut children = roots;
    children.extend(
        fixed
            .iter()
            .filter_map(|&index| ids.get(index).copied().flatten()),
    );
    tree.set_style(root, page(Dimension::length(down)))
        .map_err(|e| format!("layout: {e}"))?;
    tree.set_children(root, &children)
        .map_err(|e| format!("layout: {e}"))?;
    lay_out(
        &mut tree,
        root,
        scene,
        styles,
        fonts,
        across_page,
        AvailableSpace::Definite(down),
    )?;
    // Measured again against the page that settled, and inside the fixed
    // boxes now laid out on it.
    let settled = (across_page, AvailableSpace::Definite(down));
    lay_out_pins(&mut tree, root, scene, styles, fonts, &ids, &pins, settled)?;

    // The canvas is the page, plus wherever the paint ran past it: a dock
    // pinned wider than the page, a bleed, a translate off the edge. Nothing a
    // `fit` scene draws is ever cut off — up to the largest canvas there is.
    let (mut wide, mut tall) = (scene.width, px(down).max(0) as u32);
    if scene.height.is_none() {
        let all = reach_of(scene, styles, &tree, &ids, &fixed, &pins);
        wide = wide.max(all.r.max(0) as u32).min(MAX_VIEWPORT);
        tall = tall.max(all.b.max(0) as u32).min(MAX_VIEWPORT);
    }

    // The CSS extent is whole pixels, so the device canvas is exactly twice it:
    // the raster doubles and the layout it holds does not.
    let device = |n: u32| ((n as f32) * DEVICE_SCALE).round() as u32;
    let (dw, dh) = (device(wide), device(tall));
    let mut canvas =
        Pixmap::new(dw, dh).ok_or_else(|| format!("the viewport {dw}x{dh} has no canvas"))?;
    // A page has a colour before anything is drawn on it: the page theme's own
    // ground where one was installed, and white where none was — a translucent
    // ground landing on that white, the way a browser paints a `body`
    // background over the canvas.
    let base = match ground {
        Some(colour) if colour.visible() => over_white(colour),
        _ => tiny_skia::Color::WHITE,
    };
    canvas.fill(base);

    let mut painter = Painter {
        scene,
        styles,
        pictures: &pictures,
        tree: &tree,
        ids: &ids,
        fonts,
        deferred: Vec::new(),
        raised: Vec::new(),
        anchored: Vec::new(),
        pins: &pins,
        clips: vec![None; scene.nodes.len()],
    };
    for &index in &scene.roots {
        let Some(style) = styles.get(index) else {
            continue;
        };
        if style.top {
            continue;
        }
        if style.escape {
            painter.anchored.push((index, 0.0, 0.0));
            continue;
        }
        // A positioned root paints after the page's in-flow content, the same
        // as a positioned box anywhere else.
        if style.lifted() {
            painter.hold(index, (0.0, 0.0), None, None);
            continue;
        }
        painter.draw(&mut canvas, index, 0.0, 0.0, None);
    }
    // The page's positioned descendants, after all of its in-flow content: a
    // pinned panel over the boxes written after it, not under them (#176).
    painter.close(&mut canvas);
    // The top layer, over the whole page: an open dialog's scrim and its
    // panel, and every overlay opened in the panel. A browser paints a
    // `showModal` dialog there whatever is written after it. A dialog inside
    // an open one opens after it, so it is above it: the boxes paint in tree
    // order, which `fixed` is not — it holds a box after the boxes inside it.
    let dialogs: Vec<usize> = fixed
        .iter()
        .copied()
        .filter(|&index| styles.get(index).is_some_and(|style| style.top))
        .collect();
    painter.top_layer(&mut canvas, dialogs);
    Ok(canvas)
}

/// Holds each column [`wrap_columns`] found flexed in a column whose height is
/// not definite at the height it flexed to.
///
/// Blink fixes a flex item's main size before laying it out, so a wrapping
/// column breaks against the height it flexed to. `taffy` breaks one only
/// when that height is definite, which it is not while the page's height is
/// open, so it would measure the page with the column in one track.
fn hold_flexed(tree: &mut TaffyTree<usize>, columns: &[NodeId]) -> Result<(), String> {
    let fail = |e| format!("layout: {e}");
    for &id in columns {
        let mut held = tree.style(id).map_err(fail)?.clone();
        held.size.height = Dimension::length(tree.layout(id).map_err(fail)?.size.height);
        tree.set_style(id, held).map_err(fail)?;
    }
    Ok(())
}

/// Holds each column [`wrap_columns`] found breaking against a maximum height
/// at the height a browser gives it.
///
/// A browser breaks a column whose height is not definite against its
/// maximum, and makes it as tall as its longest track. `taffy` does the same
/// for a box it lays out with no size handed in, but lays one out in a single
/// track once a parent whose height is not definite has fixed its size. So
/// each is laid out on its own, at the width the page gave it, and held at
/// the height that came to.
fn settle_maximums(
    tree: &mut TaffyTree<usize>,
    columns: &[NodeId],
    scene: &Scene,
    styles: &[Computed],
    fonts: &mut Fonts,
) -> Result<(), String> {
    let fail = |e| format!("layout: {e}");
    for &id in columns {
        let width = tree.layout(id).map_err(fail)?.size.width;
        let own = tree.style(id).map_err(fail)?.clone();
        let mut alone = own.clone();
        alone.size.width = Dimension::length(width);
        tree.set_style(id, alone).map_err(fail)?;
        let across = AvailableSpace::Definite(width);
        lay_out(
            tree,
            id,
            scene,
            styles,
            fonts,
            across,
            AvailableSpace::MaxContent,
        )?;
        let mut held = own;
        held.size.height = Dimension::length(tree.layout(id).map_err(fail)?.size.height);
        tree.set_style(id, held).map_err(fail)?;
    }
    Ok(())
}

/// Runs the layout over `root`, with the shaper answering for every run of
/// text under it.
///
/// A page is laid out twice — once with its height left open, to find out what
/// the flow came to, and once against the height that settled — so this is a
/// function rather than a closure written inline: the shaper is borrowed
/// mutably by it, and a closure holding that borrow cannot be called twice.
fn lay_out(
    tree: &mut TaffyTree<usize>,
    root: NodeId,
    scene: &Scene,
    styles: &[Computed],
    fonts: &mut Fonts,
    across: AvailableSpace,
    down: AvailableSpace,
) -> Result<(), String> {
    tree.compute_layout_with_measure(
        root,
        Size {
            width: across,
            height: down,
        },
        |input, _, context, style| {
            compute_leaf_layout(
                input,
                style,
                |_, _| 0.0,
                |known, available| {
                    let Some(&mut index) = context else {
                        return Size::ZERO;
                    };
                    let Some(node) = scene.node(index) else {
                        return Size::ZERO;
                    };
                    let (Some(text), Some(style)) = (node.text.as_deref(), styles.get(index))
                    else {
                        return Size::ZERO;
                    };
                    // **The three questions a layout engine asks are three
                    // different questions.** How wide is this run under a width I
                    // have in mind, how wide would it be if it never wrapped, and
                    // how narrow can it be made — and the third one is what a
                    // track's automatic minimum, a flex item's automatic minimum
                    // and a content-sized box are all built on. Shaping into
                    // nothing is how the shaper is asked it, and it is asked with
                    // word breaks only, because a word that will not fit still may
                    // not be split: the answer is the longest word, not the widest
                    // letter.
                    //
                    // Answering max-content to all three is what made every `fr`
                    // track as wide as its own text — `minmax(auto, 1fr)` is what
                    // `1fr` means, and an automatic minimum of the whole sentence
                    // holds the track open past its share — so `1fr 2fr` painted as
                    // two content-sized tracks and a row that ran off the page.
                    //
                    // A field's editor answers all three alike: a browser sizes
                    // it by its face, whatever is typed into it.
                    if style.editor != Editor::None {
                        let (width, height) = editor_size(style);
                        return Size {
                            width: known.width.unwrap_or(width),
                            height: known.height.unwrap_or(height),
                        };
                    }
                    // Empty text makes no line box, so it takes no room: a
                    // field's empty label is no taller than nothing.
                    if text.is_empty() {
                        return known.unwrap_or(Size::ZERO);
                    }
                    let (width, wrap) = match (known.width, available.width) {
                        (Some(w), _) | (None, AvailableSpace::Definite(w)) => {
                            (Some(w), Wrap::WordOrGlyph)
                        }
                        (None, AvailableSpace::MinContent) => (Some(0.0), Wrap::Word),
                        (None, AvailableSpace::MaxContent) => (None, Wrap::WordOrGlyph),
                    };
                    let (w, h) =
                        measured(fonts.system(style.mono), index, text, style, width, wrap);
                    Size {
                        width: known.width.unwrap_or(w),
                        height: known.height.unwrap_or(h),
                    }
                },
            )
        },
    )
    .map_err(|e| format!("layout: {e}"))
}

/// How far the paint reaches, over the flow and over `fixed` beside it.
///
/// The box from the origin down and across to the last pixel any of it puts
/// down. A `fit` page is this: what a picture has to be for nothing in it to
/// be cut off.
fn reach_of(
    scene: &Scene,
    styles: &[Computed],
    tree: &TaffyTree<usize>,
    ids: &[Option<NodeId>],
    fixed: &[usize],
    pins: &[Repinned],
) -> Box2 {
    let mut out = Box2 {
        l: 0,
        t: 0,
        r: 0,
        b: 0,
    };
    let lifted = |index: usize| styles.get(index).is_some_and(|style| style.fixed);
    let walk = Reach {
        scene,
        styles,
        tree,
        ids,
        pins,
        clips: std::cell::RefCell::new(vec![None; scene.nodes.len()]),
    };
    for &index in &scene.roots {
        if lifted(index) {
            continue;
        }
        walk.reach(index, 0.0, 0.0, None, &mut out);
    }
    for &index in fixed {
        walk.reach(index, 0.0, 0.0, None, &mut out);
    }
    out
}

/// What [`Reach::reach`] reads and never changes: the scene, its styles and
/// its layout.
struct Reach<'a> {
    scene: &'a Scene,
    styles: &'a [Computed],
    tree: &'a TaffyTree<usize>,
    ids: &'a [Option<NodeId>],
    /// [`Painter::pins`], and the clip each box they measure from hands its
    /// children, as [`Painter::clips`].
    pins: &'a [Repinned],
    clips: std::cell::RefCell<Vec<Option<Option<Box2>>>>,
}

impl Reach<'_> {
    /// One node's own paint, and everything under it, into `out`.
    ///
    /// **It mirrors [`Painter::draw`] and has to keep mirroring it**: the same
    /// translate, the same shadow, the same early stops, and the same clip. A box
    /// this walk does not know about is a box the picture cuts off; a box it
    /// counts that `draw` does not is white space at the edge of every golden.
    fn reach(&self, index: usize, x: f32, y: f32, clip: Option<Box2>, out: &mut Box2) {
        let Reach {
            scene,
            styles,
            tree,
            ids,
            pins,
            ..
        } = *self;
        let (Some(node), Some(style), Some(&Some(id))) =
            (scene.node(index), styles.get(index), ids.get(index))
        else {
            return;
        };
        let Ok(layout) = tree.layout(id) else { return };
        let (across, down) = shift(style, layout.size);
        let left = x + layout.location.x + across;
        let top = y + layout.location.y + down;
        let box_ = Box2 {
            l: px(left),
            t: px(top),
            r: px(left + layout.size.width),
            b: px(top + layout.size.height),
        };

        // An outer shadow paints outside the box that cast it, offset, spread and
        // blurred. A `fit` page grows downward to hold what a box casts below it,
        // so the shadow's own extent counts there — but **a shadow never widens the
        // page**. A browser clips a `box-shadow` at the viewport's edge and never
        // lets it affect layout or scroll overflow, so a blur that runs past the
        // page sideways is cut at the page's width rather than made into canvas no
        // phone has (#169). The box that cast it still widens the canvas where its
        // own geometry runs past the edge — a wide dock, a bleed, a translate — so
        // only the shadow is held to the page's inline size.
        let mut painted = box_;
        let edge = px(scene.width as f32);
        for shadow in &style.shadow {
            let cast = box_
                .offset(shadow.x, shadow.y)
                .grow(shadow.spread + reach_of_blur(shadow.blur));
            painted = painted.union(Box2 {
                l: cast.l.max(0),
                r: cast.r.min(edge),
                ..cast
            });
        }
        out.absorb(painted.met_by(clip));

        // A picture, a slider and a mark are what their box holds, and none of the
        // three has children — the same three places `draw` stops at.
        if node.picture.is_some() || style.range.is_some() || style.mark != Mark::None {
            return;
        }
        // Any `overflow` but `visible` — the `clip` a `Clip` writes and the `auto`
        // a `Scroll` writes alike — cuts what is under it to the inside of this
        // box's border, so a scroll container is measured at its own box and
        // never at what it scrolls.
        let cuts = style.cuts();
        let inner = if cuts[0] || cuts[1] {
            let page = Box2 {
                l: i32::MIN,
                t: i32::MIN,
                r: i32::MAX,
                b: i32::MAX,
            };
            Some(
                box_.shrink(style.border_widths())
                    .open(cuts, page)
                    .met_by(clip),
            )
        } else {
            clip
        };
        if pins.iter().any(|pin| pin.against == Some(index))
            && let Some(slot) = self.clips.borrow_mut().get_mut(index)
        {
            *slot = Some(inner);
        }
        let from = children_origin(style, tree, id, (x + across, y + down), (left, top));
        for &child in &node.children {
            // A fixed child hangs off the page rather than off this box, so it is
            // neither placed here nor clipped by anything here.
            if styles.get(child).is_some_and(|s| s.fixed) {
                continue;
            }
            // A pinned child is clipped where the box it is measured from is,
            // and one placed against an anchor is clipped by nothing.
            let clip = match pins.binary_search_by_key(&child, |pin| pin.index) {
                _ if styles.get(child).is_some_and(|s| s.escape) => None,
                Ok(at) => pins.get(at).and_then(|pin| {
                    pin.against
                        .and_then(|from| self.clips.borrow().get(from).copied().flatten().flatten())
                }),
                Err(_) => inner,
            };
            let (x, y) = if styles.get(child).is_some_and(|s| s.escape) {
                laid_out_from(tree, ids, child)
            } else {
                from
            };
            self.reach(child, x, y, clip, out);
        }
    }
}

/// Where a box's children are placed from: its own corner, except for a row
/// inside a table, whose boxes are items of the table's grid and so are placed
/// from the table's corner, which `table` is.
fn children_origin(
    style: &Computed,
    tree: &TaffyTree<usize>,
    id: NodeId,
    table: (f32, f32),
    own: (f32, f32),
) -> (f32, f32) {
    let lent = style.flow == Flow::TableRow && tree.children(id).is_ok_and(|c| c.is_empty());
    if lent { table } else { own }
}

/// How far a blurred shadow's coverage spreads past the shape it was cast
/// from.
///
/// [`blur`] is three box passes of width `d`, each leaning `d / 2` back, so
/// the mask reaches `3 * (d / 2)` in every direction — the same `d`, computed
/// the same way, because a reach short of it would cut the faint edge of a
/// shadow off the bottom of a page.
fn reach_of_blur(radius: f32) -> f32 {
    let sigma = radius / 2.0;
    if sigma <= 0.0 || !sigma.is_finite() {
        return 0.0;
    }
    let d = (sigma * 1.881_976_2 + 0.5).floor().max(0.0);
    3.0 * (d / 2.0).floor()
}

/// Mirrors the scene into a `taffy` tree, remembering each node's id.
///
/// Answers the ids that stay where they were written. A `position: fixed`
/// node is built like any other and then handed up in `fixed` instead, for the
/// caller to hang off the viewport.
fn build(
    scene: &Scene,
    styles: &[Computed],
    pictures: &[Option<Picture>],
    tree: &mut TaffyTree<usize>,
    indices: &[usize],
    built: &mut Built,
) -> Result<Vec<NodeId>, String> {
    let mut out = Vec::with_capacity(indices.len());
    for &index in indices {
        let Some(node) = scene.node(index) else {
            continue;
        };
        let style = styles.get(index).cloned().unwrap_or_else(Computed::root);
        let is_row = |child: usize| {
            scene
                .node(child)
                .is_some_and(|n| n.text.is_none() && n.picture.is_none())
                && styles.get(child).is_some_and(|s| s.flow == Flow::TableRow)
        };
        let id = if node.text.is_some() {
            tree.new_leaf_with_context(taffy_style(&style), index)
                .map_err(|e| format!("layout: {e}"))?
        } else if node.picture.is_some() {
            tree.new_leaf(picture_style(
                &style,
                pictures.get(index).and_then(Option::as_ref),
            ))
            .map_err(|e| format!("layout: {e}"))?
        } else if style.flow == Flow::Table {
            // Anything in a table that is not a row is a row of one, the
            // way a browser wraps it in an anonymous row.
            let rows: Vec<(Option<usize>, Vec<usize>)> = node
                .children
                .iter()
                .map(|&child| match scene.node(child) {
                    Some(row) if is_row(child) => (Some(child), row.children.clone()),
                    _ => (None, vec![child]),
                })
                .collect();
            build_table(scene, styles, pictures, tree, &style, &rows, built)?
        } else if style.flow == Flow::TableRow {
            // A row outside a table is a table of one row, as a browser
            // wraps it in an anonymous table.
            let rows = [(None, node.children.clone())];
            build_table(scene, styles, pictures, tree, &style, &rows, built)?
        } else {
            let children = build(scene, styles, pictures, tree, &node.children, built)?;
            tree.new_with_children(taffy_style(&style), &children)
                .map_err(|e| format!("layout: {e}"))?
        };
        if let Some(slot) = built.ids.get_mut(index) {
            *slot = Some(id);
        }
        if style.fixed {
            built.fixed.push(index);
        } else {
            out.push(id);
        }
    }
    Ok(out)
}

/// What [`build`] hands back beside the roots.
struct Built {
    /// One slot per scene node: its `taffy` node.
    ids: Vec<Option<NodeId>>,
    /// The `position: fixed` nodes, for the caller to hang off the viewport.
    fixed: Vec<usize>,
    /// Every table, innermost first, so a table is measured after any table
    /// inside it.
    tables: Vec<TableGrid>,
}

/// A table's grid, and what its columns need.
struct TableGrid {
    id: NodeId,
    /// The boxes in each column, from every row.
    columns: Vec<Vec<NodeId>>,
    /// The table's border, which its columns do not get.
    edges: f32,
    /// Each column's min-content and max-content width, from its widest box.
    min: Vec<f32>,
    max: Vec<f32>,
    /// The pixel widths the columns were given once the table turned out
    /// narrower than its content, or `None` while they are shares.
    squeezed: Option<Vec<f32>>,
}

/// A table as one grid: a row's boxes are the grid's items, in the row's own
/// grid row, so every row shares the table's columns.
///
/// Each row is a leaf spanning its grid row, so its background paints behind
/// its boxes. `rows` holds each row's scene node, or `None` for a row the
/// scene has no node for, and the boxes in it.
fn build_table(
    scene: &Scene,
    styles: &[Computed],
    pictures: &[Option<Picture>],
    tree: &mut TaffyTree<usize>,
    style: &Computed,
    rows: &[(Option<usize>, Vec<usize>)],
    built: &mut Built,
) -> Result<NodeId, String> {
    let fail = |e: taffy::TaffyError| format!("layout: {e}");
    let mut children = Vec::new();
    let mut columns: Vec<Vec<NodeId>> = Vec::new();
    for (at, (row, items)) in rows.iter().enumerate() {
        let line = i16::try_from(at + 1).unwrap_or(i16::MAX);
        if let Some(row) = *row {
            // A table row takes no padding and no width of its own.
            let own = styles.get(row).cloned().unwrap_or_else(Computed::root);
            let mut leaf = taffy_style(&own);
            leaf.padding = Rect::zero();
            leaf.size.width = Dimension::auto();
            leaf.min_size.width = LengthPercentageAuto::auto();
            leaf.max_size.width = LengthPercentageAuto::auto();
            leaf.grid_row = Line::from_line_index(line);
            leaf.grid_column = Line {
                start: line_at(1),
                end: line_at(-1),
            };
            let id = tree.new_leaf(leaf).map_err(fail)?;
            if let Some(slot) = built.ids.get_mut(row) {
                *slot = Some(id);
            }
            children.push(id);
        }
        let mut placed = Vec::with_capacity(items.len());
        for &item in items {
            let ids = build(scene, styles, pictures, tree, &[item], built)?;
            // A box held to the viewport still takes its column, empty, the
            // way a browser holds it in an anonymous table entry: CSS lays an
            // out-of-flow child of a table row out as an inline of no size. A
            // dialog's scrim is in the top layer instead, out of the table.
            let held = styles.get(item).is_some_and(|s| s.fixed && !s.top);
            if ids.is_empty() && held {
                placed.push(tree.new_leaf(Style::default()).map_err(fail)?);
            }
            // A pinned box keeps its column empty the same way, and is placed
            // against the row it was written in, or against the table when it
            // was written straight into one: not against the table entry a
            // browser wraps it in, which has no `Position`.
            let pinned = styles
                .get(item)
                .is_some_and(|s| s.absolute && !s.fixed && !s.escape);
            if pinned {
                placed.push(tree.new_leaf(Style::default()).map_err(fail)?);
                for &id in &ids {
                    let mut own = tree.style(id).map_err(fail)?.clone();
                    if row.is_some() {
                        own.grid_row = Line::from_line_index(line);
                        own.grid_column = Line {
                            start: line_at(1),
                            end: line_at(-1),
                        };
                    }
                    tree.set_style(id, own).map_err(fail)?;
                    children.push(id);
                }
                continue;
            }
            placed.extend(ids);
        }
        for (column, id) in placed.into_iter().enumerate() {
            let mut item = tree.style(id).map_err(fail)?.clone();
            item.grid_row = Line::from_line_index(line);
            item.grid_column = Line::from_line_index(i16::try_from(column + 1).unwrap_or(i16::MAX));
            tree.set_style(id, item).map_err(fail)?;
            if columns.len() <= column {
                columns.resize_with(column + 1, Vec::new);
            }
            if let Some(boxes) = columns.get_mut(column) {
                boxes.push(id);
            }
            children.push(id);
        }
    }
    // A table has no gap and, with its borders collapsed, no padding.
    let mut grid = taffy_style(style);
    grid.padding = Rect::zero();
    grid.gap = Size::zero();
    grid.grid_template_columns = columns.iter().map(|_| grid_track(Len::Auto)).collect();
    let id = tree.new_with_children(grid, &children).map_err(fail)?;
    let widths = style.border_widths();
    built.tables.push(TableGrid {
        id,
        columns,
        edges: widths[0] + widths[1],
        min: Vec::new(),
        max: Vec::new(),
        squeezed: None,
    });
    Ok(id)
}

/// A pinned box that `taffy` alone would place where a browser doesn't.
///
/// A browser measures a `position: absolute` box from its containing block:
/// the nearest ancestor that is positioned, transformed or backdrop-filtered,
/// or the page when none is (CSS Positioned Layout 3). A fixed box inside a
/// transformed or backdrop-filtered box is measured from the nearest such box
/// ([`Computed::viewport`]), and a box placed against an anchor from the
/// anchor's border box, or the page when no anchor holds it. `taffy` measures
/// each from its parent, so [`settle_pins`] restates each such box's insets
/// and percentage sizes from that box, which leaves it where a browser puts
/// it. An axis with no inset keeps the place the flow gives it, which is a
/// browser's static position too, except against an anchor, which centres it.
///
/// A box with no width that a browser shrinks to fit ([`shrinks`]) is here
/// too, even when its parent is what it is measured from: a browser fits it
/// in the room beside its inset, where `taffy` fits it in its parent.
struct Repinned {
    index: usize,
    /// The scene node it was written in.
    parent: usize,
    /// What it is measured from, or `None` for the page.
    against: Option<usize>,
}

/// Every pinned box in `scene` that [`Repinned`] describes, in tree order. A
/// box held to the page is laid out on the page already ([`build`]), and so
/// is a root's.
fn repinned(scene: &Scene, styles: &[Computed]) -> Vec<Repinned> {
    let mut out = Vec::new();
    // Each node, and the boxes its children measure from: the nearest
    // containing block, the nearest transformed or backdrop-blurred box, and
    // the nearest anchor.
    let mut stack: Vec<(usize, [Option<usize>; 3])> = scene
        .roots
        .iter()
        .rev()
        .map(|&root| (root, [None; 3]))
        .collect();
    while let Some((index, outer)) = stack.pop() {
        let (Some(node), Some(style)) = (scene.node(index), styles.get(index)) else {
            continue;
        };
        let held = style.translate.is_some() || style.backdrop_blur > 0.0;
        let own = |is: bool, outer: Option<usize>| if is { Some(index) } else { outer };
        let [inner, holder, anchor] = [
            own(style.positioned() || held, outer[0]),
            own(held, outer[1]),
            own(style.anchor, outer[2]),
        ];
        for &child in node.children.iter().rev() {
            let Some(kid) = styles.get(child) else {
                continue;
            };
            let against = if kid.escape {
                Some(anchor)
            } else if kid.viewport {
                Some(holder)
            } else if kid.absolute && !kid.fixed {
                Some(inner)
            } else {
                None
            };
            if let Some(against) = against
                && (against != Some(index) || kid.escape || shrinks(kid))
            {
                out.push(Repinned {
                    index: child,
                    parent: index,
                    against,
                });
            }
            // An item of a marked list is positioned too: the sheet makes it
            // the box its mark hangs from.
            let item =
                style.marker != Marker::None && scene.node(child).is_some_and(|c| c.text.is_none());
            stack.push((
                child,
                [if item { Some(child) } else { inner }, holder, anchor],
            ));
        }
    }
    out.sort_by_key(|pin| pin.index);
    out
}

/// Whether a browser shrinks `style`'s box to fit in the room its insets leave:
/// out of the flow with no width, and pinned by one horizontal edge, or by
/// neither against an anchor. Pinned by both, it fills the room; pinned by
/// neither elsewhere, it keeps its static position.
fn shrinks(style: &Computed) -> bool {
    let pinned = [style.inset[0], style.inset[1]]
        .iter()
        .filter(|&&len| len != Len::Auto)
        .count();
    style.absolute && style.size[0] == Len::Auto && (pinned == 1 || (pinned == 0 && style.escape))
}

/// Where `id`'s border box sits on the page, as `[x, y, width, height]`, or
/// `None` while it hangs off nothing: a fixed box before the page holds it.
fn page_box(tree: &TaffyTree<usize>, root: NodeId, id: NodeId) -> Option<[f32; 4]> {
    let own = tree.layout(id).ok()?;
    let (mut x, mut y) = (own.location.x, own.location.y);
    let mut at = id;
    while at != root {
        at = tree.parent(at)?;
        let layout = tree.layout(at).ok()?;
        x += layout.location.x;
        y += layout.location.y;
    }
    Some([x, y, own.size.width, own.size.height])
}

/// Where the layout put the corner scene node `index` is placed from: its
/// `taffy` parent's border box on the page, before any translate. A box in the
/// top layer paints from there, because a browser moves it by none of its
/// ancestors' translates and places it against its anchor's box as laid out.
fn laid_out_from(tree: &TaffyTree<usize>, ids: &[Option<NodeId>], index: usize) -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    let mut at = ids.get(index).copied().flatten();
    while let Some(parent) = at.and_then(|id| tree.parent(id)) {
        let (across, down) = tree
            .layout(parent)
            .map_or((0.0, 0.0), |l| (l.location.x, l.location.y));
        x += across;
        y += down;
        at = Some(parent);
    }
    (x, y)
}

/// `id`'s padding box on the page, which is what a pinned box inside it is
/// measured from.
fn padding_box(tree: &TaffyTree<usize>, root: NodeId, id: NodeId) -> Option<[f32; 4]> {
    let [x, y, w, h] = page_box(tree, root, id)?;
    let b = tree.layout(id).ok()?.border;
    Some([
        x + b.left,
        y + b.top,
        w - b.left - b.right,
        h - b.top - b.bottom,
    ])
}

/// Restates each of `pins`' insets and sizes from the box `taffy` measures it
/// from, so that it lands where its containing block puts it. `page` is the
/// page's width and height, and `fits` is each pin's narrowest and widest
/// content, where [`shrinks`] says it shrinks to fit. Answers whether any
/// style changed, so the caller lays the tree out again.
///
/// Inside a table row, `taffy` measures a pinned box from the row's grid area,
/// which is the row's box; anywhere else from its parent's padding box.
fn settle_pins(
    tree: &mut TaffyTree<usize>,
    root: NodeId,
    ids: &[Option<NodeId>],
    styles: &[Computed],
    pins: &[Repinned],
    fits: &[Option<(f32, f32)>],
    page: (f32, f32),
) -> Result<bool, String> {
    let fail = |e: taffy::TaffyError| format!("layout: {e}");
    let mut changed = false;
    for (at, pin) in pins.iter().enumerate() {
        let (Some(&Some(id)), Some(&Some(parent)), Some(style)) = (
            ids.get(pin.index),
            ids.get(pin.parent),
            styles.get(pin.index),
        ) else {
            continue;
        };
        let frame = if tree.parent(id) == Some(parent) {
            padding_box(tree, root, parent)
        } else {
            page_box(tree, root, parent)
        };
        // An anchor's area is its border box; any other box's is its padding box.
        let against = match pin.against {
            None => Some([0.0, 0.0, page.0, page.1]),
            Some(index) => ids.get(index).copied().flatten().and_then(|id| {
                if style.escape {
                    page_box(tree, root, id)
                } else {
                    padding_box(tree, root, id)
                }
            }),
        };
        let (Some(frame), Some(cb)) = (frame, against) else {
            continue;
        };
        // How far the frame's edges sit inside the containing block's.
        let before = [frame[0] - cb[0], frame[1] - cb[1]];
        let after = [
            cb[0] + cb[2] - frame[0] - frame[2],
            cb[1] + cb[3] - frame[1] - frame[3],
        ];
        let edge = |len: Len, basis: f32, inside: f32| match len {
            Len::Auto => LengthPercentageAuto::auto(),
            len => LengthPercentageAuto::length(resolve_length(len, basis) - inside),
        };
        let length = |len: Len, basis: f32| match len {
            Len::Percent(_) => Len::Px(resolve_length(len, basis)),
            len => len,
        };
        let mut own = tree.style(id).map_err(fail)?.clone();
        // A `Fallback` or a `FitRoom` box flips where its try says, and an axis
        // pinned at one edge measures its size's percentages from the area.
        let anchored = pin.against.is_some() && style.escape;
        let tried = (anchored && (style.flips != Flips::None || style.room != [false; 2]))
            .then(|| {
                let laid = tree.layout(id).map(|l| l.size);
                laid.map(|s| tried(style, cb, page, [s.width, s.height]))
            })
            .transpose()
            .map_err(fail)?;
        let inset = tried.as_ref().map_or(style.inset, |t| t.inset);
        let against = cb;
        let mut basis = [cb[2], cb[3]];
        if let Some(t) = &tried {
            let [left, right, top, bottom] = inset;
            for ((slot, pinned), area) in basis
                .iter_mut()
                .zip([[left, right], [top, bottom]])
                .zip(t.area)
            {
                if pinned.iter().filter(|&&len| len != Len::Auto).count() == 1 {
                    *slot = area[1] - area[0];
                }
            }
        }
        own.inset = Rect {
            left: edge(inset[0], cb[2], before[0]),
            right: edge(inset[1], cb[2], after[0]),
            top: edge(inset[2], cb[3], before[1]),
            bottom: edge(inset[3], cb[3], after[1]),
        };
        let cb = [cb[0], cb[1], basis[0], basis[1]];
        let mut width = length(style.size[0], cb[2]);
        // Shrunk to fit the room beside its insets: never wider than its
        // widest content, nor narrower than its narrowest.
        if let Some(&Some((least, most))) = fits.get(at) {
            let room = tried.as_ref().map_or_else(
                || cb[2] - resolve_length(inset[0], cb[2]) - resolve_length(inset[1], cb[2]),
                |t| t.room[0],
            );
            width = Len::Px(most.min(least.max(room)));
        }
        own.size = Size {
            width: dimension(width),
            height: dimension(length(style.size[1], cb[3])),
        };
        own.min_size = Size {
            width: dimension_auto(length(style.min[0], cb[2])),
            height: dimension_auto(length(style.min[1], cb[3])),
        };
        own.max_size = Size {
            width: dimension_auto(length(style.max[0], cb[2])),
            height: dimension_auto(length(style.max[1], cb[3])),
        };
        if let Some(t) = &tried {
            if style.room[0] {
                own.max_size.width = LengthPercentageAuto::length(t.room[0]);
            }
            if style.room[1] {
                own.max_size.height = LengthPercentageAuto::length(t.room[1]);
            }
        }
        // Against an anchor, an axis with no pin centres the box on it, and a
        // shifted axis slides it onto the page: from where its try put it, or
        // from its pins.
        if anchored {
            let size = tree.layout(id).map_err(fail)?.size;
            let [x, y, width, height] = against;
            let [shift_x, shift_y] = shifts(style, inset);
            let areas = tried.as_ref().map(|t| t.area);
            // Only a box that moves is placed again, so a stretched one keeps
            // both its insets where it stays.
            let start = |edges: [Len; 2],
                         anchor: [f32; 2],
                         area: Option<[f32; 2]>,
                         size: f32,
                         shift: bool,
                         far: f32,
                         before: f32| {
                let [from, length] = anchor;
                let area = area.unwrap_or([from, from + length]);
                let place = |shift| placed_on_anchor(area, anchor, edges, size, shift, far);
                let at = place(shift);
                (edges == [Len::Auto; 2] || (at - place(false)).abs() > 0.01)
                    .then(|| LengthPercentageAuto::length(at - from - before))
            };
            let [l, r, t, b] = inset;
            let [across, down] = areas.map_or([None, None], |[x, y]| [Some(x), Some(y)]);
            let left = start(
                [l, r],
                [x, width],
                across,
                size.width,
                shift_x,
                page.0,
                before[0],
            );
            if let Some(left) = left {
                own.inset.left = left;
                own.inset.right = LengthPercentageAuto::auto();
            }
            let top = start(
                [t, b],
                [y, height],
                down,
                size.height,
                shift_y,
                page.1,
                before[1],
            );
            if let Some(top) = top {
                own.inset.top = top;
                own.inset.bottom = LengthPercentageAuto::auto();
            }
        }
        if *tree.style(id).map_err(fail)? != own {
            tree.set_style(id, own).map_err(fail)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// `position-try-fallbacks`, as `Fallback` and a tooltip's bubble write it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flips {
    None,
    Block,
    Inline,
    Both,
}

/// Where a box placed against an anchor with a `Fallback` or a `FitRoom` goes,
/// as [`tried`] chooses it.
struct Tried {
    /// The insets, mirrored across the anchor where a try flipped them.
    inset: [Len; 4],
    /// The room the insets leave in the area each axis is placed in, inline
    /// then block: what `FitRoom` caps the box to.
    room: [f32; 2],
    /// That area, start and end on the page, whose size a percentage size
    /// along the axis measures.
    area: [[f32; 2]; 2],
}

/// Whether `style`'s box slides onto the page along each axis, inline then
/// block: under `Shift`, or pinned at both edges by `inset`, whose `stretch`
/// takes no `unsafe` in the sheet.
fn shifts(style: &Computed, inset: [Len; 4]) -> [bool; 2] {
    let [left, right, top, bottom] = inset;
    let both = |a: Len, b: Len| a != Len::Auto && b != Len::Auto;
    [
        style.shift[0] || both(left, right),
        style.shift[1] || both(top, bottom),
    ]
}

/// Where a box `size` long starts along one axis against an anchor, which
/// starts at `anchor[0]` and is `anchor[1]` long: at the pinned edge of
/// `area`, start first, or centred on the anchor with neither edge pinned.
/// Under `shift` it then slides onto the page, which is `page` long
/// ([`shifted`]).
fn placed_on_anchor(
    area: [f32; 2],
    anchor: [f32; 2],
    [from, to]: [Len; 2],
    size: f32,
    shift: bool,
    page: f32,
) -> f32 {
    let [start, length] = anchor;
    let [before, after] = [from, to].map(|len| match len {
        Len::Auto => 0.0,
        len => resolve_length(len, length),
    });
    let [low, high] = [area[0] + before, area[1] - after];
    let at = match (from != Len::Auto, to != Len::Auto) {
        (false, true) => high - size,
        (false, false) => start + (length - size) / 2.0,
        _ => low,
    };
    if shift {
        shifted(at, size, [low, high], [0.0, page])
    } else {
        at
    }
}

/// Where a box `size` long that starts at `at` slides to, by a browser's
/// default overflow alignment (CSS Box Alignment 3 §4.4.1.2, as Chromium
/// does it): inside `room`, its inset-modified containing block, where it fits
/// there, and otherwise inside `room` and `page` together, start edge first.
/// `room` is the insets as written: where they cross, its end is before its
/// start and nothing fits in it, which is how Blink's `ComputeInsets` reads it.
fn shifted(at: f32, size: f32, room: [f32; 2], page: [f32; 2]) -> f32 {
    let [low, high] = if size <= room[1] - room[0] {
        room
    } else {
        [room[0].min(page[0]), room[1].max(page[1])]
    };
    at.min(high - size).max(low)
}

/// The try a browser places `style`'s box with: its own insets, then each
/// `position-try-fallbacks` flip in order — ordered by `position-try-order`'s
/// room where there is one — and the first whose box fits in the room its
/// area leaves, or its own insets where none does.
///
/// The sheet places such a box in the area its pins face (`ANCHOR_ROOM` in
/// `styles.rs`): from the anchor's edge at the pinned edge to the page's far
/// edge, the anchor's own box with both edges pinned, or the whole page with
/// neither. `anchor` and `size` are the anchor's and the box's, and `page` is
/// the page's width and height.
fn tried(style: &Computed, anchor: [f32; 4], page: (f32, f32), size: [f32; 2]) -> Tried {
    let flips: &[(bool, bool)] = match style.flips {
        Flips::None => &[(false, false)],
        Flips::Block => &[(false, false), (false, true)],
        Flips::Inline => &[(false, false), (true, false)],
        Flips::Both => &[(false, false), (false, true), (true, false), (true, true)],
    };
    let place = |&(across, down): &(bool, bool)| {
        let mut inset = style.inset;
        if across {
            inset.swap(0, 1);
        }
        if down {
            inset.swap(2, 3);
        }
        // One axis: the room, the area, and whether the box fits there. A
        // shifted box is checked where it slides to.
        let along = |far: f32,
                     start: f32,
                     length: f32,
                     [from, to]: [Len; 2],
                     capped: bool,
                     shift: bool,
                     size: f32| {
            let area = match (from != Len::Auto, to != Len::Auto) {
                (true, false) => [start, far],
                (false, true) => [0.0, start + length],
                (true, true) => [start, start + length],
                (false, false) => [0.0, far],
            };
            let [before, after] = [from, to].map(|len| match len {
                Len::Auto => 0.0,
                len => resolve_length(len, length),
            });
            let [low, high] = area;
            let room = high - low - before - after;
            let extent = if capped { size.min(room) } else { size };
            let at = placed_on_anchor(area, [start, length], [from, to], extent, shift, far);
            let fits = at >= low + before - 0.5 && at + extent <= high - after + 0.5;
            (room.max(0.0), area, fits)
        };
        let [left, right, top, bottom] = inset;
        let [x, y, width, height] = anchor;
        let [shift_x, shift_y] = shifts(style, inset);
        let across = along(
            page.0,
            x,
            width,
            [left, right],
            style.room[0],
            shift_x,
            size[0],
        );
        let down = along(
            page.1,
            y,
            height,
            [top, bottom],
            style.room[1],
            shift_y,
            size[1],
        );
        let out = Tried {
            inset,
            room: [across.0, down.0],
            area: [across.1, down.1],
        };
        (out, across.2 && down.2)
    };
    let mut tries: Vec<(Tried, bool)> = flips.iter().map(place).collect();
    if let Some(axis) = style.try_order {
        let room = |t: &Tried| t.room.get(axis).copied().unwrap_or(0.0);
        tries.sort_by(|a, b| room(&b.0).total_cmp(&room(&a.0)));
    }
    match tries.iter().position(|(_, fits)| *fits) {
        Some(at) => tries.swap_remove(at).0,
        None => place(&(false, false)).0,
    }
}

/// Lays `root` out until no pin in `pins` moves, as [`settle_pins`] says.
/// A pin measured from a box that is itself repinned can move once more after
/// that box does, so this runs once per pin at most, and once more when a pin
/// shrinks to fit.
#[expect(clippy::too_many_arguments, reason = "one layout's inputs")]
fn lay_out_pins(
    tree: &mut TaffyTree<usize>,
    root: NodeId,
    scene: &Scene,
    styles: &[Computed],
    fonts: &mut Fonts,
    ids: &[Option<NodeId>],
    pins: &[Repinned],
    room: (AvailableSpace, AvailableSpace),
) -> Result<(), String> {
    let fits = fit_pins(tree, scene, styles, fonts, ids, pins)?;
    // Measuring a pin lays it out on its own, which leaves it at the page's
    // corner until the page is laid out again.
    let measured = fits.iter().any(Option::is_some);
    for round in 0..=pins.len() {
        let height = tree.layout(root).map_or(0.0, |l| l.size.height);
        let across = scene.width as f32;
        let changed = settle_pins(tree, root, ids, styles, pins, &fits, (across, height))?;
        if !changed && !(measured && round == 0) {
            break;
        }
        lay_out(tree, root, scene, styles, fonts, room.0, room.1)?;
    }
    Ok(())
}

/// Each of `pins`' narrowest and widest content, `(min-content,
/// max-content)`, where [`shrinks`] says it shrinks to fit, measured with no
/// width of its own. Each measured pin is marked dirty, so the next layout of
/// the page places it again.
fn fit_pins(
    tree: &mut TaffyTree<usize>,
    scene: &Scene,
    styles: &[Computed],
    fonts: &mut Fonts,
    ids: &[Option<NodeId>],
    pins: &[Repinned],
) -> Result<Vec<Option<(f32, f32)>>, String> {
    let fail = |e: taffy::TaffyError| format!("layout: {e}");
    let mut fits = Vec::with_capacity(pins.len());
    for pin in pins {
        let (Some(&Some(id)), Some(style)) = (ids.get(pin.index), styles.get(pin.index)) else {
            fits.push(None);
            continue;
        };
        if !shrinks(style) {
            fits.push(None);
            continue;
        }
        let mut own = tree.style(id).map_err(fail)?.clone();
        own.size.width = Dimension::auto();
        tree.set_style(id, own).map_err(fail)?;
        let mut widths = [0.0; 2];
        for (width, space) in widths
            .iter_mut()
            .zip([AvailableSpace::MinContent, AvailableSpace::MaxContent])
        {
            lay_out(
                tree,
                id,
                scene,
                styles,
                fonts,
                space,
                AvailableSpace::MaxContent,
            )?;
            *width = tree.layout(id).map_or(0.0, |l| l.size.width);
        }
        tree.mark_dirty(id).map_err(fail)?;
        fits.push(Some((widths[0], widths[1])));
    }
    Ok(fits)
}

fn line_at(index: i16) -> GridPlacement<String> {
    GridPlacement::from_line_index(index)
}

/// Measures every table's columns and gives them their first tracks.
///
/// A column is as wide as its widest box. The tracks are `minmax(min,
/// <max>fr)`, which is what a browser's automatic layout comes to whenever the
/// table is at least as wide as its content: a table sized to its content
/// gets each column's max-content width, and a wider one shares the room in
/// proportion to them. [`settle_tables`] handles a narrower one.
fn measure_tables(
    tree: &mut TaffyTree<usize>,
    tables: &mut [TableGrid],
    scene: &Scene,
    styles: &[Computed],
    fonts: &mut Fonts,
) -> Result<(), String> {
    let fail = |e: taffy::TaffyError| format!("layout: {e}");
    for table in tables.iter_mut() {
        let (mut min, mut max) = (Vec::new(), Vec::new());
        for boxes in &table.columns {
            let (mut lo, mut hi) = (0.0_f32, 0.0_f32);
            for &id in boxes {
                for (width, out) in [
                    (AvailableSpace::MinContent, &mut lo),
                    (AvailableSpace::MaxContent, &mut hi),
                ] {
                    lay_out(
                        tree,
                        id,
                        scene,
                        styles,
                        fonts,
                        width,
                        AvailableSpace::MaxContent,
                    )?;
                    let size = tree.layout(id).map_err(fail)?.size.width;
                    *out = out.max(size);
                }
            }
            min.push(lo);
            max.push(hi.max(lo));
        }
        let mut grid = tree.style(table.id).map_err(fail)?.clone();
        grid.grid_template_columns = shares(&min, &max);
        // A table is never narrower than its columns can be.
        if grid.min_size.width == LengthPercentageAuto::auto() {
            grid.min_size.width =
                LengthPercentageAuto::length(min.iter().sum::<f32>() + table.edges);
        }
        tree.set_style(table.id, grid).map_err(fail)?;
        table.min = min;
        table.max = max;
    }
    Ok(())
}

/// A `minmax(min, <max>fr)` track per column.
fn shares(min: &[f32], max: &[f32]) -> Vec<GridTemplateComponent<String>> {
    min.iter()
        .zip(max)
        .map(|(&lo, &hi)| {
            GridTemplateComponent::Single(TrackSizingFunction {
                min: MinTrackSizingFunction::length(lo),
                max: MaxTrackSizingFunction::fr(hi),
            })
        })
        .collect()
}

/// Gives each table narrower than its content the column widths a browser
/// would, from the width the last layout gave the table. Answers whether any
/// table changed, so the caller lays the page out again.
///
/// Between the columns' min-content and max-content widths a browser grows
/// every column from its minimum, in proportion to how far it is from its
/// maximum — which no grid track says, so the widths go in as pixels.
fn settle_tables(tree: &mut TaffyTree<usize>, tables: &mut [TableGrid]) -> Result<bool, String> {
    let fail = |e: taffy::TaffyError| format!("layout: {e}");
    let mut moved = false;
    for table in tables.iter_mut() {
        let layout = tree.layout(table.id).map_err(fail)?;
        let room = layout.size.width - table.edges;
        let lo: f32 = table.min.iter().sum();
        let hi: f32 = table.max.iter().sum();
        let count = table.max.len() as f32;
        let widths = if table.max.is_empty() || (room >= hi && hi > 0.0) {
            None
        } else if hi <= 0.0 {
            // Nothing in any column: the room is shared evenly.
            Some(vec![room.max(0.0) / count; table.max.len()])
        } else if room > lo {
            let share = (room - lo) / (hi - lo);
            Some(
                table
                    .min
                    .iter()
                    .zip(&table.max)
                    .map(|(&a, &b)| a + (b - a) * share)
                    .collect(),
            )
        } else {
            Some(table.min.clone())
        };
        if widths == table.squeezed {
            continue;
        }
        let mut grid = tree.style(table.id).map_err(fail)?.clone();
        grid.grid_template_columns = match &widths {
            Some(widths) => widths.iter().map(|&w| grid_track(Len::Px(w))).collect(),
            None => shares(&table.min, &table.max),
        };
        tree.set_style(table.id, grid).map_err(fail)?;
        table.squeezed = widths;
        moved = true;
    }
    Ok(moved)
}

/// A picture's box: whatever the scene declared, and where it declared
/// nothing, the size the source has.
///
/// A source the painter read has a size of its own — a PNG's pixels, an SVG's
/// `width` and `height`, or its `viewBox` where it has only that — which is the
/// size an `img` takes in a page when no rule says otherwise. A source it could
/// not read has none, so the placeholder fills the box around it instead of
/// collapsing to nothing — which is the whole complaint an image that painted
/// blank was.
fn picture_style(style: &Computed, picture: Option<&Picture>) -> Style {
    let mut out = taffy_style(style);
    let (width, height) = match picture {
        Some(picture) => {
            let (w, h) = picture.intrinsic();
            (Dimension::length(w), Dimension::length(h))
        }
        None => (Dimension::percent(1.0), Dimension::percent(1.0)),
    };
    if style.size[0] == Len::Auto {
        out.size.width = width;
    }
    if style.size[1] == Len::Auto {
        out.size.height = height;
    }
    out
}

/// A box held back from the in-flow walk of its stacking context: the origin,
/// clip and list mark it would have been drawn with there.
struct Held {
    index: usize,
    x: f32,
    y: f32,
    clip: Option<Mask>,
    marker: Option<(Marker, u32)>,
}

struct Painter<'a> {
    scene: &'a Scene,
    styles: &'a [Computed],
    /// One slot per scene node: the pixels of a picture whose source was read.
    pictures: &'a [Option<Picture>],
    tree: &'a TaffyTree<usize>,
    ids: &'a [Option<NodeId>],
    fonts: &'a mut Fonts,
    /// Positioned boxes and stacking contexts met during the in-flow walk,
    /// held back to be painted after it. A browser paints a stacking
    /// context's positioned descendants, and the stacking contexts inside it,
    /// after all its in-flow content (CSS 2.1 Appendix E step 8), so a pinned
    /// panel sits over the in-flow siblings written after its anchor rather
    /// than under them (#176). Each entry is where the box would have been
    /// drawn, so draining the queue paints it exactly there, only later.
    deferred: Vec<Held>,
    /// The held boxes at a level above zero ([`Computed::level`]), with their
    /// level: they paint after every box in `deferred`, lowest level first and
    /// in tree order within one (step 9).
    raised: Vec<(i32, Held)>,
    /// The boxes placed against an anchor met so far (`escape`), each with
    /// the origin it is placed from: they are in the top layer, so they paint
    /// after the whole page, out of every clip, with the open dialogs
    /// ([`Painter::top_layer`]).
    anchored: Vec<(usize, f32, f32)>,
    /// The pinned boxes measured from a box other than their parent
    /// ([`repinned`]), by scene index.
    pins: &'a [Repinned],
    /// One slot per scene node: the clip a box that [`pins`](Self::pins)
    /// measures from hands its children, once it is painted. A pinned box is
    /// clipped where the box it is measured from would clip it, not by a
    /// `Clip` or `Scroll` box between the two, as in a browser.
    clips: Vec<Option<Option<Mask>>>,
}

impl Painter<'_> {
    /// The clip a lifted `child` of a box that clips to `inner` is drawn
    /// with: the one the box it is measured from hands its children, or none
    /// when that is the page.
    fn clip_for(&self, child: usize, inner: Option<&Mask>) -> Option<Mask> {
        match self.pins.binary_search_by_key(&child, |pin| pin.index) {
            Ok(at) => self.pins.get(at).and_then(|pin| {
                pin.against
                    .and_then(|from| self.clips.get(from).cloned().flatten().flatten())
            }),
            Err(_) => inner.cloned(),
        }
    }

    /// Holds a lifted box back until its stacking context closes
    /// ([`Painter::close`]), with the origin, clip and list mark it would
    /// have painted with in the flow.
    fn hold(
        &mut self,
        index: usize,
        (x, y): (f32, f32),
        clip: Option<Mask>,
        marker: Option<(Marker, u32)>,
    ) {
        let held = Held {
            index,
            x,
            y,
            clip,
            marker,
        };
        let level = self.styles.get(index).map_or(0, Computed::level);
        if level > 0 {
            self.raised.push((level, held));
        } else {
            self.deferred.push(held);
        }
    }

    /// Paints the positioned boxes the in-flow walk held back, in tree order.
    /// A positioned box drawn here may itself hold positioned descendants,
    /// which land in the queue as it paints. They come next in tree order,
    /// before the boxes still waiting: a pinned box is not a stacking context,
    /// so what is pinned inside it belongs to the same context as it does, and
    /// a box pinned after the wrapper paints over it (#347).
    fn drain_deferred(&mut self, canvas: &mut Pixmap) {
        for held in std::mem::take(&mut self.deferred) {
            let at = (held.x, held.y);
            self.draw_item(canvas, held.index, at, held.clip.as_ref(), held.marker);
            self.drain_deferred(canvas);
        }
    }

    /// Ends a stacking context: its boxes held at level zero in tree order,
    /// then the raised ones by level. A raised box is a stacking context of
    /// its own, so it holds nothing back into this one.
    fn close(&mut self, canvas: &mut Pixmap) {
        self.drain_deferred(canvas);
        let mut raised = std::mem::take(&mut self.raised);
        raised.sort_by_key(|(level, _)| *level);
        for (_, held) in raised {
            let at = (held.x, held.y);
            self.draw_item(canvas, held.index, at, held.clip.as_ref(), held.marker);
        }
    }

    /// Paints the top layer, over the whole page: the open dialogs' scrims in
    /// `dialogs` and every box placed against an anchor, in tree order, the
    /// order the runtime shows them in on a page that opens them at once
    /// (#351). Painting one may meet more of them inside it, which come
    /// after it in tree order, so the next is always the first left.
    fn top_layer(&mut self, canvas: &mut Pixmap, dialogs: Vec<usize>) {
        let mut waiting: Vec<(usize, f32, f32)> =
            dialogs.into_iter().map(|index| (index, 0.0, 0.0)).collect();
        loop {
            waiting.append(&mut self.anchored);
            let Some((first, _)) = waiting.iter().enumerate().min_by_key(|(_, w)| w.0) else {
                return;
            };
            let (index, x, y) = waiting.swap_remove(first);
            self.draw(canvas, index, x, y, None);
        }
    }

    /// Opens a stacking context: what was held back for the one around it is
    /// set aside until this one closes, and answered so it can be put back.
    fn open(&mut self) -> (Vec<Held>, Vec<(i32, Held)>) {
        (
            std::mem::take(&mut self.deferred),
            std::mem::take(&mut self.raised),
        )
    }

    /// Draws one node and its children, in document order, which is paint
    /// order: a later sibling covers an earlier one.
    fn draw(&mut self, canvas: &mut Pixmap, index: usize, x: f32, y: f32, clip: Option<&Mask>) {
        self.draw_item(canvas, index, (x, y), clip, None);
    }

    /// [`Painter::draw`], with the list mark the node carries as an item.
    ///
    /// **An element with an opacity is one picture.** It is painted, children
    /// and all, onto a layer of its own at full strength, and the layer is
    /// laid on the canvas at the element's opacity, which is what a browser
    /// does: two overlapping children of a half-faded stack read as one grey.
    /// Everything the element owns is in that picture — its list mark, its
    /// pinned and fixed descendants, whose stacking context the opacity is,
    /// and the backdrop its own blur reads from the canvas under it.
    fn draw_item(
        &mut self,
        canvas: &mut Pixmap,
        index: usize,
        (x, y): (f32, f32),
        clip: Option<&Mask>,
        marker: Option<(Marker, u32)>,
    ) {
        let Some(style) = self.styles.get(index) else {
            return;
        };
        let opacity = style.opacity;
        if opacity >= 1.0 || style.hidden {
            // A stacking context paints whole: what is lifted inside it paints
            // at its own end, not with the context it sits in.
            let outer = style.isolates().then(|| self.open());
            if let Some((kind, item)) = marker {
                self.marker(canvas, kind, item, index, (x, y), clip);
            }
            self.paint(canvas, None, index, x, y, clip);
            if let Some((deferred, raised)) = outer {
                self.close(canvas);
                self.deferred = deferred;
                self.raised = raised;
            }
            return;
        }
        let Some(mut layer) = Pixmap::new(canvas.width(), canvas.height()) else {
            return;
        };
        let (deferred, raised) = self.open();
        if let Some((kind, item)) = marker {
            self.marker(&mut layer, kind, item, index, (x, y), clip);
        }
        self.paint(&mut layer, Some(canvas), index, x, y, clip);
        self.close(&mut layer);
        self.deferred = deferred;
        self.raised = raised;
        canvas.draw_pixmap(
            0,
            0,
            layer.as_ref(),
            &PixmapPaint {
                opacity,
                blend_mode: BlendMode::SourceOver,
                quality: FilterQuality::Nearest,
            },
            Transform::identity(),
            None,
        );
    }

    /// One node's own paint and its children's, onto `canvas`. `backdrop` is
    /// what the node's own backdrop blur reads, when that is not `canvas`.
    fn paint(
        &mut self,
        canvas: &mut Pixmap,
        backdrop: Option<&Pixmap>,
        index: usize,
        x: f32,
        y: f32,
        clip: Option<&Mask>,
    ) {
        let (Some(node), Some(style), Some(&Some(id))) = (
            self.scene.node(index),
            self.styles.get(index),
            self.ids.get(index),
        ) else {
            return;
        };
        // `VisuallyHidden`: paint nothing — not the box, not its children, not
        // its text. The node is still in the scene, so its text has already
        // counted towards the accessible name; it just leaves no ink (#188).
        if style.hidden {
            return;
        }
        let Ok(layout) = self.tree.layout(id) else {
            return;
        };
        let (across, down) = shift(style, layout.size);
        let left = x + layout.location.x + across;
        let top = y + layout.location.y + down;
        let right = left + layout.size.width;
        let bottom = top + layout.size.height;
        let box_ = Box2 {
            l: px(left),
            t: px(top),
            r: px(right),
            b: px(bottom),
        };

        if let Some(text) = node.text.as_deref() {
            // The run in a single-line field is its editor, which a browser
            // scrolls, so its value is cut off at the editor's edges: inside
            // the padding, and short of the field's button.
            let owned;
            let clip = if style.editor == Editor::Line {
                owned = clipped(clip, box_, [[0.0; 2]; 4], canvas.width(), canvas.height());
                owned.as_deref()
            } else {
                clip
            };
            // The *unrounded* width, because that is the one the measure pass
            // wrapped against; a pixel less would wrap the last word again.
            self.text(canvas, text, style, box_, layout.size.width, clip);
            return;
        }

        let radii = style.radii.map(|r| {
            [
                resolve_length(r, layout.size.width),
                resolve_length(r, layout.size.height),
            ]
        });
        if !style.shadow.is_empty() {
            // An outer shadow is painted outside the border box and nowhere
            // else, so the box is knocked out of whatever clip was already in
            // force. A ring around a transparent control is the case that
            // needs it: without the knockout the ring fills the control.
            let outside = Outside {
                clip,
                hole: hole_of(box_, radii, canvas.width(), canvas.height()),
                inside: box_.inside(radii),
            };
            // Back to front: a `box-shadow` list paints the first layer over
            // the ones after it, so the last is laid down first.
            for shadow in style.shadow.iter().rev().copied() {
                let cast = box_.offset(shadow.x, shadow.y).grow(shadow.spread);
                let corner = spread_radii(radii, box_, shadow.spread);
                if shadow.blur > 0.0 {
                    cast_blurred(canvas, cast, corner, shadow, &outside);
                } else if let Some(under) = outside.within(canvas, cast.on_device()) {
                    fill(canvas, cast, corner, shadow.colour, Some(&under));
                }
            }
        }
        // The page behind the box is blurred before the box paints over it, so
        // a scrim's tenth of black lands on a softened page. Between the shadow
        // and the background: the shadow is cast outside the box and the
        // background fills over the blur.
        if style.backdrop_blur > 0.0 {
            backdrop_blur(canvas, backdrop, box_, radii, style.backdrop_blur, clip);
        }
        if style.background.visible() {
            fill(canvas, box_, radii, style.background, clip);
        }
        let widths = style.border_widths();
        if widths.iter().any(|w| *w > 0.0) && style.border_colour.unwrap_or(style.colour).visible()
        {
            // Four edges the same is one stroke around the box, which is the
            // border every program wrote before an edge could be named on its
            // own. Anything else is the ring between the two boxes.
            let uniform = widths.iter().all(|w| (*w - widths[0]).abs() < f32::EPSILON);
            if uniform {
                stroke(canvas, box_, radii, widths[0], style, clip);
            } else {
                stroke_edges(canvas, box_, radii, widths, style, clip);
            }
        }

        if let Some(slider) = style.range {
            self.slider(canvas, style, box_, slider, clip);
            return;
        }

        if style.mark != Mark::None {
            self.mark(canvas, style, box_, clip);
            return;
        }

        // A picture is clipped to its own rounded content box, the way a
        // browser clips an `<img>`'s or an `<svg>`'s content: inside its
        // padding, each corner's radii less the border and padding on their
        // own axes. That is what makes an avatar round rather than a round
        // box with a square picture sitting in it.
        let rounds = node.picture.is_some() && radii.iter().flatten().any(|r| *r > 0.0);
        let basis = layout.size.width;
        let mut inset = style.padding.map(|side| resolve_length(side, basis));
        for (side, width) in inset.iter_mut().zip(widths) {
            *side += width;
        }
        // An `<input>` clips what is in it whatever its `overflow`, which the
        // user-agent sheet sets to `clip !important`: an editor taller than a
        // short field is cut off at the field's edges. That `clip` makes no
        // scroll container, so it leaves the layout alone.
        //
        // A browser clips overflow at the padding box, inside the border, with
        // each corner's radii less the border on their own axes. A picture is
        // cut at its rounded content box.
        let owned;
        // `clip` on one axis beside `visible` on the other cuts that axis
        // alone, square, and leaves the other running off the page both ways.
        let cuts = style.cuts();
        let inner = if cuts[0] || cuts[1] || rounds {
            let (frame, corners) = if rounds {
                (box_.shrink(inset), inner_radii(radii, box_, inset))
            } else if cuts == [true, true] {
                (box_.shrink(widths), inner_radii(radii, box_, widths))
            } else {
                let page = Box2 {
                    l: -1,
                    t: -1,
                    r: (canvas.width() as f32 / DEVICE_SCALE).ceil() as i32 + 1,
                    b: (canvas.height() as f32 / DEVICE_SCALE).ceil() as i32 + 1,
                };
                (box_.shrink(widths).open(cuts, page), circular(0.0))
            };
            owned = clipped(clip, frame, corners, canvas.width(), canvas.height());
            owned.as_deref()
        } else {
            clip
        };
        if self.pins.iter().any(|pin| pin.against == Some(index))
            && let Some(slot) = self.clips.get_mut(index)
        {
            *slot = Some(inner.cloned());
        }
        if let Some(art) = node.picture.as_ref() {
            // Inside its own padding and border, which is where a browser draws
            // a picture: the box a drawing fills is the content box. Without it
            // a padded icon painted over its own frame, and a bordered picture
            // painted over its own border.
            self.picture(canvas, box_.shrink(inset), index, style, inner, art);
            return;
        }
        let mut item = 0_u32;
        let from = children_origin(style, self.tree, id, (x + across, y + down), (left, top));
        for &child in &node.children {
            let Some(kid) = self.styles.get(child) else {
                continue;
            };
            // The top layer paints after the whole page, from the top.
            if kid.top {
                continue;
            }
            // A list marker is for the in-flow items of a list, so a pinned
            // child neither carries one nor counts.
            let mut mark = None;
            if style.marker != Marker::None
                && !kid.absolute
                && self.scene.node(child).is_some_and(|c| c.text.is_none())
            {
                item = item.saturating_add(1);
                mark = Some((style.marker, item));
            }
            // A positioned child, or one that is a stacking context of its
            // own, paints after the in-flow content of its stacking context,
            // not here in tree order, so it is held back with the origin, clip
            // and mark it would have painted with (#176, #347). An item of a
            // marked list is one: the sheet positions it, as the box its mark
            // hangs from.
            //
            // A fixed child hangs off the viewport, so it is neither placed
            // here nor clipped by anything here. A child placed against an
            // anchor (`escape`) is in the top layer: it paints after the whole
            // page, with no clip, so a panel pinned to a trigger inside a
            // `Scroll` box hangs below the trigger rather than being cut off
            // at the scroller's edge (#168). It paints from where the layout
            // put its parent, which no translate around it moves.
            //
            // It is placed against its anchor already ([`settle_pins`]).
            if kid.escape {
                let (x, y) = laid_out_from(self.tree, self.ids, child);
                self.anchored.push((child, x, y));
                continue;
            }
            if kid.lifted() || mark.is_some() {
                if kid.fixed {
                    self.hold(child, (0.0, 0.0), None, None);
                } else {
                    let clip = self.clip_for(child, inner);
                    self.hold(child, from, clip, mark);
                }
                continue;
            }
            self.draw_item(canvas, child, from, inner, mark);
        }
    }

    /// Draws a picture into the box the layout gave it.
    ///
    /// A raster is scaled to that box, nearest neighbour, in integers — the
    /// same pixel for the same box on every host. A vector is drawn into it at
    /// the box's own size. A source that was not read is neither: it is a
    /// framed grey placeholder, which says "a picture belongs here" without
    /// pretending to be one.
    fn picture(
        &mut self,
        canvas: &mut Pixmap,
        box_: Box2,
        index: usize,
        style: &Computed,
        clip: Option<&Mask>,
        art: &Art,
    ) {
        let Some(picture) = self.pictures.get(index).and_then(Option::as_ref) else {
            fill(canvas, box_, circular(0.0), PLACEHOLDER_EDGE, clip);
            fill(
                canvas,
                box_.grow(-1.0),
                circular(0.0),
                PLACEHOLDER_FILL,
                clip,
            );
            return;
        };
        // An icon's `currentColor` is the colour this element paints in, which
        // is the whole of what an icon is for. An image's is not: its source is
        // a document of its own, where `color` is back at its initial value and
        // no rule on the page reaches it.
        let colour = match art {
            Art::Artwork(_) => style.colour,
            Art::Source(_) => Rgba::BLACK,
        };
        picture.draw(canvas, box_.scale(DEVICE_SCALE), colour, clip);
    }

    /// A slider: a bar across the middle of its box, and a round thumb on it
    /// at the value.
    ///
    /// The track is two colours, the way a browser and every design system
    /// paint one: the run from the start to the thumb takes the element's
    /// `Foreground` and the remainder after it takes the element's
    /// `Background`, so a slider shows how far along it is beyond where the
    /// knob sits. The thumb is the `Foreground` too. The bar is a quarter of
    /// the box's height and has no corners, because a browser paints it with a
    /// gradient and a gradient has none. The thumb is one line across, and its
    /// **centre** runs from half a thumb inside the near end to half a thumb
    /// inside the far one, which is where a browser stops it so that a slider
    /// at either end is still whole.
    ///
    /// A box smaller than a line shrinks the thumb to fit it, which is the one
    /// place this and a browser differ: a browser's thumb is one line whatever
    /// the box is and hangs out of it. A thumb that fits is the better picture
    /// and one that overflows is the better copy, and below a line there is no
    /// size that is both.
    fn slider(
        &mut self,
        canvas: &mut Pixmap,
        style: &Computed,
        box_: Box2,
        slider: Slider,
        clip: Option<&Mask>,
    ) {
        let left = box_.l as f32;
        let top = box_.t as f32;
        let width = box_.r as f32 - left;
        let height = box_.b as f32 - top;
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let bar = height * TRACK_HEIGHT;
        let middle = top + height / 2.0;
        let bar_top = px(middle - bar / 2.0);
        let bar_bottom = px(middle + bar / 2.0);
        let size = ROOT_FONT_SIZE.min(height).min(width);
        let travel = (width - size).max(0.0);
        let centre = left + size / 2.0 + travel * slider.fraction().clamp(0.0, 1.0);
        // The unfilled remainder of the track, in the element's `Background`:
        // the part after the thumb, which a browser and every design system
        // paint a different colour from the run up to it. Drawn across the whole
        // bar first, so the fill below covers the start of it.
        fill(
            canvas,
            Box2 {
                l: box_.l,
                t: bar_top,
                r: box_.r,
                b: bar_bottom,
            },
            circular(0.0),
            style.background,
            clip,
        );
        // The filled part of the track, in the element's `Foreground`: the run
        // from the start to the thumb, which is the "how far along" cue a slider
        // with one colour cannot give beyond where its knob sits.
        fill(
            canvas,
            Box2 {
                l: box_.l,
                t: bar_top,
                r: px(centre),
                b: bar_bottom,
            },
            circular(0.0),
            style.colour,
            clip,
        );
        fill(
            canvas,
            Box2 {
                l: px(centre - size / 2.0),
                t: px(middle - size / 2.0),
                r: px(centre + size / 2.0),
                b: px(middle + size / 2.0),
            },
            circular(size / 2.0),
            style.colour,
            clip,
        );
    }

    /// The mark a widget draws inside its own box, in the box's own colour.
    ///
    /// A thumb is the box, fully rounded. A tick is a stroke through
    /// `(3.5, 8.5)`, `(6.5, 11.5)` and `(12.5, 4.5)` of a sixteen-unit square,
    /// scaled to the largest square the box holds and centred in it — the same
    /// three points, the same proportional width and the same round ends as
    /// the mask the stylesheet's reset writes, so a browser and this painter
    /// draw one tick.
    fn mark(&mut self, canvas: &mut Pixmap, style: &Computed, box_: Box2, clip: Option<&Mask>) {
        let width = (box_.r - box_.l) as f32;
        let height = (box_.b - box_.t) as f32;
        let side = width.min(height);
        if side <= 0.0 {
            return;
        }
        if style.mark == Mark::Thumb || style.mark == Mark::Dot {
            // A thumb and a dot are the same shape — a disc filling the box —
            // and differ only in the box the scene gives them: a thumb takes
            // the whole control, a dot half of it. The reset's `::before` draws
            // the same two discs from the same two sizes.
            fill(canvas, box_, circular(side / 2.0), style.colour, clip);
            return;
        }
        let unit = side / 16.0;
        let left = box_.l as f32 + (width - side) / 2.0;
        let top = box_.t as f32 + (height - side) / 2.0;
        let mut pen = PathBuilder::new();
        pen.move_to(left + 3.5 * unit, top + 8.5 * unit);
        pen.line_to(left + 6.5 * unit, top + 11.5 * unit);
        pen.line_to(left + 12.5 * unit, top + 4.5 * unit);
        let Some(path) = pen.finish() else { return };
        let paint = Paint {
            anti_alias: true,
            shader: shade(style.colour),
            ..Paint::default()
        };
        let stroke = Stroke {
            width: 2.5 * unit,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint, &stroke, to_device(), clip);
    }

    /// The mark beside one item of a list, in the item's own colour and size.
    ///
    /// It hangs outside the item, as `list-style-position: outside` does, so a
    /// list with no padding along the text direction paints its marks off its
    /// own edge — which is what a browser does with it too.
    fn marker(
        &mut self,
        canvas: &mut Pixmap,
        kind: Marker,
        item: u32,
        index: usize,
        (x, y): (f32, f32),
        clip: Option<&Mask>,
    ) {
        let (Some(style), Some(&Some(id))) = (self.styles.get(index), self.ids.get(index)) else {
            return;
        };
        let Ok(layout) = self.tree.layout(id) else {
            return;
        };
        let (across, down) = shift(style, layout.size);
        let left = x + layout.location.x + across;
        let top = y + layout.location.y + down;
        let gap = style.font_size * MARKER_GAP;
        match kind {
            Marker::None => {}
            Marker::Disc => {
                // Centred on the item's first line, which is where a reader
                // looks for it.
                let size = style.font_size * MARKER_DISC;
                let middle = top + style.font_size * style.line_height / 2.0;
                let box_ = Box2 {
                    l: px(left - gap - size),
                    t: px(middle - size / 2.0),
                    r: px(left - gap),
                    b: px(middle + size / 2.0),
                };
                fill(canvas, box_, circular(size / 2.0), style.colour, clip);
            }
            Marker::Decimal => {
                let text = format!("{item}.");
                let (width, height) = extent(&shape(
                    self.fonts.system(style.mono),
                    &text,
                    style,
                    None,
                    Wrap::WordOrGlyph,
                ));
                let box_ = Box2 {
                    l: px(left - gap - width),
                    t: px(top),
                    r: px(left - gap),
                    b: px(top + height),
                };
                let style = style.clone();
                self.text(canvas, &text, &style, box_, width, clip);
            }
        }
    }

    /// Draws one text run at the box the layout gave it.
    ///
    /// **The ink's alpha is applied here, not by the shaper.** `cosmic_text`
    /// rasterizes a glyph to a coverage mask and hands the callback that
    /// coverage with the ink's red, green and blue only — the alpha it was
    /// given never reaches the pixel, so a translucent foreground used to
    /// paint at full strength beside a background that had faded correctly.
    /// `colour[3]` is the colour's alpha times the element's opacity already,
    /// and the coverage is multiplied by it.
    fn text(
        &mut self,
        canvas: &mut Pixmap,
        text: &str,
        style: &Computed,
        box_: Box2,
        width: f32,
        clip: Option<&Mask>,
    ) {
        // Shaped at the device resolution: the size and the wrapping width are
        // both scaled, so the glyphs are rasterized at their target size and
        // the lines break exactly where the CSS layout broke them.
        let scaled = style.scaled(DEVICE_SCALE);
        // The fixed-pitch system for a monospace run, the proportional one
        // otherwise; the glyphs are drawn from the same system's cache below,
        // so a run is rasterized in the face it was shaped in.
        let (fonts, cache) = self.fonts.pair(scaled.mono);
        let mut buffer = shape(
            fonts,
            text,
            &scaled,
            Some(width * DEVICE_SCALE),
            Wrap::WordOrGlyph,
        );
        // A hint is the element's own foreground, faded — the fraction the
        // sheet's `::placeholder` rule writes, so a browser and this painter
        // draw the same grey.
        let fade = if style.hint(text).is_some() {
            PLACEHOLDER_FADE
        } else {
            1.0
        };
        let colour = premultiply(style.colour, fade);
        if colour[3] == 0 {
            return;
        }
        let alpha = colour[3];
        let ink = cosmic_text::Color::rgba(colour[0], colour[1], colour[2], colour[3]);
        // The origin is the box's top-left in device pixels; the glyph offsets
        // the shaper hands back are already at the scaled size.
        let (ox, oy) = (
            px(box_.l as f32 * DEVICE_SCALE),
            px(box_.t as f32 * DEVICE_SCALE),
        );
        let (cw, ch) = (canvas.width(), canvas.height());
        let clipped = clip;
        let pixels = canvas.pixels_mut();
        buffer.draw(fonts, cache, ink, |gx, gy, w, h, pixel| {
            for dy in 0..h.min(64) {
                for dx in 0..w.min(4096) {
                    let sx = ox.saturating_add(gx).saturating_add(dx as i32);
                    let sy = oy.saturating_add(gy).saturating_add(dy as i32);
                    if sx < 0 || sy < 0 || sx as u32 >= cw || sy as u32 >= ch {
                        continue;
                    }
                    let coverage = clipped.map_or(255, |mask| {
                        let i = (sy as u32 as usize)
                            .saturating_mul(cw as usize)
                            .saturating_add(sx as usize);
                        mask.data().get(i).copied().unwrap_or(0)
                    });
                    if coverage == 0 {
                        continue;
                    }
                    let a = mul255(mul255(pixel.a(), alpha), coverage);
                    let src = [
                        mul255(pixel.r(), a),
                        mul255(pixel.g(), a),
                        mul255(pixel.b(), a),
                        a,
                    ];
                    let i = (sy as u32 as usize)
                        .saturating_mul(cw as usize)
                        .saturating_add(sx as usize);
                    if let Some(slot) = pixels.get_mut(i) {
                        *slot = over(src, *slot);
                    }
                }
            }
        });
        if style.decoration != Decoration::None {
            self.rule(canvas, &buffer, style, box_, clip);
        }
    }

    /// The underline or the strike-through, as a one-pixel rule under or
    /// through each line the buffer laid out.
    fn rule(
        &mut self,
        canvas: &mut Pixmap,
        buffer: &Buffer,
        style: &Computed,
        box_: Box2,
        clip: Option<&Mask>,
    ) {
        let thickness = (style.font_size / 14.0).max(1.0);
        for run in buffer.layout_runs() {
            // The buffer is shaped at `DEVICE_SCALE`, so its glyph metrics are
            // device pixels; the box and the fill below are in CSS pixels, so
            // bring them back before the scaled fill lands them at 2x.
            //
            // The glyphs' own extent, not the line's: a centred or right
            // aligned line does not start at the box's left edge, and a
            // right-to-left run stores its glyphs the other way round.
            let mut from = f32::INFINITY;
            let mut to = f32::NEG_INFINITY;
            for glyph in run.glyphs {
                from = from.min(glyph.x);
                to = to.max(glyph.x + glyph.w);
            }
            if to <= from {
                continue;
            }
            let (from, to) = (from / DEVICE_SCALE, to / DEVICE_SCALE);
            let line_y = run.line_y / DEVICE_SCALE;
            let offset = match style.decoration {
                Decoration::Underline => line_y + style.font_size * 0.12,
                _ => line_y - style.font_size * 0.3,
            };
            let top = box_.t.saturating_add(px(offset));
            let bar = Box2 {
                l: box_.l.saturating_add(px(from)),
                t: top,
                r: box_.l.saturating_add(px(to)),
                b: top.saturating_add(px(thickness).max(1)),
            };
            fill(canvas, bar, circular(0.0), style.colour, clip);
        }
    }
}

/// A box in whole device pixels.
#[derive(Clone, Copy)]
struct Box2 {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

impl Box2 {
    /// A rectangle in device pixels that this box (CSS pixels), with these
    /// corners, covers whole: the box at [`DEVICE_SCALE`] pulled in by its
    /// largest corner and a pixel more, so no curve or anti-aliased edge
    /// reaches it. `None` where nothing is left.
    fn inside(self, radii: Radii) -> Option<Self> {
        let corner = radii.iter().flatten().fold(0.0_f32, |most, r| most.max(*r));
        let pull = (corner * DEVICE_SCALE).ceil() as i32 + 1;
        let scale = DEVICE_SCALE as i32;
        let inside = Self {
            l: self.l.saturating_mul(scale).saturating_add(pull),
            t: self.t.saturating_mul(scale).saturating_add(pull),
            r: self.r.saturating_mul(scale).saturating_sub(pull),
            b: self.b.saturating_mul(scale).saturating_sub(pull),
        };
        (inside.l < inside.r && inside.t < inside.b).then_some(inside)
    }

    /// The device pixels a fill of this box (CSS pixels) can touch: the box at
    /// [`DEVICE_SCALE`], with a two-pixel guard for the anti-aliased edge.
    fn on_device(self) -> Self {
        let scale = DEVICE_SCALE as i32;
        Self {
            l: self.l.saturating_mul(scale).saturating_sub(2),
            t: self.t.saturating_mul(scale).saturating_sub(2),
            r: self.r.saturating_mul(scale).saturating_add(2),
            b: self.b.saturating_mul(scale).saturating_add(2),
        }
    }

    fn offset(self, x: f32, y: f32) -> Self {
        Self {
            l: self.l.saturating_add(px(x)),
            t: self.t.saturating_add(px(y)),
            r: self.r.saturating_add(px(x)),
            b: self.b.saturating_add(px(y)),
        }
    }

    /// The same box, its sides on each axis `kept` does not name moved out to
    /// `page`'s, inline then block.
    fn open(self, kept: [bool; 2], page: Self) -> Self {
        let [across, down] = kept;
        Self {
            l: if across { self.l } else { page.l },
            t: if down { self.t } else { page.t },
            r: if across { self.r } else { page.r },
            b: if down { self.b } else { page.b },
        }
    }

    /// The same box, pulled in by one distance per side: the inline start and
    /// end, then the block start and end, which is `Computed::padding`'s order.
    fn shrink(self, by: [f32; 4]) -> Self {
        Self {
            l: self.l.saturating_add(px(by[0])),
            t: self.t.saturating_add(px(by[2])),
            r: self.r.saturating_sub(px(by[1])),
            b: self.b.saturating_sub(px(by[3])),
        }
    }

    fn grow(self, by: f32) -> Self {
        let n = px(by);
        Self {
            l: self.l.saturating_sub(n),
            t: self.t.saturating_sub(n),
            r: self.r.saturating_add(n),
            b: self.b.saturating_add(n),
        }
    }

    /// The same box in device pixels. A picture paints straight onto the canvas
    /// rather than through [`to_device`], so the box it is given has to be
    /// scaled first.
    fn scale(self, by: f32) -> Self {
        Self {
            l: px(self.l as f32 * by),
            t: px(self.t as f32 * by),
            r: px(self.r as f32 * by),
            b: px(self.b as f32 * by),
        }
    }

    /// The smallest box holding both.
    fn union(self, other: Self) -> Self {
        Self {
            l: self.l.min(other.l),
            t: self.t.min(other.t),
            r: self.r.max(other.r),
            b: self.b.max(other.b),
        }
    }

    /// The part of this box inside `clip`, or the whole of it where nothing
    /// clips it. What is left of a box a `Clip` or a `Scroll` cut down.
    fn met_by(self, clip: Option<Self>) -> Self {
        match clip {
            None => self,
            Some(other) => Self {
                l: self.l.max(other.l),
                t: self.t.max(other.t),
                r: self.r.min(other.r),
                b: self.b.min(other.b),
            },
        }
    }

    /// Grows to hold `other`, unless `other` is empty — a box a clip cut to
    /// nothing put no pixel anywhere and must not hold a page open.
    fn absorb(&mut self, other: Self) {
        if other.r <= other.l || other.b <= other.t {
            return;
        }
        *self = self.union(other);
    }

    fn path(self, radii: Radii) -> Option<tiny_skia::Path> {
        self.inset_path(0.0, radii)
    }

    /// The same path, pulled `by` device pixels in on every side, in floating
    /// point.
    ///
    /// A stroke's centreline is half a width in, and half of an odd width is
    /// half a pixel — a number [`px`] has no room for. Rounding it is what put
    /// a one-pixel border astride the box's edge, so the inset is applied to
    /// the edges rather than to the box.
    fn inset_path(self, by: f32, radii: Radii) -> Option<tiny_skia::Path> {
        rounded(
            self.l as f32 + by,
            self.t as f32 + by,
            self.r as f32 - by,
            self.b as f32 - by,
            radii,
        )
    }
}

/// One corner's two radii, across and then down, for the four corners in
/// `Corner`'s own order: start-start, start-end, end-start, end-end.
///
/// A corner is an ellipse rather than a circle because CSS resolves a
/// percentage radius against the box's width horizontally and its height
/// vertically (CSS Backgrounds §5.1), so a box wider than it is tall has a
/// corner wider than it is deep.
type Radii = [[f32; 2]; 4];

/// The same radius on both axes of all four corners: a square corner at zero,
/// and a circular one otherwise. What a shape the painter draws for itself —
/// a thumb, a disc, a bar — asks for.
fn circular(radius: f32) -> Radii {
    [[radius; 2]; 4]
}

/// Where a `transform: translate` puts a box, against the size it was laid out
/// at. Applied after the layout, so no sibling moves — which is the whole
/// reason a control presses by a pixel this way rather than with a padding.
fn shift(style: &Computed, size: Size<f32>) -> (f32, f32) {
    style.translate.map_or((0.0, 0.0), |(across, down)| {
        (
            resolve_length(across, size.width),
            resolve_length(down, size.height),
        )
    })
}

/// A rounded rectangle, in floating point, with a radius per corner.
///
/// The corners run start-start, start-end, end-start, end-end — top-left,
/// top-right, bottom-left, bottom-right on a left-to-right page — which is the
/// order `ui/style`'s `Corner` declares them in.
fn rounded(l: f32, t: f32, r: f32, b: f32, radii: Radii) -> Option<tiny_skia::Path> {
    if r <= l || b <= t {
        return None;
    }
    let radii = clamp_radii(radii, r - l, b - t);
    let mut path = PathBuilder::new();
    if radii.iter().flatten().all(|v| *v <= 0.0) {
        path.push_rect(tiny_skia::Rect::from_ltrb(l, t, r, b)?);
        return path.finish();
    }
    // A quarter ellipse as one cubic; `K` is the classic control-point
    // fraction, and it is a constant so both platforms draw the same arc.
    const K: f32 = 0.552_285;
    let [[tl_x, tl_y], [tr_x, tr_y], [bl_x, bl_y], [br_x, br_y]] = radii;
    let (k_tl_x, k_tl_y) = (tl_x * K, tl_y * K);
    let (k_tr_x, k_tr_y) = (tr_x * K, tr_y * K);
    let (k_bl_x, k_bl_y) = (bl_x * K, bl_y * K);
    let (k_br_x, k_br_y) = (br_x * K, br_y * K);
    path.move_to(l + tl_x, t);
    path.line_to(r - tr_x, t);
    path.cubic_to(r - tr_x + k_tr_x, t, r, t + tr_y - k_tr_y, r, t + tr_y);
    path.line_to(r, b - br_y);
    path.cubic_to(r, b - br_y + k_br_y, r - br_x + k_br_x, b, r - br_x, b);
    path.line_to(l + bl_x, b);
    path.cubic_to(l + bl_x - k_bl_x, b, l, b - bl_y + k_bl_y, l, b - bl_y);
    path.line_to(l, t + tl_y);
    path.cubic_to(l, t + tl_y - k_tl_y, l + tl_x - k_tl_x, t, l + tl_x, t);
    path.close();
    path.finish()
}

/// CSS's own overlapping-radii rule: where two radii on one side add up to
/// more than that side is long, every radius is scaled by the same factor
/// until none of the four sides is over-subscribed.
///
/// The sum a side is held to is the sum along *that side's own axis* — the two
/// horizontal radii against the width on the top and the bottom, the two
/// vertical ones against the height on the left and the right — and the one
/// factor scales both axes of all four corners, which is what §5.5 says.
///
/// Scaling all four together rather than clipping each one is what keeps a box
/// with one big corner and one small one looking like the browser's.
/// The corners of the box inside a border of `widths`, inline start and end
/// then block start and end: each radius the box's own, clamped to its size,
/// less the border on its axis, the across one by the side edge and the down
/// one by the top or bottom edge, and none below zero (CSS Backgrounds 3
/// §5.2).
fn inner_radii(radii: Radii, box_: Box2, widths: [f32; 4]) -> Radii {
    let size = [(box_.r - box_.l) as f32, (box_.b - box_.t) as f32];
    let [tl, tr, bl, br] = clamp_radii(radii, size[0], size[1]);
    let pull =
        |[x, y]: [f32; 2], across: f32, down: f32| [(x - across).max(0.0), (y - down).max(0.0)];
    [
        pull(tl, widths[0], widths[2]),
        pull(tr, widths[1], widths[2]),
        pull(bl, widths[0], widths[3]),
        pull(br, widths[1], widths[3]),
    ]
}

/// The corners of a shadow cast from `box_` and spread by `spread`, as CSS
/// shapes them (CSS Backgrounds 3 §7.1.1): a square corner stays square, a
/// radius larger than the spread, or on a corner covering more than half its
/// box, grows by the spread, and a smaller one grows by less, so a ring
/// round a nearly square box is nearly square. A negative spread takes the
/// spread off every radius, and none below zero.
fn spread_radii(radii: Radii, box_: Box2, spread: f32) -> Radii {
    let size = [(box_.r - box_.l) as f32, (box_.b - box_.t) as f32];
    let corners = clamp_radii(radii, size[0], size[1]);
    corners.map(|[x, y]| {
        if x <= 0.0 && y <= 0.0 {
            return [0.0, 0.0];
        }
        let coverage = 2.0 * (x / size[0]).min(y / size[1]);
        [x, y].map(|r| {
            if spread <= 0.0 || r > spread || coverage > 1.0 {
                (r + spread).max(0.0)
            } else {
                let ratio = r / spread;
                let (gap, cover) = (1.0 - ratio, coverage * coverage * coverage);
                r + spread * (1.0 - gap * gap * gap * (1.0 - cover))
            }
        })
    })
}

fn clamp_radii(radii: Radii, width: f32, height: f32) -> Radii {
    let mut out = radii.map(|corner| corner.map(|v| if v.is_finite() { v.max(0.0) } else { 0.0 }));
    let [tl, tr, bl, br] = out;
    let mut factor = 1.0_f32;
    for (side, sum) in [
        (width, tl[0] + tr[0]),
        (width, bl[0] + br[0]),
        (height, tl[1] + bl[1]),
        (height, tr[1] + br[1]),
    ] {
        if sum > 0.0 {
            factor = factor.min(side / sum);
        }
    }
    if factor < 1.0 {
        for v in out.iter_mut().flatten() {
            *v *= factor;
        }
    }
    out
}

fn resolve_length(len: Len, basis: f32) -> f32 {
    match len {
        Len::Auto => 0.0,
        Len::Px(n) => n,
        Len::Percent(p) => basis * p / 100.0,
    }
}

fn fill(canvas: &mut Pixmap, box_: Box2, radii: Radii, colour: Rgba, clip: Option<&Mask>) {
    let Some(path) = box_.path(radii) else { return };
    let paint = Paint {
        anti_alias: true,
        shader: shade(colour),
        ..Paint::default()
    };
    canvas.fill_path(&path, &paint, FillRule::Winding, to_device(), clip);
}

fn stroke(
    canvas: &mut Pixmap,
    box_: Box2,
    radii: Radii,
    width: f32,
    style: &Computed,
    clip: Option<&Mask>,
) {
    // A CSS border sits inside the box, so the centreline is half a width in —
    // a half pixel for an odd width, which is why this is not a `grow`.
    let half = width / 2.0;
    let inner = radii.map(|corner| corner.map(|r| (r - half).max(0.0)));
    let Some(path) = box_.inset_path(half, inner) else {
        return;
    };
    let paint = Paint {
        anti_alias: true,
        shader: shade(style.border_colour.unwrap_or(style.colour)),
        ..Paint::default()
    };
    let mut pen = Stroke {
        width,
        ..Stroke::default()
    };
    if style.border_style.first() == Some(&Border::Dashed) {
        pen.dash = StrokeDash::new(vec![width * 3.0, width * 2.0], 0.0);
    }
    canvas.stroke_path(&path, &paint, &pen, to_device(), clip);
}

/// A border whose edges are not all the same, painted as the region between
/// the border box and the padding box.
///
/// The padding box is inset by each edge's *own* width, so an edge with no
/// width takes nothing out of the ring and paints nothing, while the edges
/// that are there keep their corners. That the ring is one shape rather than
/// four bands is why this works at all: `BorderColor` is whole-box, so the
/// mitre a browser draws between two edges is invisible and there is nothing
/// to divide.
///
/// A dashed border is the one thing a fill cannot say, so each present edge is
/// stroked along its own centreline instead, with the ring as its clip.
fn stroke_edges(
    canvas: &mut Pixmap,
    box_: Box2,
    radii: Radii,
    widths: [f32; 4],
    style: &Computed,
    clip: Option<&Mask>,
) {
    let (width, height) = (canvas.width(), canvas.height());
    // The ring and the hole are written inside the border box and nowhere
    // else, which is the stretch each is zeroed over when it is handed back.
    let reach = box_.on_device();
    let (Some(outer), Some(mut ring)) = (box_.path(radii), Spare::new(width, height, reach)) else {
        return;
    };
    ring.fill_path(&outer, FillRule::Winding, true, to_device());
    let [l, t, r, b] = [box_.l as f32, box_.t as f32, box_.r as f32, box_.b as f32];
    // Each corner's across radius pulls in by the side edge and its down
    // radius by the top or bottom edge, as a browser's padding box does, so a
    // corner whose two edges are different widths turns on an ellipse.
    let inner = rounded(
        l + widths[0],
        t + widths[2],
        r - widths[1],
        b - widths[3],
        inner_radii(radii, box_, widths),
    );
    // The ring is zero outside the border box, so cutting the hole and meeting
    // the clip only need the rows and columns the box reaches.
    if let (Some(inner), Some(mut hole)) = (inner, Spare::new(width, height, reach)) {
        hole.fill_path(&inner, FillRule::Winding, true, to_device());
        cut_within(&mut ring, &hole, reach);
    }
    if let Some(outside) = clip {
        narrow_within(&mut ring, outside, reach);
    }
    let paint = Paint {
        anti_alias: true,
        shader: shade(style.border_colour.unwrap_or(style.colour)),
        ..Paint::default()
    };
    let dashed = |edge: usize| style.border_style.get(edge) == Some(&Border::Dashed);
    if (0..4).any(dashed) {
        for (edge, &pen_width) in widths.iter().enumerate() {
            if pen_width <= 0.0 {
                continue;
            }
            let half = pen_width / 2.0;
            let mut line = PathBuilder::new();
            match edge {
                0 => {
                    line.move_to(l + half, t);
                    line.line_to(l + half, b);
                }
                1 => {
                    line.move_to(r - half, t);
                    line.line_to(r - half, b);
                }
                2 => {
                    line.move_to(l, t + half);
                    line.line_to(r, t + half);
                }
                _ => {
                    line.move_to(l, b - half);
                    line.line_to(r, b - half);
                }
            }
            let Some(line) = line.finish() else { continue };
            let mut pen = Stroke {
                width: pen_width,
                ..Stroke::default()
            };
            if dashed(edge) {
                pen.dash = StrokeDash::new(vec![pen_width * 3.0, pen_width * 2.0], 0.0);
            }
            canvas.stroke_path(&line, &paint, &pen, to_device(), Some(&ring));
        }
        return;
    }
    // A square box is a rectangle on whole device pixels, and the ring is zero
    // inside the inner edge, so only the four bands the edges cover are
    // filled. A rounded one keeps the one fill of its own shape.
    if radii.iter().flatten().all(|r| *r <= 0.0) {
        let hollow = Box2 {
            l: ((l + widths[0]) * DEVICE_SCALE).ceil() as i32 + 1,
            t: ((t + widths[2]) * DEVICE_SCALE).ceil() as i32 + 1,
            r: ((r - widths[1]) * DEVICE_SCALE).floor() as i32 - 1,
            b: ((b - widths[3]) * DEVICE_SCALE).floor() as i32 - 1,
        };
        let scale = DEVICE_SCALE as i32;
        let device = Box2 {
            l: box_.l * scale,
            t: box_.t * scale,
            r: box_.r * scale,
            b: box_.b * scale,
        };
        fill_around(canvas, device, Some(hollow), &ring, &paint);
        return;
    }
    canvas.fill_path(&outer, &paint, FillRule::Winding, to_device(), Some(&ring));
}

/// Fills the rectangle `outer` (device pixels) with `paint` through `mask`,
/// leaving out `hollow` where the mask is zero there.
///
/// A pixel under no coverage is one the fill leaves exactly as it was, so the
/// four bands around the hollow — top and bottom across the whole rectangle,
/// left and right between them, none overlapping — land the same pixels as
/// one fill of the whole rectangle, without running the blend over the middle.
/// Every band is a rectangle on whole pixels, as `outer` is, so a pixel in one
/// is covered exactly as it is in `outer`. The mask is read over the hollow
/// first; where it is not all zero, or there is no hollow, the whole rectangle
/// is filled.
fn fill_around(canvas: &mut Pixmap, outer: Box2, hollow: Option<Box2>, mask: &Mask, paint: &Paint) {
    let (w, h) = (canvas.width() as i32, canvas.height() as i32);
    let outer = Box2 {
        l: outer.l.clamp(0, w),
        t: outer.t.clamp(0, h),
        r: outer.r.clamp(0, w),
        b: outer.b.clamp(0, h),
    };
    let hollow = hollow
        .map(|i| Box2 {
            l: i.l.clamp(outer.l, outer.r),
            t: i.t.clamp(outer.t, outer.b),
            r: i.r.clamp(outer.l, outer.r),
            b: i.b.clamp(outer.t, outer.b),
        })
        .filter(|i| i.l < i.r && i.t < i.b && mask.width() as i32 == w && mask.height() as i32 == h)
        .filter(|i| {
            let data = mask.data();
            (i.t..i.b).all(|y| {
                let row = y as usize * w as usize;
                data.get(row + i.l as usize..row + i.r as usize)
                    .is_some_and(|run| run.iter().fold(0, |seen, &b| seen | b) == 0)
            })
        });
    let bands = match hollow {
        Some(i) => [
            Box2 {
                l: outer.l,
                t: outer.t,
                r: outer.r,
                b: i.t,
            },
            Box2 {
                l: outer.l,
                t: i.b,
                r: outer.r,
                b: outer.b,
            },
            Box2 {
                l: outer.l,
                t: i.t,
                r: i.l,
                b: i.b,
            },
            Box2 {
                l: i.r,
                t: i.t,
                r: outer.r,
                b: i.b,
            },
        ],
        None => [outer, outer, outer, outer],
    };
    for (n, band) in bands.iter().enumerate() {
        if hollow.is_none() && n > 0 {
            break;
        }
        if band.l >= band.r || band.t >= band.b {
            continue;
        }
        let Some(rect) =
            tiny_skia::Rect::from_ltrb(band.l as f32, band.t as f32, band.r as f32, band.b as f32)
        else {
            continue;
        };
        let path = PathBuilder::from_rect(rect);
        canvas.fill_path(
            &path,
            paint,
            FillRule::Winding,
            Transform::identity(),
            Some(mask),
        );
    }
}

/// The frame around a picture the painter could not read.
const PLACEHOLDER_EDGE: Rgba = Rgba {
    r: 153,
    g: 153,
    b: 153,
    a: 1.0,
};

/// What is inside that frame.
const PLACEHOLDER_FILL: Rgba = Rgba {
    r: 224,
    g: 224,
    b: 224,
    a: 1.0,
};

/// The pixels or the shapes of a picture, or `None` for a source this painter
/// cannot read. An icon's artwork is always read: it is in the scene.
///
/// **Nothing is fetched and nothing is opened.** A snapshot that reached the
/// network would answer a different picture on a different day, so the only
/// source that can be read is the one the scene carries whole: a `data:` URI
/// holding a PNG or an SVG. Every other source — an `http` URL, a path, a
/// media type this does not decode — is a placeholder, and [`Painter::picture`]
/// paints it as one.
fn picture(art: &Art, fonts: &mut Fonts) -> Option<Picture> {
    match art {
        Art::Source(source) => image::read(source, fonts),
        Art::Artwork(source) => image::artwork(source, fonts),
    }
}

fn shade<'a>(colour: Rgba) -> tiny_skia::Shader<'a> {
    let a = colour.a.clamp(0.0, 1.0);
    let solid = tiny_skia::Color::from_rgba(
        f32::from(colour.r) / 255.0,
        f32::from(colour.g) / 255.0,
        f32::from(colour.b) / 255.0,
        a,
    )
    .unwrap_or(tiny_skia::Color::TRANSPARENT);
    tiny_skia::Shader::SolidColor(solid)
}

/// Narrows a clip to a box, **rounded corners included**: `overflow: hidden`
/// on a box with a radius clips to the shape the box paints, so a child does
/// not square off a corner its parent rounded. `None` for the clip is the
/// whole canvas.
///
/// This is `tiny_skia`'s `Mask::intersect_path` over a copy of the clip, worked
/// out only where the box is. The box's coverage is zero outside its own
/// rectangle, and anything times zero is zero, so the answer there is the
/// fresh mask's zero; and with no clip the answer is the coverage itself,
/// because a full clip times a coverage is that coverage.
fn clipped(
    clip: Option<&Mask>,
    box_: Box2,
    radii: Radii,
    width: u32,
    height: u32,
) -> Option<Spare> {
    let mut shape = Spare::new(width, height, box_.on_device())?;
    let Some(path) = box_.path(radii) else {
        return Some(shape);
    };
    shape.fill_path(&path, FillRule::Winding, true, to_device());
    if let Some(clip) = clip {
        each_within(&mut shape, clip, box_.on_device(), |coverage, clip| {
            mul255(clip, coverage)
        });
    }
    Some(shape)
}

/// Pours a shadow's colour through a blurred coverage mask of its cast shape.
///
/// The shape is rasterized once into an alpha mask, blurred by [`blur`], met
/// with whatever clip the caller was already under, and then used as the clip
/// of a fill over the whole canvas — so the colour lands at exactly the
/// coverage the blur computed, and nowhere the caller had already excluded.
fn cast_blurred(canvas: &mut Pixmap, cast: Box2, radii: Radii, shadow: Shadow, outside: &Outside) {
    let (width, height) = (canvas.width(), canvas.height());
    let Some(mut mask) = Spare::new(
        width,
        height,
        Box2 {
            l: 0,
            t: 0,
            r: 0,
            b: 0,
        },
    ) else {
        return;
    };
    // **The blurred coverage is computed in a box the size of the cast shape
    // grown by the blur's reach, not over the whole page.** A design system
    // draws one small shadow on a huge canvas, and blurring the whole canvas to
    // find it was most of what a shadowed paint cost. The regional coverage is
    // written into the canvas-sized `mask` at its own offset and left zero
    // everywhere else — which is provably the same mask the full-canvas blur
    // produced, because the blur's support is exactly this region (see
    // [`blurred_region`]) — so the clip and fill below are byte for byte what
    // they were.
    //
    // Outside that region the mask is zero, so the clip is met and the colour
    // poured only inside it: a pixel under no coverage is a pixel the fill
    // leaves as it was, and a canvas-wide pass would visit every one of them
    // to leave it alone.
    let Some(region) = blurred_region(&mut mask, cast, radii, shadow.blur * DEVICE_SCALE) else {
        return;
    };
    mask.dirty = region;
    outside.apply(&mut mask, region, mul255);
    let paint = Paint {
        anti_alias: false,
        shader: shade(shadow.colour),
        ..Paint::default()
    };
    // The box the shadow is cast from is knocked out of the mask, so most of
    // a large card's region is pixels the fill would visit to leave alone.
    fill_around(canvas, region, outside.inside, &mask, &paint);
}

/// Fills `mask` with the blurred coverage of a shape cast at `cast`, blurred by
/// `radius` **device** pixels, doing the work only in the sub-rectangle the
/// coverage can be nonzero in. Answers that sub-rectangle, in device pixels,
/// or `None` where nothing was written.
///
/// The rectangle is the shape's device bounding box grown by the blur's reach
/// ([`reach_of_blur`]) plus a two-pixel guard for the fill's own anti-aliased
/// edge, then clamped to the canvas. Within that box, a cropped blur is bit for
/// bit a full-canvas blur: the box passes read off their ends as zero, and the
/// only nonzero input — the filled shape — is wholly inside the box with a
/// reach of margin around it, which is exactly the run of zeroes the full blur
/// would have read there. Where the box meets the canvas edge the two agree for
/// the same reason the full blur fades there. So the coverage placed into
/// `mask` equals the coverage the old whole-canvas blur left, and no pixel of
/// the shadow moves.
///
/// The blurred region is cached for the life of the paint, keyed by the shape's
/// size, its corner radii and the blur radius — a placement inside the region
/// that is always the same integer offset, so two identical shadows (the same
/// button, drawn a dozen times) blur once.
fn blurred_region(mask: &mut Mask, cast: Box2, radii: Radii, radius: f32) -> Option<Box2> {
    let (cw, ch) = (mask.width() as i32, mask.height() as i32);
    // The shape's device bounding box, and the reach of the blur around it.
    let scale = DEVICE_SCALE as i32;
    let reach = reach_of_blur(radius).ceil() as i32 + 2;
    let x0 = (cast.l * scale - reach).clamp(0, cw);
    let y0 = (cast.t * scale - reach).clamp(0, ch);
    let x1 = (cast.r * scale + reach).clamp(0, cw);
    let y1 = (cast.b * scale + reach).clamp(0, ch);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let (rw, rh) = ((x1 - x0) as u32, (y1 - y0) as u32);

    // The shape is placed at a fixed integer offset inside the region, so its
    // sub-pixel alignment — and therefore the blurred bytes — depend only on
    // the region's size, the radii and the blur radius. That is the cache key.
    let key = ShadowKey {
        w: rw,
        h: rh,
        left: cast.l * scale - x0,
        top: cast.t * scale - y0,
        rw: cast.r - cast.l,
        rh: cast.b - cast.t,
        radii: radii.map(|c| c.map(f32::to_bits)),
        radius: radius.to_bits(),
    };
    let region = SHADOW_CACHE.with(|cache| {
        if let Some(found) = cache.borrow().0.get(&key) {
            return Some(found.clone());
        }
        let mut region = Mask::new(rw, rh)?;
        let path = cast.path(radii)?;
        // Scale to device pixels and slide the region's origin to the mask's.
        let into = Transform::from_scale(DEVICE_SCALE, DEVICE_SCALE)
            .post_translate(-x0 as f32, -y0 as f32);
        region.fill_path(&path, FillRule::Winding, true, into);
        blur(&mut region, radius);
        let bytes: std::rc::Rc<[u8]> = std::rc::Rc::from(region.data());
        let mut cache = cache.borrow_mut();
        let (map, held) = &mut *cache;
        if *held + bytes.len() > SHADOW_CACHE_BYTES {
            map.clear();
            *held = 0;
        }
        *held += bytes.len();
        map.insert(key, bytes.clone());
        Some(bytes)
    });
    let region = region?;

    // Scatter the region's rows into the canvas-sized mask at its offset.
    let data = mask.data_mut();
    for row in 0..rh as usize {
        let from = row.saturating_mul(rw as usize);
        let to = (y0 as usize + row).saturating_mul(cw as usize) + x0 as usize;
        if let (Some(src), Some(dst)) = (
            region.get(from..from + rw as usize),
            data.get_mut(to..to + rw as usize),
        ) {
            dst.copy_from_slice(src);
        }
    }
    Some(Box2 {
        l: x0,
        t: y0,
        r: x1,
        b: y1,
    })
}

/// The clip an outer shadow paints under: what the caller was already clipped
/// to, minus the element's own border box.
///
/// CSS clips an outer `box-shadow` to the region outside the border box, so a
/// shadow is never under the box that cast it.
///
/// **Held as its two parts and met only where a shadow can land.** The clip
/// is the whole canvas, but a shadow covers only its own cast shape, grown by
/// its blur — so the knocked-out clip is worked out in that rectangle alone
/// ([`Outside::apply`]) rather than as a copy of the canvas-sized clip with
/// the box cut out of all of it. A fill or a blurred mask reads nothing
/// outside its own rectangle, so the pixels it lands are the same.
struct Outside<'a> {
    clip: Option<&'a Mask>,
    /// The border box's own coverage, `None` where the box has no shape.
    hole: Option<Spare>,
    /// A rectangle (device pixels) well inside the border box, which a shadow
    /// lands nowhere in: [`Box2::inside`].
    inside: Option<Box2>,
}

impl Outside<'_> {
    /// Sets each byte of `mask` inside `region` (device pixels) to `combine` of
    /// it and the knocked-out clip there: the clip (full where there is none)
    /// times the complement of the box's coverage.
    #[expect(
        clippy::indexing_slicing,
        reason = "every mask was checked to be `w` by `h`, and the region is clamped inside that"
    )]
    fn apply(&self, mask: &mut Mask, region: Box2, combine: impl Fn(u8, u8) -> u8) {
        let (w, h) = (mask.width(), mask.height());
        let fits = |other: &Mask| other.width() == w && other.height() == h;
        if !self.clip.is_none_or(fits) || !self.hole.as_deref().is_none_or(fits) {
            return;
        }
        let (w, h) = (w as i32, h as i32);
        let (l, r) = (region.l.clamp(0, w) as usize, region.r.clamp(0, w) as usize);
        let (t, b) = (region.t.clamp(0, h) as usize, region.b.clamp(0, h) as usize);
        let w = w as usize;
        let (clip, hole) = (
            self.clip.map(Mask::data),
            self.hole.as_deref().map(Mask::data),
        );
        let ours = mask.data_mut();
        for y in t..b {
            for i in y * w + l..y * w + r.max(l) {
                let clip = clip.map_or(255, |c| c[i]);
                let under = mul255(clip, 255 - hole.map_or(0, |c| c[i]));
                ours[i] = combine(ours[i], under);
            }
        }
    }

    /// The knocked-out clip as a canvas-sized mask that is right inside
    /// `region` and empty outside it, for a fill that lands nowhere else.
    fn within(&self, canvas: &Pixmap, region: Box2) -> Option<Spare> {
        let mut mask = Spare::new(canvas.width(), canvas.height(), region)?;
        self.apply(&mut mask, region, |_, under| under);
        Some(mask)
    }
}

/// The coverage of a box's own shape, the hole [`Outside`] knocks out of a
/// clip. Only the box's own rows are ever written.
fn hole_of(box_: Box2, radii: Radii, width: u32, height: u32) -> Option<Spare> {
    let path = box_.path(radii)?;
    let mut hole = Spare::new(width, height, box_.on_device())?;
    hole.fill_path(&path, FillRule::Winding, true, to_device());
    Some(hole)
}

/// Multiplies `mask` by the complement of `hole` over the rows and columns of
/// `region` (device pixels) alone: [`narrow_within`] by an inverted `hole`,
/// for a `hole` that is empty outside the region, where the inverse is full
/// and leaves `mask` as it was.
fn cut_within(mask: &mut Mask, hole: &Mask, region: Box2) {
    each_within(mask, hole, region, |a, h| mul255(a, 255 - h));
}

/// Multiplies `mask` by `other`, which is mask intersection on coverage, over
/// the rows and columns of `region` (device pixels) alone. Where `mask` is
/// zero outside the region, or `other` is full there, that is the whole
/// intersection.
fn narrow_within(mask: &mut Mask, other: &Mask, region: Box2) {
    each_within(mask, other, region, mul255);
}

/// Sets each byte of `mask` inside `region` to `combine` of it and the same
/// byte of `other`. Nothing at all where the two masks are not the same size.
fn each_within(mask: &mut Mask, other: &Mask, region: Box2, combine: impl Fn(u8, u8) -> u8) {
    let (w, h) = (mask.width() as i32, mask.height() as i32);
    if w != other.width() as i32 || h != other.height() as i32 {
        return;
    }
    let (l, r) = (region.l.clamp(0, w) as usize, region.r.clamp(0, w) as usize);
    let (t, b) = (region.t.clamp(0, h) as usize, region.b.clamp(0, h) as usize);
    if l >= r {
        return;
    }
    let w = w as usize;
    let theirs = other.data();
    let ours = mask.data_mut();
    for y in t..b {
        let span = y * w + l..y * w + r;
        let (Some(ours), Some(theirs)) = (ours.get_mut(span.clone()), theirs.get(span)) else {
            continue;
        };
        for (mine, &their) in ours.iter_mut().zip(theirs) {
            *mine = combine(*mine, their);
        }
    }
}

/// Blurs a coverage mask in place, by CSS's reading of a blur radius.
///
/// Three box blurs, which is the approximation the SVG filter specification
/// writes down for a Gaussian and the one every browser uses for a shadow. A
/// CSS blur radius of `n` is a Gaussian of standard deviation `n / 2`, and the
/// box width that stands in for it is
/// `floor(sigma * 3 * sqrt(2 * PI) / 4 + 0.5)`.
///
/// **Integers all the way**, on purpose: the passes are running sums over
/// `u8`s with one rounded divide, so the answer is the same answer on every
/// target. Only the box width is computed in floating point, and it is one
/// `squareRoot` of a constant times a length both platforms already agree on.
fn blur(mask: &mut Mask, radius: f32) {
    let Some(passes) = blur_passes(radius) else {
        return;
    };
    let (w, h) = (mask.width() as usize, mask.height() as usize);
    box_blur(mask.data_mut(), w, h, passes);
}

/// The three box passes across and then the three down, over one `w` by `h`
/// plane of bytes. Each pass reads one buffer and writes the other, and six is
/// an even number, so the answer finishes back in `data` with no copy between.
fn box_blur(data: &mut [u8], w: usize, h: usize, passes: [(usize, usize); 3]) {
    let mut scratch = vec![0u8; data.len()];
    let (mut from, mut to) = (data, scratch.as_mut_slice());
    for (size, lead) in passes {
        rows(from, to, w, h, size, lead);
        std::mem::swap(&mut from, &mut to);
    }
    for (size, lead) in passes {
        columns(from, to, w, h, size, lead);
        std::mem::swap(&mut from, &mut to);
    }
}

/// The three box passes a CSS blur radius stands for — one source of truth for
/// a coverage mask ([`blur`]) and for a backdrop ([`backdrop_blur`]).
///
/// A radius of `n` is a Gaussian of standard deviation `n / 2`, and the box
/// width that stands in for it is `floor(sigma * 3 * sqrt(2 * PI) / 4 + 0.5)`.
/// `None` is a radius too small to blur anything. An odd box has a centre; an
/// even one does not, so the three passes lean left, then right, then take one
/// more sample to land back where they started. SVG filters §15.17 states
/// exactly this.
fn blur_passes(radius: f32) -> Option<[(usize, usize); 3]> {
    let sigma = radius / 2.0;
    if sigma <= 0.0 || !sigma.is_finite() {
        return None;
    }
    // 3 * sqrt(2 * PI) / 4, the SVG filter primitive's own constant.
    let d = u32::try_from((sigma * 1.881_976_2 + 0.5).floor() as i64).ok()?;
    if d == 0 {
        return None;
    }
    let passes = if d % 2 == 1 {
        [(d, d / 2), (d, d / 2), (d, d / 2)]
    } else {
        [(d, d / 2), (d, d / 2 - 1), (d + 1, d / 2)]
    };
    Some(passes.map(|(size, lead)| (size as usize, lead as usize)))
}

/// Blurs the page already painted behind a box, clipped to the box's own
/// rounded shape, before the box paints over it. This is
/// `backdrop-filter: blur()`.
///
/// The blur is [`blur`]'s three box passes, run here over each of the canvas's
/// four premultiplied channels rather than over a coverage mask. Premultiplied
/// is the space compositing is linear in, so a box average of premultiplied
/// bytes is the coverage-weighted average colour, and the average of a channel
/// that never exceeds alpha never exceeds the average alpha — the premultiplied
/// invariant survives. The blurred pixels replace the page's within a coverage
/// mask of the box's shape, met with the caller's clip, so the box's background
/// and content then land on a softened page.
///
/// **The approximation, recorded in `design/native/DECISIONS.md`:** the passes
/// read off the canvas as transparent, so a blur whose radius reaches the
/// canvas edge fades there, where CSS clamps the edge sample. A scrim inset
/// from the page's edge never meets it; a full-bleed one fades by a few pixels
/// at the very rim.
fn backdrop_blur(
    canvas: &mut Pixmap,
    backdrop: Option<&Pixmap>,
    box_: Box2,
    radii: Radii,
    radius: f32,
    clip: Option<&Mask>,
) {
    // The canvas is at device resolution, so the blur radius is too.
    let device = radius * DEVICE_SCALE;
    let Some(passes) = blur_passes(device) else {
        return;
    };
    let (w, h) = (canvas.width() as usize, canvas.height() as usize);
    if w == 0 || h == 0 {
        return;
    }
    // The mask the blur lands through: the box's rounded shape, met with the
    // clip already in force, so the blur reaches nowhere the caller excluded.
    let (Some(mut mask), Some(path)) = (
        Spare::new(canvas.width(), canvas.height(), box_.on_device()),
        box_.path(radii),
    ) else {
        return;
    };
    mask.fill_path(&path, FillRule::Winding, true, to_device());
    if let Some(outer) = clip {
        narrow_within(&mut mask, outer, box_.on_device());
    }

    // **Blur only the box's own region, not the whole page.** The blur lands
    // only where the mask covers — inside the box — and a pixel inside the box
    // reads no page pixel further than the blur's reach away, so a box the size
    // of the box's device bounding box grown by [`reach_of_blur`] holds every
    // page pixel the composited result depends on. Within it a cropped blur is
    // bit for bit a full-canvas one (the passes read off their ends as
    // transparent, exactly as the whole-canvas version does at the page edge),
    // so the softened page under a scrim is unchanged — it is just no longer
    // found by blurring a page the scrim covers a corner of.
    let scale = DEVICE_SCALE as i32;
    let reach = reach_of_blur(device).ceil() as i32 + 2;
    let (cw, cht) = (w as i32, h as i32);
    let x0 = (box_.l * scale - reach).clamp(0, cw);
    let y0 = (box_.t * scale - reach).clamp(0, cht);
    let x1 = (box_.r * scale + reach).clamp(0, cw);
    let y1 = (box_.b * scale + reach).clamp(0, cht);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (rw, rh) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let rn = rw.saturating_mul(rh);

    // Each of the four premultiplied channels, over the region, blurred.
    let mut planes: [Vec<u8>; 4] = [vec![0; rn], vec![0; rn], vec![0; rn], vec![0; rn]];
    // The page behind the box is `backdrop` when the box is being painted onto
    // a layer of its own: the layer starts empty, and the page is under it.
    let src = backdrop.unwrap_or(&*canvas).data();
    for ry in 0..rh {
        let canvas_row = (y0 as usize + ry).saturating_mul(w) + x0 as usize;
        let region_row = ry.saturating_mul(rw);
        for rx in 0..rw {
            let pixel = canvas_row.saturating_add(rx).saturating_mul(4);
            for (c, plane) in planes.iter_mut().enumerate() {
                if let Some(byte) = plane.get_mut(region_row + rx) {
                    *byte = src.get(pixel + c).copied().unwrap_or(0);
                }
            }
        }
    }
    for plane in &mut planes {
        box_blur(plane, rw, rh, passes);
    }

    // Lerp the blurred region back where the mask covers. Coverage is nonzero
    // only inside the box, which the region contains, so nothing the whole-page
    // version touched is missed.
    let coverage = mask.data();
    let dst = canvas.data_mut();
    for ry in 0..rh {
        let canvas_row = (y0 as usize + ry).saturating_mul(w) + x0 as usize;
        let region_row = ry.saturating_mul(rw);
        for rx in 0..rw {
            let i = canvas_row + rx;
            let cov = coverage.get(i).copied().unwrap_or(0);
            if cov == 0 {
                continue;
            }
            for (c, plane) in planes.iter().enumerate() {
                if let Some(byte) = dst.get_mut(i * 4 + c) {
                    *byte = mul255(*byte, 255 - cov).saturating_add(mul255(
                        plane.get(region_row + rx).copied().unwrap_or(0),
                        cov,
                    ));
                }
            }
        }
    }
}

/// A box pass's rounded mean, `(sum + size / 2) / size`, as a multiply and a
/// shift rather than a divide, which is most of what a pass costs per byte.
///
/// The multiplier is `ceil(2^40 / size)`, and the product is exactly the
/// quotient for every sum a pass can hold. A sum is at most `255 * size` and
/// the half added to it is under `size`, so the dividend `x` is under
/// `256 * size`; the multiplier overshoots `2^40 / size` by `e < 1`, which
/// adds `x * e / 2^40` to the true `x / size`, and that stays under the `1 /
/// size` that could carry a quotient over while `256 * size * size <= 2^40`
/// — every box under 65536 wide, whose product also fits in 64 bits. A wider
/// box, which no blur short of tens of thousands of pixels asks for, divides.
#[derive(Clone, Copy)]
struct Average {
    half: u32,
    multiplier: u64,
}

impl Average {
    /// `None` for a box too wide to multiply for.
    fn of(size: u32) -> Option<Self> {
        (1..65536).contains(&size).then(|| Self {
            half: size / 2,
            multiplier: (1_u64 << 40).div_ceil(u64::from(size)),
        })
    }

    fn of_sum(self, sum: u32) -> u8 {
        ((u64::from(sum + self.half) * self.multiplier) >> 40) as u8
    }
}

/// The rounded mean of a box `size` wide, for every sum it can hold: the
/// multiply [`Average`] does, or the divide it stands for.
fn mean_of(size: usize) -> Result<Average, (u32, u32)> {
    let size = u32::try_from(size).unwrap_or(u32::MAX);
    Average::of(size).ok_or((size / 2, size))
}

/// One horizontal box pass, `from` into `to`. The window for the pixel at
/// `at` is `[at - lead, at - lead + size)`, and off the ends the mask reads as
/// zero.
///
/// Each row is laid into a buffer with those zeroes written out on both
/// sides, so the running sum adds and drops a byte a step with no test of
/// where the window is.
fn rows(from: &[u8], to: &mut [u8], w: usize, h: usize, size: usize, lead: usize) {
    if w == 0 {
        return;
    }
    if size == 0 {
        to.copy_from_slice(from);
        return;
    }
    match mean_of(size) {
        Ok(average) => box_rows(from, to, w, h, size, lead, |sum| average.of_sum(sum)),
        Err((half, n)) => box_rows(from, to, w, h, size, lead, |sum| {
            u8::try_from((sum + half) / n).unwrap_or(255)
        }),
    }
}

/// [`rows`], with the mean handed in.
#[expect(
    clippy::indexing_slicing,
    reason = "`from` and `to` hold `w * h` bytes and `padded` four rows of `span`, which every \
              index here stays inside; this is the blur's inner loop"
)]
fn box_rows(
    from: &[u8],
    to: &mut [u8],
    w: usize,
    h: usize,
    size: usize,
    lead: usize,
    mean: impl Fn(u32) -> u8,
) {
    // Four rows at a time: one row's running sum is a chain of dependent
    // additions, and four independent chains keep the processor busy where
    // one leaves it waiting on the last. The rows a four does not divide go
    // one at a time, the same arithmetic.
    let span = lead + w + size;
    let mut padded = vec![0_u8; span * 4];
    let whole = h / 4 * 4;
    let (from, to) = (&from[..w * h], &mut to[..w * h]);
    let (from4, from1) = from.split_at(w * whole);
    let (to4, to1) = to.split_at_mut(w * whole);
    for (lines, outs) in from4.chunks_exact(w * 4).zip(to4.chunks_exact_mut(w * 4)) {
        for (k, line) in lines.chunks_exact(w).enumerate() {
            padded[k * span + lead..k * span + lead + w].copy_from_slice(line);
        }
        let pad: [&[u8]; 4] = std::array::from_fn(|k| &padded[k * span..(k + 1) * span]);
        let mut sums: [u32; 4] =
            std::array::from_fn(|k| pad[k][..size].iter().map(|&b| u32::from(b)).sum());
        let (o0, rest) = outs.split_at_mut(w);
        let (o1, rest) = rest.split_at_mut(w);
        let (o2, o3) = rest.split_at_mut(w);
        for x in 0..w {
            o0[x] = mean(sums[0]);
            o1[x] = mean(sums[1]);
            o2[x] = mean(sums[2]);
            o3[x] = mean(sums[3]);
            for (sum, pad) in sums.iter_mut().zip(&pad) {
                *sum = *sum - u32::from(pad[x]) + u32::from(pad[x + size]);
            }
        }
    }
    let padded = &mut padded[..span];
    for (line, out) in from1.chunks_exact(w).zip(to1.chunks_exact_mut(w)) {
        padded[lead..lead + w].copy_from_slice(line);
        let mut sum: u32 = padded[..size].iter().map(|&b| u32::from(b)).sum();
        for ((slot, &leaving), &arriving) in out.iter_mut().zip(&*padded).zip(&padded[size..]) {
            *slot = mean(sum);
            sum = sum - u32::from(leaving) + u32::from(arriving);
        }
    }
}

/// [`rows`], the other way.
///
/// Walked a row at a time with one running sum per column, rather than a
/// column at a time: each step then reads and writes whole rows, which sit
/// next to each other in memory, instead of one byte from each row in turn.
/// The sums are the same sums in the same order, so the bytes are too.
fn columns(from: &[u8], to: &mut [u8], w: usize, h: usize, size: usize, lead: usize) {
    if h == 0 || w == 0 {
        return;
    }
    if size == 0 {
        to.copy_from_slice(from);
        return;
    }
    match mean_of(size) {
        Ok(average) => box_columns(from, to, w, h, size, lead, |sum| average.of_sum(sum)),
        Err((half, n)) => box_columns(from, to, w, h, size, lead, |sum| {
            u8::try_from((sum + half) / n).unwrap_or(255)
        }),
    }
}

/// [`columns`], with the mean handed in.
#[expect(
    clippy::indexing_slicing,
    reason = "`row` reads only rows `0..h` of a `w * h` mask"
)]
fn box_columns(
    from: &[u8],
    to: &mut [u8],
    w: usize,
    h: usize,
    size: usize,
    lead: usize,
    mean: impl Fn(u32) -> u8,
) {
    let (size, lead, end) = (size as isize, lead as isize, h as isize);
    let row = |at: isize| {
        (0..end)
            .contains(&at)
            .then(|| &from[at as usize * w..][..w])
    };
    let mut sums = vec![0_u32; w];
    for j in 0..size {
        if let Some(line) = row(j - lead) {
            for (sum, &b) in sums.iter_mut().zip(line) {
                *sum += u32::from(b);
            }
        }
    }
    for (at, out) in to.chunks_exact_mut(w).take(h).enumerate() {
        let at = at as isize;
        for (slot, &sum) in out.iter_mut().zip(&sums) {
            *slot = mean(sum);
        }
        if let Some(line) = row(at - lead) {
            for (sum, &b) in sums.iter_mut().zip(line) {
                *sum -= u32::from(b);
            }
        }
        if let Some(line) = row(at - lead + size) {
            for (sum, &b) in sums.iter_mut().zip(line) {
                *sum += u32::from(b);
            }
        }
    }
}

/// `(x * y + 127) / 255`, without a divide and without a rounding surprise.
fn mul255(x: u8, y: u8) -> u8 {
    let p = u32::from(x) * u32::from(y) + 128;
    u8::try_from((p + (p >> 8)) >> 8).unwrap_or(255)
}

fn premultiply(colour: Rgba, fade: f32) -> [u8; 4] {
    let a = ((colour.a * fade).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    [colour.r, colour.g, colour.b, a]
}

/// Source-over, on premultiplied bytes.
fn over(src: [u8; 4], dst: PremultipliedColorU8) -> PremultipliedColorU8 {
    let inv = 255_u8.saturating_sub(src[3]);
    let r = src[0].saturating_add(mul255(dst.red(), inv));
    let g = src[1].saturating_add(mul255(dst.green(), inv));
    let b = src[2].saturating_add(mul255(dst.blue(), inv));
    let a = src[3].saturating_add(mul255(dst.alpha(), inv));
    PremultipliedColorU8::from_rgba(r.min(a), g.min(a), b.min(a), a)
        .unwrap_or(PremultipliedColorU8::TRANSPARENT)
}

/// The canvas as straight (un-premultiplied) RGBA rows, which is what a PNG
/// holds: the bytes copied, and only a translucent pixel demultiplied, as
/// [`straight_row`] does a row.
fn straight(pixmap: &Pixmap) -> Vec<u8> {
    let mut out = pixmap.data().to_vec();
    demultiply(&mut out);
    out
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Bytes to a pixel, which is fixed: this file writes 8-bit RGBA and nothing
/// else. The row filters are defined in terms of it.
const BPP: usize = 4;

/// Writes an 8-bit RGBA PNG: one `IHDR`, one `IDAT`, one `IEND`.
///
/// **The encoder is written here rather than taken from a crate, and that is
/// the whole point of it.** A golden is compared byte for byte, so the same
/// pixels have to produce the same file on every machine and in every version —
/// and a general deflate encoder gives itself freedom (match choice, block
/// splitting, tree building) that two releases of it spend differently. This
/// one has none:
///
/// * **Fixed Huffman**, block type 01, the static trees of RFC 1951 §3.2.6.
///   Nothing is built from the data, so there is no tie to break.
/// * **A fixed-distance match finder**, three distances tried greedily. No
///   randomness, no time budget, no hash-map walk, no chain.
/// * **No floating point anywhere**, so nothing turns on a rounding mode.
///
/// The single `Up` row filter in front of it is where most of the saving on
/// flat colour comes from — a repeated row filters to zeroes — and the header's
/// "why the encoder looks the way it does" is the whole argument.
fn encode(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&SIGNATURE);

    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    // 8 bits a channel, colour type 6 (RGBA), deflate, adaptive filtering, no
    // interlace.
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);

    let raw = filter_rows(width, height, rgba);
    // The filtered stream's row stride: one filter byte plus the row, so the
    // match finder can reach the same column one row above.
    let stride = 1_usize.saturating_add((width as usize).saturating_mul(BPP));
    chunk(&mut out, b"IDAT", &deflate(&raw, stride));

    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).unwrap_or(0).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32([kind.as_slice(), data]).to_be_bytes());
}

// ---------------------------------------------------------------------------
// The row filters
// ---------------------------------------------------------------------------

/// PNG's Paeth predictor, §6.6, transcribed. `a` winning a three-way tie is
/// part of the definition rather than a choice made here.
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i32::from(a) + i32::from(b) - i32::from(c);
    let pa = (p - i32::from(a)).abs();
    let pb = (p - i32::from(b)).abs();
    let pc = (p - i32::from(c)).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// One row through one filter. `previous` is the row above in its unfiltered
/// form, and is all zeroes for the first row.
///
/// [`filter_rows`] writes only filter `Up` now, so this is the round-trip
/// partner of `image::unfilter` in a test rather than a step on the paint path:
/// it proves every filter number this file can *read back* is the inverse of
/// the one it once wrote, so a golden recorded under the old adaptive encoder
/// still decodes.
#[cfg(test)]
fn apply_filter(kind: u8, line: &[u8], previous: &[u8], out: &mut [u8]) {
    for i in 0..line.len() {
        let left = |row: &[u8]| {
            i.checked_sub(BPP)
                .and_then(|j| row.get(j))
                .copied()
                .unwrap_or(0)
        };
        let x = line.get(i).copied().unwrap_or(0);
        let a = left(line);
        let b = previous.get(i).copied().unwrap_or(0);
        let c = left(previous);
        let value = match kind {
            1 => x.wrapping_sub(a),
            2 => x.wrapping_sub(b),
            3 => x.wrapping_sub(((u16::from(a) + u16::from(b)) / 2) as u8),
            4 => x.wrapping_sub(paeth(a, b, c)),
            _ => x,
        };
        if let Some(slot) = out.get_mut(i) {
            *slot = value;
        }
    }
}

/// The image as filtered rows: a filter byte, then the row, for each row.
///
/// **One filter for every row — `Up`, filter 2 — rather than the cheapest of
/// five.** The header argues why: trialling five filters and summing each is
/// five passes over the image and was most of `filter_rows`' time, and `Up` is
/// the one that suits a flat UI painted on a white page. A row identical to the
/// one above it (a solid band, an unchanged strip between two rows of text)
/// filters to all zeroes, which the deflate stage packs to almost nothing; the
/// first appearance of a colour filters to a run of one repeating pixel, which
/// the fixed distance-4 match then catches. There is no heuristic to compute
/// and no tie to break, so the bytes are the bytes on every host.
fn filter_rows(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let stride = (width as usize).saturating_mul(BPP);
    let rows = height as usize;
    // Rows past the end of `rgba` read as zeroes, so a short buffer is
    // padded once here and the loop below never asks.
    let wanted = stride.saturating_mul(rows);
    let padded: Cow<[u8]> = if rgba.len() >= wanted {
        Cow::Borrowed(rgba)
    } else {
        let mut whole = rgba.to_vec();
        whole.resize(wanted, 0);
        Cow::Owned(whole)
    };
    let mut out = Vec::with_capacity(wanted.saturating_add(rows));
    if stride == 0 {
        out.resize(rows, 2);
        return out;
    }
    let mut previous: &[u8] = &[];
    for line in padded.chunks_exact(stride).take(rows) {
        // Filter 2, `Up`: each byte less the byte above it, the row above
        // reading as zeroes for the first row.
        out.push(2);
        if previous.is_empty() {
            out.extend_from_slice(line);
        } else {
            out.extend(line.iter().zip(previous).map(|(&x, &b)| x.wrapping_sub(b)));
        }
        previous = line;
    }
    out
}

// ---------------------------------------------------------------------------
// Deflate
// ---------------------------------------------------------------------------

/// How far back a match may reach — deflate's maximum, and a constant, so the
/// same input always searches the same bytes.
const WINDOW: usize = 32768;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;

/// `(first length, extra bits)` for symbols 257..=285, RFC 1951 §3.2.5.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

/// `(first distance, extra bits)` for distance codes 0..=29, same section.
const DISTANCES: [(u16, u8); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

/// Deflate packs its own fields low bit first and its Huffman codes high bit
/// first. The codes this file writes are the fixed trees', so each is stored
/// already reversed ([`FIXED`], [`DISTANCE_CODES`]) and everything goes out
/// through [`BitWriter::bits`], low bit first.
///
/// Bits gather in a 64-bit word and leave four bytes at a time, so a symbol
/// costs a shift and an or rather than a step per bit. The bytes are the ones
/// a writer that pushed a bit at a time would write.
struct BitWriter {
    out: Vec<u8>,
    held: u64,
    count: u32,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            held: 0,
            count: 0,
        }
    }

    /// A field of `width` bits, at most 32, whose bits above `width` are zero:
    /// the low bit goes out first.
    fn bits(&mut self, value: u32, width: u32) {
        self.held |= u64::from(value) << self.count;
        self.count += width;
        if self.count >= 32 {
            self.out
                .extend_from_slice(&(self.held as u32).to_le_bytes());
            self.held >>= 32;
            self.count -= 32;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let left = self.count.div_ceil(8) as usize;
        let bytes = self.held.to_le_bytes();
        self.out
            .extend_from_slice(bytes.get(..left).unwrap_or(&bytes));
        self.out
    }
}

/// `value`'s low `width` bits in the opposite order: a Huffman code as the
/// low-bit-first field that writes it.
const fn reversed(value: u32, width: u32) -> u32 {
    let mut out = 0;
    let mut i = 0;
    while i < width {
        out = (out << 1) | ((value >> i) & 1);
        i += 1;
    }
    out
}

/// The fixed literal/length tree, RFC 1951 §3.2.6, as `(code, width)`.
const fn fixed_code(symbol: u16) -> (u32, u32) {
    let s = symbol as u32;
    match symbol {
        0..=143 => (0x30 + s, 8),
        144..=255 => (0x190 + s - 144, 9),
        256..=279 => (s - 256, 7),
        _ => (0xc0 + s - 280, 8),
    }
}

/// Every literal/length symbol's fixed code, reversed for [`BitWriter::bits`],
/// with its width.
#[expect(
    clippy::indexing_slicing,
    reason = "`n` counts to 288, the table's length"
)]
const FIXED: [(u16, u8); 288] = {
    let mut table = [(0_u16, 0_u8); 288];
    let mut n = 0;
    while n < 288 {
        let (code, width) = fixed_code(n as u16);
        table[n] = (reversed(code, width) as u16, width as u8);
        n += 1;
    }
    table
};

/// Each distance code's five-bit fixed code, reversed for
/// [`BitWriter::bits`].
#[expect(
    clippy::indexing_slicing,
    reason = "`n` counts to 30, the table's length"
)]
const DISTANCE_CODES: [u8; 30] = {
    let mut table = [0_u8; 30];
    let mut n = 0;
    while n < 30 {
        table[n] = reversed(n as u32, 5) as u8;
        n += 1;
    }
    table
};

/// Each match length, 3 to 258, as everything one costs to write: the
/// length's reversed code with its extra bits above it, and the width of the
/// two together. Lengths under [`MIN_MATCH`] are never written.
#[expect(
    clippy::indexing_slicing,
    reason = "`length` counts to 258 and `index` stays below 29, the tables' lengths"
)]
const LENGTH_FIELDS: [(u32, u8); MAX_MATCH + 1] = {
    let mut table = [(0_u32, 0_u8); MAX_MATCH + 1];
    let mut length = MIN_MATCH;
    let mut index = 0;
    while length <= MAX_MATCH {
        while index + 1 < LENGTHS.len() && LENGTHS[index + 1].0 as usize <= length {
            index += 1;
        }
        let (base, extra) = LENGTHS[index];
        let (code, width) = FIXED[257 + index];
        let field = code as u32 | (((length - base as usize) as u32) << width);
        table[length] = (field, width + extra);
        length += 1;
    }
    table
};

/// How many leading bytes the slices share, a word at a time.
fn common_prefix(x: &[u8], y: &[u8]) -> usize {
    let (words_x, _) = x.as_chunks::<8>();
    let (words_y, _) = y.as_chunks::<8>();
    let mut n = 0;
    for (a, b) in words_x.iter().zip(words_y) {
        let differ = u64::from_le_bytes(*a) ^ u64::from_le_bytes(*b);
        if differ != 0 {
            return n + (differ.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    let tail_x = x.get(n..).unwrap_or(&[]);
    let tail_y = y.get(n..).unwrap_or(&[]);
    n + tail_x
        .iter()
        .zip(tail_y)
        .take_while(|(a, b)| a == b)
        .count()
}

/// The longest match at `at` among a **fixed, tiny set of distances**, or
/// `(0, 0)` for none.
///
/// The header argues the shape: a general match finder — a hash of every
/// three-byte prefix and a chain walked a hundred deep — was most of the
/// encoder's time and bought little on a filtered UI raster, whose repetition
/// is almost all of one of three kinds. So this tries exactly those three,
/// after the `Up` filter has done its half of the work:
///
/// * **1** — a run of one byte. A solid band filters to a run of zeroes, and a
///   row identical to the one above it filters to zeroes too, so distance 1 is
///   the run-length coder for both.
/// * **[`BPP`] (4)** — the pixel before this one. The first row of a solid
///   colour filters to a run of one repeating pixel, which distance 4 catches.
/// * **`stride`** — the same column one row up, for the gradients the `Up`
///   filter leaves a constant delta in. `0` means the caller has no row stride
///   to offer (a bare byte stream), and it is skipped.
///
/// Greedy, and the shortest distance wins a tie because a nearer copy is a
/// cheaper distance code. No table, no chain, no allocation, so it is a handful
/// of comparisons a position — and, like the old finder, a function of the
/// bytes alone.
fn longest_match(data: &[u8], at: usize, stride: usize) -> (usize, usize) {
    let limit = MAX_MATCH.min(data.len().saturating_sub(at));
    if limit < MIN_MATCH {
        return (0, 0);
    }
    let here = data.get(at..at + limit).unwrap_or(&[]);
    let mut best = 0_usize;
    let mut distance = 0_usize;
    for candidate in [1_usize, BPP, stride] {
        if candidate == 0 || candidate > at || candidate > WINDOW {
            continue;
        }
        let from = at - candidate;
        let there = data.get(from..from + limit).unwrap_or(&[]);
        let length = common_prefix(there, here);
        if length > best {
            best = length;
            distance = candidate;
            // Nothing can beat the whole of what is left, and a tie goes to
            // the nearer distance, which is this one.
            if best == limit {
                break;
            }
        }
    }
    if best >= MIN_MATCH {
        (best, distance)
    } else {
        (0, 0)
    }
}

/// The index in `table` of the last entry whose base is at or below `value`.
fn code_for(table: &[(u16, u8)], value: usize) -> usize {
    let mut found = 0;
    for (index, (base, _)) in table.iter().enumerate() {
        if usize::from(*base) <= value {
            found = index;
        }
    }
    found
}

/// A distance as everything it costs to write: its reversed code with the
/// extra bits above it, and the width of the two.
fn distance_field(distance: usize) -> (u32, u32) {
    let which = code_for(&DISTANCES, distance);
    let (first, extra) = DISTANCES.get(which).copied().unwrap_or((1, 0));
    let code = u32::from(DISTANCE_CODES.get(which).copied().unwrap_or(0));
    let offset = distance.saturating_sub(usize::from(first)) as u32;
    (code | (offset << 5), 5 + u32::from(extra))
}

/// One zlib stream: the two-byte header, one fixed-Huffman block, the Adler-32.
///
/// `stride` is the one data-shaped distance [`longest_match`] is allowed to try
/// — the filtered row length, so a copy can reach the same column one row up.
/// `0` when the caller has no rows (a bare byte stream in a test).
///
/// [`longest_match`] tries three distances only, so each one's field is worked
/// out once here rather than once a match.
fn deflate(raw: &[u8], stride: usize) -> Vec<u8> {
    let mut bits = BitWriter::new(raw.len() / 2);
    // The last block, and block type 01.
    bits.bits(0b011, 3);

    let fields = [1, BPP, stride].map(|d| (d, distance_field(d)));
    let mut at = 0_usize;
    while at < raw.len() {
        let (length, distance) = longest_match(raw, at, stride);
        if length >= MIN_MATCH {
            let (field, width) = LENGTH_FIELDS.get(length).copied().unwrap_or((0, 0));
            bits.bits(field, u32::from(width));
            let (field, width) = fields
                .iter()
                .find(|(d, _)| *d == distance)
                .map_or_else(|| distance_field(distance), |(_, f)| *f);
            bits.bits(field, width);
            at += length;
        } else {
            let byte = raw.get(at).copied().unwrap_or(0);
            let (code, width) = FIXED.get(usize::from(byte)).copied().unwrap_or((0, 0));
            bits.bits(u32::from(code), u32::from(width));
            at += 1;
        }
    }
    let (code, width) = FIXED.get(256).copied().unwrap_or((0, 0));
    bits.bits(u32::from(code), u32::from(width));

    // `0x78 0x01`: deflate with a 32 KiB window and no preset dictionary. The
    // two bytes read as a big-endian number are a multiple of 31, which is what
    // RFC 1950 asks of the header.
    let mut out = vec![0x78, 0x01];
    out.extend_from_slice(&bits.finish());
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// The reflected `0xEDB88320` CRC-32 table PNG asks for, one entry per byte,
/// built once at compile time.
///
/// A `const fn` rather than a value cached at run time, so the table is bytes
/// in the archive and not a lazy `OnceLock` on the hot path — and computed by
/// the same bit-at-a-time recurrence [`crc32`] used to run inline, so the
/// values are provably the polynomial's own.
#[expect(
    clippy::indexing_slicing,
    reason = "`n` counts to 256, the table's length"
)]
const CRC_TABLE: [u32; 256] = {
    let mut table = [0_u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if c & 1 == 1 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
            bit += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

/// CRC-32, the reflected `0xEDB88320` polynomial PNG asks for, a byte at a time
/// through [`CRC_TABLE`].
///
/// It takes the two halves a chunk's checksum covers — the type and the data —
/// because that is the only shape anything here needs, and joining them into
/// one buffer to hash would copy the whole image.
///
/// Table-driven rather than bit-at-a-time: the encoder is on the record and
/// diff paths now, and a byte a step is eight times less work than a bit a step
/// on the whole `IDAT`. The table is a kilobyte of `const` bytes, worth it for
/// that.
#[expect(
    clippy::indexing_slicing,
    reason = "`index` is masked to a byte, and the table has 256"
)]
fn crc32(parts: [&[u8]; 2]) -> u32 {
    let mut c = 0xffff_ffff_u32;
    for part in parts {
        for &byte in part {
            let index = ((c ^ u32::from(byte)) & 0xff) as usize;
            c = CRC_TABLE[index] ^ (c >> 8);
        }
    }
    c ^ 0xffff_ffff
}

/// Adler-32, as zlib's trailer.
///
/// The sums are reduced once a block rather than once a byte: 5,552 bytes is
/// zlib's `NMAX`, the most that can be added before `b` could pass `u32`.
fn adler32(data: &[u8]) -> u32 {
    let mut a = 1_u32;
    let mut b = 0_u32;
    for block in data.chunks(5552) {
        // A byte at a time, `a` gains the byte and `b` gains `a`. Over the
        // block, that is `a` gaining the bytes' sum, and `b` gaining `a` once
        // for each byte plus each byte once for each sum it is in: `n` for the
        // first, down to 1 for the last. Neither sum chains one byte to the
        // next, so both are vector work.
        let n = block.len() as u32;
        let sum: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
        let weighted: u32 = block
            .iter()
            .enumerate()
            .map(|(j, &byte)| (n - j as u32) * u32::from(byte))
            .sum();
        b += n * a + weighted;
        a += sum;
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::image::Image;
    use super::*;

    /// A scene with a viewport and nothing in it.
    const EMPTY: &str = "buri-scene 1\nviewport 4 3\n";

    /// The raster is `DEVICE_SCALE` device pixels to the CSS pixel, so a scene
    /// written in CSS pixels is read back at a coordinate multiplied by this.
    /// The scenes and the reasoning below stay in CSS pixels; every fixed
    /// coordinate and every canvas size is scaled by `S` where it meets the
    /// raster.
    const S: u32 = DEVICE_SCALE as u32;

    fn render_ok(scene: &str, sheet: &str, state: &str) -> Image {
        let png = render(&Request {
            scene,
            stylesheet: sheet,
            state,
            variables: "",
        })
        .unwrap();
        decode(&png).unwrap()
    }

    fn at(image: &Image, x: u32, y: u32) -> [u8; 4] {
        image.pixel(x, y).unwrap()
    }

    #[test]
    fn an_empty_scene_is_a_white_canvas_of_the_viewport() {
        let image = render_ok(EMPTY, "", "rest");
        assert_eq!((image.width, image.height), (4 * S, 3 * S));
        for y in 0..3 * S {
            for x in 0..4 * S {
                assert_eq!(at(&image, x, y), [255, 255, 255, 255]);
            }
        }
    }

    #[test]
    fn a_scene_without_the_banner_is_refused() {
        let error = render(&Request {
            scene: "viewport 4 3\n",
            stylesheet: "",
            state: "rest",
            variables: "",
        });
        assert_eq!(
            error,
            Err("the scene does not start with `buri-scene 1`".to_string())
        );
    }

    #[test]
    fn a_scene_without_a_viewport_is_refused() {
        let scene = "buri-scene 1\ne 0 \n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("is not a viewport"), "{error}");
    }

    #[test]
    fn a_viewport_of_zero_is_refused() {
        let scene = "buri-scene 1\nviewport 0 3\n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("0x3"), "{error}");
    }

    // -- The page that fits what is painted ---------------------------------
    //
    // `fit` is what `describe` writes, so these are the size every golden in
    // the repository is taken at.

    /// One box forty pixels tall is a forty-pixel page, not a 600-pixel one
    /// with 560 pixels of nothing under it.
    #[test]
    fn a_fitting_page_is_as_tall_as_what_it_holds() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 width:40px;height:40px;background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 40 * S));
        assert_eq!(at(&image, 0, 39 * S), [0, 0, 255, 255]);
    }

    /// And a tree taller than the page used to be is painted whole rather than
    /// cut off at 600.
    #[test]
    fn a_fitting_page_holds_a_tree_taller_than_six_hundred() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 padding:24px\n\
                     e 1 width:40px;height:2000px;background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 2048 * S));
        // The last row of the box, and the padding under it.
        assert_eq!(at(&image, 24 * S, 2023 * S), [0, 0, 255, 255]);
        assert_eq!(at(&image, 24 * S, 2024 * S), [255, 255, 255, 255]);
    }

    /// A page with nothing on it is still a page: one line at the root's own
    /// size, because a canvas of no height is not an image.
    #[test]
    fn a_fitting_page_with_nothing_on_it_is_one_line() {
        let image = render_ok("buri-scene 1\nviewport 800 fit\n", "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 19 * S));
    }

    /// The inline size is the page's whatever the paint does, because a
    /// percentage and a breakpoint resolve against it — so a box that runs
    /// past the edge widens the canvas and moves nothing.
    #[test]
    fn paint_past_the_edge_widens_the_canvas_and_not_the_layout() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 width:900px;height:10px;background-color:rgb(0,0,255)\n\
                     e 0 width:100%;height:10px;background-color:rgb(255,0,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (900 * S, 20 * S));
        // The wide box reaches its own last column.
        assert_eq!(at(&image, 899 * S, 0), [0, 0, 255, 255]);
        // The full-width box is 800 wide: the layout ran against the page, not
        // against the canvas.
        assert_eq!(at(&image, 799 * S, 10 * S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 800 * S, 10 * S), [255, 255, 255, 255]);
    }

    /// A translate is applied after the layout, so it moves nothing else — and
    /// the page still grows to hold where it landed.
    #[test]
    fn a_translate_off_the_page_grows_it() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 width:10px;height:10px;background-color:rgb(0,0,255);\
                     transform:translate(830px,50px)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (840 * S, 60 * S));
        assert_eq!(at(&image, 839 * S, 59 * S), [0, 0, 255, 255]);
    }

    /// A scroll container clips its own overflow, so the page is measured at
    /// its box and never at the content it scrolls.
    #[test]
    fn a_scroll_container_is_measured_at_its_own_box() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 height:40px;overflow:auto\n\
                     e 1 width:10px;height:500px;background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 40 * S));
    }

    /// A pin is measured against the page — 800 across and the content's
    /// height down — so a dock pinned to the bottom lands on the last row of
    /// the tree, and a pin never decides the height it is measured against.
    #[test]
    fn a_pin_is_measured_against_the_page_the_flow_settled() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 width:10px;height:200px;background-color:rgb(255,0,0)\n\
                     e 0 position:fixed;inset-block-end:0px;inset-inline-end:0px;\
                     width:20px;height:20px;background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 200 * S));
        assert_eq!(at(&image, 799 * S, 199 * S), [0, 0, 255, 255]);
        assert_eq!(at(&image, 780 * S, 180 * S), [0, 0, 255, 255]);
        assert_eq!(at(&image, 779 * S, 179 * S), [255, 255, 255, 255]);
    }

    /// buri#168: a `Position(.PinAnchor)` panel pinned to a trigger inside a
    /// `Scroll` box hangs below the trigger, over whatever is around it, rather
    /// than being cut off at the scroller's edge. The escape leaves every
    /// ancestor's clip while keeping the panel placed against its `Flow`
    /// anchor. The stylesheet writes `PinAnchor` as `position: fixed` plus the
    /// anchor it is placed against, which is what this scene states by hand.
    #[test]
    fn a_pin_anchor_panel_escapes_a_scroll_ancestors_clip() {
        // A scroll box 80 tall, a flow anchor inside it, and a panel pinned
        // below the anchor that reaches to y=100 — past the scroller's edge.
        let scene = |panel: &str| {
            format!(
                "buri-scene 1\nviewport 200 120\n\
                 e 0 height:80px;overflow-y:auto\n\
                 e 1 position:relative;width:200px;height:40px\n\
                 e 2 {panel};inset-inline-start:0px;inset-block-start:40px;\
                 width:20px;height:60px;background-color:rgb(255,0,0)\n"
            )
        };
        let red = [255, 0, 0, 255];
        let white = [255, 255, 255, 255];
        // A `PinAnchor` panel paints past the scroller's edge: red at y=90,
        // ten pixels below the 80-tall scroll box.
        let anchored = render_ok(
            &scene("position:fixed;position-anchor:--buri-flow;position-area:center"),
            "",
            "rest",
        );
        assert_eq!(
            at(&anchored, 10 * S, 90 * S),
            red,
            "the pinned panel should hang below the scroll box"
        );
        // The same panel as a plain absolute pin is clipped at the scroller's
        // edge: it paints inside the box and nowhere below it.
        let clipped = render_ok(&scene("position:absolute"), "", "rest");
        assert_eq!(
            at(&clipped, 10 * S, 60 * S),
            red,
            "the panel still paints inside the scroll box"
        );
        assert_eq!(
            at(&clipped, 10 * S, 90 * S),
            white,
            "and is cut off at the scroller's edge"
        );
    }

    /// buri#188: a `VisuallyHidden` element paints nothing — it is clipped out
    /// of sight the way the "sr-only" technique hides it — while it stays in
    /// the scene so its text still counts towards the accessible name. The
    /// stylesheet writes the sr-only clip; the `--buri-visually-hidden` marker
    /// is what makes the painter leave no ink at all rather than one pixel.
    #[test]
    fn a_visually_hidden_element_paints_nothing() {
        let scene = |style: &str| {
            format!(
                "buri-scene 1\nviewport 120 40\n\
                 e 0 font-size:20px;color:rgb(0,0,0){style}\n\
                 t 1 Formula\n"
            )
        };
        // The same run, drawn: it inks the canvas.
        let shown = render_ok(&scene(""), "", "rest");
        assert!(inked_pixels(&shown) > 0, "a plain run should paint");
        // Behind the sr-only clip and the marker, it paints nothing: the canvas
        // is white edge to edge.
        let hidden = render_ok(
            &scene(
                ";position:absolute;width:1px;height:1px;overflow:hidden;\
                 --buri-visually-hidden:1",
            ),
            "",
            "rest",
        );
        assert_eq!(
            inked_pixels(&hidden),
            0,
            "a visually-hidden run should paint nothing"
        );
    }

    /// buri#197: a `Pin` inside an open dialog paints. A dialog's scrim is a
    /// `PinViewport` (fixed) box — its own stacking context — so its pinned
    /// descendants (the close button, a select's chevron, an overlay opened in
    /// it) must paint after its in-flow content. #176 held every positioned box
    /// back to paint after its stacking context's content, but drained the
    /// queue only for the page, so a pin inside a fixed box was pushed and
    /// never drawn.
    #[test]
    fn a_pin_inside_a_fixed_stacking_context_paints() {
        // A fixed scrim (a dialog's), a flow panel inside it, and a box pinned
        // to the panel's corner — the shape a dialog's close button takes.
        let scene = |pin: &str| {
            format!(
                "buri-scene 1\nviewport 200 200\n\
                 e 0 position:fixed;inset-inline-start:0px;inset-block-start:0px;\
                 width:200px;height:200px;background-color:rgb(200,200,200)\n\
                 e 1 position:relative;width:120px;height:120px;\
                 background-color:rgb(255,255,255)\n\
                 e 2 {pin};inset-block-start:0px;inset-inline-start:0px;\
                 width:40px;height:40px;background-color:rgb(220,0,0)\n"
            )
        };
        let red = [220, 0, 0, 255];
        // A plain `Pin` (absolute) inside the fixed scrim paints, where the
        // stacking change used to drop it.
        let plain = render_ok(&scene("position:absolute"), "", "rest");
        assert_eq!(
            at(&plain, 10 * S, 10 * S),
            red,
            "a pin inside a fixed stacking context should paint"
        );
        // And it composes with the #168 escape hatch: a `PinAnchor` inside the
        // dialog paints too.
        let anchor = render_ok(
            &scene("position:fixed;position-anchor:--buri-flow;position-area:center"),
            "",
            "rest",
        );
        assert_eq!(
            at(&anchor, 10 * S, 10 * S),
            red,
            "a PinAnchor inside a fixed stacking context should paint"
        );
    }

    /// A shadow is paint like any other, so the page holds what it casts below
    /// the box.
    #[test]
    fn a_shadow_under_the_last_box_is_on_the_page() {
        let scene = "buri-scene 1\nviewport 800 fit\n\
                     e 0 width:40px;height:40px;background-color:rgb(255,255,255);\
                     box-shadow:0px 8px 0px 0px rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (800 * S, 48 * S));
        assert_eq!(at(&image, 0, 47 * S), [0, 0, 255, 255]);
    }

    /// A shadow's blur that runs past the page edge sideways is clipped there,
    /// not made into canvas: the page is the stated width and a browser clips
    /// a `box-shadow` at the viewport, so a full-width box with an elevated
    /// panel's blur paints a picture exactly the page's width (#169).
    #[test]
    fn a_shadow_past_the_page_edge_does_not_widen_it() {
        // A box as wide as the page, so its own geometry reaches the edge and
        // no further, and a soft shadow whose blur would spill past both sides.
        let scene = "buri-scene 1\nviewport 390 fit\n\
                     e 0 width:390px;height:100px;background-color:rgb(255,255,255);\
                     box-shadow:0px 10px 15px 0px rgba(0,0,0,0.1)\n";
        let image = render_ok(scene, "", "rest");
        // The picture is the page's width, not two pixels wider for a blur no
        // one can see.
        assert_eq!(image.width, 390 * S);
        // And the shadow still reaches below the box, so the page grew to hold
        // what it casts downward.
        assert!(image.height > 100 * S);
    }

    /// **The two layouts a `fit` page runs land where one layout would.** It
    /// is laid out once with its height open to find out what the flow comes
    /// to, and again against the height that settled, and the picture has to
    /// be the one a page of that height was always going to paint — otherwise
    /// the height a golden is recorded at would be a second thing that decides
    /// what is in it.
    #[test]
    fn a_page_that_fits_and_the_same_page_stated_are_one_picture() {
        // A clip, a radius and a run of text, because those are the three that
        // are measured rather than declared.
        let body = "e 0 padding:4px;gap:4px\n\
                    e 1 height:80px;overflow:auto\n\
                    e 2 width:900px;height:60px;border-radius:24px;\
                    background-color:rgb(20,60,40)\n\
                    e 1 height:80px;overflow:auto\n\
                    t 2 the quick brown fox jumps over the lazy dog\n";
        let fit = render_ok(
            &format!("buri-scene 1\nviewport 800 fit\n{body}"),
            "",
            "rest",
        );
        assert_eq!((fit.width, fit.height), (800 * S, 172 * S));
        let stated = render_ok(
            &format!("buri-scene 1\nviewport 800 172\n{body}"),
            "",
            "rest",
        );
        for y in 0..fit.height {
            for x in 0..fit.width {
                assert_eq!(at(&fit, x, y), at(&stated, x, y), "at {x},{y}");
            }
        }
    }

    /// A scene that states a height is painted at exactly that height, and
    /// nothing about it grows. That is what an explicit page is for, and what
    /// the painter's own tests are written against.
    #[test]
    fn a_stated_height_is_the_page_and_the_whole_page() {
        let scene = "buri-scene 1\nviewport 40 30\n\
                     e 0 width:80px;height:900px;background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (40 * S, 30 * S));
    }

    /// `fit` is a height and nothing else: a width has to be a number, because
    /// a percentage and a breakpoint have to resolve against one.
    #[test]
    fn a_viewport_that_fits_across_is_refused() {
        let scene = "buri-scene 1\nviewport fit 600\n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("is not a viewport"), "{error}");
    }

    /// A zero width is refused whatever the height says.
    #[test]
    fn a_fitting_viewport_of_no_width_is_refused() {
        let scene = "buri-scene 1\nviewport 0 fit\n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("0"), "{error}");
    }

    #[test]
    fn a_depth_that_jumps_is_refused() {
        let scene = "buri-scene 1\nviewport 4 3\ne 0 \ne 2 \n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("jumps from depth 1 to 2"), "{error}");
    }

    #[test]
    fn a_line_that_is_neither_e_nor_t_is_refused() {
        let scene = "buri-scene 1\nviewport 4 3\nx 0 \n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("neither an `e` nor a `t`"), "{error}");
    }

    #[test]
    fn a_declaration_without_a_colon_is_refused() {
        let scene = "buri-scene 1\nviewport 4 3\ne 0 padding\n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("has no `:`"), "{error}");
    }

    #[test]
    fn a_child_of_a_text_run_is_refused() {
        let scene = "buri-scene 1\nviewport 4 3\nt 0 Ada\ne 1 \n";
        let error = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap_err();
        assert!(error.contains("a text run has none"), "{error}");
    }

    #[test]
    fn a_state_the_painter_does_not_know_is_refused() {
        let error = render(&Request {
            scene: EMPTY,
            stylesheet: "",
            state: "wiggly",
            variables: "",
        });
        assert_eq!(error, Err("`wiggly` is not a snapshot state".to_string()));
    }

    #[test]
    fn a_box_paints_its_background_over_the_area_it_was_given() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 width:4px;height:2px;\
                     background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 0), [0, 0, 255, 255]);
        assert_eq!(at(&image, 3 * S, S), [0, 0, 255, 255]);
        assert_eq!(at(&image, 4 * S, 0), [255, 255, 255, 255]);
        assert_eq!(at(&image, 0, 2 * S), [255, 255, 255, 255]);
    }

    /// A radius rounds a corner, so the corner pixel is not the fill.
    #[test]
    fn a_radius_rounds_the_corner_off() {
        let scene = "buri-scene 1\nviewport 12 12\ne 0 width:12px;height:12px;\
                     border-radius:6px;background-color:rgb(0,0,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 6 * S, 6 * S), [0, 0, 0, 255]);
        assert_eq!(at(&image, 0, 0), [255, 255, 255, 255]);
        assert_eq!(at(&image, 11 * S, 11 * S), [255, 255, 255, 255]);
    }

    /// CSS resolves a percentage radius against the box's width across and its
    /// height down, so a corner on a box that is wider than it is tall is an
    /// ellipse: a 200 by 40 box at `50%` is a 200 by 40 ellipse, not a pill of
    /// twenty-pixel circles.
    #[test]
    fn a_percentage_radius_resolves_across_against_the_width_and_down_against_the_height() {
        let scene = "buri-scene 1\nviewport 200 40\ne 0 width:200px;height:40px;\
                     border-radius:50%;background-color:rgb(0,0,0)\n";
        let image = render_ok(scene, "", "rest");
        // The middle is the fill, and the ellipse meets each edge at that
        // edge's own middle: the top at x=100, the left at y=20.
        assert_eq!(at(&image, 100 * S, 20 * S), [0, 0, 0, 255]);
        assert_eq!(at(&image, 100 * S, S), [0, 0, 0, 255]);
        assert_eq!(at(&image, S, 20 * S), [0, 0, 0, 255]);
        assert_eq!(at(&image, 0, 0), [255, 255, 255, 255]);
        // Fourteen in and four down is inside a twenty-pixel circle and
        // outside the ellipse, which is the whole of the difference.
        assert_eq!(at(&image, 14 * S, 4 * S), [255, 255, 255, 255]);
    }

    /// One corner resolves the same way: `RadiusCorner` is `Radius` on a single
    /// corner, so a percentage on it is an ellipse of the width and the height
    /// too.
    #[test]
    fn a_percentage_on_one_corner_is_an_ellipse_of_the_width_and_the_height() {
        let scene = "buri-scene 1\nviewport 200 40\ne 0 width:200px;height:40px;\
                     border-start-start-radius:50%;background-color:rgb(0,0,0)\n";
        let image = render_ok(scene, "", "rest");
        // The other three corners are square.
        assert_eq!(at(&image, 199 * S, 39 * S), [0, 0, 0, 255]);
        assert_eq!(at(&image, 0, 39 * S), [0, 0, 0, 255]);
        assert_eq!(at(&image, 199 * S, 0), [0, 0, 0, 255]);
        // The bite is a hundred wide and twenty deep, so it is still eating the
        // top edge at x=45 and has finished with the left edge by y=15.
        assert_eq!(at(&image, 45 * S, S), [255, 255, 255, 255]);
        assert_eq!(at(&image, 5 * S, 15 * S), [0, 0, 0, 255]);
    }

    /// Padding indents the child; a column gap separates two of them.
    #[test]
    fn padding_and_a_row_gap_put_two_children_where_they_belong() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 padding:2px;gap:3px;width:20px;height:20px\n\
                     e 1 width:4px;height:4px;background-color:rgb(255,0,0)\n\
                     e 1 width:4px;height:4px;background-color:rgb(0,255,0)\n";
        let image = render_ok(scene, "", "rest");
        // The first child starts at the padding.
        assert_eq!(at(&image, 2 * S, 2 * S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 5 * S, 5 * S), [255, 0, 0, 255]);
        // Then four of it, then three of gap, then the second.
        assert_eq!(at(&image, 2 * S, 8 * S), [255, 255, 255, 255]);
        assert_eq!(at(&image, 2 * S, 9 * S), [0, 255, 0, 255]);
    }

    /// A bleed is a negative margin, so the child starts outside the padding
    /// its parent put it inside.
    #[test]
    fn a_negative_margin_takes_a_child_out_past_the_padding() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 padding:4px;width:20px;height:20px\n\
                     e 1 width:4px;height:4px;margin-inline-start:-4px;\
                     background-color:rgb(255,0,0)\n";
        let image = render_ok(scene, "", "rest");
        // Four of padding, taken back by four: the child starts at the edge.
        assert_eq!(at(&image, 0, 4 * S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 3 * S, 4 * S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 4 * S, 4 * S), [255, 255, 255, 255]);
    }

    /// Two siblings that overlap paint the way the document orders them: the
    /// later one covers the earlier one.
    #[test]
    fn a_later_sibling_is_painted_over_the_one_it_laps() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 flex-direction:row;width:20px;height:20px\n\
                     e 1 width:8px;height:8px;background-color:rgb(255,0,0)\n\
                     e 1 width:8px;height:8px;margin-inline-start:-4px;\
                     background-color:rgb(0,255,0)\n";
        let image = render_ok(scene, "", "rest");
        // The first four columns are the first box, and the four it lost are
        // the second one over it.
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 3 * S, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 4 * S, 0), [0, 255, 0, 255]);
        assert_eq!(at(&image, 11 * S, 0), [0, 255, 0, 255]);
        assert_eq!(at(&image, 12 * S, 0), [255, 255, 255, 255]);
    }

    /// `order` places a flex item among its siblings by its value, lowest
    /// first, and siblings of one value keep the document's order between
    /// them. It is the order they are painted in too, so the box placed later
    /// covers the one it laps.
    #[test]
    fn an_order_places_a_box_among_its_siblings() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 flex-direction:row;width:20px;height:20px\n\
                     e 1 width:4px;height:4px;order:1;background-color:rgb(255,0,0)\n\
                     e 1 width:4px;height:4px;background-color:rgb(0,255,0)\n\
                     e 1 width:4px;height:4px;order:-1;margin-inline-end:-2px;\
                     background-color:rgb(0,0,255)\n";
        let image = render_ok(scene, "", "rest");
        // Blue, lapped by green, then red.
        assert_eq!(at(&image, 0, 0), [0, 0, 255, 255]);
        assert_eq!(at(&image, S, 0), [0, 0, 255, 255]);
        assert_eq!(at(&image, 2 * S, 0), [0, 255, 0, 255]);
        assert_eq!(at(&image, 5 * S, 0), [0, 255, 0, 255]);
        assert_eq!(at(&image, 6 * S, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 9 * S, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 10 * S, 0), [255, 255, 255, 255]);
    }

    /// A grid's items are placed in their `order` too.
    #[test]
    fn an_order_places_a_grid_item_among_its_siblings() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 display:grid;grid-template-columns:4px 4px;width:20px\n\
                     e 1 height:4px;order:1;background-color:rgb(255,0,0)\n\
                     e 1 height:4px;background-color:rgb(0,255,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 0), [0, 255, 0, 255]);
        assert_eq!(at(&image, 4 * S, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn a_column_gap_separates_a_row_the_same_way() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 flex-direction:row;gap:3px;width:20px;height:20px\n\
                     e 1 width:4px;height:4px;background-color:rgb(255,0,0)\n\
                     e 1 width:4px;height:4px;background-color:rgb(0,255,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 3 * S, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 4 * S, 0), [255, 255, 255, 255]);
        assert_eq!(at(&image, 7 * S, 0), [0, 255, 0, 255]);
    }

    /// buri#80: `align-items:space-between` is not a legal declaration, so a
    /// browser drops it and `align-items` stays `normal`, which for a flex
    /// container is stretch. The painter lands on the same stretch, so a child
    /// with no cross-axis size fills the container the way the sheet's own
    /// `stretch` makes it — rather than the flex-start it used to read.
    #[test]
    fn a_cross_axis_distribution_stretches_the_way_a_browser_drops_it() {
        let scene = "buri-scene 1\nviewport 20 20\n\
                     e 0 flex-direction:row;align-items:space-between;width:20px;height:20px\n\
                     e 1 width:8px;background-color:rgb(255,0,0)\n";
        let image = render_ok(scene, "", "rest");
        // No height of its own; stretched, it fills the container top to bottom.
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 0, 19 * S), [255, 0, 0, 255]);
    }

    /// The glyphs land inside the box the shaper measured, and nowhere else.
    #[test]
    fn a_text_run_paints_where_the_shaping_says() {
        let scene = "buri-scene 1\nviewport 120 40\n\
                     e 0 font-size:24px;color:rgb(0,0,0)\n\
                     t 1 Ada\n";
        let image = render_ok(scene, "", "rest");
        let ink = |x0: u32, x1: u32| {
            (x0..x1).any(|x| (0..40 * S).any(|y| at(&image, x, y) != [255, 255, 255, 255]))
        };
        assert!(
            ink(0, 45 * S),
            "the run should have drawn near the left edge"
        );
        assert!(
            !ink(60 * S, 120 * S),
            "the run should not reach the right half"
        );
    }

    /// The same scene with one declaration-less box wrapped around everything,
    /// which is exactly what `ui.stack([], [tree])` writes.
    fn wrapped(scene: &str) -> String {
        let mut out = String::new();
        for (index, line) in scene.lines().enumerate() {
            out.push_str(line);
            out.push('\n');
            if index == 1 {
                out.push_str("e 0 \n");
                continue;
            }
            if index < 2 {
                continue;
            }
            out.truncate(out.len() - line.len() - 1);
            let (kind, rest) = line.split_at(2);
            let (digits, body) = rest.split_once(' ').unwrap_or((rest, ""));
            let depth: usize = digits.parse::<usize>().unwrap() + 1;
            out.push_str(&format!("{kind}{depth} {body}\n"));
        }
        out
    }

    /// The claim the whole feature rests on: a `stack` that says nothing is not
    /// a thing a snapshot can see.
    #[test]
    fn an_unstyled_box_around_the_tree_changes_nothing() {
        let scenes = [
            "buri-scene 1\nviewport 200 120\n\
             e 0 font-size:18px;color:rgb(20,20,20)\n\
             t 1 Ada Lovelace\n",
            "buri-scene 1\nviewport 200 120\n\
             e 0 padding:12px;gap:6px;background-color:rgb(240,240,245)\n\
             e 1 width:60px;height:24px;background-color:rgb(220,40,40);border-radius:4px\n\
             t 1 under the box\n",
        ];
        for scene in scenes {
            let plain = render(&Request {
                scene,
                stylesheet: "",
                state: "rest",
                variables: "",
            })
            .unwrap();
            let deeper = wrapped(scene);
            let nested = render(&Request {
                scene: &deeper,
                stylesheet: "",
                state: "rest",
                variables: "",
            })
            .unwrap();
            assert_eq!(plain, nested, "wrapping this scene changed it:\n{deeper}");
        }
    }

    /// The first column holding ink, or `None` for a blank picture.
    fn first_inked_column(image: &Image) -> Option<u32> {
        (0..image.width)
            .find(|&x| (0..image.height).any(|y| at(image, x, y) != [255, 255, 255, 255]))
    }

    /// The last column holding ink, or `None` for a blank picture.
    fn last_inked_column(image: &Image) -> Option<u32> {
        (0..image.width)
            .rev()
            .find(|&x| (0..image.height).any(|y| at(image, x, y) != [255, 255, 255, 255]))
    }

    fn inked_pixels(image: &Image) -> usize {
        (0..image.height)
            .flat_map(|y| (0..image.width).map(move |x| (x, y)))
            .filter(|&(x, y)| at(image, x, y) != [255, 255, 255, 255])
            .count()
    }

    /// The darkest pixel in a picture, as its red channel. Everything here is
    /// ink over a lighter ground, so a smaller number is more of it.
    fn darkest(image: &Image) -> u8 {
        darkest_pixel(image)[0]
    }

    /// The whole of that pixel, for a test that reads a composited colour
    /// rather than an amount of ink.
    fn darkest_pixel(image: &Image) -> [u8; 4] {
        (0..image.height)
            .flat_map(|y| (0..image.width).map(move |x| (x, y)))
            .map(|(x, y)| at(image, x, y))
            .min_by_key(|p| p[0])
            .unwrap_or([255; 4])
    }

    /// One entry per band of consecutive inked rows — one line of text — as
    /// the columns its ink runs between.
    fn inked_lines(image: &Image) -> Vec<(u32, u32)> {
        let mut lines: Vec<(u32, u32)> = Vec::new();
        let mut open = false;
        for y in 0..image.height {
            let mut span: Option<(u32, u32)> = None;
            for x in 0..image.width {
                if at(image, x, y) != [255, 255, 255, 255] {
                    span = Some(match span {
                        None => (x, x),
                        Some((from, _)) => (from, x),
                    });
                }
            }
            match span {
                None => open = false,
                Some((from, to)) => {
                    match lines.last_mut().filter(|_| open) {
                        Some(line) => *line = (line.0.min(from), line.1.max(to)),
                        None => lines.push((from, to)),
                    }
                    open = true;
                }
            }
        }
        lines
    }

    #[test]
    fn centring_a_run_moves_it_off_the_left_edge() {
        let one = "buri-scene 1\nviewport 200 40\ne 0 font-size:20px;width:200px\nt 1 Ada\n";
        let two = "buri-scene 1\nviewport 200 40\n\
                   e 0 font-size:20px;width:200px;text-align:center\nt 1 Ada\n";
        let left = first_inked_column(&render_ok(one, "", "rest")).unwrap();
        let centre = first_inked_column(&render_ok(two, "", "rest")).unwrap();
        assert!(
            left < 4 * S,
            "a start-aligned run begins at the box's edge, not {left}"
        );
        assert!(
            centre > 60 * S,
            "a centred run begins in the middle, not at {centre}"
        );
    }

    /// buri#173: `font-family: monospace` sets the run in a fixed-pitch face,
    /// so anything code-shaped lines up on a constant advance. The measurable
    /// property of a monospace face is that every glyph takes the same width:
    /// ten narrow `i`s and ten wide `M`s reach the same column. The
    /// proportional face beside it does not — that is the whole difference, and
    /// the whole of what a golden of a formula or a table depends on.
    #[test]
    fn a_monospace_family_sets_every_glyph_on_one_advance() {
        let run = |family: &str, ch: char| {
            let scene = format!(
                "buri-scene 1\nviewport 400 40\ne 0 font-size:16px{family}\nt 1 {}\n",
                std::iter::repeat_n(ch, 10).collect::<String>()
            );
            last_inked_column(&render_ok(&scene, "", "rest")).unwrap()
        };
        let em = 16 * S;
        // The two proportional runs end far apart: `M` is wide, `i` is narrow,
        // and ten of each pull the right edge whole ems from one another.
        let (sans_i, sans_m) = (run("", 'i'), run("", 'M'));
        assert!(
            sans_m.abs_diff(sans_i) > 2 * em,
            "the proportional runs should end ems apart: i at {sans_i}, M at {sans_m}"
        );
        // The two monospace runs end within a single cell of each other,
        // because every advance is the same width.
        let (mono_i, mono_m) = (
            run(";font-family:monospace", 'i'),
            run(";font-family:monospace", 'M'),
        );
        assert!(
            mono_m.abs_diff(mono_i) < em,
            "the monospace runs should end within a cell: i at {mono_i}, M at {mono_m}"
        );
    }

    /// Three faces are bundled, and the weight picks between two of them.
    #[test]
    fn the_bold_face_is_not_the_regular_one() {
        let one = "buri-scene 1\nviewport 200 40\ne 0 font-size:24px\nt 1 Handgloves\n";
        let two = "buri-scene 1\nviewport 200 40\ne 0 font-size:24px;font-weight:700\n\
                   t 1 Handgloves\n";
        let regular = inked_pixels(&render_ok(one, "", "rest"));
        let bold = inked_pixels(&render_ok(two, "", "rest"));
        assert!(
            regular > 0 && bold > regular,
            "regular {regular}, bold {bold}"
        );
    }

    /// buri#93: a scalar the primary face does not carry is drawn from the
    /// bundled fallback face rather than a `.notdef` tofu box — the check marks,
    /// chevrons and bullets a `select` and a `checkbox` put in text.
    #[test]
    fn a_glyph_the_primary_face_lacks_comes_from_the_fallback() {
        let run = |text: &str| {
            let scene = format!("buri-scene 1\nviewport 60 40\ne 0 font-size:24px\nt 1 {text}\n");
            render_ok(&scene, "", "rest")
        };
        // Each of these is outside Roboto's subset and inside DejaVu Sans, so
        // each paints a glyph — ink on the page — rather than nothing.
        for mark in [
            "\u{2713}", "\u{2714}", "\u{25BE}", "\u{25BC}", "\u{25CF}", "\u{221A}",
        ] {
            assert!(inked_pixels(&run(mark)) > 0, "{mark:?} painted nothing");
        }
        // And they are real, distinct glyphs, not one tofu box repeated: a
        // chevron is not a check mark is not a bullet.
        assert_ne!(run("\u{2713}").rgba, run("\u{25BE}").rgba);
        assert_ne!(run("\u{25BE}").rgba, run("\u{25CF}").rgba);
        // A scalar neither face carries — a CJK ideograph — is still a tofu box,
        // which is what a real glyph is being told apart from: the fallback did
        // not invent a glyph, it found one.
        assert_ne!(run("\u{2713}").rgba, run("\u{6C34}").rgba);
    }

    /// A blur radius spreads the shadow past the shape it was cast from, and
    /// fades as it goes. With no blur the same shadow stops at its edge.
    #[test]
    fn a_blur_radius_spreads_the_shadow_past_its_edge() {
        let sharp = "buri-scene 1\nviewport 40 40\ne 0 padding:16px\n\
                     e 1 width:8px;height:8px;background-color:rgb(255,255,255);\
                     box-shadow:0px 0px 0px 0px rgb(0,0,0)\n";
        let soft = "buri-scene 1\nviewport 40 40\ne 0 padding:16px\n\
                    e 1 width:8px;height:8px;background-color:rgb(255,255,255);\
                    box-shadow:0px 0px 8px 0px rgb(0,0,0)\n";
        let sharp = render_ok(sharp, "", "rest");
        let soft = render_ok(soft, "", "rest");
        // Four pixels out from the box's left edge: outside the cast shape, so
        // only a blur puts ink there.
        assert_eq!(at(&sharp, 12 * S, 20 * S), [255, 255, 255, 255]);
        let spread = at(&soft, 12 * S, 20 * S);
        assert!(
            spread[0] < 255,
            "a blurred shadow reaches four pixels out, not {spread:?}"
        );
        // And it fades: further out is lighter than nearer in.
        let near = at(&soft, 14 * S, 20 * S)[0];
        let far = at(&soft, 10 * S, 20 * S)[0];
        assert!(
            near < far,
            "a blur fades outward: {near} at 14 against {far} at 10"
        );
    }

    /// The blur is the same bytes twice, which is the whole reason it is
    /// integer arithmetic: a golden is compared byte for byte.
    #[test]
    fn a_blurred_shadow_paints_the_same_bytes_twice() {
        let scene = "buri-scene 1\nviewport 40 40\ne 0 padding:16px\n\
                     e 1 width:8px;height:8px;background-color:rgb(255,255,255);\
                     box-shadow:2px 2px 6px 1px rgb(0,0,255)\n";
        let one = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap();
        let two = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap();
        assert_eq!(one, two);
    }

    /// A blur of zero is the shape itself, so it paints what the unblurred
    /// path paints — the goldens recorded before the blur existed do not move.
    #[test]
    fn a_blur_of_zero_paints_the_shape_it_was_cast_from() {
        let scene = "buri-scene 1\nviewport 20 20\ne 0 padding:4px\n\
                     e 1 width:8px;height:8px;background-color:rgb(255,255,255);\
                     box-shadow:0px 0px 0px 0px rgb(0,0,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 3 * S, 10 * S), [255, 255, 255, 255]);
        assert_eq!(at(&image, 5 * S, 10 * S), [255, 255, 255, 255]);
    }

    /// A border sits inside the box, whatever its width: a one-pixel border is
    /// one solid row on the box's own first row, and nothing above it.
    #[test]
    fn an_odd_border_width_paints_solid_rows_inside_the_box() {
        let scene = "buri-scene 1\nviewport 20 24\ne 0 padding:4px\n\
                     e 1 width:12px;height:12px;border-style:solid;border-width:1px;\
                     border-color:rgb(0,0,0)\n";
        let one = render_ok(scene, "", "rest");
        assert_eq!(
            at(&one, 10 * S, 3 * S),
            [255, 255, 255, 255],
            "a border paints outside its box"
        );
        assert_eq!(
            at(&one, 10 * S, 4 * S),
            [0, 0, 0, 255],
            "a one-pixel border is one solid row"
        );
        assert_eq!(at(&one, 10 * S, 5 * S), [255, 255, 255, 255]);
        assert_eq!(
            at(&one, 10 * S, 15 * S),
            [0, 0, 0, 255],
            "the box's last row is the border's"
        );

        // Three is the same rule, three rows in: the row above the box is
        // untouched and the three inside it are solid.
        let scene = scene.replace("border-width:1px", "border-width:3px");
        let three = render_ok(&scene, "", "rest");
        assert_eq!(at(&three, 10 * S, 3 * S), [255, 255, 255, 255]);
        for y in 4 * S..7 * S {
            assert_eq!(
                at(&three, 10 * S, y),
                [0, 0, 0, 255],
                "row {y} of a three-pixel border"
            );
        }
        assert_eq!(at(&three, 10 * S, 7 * S), [255, 255, 255, 255]);
    }

    /// A border with no colour of its own draws in the element's foreground,
    /// which is CSS's `currentColor` — and the `color` beside it may be
    /// written after the border.
    #[test]
    fn a_border_with_no_colour_draws_in_the_foreground() {
        let scene = "buri-scene 1\nviewport 20 20\ne 0 padding:4px\n\
                     e 1 width:12px;height:12px;border-style:solid;border-width:4px;\
                     color:rgb(18,18,28)\n";
        assert_eq!(
            at(&render_ok(scene, "", "rest"), 5 * S, 10 * S),
            [18, 18, 28, 255]
        );
    }

    /// An outer shadow paints outside the border box only, so a spread-only
    /// ring around a transparent box leaves the box's own pixels alone.
    #[test]
    fn an_outer_shadow_paints_outside_the_box_it_was_cast_from() {
        let scene = "buri-scene 1\nviewport 24 24\ne 0 padding:6px\n\
                     e 1 width:12px;height:12px;box-shadow:0px 0px 0px 3px rgb(150,150,150)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(
            at(&image, 4 * S, 12 * S),
            [150, 150, 150, 255],
            "the ring is three pixels out"
        );
        assert_eq!(
            at(&image, 12 * S, 12 * S),
            [255, 255, 255, 255],
            "a ring flooded the control"
        );
        assert_eq!(
            at(&image, 6 * S, 6 * S),
            [255, 255, 255, 255],
            "the box's own corner"
        );
    }

    /// The same rule with a blur and an offset instead of a spread, which is
    /// the lift a design system ships: the fringe below the box is shadow and
    /// the box's own pixels are the page behind it.
    #[test]
    fn a_blurred_offset_shadow_paints_outside_the_box_it_was_cast_from() {
        let scene = "buri-scene 1\nviewport 24 24\n\
                     e 0 padding:6px;background-color:rgb(220,60,60)\n\
                     e 1 width:12px;height:12px;box-shadow:0px 1px 2px 0px rgb(0,0,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(
            at(&image, 12 * S, 12 * S),
            [220, 60, 60, 255],
            "a lift flooded the box"
        );
        assert_eq!(
            at(&image, 12 * S, 6 * S),
            [220, 60, 60, 255],
            "the box's own top row"
        );
        assert!(
            at(&image, 12 * S, 19 * S)[0] < 220,
            "the fringe below the box is the lift"
        );
    }

    /// `overflow: hidden` on a rounded box clips to the rounded shape: the
    /// corner pixel a child would have squared off stays the canvas.
    #[test]
    fn overflow_hidden_clips_to_the_rounded_corner() {
        let square = "buri-scene 1\nviewport 16 16\n\
                      e 0 width:16px;height:16px;overflow:hidden\n\
                      e 1 width:16px;height:16px;background-color:rgb(255,0,0)\n";
        let round = "buri-scene 1\nviewport 16 16\n\
                     e 0 width:16px;height:16px;border-radius:8px;overflow:hidden\n\
                     e 1 width:16px;height:16px;background-color:rgb(255,0,0)\n";
        assert_eq!(at(&render_ok(square, "", "rest"), 0, 0), [255, 0, 0, 255]);
        assert_eq!(
            at(&render_ok(round, "", "rest"), 0, 0),
            [255, 255, 255, 255]
        );
    }

    /// `overflow: clip` is what a `Clip(true)` writes, and it clips the same
    /// way `hidden` does — corners included. That is the whole of what a card
    /// needs to cut a full-bleed child to its own radius, and what a `Scroll`
    /// beside it would have charged a scroll container for.
    #[test]
    fn overflow_clip_clips_to_the_rounded_corner_too() {
        let round = "buri-scene 1\nviewport 16 16\n\
                     e 0 width:16px;height:16px;border-radius:8px;overflow:clip\n\
                     e 1 width:16px;height:16px;background-color:rgb(255,0,0)\n";
        let visible = "buri-scene 1\nviewport 16 16\n\
                       e 0 width:16px;height:16px;border-radius:8px;overflow:visible\n\
                       e 1 width:16px;height:16px;background-color:rgb(255,0,0)\n";
        // The corner the child would have squared off stays the canvas, and
        // the middle of the box is still the child.
        let clipped = render_ok(round, "", "rest");
        assert_eq!(at(&clipped, 0, 0), [255, 255, 255, 255]);
        assert_eq!(at(&clipped, 8 * S, 8 * S), [255, 0, 0, 255]);
        // `Clip(false)` is `visible`, and it paints the corner over.
        assert_eq!(at(&render_ok(visible, "", "rest"), 0, 0), [255, 0, 0, 255]);
    }

    /// `clip` on one axis beside `visible` on the other cuts that axis alone,
    /// square whatever the box's radius, as a browser cuts it: a child
    /// running past a rounded box both ways shows past it on the other axis
    /// as if it had stopped at the box's edge on this one. `hidden` beside
    /// `clip` turns the `clip` to `hidden`, which cuts both.
    #[test]
    fn a_clip_on_one_axis_cuts_that_axis_alone() {
        let scene = |overflow: &str, child: &str| {
            format!(
                "buri-scene 1\nviewport 20 20\n\
                 e 0 width:10px;height:10px;border-radius:5px;{overflow}\n\
                 e 1 {child};flex-shrink:0;background-color:rgb(255,0,0)\n"
            )
        };
        let painted = |overflow: &str, child: &str| render_ok(&scene(overflow, child), "", "rest");
        let whole = "width:20px;height:20px";
        assert_eq!(
            painted("overflow-x:clip", whole).rgba,
            painted("overflow:visible", "width:10px;height:20px").rgba
        );
        assert_eq!(
            painted("overflow-y:clip", whole).rgba,
            painted("overflow:visible", "width:20px;height:10px").rgba
        );
        assert_eq!(
            painted("overflow-x:clip;overflow-y:hidden", whole).rgba,
            painted("overflow:clip", whole).rgba
        );
    }

    /// A rule scoped to `[aria-invalid=true]` is a state like a pseudo-class:
    /// it applies in the invalid document and in no other. It is the one state
    /// whose selector suffix is an attribute, so it is also what says the
    /// sheet's reader takes a whole suffix rather than a pseudo-class's
    /// alphabet.
    #[test]
    fn an_aria_invalid_rule_applies_in_the_invalid_state_and_no_other() {
        let sheet = ".invalid_bg-ff0000[aria-invalid=true]{background-color:rgb(255,0,0)}\n";
        let scene =
            "buri-scene 1\nviewport 8 8\ne 0 class:invalid_bg-ff0000;width:8px;height:8px\n";
        assert_eq!(
            at(&render_ok(scene, sheet, "invalid"), 4 * S, 4 * S),
            [255, 0, 0, 255]
        );
        assert_eq!(
            at(&render_ok(scene, sheet, "hover"), 4 * S, 4 * S),
            [255, 255, 255, 255]
        );
        assert_eq!(
            at(&render_ok(scene, sheet, "rest"), 4 * S, 4 * S),
            [255, 255, 255, 255]
        );
    }

    /// `pointer-events` reaches the painter and paints nothing, which is the
    /// header's rule about a property it does not know: parse it and ignore it.
    #[test]
    fn a_pass_through_paints_the_same_box() {
        let plain = "buri-scene 1\nviewport 8 8\n\
                     e 0 width:8px;height:8px;background-color:rgb(255,0,0)\n";
        let through = "buri-scene 1\nviewport 8 8\n\
                       e 0 width:8px;height:8px;background-color:rgb(255,0,0);\
                       pointer-events:none\n";
        assert_eq!(
            render_ok(plain, "", "rest").rgba,
            render_ok(through, "", "rest").rgba
        );
    }

    #[test]
    fn overflow_hidden_clips_a_child_to_its_box() {
        let scene = "buri-scene 1\nviewport 10 10\n\
                     e 0 width:10px;height:4px;overflow:hidden\n\
                     e 1 width:10px;height:10px;background-color:rgb(255,0,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 3 * S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 0, 4 * S), [255, 255, 255, 255]);
    }

    #[test]
    fn a_run_of_two_sizes_is_two_heights() {
        let small = "buri-scene 1\nviewport 80 60\ne 0 font-size:8px\nt 1 Ada\n";
        let large = "buri-scene 1\nviewport 80 60\ne 0 font-size:32px\nt 1 Ada\n";
        let rows = |scene: &str| {
            let image = render_ok(scene, "", "rest");
            (0..60 * S)
                .filter(|&y| (0..80 * S).any(|x| at(&image, x, y) != [255, 255, 255, 255]))
                .count()
        };
        assert!(rows(small) < rows(large));
    }

    /// `.LineHeight(0.0)` is a style a program may write and `0` is a value CSS
    /// accepts, so the painter has to have an answer for it. It had none: the
    /// shaper asserts a non-zero line height, so every snapshot in a suite that
    /// wrote one aborted with a Rust panic instead of a picture.
    #[test]
    fn a_line_height_of_zero_still_paints_the_run() {
        let scene = "buri-scene 1\nviewport 60 40\ne 0 line-height:0;font-size:12px\nt 1 Ada\n";
        assert!(inked_pixels(&render_ok(scene, "", "rest")) > 0);
    }

    /// The size takes the same floor, and has since it was written. Here so
    /// that the two halves of one policy are read together. A one-pixel face
    /// may put no ink on the canvas at all, so what this asserts is the
    /// picture, not the paint.
    #[test]
    fn a_font_size_of_zero_still_paints_a_page() {
        let scene = "buri-scene 1\nviewport 60 40\ne 0 font-size:0px\nt 1 Ada\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!((image.width, image.height), (60 * S, 40 * S));
    }

    /// **The alpha a colour carries reaches the glyphs, not only the boxes.**
    /// The shaper hands the painter a glyph's own coverage and drops the ink
    /// colour's alpha, so a half transparent foreground used to paint hard
    /// black text on a card whose background had faded correctly.
    ///
    /// Three tenths of black over `rgb(206,218,240)` is `rgb(144,153,168)`,
    /// and this is the ground and the answer the issue read off a browser. The
    /// tolerance is one byte because the compositing here is integer
    /// arithmetic: the same alpha on a *border* in the same picture reads
    /// `rgb(144,152,167)`, and the glyphs may not be held to a stricter rule
    /// than the fill beside them.
    #[test]
    fn a_translucent_colour_fades_the_text_written_in_it() {
        let ground = "background-color:rgb(206,218,240);width:60px;height:30px";
        let opaque = format!(
            "buri-scene 1\nviewport 60 30\ne 0 {ground};font-size:24px;color:rgb(0,0,0)\n\
             t 1 Ada\n"
        );
        let faded = format!(
            "buri-scene 1\nviewport 60 30\ne 0 {ground};font-size:24px;color:rgba(0,0,0,0.3)\n\
             t 1 Ada\n"
        );
        assert!(darkest(&render_ok(&opaque, "", "rest")) <= 2);
        let ink = darkest_pixel(&render_ok(&faded, "", "rest"));
        for (was, want) in ink.iter().zip([144_u8, 153, 168]) {
            assert!(
                was.abs_diff(want) <= 1,
                "three tenths of black over rgb(206,218,240) is rgb(144,153,168), not {ink:?}"
            );
        }
    }

    /// And so does the `opacity` multiplied into it, which is what the header
    /// says an opacity is: a factor on every colour the subtree paints.
    #[test]
    fn a_fractional_opacity_fades_the_text_under_it() {
        let scene = "buri-scene 1\nviewport 60 30\ne 0 font-size:24px;opacity:0.5\nt 1 Ada\n";
        let faded = darkest(&render_ok(scene, "", "rest"));
        assert!(
            (120..=134).contains(&faded),
            "half opacity over white is 127, not {faded}"
        );
    }

    /// The underline takes the same alpha, since it is drawn from the same
    /// colour by a different path.
    #[test]
    fn a_translucent_colour_fades_the_underline_too() {
        let scene = "buri-scene 1\nviewport 60 30\n\
                     e 0 font-size:24px;color:rgba(0,0,0,0.5);text-decoration-line:underline\n\
                     t 1 Ada\n";
        let faded = darkest(&render_ok(scene, "", "rest"));
        assert!(
            (120..=134).contains(&faded),
            "half of black over white is 127, not {faded}"
        );
    }

    /// **A sticky box stays where the flow put it.** A snapshot has nothing to
    /// scroll, so the inset a sticky element carries is a threshold it never
    /// crosses — an unscrolled browser paints it at its static position. It
    /// used to take the inset as a relative offset, the way `Position(.Flow)`
    /// does.
    #[test]
    fn a_sticky_box_stays_where_the_flow_put_it() {
        let scene = "buri-scene 1\nviewport 12 12\n\
                     e 0 width:12px;height:12px\n\
                     e 1 position:sticky;inset-block-start:4px;inset-inline-start:4px;\
                     width:2px;height:2px;background-color:rgb(0,128,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 0), [0, 128, 0, 255]);
        assert_eq!(at(&image, 5 * S, 5 * S), [255, 255, 255, 255]);
    }

    /// A `relative` box beside it, which is the answer `sticky` used to give,
    /// so the two are read together.
    #[test]
    fn a_relative_box_does_take_the_inset_it_carries() {
        let scene = "buri-scene 1\nviewport 12 12\n\
                     e 0 width:12px;height:12px\n\
                     e 1 position:relative;inset-block-start:4px;inset-inline-start:4px;\
                     width:2px;height:2px;background-color:rgb(0,128,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 4 * S, 4 * S), [0, 128, 0, 255]);
        assert_eq!(at(&image, 0, 0), [255, 255, 255, 255]);
    }

    /// The sentence every truncation test below breaks: long enough for six
    /// lines in a box eighty wide.
    const PARAGRAPH: &str = "A sentence long enough that it has to break somewhere, twice over. A sentence \
         long enough that it has to break somewhere, twice over.";

    /// **`-webkit-line-clamp` shows at most the lines it names.** It is what
    /// `Truncate(n)` lowers to, and nothing read it, so one, two, three and no
    /// clamp at all painted the same six lines.
    #[test]
    fn a_line_clamp_shows_at_most_the_lines_it_names() {
        let lines = |clamp: &str| {
            let scene = format!(
                "buri-scene 1\nviewport 200 200\n\
                 e 0 width:80px;font-size:12px{clamp}\nt 1 {PARAGRAPH}\n"
            );
            inked_lines(&render_ok(&scene, "", "rest")).len()
        };
        let clamp = |n: u32| {
            format!(
                ";display:-webkit-box;-webkit-box-orient:vertical;-webkit-line-clamp:{n};overflow:hidden"
            )
        };
        let free = lines("");
        assert!(
            free > 3,
            "the sentence has to break more than three times, not {free}"
        );
        assert_eq!(lines(&clamp(1)), 1);
        assert_eq!(lines(&clamp(2)), 2);
        assert_eq!(lines(&clamp(3)), 3);
        // A clamp no shorter than the run is not a truncation.
        assert_eq!(
            lines(";display:-webkit-box;-webkit-line-clamp:none;overflow:visible"),
            free
        );
    }

    /// And the last line it shows ends in an ellipsis, which is the half of
    /// the property a reader can see. A run the clamp did not cut keeps its
    /// own last glyph.
    #[test]
    fn the_last_clamped_line_ends_in_an_ellipsis() {
        let edge = |text: &str| {
            let scene = format!(
                "buri-scene 1\nviewport 200 40\n\
                 e 0 width:40px;font-size:12px;display:-webkit-box;\
                 -webkit-box-orient:vertical;-webkit-line-clamp:1;overflow:hidden\n\
                 t 1 {text}\n"
            );
            last_inked_column(&render_ok(&scene, "", "rest")).unwrap()
        };
        let whole = edge("Ada");
        let cut = edge("Ada bee");
        assert!(
            cut > whole,
            "the ellipsis puts ink past `Ada`: {cut} against {whole}"
        );
    }

    /// **`text-wrap: balance` evens the lines out.** It breaks a run into the
    /// number of lines `wrap` gave it, at the narrowest width that still does,
    /// which is how a browser approximates a balanced heading. The painter
    /// read the property as one bit, so `balance` painted byte for byte like
    /// `wrap`.
    #[test]
    fn a_balanced_run_evens_its_lines_out_without_adding_one() {
        let picture = |mode: &str| {
            let scene = format!(
                "buri-scene 1\nviewport 200 120\n\
                 e 0 width:180px;font-size:13px;text-wrap:{mode}\n\
                 t 1 A sentence long enough that it has to break somewhere, twice over.\n"
            );
            render_ok(&scene, "", "rest")
        };
        let spread = |image: &Image| {
            let widths: Vec<u32> = inked_lines(image)
                .iter()
                .map(|&(from, to)| to.saturating_sub(from))
                .collect();
            let (top, bottom) = (widths.iter().max().copied(), widths.iter().min().copied());
            top.unwrap_or(0).saturating_sub(bottom.unwrap_or(0))
        };
        let wrapped = picture("wrap");
        let balanced = picture("balance");
        assert_eq!(
            inked_lines(&wrapped).len(),
            inked_lines(&balanced).len(),
            "balancing may not cost a line"
        );
        assert!(
            spread(&balanced) < spread(&wrapped),
            "balanced lines are closer in length: {} against {}",
            spread(&balanced),
            spread(&wrapped)
        );
    }

    /// **`text-wrap: pretty` leaves no word alone on the last line.** The line
    /// before it gives its last word up, and the run takes no more lines for it.
    #[test]
    fn a_pretty_run_ends_on_two_words_where_wrap_ends_on_one() {
        let lines = |mode: &str| {
            let scene = format!(
                "buri-scene 1\nviewport 200 120\n\
                 e 0 width:160px;font-size:13px;text-wrap:{mode}\n\
                 t 1 A card description that wraps onto lines of its own here.\n"
            );
            inked_lines(&render_ok(&scene, "", "rest"))
        };
        let width = |(from, to): (u32, u32)| to.saturating_sub(from);
        let (wrapped, pretty) = (lines("wrap"), lines("pretty"));
        assert_eq!(wrapped.len(), 3, "wrap breaks the run into three lines");
        assert_eq!(pretty.len(), wrapped.len(), "pretty may not cost a line");
        // "here." alone, against "own here.".
        let (alone, paired) = (width(wrapped[2]), width(pretty[2]));
        assert!(
            paired > alone * 3 / 2,
            "the last line holds two words: {paired} against {alone}"
        );
    }

    /// A run that already fits on one line has nothing to balance, so it does
    /// not move.
    #[test]
    fn a_balanced_run_of_one_line_paints_where_it_did() {
        let one = "buri-scene 1\nviewport 200 40\ne 0 width:180px;font-size:13px\nt 1 Ada\n";
        let two = "buri-scene 1\nviewport 200 40\n\
                   e 0 width:180px;font-size:13px;text-wrap:balance\nt 1 Ada\n";
        let render = |scene: &str| {
            render(&Request {
                scene,
                stylesheet: "",
                state: "rest",
                variables: "",
            })
            .unwrap()
        };
        assert_eq!(render(one), render(two));
    }

    /// A source the painter cannot read — an address is the common one, since
    /// nothing here fetches — is a framed grey box at the size the scene gave
    /// it. It used to be nothing at all: an image line carried no source, so a
    /// row of icons painted as blank page.
    #[test]
    fn a_source_the_painter_cannot_read_paints_a_placeholder() {
        let scene = "buri-scene 1\nviewport 8 8\n\
                     e 0 width:6px;height:6px\n\
                     e 1 image:https://example.com/logo.svg\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 0, 0), [153, 153, 153, 255]);
        assert_eq!(at(&image, 3 * S, 3 * S), [224, 224, 224, 255]);
        // The box the scene declared, and not a pixel past it.
        assert_eq!(at(&image, 6 * S, 6 * S), [255, 255, 255, 255]);
    }

    /// One base64 alphabet, one PNG reader, and the pixels come back where the
    /// layout put them.
    #[test]
    fn a_png_data_uri_paints_its_own_pixels() {
        let red = [255, 0, 0, 255];
        let blue = [0, 0, 255, 255];
        let mut pixels = Vec::new();
        pixels.extend_from_slice(&red);
        pixels.extend_from_slice(&blue);
        // The semicolon in the media type is escaped, as `describe` writes it.
        let source = format!(
            "data:image/png\\;base64,{}",
            to_base64(&encode(2, 1, &pixels))
        );
        let scene = format!("buri-scene 1\nviewport 8 8\ne 0 image:{source}\n");
        let image = render_ok(&scene, "", "rest");
        // Its own size, since nothing declared one.
        assert_eq!(at(&image, 0, 0), red);
        assert_eq!(at(&image, S, 0), blue);
        assert_eq!(at(&image, 0, S), [255, 255, 255, 255]);
    }

    /// The box wins over the pixels: a source that was read is scaled into
    /// whatever the layout gave it.
    #[test]
    fn a_picture_scales_to_the_box_the_layout_gave_it() {
        let mut pixels = Vec::new();
        pixels.extend_from_slice(&[255, 0, 0, 255]);
        pixels.extend_from_slice(&[0, 0, 255, 255]);
        let source = format!(
            "data:image/png\\;base64,{}",
            to_base64(&encode(2, 1, &pixels))
        );
        let scene =
            format!("buri-scene 1\nviewport 8 8\ne 0 width:8px;height:2px;image:{source}\n");
        let image = render_ok(&scene, "", "rest");
        assert_eq!(at(&image, 0, S), [255, 0, 0, 255]);
        assert_eq!(at(&image, 7 * S, S), [0, 0, 255, 255]);
    }

    /// A data URI is full of semicolons, and a semicolon separates two
    /// declarations. `describe` escapes both, and this is the other end of it.
    #[test]
    fn a_declaration_value_may_hold_an_escaped_semicolon() {
        let (classes, declarations) = parse_declarations(r"image:a\;b;width:4px").unwrap();
        assert!(classes.is_empty());
        assert_eq!(
            declarations,
            vec![
                ("image".to_string(), "a;b".to_string()),
                ("width".to_string(), "4px".to_string()),
            ]
        );
    }

    /// `position: fixed` is measured against the viewport, not against the box
    /// it was written in — a dock pinned to the bottom right belongs at the
    /// page's bottom right however deep in the tree it was declared.
    #[test]
    fn a_fixed_box_is_pinned_to_the_viewport() {
        let scene = "buri-scene 1\nviewport 10 10\n\
                     e 0 width:4px;height:4px\n\
                     e 1 position:fixed;inset-block-end:0px;inset-inline-end:0px;\
                     width:2px;height:2px;background-color:rgb(0,128,0)\n";
        let image = render_ok(scene, "", "rest");
        assert_eq!(at(&image, 9 * S, 9 * S), [0, 128, 0, 255]);
        assert_eq!(at(&image, 0, 0), [255, 255, 255, 255]);
    }

    /// buri#176: a pinned panel paints over the in-flow siblings written after
    /// its anchor, not under them. A browser paints a stacking context's
    /// positioned descendants after all its in-flow content (CSS 2.1 Appendix E
    /// step 8), so the absolute red panel — written inside an earlier anchor —
    /// covers the later in-flow blue box where the two overlap, whatever tree
    /// order they were written in.
    #[test]
    fn a_pinned_panel_paints_over_the_in_flow_box_written_after_it() {
        let scene = "buri-scene 1\nviewport 400 fit\n\
                     e 0\n\
                     e 1 position:relative\n\
                     e 2 position:absolute;inset-block-start:0px;\
                     background-color:rgb(255,0,0);width:200px;height:120px\n\
                     e 1 background-color:rgb(0,0,255);width:300px;height:60px\n";
        let image = render_ok(scene, "", "rest");
        // Where the panel and the box overlap, the panel is on top.
        assert_eq!(at(&image, 100 * S, 30 * S), [255, 0, 0, 255]);
        // And the box still paints where the panel does not reach it.
        assert_eq!(at(&image, 250 * S, 30 * S), [0, 0, 255, 255]);
    }

    /// It also leaves the flow where it was written: the box around it lays
    /// out as though the fixed child were not there.
    #[test]
    fn a_fixed_box_takes_no_room_where_it_was_written() {
        let without = "buri-scene 1\nviewport 10 10\n\
                       e 0 background-color:rgb(255,0,0)\n\
                       t 1 x\n";
        let with = "buri-scene 1\nviewport 10 10\n\
                    e 0 background-color:rgb(255,0,0)\n\
                    t 1 x\n\
                    e 1 position:fixed;width:2px;height:9px\n";
        let rows = |scene: &str| {
            let image = render_ok(scene, "", "rest");
            (0..10 * S)
                .filter(|&y| at(&image, 9 * S, y) == [255, 0, 0, 255])
                .count()
        };
        assert_eq!(rows(without), rows(with));
    }

    /// The base64 alphabet, written out for the two tests above. Nothing in the
    /// painter encodes one — a scene arrives with its sources already written.
    fn to_base64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let mut block = [0_u8; 3];
            if let Some(slot) = block.get_mut(..chunk.len()) {
                slot.copy_from_slice(chunk);
            }
            let n = (u32::from(block[0]) << 16) | (u32::from(block[1]) << 8) | u32::from(block[2]);
            for i in 0..4 {
                if i <= chunk.len() {
                    let sextet = (n >> (18 - 6 * i)) & 0x3f;
                    out.push(char::from(ALPHABET[sextet as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    #[test]
    fn a_class_comes_out_of_the_stylesheet() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:box\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n";
        let image = render_ok(scene, sheet, "rest");
        assert_eq!(at(&image, 0, 0), [0, 0, 255, 255]);
        assert_eq!(at(&image, 4 * S, 0), [255, 255, 255, 255]);
    }

    #[test]
    fn an_inline_declaration_beats_a_class() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:box;background-color:rgb(255,0,0)\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n";
        let image = render_ok(scene, sheet, "rest");
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn a_hover_rule_applies_only_in_the_hover_state() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:box hov\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .hov:hover{background-color:rgb(255,0,0)}\n";
        assert_eq!(at(&render_ok(scene, sheet, "rest"), 0, 0), [0, 0, 255, 255]);
        assert_eq!(
            at(&render_ok(scene, sheet, "hover"), 0, 0),
            [255, 0, 0, 255]
        );
    }

    #[test]
    fn a_picture_is_clipped_to_the_corner_its_radius_names() {
        // buri#123. A `Radius` on a picture rounds the picture, the way a
        // browser clips an `<img>`'s content to its own `border-radius` — the
        // whole of what makes an avatar round. One corner is enough: the other
        // three stay square.
        let scene = "buri-scene 1\nviewport 8 8\n\
                     e 0 width:8px;height:8px;\
                     border-start-start-radius:8px;image:/a.png\n";
        let picture = render_ok(scene, "", "rest");
        // The named corner is the page behind it; the opposite one is the
        // placeholder.
        assert_eq!(at(&picture, 0, 0), [255, 255, 255, 255]);
        assert_eq!(at(&picture, 7 * S, 7 * S), [153, 153, 153, 255]);
        // And with no radius at all every corner is the placeholder.
        let square = "buri-scene 1\nviewport 8 8\ne 0 width:8px;height:8px;image:/a.png\n";
        assert_eq!(
            at(&render_ok(square, "", "rest"), 0, 0),
            [153, 153, 153, 255]
        );
    }

    #[test]
    fn a_checked_rule_follows_the_box_that_answers_for_itself() {
        // buri#119. Two boxes, one on and one off, and a page can hold both:
        // the answer is the box's own rather than the request's, so a request
        // for `checked` still leaves the one that says `false` alone.
        let scene = "buri-scene 1\nviewport 6 6\n\
                     e 0 class:box tick;checked:true\n\
                     e 0 class:box tick;checked:false\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .tick:checked{background-color:rgb(255,0,0)}\n";
        for state in ["rest", "hover", "checked"] {
            let image = render_ok(scene, sheet, state);
            assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
            assert_eq!(at(&image, 0, 2 * S), [0, 0, 255, 255]);
        }
        // A box that declares nothing is one a browser never checks.
        let plain = "buri-scene 1\nviewport 6 4\ne 0 class:box tick\n";
        assert_eq!(at(&render_ok(plain, sheet, "rest"), 0, 0), [0, 0, 255, 255]);
        assert_eq!(
            at(&render_ok(plain, sheet, "checked"), 0, 0),
            [0, 0, 255, 255]
        );
    }

    #[test]
    fn a_focus_rule_follows_the_box_that_answers_for_itself() {
        // buri#262. A control bound to `hasFocus` says whether it has the
        // focus, so a page holds one that does and one that doesn't, and a
        // request for `focus` leaves the one that says `false` alone.
        let scene = "buri-scene 1\nviewport 6 6\n\
                     e 0 class:box ring;focused:true\n\
                     e 0 class:box ring;focused:false\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .ring:focus-visible{background-color:rgb(255,0,0)}\n";
        for state in ["rest", "hover", "focus"] {
            let image = render_ok(scene, sheet, state);
            assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
            assert_eq!(at(&image, 0, 2 * S), [0, 0, 255, 255]);
        }
        // One that may take the focus is the request's to decide, and one
        // that declares nothing is never focused.
        let open = "buri-scene 1\nviewport 6 4\ne 0 class:box ring;focused:open\n";
        assert_eq!(at(&render_ok(open, sheet, "rest"), 0, 0), [0, 0, 255, 255]);
        assert_eq!(at(&render_ok(open, sheet, "focus"), 0, 0), [255, 0, 0, 255]);
        let plain = "buri-scene 1\nviewport 6 4\ne 0 class:box ring\n";
        assert_eq!(
            at(&render_ok(plain, sheet, "focus"), 0, 0),
            [0, 0, 255, 255]
        );
    }

    #[test]
    fn a_disabled_rule_follows_the_box_that_answers_for_itself() {
        // buri#126. A control with a flag is disabled in every request when
        // the flag is set, a control with none is the request's to decide, and
        // a box that declares nothing is never disabled.
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:box off;disabled:true\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .off:disabled{background-color:rgb(255,0,0)}\n";
        assert_eq!(at(&render_ok(scene, sheet, "rest"), 0, 0), [255, 0, 0, 255]);
        let open = "buri-scene 1\nviewport 6 4\ne 0 class:box off;disabled:open\n";
        assert_eq!(at(&render_ok(open, sheet, "rest"), 0, 0), [0, 0, 255, 255]);
        assert_eq!(
            at(&render_ok(open, sheet, "disabled"), 0, 0),
            [255, 0, 0, 255]
        );
        let plain = "buri-scene 1\nviewport 6 4\ne 0 class:box off\n";
        assert_eq!(
            at(&render_ok(plain, sheet, "disabled"), 0, 0),
            [0, 0, 255, 255]
        );
    }

    #[test]
    fn a_focus_within_rule_reaches_only_a_box_with_a_focusable_inside() {
        let scene = "buri-scene 1\nviewport 6 6\n\
                     e 0 class:box ring\n\
                     e 1 class:inner;focused:open\n\
                     e 0 class:box ring\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .ring:focus-within{background-color:rgb(255,0,0)}\n";
        let image = render_ok(scene, sheet, "focus-within");
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 0, 2 * S), [0, 0, 255, 255]);
    }

    #[test]
    fn a_media_query_the_viewport_does_not_reach_does_not_apply() {
        let scene = "buri-scene 1\nviewport 100 4\ne 0 class:box md\n";
        let sheet = ".box{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     @media (min-width:48rem){\n.md{background-color:rgb(255,0,0)}\n}\n";
        // 100 px is under 48 rem, so the query loses.
        assert_eq!(at(&render_ok(scene, sheet, "rest"), 0, 0), [0, 0, 255, 255]);
        let wide = "buri-scene 1\nviewport 800 4\ne 0 class:box md\n";
        assert_eq!(at(&render_ok(wide, sheet, "rest"), 0, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn a_child_rule_lands_on_the_children_and_not_on_the_box_that_names_it() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:lay\ne 1 width:2px;height:2px\n";
        let sheet = ".lay{width:4px;height:2px;background-color:rgb(0,0,255)}\n\
                     .lay>*{background-color:rgb(255,0,0)}\n";
        let image = render_ok(scene, sheet, "rest");
        // The child took the rule; the box that carries the class did not.
        assert_eq!(at(&image, 0, 0), [255, 0, 0, 255]);
        assert_eq!(at(&image, 3 * S, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn a_descendant_rule_that_is_not_the_child_one_is_still_skipped() {
        let scene = "buri-scene 1\nviewport 6 4\ne 0 class:lay\ne 1 width:4px;height:2px\n";
        let sheet = ".lay p{background-color:rgb(255,0,0)}\n\
                     .lay *{background-color:rgb(0,255,0)}\n\
                     .lay>p{background-color:rgb(0,0,255)}\n";
        assert_eq!(
            at(&render_ok(scene, sheet, "rest"), 0, 0),
            [255, 255, 255, 255]
        );
    }

    /// buri#77: `.lay-layers{display:grid}` with `.lay-layers>*{grid-area:1/1}`
    /// beside it is how `Layout(.Layers)` is written, and the pair has to put
    /// every child in the same cell rather than in a column of its own rows.
    #[test]
    fn layered_children_share_one_cell() {
        let scene = "buri-scene 1\nviewport 40 20\n\
                     e 0 class:lay-layers;width:40px;height:20px\n\
                     e 1 width:30px;height:15px;background-color:rgb(200,40,40)\n\
                     e 1 width:20px;height:10px;background-color:rgb(40,150,40)\n\
                     e 1 width:10px;height:5px;background-color:rgb(40,40,200)\n";
        let sheet = ".lay-layers{display:grid}\n.lay-layers>*{grid-area:1/1}\n";
        let image = render_ok(scene, sheet, "rest");
        // One origin, and the order they were written in is the order they
        // stack in: the smallest is whole, the largest is only what shows.
        assert_eq!(at(&image, 0, 0), [40, 40, 200, 255]);
        assert_eq!(at(&image, 15 * S, 7 * S), [40, 150, 40, 255]);
        assert_eq!(at(&image, 25 * S, 12 * S), [200, 40, 40, 255]);
        // 15 tall, not 30: three boxes in one cell, never one under another.
        assert_eq!(at(&image, 0, 16 * S), [255, 255, 255, 255]);
    }

    /// buri#89: a snapshot of a password field used to hold the secret as
    /// ordinary text, so `buri test --update` wrote it into a file somebody
    /// commits.
    #[test]
    fn a_password_field_paints_bullets_and_never_the_value() {
        let field = |kind: &str, value: &str| {
            format!(
                "buri-scene 1\nviewport 80 24\n\
                 e 0 field:{kind};font-size:12px\n\
                 t 1 {value}\n"
            )
        };
        let secret = render_ok(&field("password", "Ada"), "", "rest");
        let bullets = render_ok(&field("text", "\u{2022}\u{2022}\u{2022}"), "", "rest");
        let clear = render_ok(&field("text", "Ada"), "", "rest");
        // What a browser draws for `<input type="password">`, one per character.
        assert_eq!(secret.rgba, bullets.rgba);
        // And not the secret: the two are different pictures, and the masked
        // one has ink in it, so "no glyph of Ada" is not "nothing at all".
        assert_ne!(secret.rgba, clear.rgba);
        assert!(inked_pixels(&secret) > 0, "the mask painted nothing");
    }

    /// The other half of the kind, and the only other one this sheet leaves
    /// visible: an `<input>` is one line whatever is typed into it, and a
    /// `textarea` is the one kind that wraps.
    #[test]
    fn only_a_multiline_field_wraps_its_value() {
        let field = |kind: &str| {
            format!(
                "buri-scene 1\nviewport 60 40\n\
                 e 0 field:{kind};width:40px;font-size:12px\n\
                 t 1 one two three four\n"
            )
        };
        let one_line = render_ok(&field("text"), "", "rest");
        let wrapped = render_ok(&field("multiline"), "", "rest");
        assert_ne!(one_line.rgba, wrapped.rgba);
        // The single line runs past the forty pixels the box was given; the
        // wrapped one does not reach the bottom of the viewport on one line.
        assert!(inked_pixels(&wrapped) > inked_pixels(&one_line));
    }

    /// buri#165: a single-line field centres its value down its box, the way a
    /// browser distributes an `<input>`'s content-box height above and below
    /// the editor — not flush against the top with all the leftover room below
    /// it. The box is 60 tall with a 20px line and no block padding, so a
    /// centred line has about 20px of daylight above its ink and about 20 below;
    /// a top-hugging one has a few pixels above and forty below.
    #[test]
    fn a_single_line_field_centres_its_value_down_its_box() {
        let scene = "buri-scene 1\nviewport 200 60\n\
                     e 0 field:text;width:200px;height:60px;\
                     background-color:rgb(255,255,255);color:rgb(0,0,0);\
                     font-size:14px;line-height:1.4285714285714286\n\
                     t 1 Email\n";
        let image = render_ok(scene, "", "rest");
        // No border and a white ground, so every non-white row is the value's
        // own ink.
        let rows: Vec<u32> = (0..image.height)
            .filter(|&y| (0..image.width).any(|x| inked(&image, x, y)))
            .collect();
        let (&top, &bottom) = (rows.first().unwrap(), rows.last().unwrap());
        let above = top;
        let below = image.height - 1 - bottom;
        // The line sits in the middle: the room above its ink and the room
        // below it are within a line of each other, where a top-hugging line
        // leaves tens of pixels between the two.
        let line = px(14.0 * 1.428_571_5 * DEVICE_SCALE) as u32;
        assert!(
            above.abs_diff(below) < line,
            "the field's value is not centred: {above} above the ink, {below} below"
        );
        // And it is nowhere near the top edge, which is where it used to hug.
        assert!(
            above > line,
            "the value hugs the top: only {above} above it"
        );
    }

    /// One slider, at a width and height a browser's own reset gives it.
    fn slider(bounds: &str) -> String {
        format!(
            "buri-scene 1\nviewport 200 40\n\
             e 0 field:range;range:{bounds};width:192px;height:16px;color:rgb(0,0,0)\n"
        )
    }

    /// Whether a pixel has anything but the page under it.
    fn inked(image: &Image, x: u32, y: u32) -> bool {
        at(image, x, y) != [255, 255, 255, 255]
    }

    /// buri#139: a range is a slider, and a slider is a track with a thumb on
    /// it at the value. Both are what the sheet's own reset paints in a
    /// browser, so the picture and the page agree.
    #[test]
    fn a_range_paints_a_track_and_a_thumb_where_the_value_is() {
        let low = render_ok(&slider("0.0 100.0 0"), "", "rest");
        let middle = render_ok(&slider("0.0 100.0 50"), "", "rest");
        let high = render_ok(&slider("0.0 100.0 100"), "", "rest");
        // The thumb travels, and never off either end: at the extremes its
        // centre is half a thumb inside the track, which is where a browser
        // stops it so a slider at nought is still a whole disc. Row two is
        // above the bar, so only the thumb can reach it.
        for (image, near, at_all) in [
            (&low, 8 * S, 96 * S),
            (&middle, 96 * S, 184 * S),
            (&high, 184 * S, 8 * S),
        ] {
            assert!(
                inked(image, near, 2 * S),
                "the thumb is not where the value is"
            );
            assert!(
                !inked(image, at_all, 2 * S),
                "the thumb is where the value is not"
            );
        }
        // The bar is a quarter of the sixteen pixels: along the filled run, well
        // clear of the thumb, one either side of the middle is ink and four is
        // not. Column forty is filled and thumb-free on the slider at a hundred.
        assert!(inked(&high, 40 * S, 6 * S) && inked(&high, 40 * S, 9 * S));
        assert!(!inked(&high, 40 * S, 5 * S) && !inked(&high, 40 * S, 10 * S));
    }

    /// buri#157: the track is two colours — the run up to the thumb is filled
    /// and the remainder is not — so a slider reads how far along it is beyond
    /// where its knob sits. With no `Background` the unfilled remainder is the
    /// page, so the filled length alone grows with the value.
    #[test]
    fn a_range_fills_the_track_up_to_the_thumb_and_no_further() {
        let low = render_ok(&slider("0.0 100.0 10"), "", "rest");
        let high = render_ok(&slider("0.0 100.0 90"), "", "rest");
        // A point well past the low slider's thumb but under the high one's:
        // filled for the slider at ninety, bare page for the one at ten. So the
        // two differ beyond the knob, which is the whole of the fix.
        assert!(
            !inked(&low, 150 * S, 8 * S),
            "the low slider's track is filled past its thumb"
        );
        assert!(
            inked(&high, 150 * S, 8 * S),
            "the high slider's track is not filled to its thumb"
        );
        // And both are filled at the very start, whatever the value.
        assert!(inked(&low, 2 * S, 8 * S) && inked(&high, 2 * S, 8 * S));
    }

    /// buri#157: a `Background` names the unfilled remainder of the track, so
    /// the part after the thumb is that colour rather than the fill's — the two
    /// halves a browser and every design system paint differently.
    #[test]
    fn a_range_paints_its_unfilled_track_in_the_background() {
        let scene = "buri-scene 1\nviewport 200 40\n\
             e 0 field:range;range:0.0 100.0 50;width:192px;height:16px;\
             color:rgb(0,0,0);background-color:rgb(200,30,30)\n";
        let image = render_ok(scene, "", "rest");
        // Before the thumb: the fill, in the foreground (near black).
        assert_eq!(at(&image, 4 * S, 8 * S), [0, 0, 0, 255]);
        // After the thumb: the unfilled track, in the background (red).
        assert_eq!(at(&image, 180 * S, 8 * S), [200, 30, 30, 255]);
    }

    /// HTML's own sanitization of a `value` attribute, which is what a browser
    /// applies to the same markup: a number outside the bounds is clamped into
    /// them, and text that is not a number is the middle.
    #[test]
    fn a_range_clamps_what_it_is_given_and_centres_what_it_cannot_read() {
        let under = render_ok(&slider("0.0 100.0 -40"), "", "rest");
        let over = render_ok(&slider("0.0 100.0 400"), "", "rest");
        let words = render_ok(&slider("0.0 100.0 loud"), "", "rest");
        assert_eq!(
            under.rgba,
            render_ok(&slider("0.0 100.0 0"), "", "rest").rgba
        );
        assert_eq!(
            over.rgba,
            render_ok(&slider("0.0 100.0 100"), "", "rest").rgba
        );
        assert_eq!(
            words.rgba,
            render_ok(&slider("0.0 100.0 50"), "", "rest").rgba
        );
        // The bounds are the program's, so the same fraction of a different
        // range is the same picture.
        let shifted = render_ok(&slider("-50.0 50.0 0"), "", "rest");
        assert_eq!(
            shifted.rgba,
            render_ok(&slider("0.0 100.0 50"), "", "rest").rgba
        );
    }

    /// Bounds the painter cannot read leave the box a box, which is the rule an
    /// unreadable image source and an unknown mark both follow.
    #[test]
    fn a_range_whose_bounds_are_not_numbers_paints_nothing_of_its_own() {
        let plain = "buri-scene 1\nviewport 200 40\n\
                     e 0 field:range;width:192px;height:16px;color:rgb(0,0,0)\n";
        let broken = render_ok(&slider("loud louder 3"), "", "rest");
        assert_eq!(broken.rgba, render_ok(plain, "", "rest").rgba);
        assert_eq!(inked_pixels(&broken), 0);
    }

    #[test]
    fn the_same_scene_renders_to_the_same_bytes_twice() {
        let scene = "buri-scene 1\nviewport 60 30\n\
                     e 0 padding:4px;background-color:rgba(20,30,40,0.5);border-radius:3px\n\
                     e 1 font-size:14px;font-weight:700\n\
                     t 2 Ada Lovelace\n";
        let request = Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables: "",
        };
        assert_eq!(render(&request).unwrap(), render(&request).unwrap());
    }

    #[test]
    fn the_png_header_is_the_one_a_reader_expects() {
        let png = encode(1, 1, &[1, 2, 3, 4]);
        assert_eq!(png.get(..8), Some(SIGNATURE.as_slice()));
        // Length 13, then `IHDR`, then 1x1, 8-bit, colour type 6.
        assert_eq!(
            png.get(8..16),
            Some([0, 0, 0, 13, b'I', b'H', b'D', b'R'].as_slice())
        );
        assert_eq!(
            png.get(16..29),
            Some([0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0].as_slice())
        );
        let end = [b'I', b'E', b'N', b'D', 174, 66, 96, 130];
        assert_eq!(png.get(png.len() - 8..), Some(end.as_slice()));
    }

    /// The two checksums, against values computed by hand rather than by the
    /// same code that writes them.
    #[test]
    fn the_checksums_are_the_ones_the_formats_specify() {
        // The CRC-32 of "IEND" with no data is the constant every PNG ends on.
        assert_eq!(crc32([b"IEND", &[]]), 0xae42_6082);
        // The `check` value every CRC-32 catalogue quotes for this polynomial.
        assert_eq!(crc32([b"12345", b"6789"]), 0xcbf4_3926);
        // Adler-32 of "Wikipedia" is the value RFC 1950 quotes.
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
        assert_eq!(adler32(&[]), 1);
        // And one worked out by hand: over "abc", `a` runs 1, 98, 196, 295 and
        // `b` is 98 + 196 + 295 = 589, so the answer is 589 << 16 | 295.
        assert_eq!(adler32(b"abc"), 0x024d_0127);
    }

    /// Adler-32 over inputs longer than a block, against the definition a byte
    /// at a time: every byte 255, which brings `b` closest to overflowing
    /// between remainders, and bytes that change.
    #[test]
    fn the_adler_checksum_of_long_input_is_the_one_a_byte_at_a_time_gives() {
        let by_definition = |data: &[u8]| {
            let (mut a, mut b) = (1_u32, 0_u32);
            for &byte in data {
                a = (a + u32::from(byte)) % 65521;
                b = (b + a) % 65521;
            }
            (b << 16) | a
        };
        let full = vec![255_u8; 5552 * 3 + 17];
        let mixed: Vec<u8> = (0..40_000_u32).map(|i| (i * 7919 % 251) as u8).collect();
        for data in [
            &full[..],
            &full[..5552],
            &full[..5553],
            &mixed[..],
            &mixed[..31],
        ] {
            assert_eq!(adler32(data), by_definition(data), "{} bytes", data.len());
        }
    }

    #[test]
    fn a_box_mean_multiplies_to_the_quotient_a_divide_gives() {
        for size in (1..5000_u32).chain([65535]) {
            let average = Average::of(size).unwrap();
            let half = size / 2;
            for q in [0, 1, 2, 127, 128, 254, 255] {
                for r in [0, 1, size / 2, size - 1] {
                    let sum = (q * size + r).saturating_sub(half);
                    if sum > 255 * size {
                        continue;
                    }
                    assert_eq!(
                        u32::from(average.of_sum(sum)),
                        (sum + half) / size,
                        "{size} {sum}"
                    );
                }
            }
            assert_eq!(average.of_sum(255 * size), 255, "{size}");
        }
        assert!(Average::of(65536).is_none());
    }

    #[test]
    fn each_row_filter_puts_its_row_back() {
        let previous: Vec<u8> = (0..24_u8).map(|i| i.wrapping_mul(17)).collect();
        let line: Vec<u8> = (0..24_u8)
            .map(|i| i.wrapping_mul(31).wrapping_add(7))
            .collect();
        for kind in 0..5_u8 {
            let mut filtered = vec![0_u8; line.len()];
            apply_filter(kind, &line, &previous, &mut filtered);
            image::unfilter(kind, &mut filtered, &previous, 4).unwrap();
            assert_eq!(filtered, line, "filter {kind} did not come back");
        }
    }

    #[test]
    fn a_row_filter_that_does_not_exist_is_refused() {
        let mut row = vec![0_u8; 4];
        assert!(image::unfilter(5, &mut row, &[0; 4], 4).is_err());
    }

    /// A row identical to the one above costs nothing under both `Up` and
    /// `Paeth`, so this is also the tie-break: the lower number wins.
    #[test]
    fn a_repeated_row_is_filtered_against_the_one_above_it() {
        let row: Vec<u8> = (0..40_u8).map(|i| i.wrapping_mul(23)).collect();
        let mut rgba = Vec::new();
        for _ in 0..4 {
            rgba.extend_from_slice(&row);
        }
        let raw = filter_rows(10, 4, &rgba);
        let stride = 41;
        assert_eq!(raw.get(stride), Some(&2));
        assert_eq!(raw.get(stride * 2), Some(&2));
        assert!(raw[stride + 1..stride * 2].iter().all(|&b| b == 0));
    }

    #[test]
    fn the_encoder_gives_back_the_pixels_it_was_given() {
        let flat = vec![255_u8; 32 * 24 * 4];
        let gradient: Vec<u8> = (0..32_u32 * 24)
            .flat_map(|i| {
                let x = (i % 32) as u8;
                let y = (i / 32) as u8;
                // The alpha channel is its own ramp, so a filter that only
                // suited the colour channels would show up here.
                [
                    x.wrapping_mul(8),
                    y.wrapping_mul(10),
                    128,
                    x.wrapping_add(y).wrapping_mul(3),
                ]
            })
            .collect();
        let noisy: Vec<u8> = (0..32_u64 * 24 * 4)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        for pixels in [flat, gradient, noisy] {
            let back = decode(&encode(32, 24, &pixels)).unwrap();
            assert_eq!((back.width, back.height), (32, 24));
            assert_eq!(back.rgba, pixels);
        }
    }

    #[test]
    fn two_encodes_of_the_same_pixels_are_the_same_bytes() {
        let pixels: Vec<u8> = (0..64_u32 * 64 * 4)
            .map(|i| ((i / 7) % 251) as u8)
            .collect();
        assert_eq!(encode(64, 64, &pixels), encode(64, 64, &pixels));
    }

    #[test]
    fn the_compressed_stream_is_one_final_fixed_huffman_block() {
        let raw = b"the same words the same words the same words".to_vec();
        let stream = deflate(&raw, 0);
        // RFC 1950's header check: the first two bytes, big-endian, divide by 31.
        assert_eq!(stream[0], 0x78);
        assert_eq!(u16::from_be_bytes([stream[0], stream[1]]) % 31, 0);
        // BFINAL then BTYPE, low bit first: 1, then 01, is `0b011`.
        assert_eq!(stream[2] & 0b111, 0b011);
        assert_eq!(&stream[stream.len() - 4..], adler32(&raw).to_be_bytes());
        assert_eq!(image::inflate(&stream).unwrap(), raw);
    }

    /// Repetition has to actually be spent: a run of one byte is a match, not
    /// four thousand literals.
    #[test]
    fn a_repetitive_stream_comes_out_far_smaller_than_it_went_in() {
        let raw = vec![7_u8; 4096];
        let stream = deflate(&raw, 0);
        assert!(
            stream.len() < 64,
            "4096 identical bytes became {} bytes",
            stream.len()
        );
        assert_eq!(image::inflate(&stream).unwrap(), raw);
    }

    /// The stored blocks this file used to write are still readable, so a
    /// golden recorded before the encoder changed still opens.
    #[test]
    fn a_stored_block_still_inflates() {
        let body = b"stored, uncompressed, and final";
        let len = u16::try_from(body.len()).unwrap();
        let mut stream = vec![0x78, 0x01, 1];
        stream.extend_from_slice(&len.to_le_bytes());
        stream.extend_from_slice(&(!len).to_le_bytes());
        stream.extend_from_slice(body);
        stream.extend_from_slice(&adler32(body).to_be_bytes());
        assert_eq!(image::inflate(&stream).unwrap(), body);
    }

    #[test]
    fn the_png_round_trips_through_the_reader() {
        let rgba: Vec<u8> = (0..2 * 3 * 4).map(|i| (i * 7 % 251) as u8).collect();
        let image = decode(&encode(2, 3, &rgba)).unwrap();
        assert_eq!((image.width, image.height), (2, 3));
        assert_eq!(image.rgba, rgba);
    }

    #[test]
    fn a_png_larger_than_one_deflate_block_still_round_trips() {
        // 200 x 100 x 4 plus the filter bytes is over 65 535, so the encoder
        // writes more than one stored block.
        let rgba: Vec<u8> = (0..200 * 100 * 4).map(|i| (i % 256) as u8).collect();
        let image = decode(&encode(200, 100, &rgba)).unwrap();
        assert_eq!(image.rgba, rgba);
    }

    #[test]
    fn something_that_is_not_a_png_is_refused() {
        let error = decode(b"not a png at all").unwrap_err();
        assert!(error.contains("signature"), "{error}");
    }

    /// A golden is a file on a disk somebody's editor, archiver or version
    /// control has had its hands on, so half a PNG is a thing a comparison
    /// meets. Every prefix of one comes back as a sentence or as a picture,
    /// never as a panic and never as "these two are equal" — which is the one
    /// wrong answer a snapshot suite could not see.
    #[test]
    fn a_golden_cut_short_is_never_equal_to_the_whole_one() {
        let whole = render(&Request {
            scene: "buri-scene 1\nviewport 24 16\ne 0 background-color:rgb(9,9,9)\n",
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap();
        // Every prefix, so no chunk boundary is the only one that was tried.
        for cut in 0..whole.len() {
            match diff(&whole[..cut], &whole) {
                // Refused, and the sentence names what could not be read.
                Err(error) => assert!(error.starts_with("the PNG"), "{cut} bytes: {error}"),
                // Or read, which one prefix is: a file cut just before its
                // `IEND` holds every pixel. It still fails the comparison,
                // because byte equality decides and these are not the same
                // bytes.
                Ok(Some(_)) => {}
                Ok(None) => panic!("a golden cut to {cut} bytes compared equal"),
            }
        }
    }

    /// And a golden the same length as the one that was written, with one byte
    /// of its compressed image changed: either the stream no longer reads, or
    /// it reads and the pictures differ. What it may not be is equal.
    #[test]
    fn a_golden_with_a_byte_changed_is_never_equal() {
        let whole = render(&Request {
            scene: "buri-scene 1\nviewport 24 16\ne 0 background-color:rgb(9,9,9)\n",
            stylesheet: "",
            state: "rest",
            variables: "",
        })
        .unwrap();
        for at in 0..whole.len() {
            let mut broken = whole.clone();
            broken[at] ^= 0xff;
            match diff(&broken, &whole) {
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => panic!("byte {at} changed and the two pictures compared equal"),
            }
        }
    }

    #[test]
    fn diff_answers_nothing_when_the_bytes_are_equal() {
        let png = encode(1, 1, &[1, 2, 3, 4]);
        assert_eq!(diff(&png, &png).unwrap(), None);
    }

    #[test]
    fn diff_paints_magenta_where_two_images_disagree() {
        let golden = encode(2, 1, &[255, 255, 255, 255, 10, 20, 30, 255]);
        let actual = encode(2, 1, &[255, 255, 255, 255, 40, 50, 60, 255]);
        let out = diff(&golden, &actual).unwrap().unwrap();
        let image = decode(&out).unwrap();
        assert_eq!(image.pixel(1, 0), Some([255, 0, 255, 255]));
        // The matching pixel is grey and lighter than the golden's white.
        let [r, g, b, a] = image.pixel(0, 0).unwrap();
        assert_eq!((r, g, b, a), (255, 255, 255, 255));
    }

    /// The diff of a golden one row shorter and one column narrower than the
    /// fresh picture: magenta down the extra column and across the extra row,
    /// and every pixel the two share decided pixel by pixel.
    #[test]
    fn diff_paints_magenta_down_and_across_what_only_one_image_has() {
        let grey = |v: u8| [v, v, v, 255];
        let golden = encode(2, 1, &[grey(0), grey(9)].concat());
        let actual = encode(
            3,
            2,
            &[grey(0), grey(8), grey(0), grey(0), grey(0), grey(0)].concat(),
        );
        let image = decode(&diff(&golden, &actual).unwrap().unwrap()).unwrap();
        assert_eq!((image.width, image.height), (3, 2));
        let magenta = Some([255, 0, 255, 255]);
        assert_eq!(image.pixel(0, 0), Some(faded(grey(0))));
        for (x, y) in [(1, 0), (2, 0), (0, 1), (1, 1), (2, 1)] {
            assert_eq!(image.pixel(x, y), magenta, "({x}, {y})");
        }
    }

    #[test]
    fn diff_paints_magenta_where_only_one_image_has_a_pixel() {
        let golden = encode(1, 1, &[0, 0, 0, 255]);
        let actual = encode(2, 1, &[0, 0, 0, 255, 0, 0, 0, 255]);
        let image = decode(&diff(&golden, &actual).unwrap().unwrap()).unwrap();
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.pixel(1, 0), Some([255, 0, 255, 255]));
    }

    /// A golden as tall as the tallest page the painter will paint — well
    /// past the eight-thousand-device-pixel limit an earlier decoder stopped
    /// at — is still read back and diffed, so a change to a tall snapshot is
    /// shown as a picture rather than refused with "larger than this painter
    /// reads" (#184). The record side and the read side are held to the same
    /// limit, so a golden is never paintable but un-diffable.
    #[test]
    fn a_golden_as_tall_as_the_painter_paints_is_still_diffed() {
        let tall = MAX_VIEWPORT * DEVICE_SCALE as u32;
        let width = 2_u32;
        let rows = vec![0_u8; (width * tall * 4) as usize];
        let golden = encode(width, tall, &rows);
        // It decodes rather than answering "larger than this painter reads".
        let back = decode(&golden).unwrap();
        assert_eq!((back.width, back.height), (width, tall));
        // And a change to it produces a diff picture, not a read failure.
        let mut moved = rows.clone();
        moved[0] = 255;
        let changed = encode(width, tall, &moved);
        assert!(
            matches!(diff(&golden, &changed), Ok(Some(_))),
            "a change to a golden the painter can paint must be diffable"
        );
    }

    #[test]
    fn a_matching_pixel_is_greyed_and_lightened() {
        assert_eq!(faded([255, 0, 0, 255]), [154, 154, 154, 255]);
        assert_eq!(faded([0, 0, 0, 255]), [128, 128, 128, 255]);
    }

    #[test]
    fn the_rounding_policy_sends_a_half_upward() {
        assert_eq!(px(0.5), 1);
        assert_eq!(px(-0.5), 0);
        assert_eq!(px(1.4999), 1);
        assert_eq!(px(f32::NAN), 0);
    }

    #[test]
    fn a_rem_is_sixteen_pixels() {
        assert_eq!(length("1rem", 16.0), Some(Len::Px(16.0)));
        assert_eq!(length("8px", 16.0), Some(Len::Px(8.0)));
        assert_eq!(length("50%", 16.0), Some(Len::Percent(50.0)));
        assert_eq!(length("auto", 16.0), Some(Len::Auto));
    }

    #[test]
    fn an_unresolved_token_is_transparent_behind_and_inherited_in_front() {
        let scene = "buri-scene 1\nviewport 4 2\n\
                     e 0 color:rgb(1,2,3)\n\
                     e 1 background-color:var(--x);color:var(--y);width:4px;height:2px\n";
        let scene = Scene::parse(scene).unwrap();
        let styles = resolve(&scene, &[], State::Rest, &[], None);
        assert_eq!(styles.get(1).map(|s| s.background), Some(Rgba::CLEAR));
        assert_eq!(styles.get(1).map(|s| s.colour.r), Some(1));
    }

    /// A scene with a run of text on it, rendered under the theme string a
    /// snapshot installs.
    fn themed(scene: &str, variables: &str) -> Image {
        let png = render(&Request {
            scene,
            stylesheet: "",
            state: "rest",
            variables,
        })
        .unwrap();
        decode(&png).unwrap()
    }

    /// The brightest and the darkest red channel anywhere in the image — enough
    /// to tell a near-white ink on a near-black ground from the reverse.
    fn brightness_span(image: &Image) -> (u8, u8) {
        let reds = image.rgba.as_chunks::<4>().0.iter().map(|p| p[0]);
        (reds.clone().max().unwrap_or(0), reds.min().unwrap_or(255))
    }

    /// buri#155: a `ui/theme.page` theme's `body{...}` block paints the canvas
    /// and seeds the text colour, where the snapshot used to ignore it and paint
    /// black text on a white canvas whatever the page theme said.
    #[test]
    fn a_page_theme_paints_its_ground_and_seeds_the_ink() {
        let scene = "buri-scene 1\nviewport 40 20\n\
                     e 0 font-size:12px\n\
                     t 1 hi\n";
        let plain = themed(scene, "");
        let dark = themed(
            scene,
            "body{background-color:rgb(10,10,10);color:rgb(250,250,250)}\n",
        );
        // The page theme changed the picture, where before it changed nothing.
        assert_ne!(plain.rgba, dark.rgba);
        // The canvas is the page's near-black ground, read at a corner the text
        // does not reach.
        assert_eq!(at(&dark, 0, 0), [10, 10, 10, 255]);
        // And the text is the page's near-white ink: the brightest pixel is the
        // ink and the darkest is the ground, which is the reverse of the plain
        // snapshot — black ink on a white canvas.
        let (brightest, darkest) = brightness_span(&dark);
        assert!(
            brightest > 200 && darkest < 40,
            "dark page: {brightest} over {darkest}"
        );
        assert_eq!(at(&plain, 0, 0), [255, 255, 255, 255]);
        let (plain_brightest, plain_darkest) = brightness_span(&plain);
        assert!(
            plain_brightest > 200 && plain_darkest < 40,
            "plain: {plain_brightest} over {plain_darkest}"
        );
    }

    /// buri#162: a `flex-direction:column;flex-wrap:wrap` box wraps into two
    /// side-by-side tracks only when its height is *definite* — a browser keeps
    /// a grown or content-sized column's height indefinite and lays its children
    /// out in one track. The painter lays a page out against a settled height,
    /// so a field's `<label>` grown by the label reset used to resolve to a
    /// definite figure smaller than its content and wrap where Chrome shows one
    /// column. So a column's own style wraps it only when it sets a pixel
    /// height or maximum height ([`wrap_columns`] wraps one whose parent makes
    /// its height definite); a row wraps as it always did — what a label's flow
    /// is there for.
    #[test]
    fn a_wrapping_column_wraps_only_with_a_height_of_its_own() {
        let mut base = Computed::root();
        base.wrap = true;

        // A wrapping column with no height of its own does not wrap: its grown
        // or content height is indefinite, so its children stay in one track.
        let mut auto_column = base.clone();
        auto_column.column = true;
        assert_eq!(taffy_style(&auto_column).flex_wrap, FlexWrap::NoWrap);

        // A wrapping column given a pixel height does wrap, the way a browser
        // wraps one whose height is definite.
        let mut sized_column = base.clone();
        sized_column.column = true;
        sized_column.size[1] = Len::Px(40.0);
        assert_eq!(taffy_style(&sized_column).flex_wrap, FlexWrap::Wrap);

        // So does one given a pixel maximum height, which it breaks against.
        let mut capped_column = base.clone();
        capped_column.column = true;
        capped_column.max[1] = Len::Px(40.0);
        assert_eq!(taffy_style(&capped_column).flex_wrap, FlexWrap::Wrap);

        // A wrapping row wraps whatever its height — a wide control below its
        // words is what a label's flow is for.
        let mut row = base;
        row.column = false;
        assert_eq!(taffy_style(&row).flex_wrap, FlexWrap::Wrap);
    }

    /// An element that names its own `color` still wins over the page theme's
    /// ink, and a `background-color` token the page's ground reads resolves.
    #[test]
    fn a_page_theme_is_the_default_and_a_token_ground_resolves() {
        let scene = "buri-scene 1\nviewport 40 20\n\
                     e 0 color:rgb(200,0,0);font-size:12px\n\
                     t 1 hi\n";
        // The page ground is a token the theme's `:root` block binds.
        let variables = ":root{--page-bg:rgb(0,0,40)}\n\
                         body{background-color:var(--page-bg);color:rgb(250,250,250)}\n";
        let image = themed(scene, variables);
        // The ground followed the token to near-black-blue.
        assert_eq!(at(&image, 0, 0), [0, 0, 40, 255]);
        // The run kept its own red, not the page ink: some pixel is strongly
        // red and weakly blue.
        let reddest = image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[0] > 150 && p[1] < 80 && p[2] < 80);
        assert!(
            reddest,
            "the element's own colour did not win over the page ink"
        );
    }

    #[test]
    fn the_escapes_are_the_three_the_format_has() {
        assert_eq!(unescape(r"a\nb\\c\rd"), "a\nb\\c\rd");
        assert_eq!(unescape(r"a\qb"), r"a\qb");
    }

    #[test]
    fn a_selector_with_a_suffix_or_an_unknown_pseudo_is_not_a_rule() {
        assert_eq!(
            parse_selector(".p-8"),
            Some(("p-8".to_string(), None, false))
        );
        assert_eq!(
            parse_selector(".p-8:hover"),
            Some(("p-8".to_string(), Some(State::Hover), false))
        );
        let escaped = Some(("hover:bg".to_string(), Some(State::Hover), false));
        assert_eq!(parse_selector(r".hover\:bg:hover"), escaped);
        // The one rule about descendants the sheet writes, with and without
        // the spaces CSS allows around the combinator.
        assert_eq!(
            parse_selector(".lay>*"),
            Some(("lay".to_string(), None, true))
        );
        assert_eq!(
            parse_selector(".lay > *"),
            Some(("lay".to_string(), None, true))
        );
        assert_eq!(
            parse_selector(".lay:hover>*"),
            Some(("lay".to_string(), Some(State::Hover), true))
        );
        // A descendant, and a named child, are neither.
        assert_eq!(parse_selector(".lay *"), None);
        assert_eq!(parse_selector(".lay>p"), None);
        assert_eq!(parse_selector(".p-8:first-child"), None);
        assert_eq!(parse_selector("p-8"), None);
    }

    /// Three cells of one row, each painting its run of text in its own
    /// background colour, so the cell is a solid block and a colour boundary
    /// along a row is a track edge rather than a claim about a number.
    ///
    /// The sentence is far wider than any of the shares below, which is the
    /// whole question: a track's share is what it gets, not what its text
    /// would rather have.
    fn three_cells(columns: &str) -> String {
        let cell = |colour: &str| {
            format!(
                "e 1 background-color:{colour};color:{colour}\n\
                 t 2 a sentence far too long to sit on one line of a third of this page\n"
            )
        };
        format!(
            "buri-scene 1\nviewport 800 60\ne 0 display:grid;grid-template-columns:{columns}\n{}{}{}",
            cell("rgb(255,0,0)"),
            cell("rgb(0,255,0)"),
            cell("rgb(0,0,255)")
        )
    }

    /// What a browser reads off `face` to size a field, per em: the OS/2 table's
    /// average character width and the width of the head table's glyph box.
    /// `None` for a face missing either table.
    fn char_widths(face: &[u8]) -> Option<[f32; 3]> {
        let u16_at = |at: usize| Some(u16::from_be_bytes(face.get(at..at + 2)?.try_into().ok()?));
        let i16_at = |at: usize| Some(i16::from_be_bytes(face.get(at..at + 2)?.try_into().ok()?));
        let table = |tag: &[u8]| {
            (0..usize::from(u16_at(4)?)).find_map(|i| {
                let record = face.get(12 + 16 * i..28 + 16 * i)?;
                let offset = u32::from_be_bytes(record.get(8..12)?.try_into().ok()?);
                (record.get(..4)? == tag).then(|| usize::try_from(offset).ok())?
            })
        };
        let head = table(b"head")?;
        let units = f32::from(u16_at(head + 18)?);
        let glyph_box = f32::from(i16_at(head + 40)?) - f32::from(i16_at(head + 36)?);
        let average = f32::from(i16_at(table(b"OS/2")? + 2)?);
        Some([average, glyph_box, units])
    }

    /// The figures [`editor_size`] sizes a field by are the bundled faces' own.
    #[test]
    fn a_field_is_sized_by_its_face_s_own_figures() {
        assert_eq!(char_widths(REGULAR), Some(REGULAR_WIDTHS));
        assert_eq!(char_widths(BOLD), Some(BOLD_WIDTHS));
        assert_eq!(char_widths(ITALIC), Some(ITALIC_WIDTHS));
        assert_eq!(char_widths(MONO), Some(MONO_WIDTHS));
    }

    /// A face's `hhea` ascender, descender as a depth, and line gap, and its
    /// units per em, and whether its `OS/2` table sets `USE_TYPO_METRICS`.
    fn line_figures(face: &[u8]) -> Option<([f32; 4], bool)> {
        let u16_at = |at: usize| Some(u16::from_be_bytes(face.get(at..at + 2)?.try_into().ok()?));
        let i16_at = |at: usize| Some(i16::from_be_bytes(face.get(at..at + 2)?.try_into().ok()?));
        let table = |tag: &[u8]| {
            (0..usize::from(u16_at(4)?)).find_map(|i| {
                let record = face.get(12 + 16 * i..28 + 16 * i)?;
                let offset = u32::from_be_bytes(record.get(8..12)?.try_into().ok()?);
                (record.get(..4)? == tag).then(|| usize::try_from(offset).ok())?
            })
        };
        let units = f32::from(u16_at(table(b"head")? + 18)?);
        let hhea = table(b"hhea")?;
        let figures = [
            f32::from(i16_at(hhea + 4)?),
            -f32::from(i16_at(hhea + 6)?),
            f32::from(i16_at(hhea + 8)?),
            units,
        ];
        let typo = u16_at(table(b"OS/2")? + 62)? & 0x80 != 0;
        Some((figures, typo))
    }

    /// The figures [`normal_line`] sets a field's editor by are the bundled
    /// faces' own, and none of them asks for its typographic ones instead.
    #[test]
    fn a_normal_line_is_the_face_s_own() {
        for face in [REGULAR, BOLD, ITALIC] {
            assert_eq!(line_figures(face), Some((ROBOTO_LINE, false)));
        }
        assert_eq!(line_figures(MONO), Some((MONO_LINE, false)));
    }

    /// Along row `y`: the x each new colour starts at, and the colour.
    fn bands(image: &Image, y: u32) -> Vec<(u32, [u8; 4])> {
        let mut out: Vec<(u32, [u8; 4])> = Vec::new();
        for x in 0..image.width {
            let pixel = at(image, x, y);
            if out.last().is_none_or(|&(_, last)| last != pixel) {
                out.push((x, pixel));
            }
        }
        out
    }

    /// `<n>fr` is a share of the room the other tracks left, the way a browser
    /// divides one: the `80px` track takes its 80 out of the 800 first, and the
    /// remaining 720 goes one part to two, so the edges are at 80 and 320.
    ///
    /// The same three cells under `auto` are sized by what is in them instead,
    /// which is a different picture — and a painter that read every `fr` as an
    /// `auto` painted the two byte for byte.
    #[test]
    fn a_fraction_track_divides_the_room_the_other_tracks_left() {
        const RED: [u8; 4] = [255, 0, 0, 255];
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        const BLUE: [u8; 4] = [0, 0, 255, 255];

        let after_a_fixed_track = render_ok(&three_cells("80px 1fr 2fr"), "", "rest");
        assert_eq!(
            bands(&after_a_fixed_track, S),
            [(0, RED), (80 * S, GREEN), (320 * S, BLUE)]
        );

        // Nothing taken out first, so the two tracks are a third and two
        // thirds of the whole page. The third cell wraps onto a row of its own
        // and is nothing to do with the row read here.
        let whole_page = render_ok(&three_cells("1fr 2fr"), "", "rest");
        assert_eq!(bands(&whole_page, S), [(0, RED), (267 * S, GREEN)]);

        // The `auto` twin of the line above: the same two cells, sized by what
        // is in them rather than by a share, which puts the edge in the middle
        // instead. A painter that read every `fr` as an `auto` painted these
        // two byte for byte.
        let content_sized = render_ok(&three_cells("auto auto"), "", "rest");
        assert_eq!(bands(&content_sized, S), [(0, RED), (400 * S, GREEN)]);
    }

    /// A table narrower than its content grows each column from its
    /// min-content width towards its max-content width by the same fraction,
    /// as Chromium does. Each box wraps two blocks: the red column is 100 to
    /// 200 wide and the green 50 to 100, so 225 of room is halfway, 150 and 75.
    #[test]
    fn a_narrow_table_grows_each_column_halfway_to_its_content() {
        const RED: [u8; 4] = [255, 0, 0, 255];
        const GREEN: [u8; 4] = [0, 255, 0, 255];
        let column = |colour: &str, block: u32| {
            let block = format!("e 4 width:{block}px;height:10px\n");
            format!(
                "e 2 background-color:{colour}\n\
                 e 3 display:flex;flex-direction:row;flex-wrap:wrap\n{block}{block}"
            )
        };
        let scene = format!(
            "buri-scene 1\nviewport 800 fit\ne 0 role:table;width:225px\ne 1 role:table-row\n{}{}",
            column("rgb(255,0,0)", 100),
            column("rgb(0,255,0)", 50),
        );
        let image = render_ok(&scene, "", "rest");
        assert_eq!(
            bands(&image, S),
            [(0, RED), (150 * S, GREEN), (225 * S, [255, 255, 255, 255])]
        );
    }
}
