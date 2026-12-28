//! The source formatter.
//!
//! No options and no configuration file: a formatter with options is a
//! formatter whose output is a repository decision. It re-prints the parsed
//! tree, keeping doc comments and ordinary comments with the declaration
//! beneath them.
//!
//! # Layout that is not a function of the width
//!
//! Almost every break below is decided by whether what is left of the line can
//! hold what comes next. Two shapes are not, and they are the declarations of
//! the two types a reader scans to learn what the program is made of:
//!
//!   * A **struct** declaration with a braced field list puts every field on
//!     its own line, with a trailing comma, however short the whole would be.
//!   * An **enum** declaration puts every variant on its own line, with a
//!     trailing comma, the same way.
//!
//! One field or one variant breaks exactly like ten: `enum E { A }` comes back
//! as `enum E {` / `A,` / `}`. The only body that stays on the head line is the
//! empty one — `struct S {}` and `enum E {}` — which has no member to give a
//! line to and no list to put a trailing comma on. A **tuple** struct has no
//! braced field list at all and is untouched: `struct Meters(F64);`.
//!
//! Struct *literals* and match arms are expressions and are not this; they
//! break on the width like everything else. The rule is in `record`, which the
//! two declaration printers are the only callers of.
//!
//! # The document algebra
//!
//! Layout is not decided while printing. The tree is first converted to a
//! `Doc` — Wadler's *A prettier printer*, in the form Prettier generalized it
//! — and a second pass lays that out. Nothing measures by rendering a string
//! and looking at it, and nothing writes output it may have to take back.
//!
//! The paper is Philip Wadler's *A prettier printer* (1998), linked from
//! `reference/README.md`.
//!
//! Wadler's algebra, with his names in brackets:
//!
//! | `Doc`                | paper            | meaning |
//! |----------------------|------------------|---------|
//! | `Text`               | `text`           | a string, never containing a newline |
//! | `Concat`             | `<>`             | one after another |
//! | `Line`               | `line`           | a space when flat, a newline when broken |
//! | `SoftLine`           | —                | nothing when flat, a newline when broken |
//! | `HardLine`           | —                | always a newline |
//! | `Nest`               | `nest`           | one more level of indent, `INDENT` spaces |
//! | `Group`              | `group`          | flat if it fits on what is left of the line, else broken |
//!
//! Wadler's `group` is `flatten x <|> x`, and his `best`/`fits` choose between
//! them with one line of lookahead. That is what `render` and `fits` below are.
//! `SoftLine` and `HardLine` are the two `line` variants every implementation
//! adds; `HardLine` is what makes a group *unconditionally* broken, which the
//! paper gets from never putting a `line` in a group at all.
//!
//! Four extensions, all of them Prettier's, because the shapes this formatter
//! already committed to cannot be written in the core algebra:
//!
//! | `Doc`            | why |
//! |------------------|-----|
//! | `Fill`           | a list that reads *across*: break only where the next item will not fit. The clause of an import and the list of a `derive` are filled, because a name in one is not an element of anything; every other list is one item to a line. |
//! | `IfBreak`        | text that exists only in one of the two modes — the trailing comma a broken list gets and a flat one must not have. |
//! | `BreakParent`    | "whatever encloses this cannot be flat". A comment carries one, which is how a comment anywhere inside a construct stops it collapsing onto a line that has nowhere to put the comment. |
//! | `Blank`          | a line break with an empty line above it — at most one, and never directly under an opening brace. The paragraph breaks somebody typed are the one part of the layout that is *not* a function of the width, and this is where they live. |
//! | `Alt`            | Prettier's `conditionalGroup`: candidate layouts in order of preference. The first — "all of it on one line" — is measured strictly, so a forced break anywhere inside rules it out; every later one has already chosen where it breaks, and is measured by its *first line*. Two shapes need it, and neither is expressible with `group` alone, because both want one part of a construct to break while a part enclosing it stays flat. |
//!
//! `Alt` earns its place twice. A call whose last argument is a lambda or a
//! literal hugs — `b.mapCtx(ctx, fn(c, x) => {` … `}).join(ctx, "")` — which
//! asks the argument list to stay flat *while the argument inside it breaks*.
//! And a chain of method calls breaks at the dots with the first call left on
//! the base line, which is a different shape from the same doc broken, not a
//! flatter one. Both are Prettier's own uses of `conditionalGroup`.
//!
//! Break propagation is Prettier's `propagateBreaks`, computed on the way up:
//! `group` records whether its contents force a break, so `fits` never has to
//! look inside a group twice. An `Alt` propagates its *first* candidate's
//! breaks and no other's — if even the one-line candidate must break, so must
//! everything containing it, and which of the rest wins is not known until the
//! layout pass. `IfBreak` propagates neither branch, because both of them are
//! conditional on the answer the propagation is trying to compute.

use crate::compiler::standard_library;
use crate::diagnostics::{Diagnostic, FileId, Span};
use crate::parsing::flat::{
    ArmData, BlockId, CtxBindData, CtxBodyId, ExprId, ExprView, FieldPatData, InitData, Kind,
    LambdaParamData, List, Location, PartView, PatId, PatView, StmtKind, Tree, TypeId, TypeView,
};
use crate::parsing::lexer::{Comment, TokenKind};
use crate::parsing::parser::Kept;
use crate::parsing::tree::*;
use std::fmt::Write as _;

pub(crate) const WIDTH: usize = 88;

/// One level of indentation. Every indent in the output is a multiple of it,
/// and nothing else in this file knows a number of spaces.
pub(crate) const INDENT: usize = 4;

/// One file's canonical form, and what the parser could not read in it.
pub struct Formatted {
    /// The text `buri format` would write.
    pub text: String,
    /// The declarations that did not parse, as byte ranges into [`text`], each
    /// printed exactly as it was written.
    ///
    /// [`text`]: Formatted::text
    pub regions: Vec<(usize, usize)>,
}

/// The declarations of `text` the parser could not read, as byte ranges.
///
/// A declaration holding a parse error is the unit the formatter refuses at:
/// what it understood it lays out, and the rest it prints as it was written.
/// The range is the whole declaration rather than the token that went wrong,
/// because a recovered tree says where a mistake was and not what the author
/// meant by the text around it.
pub fn broken_regions(text: &str) -> Vec<(usize, usize)> {
    broken_regions_in(text, Dialect::Source)
}

/// The same, for text read as `dialect`.
pub fn broken_regions_in(text: &str, dialect: Dialect) -> Vec<(usize, usize)> {
    let (parsed, _) = read(text, dialect);
    regions(&parsed, text)
        .into_iter()
        .map(|s| (s.start as usize, s.end as usize))
        .collect()
}

/// Which of the two things a file is, which is the whole of what the formatter
/// needs to know about a file's role.
///
/// A `fn` with no body is a syntax error in source and is the *point* of a
/// standard-library module: the operations the backend supplies are declared
/// for their signatures and implemented in the runtime. The printer has always
/// known how to lay one out — `signature_doc` takes the `;` — and only the
/// parser had to be told, so this is the one bit that says which.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    /// A file somebody writes in a repository. Every `fn` has a body.
    Source,
    /// A module of signatures: `core/*`, and a documented signature list.
    Std,
}

fn read(text: &str, dialect: Dialect) -> (crate::parsing::parser::Parsed, Kept<'_>) {
    crate::parsing::parser::parse_kept(text, FileId(0), dialect == Dialect::Std)
}

/// The same, over a parse already in hand.
fn regions(parsed: &crate::parsing::parser::Parsed, text: &str) -> Vec<Span> {
    if parsed.errors.is_empty() {
        return Vec::new();
    }
    let (items, skipped) = shape(parsed);
    let mut broken = skipped.clone();
    for e in parsed.errors.iter().filter(|e| !moved_up(e)) {
        if let Some(b) = holder(&items, &skipped, e).and_then(|i| broken.get_mut(i)) {
            *b = true;
        }
    }
    let next = items
        .iter()
        .skip(1)
        .map(|s| s.start as usize)
        .chain([text.len()]);
    items
        .iter()
        .zip(next)
        .zip(&broken)
        .filter(|(_, b)| **b)
        .map(|((s, next), _)| indented_tail(text, *s, next))
        .collect()
}

/// A declaration that did not parse, and the indented lines under it.
///
/// A body whose closer is missing ends, as far as the parser is concerned,
/// at the last token it read, and a comment the author indented inside it
/// is still inside it. So the region runs on over every line that starts
/// with a blank, up to the line that does not or the next declaration.
fn indented_tail(text: &str, at: Span, next: usize) -> Span {
    let mut end = at.end as usize;
    let mut line = end;
    while let Some(rest) = text.get(line..next).filter(|r| !r.is_empty()) {
        let stop = rest.find('\n').map_or(next, |n| line.saturating_add(n));
        let written = text.get(line..stop).unwrap_or("");
        if line != end && !written.starts_with([' ', '\t']) {
            break;
        }
        if !written.trim().is_empty() {
            end = stop;
        }
        line = stop.saturating_add(1);
    }
    Span::new(at.file, at.start as usize, end)
}

/// Every declaration's span, and whether the recovery skipped over it.
fn shape(parsed: &crate::parsing::parser::Parsed) -> (Vec<Span>, Vec<bool>) {
    parsed
        .module
        .items
        .iter()
        .map(|i| (i.span(), matches!(i, Item::Error(_))))
        .unzip()
}

/// The declaration a diagnostic is about.
///
/// A diagnostic that names a token nobody wrote is about the construct
/// *before* the point it names: that is where the token belongs, and the
/// construct that wanted it ends there. Every other diagnostic is about what
/// it points at.
///
/// The distinction only matters on a boundary, and on a boundary it decides
/// everything: a declaration the recovery skipped over begins at the very byte
/// the truncated declaration before it ends at, so both readings are available.
/// Only one of them survives the next run — once the two are printed with a
/// blank line between them the offsets no longer coincide — and a rule that
/// picked the other one would make the formatter disagree with itself.
fn holder(items: &[Span], skipped: &[bool], d: &Diagnostic) -> Option<usize> {
    let at = d.span.start;
    if names_a_missing_token(d.code.as_deref()) {
        return items
            .iter()
            .rposition(|s| s.start < at)
            .or_else(|| items.iter().position(|s| s.start == at));
    }
    items
        .iter()
        .zip(skipped)
        .position(|(s, u)| *u && s.start == at)
        .or_else(|| items.iter().position(|s| at >= s.start && at <= s.end))
        .or_else(|| items.iter().rposition(|s| s.end < at))
}

/// Whether a diagnostic names a token that is missing rather than one that is
/// there.
fn names_a_missing_token(code: Option<&str>) -> bool {
    matches!(
        code,
        Some("missing-arrow" | "missing-comma" | "missing-semicolon" | "unclosed-delimiter")
    )
}

/// Whether every parse error is about a declaration.
///
/// An error that is not is one nothing on the page accounts for, and a file
/// whose shape is unknown at the top level is one the formatter has nothing to
/// be sure of. It is refused whole, as before.
fn placed(parsed: &crate::parsing::parser::Parsed) -> bool {
    let (items, skipped) = shape(parsed);
    parsed
        .errors
        .iter()
        .all(|e| moved_up(e) || holder(&items, &skipped, e).is_some())
}

/// Whether a parse error is a `//!` written below a declaration, which the
/// printer fixes rather than leaves: it moves the line to the top of the file.
fn moved_up(e: &Diagnostic) -> bool {
    e.code.as_deref() == Some("module-doc-not-first")
}

/// What each region says, line by line with trailing spaces off — the form the
/// printer re-emits, so that comparing the two is comparing like with like.
fn region_text(text: &str, regions: &[Span]) -> Vec<String> {
    regions
        .iter()
        .map(|s| {
            let slice = text.get(s.start as usize..s.end as usize).unwrap_or("");
            slice
                .lines()
                .map(str::trim_end)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect()
}

/// The formatter without its safety check, for the toolchain's own tests.
pub fn source_unchecked(text: &str) -> String {
    let (parsed, kept) = read(text, Dialect::Source);
    let broken = regions(&parsed, text);
    let mut tv = Comments::read(text, kept, &parsed.module);
    render(
        &Build {
            tv: &mut tv,
            t: &parsed.module.tree,
            src: text,
            broken: &broken,
        }
        .module(&parsed.module),
    )
}

/// The canonical form of `text`, or `None` when there is none.
///
/// A declaration that did not parse is printed as it was written, so a file
/// being edited is still laid out — everything around the mistake is
/// formatted, and the mistake itself is left alone. `None` is left for the
/// file the formatter cannot vouch for at all: one whose errors it could not
/// attribute to a declaration, or whose own output failed the check below.
pub fn source(text: &str) -> Option<String> {
    source_with_regions(text).map(|f| f.text)
}

/// The canonical form of a **standard-library module**, where a `fn` may be
/// declared without a body.
///
/// The same formatter and the same layout; only the parser differs, and it
/// differs the way `parse_stdlib` differs from `parse`. Two callers need it and
/// neither is `buri format`: this repository's own `core/*` sources, which are
/// as much Buri as anything a user writes, and a ```buri sig fence, which is a
/// signature list for exactly the same reason.
pub fn std_source(text: &str) -> Option<String> {
    formatted(text, Dialect::Std).map(|f| f.text)
}

/// The same, and which declarations came back verbatim.
pub fn source_with_regions(text: &str) -> Option<Formatted> {
    formatted(text, Dialect::Source)
}

/// The canonical form of `text` read as `dialect`, and which declarations came
/// back verbatim.
pub fn formatted(text: &str, dialect: Dialect) -> Option<Formatted> {
    let (parsed, kept) = read(text, dialect);
    let broken = regions(&parsed, text);
    if !placed(&parsed) {
        return None;
    }
    // The comments the output must keep, read off the parse before the
    // printer takes them.
    let mut before = shapes_of(text, &kept, &parsed.module);
    let mut tv = Comments::read(text, kept, &parsed.module);
    let out = render(
        &Build {
            tv: &mut tv,
            t: &parsed.module.tree,
            src: text,
            broken: &broken,
        }
        .module(&parsed.module),
    );

    // A formatter that produces something that does not parse is worse than no
    // formatter, so the output is checked before it is offered. With a region
    // in it the output does not parse by construction, so the claim is the
    // stronger and honest one: it parses outside every region, and every
    // region is byte for byte what was written.
    //
    // A mistake inside a declaration makes that declaration a region, so the
    // comparison of regions is the whole check. The one kind it cannot see,
    // a mistake before every declaration, the output cannot hold: the input
    // was refused above if it had one, and the printer writes nothing ahead
    // of the first declaration but comments and blank lines it read as such.
    let (check, kept) = read(&out, dialect);
    let after = regions(&check, &out);
    if region_text(text, &broken) != region_text(&out, &after) {
        return None;
    }
    // A formatter that drops a comment is worse still: the loss is invisible
    // in the output, which is the one place somebody might have looked. The
    // set is compared rather than the sequence, because the leading import run
    // is sorted and a comment travels with the import it sits above.
    let mut afterwards = shapes_of(&out, &kept, &check.module);
    drop(kept);
    before.sort();
    afterwards.sort();
    if before != afterwards {
        return None;
    }
    let regions = after
        .iter()
        .map(|s| (s.start as usize, s.end as usize))
        .collect();
    Some(Formatted { text: out, regions })
}

// -- the document ----------------------------------------------------------

#[derive(Clone, Debug)]
enum Doc<'s> {
    Nil,
    /// Never contains a newline: a comment written over several lines is
    /// several `Text`s with `HardLine` between them.
    Text(std::borrow::Cow<'s, str>),
    /// Text that is printed and **not measured**: the comment somebody wrote at
    /// the end of a line.
    ///
    /// The code on a line does not lay itself out around the aside beside it.
    /// Measuring one would let a comment break the call it is written after —
    /// which is a layout decided by prose, and, where the comment is an
    /// `// ERROR:` annotation in a document, one that moves the annotation off
    /// the line it is about. The formatter never rewraps a comment either, so
    /// this is the same rule stated at the other end: the line is as long as the
    /// author's comment makes it.
    Aside(String),
    Concat(Vec<Doc<'s>>),
    /// A space when flat, a line break when broken.
    Line,
    /// Nothing when flat, a line break when broken.
    SoftLine,
    /// A line break in either mode, and a break every enclosing group inherits.
    HardLine,
    /// A line break written even when the output already ends in one.
    ///
    /// `HardLine` collapses against the break above it, which is what keeps two
    /// printers that each end a line from producing a blank one. Inside a block
    /// comment that collapse deletes a line the author wrote, so the lines of
    /// one comment are separated by this instead.
    HardBreak,
    /// A line break with an empty line above it — at most one, and never
    /// directly under an opening brace. That is the whole of the blank-line
    /// rule, and it lives here rather than in the printers because every
    /// printer wants the same answer.
    Blank,
    Nest(Box<Doc<'s>>),
    Group(group::Group<'s>),
    /// Items with a `Line` between each two, broken only where the next item
    /// would not fit.
    Fill(Vec<Doc<'s>>),
    IfBreak(Box<Doc<'s>>, Box<Doc<'s>>),
    /// Nothing is printed; the enclosing group cannot be flat.
    BreakParent,
    /// Candidate layouts, most preferred first. The last is used when none of
    /// the others has a first line that fits.
    ///
    /// Split into three fields rather than held in one `Vec` because a `Vec`
    /// admits two arrangements that are not layouts at all. Empty made the
    /// layout pass evaluate `states[..states.len() - 1]` — a `usize` underflow
    /// — and `fits` index `states[0]` of nothing. A single candidate has
    /// nothing to choose between, and silently skipped the strict measurement
    /// of the first candidate that is the entire reason this variant exists.
    /// Neither can be written now.
    Alt {
        /// The candidate a flat parent prints, and the only one measured
        /// strictly: a forced break anywhere inside it rules it out.
        flat: Box<Doc<'s>>,
        /// The second candidate, which is what makes an `Alt` a choice.
        next: Box<Doc<'s>>,
        /// Any candidates after the second. The last candidate overall — the
        /// last of these, or `next` when there are none — is what is used when
        /// none of the ones before it has a first line that fits.
        rest: Vec<Doc<'s>>,
    },
}

/// [`Group`] and its one invariant, behind a module boundary so that the
/// invariant is the only way to build one.
///
/// `breaks` is not an opinion a caller may hold: it is `super::breaks(&doc)`,
/// the answer to "does anything inside force a line break", cached because
/// recomputing it at every visit would walk the tree again. A group built by
/// hand with `breaks: false` around a `HardLine` made `fits` return the wrong
/// answer and the formatter print a line over the margin. The fields are
/// private, so the only ways in are [`Group::of`], which computes it, and
/// [`Group::forced`], which may only ever raise it.
mod group {
    use super::Doc;

    #[derive(Clone, Debug)]
    pub struct Group<'s> {
        doc: Box<Doc<'s>>,
        /// Whether the contents force a break. Prettier calls the pass that
        /// does this `propagateBreaks`.
        breaks: bool,
    }

    impl<'s> Group<'s> {
        /// The group around `doc`, breaking exactly when `doc` does.
        pub fn of(doc: Doc<'s>) -> Group<'s> {
            let breaks = super::breaks(&doc);
            Group {
                doc: Box::new(doc),
                breaks,
            }
        }

        /// The same group, broken. Deliberately one-way: a caller may insist a
        /// group breaks, and may never claim one does not.
        pub fn forced(self) -> Group<'s> {
            Group {
                doc: self.doc,
                breaks: true,
            }
        }

        pub fn doc(&self) -> &Doc<'s> {
            &self.doc
        }

        pub fn breaks(&self) -> bool {
            self.breaks
        }
    }
}

fn text<'s>(s: impl Into<std::borrow::Cow<'s, str>>) -> Doc<'s> {
    Doc::Text(s.into())
}

fn cat(v: Vec<Doc>) -> Doc {
    Doc::Concat(v)
}

fn nest(d: Doc) -> Doc {
    Doc::Nest(Box::new(d))
}

fn if_break<'s>(broken: Doc<'s>, flat: Doc<'s>) -> Doc<'s> {
    Doc::IfBreak(Box::new(broken), Box::new(flat))
}

/// Whether a document contains something that forces a line break.
///
/// `Alt` and `IfBreak` are opaque: which of their branches is printed is not
/// decided until the layout pass, so neither can commit an enclosing group.
fn breaks(d: &Doc) -> bool {
    match d {
        Doc::HardLine | Doc::HardBreak | Doc::Blank | Doc::BreakParent => true,
        Doc::Concat(xs) | Doc::Fill(xs) => xs.iter().any(breaks),
        Doc::Nest(x) => breaks(x),
        Doc::Group(g) => g.breaks(),
        // The candidate a flat parent would print. If even that must break,
        // everything containing it must too; which of the *other* candidates
        // wins is not known until the layout pass, so they say nothing here.
        Doc::Alt { flat, .. } => breaks(flat),
        _ => false,
    }
}

fn group(d: Doc) -> Doc {
    Doc::Group(group::Group::of(d))
}

/// Two candidate layouts: all on a line, or the one to fall back to.
fn alt<'s>(flat: Doc<'s>, next: Doc<'s>) -> Doc<'s> {
    Doc::Alt {
        flat: Box::new(flat),
        next: Box::new(next),
        rest: Vec::new(),
    }
}

/// The same document with its outermost group broken.
///
/// This is what a hugged argument is: the call around it stays on one line
/// *because* the argument does not, so the argument may not be measured and
/// found to fit. Prettier writes this as a `group` built with
/// `shouldBreak: true`.
fn force(d: Doc) -> Doc {
    match d {
        Doc::Group(g) => Doc::Group(g.forced()),
        // Forcing a set of candidates rules out the one that is all on a line,
        // and `next` takes its place. Only a lambda is hugged, and it has two
        // candidates, which leaves one: one candidate is not an `Alt`, so
        // repeating it says the same thing — the strict measurement and the
        // fallback land on the same document — in a shape the layout pass can
        // still read. Any candidates after `next` stay where they were.
        Doc::Alt {
            flat: _,
            next,
            rest,
        } => Doc::Alt {
            flat: next.clone(),
            next,
            rest,
        },
        Doc::Concat(mut xs) => {
            let last = xs.pop().map(force);
            xs.extend(last);
            Doc::Concat(xs)
        }
        Doc::Nest(x) => Doc::Nest(Box::new(force(*x))),
        other => other,
    }
}

fn join<'s>(sep: Doc<'s>, items: Vec<Doc<'s>>) -> Doc<'s> {
    let mut out = Vec::with_capacity(items.len().saturating_mul(2));
    for (i, it) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(sep.clone());
        }
        out.push(it);
    }
    cat(out)
}

/// A comma-separated list that breaks all at once: `(a, b)`, or one item to a
/// line with the trailing comma a broken list gets.
fn bracketed<'s>(open: &'static str, items: Vec<Doc<'s>>, close: &'static str) -> Doc<'s> {
    if items.is_empty() {
        return text(format!("{open}{close}"));
    }
    group(cat(vec![
        text(open),
        nest(cat(vec![
            Doc::SoftLine,
            join(cat(vec![text(","), Doc::Line]), items),
            if_break(text(","), Doc::Nil),
        ])),
        Doc::SoftLine,
        text(close),
    ]))
}

/// The elements of a comma-separated list, with the comments written among
/// them: above an element, beside it, and after the last one.
struct Listed<'s> {
    /// Each element with the comment written above it, if any.
    items: Vec<Doc<'s>>,
    /// What was written beside each element, after its comma.
    besides: Vec<Doc<'s>>,
    /// A comment on a line of its own after the last element.
    after: Option<Doc<'s>>,
    /// Whether any comment was written among the elements — not inside one,
    /// which is that element's own business.
    commented: bool,
}

/// [`bracketed`], with each comment kept beside the element it was written
/// beside, between an `open` and a `close` that may be more than a bracket. A
/// comment is a line of its own or the end of one, so a list with one in it is
/// one element to a line.
fn listed<'s>(open: Doc<'s>, l: Listed<'s>, close: Doc<'s>) -> Doc<'s> {
    listed_between(open, l, close, Doc::SoftLine, trailing_comma())
}

/// The comma after the last element of a list: there when the list is one
/// element to a line, so that adding an element is a one-line diff.
fn trailing_comma<'s>() -> Doc<'s> {
    if_break(text(","), Doc::Nil)
}

/// [`listed`], with `edge` between each bracket and the list — a `Line` for
/// what is spaced from what it holds — and `last` after the last element: no
/// comma where the grammar takes none, as in `[T]` and before a derive's
/// `for`, and always one where the comma is what makes the list, as in `(a,)`.
fn listed_between<'s>(
    open: Doc<'s>,
    l: Listed<'s>,
    close: Doc<'s>,
    edge: Doc<'s>,
    last: Doc<'s>,
) -> Doc<'s> {
    let n_items = l.items.len();
    let n = n_items.saturating_sub(1);
    let mut inner = vec![edge.clone()];
    for (i, (item, beside)) in l.items.into_iter().zip(l.besides).enumerate() {
        // The comma belongs to the list and the comment to the line, so the
        // comment comes after the comma: written before it, the next read of
        // the file would take it as ending the element.
        let comma = if i == n { last.clone() } else { text(",") };
        if i > 0 {
            inner.push(Doc::Line);
        }
        inner.push(cat(vec![item, comma, beside]));
    }
    // In an empty list the edge is the line the comment starts.
    if let Some(c) = l.after {
        inner.push(if n_items == 0 {
            c
        } else {
            cat(vec![Doc::HardLine, c])
        });
    }
    let list = group(cat(vec![open, nest(cat(inner)), edge, close]));
    if l.commented {
        force(list)
    } else {
        list
    }
}

/// The alternatives of an or-pattern, one to a line when a comment is among
/// them. Each carries its own `|`, and nothing ends the last: the comments of
/// a list are inside its span, and an or-pattern's span ends where its last
/// alternative does.
fn alternatives(l: Listed) -> Doc {
    let mut v = Vec::new();
    for (i, (item, beside)) in l.items.into_iter().zip(l.besides).enumerate() {
        if i > 0 {
            v.push(Doc::Line);
        }
        v.push(item);
        v.push(beside);
    }
    group(cat(v))
}

/// A list item with the comment written above it, if there is one, pinned on
/// the line before it. The break is a `HardLine` so the run cannot collapse the
/// two back onto one line, and the `BreakParent` the comment carries breaks the
/// list that holds it — which is how the comment keeps the construct it sits
/// inside broken across lines rather than being swept out to after it.
fn with_lead<'s>(lead: Option<Doc<'s>>, item: Doc<'s>) -> Doc<'s> {
    match lead {
        Some(c) => cat(vec![c, Doc::HardLine, item]),
        None => item,
    }
}

/// One element of a struct literal, in the order it was written: the spread, if
/// there is one, and then each field. It exists so a comment above or beside an
/// element is drained in source order, whichever kind of element it sits on.
enum Slot<'t> {
    Spread(ExprId),
    Field(&'t InitData),
}

/// A list that reads across the page. Each item but the last carries its own
/// comma, so the width a break is measured against is the item *and* its
/// separator — which is what makes the filled shape the same one the widest
/// import in the suite was hand-wrapped into.
fn filled(items: Vec<Doc>) -> Doc {
    let last = items.len().saturating_sub(1);
    let items = items
        .into_iter()
        .enumerate()
        .map(|(i, it)| {
            if i == last {
                it
            } else {
                cat(vec![it, text(",")])
            }
        })
        .collect();
    Doc::Fill(items)
}

/// The separator between two items of a `Fill`.
static LINE: Doc<'static> = Doc::Line;

/// A `Fill`'s items, with their separators, onto a measuring stack.
fn push_filled<'a>(local: &mut Vec<Frame<'a>>, ind: usize, mode: Mode, items: &'a [Doc<'a>]) {
    for (i, x) in items.iter().enumerate().rev() {
        local.push((ind, mode, Cmd::One(x)));
        if i > 0 {
            local.push((ind, mode, Cmd::One(&LINE)));
        }
    }
}

// -- the layout pass -------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Flat,
    Break,
}

/// One entry of the work stack: a document, or the tail of a `Fill` being
/// consumed one item at a time.
#[derive(Clone, Copy)]
enum Cmd<'a> {
    One(&'a Doc<'a>),
    Fill(&'a [Doc<'a>]),
}

type Frame<'a> = (usize, Mode, Cmd<'a>);

/// Wadler's `fits`: whether what comes next reaches the end of its line inside
/// `width` columns.
///
/// It is linear because it stops at the first line break it can prove will be
/// taken — a `HardLine`, or any line inside a group already known to break —
/// and otherwise gives up as soon as it has spent the width. `rest` is the
/// printer's own stack, so a group is measured together with the `;` or `,`
/// that will follow it, which is why no printer has to be told what trails it.
///
/// `must_be_flat` is Prettier's flag of the same name: with it, a break that
/// *will* be taken is a failure rather than the end of the measurement. It is
/// what asks "does all of this fit on one line", as against "does the first
/// line of this fit".
fn fits<'a>(
    rest: &[Frame<'a>],
    seed: &[Frame<'a>],
    local: &mut Vec<Frame<'a>>,
    width: usize,
    must_be_flat: bool,
) -> bool {
    let mut w = width as isize;
    // `local` is the caller's spare list, so measuring allocates nothing.
    local.clear();
    local.extend_from_slice(seed);
    // The printer's stack is walked from its top, which is the end of the
    // slice: what it pops next is what comes next on the line.
    let mut behind = rest.iter().rev();
    // `must_be_flat` is a question about the *candidate*, not about the line it
    // is being fitted into. Once the walk leaves the seed and starts on what
    // the printer already has stacked behind it, a break there is the end of
    // the line — which is exactly what "it fits" means.
    let mut strict = must_be_flat;
    loop {
        if w < 0 {
            return false;
        }
        let (ind, mode, cmd) = match local.pop() {
            Some(f) => f,
            None => match behind.next() {
                None => return true,
                Some(f) => {
                    strict = false;
                    *f
                }
            },
        };
        let d = match cmd {
            Cmd::Fill(items) => {
                push_filled(local, ind, mode, items);
                continue;
            }
            Cmd::One(d) => d,
        };
        match d {
            // Not a break itself: each one heads a comment or a region, and
            // the walk meets the line break that ends it.
            Doc::Nil | Doc::BreakParent => {}
            Doc::Text(s) => w = w.saturating_sub(s.chars().count() as isize),
            // Not measured: see `Doc::Aside`.
            Doc::Aside(_) => {}
            Doc::Concat(xs) => {
                for x in xs.iter().rev() {
                    local.push((ind, mode, Cmd::One(x)));
                }
            }
            Doc::Fill(xs) => push_filled(local, ind, mode, xs),
            Doc::Nest(x) => local.push((ind.saturating_add(1), mode, Cmd::One(x))),
            Doc::Line => {
                if mode == Mode::Break {
                    return true;
                }
                w = w.saturating_sub(1);
            }
            Doc::SoftLine => {
                if mode == Mode::Break {
                    return true;
                }
            }
            Doc::HardLine | Doc::HardBreak | Doc::Blank => return !strict,
            Doc::IfBreak(b, f) => {
                local.push((ind, mode, Cmd::One(if mode == Mode::Break { b } else { f })))
            }
            Doc::Group(g) => {
                if g.breaks() && strict {
                    return false;
                }
                let m = if g.breaks() { Mode::Break } else { mode };
                local.push((ind, m, Cmd::One(g.doc())));
            }
            // The candidate a flat parent would print.
            Doc::Alt { flat, .. } => local.push((ind, mode, Cmd::One(flat))),
        }
    }
}

fn indent_to(out: &mut String, ind: usize) {
    for _ in 0..ind.saturating_mul(INDENT) {
        out.push(' ');
    }
}

/// A line break. Whatever the line ended with in spaces goes with it: a line
/// that ends in a space is a diff nobody asked for.
///
/// A break asked for on a line nothing has been written to yet is the line it
/// asked for, so it makes no second one. That is what keeps a paragraph break
/// and the line break the construct around it also wants from stacking into
/// two empty lines.
fn newline(out: &mut String, pos: &mut usize, ind: usize) {
    while out.ends_with(' ') {
        out.pop();
    }
    // The first line of the output is one nothing has been written to.
    if !out.chars().next_back().is_none_or(|c| c == '\n') {
        out.push('\n');
    }
    indent_to(out, ind);
    *pos = ind.saturating_mul(INDENT);
}

/// A line break that is written whether or not the output already ends in one.
///
/// [`newline`] collapses against the break above it, so a run of them is one
/// line break. A blank line inside a block comment is a line the author wrote,
/// and collapsing it deletes it.
fn forced_newline(out: &mut String, pos: &mut usize, ind: usize) {
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\n');
    indent_to(out, ind);
    *pos = ind.saturating_mul(INDENT);
}

/// A line break with an empty line above it — unless there is one already, or
/// a brace has just opened, because a comment on the first line of a block
/// wants no gap above it.
fn blank(out: &mut String, pos: &mut usize, ind: usize) {
    newline(out, pos, 0);
    if out.is_empty() {
        return;
    }
    if !out.ends_with("\n\n") && !out.ends_with("{\n") {
        out.push('\n');
    }
    indent_to(out, ind);
    *pos = ind.saturating_mul(INDENT);
}

/// Wadler's `best`: lay the document out at the width, one pass, no backtracking.
fn render(doc: &Doc) -> String {
    let mut out = String::new();
    let mut pos = 0usize;
    let mut stack: Vec<Frame> = vec![(0, Mode::Break, Cmd::One(doc))];
    let mut local: Vec<Frame> = Vec::new();
    while let Some((ind, mode, cmd)) = stack.pop() {
        let d = match cmd {
            Cmd::Fill(parts) => {
                fill_step(
                    &mut stack,
                    &mut local,
                    ind,
                    mode,
                    parts,
                    WIDTH.saturating_sub(pos),
                );
                continue;
            }
            Cmd::One(d) => d,
        };
        match d {
            Doc::Nil | Doc::BreakParent => {}
            Doc::Text(s) => {
                out.push_str(s);
                pos = pos.saturating_add(s.chars().count());
            }
            Doc::Aside(s) => {
                out.push_str(s);
                pos = pos.saturating_add(s.chars().count());
            }
            Doc::Concat(xs) => {
                for x in xs.iter().rev() {
                    stack.push((ind, mode, Cmd::One(x)));
                }
            }
            Doc::Nest(x) => stack.push((ind.saturating_add(1), mode, Cmd::One(x))),
            Doc::Line => match mode {
                Mode::Flat => {
                    out.push(' ');
                    pos = pos.saturating_add(1);
                }
                Mode::Break => newline(&mut out, &mut pos, ind),
            },
            Doc::SoftLine => {
                if mode == Mode::Break {
                    newline(&mut out, &mut pos, ind);
                }
            }
            Doc::HardLine => newline(&mut out, &mut pos, ind),
            Doc::HardBreak => forced_newline(&mut out, &mut pos, ind),
            Doc::Blank => blank(&mut out, &mut pos, ind),
            Doc::IfBreak(b, f) => {
                stack.push((ind, mode, Cmd::One(if mode == Mode::Break { b } else { f })))
            }
            Doc::Group(g) => {
                let m = if g.breaks() {
                    Mode::Break
                } else if mode == Mode::Flat {
                    // A flat parent has already been measured with this group
                    // inside it; measuring again would only cost time.
                    Mode::Flat
                } else if fits(
                    &stack,
                    &[(ind, Mode::Flat, Cmd::One(g.doc()))],
                    &mut local,
                    WIDTH.saturating_sub(pos),
                    false,
                ) {
                    Mode::Flat
                } else {
                    Mode::Break
                };
                stack.push((ind, m, Cmd::One(g.doc())));
            }
            Doc::Alt { flat, next, rest } => {
                if mode == Mode::Flat {
                    stack.push((ind, Mode::Flat, Cmd::One(flat)));
                    continue;
                }
                // The last candidate is the fallback, taken without being
                // measured; every earlier one is tried in turn. `flat` and
                // `next` are two by construction, so peeling the last off
                // `rest` — or, when `rest` is empty, taking `next` as the
                // fallback — always leaves at least one to try.
                let (middle, fallback): (&[Doc], &Doc) = match rest.split_last() {
                    Some((last, middle)) => (middle, last),
                    None => (&[], &**next),
                };
                let second = (!rest.is_empty()).then_some(&**next);
                let tried = std::iter::once(&**flat).chain(second).chain(middle);
                // The first candidate is "all of it on one line", so it is
                // measured strictly: a forced break anywhere inside it rules it
                // out. Every later candidate has already chosen where it
                // breaks, so what is asked of it is only that its first line
                // fits. Whichever wins is then laid out normally, so the groups
                // inside it still answer for themselves.
                let mut chosen = None;
                for (i, s) in tried.enumerate() {
                    if fits(
                        &stack,
                        &[(ind, Mode::Flat, Cmd::One(s))],
                        &mut local,
                        WIDTH.saturating_sub(pos),
                        i == 0,
                    ) {
                        chosen = Some(s);
                        break;
                    }
                }
                stack.push((ind, Mode::Break, Cmd::One(chosen.unwrap_or(fallback))));
            }
            Doc::Fill(parts) => fill_step(
                &mut stack,
                &mut local,
                ind,
                mode,
                parts,
                WIDTH.saturating_sub(pos),
            ),
        }
    }
    out
}

/// One step of `Fill`: place the first item, then decide the line after it
/// by whether the item *after* that would still fit. An empty fill places
/// nothing.
fn fill_step<'a>(
    stack: &mut Vec<Frame<'a>>,
    local: &mut Vec<Frame<'a>>,
    ind: usize,
    mode: Mode,
    items: &'a [Doc],
    rem: usize,
) {
    for &(content, tail) in items.split_first().iter() {
        let content_fits = fits(
            &[],
            &[(ind, Mode::Flat, Cmd::One(content))],
            local,
            rem,
            false,
        );
        let Some(next) = tail.first() else {
            stack.push((
                ind,
                if content_fits {
                    Mode::Flat
                } else {
                    Mode::Break
                },
                Cmd::One(content),
            ));
            return;
        };
        let pair = fits(
            &[],
            &[
                (ind, Mode::Flat, Cmd::One(next)),
                (ind, Mode::Flat, Cmd::One(&LINE)),
                (ind, Mode::Flat, Cmd::One(content)),
            ],
            local,
            rem,
            false,
        );
        stack.push((ind, mode, Cmd::Fill(tail)));
        if pair {
            stack.push((ind, Mode::Flat, Cmd::One(&LINE)));
            stack.push((ind, Mode::Flat, Cmd::One(content)));
        } else if content_fits {
            stack.push((ind, Mode::Break, Cmd::One(&LINE)));
            stack.push((ind, Mode::Flat, Cmd::One(content)));
        } else {
            stack.push((ind, Mode::Break, Cmd::One(&LINE)));
            stack.push((ind, Mode::Break, Cmd::One(content)));
        }
    }
}

// -- comments --------------------------------------------------------------

/// Doc-comment lines written above a token.
///
/// The blank line that may sit between the ordinary comments and these is part
/// of *these*, so it cannot be recorded where there are no doc lines for it to
/// be above. It used to be a `bool` beside a `Vec` that was allowed to be
/// empty, and every reader of it had to remember to check the `Vec` first.
#[derive(Clone)]
enum Docs {
    /// None were written.
    None,
    Lines {
        lines: Vec<String>,
        /// A blank line sits between the comments and these. It matters only
        /// when ordinary comments came first: a section heading, a blank line,
        /// and then the declaration's own documentation are three things.
        blank_above: bool,
        /// No declaration took these, so they document nothing and are
        /// printed as the `//` comments they are, where they were written.
        stranded: bool,
    },
}

impl Docs {
    fn read(lines: Vec<String>, blank_above: bool, stranded: bool) -> Docs {
        if lines.is_empty() {
            Docs::None
        } else {
            Docs::Lines {
                lines,
                blank_above,
                stranded,
            }
        }
    }

    fn stranded(&self) -> bool {
        matches!(self, Docs::Lines { stranded: true, .. })
    }

    fn lines(&self) -> &[String] {
        match self {
            Docs::None => &[],
            Docs::Lines { lines, .. } => lines,
        }
    }

    fn blank_above(&self) -> bool {
        matches!(
            self,
            Docs::Lines {
                blank_above: true,
                ..
            }
        )
    }
}

/// What was written above one token, with that token's byte offset.
///
/// The two cases are separate variants because most of what a run has to say
/// is meaningless without one. `detached` — "a blank line sits between the run
/// and the token" — says nothing when there is no run, and every use of it had
/// to be guarded by hand with `!t.is_empty()`. A blank line and nothing else is
/// the other case, and it carries nothing but where it is.
#[derive(Clone)]
enum Trivia {
    /// A blank line above the token, with nothing written in it.
    Blank { at: u32 },
    /// Comments, doc lines, or both. Never neither.
    Run {
        at: u32,
        comments: Vec<Comment>,
        docs: Docs,
        /// A blank line sits above the run.
        blank: bool,
        /// A blank line sits between the last line of the run and the token.
        /// At the top of a file that is what tells a header apart from a
        /// comment about the first import; anywhere else it is a paragraph
        /// break somebody typed, and it comes back.
        detached: bool,
    },
}

impl Trivia {
    /// The only constructor, which is what makes `Run` non-empty: with nothing
    /// written above the token there is no run for the rest of the fields to
    /// describe, so there is no `Run` either.
    ///
    /// `at` is the token's offset, which the lexer's trivia table does not
    /// carry: it is keyed by token index, and the caller is the one holding
    /// the tokens.
    fn read(
        at: u32,
        t: crate::parsing::lexer::Trivia,
        lines: Vec<String>,
        stranded: bool,
    ) -> Trivia {
        let docs = Docs::read(lines, t.docs_blank, stranded);
        if t.comments.is_empty() && matches!(docs, Docs::None) {
            return Trivia::Blank { at };
        }
        Trivia::Run {
            at,
            comments: t.comments,
            docs,
            blank: t.blank_before,
            detached: t.detached,
        }
    }

    fn at(&self) -> u32 {
        match self {
            Trivia::Blank { at } | Trivia::Run { at, .. } => *at,
        }
    }

    /// Whether a blank line was written above this.
    fn blank(&self) -> bool {
        match self {
            Trivia::Blank { .. } => true,
            Trivia::Run { blank, .. } => *blank,
        }
    }

    fn is_run(&self) -> bool {
        matches!(self, Trivia::Run { .. })
    }

    /// Whether a blank line was written between this run and its token. A
    /// blank line and nothing else is not a run, so the question does not
    /// arise there.
    fn detached(&self) -> bool {
        matches!(self, Trivia::Run { detached: true, .. })
    }

    /// Whether any `///` line was written in this run.
    fn documented(&self) -> bool {
        match self {
            Trivia::Blank { .. } => false,
            Trivia::Run { docs, .. } => !docs.lines().is_empty() && !docs.stranded(),
        }
    }
}

/// One entry of [`Comments`]: what was written, and whether it has been put
/// back.
///
/// The two were a `Vec<Trivia>` and a parallel `Vec<bool>`, aligned once at
/// construction and indexed together in five places afterwards. Two of those
/// zipped rather than indexed, so a shorter `used` would have silently made
/// later comments look unclaimed forever — and the failure mode of this file is
/// deleting a comment.
struct Entry {
    trivia: Trivia,
    claimed: bool,
}

/// Every comment in the file, in source order, and which of them have been put
/// back.
///
/// The formatter re-prints a *tree*, and a comment belongs to no node of it —
/// it belongs to a byte offset. So the printers claim comments as they go, by
/// the offset of the token they were written above, and each construct sweeps
/// the range it is responsible for before it closes. Anything still unclaimed
/// when the module ends comes back at the end of the file: a comment in an
/// unusual place is worth moving, and is never worth deleting.
///
/// Each comment becomes `Text` lines with `HardLine` between them, so the
/// group it lands in cannot be flat. That is the whole of comment handling in
/// the layout: there is no construct that has to ask whether it contains one.
struct Comments {
    entries: Vec<Entry>,
    /// Where every comment written at the end of a line of code begins.
    ///
    /// The lexer keys a comment to the token *after* it, which is right for
    /// almost all of them and wrong for the one written beside code: that one
    /// is about the line above it. The two are told apart by the bytes between
    /// the previous token and the comment, which is a question about the source
    /// and so is answered once, here.
    ///
    /// A comment on this list is still in its run. It is taken out of it by the
    /// printer that puts it back beside the code it was written beside, and a
    /// position no printer reaches keeps today's behaviour — the comment comes
    /// back above the token below it, which is where it has always come back.
    /// Losing one is not on offer.
    beside_code: Vec<u32>,
    /// Where every token but a comma begins, in source order: where to look
    /// for the bracket that closes a list the tree keeps no span of.
    tokens: Vec<u32>,
    /// Every `//!` line's text, in source order. One written below a
    /// declaration is still the module's: it goes back to the top, after the
    /// ones already there.
    module_docs: Vec<String>,
}

impl Comments {
    fn read(text: &str, kept: Kept<'_>, module: &Module) -> Comments {
        let tree = &module.tree;
        let module_docs = kept
            .module_docs
            .iter()
            .map(|(at, _)| {
                text.get(at.start as usize..at.end as usize)
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        let tokens = kept.tokens;
        let mut entries = Vec::new();
        let mut beside_code = Vec::new();
        for (at, t) in kept.trivia {
            // The lexer keys a run by the token under it, and the last token
            // is the end of the file, so `at` is always a token.
            let at = at as usize;
            // Only the first comment of a run can be the one beside the code:
            // everything after it is on a line of its own by construction.
            //
            // A `/* … */` is never it. It may be several lines long, and a
            // comment the printer would have to end a line inside is not one
            // it can put at the end of a line.
            if let Some(c) = t.comments.first() {
                let previous = at.checked_sub(1).map(|i| tokens.span(i).end as usize);
                let same_line = previous.is_some_and(|end| {
                    text.get(end..c.offset as usize)
                        .is_some_and(|gap| !gap.contains('\n'))
                });
                if same_line && c.text(text).starts_with("//") {
                    beside_code.push(c.offset);
                }
            }
            let start = tokens.span(at).start;
            let lines = tree.doc_lines(t.docs).map(str::to_string).collect();
            let stranded = stranded(text, module, t.docs);
            entries.push(Entry {
                trivia: Trivia::read(start, t, lines, stranded),
                claimed: false,
            });
        }
        let tokens = (0..tokens.len())
            .filter(|i| tokens.kind(*i) != TokenKind::Comma)
            .map(|i| tokens.span(i).start)
            .collect();
        Comments {
            entries,
            beside_code,
            tokens,
            module_docs,
        }
    }

    /// Where the first token at or after `at` that is not a comma begins: the
    /// closing bracket of a list whose last element ends at `at`.
    fn closer(&self, at: u32) -> u32 {
        let i = self.tokens.partition_point(|s| *s < at);
        self.tokens.get(i).copied().unwrap_or(u32::MAX)
    }

    /// The comment written at the end of a line inside `lo .. hi`, taken out of
    /// the run it was read as part of.
    ///
    /// The range is what stops a nested construct from claiming a comment
    /// written after the one enclosing it: a caller passes the span it has just
    /// laid out and the offset the next thing begins at.
    fn take_beside(&mut self, lo: u32, hi: u32) -> Option<Comment> {
        // A comment lies between its token and the token before it, so only
        // entries from `lo` up to the first one at or past `hi` can hold one.
        let beside = &self.beside_code;
        let start = self.first_at(lo);
        for e in self.entries.iter_mut().skip(start) {
            examined(1);
            let at = e.trivia.at();
            match &mut e.trivia {
                Trivia::Run {
                    comments,
                    docs,
                    blank,
                    detached,
                    ..
                } if !e.claimed
                    && comments.first().is_some_and(|c| {
                        (lo..hi).contains(&c.offset) && beside.binary_search(&c.offset).is_ok()
                    }) =>
                {
                    // The run's paragraph break moves onto whatever is now
                    // first: the blank line above a run is a fact about its
                    // first line.
                    let taken = comments.remove(0);
                    *blank = comments.first().is_some_and(|c| c.blank_before);
                    // A run that was only that comment has nothing left to
                    // say, unless a blank line was written between it and the
                    // token below — which is a paragraph break somebody typed,
                    // and comes back.
                    if comments.is_empty() && docs.lines().is_empty() {
                        if *detached {
                            e.trivia = Trivia::Blank { at };
                        } else {
                            e.claimed = true;
                        }
                    }
                    return Some(taken);
                }
                _ => {}
            }
            if at >= hi {
                break;
            }
        }
        None
    }

    /// The run above the token at `at`, marked as put back, when it is a
    /// comment about the file rather than about that token: ordinary comments,
    /// separated from it by a blank line, and no `///`.
    ///
    /// The blank line is what a person means by it. The absence of `///` is
    /// what the printer needs: a run that documents something is printed with
    /// the thing it documents, and a header is printed at the top of the file
    /// while the import it was written above is sorted somewhere else. Splitting
    /// a documented run out would leave its `///` at the top of the file with
    /// another import's comments printed under it — and comments print before
    /// doc lines, so the next read of the file would swap the two and `format`
    /// would not be a fixed point.
    fn take_file_header(&mut self, at: u32) -> Option<Trivia> {
        let i = self.first_at(at);
        examined(1);
        let e = self.entries.get_mut(i).filter(|e| e.trivia.at() == at)?;
        let header = matches!(&e.trivia, Trivia::Run { comments, detached, .. }
            if !comments.is_empty() && *detached && !e.trivia.documented());
        if !header {
            return None;
        }
        e.claimed = true;
        Some(e.trivia.clone())
    }

    /// The trivia written above the token at `at`, marked as put back.
    fn take(&mut self, at: u32) -> Option<Trivia> {
        let i = self.first_at(at);
        examined(1);
        let e = self.entries.get_mut(i).filter(|e| e.trivia.at() == at)?;
        if e.claimed {
            return None;
        }
        e.claimed = true;
        Some(e.trivia.clone())
    }

    /// Every comment not yet put back whose token lies in `lo ..= hi`, in
    /// source order. Blank-line-only trivia inside a construct is consumed and
    /// dropped: paragraph breaks are the printer's decision everywhere except
    /// above a comment, where the comment keeps the break it was given.
    ///
    /// A `///` a declaration, field or variant took is claimed by its printer
    /// before anything around it asks, so what is left here is never
    /// documentation.
    fn drain(&mut self, lo: u32, hi: u32) -> Vec<Trivia> {
        let mut out = Vec::new();
        let start = self.first_at(lo);
        for e in self.entries.iter_mut().skip(start) {
            examined(1);
            let at = e.trivia.at();
            if at > hi {
                break;
            }
            if e.claimed {
                continue;
            }
            e.claimed = true;
            if e.trivia.is_run() {
                out.push(e.trivia.clone());
            }
        }
        out
    }

    /// The comments a region printed as written holds, taken out of the run
    /// below it: an indented comment after a body whose closer is missing is
    /// read as written above the next declaration, and its bytes are already
    /// in the region.
    fn claim_before(&mut self, hi: u32) {
        let next = self.first_at(hi);
        let Some(e) = self.entries.get_mut(next) else {
            return;
        };
        if let Trivia::Run {
            comments,
            docs,
            blank,
            ..
        } = &mut e.trivia
        {
            let written = comments.len();
            comments.retain(|c| c.offset >= hi);
            if comments.len() != written {
                *blank = comments.first().is_some_and(|c| c.blank_before);
                e.claimed = comments.is_empty() && docs.lines().is_empty();
            }
        }
    }

    /// Whether a blank line was written above the token at `at`.
    ///
    /// Peeked rather than claimed: the sweep that follows consumes the record
    /// of it either way, and what the caller wants to know is whether somebody
    /// left a gap there, not whether anybody has asked yet.
    fn blank_at(&self, at: u32) -> bool {
        self.at(at).iter().any(|e| !e.claimed && e.trivia.blank())
    }

    /// Whether a comment is waiting inside `lo ..= hi`. Only the constructs
    /// with an *empty* form ask — `trait T {}` has no line for a comment to go
    /// on, so it has to be printed as the other shape. Everywhere else the
    /// comment's own `HardLine` settles it.
    ///
    /// Nothing in the range has been put back yet when it asks, so what was
    /// written there is the answer. Each construct asks about a range past
    /// its own first token, before it prints anything in it, and every claim
    /// so far is of a comment above or beside something already printed: one
    /// written above the construct's first token at the latest.
    fn any_in(&self, lo: u32, hi: u32) -> bool {
        let start = self.first_at(lo);
        let rest = self.entries.get(start..).unwrap_or(&[]);
        rest.iter()
            .take_while(|e| e.trivia.at() <= hi)
            .inspect(|_| examined(1))
            .any(|e| e.trivia.is_run())
    }

    /// The index of the first entry at or after `at`. Entries are in source
    /// order, so every lookup by offset is a binary search.
    fn first_at(&self, at: u32) -> usize {
        self.entries.partition_point(|e| e.trivia.at() < at)
    }

    /// The entries for the token at `at`.
    fn at(&self, at: u32) -> &[Entry] {
        let start = self.first_at(at);
        let rest = self.entries.get(start..).unwrap_or(&[]);
        let n = rest.partition_point(|e| e.trivia.at() == at);
        examined(n);
        rest.get(..n).unwrap_or(&[])
    }
}

/// Counts `n` comment entries looked at past a binary search, for the profile.
fn examined(n: usize) {
    crate::profile::work(crate::profile::Work::CommentEntriesExamined, n);
}

struct Build<'t> {
    tv: &'t mut Comments,
    /// The file being re-printed.
    ///
    /// Held for one thing: an import path is re-printed as the bytes it was
    /// written as. The parsed `path` is the *decoded* string, and printing that
    /// back between quotes drops every escape the author wrote — a `\\` comes
    /// back as one backslash, which is a different string, so `format` is not a
    /// fixed point and the file loses data on every run.
    src: &'t str,
    /// The arenas everything below the declaration level lives in.
    ///
    /// Held rather than passed, because every printer is a method and the tree
    /// is the same one for the whole module. It is read through [`Build::tree`]
    /// and never through the field: `self.t` behind `&self` reborrows `self`,
    /// which a printer that binds a child list and then calls `&mut self` may
    /// not do.
    t: &'t Tree,
    /// The declarations that did not parse, by span, in source order.
    ///
    /// A declaration on this list is printed as it was written rather than
    /// laid out: a recovered tree says where a mistake was and not what the
    /// author meant by the text around it, so the honest thing to do with it
    /// is nothing. See [`regions`].
    broken: &'t [Span],
}

/// Which half of the run an import belongs to. The standard library comes
/// first because it is the part every module can assume; the repository's own
/// libraries are what distinguish this module from any other.
fn import_group(path: &str) -> u8 {
    if path.starts_with("//") {
        1
    } else {
        0
    }
}

/// Total order over the leading import run: group, then path, then the clause.
///
/// The clause breaks the tie between two imports of the same module — which is
/// legal, and is how a module takes both a namespace and a name from one path.
/// `*` sorts before `{`, so the namespace form leads.
fn import_key(t: &Tree, i: &Import) -> (u8, String, String) {
    let clause = match &i.clause {
        ImportClause::Namespace(n) => format!("* as {}", t.name(*n)),
        ImportClause::Named(specs) => format!("{{ {} }}", spec_list(t, t.list(*specs)).join(", ")),
    };
    (import_group(&i.path), i.path.clone(), clause)
}

/// One specifier each: the name it exports, and the name it binds when they
/// differ — sorted, because a clause is a set exactly as the run of imports is.
///
/// Case-insensitively, so `Zed` and `apply` sort as a reader reads them rather
/// than as ASCII orders them, with the case-sensitive comparison breaking the
/// tie so the order is total.
fn spec_list(t: &Tree, specs: &[ImportSpec]) -> Vec<String> {
    let mut out: Vec<String> = specs
        .iter()
        .map(|s| match s.alias {
            Some(a) => format!("{} as {}", t.name(s.name), t.name(a)),
            None => t.name(s.name).to_string(),
        })
        .collect();
    out.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    out
}

impl<'t> Build<'t> {
    /// The tree, borrowed for as long as the module rather than for as long as
    /// this call. A printer binds a child list or a name out of it and then
    /// calls another printer through `&mut self`, which is only possible
    /// because what comes back here does not borrow `self`.
    fn tree(&self) -> &'t Tree {
        self.t
    }

    // -- comments ----------------------------------------------------------

    /// Comment and doc lines, as lines of a document.
    ///
    /// The blank line *above* the run is the caller's, because who owns it
    /// differs: a declaration keeps the paragraph break it was written with, a
    /// sorted import takes the group's. The blanks *inside* the run are the
    /// comments' own — a section heading and the sentence under it are two
    /// paragraphs — and so is the one below it, which is what separates a
    /// heading from the declaration it introduces.
    ///
    /// **Every ordinary comment first, then every doc line, over the whole
    /// slice rather than run by run.** The lexer keeps a token's `///` lines
    /// and its `//` comments in two vectors, so what was written between them
    /// is already gone by the time this is called and *some* order has to be
    /// chosen; comments then docs is the one that reads right, because a
    /// section heading introduces the documentation under it.
    ///
    /// Doing that per run rather than per slice is what made `format` not a
    /// fixed point. Everything a caller prints from one slice comes out
    /// adjacent, with no token between any two of the runs — that is what a
    /// [`Build::flush`] is — so the next read of the output lexes the whole
    /// lot as *one* run above whatever token follows, and re-prints it in this
    /// order. A slice printed run by run therefore comes back reordered:
    /// `from ""export{///` / `d,d//` / `};` printed its stranded `///` above
    /// its stranded `//`, and the second run swapped them.
    fn trivia_doc(&mut self, ts: &[Trivia]) -> Doc<'t> {
        // Whatever encloses a comment cannot be flat: a line that holds a
        // whole body has nowhere to put one. Every construct used to ask this
        // question for itself; now the comment answers it, once, for all of
        // them.
        let mut lines: Vec<Doc<'t>> = vec![Doc::BreakParent];
        // How many ordinary comments have been printed, across every run so
        // far. The count rather than the position inside one run, because the
        // blank line above the *first* comment printed belongs to the caller
        // and every later one is a paragraph break of its own.
        let mut printed = 0usize;
        for t in ts {
            // A blank line has no lines to print. Which of the two a `Trivia`
            // is, is the variant, so there is no `is_empty()` to forget.
            let Trivia::Run { comments, .. } = t else {
                continue;
            };
            for c in comments {
                if c.blank_before && printed > 0 {
                    lines.push(Doc::Blank);
                }
                // A block comment written over several lines is one comment,
                // and the shape inside it is the author's. Its lines are moved
                // *together*: the first goes where the printer says and each of
                // the rest keeps the distance from it that it was written with.
                //
                // Re-indenting them to the printer's own level would move them
                // two columns further right on every run; leaving them at the
                // columns they were typed at would leave them behind the moment
                // anything around them is re-indented. The offset is the only
                // thing that is stable under both.
                //
                // The break between two of them is `HardBreak`, because a blank
                // line inside a comment is one of its lines: `HardLine`
                // collapses against the break above it, and an empty line is
                // exactly the case where there is nothing between the two.
                for (j, l) in c.text(self.src).lines().enumerate() {
                    if j > 0 {
                        let indent = l.len().saturating_sub(l.trim_start().len());
                        let rel = indent.saturating_sub(c.column as usize);
                        lines.push(Doc::HardBreak);
                        lines.push(text(format!("{}{}", " ".repeat(rel), l.trim())));
                    } else {
                        lines.push(text(l.trim_end()));
                    }
                }
                lines.push(Doc::HardLine);
                printed = printed.saturating_add(1);
            }
        }
        let mut documented = false;
        for t in ts {
            let Trivia::Run { docs, .. } = t else {
                continue;
            };
            if docs.lines().is_empty() {
                continue;
            }
            // Only above the first doc line printed: the gap the author left
            // is the one between the comments and the documentation, and the
            // runs after the first were never separated from anything.
            if !documented && docs.blank_above() && printed > 0 {
                lines.push(Doc::Blank);
            }
            documented = true;
            let marker = if docs.stranded() { "//" } else { "///" };
            for d in docs.lines() {
                let d = format!("{marker} {d}");
                lines.push(text(d.trim_end().to_string()));
                lines.push(Doc::HardLine);
            }
        }
        // The gap between the run and its token, which is what tells a file
        // header from a comment about the first import. The *last* run's,
        // because the runs before it are no longer above a token of their own
        // once they have been printed here — the next read sees one run, and
        // one gap under it.
        if ts
            .iter()
            .rfind(|t| t.is_run())
            .is_some_and(|t| t.detached())
        {
            lines.push(Doc::Blank);
        }
        // Every line above ends with its own break; the caller joins this with
        // what follows, so the last one is dropped.
        if matches!(lines.last(), Some(Doc::HardLine)) {
            lines.pop();
        }
        cat(lines)
    }

    /// Every comment still unclaimed inside `lo ..= hi`, as one line unit, or
    /// nothing when there is none.
    /// One line unit and not one per run, because that is what the output is:
    /// the runs land next to each other with no token between them, so the
    /// next read of the file lexes them as one. [`Build::trivia_doc`] is
    /// therefore asked once, about all of them — asking it once per run is
    /// what printed a `///` above a `//` that the second run would swap.
    ///
    /// The blank line above the first run is still put back here, for the
    /// reason it always was: what is above the run belongs to the caller. The
    /// blanks above the later runs are on their own first comment, and
    /// `trivia_doc` prints those.
    /// What the author wrote at the end of the line just printed, if anything.
    ///
    /// A comment written beside code is about that code, so it goes back beside
    /// it. Everything else the printer does with a comment puts it above the
    /// construct it was written above; this is the one comment position that is
    /// not a line of its own, and it is the position an `// ERROR:` annotation
    /// in the documentation and half the standard library's asides are written
    /// in.
    ///
    /// One space between the code and the `//`, like every other gap the
    /// formatter decides. Columns lined up by hand are a layout, and a layout
    /// is what this file is for.
    ///
    /// A `//` runs to the end of its line, so the line has to end there:
    /// whatever encloses the comment cannot be flat. `{ 1 // one` / `}` laid
    /// out on one line came back as `{ 1 // one }`, with its own `}` commented
    /// out.
    fn trailing(&mut self, lo: u32, hi: u32) -> Doc<'t> {
        match self.tv.take_beside(lo, hi) {
            Some(c) => cat(vec![
                Doc::Aside(format!(" {}", c.text(self.src))),
                Doc::BreakParent,
            ]),
            None => Doc::Nil,
        }
    }

    fn flush(&mut self, lo: u32, hi: u32) -> Option<Doc<'t>> {
        let ts = self.tv.drain(lo, hi);
        self.flushed(&ts)
    }

    fn flushed(&mut self, ts: &[Trivia]) -> Option<Doc<'t>> {
        if ts.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        if ts.first().is_some_and(Trivia::blank) {
            parts.push(Doc::Blank);
        }
        parts.push(self.trivia_doc(ts));
        Some(cat(parts))
    }

    /// What goes above a line: `lead`, written above it, and then whatever
    /// was written inside it, in `lo ..= hi`, that no printer of its parts
    /// put back. Asked after the line is built, so its parts claim theirs
    /// first.
    ///
    /// A comment inside a line has no line of its own there, so it goes above
    /// the line it is inside, rather than after it, where it would read as a
    /// note about whatever comes next. One emission with `lead`, because the
    /// two land next to each other and the next read of the file lexes them as
    /// one run.
    fn gathered(&mut self, mut lead: Vec<Trivia>, lo: u32, hi: u32) -> Option<Doc<'t>> {
        lead.extend(self.tv.drain(lo, hi));
        self.flushed(&lead)
    }

    /// An import's own comments, without the blank line `decl_trivia` would put
    /// back — inside a sorted run the blanks belong to the grouping, not to
    /// where the line used to sit. What is left unplaced inside it, up to `hi`,
    /// comes with them; a caller with nothing inside yet passes `at`.
    fn import_trivia(&mut self, at: u32, hi: u32, first: bool) -> Doc<'t> {
        let mut ts: Vec<Trivia> = self.tv.take(at).into_iter().collect();
        ts.extend(self.tv.drain(at, hi));
        if !ts.iter().any(Trivia::is_run) {
            return Doc::Nil;
        }
        let mut parts = Vec::new();
        if !first {
            parts.push(Doc::Blank);
        }
        parts.push(self.trivia_doc(&ts));
        parts.push(Doc::HardLine);
        cat(parts)
    }

    /// The whole gap above a declaration, as **one** emission: what was
    /// written directly above it, and then whatever was written inside it that
    /// no printer placed, `ts`.
    ///
    /// Comments and blank lines above a declaration come back where they were.
    /// The blank line is the printer's, not the author's — declarations are
    /// separated by one — so it is asked of `first` alone rather than of the
    /// trivia, which is what the three cases this replaces all did anyway.
    ///
    /// One emission, because two of one gap were each internally canonical
    /// and their concatenation was not: the next read of the file lexes the
    /// lot as one run and prints it in its own order.
    fn lead_trivia(&mut self, ts: &[Trivia], first: bool) -> Doc<'t> {
        let mut parts = Vec::new();
        if !first {
            parts.push(Doc::Blank);
        }
        if ts.iter().any(Trivia::is_run) {
            parts.push(self.trivia_doc(ts));
            parts.push(Doc::HardLine);
        }
        cat(parts)
    }

    // -- the module --------------------------------------------------------

    fn module(&mut self, m: &Module) -> Doc<'t> {
        let mut parts: Vec<Doc<'t>> = Vec::new();
        // The module's own documentation comes back first, and is separated
        // from the first declaration by a blank line.
        let documented = !self.tv.module_docs.is_empty();
        for line in std::mem::take(&mut self.tv.module_docs) {
            parts.push(text(if line.is_empty() {
                "//!".to_string()
            } else {
                format!("//! {line}")
            }));
            parts.push(Doc::HardLine);
        }
        if documented {
            parts.push(Doc::Blank);
        }
        // The leading import run is sorted rather than preserved. Import order
        // carries no meaning — a module's imports are a set — so leaving it to
        // the author makes every diff that adds one a choice somebody has to
        // make and somebody else has to review. Sorting here rather than
        // reporting it as a lint is the same argument the rest of this file
        // makes: a canonical layout is not a finding.
        let mut head: Vec<(&Item, &Import)> = m
            .items
            .iter()
            .map_while(|item| match item {
                Item::Import(i) => Some((item, i)),
                _ => None,
            })
            .collect();
        let run = head.len();
        let written: Vec<u32> = m.items.iter().map(|i| i.span().start).collect();
        // `run` is a count of a prefix of `m.items`, so the split is always the
        // one asked for.
        let (imports, declarations) = m.items.split_at_checked(run).unwrap_or((&m.items, &[]));

        // A comment block at the very top of the file, with a blank line
        // between it and the first import, is about the file. It stays at the
        // top: sorting the run would otherwise carry the header down to
        // wherever the import it happened to sit above ended up.
        let mut header = false;
        if let Some(first) = imports.first() {
            let at = first.span().start;
            if let Some(t) = self.tv.take_file_header(at) {
                let d = self.trivia_doc(std::slice::from_ref(&t));
                parts.push(d);
                parts.push(Doc::HardLine);
                header = true;
            }
        }

        head.sort_by_key(|(_, i)| import_key(self.tree(), i));

        for (i, (item, _)) in head.iter().enumerate() {
            let first = i == 0 && !documented && !header;
            // The run is one block. The standard library still sorts before
            // the repository, because that order says something — what every
            // module may assume, and then what this one is — but a blank line
            // between the two says it a second time, in whitespace.
            // A comment among the names of its clause stays there; what else
            // was written inside the import, which nothing printed, comes
            // with it, above it. One that did not parse is printed as written,
            // comments and all, so its inside is left to `verbatim`.
            let at = item.span();
            let inside = if self.broken.iter().any(|s| s.start == at.start) {
                at.start
            } else {
                at.end.saturating_sub(1)
            };
            let d = self.item(item);
            let t = self.import_trivia(at.start, inside, first);
            parts.push(t);
            parts.push(d);
            // An import's own aside travels with it, the same way the comment
            // above it does — and the run is sorted, so it has to.
            let beside = self.trailing(item.span().end, written_after(&written, item.span().start));
            parts.push(beside);
            parts.push(Doc::HardLine);
        }

        // A `derive` for a type declared in this file is moved to sit on it.
        // Where it was written carries no meaning — `register_derive` runs in
        // a pass of its own, after every type in every module is known — and
        // where it *reads* is against the declaration it is about, the way an
        // attribute would.
        let rest: Vec<&Item> = declarations.iter().collect();
        let mut last: Option<Span> = None;
        for (i, (derives, decl)) in derive_groups(self.tree(), &rest).into_iter().enumerate() {
            // Two mistakes written on one line stay on it, as written: a blank
            // line between them would be a line break the author never typed,
            // inside text the formatter promised to leave alone.
            let at = decl.span();
            if let Some(gap) = last
                .filter(|_| derives.is_empty())
                .and_then(|l| self.same_line(l, at))
            {
                if matches!(parts.last(), Some(Doc::HardLine)) {
                    parts.pop();
                }
                parts.push(text(gap));
                parts.push(self.item(decl));
                parts.push(self.trailing(at.end, written_after(&written, at.start)));
                parts.push(Doc::HardLine);
                last = Some(at);
                continue;
            }
            last = Some(at);
            // The derives lead and the declaration's own documentation stays
            // directly on the declaration. It cannot be the other way round: a
            // `///` run attaches to whatever token follows it, so documentation
            // printed above a `derive` is documentation *of* the derive the
            // next time the file is read, and formatting would not be a fixed
            // point.
            let first = i == 0 && !documented && run == 0;
            // What the group leads with is the token the gap above it ends at.
            let head = derives.first().map_or(decl, |d| d).span().start;
            let mut ts: Vec<Trivia> = self.tv.take(head).into_iter().collect();
            let mut lines = Vec::new();
            for d in &derives {
                // Nothing between a derive and the declaration it is about,
                // not even the paragraph break it was typed with. The first
                // derive's own run has already been claimed above, so this is
                // `Doc::Nil` for it.
                let at = d.span().start;
                lines.push(self.import_trivia(at, at, true));
                lines.push(self.item(d));
                // A `derive` is moved to sit on the type it is about, and what
                // was written beside it goes with it. Left behind, it would end
                // up at the bottom of the file explaining nothing.
                lines.push(self.trailing(d.span().end, written_after(&written, at)));
                lines.push(Doc::HardLine);
            }
            // Likewise claimed already when there are no derives, and the run
            // between the last derive and the declaration when there are.
            let at = decl.span().start;
            lines.push(self.import_trivia(at, at, true));
            lines.push(self.item(decl));
            // A one-line declaration often carries its explanation beside it —
            // `type Int = I64;   // the default integer` — and that comment is
            // about the line, not about whatever comes next.
            lines.push(self.trailing(decl.span().end, written_after(&written, at)));
            lines.push(Doc::HardLine);
            // A comment written inside the declaration that no printer placed
            // — between a parameter list and its body, say — goes above it, in
            // the same gap as what was written there: after it, it would read
            // as a note about the declaration below.
            for d in derives.iter().chain(std::iter::once(&decl)) {
                let s = d.span();
                ts.extend(self.tv.drain(s.start, s.end.saturating_sub(1)));
            }
            parts.push(self.lead_trivia(&ts, first));
            parts.extend(lines);
        }

        // A comment below the last declaration is attached to end-of-file and
        // belongs to nothing; it is still a comment somebody wrote.
        if let Some(c) = self.flush(0, u32::MAX) {
            parts.push(c);
            parts.push(Doc::HardLine);
        }
        cat(parts)
    }

    // -- declarations ------------------------------------------------------

    fn item(&mut self, item: &Item) -> Doc<'t> {
        // What the parser could not read, it did not understand, and what it
        // did not understand it does not lay out.
        if let Some(region) = self.broken.iter().find(|s| s.start == item.span().start) {
            return self.verbatim(*region);
        }
        match item {
            Item::Import(i) => {
                let path = self.path_literal(&i.path, i.path_span);
                match &i.clause {
                    // A namespace import is one name, so there is nothing a
                    // width could do about it.
                    ImportClause::Namespace(n) => {
                        text(format!("from {path} import * as {};", self.tree().name(*n)))
                    }
                    ImportClause::Named(specs) => {
                        self.name_list(&format!("from {path} import"), self.tree().list(*specs))
                    }
                }
            }
            Item::ReExport(r) => {
                let path = self.path_literal(&r.path, r.path_span);
                self.name_list(&format!("from {path} export"), self.tree().list(r.specs))
            }
            Item::Fn(d) => self.fn_decl(d, d.exported),
            Item::Struct(d) => self.struct_decl(d),
            Item::Enum(d) => self.enum_decl(d),
            Item::TypeAlias(d) => {
                let ex = if d.exported { "export " } else { "" };
                let t = self.tree();
                cat(vec![
                    text(format!("{ex}type {}", t.name(d.name))),
                    self.generics_doc(t.list(d.generics)),
                    text(" = "),
                    self.type_doc(d.ty),
                    text(";"),
                ])
            }
            Item::Let(d) => {
                let ex = if d.exported { "export " } else { "" };
                let t = self.tree();
                let head = cat(vec![
                    text(format!("{ex}let {}: ", t.name(d.name))),
                    self.type_doc(d.ty),
                    text(" ="),
                ]);
                self.assign_after(head, d.value, ";")
            }
            Item::Trait(d) => {
                let ex = if d.exported { "export " } else { "" };
                let keyword = if d.is_effect { "effect" } else { "trait" };
                let t = self.tree();
                let head = cat(vec![
                    text(format!("{ex}{keyword} {}", t.name(d.name))),
                    self.generics_doc(t.list(d.generics)),
                ]);
                let inside = self.inside_head(d.name, t.list(d.generics));
                if d.methods.is_empty() && !self.tv.any_in(inside, d.span.end) {
                    return cat(vec![head, text(" {}")]);
                }
                let mut lines = Vec::new();
                for m in t.list(d.methods) {
                    // A trait method's own documentation is the trait's
                    // documentation of it, and is the reason `buri docs` has
                    // anything to say about a method that has no body.
                    let above = self.tv.drain(inside, m.span.start);
                    let sig = self.signature_doc(m, "", ";", text(";"));
                    let end = m.span.end.saturating_sub(1);
                    if let Some(c) = self.gathered(above, m.span.start, end) {
                        lines.push(c);
                    }
                    lines.push(sig);
                }
                if let Some(c) = self.flush(inside, d.span.end.saturating_sub(1)) {
                    lines.push(c);
                }
                cat(vec![head, braced(" {", join(Doc::HardLine, lines))])
            }
            Item::Impl(d) => {
                let t = self.tree();
                let mut head = vec![text("impl"), self.generics_doc(t.list(d.generics))];
                if let Some(tr) = d.trait_ty {
                    head.push(text(" "));
                    head.push(self.type_doc(tr));
                    head.push(text(" for"));
                }
                head.push(text(" "));
                head.push(self.type_doc(d.self_ty));
                let head = cat(head);
                // Just inside the `{`: a comment before it is about the head.
                let inside = self.tv.closer(t.type_span(d.self_ty).end).saturating_add(1);
                if d.methods.is_empty() && !self.tv.any_in(inside, d.span.end) {
                    return cat(vec![head, text(" {}")]);
                }
                let mut lines = Vec::new();
                for (i, m) in t.list(d.methods).iter().enumerate() {
                    if i > 0 {
                        lines.push(Doc::Blank);
                    }
                    let above = self.tv.drain(inside, m.span.start);
                    let f = self.fn_decl(m, m.exported);
                    let end = m.span.end.saturating_sub(1);
                    if let Some(c) = self.gathered(above, m.span.start, end) {
                        lines.push(c);
                    }
                    lines.push(f);
                }
                if let Some(c) = self.flush(inside, d.span.end.saturating_sub(1)) {
                    lines.push(c);
                }
                cat(vec![head, braced(" {", join(Doc::HardLine, lines))])
            }
            Item::Derive(d) => {
                let t = self.tree();
                let traits = t.type_list(d.traits);
                let span = |t: &Tree, x: &TypeId| {
                    let s = t.type_span(*x);
                    (s.start, s.end)
                };
                // The list ends at the `for`, which is where its last comment
                // is claimed up to.
                let (lo, hi) = self.bounds(traits, span);
                let l = self.list_of(traits, span, lo, hi, |b, x| b.type_doc(*x));
                // No trailing comma when the list wraps: the grammar has none
                // before `for`, so a broken clause carrying one does not parse.
                // A comment among the traits puts each on a line of its own,
                // the way it does in every other list.
                let list = if l.commented {
                    listed_between(text("derive"), l, text("for"), Doc::Line, Doc::Nil)
                } else {
                    group(cat(vec![
                        text("derive"),
                        nest(cat(vec![Doc::Line, filled(l.items)])),
                        Doc::Line,
                        text("for"),
                    ]))
                };
                cat(vec![list, text(" "), self.type_doc(d.self_ty), text(";")])
            }
            Item::Context(d) => {
                let ex = if d.exported { "export " } else { "" };
                let body = self.context_body(d.body);
                braced(
                    &format!("{ex}context {} {{", self.tree().name(d.name)),
                    body,
                )
            }
            Item::Test(d) => {
                let body = self.block_lines(d.body);
                braced(&format!("test {} {{", quote(&d.name)), body)
            }
            Item::Refinement(d) => self.refinement_doc(d),
            // A declaration the recovery skipped over. Every other broken
            // declaration is caught above, by span; this one has no other
            // form to print.
            Item::Error(at) => self.verbatim(*at),
        }
    }

    /// The blanks between two declarations that did not parse, when the second
    /// begins on the line the first ends on.
    fn same_line(&self, before: Span, at: Span) -> Option<&'t str> {
        let broken = |s: Span| self.broken.iter().any(|b| b.start == s.start);
        let gap = self.src.get(before.end as usize..at.start as usize)?;
        (broken(before) && broken(at) && gap.bytes().all(|b| b == b' ' || b == b'\t'))
            .then_some(gap)
    }

    /// The source under `at`, one `Text` per line, so that a region the parser
    /// could not read keeps the layout it was written with.
    ///
    /// The region's comments are claimed and dropped: their bytes are already
    /// inside it, and an unclaimed entry comes back at the end of the file,
    /// which would print them twice. A comment written *above* the region sits
    /// above its first token, so it is left to the gap printer — the span
    /// starts one byte later to say so.
    fn verbatim(&mut self, at: Span) -> Doc<'t> {
        self.tv.drain(at.start.saturating_add(1), at.end);
        self.tv.claim_before(at.end);
        let src = self
            .src
            .get(at.start as usize..at.end as usize)
            .unwrap_or("");
        // A declaration begins at column zero, so its lines go back as they
        // are. `HardBreak` rather than `HardLine` because a blank line inside
        // the region is a line the author wrote.
        let mut lines = vec![Doc::BreakParent];
        for (i, line) in src.lines().enumerate() {
            if i > 0 {
                lines.push(Doc::HardBreak);
            }
            lines.push(text(line.trim_end()));
        }
        cat(lines)
    }

    /// A module path, as the quoted literal it was written as.
    ///
    /// The bytes of the source rather than a re-escaping of the decoded path:
    /// re-escaping is a normalisation — `\u{41}` becomes `A` and `\t` becomes
    /// `\t` — and layout may not rewrite what an author wrote inside a literal.
    /// A string literal never spans a line break, so the slice is one line.
    /// The span is the literal's: an import whose path is anything else did
    /// not parse, and is printed as written. A span outside the source has
    /// no bytes to keep, so the decoded path is quoted afresh.
    fn path_literal(&self, path: &str, at: Span) -> String {
        self.src
            .get(at.start as usize..at.end as usize)
            .map_or_else(|| quote(path), str::to_string)
    }

    /// `<head> { a, b, c };`, filled when it does not fit the width.
    ///
    /// The wrapped shape is the one the widest import in the conformance suite
    /// was written in by hand: a brace on the head line, the names filled
    /// across as many lines as they need, and a trailing comma so that adding
    /// a name is a one-line diff.
    ///
    /// A comment among the names stays above or beside the name it was
    /// written by, and puts each name on a line of its own, the way it does
    /// in every other list. The names are still sorted, and each carries its
    /// comments with it.
    fn name_list(&mut self, head: &str, specs: &[ImportSpec]) -> Doc<'t> {
        let span = |_: &Tree, s: &ImportSpec| (s.span.start, s.span.end);
        if let Some((lo, hi)) = self.commented(specs, span) {
            let t = self.tree();
            let mut l = self.list_of(specs, span, lo, hi, |_, s| {
                text(spec_list(t, std::slice::from_ref(s)).concat())
            });
            let keys = specs
                .iter()
                .map(|s| spec_list(t, std::slice::from_ref(s)).concat());
            let mut rows: Vec<(String, Doc<'t>, Doc<'t>)> = keys
                .zip(l.items.drain(..))
                .zip(l.besides.drain(..))
                .map(|((k, item), beside)| (k, item, beside))
                .collect();
            rows.sort_by(|(a, ..), (b, ..)| {
                a.to_lowercase()
                    .cmp(&b.to_lowercase())
                    .then_with(|| a.cmp(b))
            });
            for (_, item, beside) in rows {
                l.items.push(item);
                l.besides.push(beside);
            }
            return cat(vec![
                listed_between(
                    text(format!("{head} {{")),
                    l,
                    text("}"),
                    Doc::Line,
                    trailing_comma(),
                ),
                text(";"),
            ]);
        }
        let names = spec_list(self.tree(), specs);
        if names.is_empty() {
            return text(format!("{head} {{}};"));
        }
        group(cat(vec![
            text(format!("{head} {{")),
            nest(cat(vec![
                Doc::Line,
                filled(names.into_iter().map(text).collect()),
                if_break(text(","), Doc::Nil),
            ])),
            Doc::Line,
            text("};"),
        ]))
    }

    fn context_body(&mut self, id: CtxBodyId) -> Doc<'t> {
        let body = self.tree().ctx_body(id);
        let lo = body.span.start;
        let t = self.tree();
        // The spread, if any, and then each binding, as the lines they are.
        let spread = t
            .opt(body.spread)
            .map(|s| (t.span(s).start, t.span(s).end, Err(s)));
        let binds = t.bindings_at(body.bind_start, body.bind_len);
        let all: Vec<(u32, u32, Result<&CtxBindData, ExprId>)> = spread
            .into_iter()
            .chain(binds.iter().map(|b| (b.span.start, b.span.end, Ok(b))))
            .collect();
        let mut lines = Vec::new();
        // No alignment. A column of padding is a column that moves every time
        // the longest name in the block changes, so one binding renamed is a
        // diff on every line around it.
        for (i, &(start, end, b)) in all.iter().enumerate() {
            let above = self.tv.drain(lo, start);
            let line = match b {
                Err(s) => self.assign("..", s, ","),
                Ok(b) => {
                    let head = cat(vec![self.type_doc(TypeId(b.effect)), text(":")]);
                    self.assign_after(head, ExprId(b.value), ",")
                }
            };
            if let Some(c) = self.gathered(above, start, end.saturating_sub(1)) {
                lines.push(c);
            }
            let next = all.get(i.saturating_add(1)).map_or(body.span.end, |n| n.0);
            let beside = self.trailing(end, next);
            lines.push(cat(vec![line, beside]));
        }
        if let Some(c) = self.flush(lo, body.span.end.saturating_sub(1)) {
            lines.push(c);
        }
        join(Doc::HardLine, lines)
    }

    /// A signature, one parameter to a line when the whole of it will not fit —
    /// the shape the widest function in the conformance suite was written in by
    /// hand. `tail` is whatever follows the return type: `;` for a declaration
    /// without a body, ` {` for one with.
    fn signature_doc(
        &mut self,
        d: &FnDecl,
        lead: &str,
        tail: &str,
        after_contracts: Doc<'t>,
    ) -> Doc<'t> {
        // A comment written above a parameter is about that parameter, and a
        // broken signature has a line for it to sit on. Its `BreakParent` is
        // what breaks the signature: a comment cannot share a line with the
        // list it is annotating, so a flat signature is not on offer.
        // One written beside a parameter stays beside it, after its comma, and
        // one written under the last stays inside the parentheses.
        let t = self.tree();
        // Before the parameters, which would claim its comments as written
        // above the first of them.
        // Outside the parameters' group, so a comment that breaks one list
        // does not break the other.
        let kw = if d.is_lemma { "lemma" } else { "fn" };
        let head = cat(vec![
            text(format!("{lead}{kw} {}", t.name(d.name))),
            self.generics_doc(t.list(d.generics)),
        ]);
        let ps = t.list(d.params);
        let ret = t.type_span(d.ret).start;
        let span = |_: &Tree, p: &Param| (p.span.start, p.span.end);
        // From the first parameter: a comment before the `(` is about the
        // head, and goes above the declaration.
        let lo = ps.first().map_or(ret, |p| p.span.start);
        let l = self.list_of(ps, span, lo, ret, |b, p| b.param_doc(p));
        let contracts = t.fn_contracts(d.contracts);
        let contract_docs = if contracts.is_empty() {
            text(tail.to_string())
        } else {
            let mut parts = Vec::new();
            for c in contracts {
                let label = |kw: &str| match c.name {
                    Some(n) => format!("{kw} {} (", t.name(n)),
                    None => format!("{kw} ("),
                };
                let clause = match c.kind {
                    ContractKind::Requires(e) => {
                        cat(vec![text(label("requires")), self.expr(e), text(")")])
                    }
                    ContractKind::Ensures(e) => {
                        cat(vec![text(label("ensures")), self.expr(e), text(")")])
                    }
                    ContractKind::Decreases(e) => {
                        cat(vec![text(label("decreases")), self.expr(e), text(")")])
                    }
                    ContractKind::OnCrash(e) => {
                        cat(vec![text(label("onCrash")), self.expr(e), text(")")])
                    }
                    ContractKind::Recurses { expr, dir } => {
                        let word = match dir {
                            RecurseDir::Increases => " increases)",
                            RecurseDir::Decreases => " decreases)",
                        };
                        cat(vec![text("recurses ("), self.expr(expr), text(word)])
                    }
                    ContractKind::Terminates(e) => {
                        cat(vec![text("terminates ("), self.expr(e), text(")")])
                    }
                };
                parts.push(nest(cat(vec![Doc::HardLine, clause])));
            }
            parts.push(after_contracts);
            cat(parts)
        };
        // And the answer outside them too (omitted on `lemma`, which is always unit).
        let answer = if d.is_lemma {
            contract_docs
        } else {
            cat(vec![text(": "), self.type_doc(d.ret), contract_docs])
        };
        if ps.is_empty() {
            return cat(vec![head, text("()"), answer]);
        }
        cat(vec![head, listed(text("("), l, text(")")), answer])
    }

    /// A function, whose body is always on lines of its own.
    ///
    /// `fn f(): Int { 1 }` is a shape a body grows out of the first time
    /// somebody adds a line to it, and the diff that does it then touches
    /// three lines to add one. A body that is *empty* has no line to put
    /// anywhere, so it closes up: `fn f(): () {}`.
    fn fn_decl(&mut self, d: &FnDecl, exported: bool) -> Doc<'t> {
        // A comment inside the signature that no list in it placed — above
        // the return type, say — has no line of its own, and comes back
        // above the declaration: whoever prints the function asks for it.
        let ex = if exported { "export " } else { "" };
        match d.body {
            None => self.signature_doc(d, ex, ";", text(";")),
            Some(b) => {
                // The block is read first only to learn whether it has
                // anything in it; the signature is built once, either way,
                // because building it twice would claim its comments once.
                let inner = self.block_lines(b);
                if matches!(inner, Doc::Concat(ref v) if v.is_empty()) {
                    self.signature_doc(d, ex, " {}", cat(vec![Doc::HardLine, text("{}")]))
                } else {
                    cat(vec![
                        self.signature_doc(d, ex, " {", cat(vec![Doc::HardLine, text("{")])),
                        nest(cat(vec![Doc::HardLine, inner])),
                        Doc::HardLine,
                        text("}"),
                    ])
                }
            }
        }
    }

    fn refinement_doc(&mut self, d: &RefinementDecl) -> Doc<'t> {
        let t = self.tree();
        let head = cat(vec![
            text(format!("refinement {}", t.name(d.name))),
            self.generics_doc(t.list(d.generics)),
            text(" {"),
        ]);
        let clauses = t.list(d.clauses);
        if clauses.is_empty() {
            return cat(vec![
                text(format!("refinement {}", t.name(d.name))),
                self.generics_doc(t.list(d.generics)),
                text(" {}"),
            ]);
        }
        let mut lines = Vec::new();
        for (i, clause) in clauses.iter().enumerate() {
            if i > 0 {
                lines.push(Doc::HardLine);
            }
            lines.push(self.refinement_clause_doc(clause));
        }
        cat(vec![
            head,
            nest(cat(vec![Doc::HardLine, cat(lines)])),
            Doc::HardLine,
            text("}"),
        ])
    }

    fn refinement_clause_doc(&mut self, clause: &RefinementClause) -> Doc<'t> {
        let t = self.tree();
        let fmt_params = |b: &mut Self, ps: &[Param]| -> Doc<'t> {
            if ps.is_empty() {
                return text("()");
            }
            let mut parts = Vec::new();
            for (i, p) in ps.iter().enumerate() {
                if i > 0 {
                    parts.push(text(", "));
                }
                parts.push(b.param_doc(p));
            }
            cat(vec![text("("), cat(parts), text(")")])
        };
        match &clause.kind {
            RefinementClauseKind::Project { params, ret, body } => {
                let ps = t.list(*params);
                let head = cat(vec![
                    text("project"),
                    fmt_params(self, ps),
                    text(": "),
                    self.type_doc(*ret),
                ]);
                let inner = self.block_lines(*body);
                if matches!(inner, Doc::Concat(ref v) if v.is_empty()) {
                    cat(vec![head, text(" {}")])
                } else {
                    cat(vec![
                        head,
                        text(" {"),
                        nest(cat(vec![Doc::HardLine, inner])),
                        Doc::HardLine,
                        text("}"),
                    ])
                }
            }
            RefinementClauseKind::Init {
                name,
                params,
                requires,
                goal,
            }
            | RefinementClauseKind::Step {
                name,
                params,
                requires,
                goal,
            } => {
                let kw = if matches!(clause.kind, RefinementClauseKind::Init { .. }) {
                    "init"
                } else {
                    "step"
                };
                let ps = t.list(*params);
                let reqs = t.list(*requires);
                let mut parts = vec![
                    text(format!("{kw} {}", t.name(*name))),
                    fmt_params(self, ps),
                ];
                for r in reqs {
                    parts.push(nest(cat(vec![
                        Doc::HardLine,
                        text("requires ("),
                        self.expr(*r),
                        text(")"),
                    ])));
                }
                match goal {
                    RefinementGoal::MapsTo {
                        concrete,
                        abstract_,
                    } => {
                        parts.push(text(": "));
                        parts.push(self.expr(*concrete));
                        parts.push(text(" => "));
                        parts.push(self.expr(*abstract_));
                        parts.push(text(";"));
                    }
                    RefinementGoal::Ensures(pred) => {
                        parts.push(nest(cat(vec![
                            Doc::HardLine,
                            text("ensures ("),
                            self.expr(*pred),
                            text(");"),
                        ])));
                    }
                }
                cat(parts)
            }
            RefinementClauseKind::Internal {
                name,
                params,
                requires,
                decreases,
                concrete,
            } => {
                let ps = t.list(*params);
                let reqs = t.list(*requires);
                let mut parts = vec![
                    text(format!("internal {}", t.name(*name))),
                    fmt_params(self, ps),
                ];
                for r in reqs {
                    parts.push(nest(cat(vec![
                        Doc::HardLine,
                        text("requires ("),
                        self.expr(*r),
                        text(")"),
                    ])));
                }
                if let Some(m) = decreases {
                    parts.push(nest(cat(vec![
                        Doc::HardLine,
                        text("decreases ("),
                        self.expr(*m),
                        text(")"),
                    ])));
                }
                parts.push(text(": "));
                parts.push(self.expr(*concrete));
                parts.push(text(";"));
                cat(parts)
            }
        }
    }

    fn struct_decl(&mut self, d: &StructDecl) -> Doc<'t> {
        let ex = if d.exported { "export " } else { "" };
        let t = self.tree();
        let head = cat(vec![
            text(format!("{ex}struct {}", t.name(d.name))),
            self.generics_doc(t.list(d.generics)),
        ]);
        match &d.body {
            StructBody::Tuple(fields) => {
                let fields = t.list(*fields);
                let ex = |f: &TupleField| if f.exported { "export " } else { "" };
                let flat = || {
                    let inner = fields
                        .iter()
                        .map(|f| format!("{}{}", ex(f), type_text(t, f.ty)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("({inner})")
                };
                let span = |_: &Tree, f: &TupleField| (f.span.start, f.span.end);
                let list = match self.commented(fields, span) {
                    Some((lo, hi)) => {
                        let l = self.list_of(fields, span, lo, hi, |b, f| {
                            cat(vec![text(ex(f)), b.type_doc(f.ty)])
                        });
                        listed(text("("), l, text(")"))
                    }
                    None => text(flat()),
                };
                cat(vec![head, list, text(";")])
            }
            StructBody::Record(fields) => {
                let fields = t.list(*fields);
                let invariants = t.list(d.invariants);
                let inside = self.inside_head(d.name, t.list(d.generics));
                if fields.is_empty() && invariants.is_empty() && !self.tv.any_in(inside, d.span.end)
                {
                    return cat(vec![head, text(" {}")]);
                }
                // Keep fields and invariants in source order.
                enum Member<'a> {
                    Field(&'a FieldDecl),
                    Inv(&'a Invariant),
                }
                impl Member<'_> {
                    fn span(&self) -> Span {
                        match self {
                            Member::Field(f) => f.span,
                            Member::Inv(inv) => inv.span,
                        }
                    }
                }
                let mut members: Vec<Member<'_>> =
                    Vec::with_capacity(fields.len().saturating_add(invariants.len()));
                members.extend(fields.iter().map(Member::Field));
                members.extend(invariants.iter().map(Member::Inv));
                members.sort_by_key(|m| m.span().start);
                let mut items = Vec::new();
                for (i, m) in members.iter().enumerate() {
                    let mspan = m.span();
                    let above = self.tv.drain(inside, mspan.start);
                    let doc = match m {
                        Member::Field(f) => self.field_doc(f),
                        Member::Inv(inv) => {
                            let kw = if inv.is_transition {
                                "transition ("
                            } else {
                                "invariant ("
                            };
                            cat(vec![text(kw), self.expr(inv.expr), text(")")])
                        }
                    };
                    let c = self.gathered(above, mspan.start, mspan.end.saturating_sub(1));
                    let next = members
                        .get(i.saturating_add(1))
                        .map_or(d.span.end, |n| n.span().start);
                    let beside = self.trailing(mspan.end, next);
                    items.push((with_lead(c, doc), beside));
                }
                let trailing = self.flush(inside, d.span.end.saturating_sub(1));
                record(head, items, trailing)
            }
        }
    }

    fn enum_decl(&mut self, d: &EnumDecl) -> Doc<'t> {
        let ex = if d.exported { "export " } else { "" };
        let t = self.tree();
        let head = cat(vec![
            text(format!("{ex}enum {}", t.name(d.name))),
            self.generics_doc(t.list(d.generics)),
        ]);
        let inside = self.inside_head(d.name, t.list(d.generics));
        if d.variants.is_empty() && !self.tv.any_in(inside, d.span.end) {
            return cat(vec![head, text(" {}")]);
        }
        let mut items = Vec::new();
        for (i, v) in t.list(d.variants).iter().enumerate() {
            let above = self.tv.drain(inside, v.span.start);
            let next = t
                .list(d.variants)
                .get(i.saturating_add(1))
                .map_or(d.span.end, |n| n.span.start);
            let vd = self.variant_doc(v);
            let c = self.gathered(above, v.span.start, v.span.end.saturating_sub(1));
            let beside = self.trailing(v.span.end, next);
            items.push((with_lead(c, vd), beside));
        }
        let trailing = self.flush(inside, d.span.end.saturating_sub(1));
        record(head, items, trailing)
    }

    /// [`variant`], with the comments among its payload's elements.
    fn variant_doc(&mut self, v: &Variant) -> Doc<'t> {
        let t = self.tree();
        let name = t.name(v.name);
        match &v.payload {
            VariantPayload::None => text(name),
            VariantPayload::Tuple(ts) => self.type_args(format!("{name}("), t.type_list(*ts), ")"),
            VariantPayload::Record(fs) => {
                let fs = t.list(*fs);
                let span = |_: &Tree, f: &FieldDecl| (f.span.start, f.span.end);
                let Some((lo, hi)) = self.commented(fs, span) else {
                    return text(variant(t, v));
                };
                let l = self.list_of(fs, span, lo, hi, |b, f| b.field_doc(f));
                let open = text(format!("{name} {{"));
                let list = listed_between(open, l, text("}"), Doc::Line, trailing_comma());
                list
            }
        }
    }

    /// A field of a struct or a variant, with the comments inside its type.
    fn field_doc(&mut self, f: &FieldDecl) -> Doc<'t> {
        let ex = if f.exported { "export " } else { "" };
        let gh = if f.ghost { "ghost " } else { "" };
        let name = self.tree().name(f.name);
        cat(vec![text(format!("{ex}{gh}{name}: ")), self.type_doc(f.ty)])
    }

    // -- statements --------------------------------------------------------

    /// The lines of a block: its statements, its tail, and every comment
    /// written among them. Joined with `HardLine`, and with no break of its
    /// own at either end, so the block that holds it decides its braces.
    ///
    /// **A blank line above the first line is not one of them.** `blank` never
    /// writes a line directly under an opening brace — a gap between `{` and
    /// what is in it is not a paragraph break — so a `Doc::Blank` there prints
    /// nothing. It still *breaks*, though, because every hard break forces the
    /// group around it, and a block that broke for a reason it did not print is
    /// a block the next read of the file lays out flat: `if (n == 0) {` /
    /// blank / `y }` came back as `if (n == 0) { y }`, and `format` moved the
    /// file on every other run. A break has to be visible in the output that
    /// caused it, so the blank is dropped where it would not be written.
    fn block_lines(&mut self, id: BlockId) -> Doc<'t> {
        let b = self.tree().block(id);
        let lo = b.span.start;
        let mut lines: Vec<Doc<'t>> = Vec::new();
        // Where the *next* thing in the block begins, for each statement: a
        // comment written between the two, on the statement's own line, is
        // about the statement.
        let stmts = self.tree().stmts_at(b.stmts_start, b.stmts_len);
        let tail_at = self.tree().opt(b.tail).map(|x| self.tree().span(x).start);
        let ends: Vec<u32> = stmts
            .iter()
            .skip(1)
            .map(|n| n.span.start)
            .chain(tail_at)
            .chain(std::iter::once(b.span.end))
            .collect();
        for (i, s) in self
            .tree()
            .stmts_at(b.stmts_start, b.stmts_len)
            .iter()
            .enumerate()
        {
            // A blank line between two statements is a paragraph break inside
            // a function, and grouping the steps of a long one is what it is
            // for. One of them, however many were typed, and none at all above
            // the first line of the block — see this function's own doc.
            let gap = self.tv.blank_at(s.span.start) && !lines.is_empty();
            // Everything written above this statement.
            let above = self.tv.drain(lo, s.span.start);
            let line = match s.kind {
                StmtKind::Let => {
                    let mut head = vec![text("let ")];
                    if s.is_ctx {
                        head.push(text("ctx"));
                    } else {
                        head.push(self.pattern_doc(PatId(s.pattern)));
                    }
                    if let Some(x) = self.tree().opt_type(s.ty) {
                        head.push(text(": "));
                        head.push(self.type_doc(x));
                    }
                    head.push(text(" ="));
                    self.assign_after(cat(head), ExprId(s.value), ";")
                }
                StmtKind::Expr => self.assign("", ExprId(s.value), ";"),
            };
            // And what was written inside it that nothing in it placed.
            let inside = s.span.end.saturating_sub(1);
            match self.gathered(above, s.span.start, inside) {
                Some(c) => lines.push(c),
                None if gap => lines.push(Doc::Blank),
                None => {}
            }
            let after = ends.get(i).copied().unwrap_or(b.span.end);
            let beside = self.trailing(s.span.end, after);
            lines.push(cat(vec![line, beside]));
        }
        if let Some(x) = self.tree().opt(b.tail) {
            let at = self.tree().span(x).start;
            let gap = self.tv.blank_at(at) && !lines.is_empty();
            let above = self.tv.drain(lo, at);
            let d = self.expr(x);
            let end = self.tree().span(x).end;
            match self.gathered(above, at, end.saturating_sub(1)) {
                Some(c) => lines.push(c),
                None if gap => lines.push(Doc::Blank),
                None => {}
            }
            let beside = self.trailing(end, b.span.end);
            lines.push(cat(vec![d, beside]));
        }
        // The last thing in a block may be a comment, written above the `}`.
        if let Some(c) = self.flush(lo, b.span.end.saturating_sub(1)) {
            lines.push(c);
        }
        join(Doc::HardLine, lines)
    }

    /// `<prefix><expression><suffix>` on one line, with the expression wrapped
    /// however it needs to be.
    ///
    /// An expression with nothing inside it that could break is better on a
    /// line of its own than over the margin, and the line below has two more
    /// columns of room. That is a `group` around the space before it, and it is
    /// the only place the printer looks at the *shape* of an expression rather
    /// than at its width.
    fn assign(&mut self, prefix: &str, e: ExprId, suffix: &'static str) -> Doc<'t> {
        match prefix.strip_suffix(' ') {
            Some(head) => self.assign_after(text(head.to_string()), e, suffix),
            None => {
                let d = self.expr(e);
                cat(vec![text(prefix.to_string()), d, text(suffix)])
            }
        }
    }

    /// [`Build::assign`] after a `head` that may be more than a line: a
    /// pattern or a type with a comment in it. The group is only the space
    /// after it, so the line that ends the head is the one measured.
    fn assign_after(&mut self, head: Doc<'t>, e: ExprId, suffix: &'static str) -> Doc<'t> {
        let d = self.expr(e);
        if breakable(self.tree(), e) {
            return cat(vec![head, text(" "), d, text(suffix)]);
        }
        cat(vec![
            head,
            group(cat(vec![nest(cat(vec![Doc::Line, d])), text(suffix)])),
        ])
    }

    // -- expressions -------------------------------------------------------

    fn expr(&mut self, e: ExprId) -> Doc<'t> {
        match self.tree().expr(e) {
            ExprView::Int { raw, .. } | ExprView::Float { raw, .. } => text(number(raw)),
            ExprView::Str { value, .. } => text(quote(value)),
            ExprView::Char { value, .. } => text(quote_char(value)),
            ExprView::Bool { value, .. } => text(if value { "true" } else { "false" }),
            ExprView::Unit { .. } => text("()"),
            // Unreachable through `source`: the declaration around a broken
            // expression is printed verbatim whole, so no printer descends
            // into one. It is here so that a caller that built a `Build` by
            // hand still prints the text rather than nothing.
            ExprView::Error { span } => self.verbatim(span),
            ExprView::Ident { name, .. } => text(name),
            ExprView::SelfValue { .. } => text("self"),
            ExprView::ReturnValue { .. } => text("return"),
            ExprView::Forall {
                name,
                ty,
                cond,
                body,
                ..
            } => {
                let name = self.tree().text(name);
                let mut v = vec![
                    text(format!("forall ({name}: ")),
                    self.type_doc(ty),
                    text(") ("),
                ];
                if let Some(c) = cond {
                    v.push(self.expr(c));
                    v.push(text(" => "));
                }
                v.push(self.expr(body));
                v.push(text(")"));
                cat(v)
            }
            ExprView::Ctx { .. } => text("ctx"),
            ExprView::DotVariant { name, .. } => text(format!(".{name}")),
            ExprView::Template { parts, .. } => {
                let mut v = vec![text("\"")];
                for p in parts {
                    match self.tree().part(*p) {
                        PartView::Text(t) => v.push(text(template_text(t))),
                        PartView::Hole(h) => {
                            v.push(text("${"));
                            let d = self.expr(h);
                            v.push(d);
                            v.push(text("}"));
                        }
                    }
                }
                v.push(text("\""));
                cat(v)
            }
            ExprView::Array { elems, span } => {
                // One line, or one element to a line. A filled array packs
                // more onto the page and makes every diff that adds an element
                // reflow the ones after it; a list that reads down does not.
                // The clause of an import is the exception, and it is one
                // because a name there is not an element of anything.
                let l = self.expr_list(elems, span.start, span.end);
                // Text, so that hugging one cannot break it open.
                if elems.is_empty() && !l.commented {
                    return text("[]");
                }
                listed(text("["), l, text("]"))
            }
            ExprView::Tuple { elems, span } => {
                let l = self.expr_list(elems, span.start, span.end);
                listed(text("("), l, text(")"))
            }
            ExprView::Block { block, .. } => {
                let inner = self.block_lines(block);
                block_doc(inner)
            }
            ExprView::If { .. } => self.if_chain(e),
            ExprView::Match {
                scrutinee,
                arms,
                span,
            } => self.match_expr(scrutinee, arms, span),
            ExprView::ContextExpr { body, .. } => {
                let body = self.context_body(body);
                braced("context {", body)
            }
            ExprView::Lambda {
                params, ret, body, ..
            } => {
                // Braces, unless the body fits beside the parameter list. A
                // body hanging under a bare `=>` reads as a continuation of
                // nothing; the braced form is the block body the grammar
                // already has (`fn(x) => { … }`), so this costs the parser
                // nothing and the reader a delimiter they can find.
                // The head is outside the candidates: a comment among the
                // parameters breaks them, and says nothing about the body.
                let head = self.lambda_head_doc(params, ret);
                let d = self.expr(body);
                if self.tree().kind(body) == Kind::Block {
                    return cat(vec![head, text(" "), d]);
                }
                let broken = breaks(&head);
                let lambda = cat(vec![
                    head,
                    alt(
                        cat(vec![text(" "), d.clone()]),
                        cat(vec![
                            text(" {"),
                            nest(cat(vec![Doc::HardLine, d])),
                            Doc::HardLine,
                            text("}"),
                        ]),
                    ),
                ]);
                // A call that hugs its last argument forces it to break, and
                // a lambda breaks by bracing its body. One whose parameters
                // a comment has broken is broken already, so the group stops
                // the force there: the body keeps the line beside its arrow
                // when it fits, as it would outside the call.
                if broken {
                    group(lambda)
                } else {
                    lambda
                }
            }
            ExprView::Unary { op, operand, .. } => {
                let d = self.at(operand, 10);
                cat(vec![text(op.text()), d])
            }
            ExprView::Binary { op, .. } => {
                // The whole run of one precedence breaks together: a chain of
                // `&&` reads as a list of conditions, and a list reads down.
                let p = binop_prec(op);
                let mut parts = Vec::new();
                let head = spine(self.tree(), e, p, &mut parts);
                let first = self.at(head, left_bp(p));
                let mut rest = Vec::new();
                for (operand, op) in parts {
                    let d = self.at(operand, p.saturating_add(1));
                    rest.push(cat(vec![Doc::Line, text(format!("{} ", op.text())), d]));
                }
                group(cat(vec![first, nest(cat(rest))]))
            }
            ExprView::Field { .. }
            | ExprView::Call { .. }
            | ExprView::Index { .. }
            | ExprView::Try { .. }
            | ExprView::Generic { .. } => self.chain_expr(e),
            ExprView::TupleIndex { base, index, .. } => {
                // `t.0.1` lexes as `t` `.` `0.1`, so a nested tuple index keeps
                // its parentheses: `(t.0).1`. A known lexical wart, accepted
                // because it is what lets `pair.0` lex at all (grammar.ebnf).
                let b = if self.tree().kind(base) == Kind::TupleIndex {
                    let d = self.expr(base);
                    cat(vec![text("("), d, text(")")])
                } else {
                    self.operand(base)
                };
                cat(vec![b, text(format!(".{index}"))])
            }
            ExprView::StructLit {
                head,
                spread,
                fields,
                span,
            } => {
                // An anonymous literal is the same body with nothing in front
                // of it, so the space that parts a head from its `{` belongs to
                // the head rather than to the brace.
                let h = match head {
                    Some(h) => cat(vec![self.operand(h), text(" ")]),
                    None => Doc::Nil,
                };
                // A comment inside a struct literal is about the field it was
                // written on, the way a comment inside a match is about the arm:
                // one written above a field goes above it, and one written
                // beside a field stays beside it. Draining them here is what
                // pins them and keeps the literal broken across lines; leaving
                // them for the enclosing block to sweep up moves them out to
                // after the whole literal, where they read as a note about
                // something else. `lo` is just inside the `{` for every field,
                // because `drain` takes what it returns, so a later field's
                // flush sees only the run above it; a comment before the `{`
                // is about the head, and goes above the line.
                let brace = head.map_or(span.start, |h| self.tv.closer(self.tree().span(h).end));
                let lo = brace.saturating_add(1);
                if spread.is_none() && fields.is_empty() {
                    // No field to sit a comment above, but one written inside
                    // an empty literal still must not drift out; it comes back
                    // on a line of its own.
                    return match self.flush(lo, span.end.saturating_sub(1)) {
                        Some(c) => cat(vec![
                            h,
                            text("{"),
                            nest(cat(vec![Doc::HardLine, c])),
                            Doc::HardLine,
                            text("}"),
                        ]),
                        None => cat(vec![h, text("{}")]),
                    };
                }
                // The elements in source order: the spread, if any, comes first.
                let slots: Vec<Slot> = spread
                    .map(Slot::Spread)
                    .into_iter()
                    .chain(fields.iter().map(Slot::Field))
                    .collect();
                // Where each element begins, so a comment beside one is bounded
                // by where the next begins — the same span a comment above the
                // next element is drained up to. The `after` of the last
                // element is the closing brace.
                let starts: Vec<u32> = slots
                    .iter()
                    .map(|s| match s {
                        Slot::Spread(s) => self.tree().span(*s).start,
                        Slot::Field(f) => f.span.start,
                    })
                    .collect();
                let afters: Vec<u32> = starts
                    .iter()
                    .skip(1)
                    .copied()
                    .chain(std::iter::once(span.end))
                    .collect();
                let last = slots.len().saturating_sub(1);
                let mut inner = vec![Doc::Line];
                // A comment beside a field ends its line, so the literal can't
                // be one line.
                let mut aside = false;
                for (i, ((slot, &start), &after)) in
                    slots.iter().zip(&starts).zip(&afters).enumerate()
                {
                    let above = self.tv.drain(lo, start);
                    let (body, end) = match slot {
                        Slot::Spread(s) => {
                            let d = self.expr(*s);
                            (cat(vec![text(".."), d]), self.tree().span(*s).end)
                        }
                        Slot::Field(f) => {
                            let name = self.tree().text(f.name);
                            let d = match self.tree().opt(f.value) {
                                Some(v) => {
                                    let d = self.expr(v);
                                    cat(vec![text(format!("{name}: ")), d])
                                }
                                None => text(name),
                            };
                            (d, f.span.end)
                        }
                    };
                    let lead = self.gathered(above, start, end.saturating_sub(1));
                    // The comma belongs to the list and the comment beside it to
                    // the line, so the comment comes after the comma: written
                    // before it, the next read of the file would take it as
                    // ending the field. Only the last field's comma is optional
                    // — it is the trailing one the break puts on.
                    let comma = if i == last {
                        if_break(text(","), Doc::Nil)
                    } else {
                        text(",")
                    };
                    let beside = self.trailing(end, after);
                    aside |= !matches!(beside, Doc::Nil);
                    if i > 0 {
                        inner.push(Doc::Line);
                    }
                    inner.push(with_lead(lead, cat(vec![body, comma, beside])));
                }
                // A comment written above the closing brace, after the last
                // field, on a line of its own inside the literal.
                if let Some(c) = self.flush(lo, span.end.saturating_sub(1)) {
                    inner.push(cat(vec![Doc::HardLine, c]));
                }
                let literal = group(cat(vec![
                    h,
                    text("{"),
                    nest(cat(inner)),
                    Doc::Line,
                    text("}"),
                ]));
                if aside {
                    force(literal)
                } else {
                    literal
                }
            }
        }
    }

    /// The elements of a list written between `lo` and `hi`, each with the
    /// comments written above and beside it, and whatever was written after
    /// the last one. Claiming them here, element by element, is what keeps them
    /// in the list: left for the enclosing block to sweep up, they came back
    /// after the whole statement. An empty list keeps what was written between
    /// its brackets, the way an empty body does.
    fn expr_list(&mut self, xs: &[ExprId], lo: u32, hi: u32) -> Listed<'t> {
        let span = |t: &Tree, x: &ExprId| {
            let s = t.span(*x);
            (s.start, s.end)
        };
        let mut l = self.list_of(xs, span, lo, hi, |b, x| b.expr(*x));
        if xs.is_empty() {
            let open = self.tv.closer(lo).saturating_add(1);
            l.after = self.flush(open, hi.saturating_sub(1));
            l.commented = l.after.is_some();
        }
        l
    }

    /// [`Build::expr_list`] over any list: the elements `xs`, each written
    /// between the offsets `span` says, after `lo` and before the closing
    /// bracket at `hi - 1`, each printed by `item`. Each element is printed
    /// before the comments above the next one are claimed, so a comment inside
    /// one stays inside it.
    fn list_of<T>(
        &mut self,
        xs: &[T],
        span: impl Fn(&'t Tree, &T) -> (u32, u32),
        lo: u32,
        hi: u32,
        mut item: impl FnMut(&mut Self, &T) -> Doc<'t>,
    ) -> Listed<'t> {
        let t = self.tree();
        let mut l = Listed {
            items: Vec::new(),
            besides: Vec::new(),
            after: None,
            commented: false,
        };
        // What was written between elements goes above the one after it, and
        // what was written inside one and not placed by it goes above it too:
        // it is no more about the element after it than about any other.
        let mut from = lo;
        for (i, x) in xs.iter().enumerate() {
            let (start, end) = span(t, x);
            let above = self.tv.drain(from, start);
            from = end;
            let d = item(self, x);
            let lead = self.gathered(above, start, end.saturating_sub(1));
            let next = xs.get(i.saturating_add(1)).map_or(hi, |n| span(t, n).0);
            let beside = self.trailing(end, next);
            l.commented |= lead.is_some() || !matches!(beside, Doc::Nil);
            l.items.push(with_lead(lead, d));
            l.besides.push(beside);
        }
        if !xs.is_empty() {
            l.after = self.flush(from, hi.saturating_sub(1));
            l.commented |= l.after.is_some();
        }
        l
    }

    // -- the lists inside a line ---------------------------------------------
    //
    // A type, a generic parameter list, a lambda's parameters and a pattern are
    // printed as text, because they are one line. A comment written inside one
    // makes it a list instead, laid out like an array: each comment kept
    // beside the element it was written beside, and one element to a line.
    // Without one the text is what is printed, byte for byte.

    /// A type, as a list where a comment was written among its elements.
    fn type_doc(&mut self, id: TypeId) -> Doc<'t> {
        let t = self.tree();
        match t.ty(id) {
            TypeView::Named { path, args, .. } if !args.is_empty() => {
                self.type_args(format!("{}<", t.path_text(path)), args, ">")
            }
            TypeView::Tuple { elems, .. } => self.type_args("(".into(), elems, ")"),
            // One element and no comma after it: `[T,]` does not parse.
            TypeView::Array { elem, .. } => {
                let ts = std::slice::from_ref(&elem);
                self.types_between("[".into(), ts, "]", Doc::Nil)
            }
            // The answer is outside the parameters' list, so a comment among
            // them breaks the list and leaves the answer on its last line.
            TypeView::Fn { params, ret, .. } => cat(vec![
                self.type_args("fn(".into(), params, ")"),
                text(" => "),
                self.type_doc(ret),
            ]),
            _ => text(type_text(t, id)),
        }
    }

    /// `open`, the types `ts`, and the `close` that ends them.
    fn type_args(&mut self, open: String, ts: &[TypeId], close: &'static str) -> Doc<'t> {
        self.types_between(open, ts, close, trailing_comma())
    }

    /// [`Build::type_args`], with `last` after the last type.
    fn types_between(
        &mut self,
        open: String,
        ts: &[TypeId],
        close: &'static str,
        last: Doc<'t>,
    ) -> Doc<'t> {
        let t = self.tree();
        let span = |t: &Tree, x: &TypeId| {
            let s = t.type_span(*x);
            (s.start, s.end)
        };
        let flat = || format!("{open}{}{close}", type_list(t, ts));
        let Some((lo, hi)) = self.commented(ts, span) else {
            return text(flat());
        };
        let l = self.list_of(ts, span, lo, hi, |b, x| b.type_doc(*x));
        let list = listed_between(text(open.clone()), l, text(close), Doc::SoftLine, last);
        list
    }

    /// Where the list `xs` begins and one past the bracket that closes it,
    /// when a comment is waiting between the two; `None` for a list printed as
    /// the line it is, which is every list with no element.
    fn commented<T>(
        &self,
        xs: &[T],
        span: impl Fn(&'t Tree, &T) -> (u32, u32),
    ) -> Option<(u32, u32)> {
        let (lo, hi) = self.bounds(xs, span);
        self.tv.any_in(lo, hi.saturating_sub(1)).then_some((lo, hi))
    }

    /// Where the list `xs` begins, and one past the token that ends it: its
    /// closing bracket, or whatever else follows its last element.
    fn bounds<T>(&self, xs: &[T], span: impl Fn(&'t Tree, &T) -> (u32, u32)) -> (u32, u32) {
        let t = self.tree();
        let lo = xs.first().map_or(u32::MAX, |x| span(t, x).0);
        let hi = xs
            .last()
            .map_or(u32::MAX, |x| self.tv.closer(span(t, x).1))
            .saturating_add(1);
        (lo, hi)
    }

    /// Just inside the bracket that opens a declaration's body, past its name
    /// and its generic parameters: a comment before the bracket is about the
    /// head, and goes above the declaration.
    fn inside_head(&self, name: Name, g: &[GenericParam]) -> u32 {
        let head = g.last().map_or(name.span.end, |p| {
            self.tv.closer(p.span.end).saturating_add(1)
        });
        self.tv.closer(head).saturating_add(1)
    }

    /// A declaration's generic parameters, with the `<` and `>` around them.
    fn generics_doc(&mut self, g: &'t [GenericParam]) -> Doc<'t> {
        let t = self.tree();
        let span = |_: &Tree, p: &GenericParam| (p.span.start, p.span.end);
        let Some((lo, hi)) = self.commented(g, span) else {
            return text(generics(t, g));
        };
        let l = self.list_of(g, span, lo, hi, |b, p| {
            let name = t.name(p.name);
            let bounds: Vec<Doc<'t>> = t
                .type_list(p.bounds)
                .iter()
                .map(|x| b.type_doc(*x))
                .collect();
            if bounds.is_empty() {
                text(name)
            } else {
                cat(vec![text(format!("{name}: ")), join(text(" + "), bounds)])
            }
        });
        listed(text("<"), l, text(">"))
    }

    /// [`param_text`], with the comments inside its type.
    fn param_doc(&mut self, p: &Param) -> Doc<'t> {
        match p.written_type() {
            Some(ty) => {
                let name = self.tree().name(p.name);
                cat(vec![text(format!("{name}: ")), self.type_doc(ty)])
            }
            None => text(self.tree().name(p.name)),
        }
    }

    /// [`lambda_head`], with the comments among its parameters.
    fn lambda_head_doc(&mut self, params: &'t [LambdaParamData], ret: Option<TypeId>) -> Doc<'t> {
        let t = self.tree();
        let span = |_: &Tree, p: &LambdaParamData| (p.span.start, p.span.end);
        let Some((lo, hi)) = self.commented(params, span) else {
            return text(lambda_head(t, params, ret));
        };
        let l = self.list_of(params, span, lo, hi, |b, p| {
            let name = t.text(p.name);
            match t.opt_type(p.ty) {
                // A comment between the name and its type has no line of its
                // own there, so it goes above the parameter it is inside.
                Some(a) => {
                    let lead = b.flush(p.span.start, t.type_span(a).start);
                    let d = cat(vec![text(format!("{name}: ")), b.type_doc(a)]);
                    with_lead(lead, d)
                }
                None => text(name),
            }
        });
        let answer = ret.map(|r| format!(": {}", type_text(t, r)));
        let close = text(format!("){} =>", answer.unwrap_or_default()));
        listed(text("fn("), l, close)
    }

    /// A pattern, as a list where a comment was written among its elements.
    fn pattern_doc(&mut self, p: PatId) -> Doc<'t> {
        let t = self.tree();
        let span = |t: &Tree, x: &Piece| x.span(t);
        let list = match t.pat(p) {
            PatView::Tuple { elems, span: at } if self.inside(at) => {
                let ps: Vec<Piece> = elems.iter().map(|x| Piece::Pat(*x)).collect();
                let lo = at.start.saturating_add(1);
                let l = self.list_of(&ps, span, lo, at.end, |b, x| b.piece(x));
                // `(a,)` is one element and a comma; without the comma it is
                // another pattern, so the comma stays on whatever the layout.
                let last = if elems.len() == 1 {
                    text(",")
                } else {
                    trailing_comma()
                };
                listed_between(text("("), l, text(")"), Doc::SoftLine, last)
            }
            // The alternatives read down, each after its `|`, the way a
            // binary run breaks: the operator first.
            // Only for a comment after the first alternative: one before it
            // or inside it is in front of the pattern, and goes above the line
            // the pattern begins, which is where the next read finds it.
            PatView::Or { alts, span: at }
                if self.tv.any_in(
                    alts.first().map_or(at.start, |f| t.pspan(*f).end),
                    at.end.saturating_sub(1),
                ) =>
            {
                let ps: Vec<Piece> = alts.iter().map(|x| Piece::Pat(*x)).collect();
                let mut bar = Doc::Nil;
                let l = self.list_of(&ps, span, at.start, at.end, |b, x| {
                    let d = cat(vec![bar.clone(), b.piece(x)]);
                    bar = text("| ");
                    d
                });
                alternatives(l)
            }
            PatView::Bind {
                name, sub: Some(s), ..
            } => return cat(vec![text(format!("{name} @ ")), self.pattern_doc(s)]),
            PatView::Array {
                elems,
                rest,
                span: at,
            } if self.inside(at) => {
                let mut ps: Vec<Piece> = elems.iter().map(|x| Piece::Pat(*x)).collect();
                let lo = at.start.saturating_add(1);
                if let Some(name) = rest {
                    let from = elems.last().map_or(lo, |x| t.pspan(*x).end);
                    ps.push(Piece::Rest(self.tv.closer(from), name));
                }
                let l = self.list_of(&ps, span, lo, at.end, |b, x| b.piece(x));
                listed(text("["), l, text("]"))
            }
            PatView::Path {
                path,
                dotted,
                payload: Some(pay),
                span: at,
                ..
            } if (pay.len > 0 || pay.rest) && self.inside(at) => {
                let head = path_base(t, path, dotted);
                // Just inside the payload's bracket.
                let lo = self
                    .tv
                    .closer(path.last().map_or(at.start, |s| s.end))
                    .saturating_add(1);
                if !pay.record {
                    let ps: Vec<Piece> = t
                        .pkids_at(pay.start, pay.len)
                        .iter()
                        .map(|x| Piece::Pat(*x))
                        .collect();
                    let l = self.list_of(&ps, span, lo, at.end, |b, x| b.piece(x));
                    listed(text(format!("{head}(")), l, text(")"))
                } else {
                    let fields = t.fpats_at(pay.start, pay.len);
                    let mut ps: Vec<Piece> = fields.iter().map(Piece::Field).collect();
                    if pay.rest {
                        let from = fields.last().map_or(lo, |f| f.span.end);
                        ps.push(Piece::Rest(self.tv.closer(from), None));
                    }
                    let l = self.list_of(&ps, span, lo, at.end, |b, x| b.piece(x));
                    let open = text(format!("{head} {{"));
                    listed_between(open, l, text("}"), Doc::Line, trailing_comma())
                }
            }
            _ => return text(pattern_str(t, p)),
        };
        list
    }

    /// Whether a comment is waiting between the brackets of `at`.
    fn inside(&self, at: Span) -> bool {
        self.tv
            .any_in(at.start.saturating_add(1), at.end.saturating_sub(1))
    }

    /// One element of a pattern's list.
    fn piece(&mut self, x: &Piece<'t>) -> Doc<'t> {
        let t = self.tree();
        match *x {
            Piece::Pat(p) => self.pattern_doc(p),
            Piece::Field(f) => {
                let name = t.text(f.name);
                match t.opt_pat(f.pattern) {
                    Some(q) => cat(vec![text(format!("{name}: ")), self.pattern_doc(q)]),
                    None => text(name),
                }
            }
            Piece::Rest(_, name) => text(format!("..{}", name.map_or("", |n| t.text(n)))),
        }
    }

    /// Parenthesizes only where precedence requires it.
    fn at(&mut self, e: ExprId, parent: u8) -> Doc<'t> {
        let d = self.expr(e);
        if expr_prec(self.tree(), e) < parent {
            cat(vec![text("("), d, text(")")])
        } else {
            d
        }
    }

    /// The head of a postfix chain.
    fn operand(&mut self, e: ExprId) -> Doc<'t> {
        let d = self.expr(e);
        if needs_parens(self.tree(), e) {
            cat(vec![text("("), d, text(")")])
        } else {
            d
        }
    }

    /// A whole `if` / `else if` / `else` chain, in one group, so that the
    /// moment any of it breaks all of it does. Keeping `{ a }` beside the
    /// condition and breaking only the tail gives a shape that depends on
    /// which branch happened to be longest.
    fn if_chain(&mut self, e: ExprId) -> Doc<'t> {
        let mut v = Vec::new();
        let mut node = e;
        let mut lead = "if (";
        loop {
            match self.tree().expr(node) {
                ExprView::If {
                    cond, then, else_, ..
                } => {
                    let c = self.expr(cond);
                    // The condition is its own group: a wide `if` need not mean
                    // a condition that did not fit.
                    v.push(group(cat(vec![
                        text(lead),
                        nest(cat(vec![Doc::SoftLine, c])),
                        Doc::SoftLine,
                        text(") {"),
                    ])));
                    let body = self.block_lines(then);
                    branch(&mut v, body);
                    lead = "} else if (";
                    node = else_;
                }
                ExprView::Block { block, .. } => {
                    let body = self.block_lines(block);
                    v.push(text("} else {"));
                    branch(&mut v, body);
                    v.push(text("}"));
                    break;
                }
                _ => {
                    let d = self.expr(node);
                    v.push(text("} else "));
                    v.push(d);
                    break;
                }
            }
        }
        group(cat(v))
    }

    /// The one expression of a block `e` that holds nothing else: no
    /// statement and no comment. A block whose `}` was never written is not
    /// printed at all: its declaration is kept as written.
    fn lone_tail(&self, e: ExprId) -> Option<ExprId> {
        let t = self.tree();
        let ExprView::Block { block, .. } = t.expr(e) else {
            return None;
        };
        let b = t.block(block);
        if b.stmts_len != 0 || self.tv.any_in(b.span.start, b.span.end.saturating_sub(1)) {
            return None;
        }
        t.opt(b.tail)
    }

    fn match_expr(&mut self, scrutinee: ExprId, arms: &[ArmData], span: Span) -> Doc<'t> {
        let s = self.expr(scrutinee);
        let head = group(cat(vec![
            text("match ("),
            nest(cat(vec![Doc::SoftLine, s])),
            Doc::SoftLine,
            text(") {"),
        ]));
        let mut lines = Vec::new();
        // From the first arm, or the `}` of a match with none: a comment
        // before the `{` is about the head, and goes above the match.
        let inside = arms
            .first()
            .map_or(span.end.saturating_sub(1), |a| a.span.start);
        // Where the arm after this one begins, or the `}` of the match.
        let ends: Vec<u32> = arms
            .iter()
            .skip(1)
            .map(|n| n.span.start)
            .chain(std::iter::once(span.end))
            .collect();
        for (i, a) in arms.iter().enumerate() {
            // A comment above an arm is about that arm, and a match is often
            // where the reasoning in a function lives.
            let above = self.tv.drain(inside, a.span.start);
            // The pattern is in front of the candidates rather than in them:
            // it is either one line of text, which measures the same in front
            // as inside, or broken by a comment, which says nothing about
            // whether the body fits beside the arrow.
            let pattern = self.pattern_doc(PatId(a.pattern));
            let mut h = Vec::new();
            if let Some(g) = self.tree().opt(a.guard) {
                let d = self.expr(g);
                h.push(text(" if "));
                h.push(d);
            }
            // The body sits bare beside the arrow when it fits on the line the
            // head ends on, and braced on lines of its own when it doesn't. A
            // block holding one expression and nothing else prints as that
            // expression, so both spellings come out alike.
            let head = cat(h);
            let lone = self.lone_tail(ExprId(a.body));
            let body = self.expr(lone.unwrap_or(ExprId(a.body)));
            let body = if lone.is_none() && self.tree().kind(ExprId(a.body)) == Kind::Block {
                body
            } else {
                group(cat(vec![
                    if_break(text("{"), Doc::Nil),
                    nest(cat(vec![Doc::SoftLine, body])),
                    Doc::SoftLine,
                    if_break(text("}"), Doc::Nil),
                ]))
            };
            let arm = cat(vec![pattern, head, text(" => "), body]);
            // After the comma: the comma belongs to the list and the comment
            // to the line, and a comment before it would be read as ending the
            // arm the next time the file is laid out.
            // What was written inside the arm and placed by nothing in it —
            // between the pattern and its arrow, say — goes above the arm.
            if let Some(c) = self.gathered(above, a.span.start, a.span.end.saturating_sub(1)) {
                lines.push(c);
            }
            let after = ends.get(i).copied().unwrap_or(span.end);
            let beside = self.trailing(a.span.end, after);
            lines.push(cat(vec![arm, text(","), beside]));
        }
        if let Some(c) = self.flush(inside, span.end.saturating_sub(1)) {
            lines.push(c);
        }
        cat(vec![
            head,
            nest(cat(vec![Doc::HardLine, join(Doc::HardLine, lines)])),
            Doc::HardLine,
            text("}"),
        ])
    }

    /// A postfix chain: `base`, then `.name`, `(args)`, `[i]`, `?` and `<T>`
    /// in the order they were written.
    ///
    /// Three candidate layouts, in order of preference, as one `Alt`:
    ///
    /// 1. all of it on one line;
    /// 2. **at the dots**, when there are two or more of them — and then at
    ///    *every* one of them, the first included. A chain is a pipeline, and
    ///    a pipeline whose first stage is on the line above the rest reads as
    ///    though that stage were something else. Two or more, because one dot
    ///    is not a chain, it is a call;
    /// 3. the same document laid out normally: the last argument of a call
    ///    **hugs** when it is a lambda, a block or a literal, so that the
    ///    call keeps its head on one line and that argument spills; failing
    ///    that each argument list breaks on its own.
    ///
    /// A dot is a dot: a field access breaks like a method call, and type
    /// arguments between the name and the call do not stop `.parse<T>()`
    /// being one. What makes a link a break point is that it starts with `.`,
    /// which is also what makes it readable at the start of a line.
    fn chain_expr(&mut self, e: ExprId) -> Doc<'t> {
        let mut links = Vec::new();
        let base = chain(self.tree(), e, &mut links);
        let base_doc = self.operand(base);

        // Each link is built once and cloned into every candidate: building it
        // twice would claim its comments twice, and the second copy would get
        // none of them.
        let mut assembled: Vec<Doc<'t>> = Vec::new();
        for l in &links {
            match *l {
                Link::Field(name) => assembled.push(text(format!(".{name}"))),
                Link::Call(xs, lo, hi) => {
                    let l = self.expr_list(xs, lo, hi);
                    let hug = xs.last().is_some_and(|x| huggable(self.tree(), *x));
                    assembled.push(args_doc(l, hug));
                }
                Link::Index(x) => {
                    let d = self.expr(x);
                    assembled.push(cat(vec![text("["), d, text("]")]));
                }
                Link::Try => assembled.push(text("?")),
                Link::TypeArgs(ts) => {
                    let d = self.type_args("<".to_string(), ts, ">");
                    assembled.push(d);
                }
            }
        }

        // Counted before `natural` is built, because the answer decides
        // whether the pieces have to survive being used twice. Most postfix
        // expressions are not chains, and building the one-line form by
        // *moving* the pieces into it costs nothing where a copy of every
        // argument's document used to be made and thrown away.
        let dots = links.iter().filter(|l| matches!(l, Link::Field(_))).count();
        if dots < 2 {
            // Not a chain: one call, whose arguments answer for themselves.
            let mut v = vec![base_doc];
            v.extend(assembled);
            return group(cat(v));
        }

        let natural = {
            let mut v = vec![base_doc.clone()];
            v.extend(assembled.iter().cloned());
            cat(v)
        };
        // Every link on its own line, the first included: all of it or none of
        // it. What a link does *within* its line is still the link's own
        // business, so a call in a chain hugs its trailing lambda exactly as
        // the same call would anywhere else.
        let mut tail = Vec::new();
        for (l, d) in links.iter().zip(&assembled) {
            if matches!(l, Link::Field(_)) {
                tail.push(Doc::HardLine);
            }
            tail.push(d.clone());
        }
        Doc::Alt {
            flat: Box::new(natural.clone()),
            next: Box::new(cat(vec![base_doc, nest(cat(tail))])),
            rest: vec![natural],
        }
    }
}

/// An argument list. Three candidates when the last argument has a shape of
/// its own to spill into — all on one line, **hugging** so that the head of the
/// call stays on its line while that argument breaks, or one argument to a
/// line — and the plain bracketed form otherwise.
fn args_doc<'s>(l: Listed<'s>, hug: bool) -> Doc<'s> {
    // A comment among the arguments puts each on a line of its own, so there
    // is no head line left to hug on.
    if l.commented {
        return listed(text("("), l, text(")"));
    }
    let ds = l.items;
    // The earlier arguments have to fit on the head line for a hug to mean
    // anything, so one that breaks rules it out. An empty list has no last
    // argument to hug either.
    //
    // Asked before anything is built, because an argument list that is not
    // hugging needs only the plain form and can be *moved* into it. Building
    // the plain form first and returning it meant every call in the program
    // paid for a copy of every one of its arguments' documents, and a
    // document is the whole subtree.
    let (last, earlier) = match ds.split_last() {
        Some((last, earlier)) if hug && !earlier.iter().any(breaks) => (last, earlier),
        _ => return bracketed("(", ds, ")"),
    };
    let mut v = vec![text("(")];
    for d in earlier {
        v.push(d.clone());
        v.push(text(", "));
    }
    v.push(force(last.clone()));
    v.push(text(")"));
    let plain = bracketed("(", ds, ")");
    Doc::Alt {
        flat: Box::new(plain.clone()),
        next: Box::new(cat(v)),
        rest: vec![plain],
    }
}

/// `<head>` and a body on lines of its own, always — the shape every
/// declaration with members is printed in.
fn braced<'s>(head: &str, body: Doc<'s>) -> Doc<'s> {
    cat(vec![
        text(head.to_string()),
        nest(cat(vec![Doc::HardLine, body])),
        Doc::HardLine,
        text("}"),
    ])
}

/// The braced body of a struct or an enum declaration: one member to a line,
/// always, with a trailing comma.
///
/// This is not a width decision. A declaration is the shape a reader scans to
/// learn what a type is, and a member is a line of it however short the whole
/// would be, so `HardLine` rather than `Line` and a plain comma rather than an
/// `if_break` one. One member breaks like ten. The only body left on the head
/// line is the empty one — `struct S {}` — which has no member to give a line
/// to and no list to put a comma on, and which `struct_decl` and `enum_decl`
/// answer before they get here.
fn record<'s>(head: Doc<'s>, items: Vec<(Doc<'s>, Doc<'s>)>, trailing: Option<Doc<'s>>) -> Doc<'s> {
    // A body of nothing but a comment has no list to put a trailing comma on.
    if items.is_empty() {
        return cat(vec![head, braced(" {", trailing.unwrap_or(Doc::Nil))]);
    }
    // Each member, its comma, and then whatever was written beside it: the
    // comma belongs to the list and the comment to the line, and a comment
    // before the comma would be read as ending the member the next time the
    // file is laid out.
    let last = items.len().saturating_sub(1);
    let lines: Vec<Doc> = items
        .into_iter()
        .enumerate()
        .map(|(i, (member, beside))| {
            let mut line = vec![member, text(",")];
            line.push(beside);
            if i != last {
                line.push(Doc::HardLine);
            }
            cat(line)
        })
        .collect();
    let mut inner = vec![Doc::HardLine, cat(lines)];
    if let Some(c) = trailing {
        inner.push(Doc::HardLine);
        inner.push(c);
    }
    cat(vec![
        head,
        text(" {"),
        nest(cat(inner)),
        Doc::HardLine,
        text("}"),
    ])
}

/// Where the item written after the one beginning at `start` begins, or the end
/// of the file.
///
/// A comment beside a declaration must be claimed by that declaration and not
/// by the one under it, and the leading import run is printed *sorted* — so the
/// question is about the order the items were written in. `starts` is that
/// order, which is ascending: the parser reads the items front to back.
fn written_after(starts: &[u32], start: u32) -> u32 {
    let i = starts.partition_point(|s| *s <= start);
    starts.get(i).copied().unwrap_or(u32::MAX)
}

/// The declarations, with each `derive` moved to sit directly on the type it
/// is about — its documentation above it, then the derives, then the type —
/// when that type is declared in this file. A `derive` for anything else is
/// left exactly where it was, because moving it would be a guess.
///
/// Each returned group is emitted with no blank line inside it and the usual
/// paragraph break above it. The declaration is a field of its own rather than
/// the last element of a list, so that there is no group without one.
fn derive_groups<'a>(t: &Tree, items: &[&'a Item]) -> Vec<(Vec<&'a Item>, &'a Item)> {
    // Matched on the text a name was written with, which is what it was when
    // the name was a `String`: two declarations spelled the same are the same
    // name whatever their spans are.
    fn declares<'t>(t: &'t Tree, item: &Item) -> Option<&'t str> {
        match item {
            Item::Struct(d) => Some(t.name(d.name)),
            Item::Enum(d) => Some(t.name(d.name)),
            Item::TypeAlias(d) => Some(t.name(d.name)),
            _ => None,
        }
    }
    // A `derive` may only name a type declared in the same module, so a
    // one-segment path is the whole of what can be matched here.
    fn derives_for<'t>(t: &'t Tree, item: &Item) -> Option<&'t str> {
        let Item::Derive(d) = item else { return None };
        let TypeView::Named { path, args, .. } = t.ty(d.self_ty) else {
            return None;
        };
        match path {
            [only] if args.is_empty() => Some(t.text(*only)),
            _ => None,
        }
    }

    // Which declaration each `derive` belongs above, if any here does. It may
    // have been written above it or below it; either way it ends up on it.
    // The first declaration of each name, as `position` would find it.
    let mut first: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (i, x) in items.iter().enumerate() {
        if let Some(name) = declares(t, x) {
            first.entry(name).or_insert(i);
        }
    }
    let attach: Vec<Option<usize>> = items
        .iter()
        .map(|item| first.get(derives_for(t, item)?).copied())
        .collect();

    // Each declaration's derives, in the order they were written.
    let mut derives: Vec<Vec<&Item>> = vec![Vec::new(); items.len()];
    for (d, a) in items.iter().zip(&attach) {
        if let Some(list) = a.and_then(|i| derives.get_mut(i)) {
            list.push(*d);
        }
    }
    let mut out: Vec<(Vec<&Item>, &Item)> = Vec::new();
    for ((item, a), mine) in items.iter().zip(&attach).zip(derives) {
        if a.is_some() {
            continue;
        }
        out.push((mine, *item));
    }
    out
}

/// A branch of an `if` chain between its braces; an empty one closes up.
fn branch<'s>(v: &mut Vec<Doc<'s>>, body: Doc<'s>) {
    if !matches!(body, Doc::Concat(ref b) if b.is_empty()) {
        v.push(nest(cat(vec![Doc::Line, body])));
        v.push(Doc::Line);
    }
}

/// `{ tail }`, or a block on lines of its own. An empty one closes up.
fn block_doc<'s>(inner: Doc<'s>) -> Doc<'s> {
    if matches!(inner, Doc::Concat(ref v) if v.is_empty()) {
        return text("{}");
    }
    group(cat(vec![
        text("{"),
        nest(cat(vec![Doc::Line, inner])),
        Doc::Line,
        text("}"),
    ]))
}

// -- the shape of an expression --------------------------------------------

/// One postfix operator applied to whatever is to its left.
///
/// `Copy`, because every field is an id or a slice of the tree rather than a
/// borrow of a node: the three passes `chain_expr` makes over a `Vec<Link>`
/// while calling `&mut self` printers are no longer a borrow-checker
/// negotiation.
#[derive(Clone, Copy)]
enum Link<'t> {
    Field(&'t str),
    /// The arguments, and the span they were written in: from the end of
    /// the callee to the end of the call.
    Call(&'t [ExprId], u32, u32),
    Index(ExprId),
    Try,
    TypeArgs(&'t [TypeId]),
}

/// Splits a postfix chain into the thing it starts from and the operators
/// applied to it, in source order.
///
/// `TupleIndex` is not one of them: `(t.0).1` needs parentheses that a chain
/// printed left to right has no way to put back, so a tuple index ends the
/// chain and is printed as the base.
fn chain<'t>(t: &'t Tree, e: ExprId, links: &mut Vec<Link<'t>>) -> ExprId {
    match t.expr(e) {
        ExprView::Field { base, name, .. } => {
            let b = chain(t, base, links);
            links.push(Link::Field(name));
            b
        }
        ExprView::Call { callee, args, span } => {
            let b = chain(t, callee, links);
            links.push(Link::Call(args, t.span(callee).end, span.end));
            b
        }
        ExprView::Index { base, index, .. } => {
            let b = chain(t, base, links);
            links.push(Link::Index(index));
            b
        }
        ExprView::Try { base, .. } => {
            let b = chain(t, base, links);
            links.push(Link::Try);
            b
        }
        ExprView::Generic { base, args, .. } => {
            let b = chain(t, base, links);
            links.push(Link::TypeArgs(args));
            b
        }
        _ => e,
    }
}

/// Whether a trailing argument has a shape of its own that a wide call can
/// spill into, rather than one that would have to be indented as a unit.
fn huggable(t: &Tree, e: ExprId) -> bool {
    match t.kind(e) {
        Kind::Lambda | Kind::Array | Kind::StructLit => true,
        k => k.is_block_like(),
    }
}

/// Whether the broken form of an expression is narrower than its one-line
/// form — that is, whether there is anything inside it to break.
fn breakable(t: &Tree, e: ExprId) -> bool {
    match t.expr(e) {
        ExprView::Array { .. }
        | ExprView::Tuple { .. }
        | ExprView::Call { .. }
        | ExprView::StructLit { .. }
        | ExprView::Binary { .. }
        | ExprView::Lambda { .. } => true,
        ExprView::Field { .. }
        | ExprView::Index { .. }
        | ExprView::Try { .. }
        | ExprView::Generic { .. } => {
            let mut links = Vec::new();
            let base = chain(t, e, &mut links);
            links.iter().filter(|l| matches!(l, Link::Field(_))).count() >= 2
                || links
                    .iter()
                    .any(|l| matches!(l, Link::Call(a, ..) if !a.is_empty()))
                || breakable(t, base)
        }
        ExprView::TupleIndex { base, .. } | ExprView::Unary { operand: base, .. } => {
            breakable(t, base)
        }
        _ => t.kind(e).is_block_like(),
    }
}

/// A block-like expression may not head a postfix chain, so it gets parentheses
/// — a bare `{ … }` as much as an `if` or a `match`: `{ 1 }.abs()` does not
/// parse. So does anything that binds looser than a postfix operator.
fn needs_parens(t: &Tree, e: ExprId) -> bool {
    expr_prec(t, e) < 10 || t.kind(e).is_block_like()
}

/// The operands of one precedence level, left to right. The first carries no
/// operator; each of the rest carries the one written before it.
/// The operands of one run of `p`-precedence operators, left to right. The head
/// is returned rather than pushed, because it is the one operand with no
/// operator in front of it and a caller that had to remember that was a caller
/// that could forget.
fn spine(t: &Tree, e: ExprId, p: u8, out: &mut Vec<(ExprId, BinOp)>) -> ExprId {
    if let ExprView::Binary { op, lhs, rhs, .. } = t.expr(e) {
        if binop_prec(op) == p {
            // There is no run at the comparison rung: it does not associate,
            // so a comparison standing under a comparison was written inside
            // parentheses and is one operand rather than one more link.
            // Gathering it would print the chain the grammar refuses.
            let head = if p == CMP_PREC {
                lhs
            } else {
                spine(t, lhs, p, out)
            };
            out.push((rhs, op));
            return head;
        }
    }
    e
}

fn lambda_head(t: &Tree, params: &[LambdaParamData], ret: Option<TypeId>) -> String {
    let mut out = String::from("fn(");
    for (i, p) in params.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(t.text(p.name));
        if let Some(a) = t.opt_type(p.ty) {
            let _ = write!(out, ": {}", type_text(t, a));
        }
    }
    out.push(')');
    if let Some(r) = ret {
        let _ = write!(out, ": {}", type_text(t, r));
    }
    out.push_str(" =>");
    out
}

/// The text of a template, where every `$` is an escape as well: the printer
/// writes the holes itself, so a `$` in the text is content whatever follows
/// it.
fn template_text(t: &str) -> String {
    let mut out = String::new();
    let cs: Vec<char> = t.chars().collect();
    for (i, &c) in cs.iter().enumerate() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '$' => out.push_str("\\$"),
            c => match literal_escape(&cs, i) {
                Some(e) => out.push_str(&e),
                None => out.push(c),
            },
        }
    }
    out
}

/// The precedence ladder of SPEC 6.1, lowest to highest. Parentheses are
/// printed only where they change the parse — the source's own are not in the
/// tree, so re-adding all of them would grow the file every time it is
/// formatted.
fn binop_prec(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 1,
        BinOp::And => 2,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => CMP_PREC,
        BinOp::BitOr => 4,
        BinOp::BitXor => 5,
        BinOp::BitAnd => 6,
        BinOp::Add | BinOp::Sub => 7,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 8,
    }
}

/// The rung `==` `!=` `<` `<=` `>` `>=` share, and the one rung of the ladder
/// that is **non-associative**: `a < b < c` is a parse error rather than a bug
/// waiting to happen (SPEC 6.1). Both operands of a comparison must therefore
/// bind tighter than a comparison, which makes a parenthesis around a
/// comparison operand of a comparison load-bearing — `(a < 0) != (b < 0)` is
/// the only way to write that expression, and dropping either parenthesis
/// writes a chain the parser will not read back.
const CMP_PREC: u8 = 3;

/// What the *left* operand of a `p`-precedence operator must bind at least as
/// tightly as to go without parentheses.
///
/// The ladder associates left, so a left operand may sit on its operator's own
/// rung — `a - b - c` is `(a - b) - c` and needs nothing written. The
/// comparison rung is the exception, and it is the whole reason this is a
/// function: there, the left operand is held to the same rung as the right
/// one, one above the operator.
fn left_bp(p: u8) -> u8 {
    if p == CMP_PREC {
        p.saturating_add(1)
    } else {
        p
    }
}

fn expr_prec(t: &Tree, e: ExprId) -> u8 {
    match t.expr(e) {
        // A lambda's body extends maximally to the right, so it is never a bare
        // operand.
        ExprView::Lambda { .. } => 0,
        ExprView::Binary { op, .. } => binop_prec(op),
        ExprView::Unary { .. } => 9,
        _ => 10,
    }
}

// -- the pieces that are always one line -----------------------------------

pub fn field_decl(t: &Tree, f: &FieldDecl) -> String {
    format!(
        "{}{}{}: {}",
        if f.exported { "export " } else { "" },
        if f.ghost { "ghost " } else { "" },
        t.name(f.name),
        type_text(t, f.ty)
    )
}

/// A tuple struct's constructor: its name, the generics it binds and the types
/// it holds. A record struct has none: it is built with a struct literal.
pub fn constructor(
    t: &Tree,
    name: &str,
    generic_params: List<GenericParam>,
    fields: List<TupleField>,
) -> String {
    format!(
        "{name}{}({})",
        generics(t, t.list(generic_params)),
        t.list(fields)
            .iter()
            .map(|f| type_text(t, f.ty))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub fn variant(t: &Tree, v: &Variant) -> String {
    match &v.payload {
        VariantPayload::None => t.name(v.name).to_string(),
        VariantPayload::Tuple(ts) => {
            format!("{}({})", t.name(v.name), type_list(t, t.type_list(*ts)))
        }
        // Closed up, as an empty struct is.
        VariantPayload::Record(fs) if fs.is_empty() => format!("{} {{}}", t.name(v.name)),
        VariantPayload::Record(fs) => format!(
            "{} {{ {} }}",
            t.name(v.name),
            t.list(*fs)
                .iter()
                .map(|f| field_decl(t, f))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// One parameter of a signature. `self` is written bare: the type it would
/// carry is the one the `impl` head already names.
fn param_text(t: &Tree, p: &Param) -> String {
    match p.written_type() {
        Some(ty) => format!("{}: {}", t.name(p.name), type_text(t, ty)),
        None => t.name(p.name).to_string(),
    }
}

/// What a caller has to write: the name, the generics it binds with their
/// bounds, and every parameter with the type it takes. No `fn` and no answer —
/// this is read against a call, not hovered over a declaration.
pub fn call_signature(t: &Tree, d: &FnDecl) -> String {
    let params = t
        .list(d.params)
        .iter()
        .map(|p| param_text(t, p))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{}{}({params})",
        t.name(d.name),
        generics(t, t.list(d.generics))
    )
}

pub fn signature(t: &Tree, d: &FnDecl) -> String {
    format!("fn {}: {}", call_signature(t, d), type_text(t, d.ret))
}

pub fn generics(t: &Tree, g: &[GenericParam]) -> String {
    if g.is_empty() {
        return String::new();
    }
    let inner = g
        .iter()
        .map(|p| {
            if p.bounds.is_empty() {
                t.name(p.name).to_string()
            } else {
                format!(
                    "{}: {}",
                    t.name(p.name),
                    t.type_list(p.bounds)
                        .iter()
                        .map(|b| type_text(t, *b))
                        .collect::<Vec<_>>()
                        .join(" + ")
                )
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{inner}>")
}

fn type_list(t: &Tree, ids: &[TypeId]) -> String {
    ids.iter()
        .map(|i| type_text(t, *i))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn type_text(t: &Tree, id: TypeId) -> String {
    match t.ty(id) {
        TypeView::Named { path, args, .. } => {
            let base = t.path_text(path);
            if args.is_empty() {
                base
            } else {
                format!("{base}<{}>", type_list(t, args))
            }
        }
        TypeView::SelfType { .. } => "Self".into(),
        TypeView::Unit { .. } => "()".into(),
        TypeView::Tuple { elems, .. } => format!("({})", type_list(t, elems)),
        TypeView::Array { elem, .. } => format!("[{}]", type_text(t, elem)),
        TypeView::Fn { params, ret, .. } => {
            format!("fn({}) => {}", type_list(t, params), type_text(t, ret))
        }
    }
}

/// How a literal prints a character that has no printable shape of its own, or
/// `None` for one that prints as itself.
///
/// The rule, and it is the same in every literal and in `core/buri/ast`'s
/// printer: a character `Char.isPrintable` says no to is written as an escape
/// and every other scalar is written as itself. `\n`, `\r`, `\t` and `\0` have
/// names; the rest go as `\u{…}` in lowercase hex. What is left — a letter, an
/// accent, an emoji — is its own bytes, so an author's `\u{41}` comes back as
/// `A`.
///
/// **Every unprintable character has to leave as an escape**, not only the
/// controls that are easy to remember. A carriage return once printed as
/// itself, so the file held a bare `\r` in the middle of a string; an editor
/// and a scripted edit both read the line as ending there, and `buri format`
/// had changed what the program said. `\0` and `DEL` had the same hole. So did
/// everything outside the C0 range: a `\u{feff}` came back as a byte-order
/// mark nobody could see, and a bidirectional override such as `\u{202e}` came
/// back as the character itself, which makes the line display in an order
/// other than the one it runs in.
///
/// The one exception is inside an emoji sequence, which `literal_escape`
/// decides because it needs the characters around this one.
///
/// The delimiters are the caller's business, because which of `"`, `'` and `$`
/// needs a backslash depends on what the literal is delimited by.
fn control_escape(c: char) -> Option<String> {
    match c {
        '\n' => Some("\\n".into()),
        '\r' => Some("\\r".into()),
        '\t' => Some("\\t".into()),
        '\0' => Some("\\0".into()),
        c if !standard_library::is_printable(c) => Some(format!("\\u{{{:x}}}", u32::from(c))),
        _ => None,
    }
}

/// A number literal as written, less the zeros before its first digit:
/// `007` is `7` and `00.5` is `0.5`. A prefixed literal such as `0x0F` keeps
/// its digits, whose width is part of what it says.
fn number(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.first() == Some(&b'0') && bytes.get(1).is_some_and(u8::is_ascii_alphabetic) {
        return raw;
    }
    let whole = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '_'))
        .unwrap_or(raw.len());
    let digits = raw.get(..whole).unwrap_or(raw);
    let first = digits.find(|c: char| c != '0' && c != '_').unwrap_or(whole);
    let from = match first {
        0 => 0,
        _ if first == whole => digits.rfind('0').unwrap_or(0),
        _ => first,
    };
    raw.get(from..).unwrap_or(raw)
}

/// `control_escape` for the character at `cs[i]` of a string or a template's
/// text, where the characters around it can keep an emoji whole.
///
/// **An emoji sequence prints as it was written**, though two of the
/// characters UTS #51 builds one from are invisible on their own. A zero-width
/// joiner stays itself between two Extended_Pictographic characters, the first
/// maybe carrying a `U+FE0F` or a skin tone, so a family or an astronaut with
/// a skin tone is not `👨\u{200d}👩\u{200d}👦`. A tag character stays itself
/// inside a flag's tag sequence: `U+1F3F4`, one or more of `U+E0020` to
/// `U+E007E`, then `U+E007F`. A joiner or a tag anywhere else is still an
/// escape, because there it is exactly the hidden character `control_escape`
/// is for. The variation selectors, the keycap mark and the skin tones are
/// printable, so they need no rule.
///
/// `core/buri/ast`'s `inEmojiSequence` is the same rule, and both read the
/// one `PICTOGRAPHIC` table. A template's holes break a sequence: each text
/// part is judged alone, in both printers.
fn literal_escape(cs: &[char], i: usize) -> Option<String> {
    let before = cs.get(..i)?;
    let (&c, after) = cs.get(i..)?.split_first()?;
    if in_emoji_sequence(before, c, after) {
        None
    } else {
        control_escape(c)
    }
}

/// Whether `c`, between `before` and `after`, is a joiner or a tag that an
/// emoji sequence holds.
fn in_emoji_sequence(before: &[char], c: char, after: &[char]) -> bool {
    let pictographic = |c: Option<&char>| c.is_some_and(|&c| standard_library::is_pictographic(c));
    let tag_spec = |c: &&char| ('\u{e0020}'..='\u{e007e}').contains(*c);
    match c {
        '\u{200d}' => {
            let base = match before {
                [.., base, '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}'] => Some(base),
                [.., base] => Some(base),
                [] => None,
            };
            pictographic(base) && pictographic(after.first())
        }
        '\u{e0020}'..='\u{e007f}' => {
            let spec_before = before.iter().rev().take_while(tag_spec).count();
            let opened = before.iter().rev().nth(spec_before) == Some(&'\u{1f3f4}');
            if c == '\u{e007f}' {
                opened && spec_before > 0
            } else {
                let spec_after = after.iter().take_while(tag_spec).count();
                opened && after.get(spec_after..).and_then(<[char]>::first) == Some(&'\u{e007f}')
            }
        }
        _ => false,
    }
}

fn quote_char(c: char) -> String {
    match c {
        '\'' => "'\\''".into(),
        '\\' => "'\\\\'".into(),
        c => match control_escape(c) {
            Some(e) => format!("'{e}'"),
            None => format!("'{c}'"),
        },
    }
}

/// A string literal, escaped.
///
/// The `$` case is the one that is about *meaning* rather than about spelling.
/// A `${` inside a string opens a hole, so a literal holding one has to keep
/// its backslash or the text comes back as a template — `"a\${x}b"` re-printed
/// as `"a${x}b"` is a different program, and one that does not compile. A `$`
/// anywhere else is an ordinary character and is left as it was written, so
/// `"$.tags[2]"` does not grow a backslash every time the file is formatted.
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    let cs: Vec<char> = s.chars().collect();
    for (i, &c) in cs.iter().enumerate() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            // A `$` is ordinary content, except before a `{`: that pair reads
            // back as the start of a hole, which would make this a template
            // rather than the string it came from.
            '$' if matches!(cs.get(i..), Some([_, '{', ..])) => out.push_str("\\$"),
            c => match literal_escape(&cs, i) {
                Some(e) => out.push_str(&e),
                None => out.push(c),
            },
        }
    }
    out.push('"');
    out
}

fn pattern_str(t: &Tree, p: PatId) -> String {
    match t.pat(p) {
        PatView::Wild { .. } => "_".into(),
        PatView::Bind { name, sub, .. } => match sub {
            Some(s) => format!("{name} @ {}", pattern_str(t, s)),
            None => name.to_string(),
        },
        // `raw` is the literal token's own text, which for `-1` is `"1"`: the
        // node's span starts at the `-` and the sign is the `negative` flag.
        PatView::LitInt { raw, negative, .. } | PatView::LitFloat { raw, negative, .. } => {
            format!("{}{}", if negative { "-" } else { "" }, number(raw))
        }
        PatView::LitStr { value, .. } => quote(value),
        PatView::LitChar { value, .. } => quote_char(value),
        PatView::LitBool { value, .. } => value.to_string(),
        PatView::Unit { .. } => "()".into(),
        // `(a,)` without its comma is `a` in parentheses, another pattern.
        PatView::Tuple { elems: [one], .. } => format!("({},)", pattern_str(t, *one)),
        PatView::Tuple { elems, .. } => {
            format!("({})", pattern_list(t, elems))
        }
        PatView::Array { elems, rest, .. } => {
            let mut parts: Vec<String> = elems.iter().map(|e| pattern_str(t, *e)).collect();
            if let Some(r) = rest {
                parts.push(match r {
                    Some(n) => format!("..{}", t.text(n)),
                    None => "..".into(),
                });
            }
            format!("[{}]", parts.join(", "))
        }
        PatView::Or { alts, .. } => alts
            .iter()
            .map(|a| pattern_str(t, *a))
            .collect::<Vec<_>>()
            .join(" | "),
        // What the parser could not read comes back as it was written. The
        // declaration around it is printed verbatim anyway — `regions` marks
        // every declaration a syntax error lands in — so this is the answer
        // that keeps the tokens rather than one that could be reached.
        PatView::Error { span } => t
            .text(Location {
                start: span.start,
                end: span.end,
            })
            .into(),
        PatView::Path {
            path,
            dotted,
            payload,
            ..
        } => {
            let base = path_base(t, path, dotted);
            let Some(pay) = payload else { return base };
            if !pay.record {
                return format!(
                    "{base}({})",
                    pattern_list(t, t.pkids_at(pay.start, pay.len))
                );
            }
            let mut parts: Vec<String> = t
                .fpats_at(pay.start, pay.len)
                .iter()
                .map(|f| match t.opt_pat(f.pattern) {
                    Some(q) => format!("{}: {}", t.text(f.name), pattern_str(t, q)),
                    None => t.text(f.name).to_string(),
                })
                .collect();
            if pay.rest {
                parts.push("..".into());
            }
            if parts.is_empty() {
                return format!("{base} {{}}");
            }
            format!("{base} {{ {} }}", parts.join(", "))
        }
    }
}

/// The path a variant pattern names, before its payload.
fn path_base(t: &Tree, path: &[Location], dotted: bool) -> String {
    let joined = path
        .iter()
        .map(|s| t.text(*s))
        .collect::<Vec<_>>()
        .join(".");
    // A dotted path is `.Variant`, so the one segment and the join of one
    // segment are the same string.
    if dotted {
        format!(".{joined}")
    } else {
        joined
    }
}

/// One element of a pattern's list: a pattern, a field of a record payload, or
/// the `..` that ends either list, with where it begins and its name.
#[derive(Clone, Copy)]
enum Piece<'t> {
    Pat(PatId),
    Field(&'t FieldPatData),
    Rest(u32, Option<Location>),
}

impl Piece<'_> {
    fn span(&self, t: &Tree) -> (u32, u32) {
        match *self {
            Piece::Pat(p) => {
                let s = t.pspan(p);
                (s.start, s.end)
            }
            Piece::Field(f) => (f.span.start, f.span.end),
            Piece::Rest(at, name) => (at, name.map_or(at.saturating_add(2), |n| n.end)),
        }
    }
}

fn pattern_list(t: &Tree, ps: &[PatId]) -> String {
    ps.iter()
        .map(|p| pattern_str(t, *p))
        .collect::<Vec<_>>()
        .join(", ")
}

// -- what formatting must not change ---------------------------------------

/// One comment of a file, as far as the formatter is concerned.
///
/// A comment is an element in its own right rather than a property of the token
/// it precedes, because that is exactly the confusion that let the formatter
/// delete one: trivia keyed by a *declaration's* offset is trivia that has
/// nowhere to go when the offset is a statement inside a body.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Shape {
    /// `//` and `/* */`, with each line trimmed — re-indenting a block comment
    /// is a layout change, not a loss.
    Comment(String),
    /// `///`
    Doc(String),
    /// `//!`
    ModuleDoc(String),
}

/// The comments of a lexed file in source order, with `doc_lines` reading a run
/// of `///` lines: what formatting must keep exactly.
/// A stranded `///` line is printed as the `//` comment it is, so that is
/// what it is counted as here.
fn shapes_of(text: &str, lexed: &Kept<'_>, module: &Module) -> Vec<Shape> {
    let mut out: Vec<Shape> = Vec::new();
    for (at, _) in &lexed.module_docs {
        let line = text.get(at.start as usize..at.end as usize).unwrap_or("");
        out.push(Shape::ModuleDoc(line.trim().to_string()));
    }
    for (_, tv) in &lexed.trivia {
        for c in &tv.comments {
            out.push(Shape::Comment(trim_lines(c.text(text))));
        }
        let stranded = stranded(text, module, tv.docs);
        for d in module.tree.doc_lines(tv.docs) {
            out.push(match stranded {
                true => Shape::Comment(format!("// {d}").trim_end().to_string()),
                false => Shape::Doc(d.trim().to_string()),
            });
        }
    }
    out
}

/// Whether the doc run `d` is one no declaration took: see
/// [`Module::stranded_docs`].
fn stranded(text: &str, module: &Module, d: crate::parsing::flat::Docs) -> bool {
    let first = module.tree.doc_locations(d).first();
    let marker = first.and_then(|l| text.get(..l.start as usize)?.rfind("///"));
    marker.is_some_and(|m| {
        module
            .stranded_docs
            .binary_search_by_key(&m, |s| s.start as usize)
            .is_ok()
    })
}

fn trim_lines(s: &str) -> String {
    s.lines().map(str::trim).collect::<Vec<_>>().join("\n")
}

/// The properties, rather than the shapes.
///
/// What the formatter *prints* is pinned by `cli/tests/formatting/`, a paired
/// `input.buri`/`expected.buri` for each decision it makes; a shape checked in
/// two places is a shape that has to be re-blessed in two places. What is left
/// here is the three claims no single case can make: that a comment survives
/// wherever it was written, that `source` refuses output it cannot vouch for,
/// and that a file with one of everything in it comes out inside the margin.
#[cfg(test)]
mod tests {
    use super::*;

    /// An import that did not parse comes back as it was written, comments
    /// inside it included, and the file is still formatted around it.
    #[test]
    fn a_broken_import_keeps_the_comment_inside_it() {
        let src = "from ? \"core/list\" import {\n    fold,\n    // c\n    map,\n};\n";
        let out = source_unchecked(src);
        assert_eq!(out, src, "unchecked:\n{out}");
        assert_eq!(source(src).as_deref(), Some(src));
    }

    /// The comments of `text`, read the way [`formatted`] reads them.
    fn comment_shape(text: &str) -> Vec<Shape> {
        let (parsed, kept) = read(text, Dialect::Source);
        shapes_of(text, &kept, &parsed.module)
    }

    /// Every line of `out` is inside the margin.
    #[track_caller]
    fn within_width(out: &str) {
        for line in out.lines() {
            assert!(
                line.chars().count() <= WIDTH,
                "a line is {} columns:\n{line}\nin:\n{out}",
                line.chars().count()
            );
        }
    }

    /// Formatting is a fixed point and keeps every comment.
    #[track_caller]
    fn stable(src: &str) -> String {
        let out = source_unchecked(src);
        assert_eq!(source_unchecked(&out), out, "not a fixed point:\n{out}");
        let (mut want, mut got) = (comment_shape(src), comment_shape(&out));
        want.sort();
        got.sort();
        assert_eq!(
            want, got,
            "a comment was lost formatting:\n{src}\ninto:\n{out}"
        );
        assert!(
            crate::parsing::parser::parse(&out, FileId(0))
                .errors
                .is_empty(),
            "the output does not parse:\n{out}"
        );
        out
    }

    /// Every other place a comment can be written, held to the one property
    /// that matters: none of them is a place it can be deleted.
    #[test]
    fn no_comment_is_ever_dropped() {
        for src in [
            "// above a declaration\nexport fn f(): Int { 1 }\n",
            "export fn f(): Int { 1 }\n// below the last declaration\n",
            "export struct S {\n  // about a field\n  export a: Int,\n  // and the last one\n}\n",
            "export enum E {\n  // about a variant\n  A,\n  // and the last one\n}\n",
            "export trait T {\n  /// what this does\n  fn f(self): Int;\n}\n",
            "impl S {\n  /// what this does\n  fn f(self): Int { 1 }\n}\n",
            "export context C {\n  // why this one\n  Clock: Fixed(),\n}\n",
            "test \"a test\" {\n  // about an assertion\n  assert.equal(1, 1);\n}\n",
            "export fn f(): Int {\n  let x = {\n    // inside a nested block\n    1\n  };\n  x\n}\n",
            "export fn f(): Int {\n  let x = if (true) {\n    // inside a branch\n    1\n  } else { 2 };\n  x\n}\n",
            "export fn f(): Int {\n  /* a block comment */\n  1\n}\n",
            "//! the module\n\n// and a declaration\nexport fn f(): Int { 1 }\n",
            // A run the printer has nowhere to put, so it is moved. All three
            // of these once printed a `///` above a `//` that the *next* run
            // swapped, because a gap between two tokens was printed in more
            // than one piece and only each piece was in the order the next
            // read of the file produces. The first is one sweep, the second is
            // two — a declaration's and the module's — and the third is a
            // documented run that used to be split off as a file header while
            // another import's comments printed under it.
            "from \"core/list\" export {\n  /// documented\n  fold,\n  // and a comment\n};\n",
            "from \"core/list\" export {\n  fold,\n  /// stranded\n};\n// below everything\n",
            "// a heading\n/// documented\n\nfrom \"core/str\" import * as s;\n\
             // about the other one\nfrom \"core/list\" import * as l;\n",
            // The same class again, in the blank line rather than in the
            // order: a comment with nowhere to go inside `[]`, printed by one
            // emission, and the mandatory blank line above the next
            // declaration printed by the next. The gap came back with the
            // blank on the other side of the comment, so `format` moved the
            // file on every other run. The second is the shape with the run
            // above the next declaration already there, which the first pass
            // has to agree with.
            "let e: List<Int> = [\n  // nothing in it\n];\nlet g: List<Int> = [];\n",
            "let e: List<Int> = [\n  // nothing in it\n];\n// about g\nlet g: List<Int> = [];\n",
        ] {
            stable(src);
        }
    }

    /// `source` refuses output it cannot vouch for, and a lost comment is
    /// something it cannot vouch for. This is the last line of defence: a
    /// construct nobody thought of leaves the file alone rather than damaging
    /// it.
    #[test]
    fn a_file_whose_comments_would_be_lost_is_left_alone() {
        let src = "export fn f(): Int {\n  // kept\n  1\n}\n";
        assert!(source(src).is_some());
        assert!(comment_shape(src).len() == 1);
        assert!(comment_shape(&source(src).unwrap()) == comment_shape(src));
    }

    /// The whole grammar at once: every construct, wide enough to have to
    /// wrap, with a comment in every place one can be written. This is the
    /// evidence that the corpus can be reformatted — under the width, a fixed
    /// point, and not one comment or paragraph break lost.
    #[test]
    fn a_file_of_every_construct_wraps_inside_the_width() {
        let out = stable(EVERY_CONSTRUCT);
        within_width(&out);
        // The three breaks the lexer used to forget: between two comment
        // paragraphs above one declaration, between a heading and the doc
        // comment under it, and between two fields of a struct.
        assert!(
            out.contains("---\n\n// A section heading, and then a sentence"),
            "the blank under a section heading was lost:\n{out}"
        );
        assert!(
            out.contains("---\n\n/// A signature with more parameters"),
            "the blank between a heading and a doc comment was lost:\n{out}"
        );
        assert!(
            out.contains("export b: U32,\n\n    // And the last one"),
            "the blank inside a struct body was lost:\n{out}"
        );
        assert!(
            out.contains(".None => 0,\n\n        // And a paragraph break"),
            "the blank inside a match was lost:\n{out}"
        );
        // Every wrapped shape this file exists to pin down.
        for want in [
            // one argument to a line, with a trailing comma
            "    assert.equal(\n        showAll(ctx, mark, value, fallback),\n",
            // every link of a chain on its own line, the first included, and
            // a trailing lambda hugging inside the link it belongs to
            "    let hexed = b\n        .mapCtx(ctx, fn(c, x) => {\n",
            "        })\n        .join(ctx, \"\");\n",
            "    let chained = list\n        .range(ctx, 0, 40)\n        .mapEveryOne(ctx)\n",
            // an operator run breaks together, operator first
            "        let heavy = self.a > 0\n            && self.b > 0\n",
            // a signature is a list of parameters
            "export fn noteResult<T, E, C: Allocator + Stdout>(\n    ctx: C,\n",
            // a list of anything goes one item to a line
            "let SEED: [U32] = [\n    1779033703,\n    3144134277,",
            "    let structured = Working {\n        a: t.0.wrapToU32(),\n",
            // once an `if` breaks, every branch is on lines of its own
            "    } else if (structured.a > 0) {\n        \"one\"\n    } else {\n",
        ] {
            assert!(out.contains(want), "missing:\n{want}\nin:\n{out}");
        }
    }

    /// One file with one of everything in it, written the way somebody types
    /// it — which is to say, over the margin nearly everywhere.
    ///
    /// It only has to *parse*: the formatter reads a tree and never asks what
    /// it means. What it is for is coverage of the printer, so every construct
    /// appears at least once at a width that forces it to wrap, and a comment
    /// appears in every position one can be written in.
    const EVERY_CONSTRUCT: &str = r##"//! Every construct the formatter knows, written wide enough that each of them
//! has to wrap.

// What this file is for: it is the formatter's own corpus, and it is here so
// that the rules below are checked against something with one of everything in
// it rather than against twelve snippets.

from "//lib/semantics" import { identity, constant, swap, triple, twice, largest, smallest, between, showAll, sortedShow, Pair, pair, flip, Boxed, Slot, slotOr };
from "core/str" import * as str;
from "core/list" import * as list;

// ---- types ------------------------------------------------------------------

// A section heading, and then a sentence about the declaration under it.
export type Pairing<T> = (T, T);

/// A table of constants, one to a line like every other list.
let SEED: [U32] = [1779033703, 3144134277, 1013904242, 2773480762, 1359893119, 2600822924, 528734635, 1541459225, 1116352408, 1899447441, 3049323471, 3921009573];

export struct Working {
  // The first word of the state.
  export a: U32,
  export b: U32,

  // And the last one, after a paragraph break.
  export h: U32,
}

export struct Meters(export Float);

export enum Shape {
  Circle(Float),
  Rect { width: Float, height: Float },
  // A variant with nothing in it.
  Empty,
}

export trait Weigh {
  /// What one of these weighs, given somewhere to allocate and a scale to
  /// read.
  fn weighWithEverything<C: Allocator + Stdout>(self, ctx: C, scale: Str, precision: Int): Float;
}

impl Weigh for Working {
  fn weighWithEverything<C: Allocator + Stdout>(self, ctx: C, scale: Str, precision: Int): Float {
    // A chain of one operator breaks as a list.
    let heavy = self.a > 0 && self.b > 0 && self.h > 0 && precision > 0 && scale.length() > 0 && self.a != self.b;
    if (heavy) { 1.0 } else { 0.0 }
  }
}

derive Equal, Ordered, Show for Meters;

export context Everything {
  Clock: Fixed(0),
  Allocator: System(),
}

// ---- functions --------------------------------------------------------------

/// A signature with more parameters than fit on one line.
export fn noteResult<T, E, C: Allocator + Stdout>(ctx: C, mark: Str, value: Result<T, E>, fallback: Result<T, E>): Result<T, E> {
  // A call with more arguments than fit.
  assert.equal(showAll(ctx, mark, value, fallback), "the shape of a wide call, one argument to a line");
  value
}

export fn everything<C: Allocator>(ctx: C, b: [U8], t: (Int, Int), o: Option<Int>): Str {
  // A trailing lambda hugs the call it is the last argument of.
  let hexed = b.mapCtx(ctx, fn(c, x) => {
    let n = x.toI64();
    str.fromChars(c, [HEX.charAt(n / 16).withDefault('0'), HEX.charAt(n % 16).withDefault('0')])
  }).join(ctx, "");
  // A chain of method calls breaks at the dots.
  let chained = list.range(ctx, 0, 40).mapEveryOne(ctx).filterTheRestOfThem(ctx).joinItAllUp(ctx, ", ");
  let structured = Working { a: t.0.wrapToU32(), b: t.1.wrapToU32(), h: b[0].withDefault(0).toI64().wrapToU32() };
  let templated = "first ${structured.a}, second ${structured.b}, and last ${structured.h}";
  let indexed = b[3];
  let turbo = list.empty<U8>();
  let tried = parseIt(ctx, hexed)?;
  let nested = {
    // A block with a comment in it never collapses.
    let inner = 1;
    inner
  };
  let branch = if (structured.a > 0 && structured.b > 0) { "both" } else if (structured.a > 0) { "one" } else { "neither" };
  let matched = match (o) {
    // Nothing is nothing.
    .None => 0,

    // And a paragraph break above the rest.
    .Some(n) if n > 100 => someRatherLongFunctionName(ctx, n, "with a string long enough to wrap"),
    .Some(n) => n,
  };
  let ctxd = context {
    ..ctx,
    Clock: Fixed(matched),
  };
  str.format(ctx, "${hexed} ${chained} ${templated} ${indexed} ${turbo} ${tried}", nested, branch, matched, ctxd)
  // The last word in the block.
}

test "every construct, and the width they all have to fit inside" {
  // An assertion wide enough to wrap.
  assert.equal(everything(Everything(), [1, 2, 3], (4, 5), .Some(6)), "a string that is long enough that the call around it cannot stay on one line");
  assert.isTrue([1, 0, 3].foldResultCtx(Everything(), fn(c, acc: [Int], x) => if (x == 0) { .Err("zero") } else { .Ok(acc.push(c, 100 / x)) }, list.empty<Int>()).isOk());
  // The last word in the test.
}

// A comment written below everything, which belongs to nothing.
"##;
}
