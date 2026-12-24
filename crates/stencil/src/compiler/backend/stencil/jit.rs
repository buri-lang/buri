//! The copy-and-patch code generator.
//!
//! Paper §4: "for each node, look up the stencil corresponding to the node's
//! configuration from the stencil library. It then copies the stencil's binary
//! code into the output buffer and patches the holes." That is `emit` and
//! `patch` below, and there is no other pass: no instruction selection beyond
//! the stencil key, no register allocator beyond the CPS assignment in
//! `regalloc`, no scheduling, and no peephole other than the fallthrough
//! elision the paper's continuation-passing makes free.
//!
//! # The frame, and the call convention
//!
//! Every SSA value gets a byte range in a frame. An aggregate lives **flat** in
//! that range at its real `middle::layout` offsets, so `MakeStruct`,
//! `GetField`, `GetPayload` and `GetTag` are frame-to-frame moves and there is
//! no boxing anywhere. A frame is
//!
//! ```text
//!   fp + 0            return area   (the callee writes here, the caller reads)
//!   fp + ret_size     parameters    (the caller writes here before `bl`)
//!   ...               locals
//!   fp + frame_size   the callee's frame begins
//! ```
//!
//! so a call is: write the arguments where the callee will look, `bl`, read the
//! return area. There is no push and no stack pointer: the callee's frame
//! address is `fp + frame_size`, a constant this function knows, and it is one
//! of the holes in the `call` stencil.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "three bounded quantities and nothing else. Frame offsets, which \
              accumulate the slot widths of one function's values and are \
              therefore bounded by the frame `frame_sigs` sized from the same \
              widths. Byte counts over the region — a stencil's length, a \
              branch displacement between two addresses inside it — which \
              cannot exceed code this emitter has already copied out. And \
              counters over tables it built itself: one entry per value or \
              block of the `ir::Code` in hand, so a use count is bounded by \
              the operands of a program already in memory. The one \
              subtraction, dropping a stencil's elided tail branch, runs only \
              where a tail branch was found — four bytes that exist on A64, \
              and the five of a `jmp rel32` on x86-64"
)]

use super::abi::{HoleName, Jump, Lit, Loc, Reg, Slot, StencilTarget, Word};
use super::library::{Hole, Library, Stencil};
use super::object::RelKind;
use super::region::{Region, Target};
use super::runtime;
use crate::compiler::backend::counts::{Counts, Site};
use crate::compiler::middle::ir;
use crate::compiler::middle::layout::{At, EnumLayout, EnumRepr, Layout, Layouts, Repr};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::{variant_types, FuncIdx, Tables, Ty};
use crate::hash::Map as HashMap;
use std::borrow::Cow;

// ---------------------------------------------------------------------------
// Hole values
// ---------------------------------------------------------------------------

/// Where a [`Jump`] hole goes.
#[derive(Clone, Debug)]
pub enum V {
    /// The address of a basic block, or a synthetic label, in the body
    /// being emitted.
    Blk(Label),
    /// The entry of a function.
    Fn(FuncIdx),
    /// A C symbol in this process, through a veneer.
    Ext(&'static str),
    /// A symbol this unit defines for itself: one of `glue.rs`'s helpers.
    ///
    /// Separate from [`V::Ext`] only because the name is chosen at emission
    /// time and cannot be a `&'static str`; the two are patched identically.
    Sym(Sym),
    /// The stencil laid out immediately after this one — the paper's "control
    /// is passed directly to the next operation", which costs zero bytes
    /// because the branch is dropped rather than patched.
    Fall,
}

/// What [`Jit::emit`] binds one hole to: a value of the class the hole's
/// [`Slot`] is declared in, so a hole is only ever handed a value its
/// relocation can hold.
///
/// The slot is kept as its [`Slot::code`], worked out where the bind is made:
/// most binds name a slot the call site spells, so the code is a constant
/// there, and finding a hole's bind is one integer compare per bind.
#[derive(Clone, Debug)]
pub struct Bind {
    slot: u64,
    val: Val,
}

/// What a [`Bind`] holds, by the class of its slot.
#[derive(Clone, Debug)]
enum Val {
    Lit(u64),
    Word(Datum),
    Jump(V),
}

/// A full-width datum: a [`Word`] hole's value.
#[derive(Clone, Debug)]
pub enum Datum {
    /// A literal: a constant, a mask, a pooled 64-bit datum.
    I(u64),
    /// A literal that **is an address inside the region** — a string literal's
    /// bytes, an abort message, a runtime helper's descriptor. Identical to
    /// `I` at emission time and distinguished from it for exactly one reason:
    /// the image cache has to know which pooled words move when the region is
    /// mapped somewhere else. See `cache.rs`.
    Ptr(u64),
    /// A C symbol in this process, as [`V::Ext`].
    Ext(&'static str),
    /// A symbol this unit defines for itself, as [`V::Sym`].
    Sym(Sym),
}

/// A name chosen at emission time, as [`Jit::sym`] holds it. A number rather
/// than the `String`, so that a stencil's binds need nothing dropped.
#[derive(Clone, Copy, Debug)]
pub struct Sym(u32);

impl Lit {
    #[inline]
    pub fn of(self, x: u64) -> Bind {
        Bind {
            slot: Slot::Lit(self).code(),
            val: Val::Lit(x),
        }
    }
}

impl Word {
    #[inline]
    fn bind(self, d: Datum) -> Bind {
        Bind {
            slot: Slot::Word(self).code(),
            val: Val::Word(d),
        }
    }

    pub fn lit(self, x: u64) -> Bind {
        self.bind(Datum::I(x))
    }

    pub fn ptr(self, x: u64) -> Bind {
        self.bind(Datum::Ptr(x))
    }

    pub fn ext(self, n: &'static str) -> Bind {
        self.bind(Datum::Ext(n))
    }

    pub fn sym(self, n: Sym) -> Bind {
        self.bind(Datum::Sym(n))
    }
}

impl Jump {
    #[inline]
    pub fn to(self, v: V) -> Bind {
        Bind {
            slot: Slot::Jump(self).code(),
            val: Val::Jump(v),
        }
    }
}

impl Bind {
    /// The literal, where this is one: what a folded twin's `imm12` takes.
    fn literal(&self) -> Option<u64> {
        match self.val {
            Val::Lit(x) | Val::Word(Datum::I(x)) => Some(x),
            _ => None,
        }
    }
}

/// `w` with `v` in the `imm12` field a fold left, of scale `scale`.
///
/// `Fit::fits` let `v` in, so a multiple of `scale` is below 4096 times it,
/// and any other `v` is below 256 in a load or store, whose unscaled form
/// (`ldur`/`stur`) has bit 24 clear, and bits 21 and 11:10 too.
fn lo12_word(w: u32, v: u32, scale: u32) -> u32 {
    if v.is_multiple_of(scale) {
        (w & !(0xfff << 10)) | ((v / scale) << 10)
    } else {
        (w & !(1 << 24 | 0xfff << 10)) | (v << 12)
    }
}

/// [`Jit::emit_key`]'s compiler bug: no stencil `key` in `lib`.
#[cold]
#[inline(never)]
fn no_stencil(key: KeyArg<'_>, lib: &Library) -> ! {
    crate::diagnostics::ice(&format!(
        "stencil: no stencil {} in {}",
        match key {
            KeyArg::Literal(k) | KeyArg::Spelled(k) => k.to_string(),
            KeyArg::At(i) => format!("#{i}"),
        },
        lib.config
    ))
}

/// [`Jit::emit_key`]'s compiler bug: stencil `key` has a hole for `slot`
/// that the call site bound nothing to.
#[cold]
#[inline(never)]
fn unbound(key: &str, slot: Slot) -> ! {
    crate::diagnostics::ice(&format!(
        "stencil: stencil {key} has an unbound hole {slot}"
    ))
}

/// The bind for hole `h`, where the caller named it. Asked for every hole of
/// every emitted stencil, so it is inlined. A symbol's code is
/// [`abi::NO_SLOT`](super::abi::NO_SLOT), which no bind has.
#[inline]
fn bind_of<'b>(binds: &'b [Bind], h: &Hole) -> Option<&'b Bind> {
    bind_for(binds, h.key)
}

/// The bind for the slot whose code is `key`.
#[inline]
fn bind_for(binds: &[Bind], key: u64) -> Option<&Bind> {
    binds.iter().find(|b| b.slot == key)
}

/// A stencil key, built without allocating ([`key!`]).
///
/// The library's longest name is 31 bytes, its fold and swap suffixes
/// included, so every key fits inline. A longer spelling keeps its first
/// [`KEY_INLINE`] bytes, which is longer than any name
/// (`every_shipped_name_is_shorter_than_a_key`), so it names no stencil and
/// the lookup misses as it would have.
#[derive(Clone, Default)]
pub struct Key {
    len: usize,
    inline: [u8; KEY_INLINE],
}

pub(super) const KEY_INLINE: usize = 32;

impl Key {
    pub fn as_str(&self) -> &str {
        self.inline
            .get(..self.len)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or_default()
    }
}

impl Key {
    fn push(&mut self, s: &str) {
        let _ = std::fmt::Write::write_str(self, s);
    }

    /// `n` in decimal, as `format!` writes it.
    fn push_number(&mut self, mut n: u64) {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        for d in digits.iter_mut().rev() {
            *d = b'0' + (n % 10) as u8;
            at -= 1;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let s = digits
            .get(at..)
            .and_then(|d| std::str::from_utf8(d).ok())
            .unwrap_or_default();
        self.push(s);
    }
}

/// One piece of a [`key!`].
pub trait KeyPart {
    fn spell(self, key: &mut Key);
}

impl KeyPart for &str {
    fn spell(self, key: &mut Key) {
        key.push(self);
    }
}

impl KeyPart for &String {
    fn spell(self, key: &mut Key) {
        key.push(self);
    }
}

impl KeyPart for std::borrow::Cow<'_, str> {
    fn spell(self, key: &mut Key) {
        key.push(&self);
    }
}

impl KeyPart for &std::borrow::Cow<'_, str> {
    fn spell(self, key: &mut Key) {
        key.push(self);
    }
}

impl KeyPart for u32 {
    fn spell(self, key: &mut Key) {
        key.push_number(u64::from(self));
    }
}

impl KeyPart for u64 {
    fn spell(self, key: &mut Key) {
        key.push_number(self);
    }
}

impl KeyPart for usize {
    fn spell(self, key: &mut Key) {
        key.push_number(self as u64);
    }
}

impl KeyPart for u8 {
    fn spell(self, key: &mut Key) {
        key.push_number(u64::from(self));
    }
}

/// A register spells its number.
impl KeyPart for Reg {
    fn spell(self, key: &mut Key) {
        key.push_number(self as u64);
    }
}

impl std::fmt::Write for Key {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        for (dst, b) in self.inline.iter_mut().skip(self.len).zip(s.as_bytes()) {
            *dst = *b;
        }
        self.len = (self.len + s.len()).min(KEY_INLINE);
        Ok(())
    }
}

impl std::ops::Deref for Key {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A stencil key as [`Jit::emit`] takes it.
///
/// Most emitted stencils are named by a literal (`"ret"`, `"jump"`,
/// `"decref/free"`), and a literal's address never changes, so the worker's
/// [`Literals`] answers it by address instead of hashing it into the library's
/// index on every emit.
#[derive(Clone, Copy)]
pub(crate) enum KeyArg<'k> {
    Literal(&'static str),
    Spelled(&'k str),
    /// A stencil already found, by its index in the library.
    At(usize),
}

impl From<&'static str> for KeyArg<'static> {
    fn from(s: &'static str) -> KeyArg<'static> {
        KeyArg::Literal(s)
    }
}

impl<'k> From<&'k Key> for KeyArg<'k> {
    fn from(k: &'k Key) -> KeyArg<'k> {
        KeyArg::Spelled(k.as_str())
    }
}

/// Library indices of the literal keys a worker has emitted, by the literal's
/// address: open addressing, so each literal asks the library once however
/// the linker laid the literals out.
struct Literals {
    /// The library the indices are into.
    lib: *const Library,
    /// `(address, length, index)`, or zeros for an empty slot.
    slots: [(usize, u32, u32); LITERAL_SLOTS],
}

/// How long, in bytes of code, a conditional branch waits for its block
/// before [`Jit::island`] gives it a `b` to reach it through.
///
/// A64's `imm19` reaches 1 MiB forward. The island is planted before the first
/// piece of code ([`Jit::put_code`]) copied at or past this age, so each branch
/// it serves is at most one piece past it, and the island holds a `b` per
/// branch that came of age since the last one: at most a `b` per word of that
/// piece. The 64 KiB under the megabyte covers both, for any piece under 32
/// KiB: a stencil or a hand-assembled body.
const ISLAND_AGE: u64 = (1 << 20) - (1 << 16);

/// Several times the literal keys the emitter has, so probes stay short.
const LITERAL_SLOTS: usize = 1 << LITERAL_BITS;
const LITERAL_BITS: u32 = 10;

impl Default for Literals {
    fn default() -> Literals {
        Literals {
            lib: std::ptr::null(),
            slots: [(0, 0, 0); LITERAL_SLOTS],
        }
    }
}

impl Literals {
    /// The literals sit a few bytes apart, so the multiply spreads them.
    fn slot(key: &'static str) -> usize {
        let a = key.as_ptr() as u64;
        (a.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - LITERAL_BITS)) as usize
    }

    /// `key`'s index in `lib`, asking the library the first time. A full
    /// table, which takes more literals than the emitter has, overwrites.
    fn at(&mut self, lib: &Library, key: &'static str) -> Option<usize> {
        if !std::ptr::eq(self.lib, lib) {
            *self = Literals {
                lib,
                ..Literals::default()
            };
        }
        let id = (key.as_ptr() as usize, key.len() as u32);
        let home = Literals::slot(key);
        let at = (0..LITERAL_SLOTS)
            .map(|k| (home + k) % LITERAL_SLOTS)
            .find(|a| {
                self.slots
                    .get(*a)
                    .is_some_and(|s| s.0 == 0 || (s.0, s.1) == id)
            })
            .unwrap_or(home);
        let slot = self.slots.get_mut(at)?;
        if (slot.0, slot.1) == id {
            return Some(slot.2 as usize);
        }
        let (i, _) = lib.at(key)?;
        *slot = (id.0, id.1, i as u32);
        Some(i)
    }
}

#[derive(Clone, Copy)]
enum Fix {
    /// A `b`/`bl` whose target is a block of the function being emitted.
    Block { at: u64, blk: Label },
    /// The same, for a conditional branch whose `imm19` the cond fold made a
    /// hole. See `extract::fold_cond`.
    BlockCond { at: u64, blk: Label },
}

/// One generated helper, as [`Jit::helper_symbols`] answers it.
pub struct HelperSymbol {
    pub name: String,
    /// Where its bytes start and end within the part.
    pub at: u64,
    pub end: u64,
    /// Whether `name` is program-wide ([`super::glue::shared_symbol`]).
    pub shared: bool,
}

pub struct Jit<'a> {
    pub(crate) lib: &'static Library,
    /// What each intrinsic key the program names is emitted as.
    pub(crate) routes: &'a super::route::Routes<'a>,
    /// Which machine's fields are being patched.
    ///
    /// The one axis this file has: a stencil's bytes are clang's, so *where* a
    /// hole is and *what* a patch writes are the instruction set's business
    /// and nothing else's. `abi::StencilTarget::is_arm64` is the question, and
    /// every place below that asks it says what the two answers are.
    pub(crate) target: StencilTarget,
    pub region: Region,
    layouts: Layouts<'a>,
    /// The type tables, for the questions a `Layout` does not answer — what a
    /// closure type's parameter and result types are (the open-coded `list.*`
    /// loops).
    pub(crate) tables: &'a Tables,
    /// Per function: (frame size, return offsets, parameter offsets).
    ///
    /// **Borrowed, not owned, and computed once for the whole emission.** It is
    /// a whole-*program* table — a call site needs the callee's frame whether or
    /// not this unit owns the callee — so computing it inside `plan` made the
    /// emitter O(units × program): at 104k lines and 367 units it walked a 121k
    /// line program 367 times, which was 2,378 ms of a 3,184 ms emission and
    /// most of `Layouts::compute`. `mod.rs::emit_units` computes it beside
    /// `lower::run`, which is where the other whole-program work already is.
    frames: &'a Dense<FuncIdx, FrameSig>,
    /// Section offset of each function of *this unit*; zero for a function the
    /// unit does not own. It is what the object's symbol table is written from
    /// — not what a call site reads, because every call is a relocation
    /// (see [`Jit::call_reloc`]).
    entries: Dense<FuncIdx, u64>,
    /// The unit of the function being laid out. A callee's body is read only
    /// where it shares this unit ([`Jit::pin_call_values`]).
    unit: u32,
    /// The function being laid out, and where its entry is.
    here: Option<(FuncIdx, u64)>,
    /// Each operation that names its place when it aborts, in layout order
    /// ([`Placed`]).
    pub placed: Vec<Placed>,
    fixups: Vec<Fix>,
    /// Whether the code being laid out is being laid out again, with islands,
    /// because a conditional branch of the first try was out of reach of its
    /// block ([`Jit::in_reach`]).
    far: bool,
    /// Whether a conditional branch of this try was out of reach.
    too_far: bool,
    /// Where, under [`Jit::far`], the oldest conditional branch still waiting
    /// for its block will have waited [`ISLAND_AGE`] bytes; `u64::MAX`
    /// otherwise. [`Jit::put_code`] plants an island there ([`Jit::island`]).
    ///
    /// It may be early, never late: resolving a body's branches leaves it be,
    /// and an island that finds no branch of age plants nothing and answers
    /// the right address.
    island_due: u64,
    /// The end of the last stencil copied that ended in a store a reload
    /// right after it may be dropped for ([`Jit::head_skip`]), or
    /// `u64::MAX`. Only a stencil copied there asks; every label placed
    /// takes it back ([`Jit::label_here`]).
    stored: u64,
    /// The [`reload_mark`](super::library::reload_mark) of the store that
    /// ends there, which a stencil's head has to match.
    stored_mark: u32,
    /// The store [`Jit::head_skip`] last took back.
    stored_word: u32,
    /// The functions this unit generates for itself, in the order they were
    /// first asked for, and where each was laid out.
    ///
    /// A `Vec` and not a map because the order is the object's symbol order and
    /// `--check-reproducible` compares two builds byte for byte; the map beside
    /// it is only a lookup. `glue.rs` is the set, and its header is the
    /// argument.
    helpers: Vec<super::glue::Helper>,
    /// Each helper's [`Sym`], so a use neither spells nor copies its name.
    helper_ix: HashMap<super::glue::Helper, Sym>,
    /// [`Jit::layout_of`]'s answers, by type id. A part is one program's, so
    /// an id names one type for the part's whole life, and a frame slot asks
    /// once per value: an index here instead of hashing the type in
    /// `layouts`.
    by_type: Vec<Option<std::rc::Rc<Layout>>>,
    /// [`Jit::enum_layout`]'s answers, by the enum's type id, for the same
    /// reason.
    by_enum: Vec<Option<std::rc::Rc<EnumLayout>>>,
    /// [`Jit::slot_code`]'s answers for aggregates, by the type id: 0 not
    /// asked yet.
    slot_codes: Vec<u32>,
    /// Each helper's symbol, and whether it is program-wide
    /// ([`super::glue::shared_symbol`]) rather than this part's own.
    helper_names: Vec<(String, bool)>,
    /// Every [`Sym`]'s name, by its number.
    syms: Vec<String>,
    /// The [`Sym`] of each runtime row's symbol, by the key it runs
    /// ([`runtime::Entry::runs`]), so a call to a row named before
    /// neither spells the symbol again nor adds a name.
    runtime_syms: HashMap<&'static str, Sym>,
    /// Program-wide symbols already registered, so two types with one glue key
    /// share one body.
    shared_ix: HashMap<String, Sym>,
    /// Where each helper starts and ends within the part.
    helper_at: Vec<(u64, u64)>,
    /// The helpers a glue body being emitted for [`super::glue::Glue`] asked
    /// for, in order, so that the parts that reuse the body ask for them too.
    asks: Option<Vec<super::glue::Helper>>,
    /// Where each stencil's spilled constants were copied into this unit's
    /// pool, by stencil name. One copy per unit: the bytes are clang's
    /// `.rodata` and every copy of the stencil reads the same ones.
    spilled: HashMap<String, u64>,
    /// Where each type's counts live, memoised because the question is asked
    /// once per reference operation and answering it walks the type.
    pub(crate) counts: Counts,
    /// Which part of its unit this is, which is the namespace this part's
    /// generated helpers take their local symbols from
    /// ([`super::glue::symbol`]).
    part: usize,
    bufs: Box<Bufs>,
    /// Whether the program can fan out (`runtime::shares_counts`), so every
    /// count reads `buri_rt_shared_mask` (`emit.rs`'s `count_stencil`).
    pub(crate) shares: bool,
    /// The list a `list.push` being emitted is handed is released by the
    /// instruction after it, which the push may take over
    /// (`rtcall.rs::push`): set before the push, and cleared by a push that
    /// did.
    pub(crate) dies_next: bool,
    /// Holes this part's stencils patched, added to [`HOLES_PATCHED`] when
    /// the part is done rather than once per hole.
    pub(crate) patched: u64,
    /// Whether the code being emitted may call: `false` only while an
    /// instruction [`Jit::calls_out`] says calls nothing is, checked by
    /// [`Jit::emit`] in a debug build.
    #[cfg(debug_assertions)]
    may_call: bool,
    /// Of those, the ones each [`CopySite`] patched, added to
    /// [`HOLES_COPYING`] with them.
    pub(crate) copying: Copying,
}

/// Holes patched at each [`CopySite`].
#[derive(Default)]
pub(crate) struct Copying {
    arguments: u64,
    results: u64,
    returns: u64,
    edges: u64,
}

impl Copying {
    pub(crate) fn add(&mut self, site: CopySite, n: u64) {
        *match site {
            CopySite::Arguments => &mut self.arguments,
            CopySite::Results => &mut self.results,
            CopySite::Returns => &mut self.returns,
            CopySite::Edges => &mut self.edges,
        } += n;
    }
}

/// A place the emitter copies a value between frame slots: what
/// `BURI_PROFILE`'s `holes copying` lines count.
#[derive(Clone, Copy)]
pub(crate) enum CopySite {
    /// Into the callee's frame, before a call.
    Arguments,
    /// Out of the callee's frame, after a call.
    Results,
    /// Into the return area, at a `Return`.
    Returns,
    /// Into a block's parameters, on an edge.
    Edges,
}

/// [`CopySite`]'s variants by index, as `BURI_PROFILE` names them.
pub const COPIES: [&str; 4] = ["arguments", "results", "returns", "edges"];

static HOLES_COPYING: [std::sync::atomic::AtomicU64; COPIES.len()] =
    [const { std::sync::atomic::AtomicU64::new(0) }; COPIES.len()];

/// How many holes this process patched copying values at each of
/// [`COPIES`]'s sites.
pub fn holes_copying() -> [u64; COPIES.len()] {
    HOLES_COPYING
        .each_ref()
        .map(|n| n.load(std::sync::atomic::Ordering::Relaxed))
}

/// How many holes this process's stencils patched. `BURI_PROFILE` prints it,
/// because unlike instructions it is the same on every run.
static HOLES_PATCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`HOLES_PATCHED`].
pub fn holes_patched() -> u64 {
    HOLES_PATCHED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The two memo tables a `Jit` is worth keeping across the parts one worker
/// emits.
///
/// Both are caches of a pure function of the type tables — a layout, and
/// where a type's counts live — so an answer computed for one part is
/// the answer for the next one, and neither is an answer that *accumulates*.
/// That is `parallel::map_with`'s scratch contract exactly, and it is why the
/// parts of a unit cost one memo per **worker** rather than one per part:
/// filling a `Layouts` is the largest thing in a `Jit` that is not the emitted
/// bytes, and a part is small enough that paying for it per part would be most
/// of what dividing the unit bought.
pub(crate) struct Scratch<'a> {
    layouts: Layouts<'a>,
    counts: Counts,
    /// Storage, not answers: every table in it is cleared before it is read.
    /// Boxed, because a part moves its scratch in and out by value.
    bufs: Box<Bufs>,
}

/// The per-function tables the analyses below fill, kept from one function to
/// the next so their storage is allocated once per worker rather than once per
/// function. [`ir::Code::per_value_in`] hands one out cleared and refilled.
#[derive(Default)]
struct Bufs {
    /// The last function's [`Fn2`], whose tables the next one refills.
    st: Fn2,
    order: Vec<ir::BlockId>,
    skip: Vec<bool>,
    pin: ir::PerValue<Option<u32>>,
    width: ir::PerValue<u32>,
    uf: ir::PerValue<ir::ValueId>,
    of_root: ir::PerValue<Option<u32>>,
    wide: ir::PerValue<u32>,
    is_param: ir::PerValue<bool>,
    def_block: ir::PerValue<Option<ir::BlockId>>,
    after_def: ir::PerValue<u32>,
    /// [`Jit::lay_out`]'s: the dominator tree, each class's home (none
    /// where it did not run), and each block's slots: where its held and
    /// released ones end within the block, with the word skipped there, and
    /// where its released and held ones start in the frame.
    dom: super::homes::Dom,
    home: ir::PerValue<Option<ir::BlockId>>,
    /// Each value's [`READ_PAST`] and [`RELEASED`] bits: none where
    /// [`Jit::lay_out`] did not run.
    life: ir::PerValue<u8>,
    ends: ir::PerBlock<(u32, u32)>,
    free: ir::PerBlock<(u32, u32)>,
    starts: ir::PerBlock<[u32; 2]>,
    reads: ir::PerValue<BlockUses>,
    /// [`Fn2::sunk`]'s table, between `pin_call_values` and the emitter.
    sunk: ir::PerValue<Option<u32>>,
    /// The literals [`Jit::hoist`] moved to the entry block, each as its
    /// value, its block, its index there and its reads as a call's argument.
    hoisted: Vec<(ir::ValueId, ir::BlockId, u32, u32)>,
    kept: Vec<usize>,
    block_uses: ir::PerValue<BlockUses>,
    /// The last block stamp handed out ([`Bufs::stamps`]).
    stamp: u64,
    /// [`Jit::mark_calls`]'s flags per instruction, in block order.
    calls: Vec<u8>,
    /// [`Jit::mark_calls`]'s `GetField`s that read their element where it
    /// is (`Jit::fields_in_place`), by block and place, in block order.
    in_place: Vec<(ir::BlockId, usize)>,
    imm: ir::PerValue<u32>,
    /// [`Jit::layout`]'s visited marks, which are also each block's count
    /// of incoming edges; [`Fn2::npred`] between the layout and the emitter.
    seen: ir::PerBlock<u32>,
    stack: Vec<(ir::BlockId, usize)>,
    aliased: ir::PerValue<bool>,
    fixed: ir::PerValue<bool>,
    narrow: ir::PerValue<bool>,
    last: ir::PerValue<(u64, u32)>,
    touched: Vec<Option<usize>>,
    opnd: Operands,
    /// Boxed, as the scratch that holds these moves in and out of every part.
    literals: Box<Literals>,
    loops: Loops,
    grown: ir::PerValue<bool>,
    /// [`Jit::promote`]'s facts about each value.
    vars: ir::PerValue<Var>,
}

/// [`Jit::coalesce`]'s tables, which the analyses after it read: whether
/// anything merged into each class root, and where each value is defined.
struct Defs {
    grown: ir::PerValue<bool>,
    is_param: ir::PerValue<bool>,
    def_block: ir::PerValue<Option<ir::BlockId>>,
    after_def: ir::PerValue<u32>,
}

impl Bufs {
    /// [`Defs`], out of the buffers, for [`Bufs::put_defs`] to put back.
    fn take_defs(&mut self) -> Defs {
        Defs {
            grown: std::mem::take(&mut self.grown),
            is_param: std::mem::take(&mut self.is_param),
            def_block: std::mem::take(&mut self.def_block),
            after_def: std::mem::take(&mut self.after_def),
        }
    }

    fn put_defs(&mut self, d: Defs) {
        self.grown = d.grown;
        self.is_param = d.is_param;
        self.def_block = d.def_block;
        self.after_def = d.after_def;
    }

    /// The stamp of `code`'s block 0, block `b`'s being that plus `b`, for
    /// the tables whose rows name the block they describe by its stamp. No
    /// row an earlier function left in [`Bufs::reads`], [`Bufs::block_uses`]
    /// or [`Bufs::last`] carries one of these, so those tables are kept from
    /// one function to the next rather than cleared for each.
    fn stamps(&mut self, code: &ir::Code) -> u64 {
        // Stamp 0 is a row nothing wrote. A stamp a block is too many for
        // the stamps to run out.
        let base = self.stamp + 1;
        self.stamp += code.blocks().len() as u64;
        base
    }
}

/// Whether `v` is a slot class of its own: a root nothing merged into
/// ([`Jit::coalesce`]).
fn single(uf: &ir::PerValue<ir::ValueId>, grown: &ir::PerValue<bool>, v: ir::ValueId) -> bool {
    *uf.get(v) == v && !*grown.get(v)
}

/// What [`Jit::promote`] knows of one value.
#[derive(Clone, Copy)]
struct Var {
    /// The region the value is a loop variable of, numbered from one, or `0`.
    owner: u32,
    /// Inside its own region, how many more of its reads take a register than
    /// take the frame slot. A variable read mostly from its slot is one the
    /// edges write twice for little.
    gain: i32,
    /// The ways back to its header that hand it a next value that can't be
    /// made in its register, each a store and a reload a step.
    stuck: i32,
    /// Whether every read can take a register: one inside its own region.
    reg_ok: bool,
    /// Whether a read inside its own region takes the frame slot.
    slot_inside: bool,
    /// Whether it is read outside its own region.
    outside: bool,
}

/// What every instruction and terminator of one function reads, listed once.
///
/// Five analyses walk a function's operands, and `Inst::operands` is a match
/// and a push per operand each time. This is that walk done once, as one flat
/// list with a row per instruction and one per terminator. A terminator's row
/// is its own operands and then its edges' arguments.
#[derive(Default)]
struct Operands {
    /// Where each row starts in `ops`, and one past the last row.
    at: Vec<u32>,
    ops: Vec<ir::ValueId>,
    /// Each block's first row: its instructions', then its terminator's.
    first: ir::PerBlock<u32>,
}

impl Operands {
    fn fill(&mut self, code: &ir::Code) {
        let Operands { at, ops, first } = self;
        at.clear();
        ops.clear();
        *first = code.per_block_in(first, 0);
        for (id, row) in first.iter_mut() {
            let b = code.get(id);
            *row = at.len() as u32;
            for i in &b.insts {
                at.push(ops.len() as u32);
                i.operands(ops);
            }
            at.push(ops.len() as u32);
            b.term.operands(ops);
            for t in b.term.targets() {
                ops.extend_from_slice(&t.args);
            }
        }
        at.push(ops.len() as u32);
    }

    fn row(&self, r: usize) -> &[ir::ValueId] {
        crate::profile::work(crate::profile::Work::OperandListsRead, 1);
        let lo = ent(&self.at, r, 0) as usize;
        let hi = ent(&self.at, r + 1, 0) as usize;
        self.ops.get(lo..hi).unwrap_or_default()
    }

    /// What instruction `k` of block `b` reads.
    fn inst(&self, b: ir::BlockId, k: usize) -> &[ir::ValueId] {
        self.row(*self.first.get(b) as usize + k)
    }

    /// What block `b`, of `n` instructions, reads: its instructions' rows and
    /// its terminator's, in one slice.
    fn block(&self, b: ir::BlockId, n: usize) -> &[ir::ValueId] {
        crate::profile::work(crate::profile::Work::OperandListsRead, 1);
        let r = *self.first.get(b) as usize;
        let lo = ent(&self.at, r, 0) as usize;
        let hi = ent(&self.at, r + n + 1, 0) as usize;
        self.ops.get(lo..hi).unwrap_or_default()
    }

    /// Each row of block `b`, of `n` instructions: its instructions' and
    /// then its terminator's.
    fn rows(&self, b: ir::BlockId, n: usize) -> impl Iterator<Item = &[ir::ValueId]> {
        crate::profile::work(crate::profile::Work::OperandListsRead, n + 1);
        let r = *self.first.get(b) as usize;
        let at = self.at.get(r..r + n + 2).unwrap_or_default();
        at.windows(2).map(|w| match *w {
            [lo, hi] => self.ops.get(lo as usize..hi as usize).unwrap_or_default(),
            _ => &[],
        })
    }

    /// What block `b`'s terminator reads, its edges' arguments included.
    fn term(&self, code: &ir::Code, b: ir::BlockId) -> &[ir::ValueId] {
        self.row(*self.first.get(b) as usize + code.get(b).insts.len())
    }
}

impl<'a> Scratch<'a> {
    pub(crate) fn new(
        tables: &'a Tables,
        cycles: std::sync::Arc<crate::compiler::middle::layout::Cycles>,
    ) -> Scratch<'a> {
        Scratch {
            layouts: Layouts::with_cycles(tables, cycles),
            counts: Counts::default(),
            bufs: Box::default(),
        }
    }
}

/// Where a frame keeps its result: first, at `fp + 0` (this file's header).
pub(crate) const RET: u32 = 0;

/// How far apart, in instructions of one block, [`Jit::alias_parts`] and
/// [`Jit::forward_fields`] look between a value and its reads. Bounds their
/// scans, so a long block stays linear.
const WINDOW: usize = 32;

#[derive(Clone, Default)]
pub(crate) struct FrameSig {
    pub ret_size: u32,
    pub params: Vec<u32>,
    pub param_end: u32,
    pub size: u32,
}

fn round8(n: u32) -> u32 {
    (n + 7) & !7
}

// ---------------------------------------------------------------------------
// The analyses' side tables
// ---------------------------------------------------------------------------
//
// Every table the analyses below build per value or per block is an
// `ir::PerValue` or an `ir::PerBlock` made from the `ir::Code` in hand, and
// every index into one is a `ValueId` or a `BlockId` of that same code. What is
// left indexed by position is per instruction of one block, or a row of
// [`Operands`], read through `ent`.

/// Whether parameter `p` of a callee whose entry block is `entry` is passed on
/// nowhere: `coalesce` merges no other value into it, so the callee never
/// writes its slot.
fn passes_nowhere(entry: &ir::Block, p: usize) -> bool {
    entry
        .params
        .get(p)
        .is_some_and(|v| !entry.term.targets().any(|t| t.args.contains(v)))
}

/// Entry `i` of a table, or `d` when the table has none.
fn ent<T: Copy>(t: &[T], i: usize, d: T) -> T {
    t.get(i).copied().unwrap_or(d)
}

/// A literal zero on the right of an integer `/` or `%`, which is the one
/// constant that must **not** become a stencil immediate.
///
/// `sources.rs` puts SPEC 6.2's abort in the stencil itself, as
/// `if ((B) == 0) buri_rt_abort_div_zero();`. In the immediate variant `B`
/// reads `(uintptr_t)_JIT_K`, and `_JIT_K` is an `extern char[]` — an address
/// the stencil's own compiler proves non-null, so it deletes the guard. Every
/// other variant reads a frame slot or a register and keeps it.
///
/// Refusing the fold leaves the zero in a frame slot, where the guard is a real
/// comparison. A non-zero divisor still folds: there the deleted guard is a
/// guard that could not have fired.
fn zero_divisor(name: &str, tag: &str, k: u64) -> bool {
    let int = !matches!(tag, "f32" | "f64");
    // `-1` too, at a signed division: the immediate variant has no `MIN / -1`
    // guard (`sources.rs`), so only a slot's `-1` is checked.
    let minus_one = name == "div"
        && matches!(tag, "i64" | "i32" | "i16" | "i8")
        && matches!(k, u64::MAX | 0xFFFF_FFFF | 0xFFFF | 0xFF);
    int && (matches!(name, "div" | "rem") && k == 0 || minus_one)
}

/// What a register of [`Jit::regalloc`]'s holds.
#[derive(Clone, Copy)]
enum Held {
    /// A loop variable [`Jit::promote`] gave it, which is not the local
    /// allocator's to free.
    Promoted,
    Value(ir::ValueId),
}

/// The uses of one value within one block, for [`Jit::regalloc`] and
/// [`Jit::pin_call_values`].
#[derive(Clone, Copy, Default)]
struct BlockUses {
    /// The stamp of the block this entry describes ([`Bufs::stamps`]); any
    /// other block reads it as unused.
    stamp: u64,
    count: u32,
    /// Instruction indices, the terminator being one past the last.
    first: usize,
    last: usize,
}

/// Records a use of `o` at instruction `at` of the block stamped `stamp`.
/// Uses arrive in instruction order, so the latest is the last.
fn note_use(uses: &mut ir::PerValue<BlockUses>, stamp: u64, o: ir::ValueId, at: usize) {
    let u = uses.get_mut(o);
    if u.stamp == stamp {
        u.count += 1;
        u.last = at;
    } else {
        *u = BlockUses {
            stamp,
            count: 1,
            first: at,
            last: at,
        };
    }
}

/// The low bits of [`Jit::slot_code`] that say where a slot starts.
const SLOT_PHASE: u32 = 7;

/// A value read past the block that defines it, or a class [`Jit::lay_out`]
/// holds past its home for another reason.
const READ_PAST: u8 = 1;
/// A value whose bytes [`Jit::lay_out`] released at the end of its block.
const RELEASED: u8 = 2;

/// Whether `part` may live in `whole`'s bytes: not where those are released
/// at the end of their block and `part` is read past it.
fn may_alias(life: &ir::PerValue<u8>, whole: ir::ValueId, part: ir::ValueId) -> bool {
    (*life.get(whole) & RELEASED == 0) | (*life.get(part) & READ_PAST == 0)
}

/// `part` now lives in `whole`'s bytes, and so is released with them.
fn alias_life(life: &mut ir::PerValue<u8>, whole: ir::ValueId, part: ir::ValueId) {
    let released = *life.get(whole) & RELEASED;
    let l = life.get_mut(part);
    *l = (*l & READ_PAST) | released;
}

/// The offset of a class whose slot code is `c` ([`Jit::slot_code`]), laid
/// out at `end`: the first free byte, and the word skipped to align a class
/// before (zero for none), which the next one-word class takes.
fn place(c: u32, end: &mut (u32, u32)) -> u32 {
    let (at, gap) = end;
    let w = c & !SLOT_PHASE;
    if w == 8 {
        if *gap == 0 {
            *at += 8;
            *at - 8
        } else {
            std::mem::take(gap)
        }
    } else {
        let phase = c & SLOT_PHASE;
        if phase != 0 && *at % 16 != (phase - 1) * 8 {
            *gap = *at;
            *at += 8;
        }
        *at += w;
        *at - w
    }
}

/// The bytes of values, every one in a slot of its own, up to which a
/// function's slots are laid out [`in_turn`] rather than shared
/// ([`Jit::lay_out`]). Sharing saves at most this much of a frame, and costs
/// more to work out than laying slots out in turn.
const SHARED_FROM: u32 = 256;

/// [`Jit::slots`]' fresh slots, one after another from `base`: one for each
/// class `of_root` has no offset for yet. Answers where they end.
fn in_turn(
    code: &ir::Code,
    uf: &ir::PerValue<ir::ValueId>,
    wide: &ir::PerValue<u32>,
    of_root: &mut ir::PerValue<Option<u32>>,
    base: u32,
) -> u32 {
    let mut end = (base, 0);
    for v in code.value_ids() {
        if find(uf, v) == v && of_root.get(v).is_none() {
            *of_root.get_mut(v) = Some(place(*wide.get(v), &mut end));
        }
    }
    end.0
}

/// The representative of `v`'s slot class.
///
/// `uf` starts as the identity and [`Jit::coalesce`] only ever points a value
/// at a *root*, so the walk ends at a value that is its own parent.
fn find(uf: &ir::PerValue<ir::ValueId>, mut v: ir::ValueId) -> ir::ValueId {
    loop {
        let parent = *uf.get(v);
        if parent == v {
            return v;
        }
        v = parent;
    }
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl<'a> Jit<'a> {
    /// `cycles` is [`crate::compiler::middle::layout::Cycles`] over the same
    /// tables, computed **once for the emission** and handed to every unit.
    ///
    /// It used to be built here, which is `Layouts::new`, which is a walk of
    /// every constructor in the program followed by a strongly-connected-
    /// components pass — per unit. `layout.rs`'s own header says what that
    /// costs ("building one per unit made a native build quadratic in the
    /// number of units") and names
    /// `Layouts::with_cycles` as the answer; the LLVM backend took it and this
    /// one had not.
    pub(crate) fn new(
        lib: &'static Library,
        routes: &'a super::route::Routes<'a>,
        tables: &'a Tables,
        frames: &'a Dense<FuncIdx, FrameSig>,
        target: StencilTarget,
        scratch: Scratch<'a>,
        part: usize,
    ) -> Jit<'a> {
        Jit {
            lib,
            routes,
            target,
            region: Region::new(),
            layouts: scratch.layouts,
            tables,
            frames,
            entries: Dense::new(),
            unit: 0,
            here: None,
            placed: Vec::new(),
            fixups: Vec::new(),
            far: false,
            too_far: false,
            island_due: u64::MAX,
            stored: u64::MAX,
            stored_mark: 0,
            stored_word: 0,
            helpers: Vec::new(),
            helper_ix: HashMap::default(),
            by_type: Vec::new(),
            by_enum: Vec::new(),
            slot_codes: Vec::new(),
            helper_names: Vec::new(),
            syms: Vec::new(),
            runtime_syms: HashMap::default(),
            shared_ix: HashMap::default(),
            helper_at: Vec::new(),
            asks: None,
            spilled: HashMap::default(),
            counts: scratch.counts,
            bufs: scratch.bufs,
            part,
            shares: false,
            dies_next: false,
            patched: 0,
            #[cfg(debug_assertions)]
            may_call: true,
            copying: Copying::default(),
        }
    }

    /// The two memo tables back, for the next part this worker emits.
    ///
    /// Everything else a `Jit` holds is *this part's* — a region, a fixup list,
    /// a helper table whose indices are symbol names, a map of where this
    /// part's pool put a stencil's spilled constants — and is dropped here
    /// rather than reset, so a field added later cannot leak into the next part
    /// by being forgotten.
    pub(crate) fn into_scratch(self) -> Scratch<'a> {
        HOLES_PATCHED.fetch_add(self.patched, std::sync::atomic::Ordering::Relaxed);
        let c = &self.copying;
        for (total, n) in HOLES_COPYING
            .iter()
            .zip([c.arguments, c.results, c.returns, c.edges])
        {
            total.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        }
        Scratch {
            layouts: self.layouts,
            counts: self.counts,
            bufs: self.bufs,
        }
    }

    /// The symbol of a generated helper, registering it the first time it is
    /// asked for.
    ///
    /// Drop and copy glue gets its program-wide name
    /// ([`super::glue::shared_symbol`]); everything else is a local symbol of
    /// this part.
    pub(crate) fn helper(&mut self, h: super::glue::Helper) -> Sym {
        if let Some(asks) = &mut self.asks {
            asks.push(h.clone());
        }
        if let Some(s) = self.helper_ix.get(&h) {
            return *s;
        }
        let shared = super::glue::shared_symbol(&h, &mut self.layouts);
        if let Some(s) = shared.as_ref().and_then(|n| self.shared_ix.get(n)).copied() {
            self.helper_ix.insert(h, s);
            return s;
        }
        let (s, name) = match shared {
            Some(n) => {
                let s = self.sym(n.clone());
                self.shared_ix.insert(n.clone(), s);
                (s, (n, true))
            }
            None => {
                let n = super::glue::symbol(self.part, self.helpers.len());
                (self.sym(n.clone()), (n, false))
            }
        };
        self.helper_ix.insert(h.clone(), s);
        self.helpers.push(h);
        self.helper_names.push(name);
        s
    }

    /// A name for a [`V::Sym`] or a [`Datum::Sym`].
    pub(crate) fn sym(&mut self, name: String) -> Sym {
        self.syms.push(name);
        Sym(self.syms.len() as u32 - 1)
    }

    /// The [`Sym`] of the runtime symbol `entry` calls.
    pub(crate) fn runtime_sym(&mut self, entry: &runtime::Entry) -> Sym {
        if let Some(s) = self.runtime_syms.get(entry.runs) {
            return *s;
        }
        let s = self.sym(entry.symbol());
        self.runtime_syms.insert(entry.runs, s);
        s
    }

    /// The name [`Jit::sym`] gave `s`.
    fn sym_name(&self, s: Sym) -> &str {
        self.syms.get(s.0 as usize).map_or("", String::as_str)
    }

    /// Every helper this part generated, in the order it was laid out.
    pub fn helper_symbols(&self) -> Vec<HelperSymbol> {
        self.helper_names
            .iter()
            .zip(&self.helper_at)
            .map(|((name, shared), (at, end))| HelperSymbol {
                name: name.clone(),
                at: *at,
                end: *end,
                shared: *shared,
            })
            .collect()
    }

    /// Where `key` is in the library.
    fn index_of(&mut self, key: KeyArg<'_>) -> Option<usize> {
        match key {
            KeyArg::Literal(k) => self.bufs.literals.at(self.lib, k),
            KeyArg::Spelled(k) => self.lib.at(k).map(|(i, _)| i),
            KeyArg::At(i) => Some(i),
        }
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.lib.get(key).is_some()
    }

    /// [`Jit::has`], answered as the stencil's index.
    pub(crate) fn at(&self, key: &str) -> Option<usize> {
        self.lib.at(key).map(|(i, _)| i)
    }

    /// The name of the hole whose branch is the **last** instruction of the
    /// two-target stencil at `at` in the library — the only arm copy-and-patch
    /// can elide. Which one it is is clang's layout decision, not the
    /// emitter's, and it flips with the comparison. The `+fold` twin `emit`
    /// may pick ends in the same hole (`sources.rs` keeps no other), so the
    /// caller never has to know which one it gets.
    ///
    /// Borrowed out of the library rather than copied out of it, and the fold
    /// twin asked for by index: this is called twice per conditional branch
    /// the backend emits, and it used to allocate a `String` for the name, a
    /// second for the comparison and a third for `key+fold`.
    pub(crate) fn elidable_at(&self, at: usize) -> Option<Jump> {
        let s = self.lib.stencil(at)?;
        match s.holes.get(s.tail?)?.name {
            HoleName::Slot(Slot::Jump(j)) => Some(j),
            _ => None,
        }
    }

    /// `f`'s frame layout, borrowed from the program's table.
    pub(crate) fn frame_sig_of(&self, f: FuncIdx) -> &'a FrameSig {
        self.frames.get(f)
    }

    /// The layout of a source type directly, for the places the IR's `TypeId`
    /// is not the type wanted (a `[T]`'s element, a closure's return).
    pub(crate) fn layouts_of(&mut self, ty: Ty) -> std::rc::Rc<Layout> {
        self.layouts.shared(&ty)
    }

    /// The same answer, shared rather than copied — and without the `Ty` clone
    /// the owning form needs.
    ///
    /// `layout.rs`'s own note on [`Layouts::shared`] states the rule this
    /// exists for: "every caller in a loop over instructions must use this",
    /// because a `Layout` carries one `Vec<u32>` per variant and copying it
    /// per instruction is quadratic in the width of the widest enum a program
    /// touches. The reference-counting walk is that loop — it asks for a
    /// layout per field of per variant of per value it releases — and it was
    /// the largest single cost in emitting `core/orderedmap`.
    pub(crate) fn layout_shared(&mut self, ty: &Ty) -> std::rc::Rc<Layout> {
        self.layouts.shared(ty)
    }

    /// An interned enum's layout: its discriminant encoding and its variants.
    pub(crate) fn enum_layout(
        &mut self,
        prog: &ir::Program,
        e: ir::EnumTy,
    ) -> std::rc::Rc<EnumLayout> {
        let i = e.id().index();
        if let Some(Some(l)) = self.by_enum.get(i) {
            return std::rc::Rc::clone(l);
        }
        let l = self.layouts.of_enum(&prog.types.enum_head(e));
        self.by_enum.resize(self.by_enum.len().max(i + 1), None);
        self.by_enum
            .get_mut(i)
            .into_iter()
            .for_each(|at| *at = Some(std::rc::Rc::clone(&l)));
        l
    }

    /// A frame slot's bytes, a multiple of eight, with where the slot should
    /// start in its low bits ([`SLOT_PHASE`]): 0 anywhere, 1 at a multiple of
    /// sixteen, 2 eight past one. A class a multiple of sixteen bytes wide
    /// starts at a multiple of sixteen, the scale of the `ldr q`/`str q` that
    /// copy it, and a record so that its first field a multiple of sixteen
    /// bytes wide does, or anywhere when it has none.
    #[inline]
    fn slot_code(&mut self, prog: &ir::Program, t: ir::Type) -> u32 {
        let ir::Type::Agg(a) = t else {
            return if t == ir::Type::I128 { 16 | 1 } else { 8 };
        };
        match self.slot_codes.get(a.id().index()) {
            Some(&k @ 1..) => k,
            _ => self.new_slot_code(prog, a),
        }
    }

    /// [`Jit::slot_code`] of an aggregate not asked about yet.
    #[inline(never)]
    fn new_slot_code(&mut self, prog: &ir::Program, a: ir::Agg) -> u32 {
        let i = a.id().index();
        let l = self.layout_of(prog, a.id());
        let w = round8(l.size).max(8);
        let phase = match a {
            ir::Agg::Record(r) if w > 8 => {
                let owner = prog.type_info(r.id()).ty;
                let mut found = 0;
                for (ty, at) in prog.types.fields(r).iter().zip(l.fields.iter()) {
                    let fw = self.layouts.shared(ty).size;
                    if fw != 0 && fw.is_multiple_of(16) && !self.boxes(&owner, ty) {
                        found = 1 + (16 - at.bytes() % 16) % 16 / 8;
                        break;
                    }
                }
                found
            }
            _ => u32::from(w.is_multiple_of(16)),
        };
        self.slot_codes.resize(self.slot_codes.len().max(i + 1), 0);
        self.slot_codes
            .get_mut(i)
            .into_iter()
            .for_each(|k| *k = w | phase);
        w | phase
    }

    /// [`Jit::layout_of`], shared.
    pub(crate) fn layout_id_shared(
        &mut self,
        prog: &ir::Program,
        id: ir::TypeId,
    ) -> std::rc::Rc<Layout> {
        self.layout_of(prog, id)
    }

    /// Whether `middle::layout` put `field` behind a pointer inside `owner`,
    /// which it does for the field that would otherwise make the owner
    /// recursive.
    pub(crate) fn boxes(&self, owner: &Ty, field: &Ty) -> bool {
        self.layouts.boxes(owner, field)
    }

    /// Whether a source type owns a counted block anywhere inside it.
    pub(crate) fn rc_counted(&mut self, ty: &Ty) -> bool {
        self.counts.counted(self.tables, &mut self.layouts, ty)
    }

    /// Where a source type's counts live (`backend/counts.rs`).
    pub(crate) fn rc_sites(&mut self, ty: &Ty) -> std::rc::Rc<[Site]> {
        self.counts.sites(self.tables, &mut self.layouts, ty)
    }

    /// Counted payload fields inside a `PointerNiche` heap block.
    /// When `ty` is a [`EnumRepr::PointerNiche`] enum, returns its box variant
    /// and the field indices of its reference-counted payload fields.
    pub(crate) fn pointer_niche_counted(
        &mut self,
        ty: &Ty,
    ) -> Option<(
        crate::compiler::semantics::types::VariantId,
        Vec<crate::compiler::semantics::types::FieldId>,
    )> {
        let l = self.layouts.shared(ty);
        let Repr::Enum {
            repr: EnumRepr::PointerNiche { box_variant, .. },
            ..
        } = &l.repr
        else {
            return None;
        };
        let box_variant = *box_variant;
        let fields =
            crate::compiler::semantics::types::variant_types(self.tables, ty, box_variant.index())
                .into_iter()
                .enumerate()
                .filter(|(_, fty)| self.rc_counted(fty))
                .map(|(i, _)| crate::compiler::semantics::types::FieldId::declared(i))
                .collect();
        Some((box_variant, fields))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn allow_call(&mut self) {
        self.may_call = true;
    }

    pub(crate) fn rc_pointer_niche_fields(
        &mut self,
        ty: &Ty,
    ) -> Vec<crate::compiler::backend::counts::Field> {
        self.counts
            .pointer_niche_fields(self.tables, &mut self.layouts, ty)
    }

    /// How big a walk of one value of this type is (`Counts::weight`).
    pub(crate) fn rc_weight(&mut self, ty: &Ty) -> u32 {
        self.counts.weight(self.tables, &mut self.layouts, ty)
    }

    pub(crate) fn layout_of(&mut self, prog: &ir::Program, id: ir::TypeId) -> std::rc::Rc<Layout> {
        let i = id.index();
        if let Some(Some(l)) = self.by_type.get(i) {
            return std::rc::Rc::clone(l);
        }
        let l = self.layouts.shared(&prog.type_info(id).ty);
        self.by_type.resize(self.by_type.len().max(i + 1), None);
        self.by_type
            .get_mut(i)
            .into_iter()
            .for_each(|at| *at = Some(std::rc::Rc::clone(&l)));
        l
    }

    /// The same, for a type reached through another type's arguments rather
    /// than through the program's interner.
    pub(crate) fn layout_of_type(&mut self, ty: Ty) -> std::rc::Rc<Layout> {
        self.layouts.shared(&ty)
    }

    pub(crate) fn width_of(&mut self, prog: &ir::Program, t: ir::Type) -> u32 {
        self.width(prog, t)
    }

    pub(crate) fn slot_bytes_of(&mut self, prog: &ir::Program, t: ir::Type) -> u32 {
        self.slot_bytes(prog, t)
    }

    /// Bytes a value of this IR type occupies where it is *stored inside an
    /// aggregate* — its real width, not its frame slot's.
    fn width(&mut self, prog: &ir::Program, t: ir::Type) -> u32 {
        match t {
            ir::Type::I1 | ir::Type::I8 => 1,
            ir::Type::I16 => 2,
            ir::Type::I32 | ir::Type::F32 => 4,
            ir::Type::I64 | ir::Type::F64 | ir::Type::Ptr => 8,
            ir::Type::I128 => 16,
            ir::Type::Unit => 0,
            ir::Type::Agg(id) => self.layout_of(prog, id.id()).size,
        }
    }

    /// Bytes a value of this IR type occupies in a frame.
    fn slot_bytes(&mut self, prog: &ir::Program, t: ir::Type) -> u32 {
        self.slot_code(prog, t) & !SLOT_PHASE
    }

    /// The per-part tables, sized from the program.
    ///
    /// The frame layouts a call site needs are *not* computed here: they are a
    /// whole-program function of the program alone, so `emit_units` computes
    /// them once and every part borrows the same slice. What is left is the
    /// vector that is genuinely this part's — where each function was laid
    /// out — and it is a `memset`.
    pub fn plan(&mut self, prog: &ir::Program) {
        self.entries = prog.funcs.map(|_| 0);
        self.by_type.clear();
        self.by_enum.clear();
        self.slot_codes.clear();
    }
}

/// Every function's frame layout, from the program and the type tables alone:
/// where its result and its parameters are. Its locals are laid out when its
/// body is emitted ([`Jit::slots`]), which no other function's bytes depend on.
///
/// A free function and not a method because it is **whole-program and computed
/// once per emission**, not once per unit: stencil's calling convention is
/// frame-threaded — a call site writes its arguments at
/// `fp + frame_size(caller) + param_off(callee)` — so a caller's bytes depend on
/// its *callee's* `FrameSig` whether or not the two share a unit, and the table
/// cannot be restricted to a unit's own members. `mod.rs::emit_units` calls it
/// beside `lower::run` and hands every `Jit` the same slice; calling it from
/// `Jit::plan` made emission quadratic in the program (see `Jit::frames`).
///
/// `cycles` is the emission's own, which [`Scratch::new`] takes too.
pub(crate) fn frame_sigs(
    prog: &ir::Program,
    tables: &Tables,
    cycles: std::sync::Arc<crate::compiler::middle::layout::Cycles>,
) -> Dense<FuncIdx, FrameSig> {
    let mut layouts = Layouts::with_cycles(tables, cycles);
    // Every signature of the program is sized here, so an aggregate's size is
    // looked up by its `TypeId` rather than hashed into `layouts` each time.
    let mut sizes = prog.types.per_type(None);
    let mut width = |t: ir::Type| -> u32 {
        match t {
            ir::Type::I1 | ir::Type::I8 => 1,
            ir::Type::I16 => 2,
            ir::Type::I32 | ir::Type::F32 => 4,
            ir::Type::I64 | ir::Type::F64 | ir::Type::Ptr => 8,
            ir::Type::I128 => 16,
            ir::Type::Unit => 0,
            ir::Type::Agg(agg) => {
                if let Some(w) = *sizes.get(agg.id()) {
                    return w;
                }
                let w = layouts.shared(&prog.type_info(agg.id()).ty).size;
                *sizes.get_mut(agg.id()) = Some(w);
                w
            }
        }
    };
    let mut out = Dense::new();
    for f in prog.funcs.iter() {
        let mut fs = FrameSig::default();
        let mut at = RET + round8(width(f.sig.ret)).max(8);
        fs.ret_size = at;
        // A parameter of sixteen bytes or more starts on a multiple of
        // sixteen, which is the scale of the `q` loads and stores that copy
        // it: at an offset that is not, a copy past 256 bytes set the offset
        // up in a register first.
        for t in &f.sig.params {
            let w = round8(width(*t)).max(8);
            if w >= 16 {
                at = (at + 15) & !15;
            }
            fs.params.push(at);
            at += w;
        }
        fs.param_end = at;
        at += SCRATCH_WORDS as u32 * 8;
        fs.size = (at + 15) & !15;
        out.push(fs);
    }
    out
}

/// Words of scratch past the last local, inside every frame.
///
/// Sixteen for the emitter's own temporaries, then the C argument area a
/// runtime call marshals into and the words past it that the widening and
/// out-of-line-walk sequences take (`rtcall::CARG_WORD` through
/// `rtcall::RESERVED_WORDS`). The C argument area is not optional: a `crt`
/// stencil's arguments have to live **inside** this frame, because the first
/// byte past it is where a Buri callee's frame starts.
/// How wide a call result has to be for [`Jit::top_result`] to lay it where
/// its callee writes it. Narrower ones cost a few moves to copy out.
const TOP_FROM: u32 = 64;

pub(crate) const SCRATCH_WORDS: usize = super::rtcall::RESERVED_WORDS as usize;

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

/// A place in the body being emitted that a branch can name: a block of its
/// code, or a synthetic label [`Fn2::label`] handed out.
#[derive(Clone, Copy, Debug)]
pub struct Label(u32);

impl Label {
    /// The label of block `b`, which [`Labels::for_code`] gives a row.
    pub fn of(b: ir::BlockId) -> Label {
        Label(b.index() as u32)
    }
}

/// Where each [`Label`] of one body was laid out.
///
/// A row per block of the code first, from [`Labels::for_code`], then one per
/// label [`Labels::mint`] hands out. A body with no code (a runtime body, a
/// generated helper) names no block, so every label it reads is one it minted.
#[derive(Default)]
pub(crate) struct Labels(Vec<u64>);

#[expect(
    clippy::indexing_slicing,
    reason = "a label is a block of the code the table was sized for, or one `mint` pushed"
)]
impl Labels {
    /// A row per block of `code`, in `spare`'s storage.
    fn for_code(spare: &mut Labels, code: &ir::Code) -> Labels {
        let mut rows = std::mem::take(&mut spare.0);
        rows.clear();
        rows.resize(code.blocks().len(), 0);
        Labels(rows)
    }

    fn mint(&mut self) -> Label {
        self.0.push(0);
        Label((self.0.len() - 1) as u32)
    }

    fn place(&mut self, l: Label, at: u64) {
        self.0[l.0 as usize] = at;
    }

    fn at(&self, l: Label) -> u64 {
        self.0[l.0 as usize]
    }
}

/// Per-function emission state.
pub(crate) struct Fn2 {
    /// Byte offset of every value's frame slot.
    pub slot: ir::PerValue<u32>,
    /// The address each block and each synthetic label was laid out at.
    pub blk: Labels,
    pub frame: FrameSig,
    pub scratch: u32,
    /// The call result laid past the scratch words, where its callee's frame
    /// starts ([`Jit::top_result`]).
    pub top: Option<ir::ValueId>,
    /// The CPS register the level assigned a value, if any.
    pub reg: ir::PerValue<Option<Reg>>,
    /// Whether a value is a `Const` whose every use is an immediate operand,
    /// so that it is never materialised at all: it lives at [`Loc::Imm`].
    pub imm: ir::PerValue<bool>,
    /// For a value promoted across block boundaries: whether its frame slot has
    /// to be kept in step with its register, because something that cannot read
    /// a register reads it.
    pub wt: ir::PerValue<bool>,
    /// The region of each value [`Jit::promote`] put in a register, numbered
    /// from one, or `0`. Its register holds the value inside that region of
    /// [`Fn2::region`] and nowhere else.
    pub cross: ir::PerValue<u32>,
    /// The region of [`Jit::promote`]'s each block is in, numbered from one,
    /// or `0` for none.
    pub region: ir::PerBlock<u32>,
    /// The block being emitted.
    pub cur: ir::BlockId,
    /// The literal a value holds, when it is an `Inst::Const` a stencil can
    /// take as an immediate.
    pub constants: ir::PerValue<Option<u64>>,
    /// How many times each value is read, anywhere in the function.
    pub uses: ir::PerValue<u32>,
    /// Per `Const` a call's argument is pinned to, its index in its block: it
    /// is written at the call, not where it is defined
    /// ([`Jit::pin_call_values`]). [`AT_ENTRY`] for a literal [`Jit::hoist`]
    /// writes at the start of the entry block.
    pub sunk: ir::PerValue<Option<u32>>,
    /// Each block's count of incoming edges, one more for the entry.
    pub npred: ir::PerBlock<u32>,
    /// Each block's [`thread`], where it has one. Most functions have none,
    /// so this is a list, not a row per block.
    pub threads: Vec<Thread>,
    /// What `r2` holds where the code emitted so far ends, if a test left
    /// something there ([`Carry`]).
    pub carry: Option<Carry>,
    /// The value the block's last instruction defines and its closing test of
    /// literals reads first, which the definition writes to `r2` as well as to
    /// its slot so that the test need not load it (`Jit::chain_test`).
    pub r2_for: Option<ir::ValueId>,
    /// The loop variables whose slots are written where their loop is left
    /// (`exit_spills`), each beside the block whose start writes it, in
    /// block order.
    pub spills: Vec<(ir::BlockId, ir::ValueId)>,
    /// The lists of constant numbers (`Jit::constant_list`), whose count is
    /// `IMMORTAL`, so that counting them is no work at all.
    pub immortal: Vec<ir::ValueId>,
    /// The records of constant fields, and the constants, that only an edge
    /// passes (`Jit::late_records`). One is built where the edge copies it
    /// rather than where it is made, so the way that does not take it, such as
    /// `getOr`'s with the index in range, does not build it.
    pub late: Vec<Late>,
    /// Whether the function keeps its return address on entry (`enter`), so
    /// its calls are the `/bare` stencils and its returns `ret/lr`.
    pub lr: bool,
}

/// A record [`Fn2::late`] holds back: the `MakeStruct` that makes it, or,
/// with no type and no fields, a lone `Const`.
pub(crate) struct Late {
    pub value: ir::ValueId,
    pub block: ir::BlockId,
    pub ty: Option<ir::RecTy>,
    pub fields: Vec<ir::ValueId>,
}

/// A frame word, or a byte tag, that the last test emitted left in `r2`
/// (`ldbr/eq`, `ldbr/eq8`), so that a later test of the same bytes compares
/// the register.
///
/// It holds at `at` and only there: any stencil emitted since moves the end
/// of the code past it. It holds into a block placed at `at` where no edge
/// but the one falling through enters it.
#[derive(Clone, Copy)]
pub(crate) struct Carry {
    /// [`Carry::key`]'s.
    pub key: u64,
    pub at: u64,
}

impl Carry {
    /// The bytes a test read: its slot, and whether it read a byte tag there.
    pub fn key(slot: u32, byte: bool) -> u64 {
        u64::from(slot) << 1 | u64::from(byte)
    }
}

impl Default for Fn2 {
    fn default() -> Fn2 {
        Fn2::bare(FrameSig::default(), 0)
    }
}

impl Fn2 {
    /// The state of a body with no code: no values, no blocks, and `frame`
    /// with its scratch from `scratch`.
    pub fn bare(frame: FrameSig, scratch: u32) -> Fn2 {
        Fn2 {
            slot: ir::PerValue::default(),
            blk: Labels::default(),
            frame,
            scratch,
            top: None,
            reg: ir::PerValue::default(),
            imm: ir::PerValue::default(),
            wt: ir::PerValue::default(),
            cross: ir::PerValue::default(),
            region: ir::PerBlock::default(),
            cur: ir::BlockId::ENTRY,
            constants: ir::PerValue::default(),
            uses: ir::PerValue::default(),
            sunk: ir::PerValue::default(),
            npred: ir::PerBlock::default(),
            threads: Vec::new(),
            carry: None,
            r2_for: None,
            spills: Vec::new(),
            immortal: Vec::new(),
            late: Vec::new(),
            lr: false,
        }
    }

    pub fn label(&mut self) -> Label {
        self.blk.mint()
    }

    pub fn place(&mut self, l: Label, at: u64) {
        self.blk.place(l, at);
    }

    /// The byte offset of `v`'s frame slot.
    pub fn at(&self, v: ir::ValueId) -> u32 {
        *self.slot.get(v)
    }

    /// Where the frame of the call defining `dest` begins: past this frame,
    /// or where [`Jit::pin_call_values`] pinned the result in a later call's
    /// frame, so the callee writes it there.
    pub fn callee_base(&self, dest: ir::ValueId) -> u32 {
        if self.top == Some(dest) {
            return self.at(dest) - RET;
        }
        (self.at(dest) - RET).max(self.frame.size)
    }
    /// Where a value **lives**: a CPS register if one was assigned, the frame
    /// otherwise. This is the paper's "whether it operates on constants,
    /// registers, or stack locations".
    ///
    /// The home is where a definition writes and where an edge copy lands, and
    /// it is the same answer everywhere in the function. Where a *read* takes
    /// the value from is [`Fn2::loc`], which is not.
    pub fn home(&self, v: ir::ValueId) -> Loc {
        if self.is_imm(v) {
            return Loc::Imm;
        }
        self.reg_of(v).map_or(Loc::Frame, Loc::Reg)
    }

    /// Where a read in the block being emitted takes a value from.
    pub fn loc(&self, v: ir::ValueId) -> Loc {
        if self.is_imm(v) {
            return Loc::Imm;
        }
        self.read_reg(v).map_or(Loc::Frame, Loc::Reg)
    }

    /// The register a read in the block being emitted takes a value from, or
    /// `None` for its frame slot. A read that has no immediate form, such as a
    /// branch's condition, asks this: [`Jit::constants`] makes a value an
    /// immediate only when every read of it has one.
    ///
    /// [`Jit::promote`]'s register is only the value inside its region: the
    /// region is barrier-free and enterable only at its header, and neither
    /// holds one block further out. So a read outside it takes the frame slot,
    /// which `wt` had the edge keep in step for exactly this — the other half
    /// of the promotion, and the half that was missing. Without it a
    /// comparison one block past the loop read a register a call had already
    /// overwritten, and a `Bool` walk that recursed from two places answered
    /// `true` for every input (buri-lang/buri#47).
    pub fn read_reg(&self, v: ir::ValueId) -> Option<Reg> {
        let n = *self.cross.get(v);
        if n != 0 && n != *self.region.get(self.cur) {
            return None;
        }
        self.reg_of(v)
    }

    fn reg_of(&self, v: ir::ValueId) -> Option<Reg> {
        *self.reg.get(v)
    }

    /// Whether the start of block `b` writes a loop variable's slot
    /// ([`Fn2::spills`]), so that nothing may run `b`'s work in its place.
    pub fn spills_at(&self, b: ir::BlockId) -> bool {
        let at = self.spills.partition_point(|(y, _)| *y < b);
        self.spills.get(at).is_some_and(|(y, _)| *y == b)
    }

    fn is_imm(&self, v: ir::ValueId) -> bool {
        *self.imm.get(v)
    }
}

/// A node of [`Dominance`]'s graph: a block, or the virtual root that jumps
/// to every way in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Node {
    Root,
    Block(ir::BlockId),
}

/// A row per block of one code, and one for [`Node::Root`].
struct PerNode<T> {
    root: T,
    blocks: ir::PerBlock<T>,
}

impl<T: Default> Default for PerNode<T> {
    fn default() -> PerNode<T> {
        PerNode {
            root: T::default(),
            blocks: ir::PerBlock::default(),
        }
    }
}

impl<T: Clone> PerNode<T> {
    /// Every row `init`, a row per block of `code`, in this table's storage.
    fn refill(&mut self, code: &ir::Code, init: T) {
        self.blocks = code.per_block_in(&mut self.blocks, init.clone());
        self.root = init;
    }

    fn get(&self, n: Node) -> &T {
        match n {
            Node::Root => &self.root,
            Node::Block(b) => self.blocks.get(b),
        }
    }

    fn get_mut(&mut self, n: Node) -> &mut T {
        match n {
            Node::Root => &mut self.root,
            Node::Block(b) => self.blocks.get_mut(b),
        }
    }

    /// Every row, in [`Node`] order: the root's, then each block's.
    fn rows_mut(&mut self) -> impl Iterator<Item = &mut T> {
        std::iter::once(&mut self.root).chain(self.blocks.iter_mut().map(|(_, t)| t))
    }
}

/// One list per node, in two flat tables rather than a `Vec` each.
/// [`Jit::promote`] builds three of these per function with a loop in it, and
/// a `Vec` per block was most of its time.
struct Lists<I> {
    /// Where each node's list starts in `items`, and where it ends.
    span: PerNode<(u32, u32)>,
    items: Vec<I>,
    /// The pairs, sorted by node, while filling.
    pairs: Vec<(Node, I)>,
}

impl<I> Default for Lists<I> {
    fn default() -> Lists<I> {
        Lists {
            span: PerNode::default(),
            items: Vec::new(),
            pairs: Vec::new(),
        }
    }
}

impl<I: Copy> Lists<I> {
    /// A list per node of `code`, from `(node, item)` pairs, each list in the
    /// order its pairs come.
    fn fill(&mut self, code: &ir::Code, pairs: impl Iterator<Item = (Node, I)>) {
        self.pairs.clear();
        self.pairs.extend(pairs);
        // Stable, so each list keeps its pairs' order.
        self.pairs.sort_by_key(|(n, _)| *n);
        self.span.refill(code, (0, 0));
        for (n, _) in &self.pairs {
            self.span.get_mut(*n).1 += 1;
        }
        // `rows_mut` walks the nodes in the order the pairs are sorted in.
        let mut sum = 0u32;
        for s in self.span.rows_mut() {
            let n = s.1;
            *s = (sum, sum + n);
            sum += n;
        }
        self.items.clear();
        self.items.extend(self.pairs.iter().map(|(_, x)| *x));
    }

    fn of(&self, n: Node) -> &[I] {
        let (lo, hi) = *self.span.get(n);
        self.items.get(lo as usize..hi as usize).unwrap_or_default()
    }
}

/// What [`Jit::promote`] looks for its loops with, kept from one function to
/// the next.
#[derive(Default)]
struct Loops {
    preds: Lists<ir::BlockId>,
    dom: Dominance,
    barrier: ir::PerBlock<bool>,
    stamp: ir::PerBlock<u32>,
    members: Vec<ir::BlockId>,
    stack: Vec<ir::BlockId>,
    /// The back edges into a block with parameters, as `(header, source)`.
    edges: Vec<(ir::BlockId, ir::BlockId)>,
    /// Every promotable loop, once [`Loops::promotable`] has found them: its
    /// header and the range of [`Loops::blocks`] that is its blocks.
    found: Vec<(ir::BlockId, usize, usize)>,
    blocks: Vec<ir::BlockId>,
    /// [`Jit::promote`]'s: the header of each region it takes, and each read
    /// of a loop variable outside its own region, as `(variable, block)`, in
    /// order.
    headers: Vec<ir::BlockId>,
    outside: Vec<(ir::ValueId, ir::BlockId)>,
    /// [`join_feeds`]'s: each value that takes a loop variable's register
    /// on its way back to the header, as `(value, variable)`.
    joins: Vec<(ir::ValueId, ir::ValueId)>,
    /// How many integer and floating registers each region's variables
    /// took, region `n` at `n - 1`: the ones [`Jit::regalloc`] leaves alone
    /// in that region's blocks.
    taken: Vec<(usize, usize)>,
}

impl Loops {
    /// Every promotable loop, smallest first, in [`Loops::found`].
    ///
    /// `calls` is [`Jit::mark_calls`]'s flags per instruction, in block order.
    fn promotable(&mut self, code: &ir::Code, calls: &[u8]) {
        let Loops {
            preds,
            dom,
            barrier,
            stamp,
            members,
            stack,
            edges,
            found,
            blocks,
            ..
        } = self;
        *barrier = code.per_block_in(barrier, false);
        let mut at = 0;
        for (id, x) in barrier.iter_mut() {
            let n = code.get(id).insts.len();
            let flags = calls.get(at..at + n).unwrap_or_default();
            *x = flags.iter().any(|f| f & CALLS != 0);
            at += n;
        }
        preds.fill(
            code,
            code.iter()
                .flat_map(|(id, b)| b.term.targets().map(move |t| (Node::Block(t.block), id))),
        );
        // A loop is a header and every back edge into it. A back edge is any
        // edge whose target is not after its source in layout order; the loop
        // is the blocks that reach a source without passing the header, and it
        // is a real, *reducible* loop exactly when every predecessor of every
        // block in that set is in it too. That test is what makes the region
        // safe without a dominator tree: control cannot be inside the loop
        // without having come through the header, so a register filled at the
        // header is filled everywhere in it.
        //
        // The dominator tree is still worth having, as a filter: a back edge
        // whose header does not dominate its source is one the walk below
        // would abandon, and it would have walked back to the entry to find
        // that out. `lower` puts a `match`'s join block ahead of its arms, so
        // every arm of a wide `match` is such an edge, and walking each of
        // them was quadratic in the width.
        dom.compute(code, preds);
        edges.clear();
        for (p, b) in code.iter() {
            for t in b.term.targets() {
                let h = t.block;
                if h <= p && !code.get(h).params.is_empty() && dom.may_loop(h, p) {
                    edges.push((h, p));
                }
            }
        }
        edges.sort_unstable();
        edges.dedup();
        // One side table for every loop, told apart by a stamp, and the
        // members listed beside it: a table per loop was the other half of the
        // quadratic.
        *stamp = code.per_block_in(stamp, 0);
        let mut epoch = 0u32;
        found.clear();
        blocks.clear();
        let mut at = 0usize;
        while let Some(&(h, _)) = edges.get(at) {
            epoch += 1;
            let inside = |stamp: &ir::PerBlock<u32>, x: ir::BlockId| *stamp.get(x) == epoch;
            members.clear();
            stack.clear();
            *stamp.get_mut(h) = epoch;
            members.push(h);
            // `h` dominates each source, so the walk back from one meets the
            // header before it could meet the entry, and every predecessor of
            // a block it takes in is taken in too: the loop is closed by
            // construction. No block branches to itself (`ir::Code`), so no
            // source is `h`, and `edges` names each source once.
            while let Some(&(hh, p)) = edges.get(at) {
                if hh != h {
                    break;
                }
                at += 1;
                *stamp.get_mut(p) = epoch;
                members.push(p);
                stack.push(p);
            }
            while let Some(x) = stack.pop() {
                for q in preds.of(Node::Block(x)).iter().copied() {
                    if !inside(stamp, q) {
                        *stamp.get_mut(q) = epoch;
                        members.push(q);
                        stack.push(q);
                    }
                }
            }
            if members.iter().any(|x| *barrier.get(*x)) {
                continue;
            }
            let lo = blocks.len();
            blocks.extend_from_slice(members);
            found.push((h, lo, blocks.len()));
        }
        found.sort_unstable_by_key(|(h, lo, hi)| (hi - lo, *h));
    }
}

/// The bytes of code a part has room for at the start, per IR value of its
/// members ([`Jit::compile_part`]).
const CODE_PER_VALUE: usize = 80;

impl<'a> Jit<'a> {
    /// One **part** of a codegen unit: the members' bodies, back to back, the
    /// glue they asked for behind them, and the function-local branches
    /// resolved.
    ///
    /// `members` is a contiguous run of the unit's functions in ascending
    /// index, which is the order `ir::Program::funcs_by_unit` yields and
    /// therefore the order the object's symbols come out in. The whole unit is
    /// the parts' regions concatenated in part order
    /// ([`super::region::Emitted::append`]), so the symbols come out in the
    /// order a single-threaded emission would have produced. Deterministic
    /// emission is a cache requirement, not a nicety: `--check-reproducible`
    /// compares two builds byte for byte.
    ///
    /// **Nothing here reads the region's base**, which is what makes a part
    /// movable. A function's own branches are resolved before the next function
    /// is laid out and are relative; every other address this backend emits is
    /// a relocation.
    pub fn compile_part(&mut self, prog: &ir::Program, members: &[FuncIdx]) {
        self.plan(prog);
        // A part's code comes to 8 to 76 bytes an IR value, glue included,
        // so room for `CODE_PER_VALUE`, or a page for a part of runtime
        // bodies, lays it out without growing the buffer a doubling at a time.
        let values: usize = members
            .iter()
            .filter_map(|&i| prog.funcs.get(i).code())
            .map(ir::Code::values)
            .sum();
        let room = (CODE_PER_VALUE * values).max(4096);
        self.region.bytes.reserve_exact(room);
        for i in members {
            self.in_reach(|j| j.function(prog, *i));
        }
        // The helpers, after the bodies that asked for them. An index walk
        // rather than an iterator because emitting one may register another —
        // the drop glue of a `[[Str]]` block needs the drop glue of a `[Str]` —
        // and the list grows underneath the loop.
        let mut i = 0usize;
        while i < self.helpers.len() {
            let h = match self.helpers.get(i) {
                Some(h) => h.clone(),
                None => break,
            };
            let at = match self.helper_names.get(i) {
                Some((name, true)) => {
                    let name = name.clone();
                    self.shared_glue(prog, &h, name)
                }
                _ => self.in_reach(|j| j.emit_helper(prog, &h)),
            };
            self.helper_at.push((at, self.region.code_addr()));
            i += 1;
        }
        crate::profile::work(
            crate::profile::Work::PartCodeRegrown,
            usize::from(self.region.bytes.capacity() > room),
        );
    }

    /// One drop or copy glue body ([`super::glue::shared_symbol`]), laid out
    /// here from the bytes the first part to need it emitted.
    ///
    /// The body is emitted into a region of its own, so it is the same bytes
    /// whichever part emitted it and whichever part reuses it, and a part's
    /// object doesn't depend on which came first. It reads no function of the
    /// program, so it leaves no fixup behind: what it names is the runtime or
    /// another glue body, and both are relocations against a symbol. The
    /// helpers it asked for are asked for again here, in the same order, so
    /// this part defines every glue symbol the body names.
    fn shared_glue(&mut self, prog: &ir::Program, h: &super::glue::Helper, name: String) -> u64 {
        let key = (self.target, self.shares, name);
        let memo = self.tables.later::<super::glue::Glue>();
        let body = match memo.get(&key) {
            Some(body) => body,
            None => {
                let part = std::mem::take(&mut self.region);
                let spilled = std::mem::take(&mut self.spilled);
                self.asks = Some(Vec::new());
                self.in_reach(|j| j.emit_helper(prog, h));
                let asks = self.asks.take().unwrap_or_default();
                self.spilled = spilled;
                let emitted = std::mem::replace(&mut self.region, part).finish();
                memo.put(key, emitted, asks)
            }
        };
        for h in &body.asks {
            self.helper(h.clone());
        }
        self.region.splice(&body.emitted)
    }

    /// `lay_out`, once; or, when one of its conditional branches was out of
    /// reach of its block, twice, the second time with islands ([`Jit::far`]).
    ///
    /// The first try is the bytes code had before islands, so only code with
    /// a branch past an `imm19`'s reach — a function or glue body around a
    /// megabyte long — is laid out again. What the first try left beyond the
    /// code is the same the second time: a helper it asked for is asked for
    /// again, a pool slot is found again, and a function's tables are refilled.
    fn in_reach<R>(&mut self, mut lay_out: impl FnMut(&mut Self) -> R) -> R {
        let code = self.region.code_addr();
        let relocs = self.region.relocs.len();
        let (fixups, placed) = (self.fixups.len(), self.placed.len());
        let asks = self.asks.as_ref().map_or(0, Vec::len);
        let r = lay_out(self);
        if !self.too_far {
            return r;
        }
        self.region.truncate(code, relocs);
        self.stored = u64::MAX;
        self.fixups.truncate(fixups);
        self.placed.truncate(placed);
        if let Some(a) = &mut self.asks {
            a.truncate(asks);
        }
        (self.too_far, self.far) = (false, true);
        let r = lay_out(self);
        (self.far, self.island_due) = (false, u64::MAX);
        r
    }

    fn function(&mut self, prog: &ir::Program, fi: FuncIdx) {
        self.region.align_code(4);
        let f = prog.funcs.get(fi);
        let entry = self.label_here();
        *self.entries.get_mut(fi) = entry;
        self.here = Some((fi, entry));
        self.unit = f.unit;
        let frame = self.frame_sig_of(fi);

        match &f.body {
            ir::Body::Code(code) => {
                // The last function's tables, refilled: every field below is
                // cleared and written before anything reads it.
                let mut st = std::mem::take(&mut self.bufs.st);
                st.frame.clone_from(frame);
                // How often each value is read, which five of the analyses
                // below ask and used to count for themselves.
                let mut opnd = std::mem::take(&mut self.bufs.opnd);
                opnd.fill(code);
                st.uses = count_uses(code, &opnd, &mut st.uses);
                let mut order = self.layout(code);
                std::mem::swap(&mut st.npred, &mut self.bufs.seen);
                st.carry = None;
                // Before `slots`, whose `forward_fields` reads `Bufs::in_place`.
                st.lr = self.mark_calls(prog, code, &st.uses) && self.target.is_arm64();
                st.reg = code.per_value_in(&mut st.reg, None);
                st.wt = code.per_value_in(&mut st.wt, true);
                st.cross = code.per_value_in(&mut st.cross, 0);
                st.region = code.per_block_in(&mut st.region, 0);
                // Before `slots` too, which lays out a literal `hoist` may move
                // out of a loop this finds where `hoist` will write it.
                self.promote(
                    prog,
                    code,
                    &opnd,
                    &st.uses,
                    &mut st.reg,
                    &mut st.wt,
                    &mut st.cross,
                    &mut st.region,
                    &mut st.spills,
                );
                (st.scratch, st.frame.size, st.top) =
                    self.slots(prog, code, frame, &st.uses, &opnd, &order, &mut st.slot);
                std::mem::swap(&mut st.sunk, &mut self.bufs.sunk);
                self.regalloc(prog, code, &mut st.reg, &st.region, &st.uses, &opnd);
                checked_index_in_r2(code, &mut st);
                self.bufs.opnd = opnd;
                self.constants(
                    prog,
                    code,
                    &st.uses,
                    &mut st.constants,
                    &mut st.imm,
                    (&mut st.immortal, &mut st.late),
                );
                self.bufs.hoisted.clear();
                if !self.bufs.loops.edges.is_empty() {
                    self.hoist(code, &mut st);
                }
                // A lone constant an edge writes goes to its frame slot, so
                // one in a register or written elsewhere is made where it is.
                if !st.late.is_empty() {
                    let keep: Vec<bool> = (st.late.iter())
                        .map(|l| {
                            l.ty.is_some()
                                || (matches!(st.home(l.value), Loc::Frame)
                                    && st.sunk.get(l.value).is_none())
                        })
                        .collect();
                    let mut k = keep.iter();
                    st.late.retain(|_| *k.next().unwrap_or(&false));
                }
                st.blk = Labels::for_code(&mut st.blk, code);
                // A block a jump goes to past the tests has that jump as one
                // more way in, which the layout did not count.
                st.threads.clear();
                for (id, _) in code.iter() {
                    let Some(mut t) = thread(code, &st, id) else {
                        continue;
                    };
                    // A comparison the library has no test for stays where
                    // it is.
                    if let Some(x) = t.test.as_mut() {
                        // Where its operands are read is the jump's block's.
                        st.cur = id;
                        let Some(at) = self.brcmp_at(&st, x) else {
                            continue;
                        };
                        x.at = at;
                        *st.npred.get_mut(x.else_) += 1;
                    }
                    *st.npred.get_mut(t.to) += 1;
                    st.threads.push(t);
                }
                if !st.threads.is_empty() {
                    let live = live(code, &st);
                    order.retain(|b| *live.get(*b));
                    fall_into_else(code, &st.threads, &mut order);
                }
                st.cur = ir::BlockId::ENTRY;
                let base = self.fixups.len();
                // Before the entry block's label, so a jump back to it keeps
                // the address once.
                if st.lr {
                    self.emit("enter", &[Jump::Cont0.to(V::Fall)]);
                }
                for (oi, id) in order.iter().copied().enumerate() {
                    let here = self.label_here();
                    st.place(Label::of(id), here);
                    // `r2` still holds what the test before left there only
                    // where that test is this block's one way in.
                    st.carry = st.carry.filter(|c| c.at == here && *st.npred.get(id) == 1);
                    // Which side of the promotion's region every read in this
                    // block is on. See [`Fn2::loc`].
                    st.cur = id;
                    let block = code.get(id);
                    let mut plan = self.plan_block(prog, code, &st, block);
                    if let Some(t) = st.threads.iter().find(|t| t.from == id) {
                        plan.thread = Some(*t);
                        if let Some(s) = t.skip.and_then(|k| plan.skip.get_mut(k)) {
                            *s = true;
                        }
                    }
                    st.r2_for = r2_for(block, &plan);
                    self.spill(code, &st, id);
                    if id == ir::BlockId::ENTRY && !self.bufs.hoisted.is_empty() {
                        self.write_hoisted(prog, code, &mut st);
                    }
                    // `Plan::skip` is built with one flag per instruction of
                    // this block, so the zip drops nothing.
                    // A record built into an element stores it as well, so
                    // the `ArraySet` after it is passed over, and an element
                    // whose fields are read where they are makes those reads.
                    let mut pass = 0;
                    for (k, (inst, skip)) in block.insts.iter().zip(plan.skip.iter()).enumerate() {
                        if *skip {
                            continue;
                        }
                        if pass > 0 {
                            pass -= 1;
                            continue;
                        }
                        #[cfg(debug_assertions)]
                        {
                            self.may_call =
                                self.calls_out(prog, code, inst, |v| *st.constants.get(v));
                        }
                        pass = match inst {
                            ir::Inst::MakeStruct { .. }
                                if maybe_element_record(&block.insts, k) =>
                            {
                                usize::from(self.make_into(prog, code, &st, block, k))
                            }
                            ir::Inst::ArrayGet { .. } => match element_get(&block.insts, k) {
                                Some(g) => self.fields_in_place(prog, code, &st, block, (k, g)),
                                None => 0,
                            },
                            ir::Inst::IncRef { .. } => self.try_pointer_niche_unpack(
                                prog, code, &mut st, block, k, &plan.skip,
                            ),
                            _ => 0,
                        };
                        if pass == 0 {
                            let dies = released_next(&block.insts, k, &plan.skip)
                                .is_some_and(|v| !st.immortal.contains(&v));
                            self.dies_next = dies;
                            self.inst(prog, code, &mut st, inst);
                            // A push that took the release over cleared it.
                            if dies && !std::mem::replace(&mut self.dies_next, false) {
                                pass = 1;
                            }
                        }
                        #[cfg(debug_assertions)]
                        {
                            self.may_call = true;
                        }
                    }
                    let next = order.get(oi + 1).copied();
                    // An `Abort` does not come back, so the terminator behind
                    // one is dead code.
                    if !matches!(block.insts.last(), Some(ir::Inst::Abort { .. })) {
                        #[cfg(debug_assertions)]
                        {
                            self.may_call = false;
                        }
                        self.term(prog, code, &mut st, next, &block.term, &plan);
                        #[cfg(debug_assertions)]
                        {
                            self.may_call = true;
                        }
                    }
                    self.bufs.skip = plan.skip;
                }
                self.resolve_blocks(base, &st.blk);
                std::mem::swap(&mut st.npred, &mut self.bufs.seen);
                self.bufs.order = order;
                self.bufs.st = st;
            }
            // A runtime-supplied body has no IR to walk, but its sequence may
            // still branch, which needs labels and the same function-local
            // branch resolution a real body gets. So it is given an empty
            // `Fn2` whose frame is its own signature's and whose scratch is the
            // area `Jit::plan` reserved past the parameters.
            ir::Body::Runtime(r) => {
                let mut st = Fn2::bare(frame.clone(), frame.param_end);
                let base = self.fixups.len();
                let route = *self.routes.bodies.get(r.key);
                self.runtime_body(prog, fi, (route, r.answer), &mut st);
                self.resolve_blocks(base, &st.blk);
            }
        }
    }

    /// Where the fixup list stands, so that a generated body can resolve its
    /// own labels without seeing the ones a member left behind.
    pub(crate) fn fixups_len(&self) -> usize {
        self.fixups.len()
    }

    /// A hand-assembled unconditional branch at `at` whose target is `blk`, to
    /// be resolved with the stencils' own.
    #[inline]
    pub(super) fn push_block_fix(&mut self, at: u64, blk: Label) {
        self.fixups.push(Fix::Block { at, blk });
    }

    /// A hand-assembled conditional branch at `at` whose target is `blk`, to
    /// be resolved with the stencils' own.
    #[inline]
    pub(crate) fn cond_to(&mut self, at: u64, blk: Label) {
        if self.far {
            self.island_due = self.island_due.min(at + ISLAND_AGE);
        }
        self.fixups.push(Fix::BlockCond { at, blk });
    }

    /// An island: a `b` over one `b` per conditional branch from `base` on
    /// that `far` picks, each such branch aimed at its own `b` and that `b`
    /// at the branch's block. Answers when the oldest branch it left waits
    /// [`ISLAND_AGE`] bytes.
    ///
    /// A conditional branch's `imm19` reaches ±1 MiB and a `b`'s `imm26` ±128
    /// MiB, so code longer than a megabyte would otherwise leave a branch out
    /// of reach of its block. The island goes between two pieces of code
    /// ([`Jit::put_code`]), where the one before falls into the `b` over it,
    /// and a label placed there before it reaches the code after it the same
    /// way: a `b` touches no register and no flag. Code with no branch to pick
    /// gets no island, so its bytes are what they would be without islands.
    fn island(&mut self, base: usize, far: impl Fn(u64, Label) -> bool) -> u64 {
        const B: [u8; 4] = 0x1400_0000u32.to_le_bytes();
        let mut over = None;
        let mut due = u64::MAX;
        // Taken for the walk, so each fix can be rewritten where it is.
        let mut fixups = std::mem::take(&mut self.fixups);
        for f in fixups.iter_mut().skip(base) {
            let Fix::BlockCond { at, blk } = *f else {
                continue;
            };
            if !far(at, blk) {
                due = due.min(at + ISLAND_AGE);
                continue;
            }
            if over.is_none() {
                over = Some(self.region.put(&B));
            }
            let v = self.region.put(&B);
            self.patch_cond(at, v);
            *f = Fix::Block { at: v, blk };
        }
        self.fixups = fixups;
        if let Some(over) = over {
            let end = self.region.code_addr();
            self.patch_branch(over, end);
        }
        due
    }

    /// [`Jit::resolve_blocks`] for one of `glue.rs`'s generated bodies.
    pub(crate) fn resolve_helper_blocks(&mut self, base: usize, st: &Fn2) {
        self.resolve_blocks(base, &st.blk);
    }

    /// Block references are function-local, so they are resolved as soon as
    /// the function is laid out.
    ///
    /// A conditional branch out of reach of its block makes the first try
    /// too far ([`Jit::in_reach`]). On the second, one still out of reach
    /// here is one behind the branch, since [`Jit::put_code`]'s islands served
    /// every branch older than [`ISLAND_AGE`]; one more island, here, serves
    /// it. A glue body can be laid out inside another, whose branches below
    /// `base` go on waiting, so the island falls through like any other.
    fn resolve_blocks(&mut self, base: usize, blk: &Labels) {
        if self.far {
            let out = |at: u64, t: u64| !(-(1 << 20)..(1 << 20)).contains(&(t as i64 - at as i64));
            self.island(base, |at, b| out(at, blk.at(b)));
        }
        while self.fixups.len() > base {
            match self.fixups.pop() {
                Some(Fix::Block { at, blk: b }) => self.patch_branch(at, blk.at(b)),
                Some(Fix::BlockCond { at, blk: b }) => self.patch_cond(at, blk.at(b)),
                None => break,
            }
        }
    }

    // -- the stencil primitive ---------------------------------------------

    /// Copy, and patch. The whole of it.
    ///
    /// `self.lib` is a `&'a Library`, so the stencil reference this reads out
    /// lives independently of the `&mut self` the region needs: no stencil is
    /// ever copied out of the library, which matters because a clone per
    /// instruction would be most of this compiler's running time.
    pub(crate) fn emit<'k>(&mut self, key: impl Into<KeyArg<'k>>, binds: &[Bind]) {
        self.emit_key(key.into(), binds);
    }

    /// Copies `bytes` of code into the region, at the address it answers:
    /// past an island when one is due ([`Jit::island_due`]).
    #[inline]
    pub(crate) fn put_code(&mut self, bytes: &[u8]) -> u64 {
        if self.region.code_addr() >= self.island_due {
            self.island_now();
        }
        self.region.put(bytes)
    }

    /// The island [`Jit::put_code`] found due.
    #[cold]
    #[inline(never)]
    fn island_now(&mut self) {
        let now = self.region.code_addr();
        self.island_due = self.island(0, |at, _| at + ISLAND_AGE <= now);
    }

    /// [`Jit::emit`], once for every spelling of a key.
    fn emit_key(&mut self, key: KeyArg<'_>, binds: &[Bind]) {
        let lib: &'static Library = self.lib;
        let found = self.index_of(key).and_then(|i| lib.stencil(i));
        let mut s = found.unwrap_or_else(|| no_stencil(key, lib));
        // A stencil that calls has the zero-register prototype, so it goes on
        // to `_JIT_CONT0`, whether or not that branch is its last word. One
        // that does implies `may_call`: `calls <= may_call`.
        #[cfg(debug_assertions)]
        debug_assert!(
            s.holes
                .iter()
                .any(|h| h.name == HoleName::Slot(Slot::Jump(Jump::Cont0)))
                <= self.may_call,
            "stencil: {} calls, for an instruction `Jit::calls_out` says does not",
            s.name.as_str()
        );
        let key = s.name.as_str();
        // The folded twins, most specific first: every offset or literal a twin
        // would put in an `imm12` field has to be a multiple of the field's
        // scale and inside its reach, and the two folds are independent, so a
        // stencil can have both, either or neither.
        //
        // Asked by index rather than by name: `Library::fold_twins` resolved
        // `key+ifold+fold`, `key+fold` and `key+ifold` once for the whole
        // library, and this is the loop that used to build those three names
        // with `format!` per emitted instruction.
        // Only the holes with an `imm12` field are asked (`Stencil::lo12_fits`).
        for f in lib.fold_twins(s) {
            let fits = f.lo12_fits.iter().all(|fit| {
                bind_for(binds, fit.key)
                    .and_then(Bind::literal)
                    .is_some_and(|v| fit.takes(v))
            });
            if fits {
                s = f;
                break;
            }
        }
        // Then its narrow form, when every value a pair would take fits the
        // one `movz` that form keeps (`extract::narrow`).
        if let Some(n) = s.narrow.as_deref() {
            let mut holes = n.movz_holes.iter().filter_map(|i| n.holes.get(*i as usize));
            let fits = holes.all(|h| {
                bind_of(binds, h).is_some_and(|b| match b.val {
                    Val::Lit(x) => x as u32 >> 16 == 0,
                    Val::Word(Datum::I(x)) => x >> 16 == 0,
                    _ => false,
                })
            });
            if fits {
                s = n;
            }
        }
        let mut len = s.code.len();
        // Fallthrough elision: the continuation is the next stencil, so the
        // trailing branch is not patched, it is dropped. One A64 instruction,
        // or the five bytes of an x86-64 `jmp rel32`.
        let tail_bytes = if self.target.is_arm64() { 4 } else { 5 };
        // The hole on the stencil's last instruction, once the fold above has
        // settled which twin is being copied.
        let tail = s.tail.and_then(|t| s.holes.get(t));
        // The hole whose branch is dropped, or none past every hole.
        let mut elided = usize::MAX;
        if let Some(Val::Jump(V::Fall)) = tail.and_then(|h| bind_of(binds, h)).map(|b| &b.val) {
            elided = s.tail.unwrap_or(usize::MAX);
            len = len.saturating_sub(tail_bytes);
        }
        let skipped = s.seam[0] == self.stored_mark
            && self.stored == self.region.code_addr()
            && self.head_skip(s, binds);
        let (bytes, _) = s.code.split_at(len);
        let at = self.put_code(bytes);
        let end = at + len as u64;
        // The read-only bytes clang spilled, which are not holes and take no
        // value: they go into this unit's pool and the references are aimed at
        // the copy. Only x86-64 has any (`library::ConstRef`).
        if !s.const_refs.is_empty() {
            self.const_refs(s, at);
        }
        self.patched += s.holes.len() as u64;
        for (i, h) in s.holes.iter().enumerate() {
            if i == elided {
                // The branches to the dropped tail go where it would have.
                for off in h.branches.iter().filter(|o| at + u64::from(**o) < end) {
                    self.patch_branch(at + u64::from(*off), end);
                }
                continue;
            }
            let Some(b) = bind_of(binds, h) else {
                match &h.name {
                    // A symbol the stencil body reached on its own — an abort,
                    // `buri_rt_free`, `memcpy` — becomes an import. The
                    // generated C declares nothing undefined but the `_JIT_*`
                    // holes and `cli/runtime/lib.rs`'s exports, so the name
                    // *is* the symbol; `EXTERNALS` records the set for a test
                    // to check rather than for this to consult.
                    HoleName::Symbol(sym) => self.import(at, h, sym),
                    // Which slots a stencil has is the library's, and which
                    // ones a call site binds is the emitter's: only a type per
                    // stencil would tie the two together.
                    HoleName::Slot(slot) => unbound(key, *slot),
                }
                continue;
            };
            self.patch_hole(at, end, h, b);
        }
        // The store [`Jit::head_skip`] took back goes over the reload's word,
        // whose `imm12` the holes patched.
        if skipped {
            self.region.set_word(at, self.stored_word);
        }
        if elided != usize::MAX && s.seam[1] != 0 {
            self.stored = end;
            self.stored_mark = s.seam[1];
        }
    }

    /// Drops the reload `s` begins with when it reads, bound by `binds`, what
    /// the store just before it wrote ([`Jit::stored`]), and nothing but
    /// falling through reaches it ([`Stencil::seam`]). The store's word is taken
    /// back and kept in [`Jit::stored_word`], so `s` is copied over it from
    /// its first word, and `emit_key` puts the store back over that word:
    /// every offset in `s` stays as the library has it. Answers whether it
    /// dropped the reload.
    // Out of line: `emit_key` asks only when the marks match.
    #[cold]
    #[inline(never)]
    fn head_skip(&mut self, s: &Stencil, binds: &[Bind]) -> bool {
        let here = self.region.code_addr();
        let store = self.region.word_at(here - 4);
        let reload = store | 1 << 22;
        // A head too short to read is no reload: 0 has bit 22 clear.
        let mut w = s
            .code
            .first_chunk::<4>()
            .map_or(0, |h| u32::from_le_bytes(*h));
        // The marks matched, so the head and the store differ at most in the
        // `imm12` field and the scaled form's bit 24, which are left to a
        // hole: the first with an `imm12` field in the head, which the
        // reload's offset is in.
        let hole = s.holes.iter().find(|h| h.lo12.iter().any(|(o, _)| *o == 0));
        let fields = hole.into_iter().flat_map(|h| {
            h.lo12
                .iter()
                .filter(|(o, _)| *o == 0)
                .map(move |(_, scale)| (h, *scale))
        });
        for (h, scale) in fields {
            let v = bind_of(binds, h).and_then(Bind::literal);
            w = v.map_or(0, |v| lo12_word(w, v as u32, scale));
        }
        // Past an island's due point, `put_code` plants one first.
        if (w != reload) | (here >= self.island_due) {
            return false;
        }
        self.stored_word = store;
        self.region.unput(4);
        true
    }

    /// Where a label is placed: here, where a reload can no longer be dropped,
    /// because a branch may arrive between the store and it.
    pub(crate) fn label_here(&mut self) -> u64 {
        self.stored = u64::MAX;
        self.region.code_addr()
    }

    /// Aims the references to `s`'s spilled constants, in its copy at `at`,
    /// at the unit's pool. Out of line: only x86-64 has any.
    #[cold]
    #[inline(never)]
    fn const_refs(&mut self, s: &Stencil, at: u64) {
        let base = self.spilled_pool(s);
        for c in &s.const_refs {
            self.region.pool_ref_pc32(
                at + u64::from(c.field),
                at + u64::from(c.insn_end),
                base + u64::from(c.at),
            );
        }
    }

    /// Where this stencil's spilled constants begin in the unit's pool,
    /// copying them the first time the stencil is emitted.
    fn spilled_pool(&mut self, s: &Stencil) -> u64 {
        if let Some(at) = self.spilled.get(&s.name) {
            return *at;
        }
        let at = self.region.pool_const(&s.consts, s.consts_align);
        self.spilled.insert(s.name.clone(), at);
        at
    }

    /// A hole naming a symbol outside this program: one relocation per site,
    /// and no instruction rewritten. A `bl` becomes a `BRANCH26`. Nothing
    /// takes such a symbol's address: `sources.rs` refuses a library that does.
    fn import(&mut self, at: u64, h: &Hole, sym: &'static str) {
        for off in &h.branches {
            self.branch_reloc(at + *off as u64, Target::Symbol(sym.into()));
        }
    }

    /// The relocation a call or jump to a symbol outside this unit takes.
    ///
    /// A `b`/`bl`'s 26-bit word displacement on A64; a `rel32` on x86-64,
    /// whose addend is `-4` because the field is the last four bytes of its
    /// instruction and the processor measures from the instruction's end.
    fn branch_reloc(&mut self, at: u64, target: Target) {
        if self.target.is_arm64() {
            self.region.reloc(at, RelKind::Branch26, target);
            return;
        }
        self.region.reloc_with(at, RelKind::Rel32, target, -4);
    }

    /// Patch hole `h` of the copy at `at` with `b`. `sources.rs` refused, when
    /// the library was built, any hole whose relocation is not the one its
    /// slot's class is declared with, so the bind's class is the hole's kind.
    fn patch_hole(&mut self, at: u64, end: u64, h: &Hole, b: &Bind) {
        match &b.val {
            Val::Jump(v) => match *v {
                // A call out of the program: `bl` a symbol the linker
                // resolves. The prototype planted a veneer holding the
                // address of a function in its own process; there is no
                // such address here, and a relocation is both simpler and
                // one instruction shorter.
                V::Ext(n) => {
                    for off in &h.branches {
                        self.branch_reloc(at + *off as u64, Target::Symbol(n.into()));
                    }
                }
                V::Sym(n) => {
                    for off in &h.branches {
                        let n = String::from(self.sym_name(n));
                        self.branch_reloc(at + *off as u64, Target::Symbol(n.into()));
                    }
                }
                // The stencil laid out immediately after this one, which
                // is the address one past this body — *not* one past this
                // branch, which for a two-target stencil is the other arm.
                V::Fall => {
                    for off in &h.branches {
                        self.patch_branch(at + *off as u64, end);
                    }
                    for off in &h.conds {
                        self.patch_cond(at + *off as u64, end);
                    }
                }
                V::Blk(b) => {
                    for off in &h.branches {
                        self.fixups.push(Fix::Block {
                            at: at + *off as u64,
                            blk: b,
                        });
                    }
                    for off in &h.conds {
                        self.cond_to(at + *off as u64, b);
                    }
                }
                V::Fn(f) => {
                    for off in &h.branches {
                        self.call_reloc(at + *off as u64, f);
                    }
                }
            },
            Val::Lit(x) => {
                let x = *x;
                if !self.target.is_arm64() {
                    // One instruction rewritten in place, where A64 rewrites a
                    // pair. `lo12` is an A64 fold's output and is always empty
                    // here (`x86.rs` §"why there are no folds here").
                    for (insn_end, field) in &h.pairs {
                        self.patch_pc32_imm(at + *field as u64, at + *insn_end as u64, x as u32);
                    }
                    return;
                }
                for (a, b) in &h.pairs {
                    self.patch_imm32(at + *a as u64, at + *b as u64, x as u32);
                }
                for (o, scale) in &h.lo12 {
                    self.patch_lo12(at + *o as u64, x as u32, *scale);
                }
                for o in &h.movz {
                    self.patch_movz(at + u64::from(*o), x as u32);
                }
            }
            Val::Word(d) => {
                if !self.target.is_arm64() {
                    self.patch_imm64_x86_64(at, h, d);
                    return;
                }
                let slot = match *d {
                    Datum::I(x) => {
                        // The immediate fold may have taken this hole into an
                        // `imm12` field, in which case there is no pair left
                        // to relax. `emit` copies a folded twin only when its
                        // `imm12` holes are bound to literals.
                        for (o, scale) in &h.lo12 {
                            self.patch_lo12(at + *o as u64, x as u32, *scale);
                        }
                        for o in &h.movz {
                            self.patch_movz(at + u64::from(*o), x as u32);
                        }
                        if h.pairs.is_empty() {
                            return;
                        }
                        // A value that fits 32 bits does not need the pool at
                        // all: the GOT form is two instructions with one
                        // destination register, and so is `movz`/`movk`. This
                        // is the same relaxation a linker does, and it takes a
                        // load off every immediate operand.
                        // `sources::one_register_pairs` refused, when the
                        // library was built, any pair that names a second
                        // register.
                        if x < (1u64 << 32) {
                            for (a, b) in &h.pairs {
                                self.patch_imm32(at + *a as u64, at + *b as u64, x as u32);
                            }
                            return;
                        }
                        self.region.pool_u64(x)
                    }
                    _ => self.pool_datum(d),
                };
                for (a, b) in &h.pairs {
                    self.region.pool_ref(at + *a as u64, at + *b as u64, slot);
                }
            }
        }
    }

    /// [`Jit::patch_hole`]'s [`HoleKind::Imm64`] arm, for x86-64.
    ///
    /// A default-visibility hole compiles to `mov rD, sym@GOTPCREL(%rip)`, and
    /// the patch is to aim its `disp32` at this unit's constant pool — one
    /// relocation, where A64 needs the two halves of a GOT `adrp`/`ldr` pair.
    fn patch_imm64_x86_64(&mut self, at: u64, h: &Hole, d: &Datum) {
        // The same relaxation A64 takes, and for the same reason: a value that
        // fits 32 bits does not need the pool, and dropping the load takes an
        // L1 access off every immediate operand. It is only sound where the
        // instruction is a plain `mov rD, [rip+disp32]` — a float immediate
        // arrives as `movsd` and a small comparison as `cmpl $0, …`, and
        // neither may become a `mov` of a literal.
        if let Datum::I(x) = *d {
            if x < (1u64 << 32)
                && h.pairs
                    .iter()
                    .all(|(e, f)| self.is_plain_rip_mov(at + *f as u64, at + *e as u64))
            {
                for (insn_end, field) in &h.pairs {
                    self.patch_pc32_imm(at + *field as u64, at + *insn_end as u64, x as u32);
                }
                return;
            }
        }
        let slot = self.pool_datum(d);
        // On x86-64 a pair is `(instruction end, field)`.
        for (insn_end, field) in &h.pairs {
            self.region
                .pool_ref_pc32(at + u64::from(*field), at + u64::from(*insn_end), slot);
        }
    }

    /// The constant-pool slot holding `d`.
    fn pool_datum(&mut self, d: &Datum) -> u64 {
        match *d {
            Datum::I(x) => self.region.pool_u64(x),
            // A byte inside this section, whose base the linker picks.
            Datum::Ptr(x) if super::region::is_zero_handle(x) => self.region.pool_zero(x),
            Datum::Ptr(x) => self.region.pool_target(Target::Here(x)),
            Datum::Ext(n) => self.region.pool_target(Target::Symbol(n.into())),
            Datum::Sym(n) => {
                let n = String::from(self.sym_name(n));
                self.region.pool_target(Target::Symbol(n.into()))
            }
        }
    }

    /// Whether the seven bytes ending at `insn_end` are `REX.W 8b ModRM
    /// disp32` with the rip-relative addressing mode — the one shape
    /// [`Jit::patch_pc32_imm`] may rewrite into a `mov` of a literal.
    fn is_plain_rip_mov(&self, field: u64, insn_end: u64) -> bool {
        if field < 3 || insn_end != field + 4 {
            return false;
        }
        let start = field - 3;
        self.region.byte_at(start, 0) & 0xf8 == 0x48
            && self.region.byte_at(start, 1) == 0x8b
            && self.region.byte_at(start, 2) & 0xc7 == 0x05
    }

    /// `lea rD, [rip+disp32]` — or the `mov` above — into a `mov` of the
    /// literal, in the seven bytes it already occupies. See
    /// `library::HoleKind`.
    ///
    /// `REX.W C7 /0 id` is seven bytes and sign-extends, so it is the whole
    /// instruction for any value below `2^31`. Above that the value would come
    /// out negative, and the five-byte zero-extending `mov rD32, imm32` plus
    /// `nop` is written instead — still one instruction and no memory
    /// reference, which is the property the rewrite exists for.
    fn patch_pc32_imm(&mut self, field: u64, insn_end: u64, v: u32) {
        debug_assert_eq!(insn_end, field + 4);
        // Seven bytes end at `insn_end`, and every such hole of a shipped
        // library has them inside its stencil
        // (`the_shipped_patch_sites_are_inside_their_stencils`).
        let start = insn_end.saturating_sub(7);
        // `ModRM.reg` and `REX.R` are where the destination register is, in
        // both the `lea` and the `mov` this rewrites.
        let rex = self.region.byte_at(start, 0);
        let modrm = self.region.byte_at(start, 2);
        let rd = ((u32::from(rex) & 4) << 1) | ((u32::from(modrm) >> 3) & 7);
        let mut out: Vec<u8> = Vec::with_capacity(7);
        if v < 0x8000_0000 {
            out.push(0x48 | ((rd >> 3) & 1) as u8);
            out.push(0xc7);
            out.push(0xc0 | (rd & 7) as u8);
            out.extend_from_slice(&v.to_le_bytes());
        } else {
            if rd >= 8 {
                out.push(0x41);
            }
            out.push(0xb8 + (rd & 7) as u8);
            out.extend_from_slice(&v.to_le_bytes());
            // `66 90` and `90` are the canonical two- and one-byte nops.
            if out.len() == 5 {
                out.push(0x66);
            }
            out.push(0x90);
        }
        debug_assert_eq!(out.len(), 7);
        self.region.set_bytes(start, &out);
    }

    /// `b`/`bl`: a signed 26-bit word displacement. Everything generated lives
    /// in one region, so this always reaches. On x86-64 it is the `rel32` of a
    /// `jmp` or a `call`, which is [`Jit::patch_rel32`].
    fn patch_branch(&mut self, at: u64, target: u64) {
        if !self.target.is_arm64() {
            self.patch_rel32(at, target);
            return;
        }
        let d = target as i64 - at as i64;
        assert!(d % 4 == 0, "misaligned branch");
        let w = d >> 2;
        assert!(
            (-(1 << 25)..(1 << 25)).contains(&w),
            "branch out of range: {d}"
        );
        let old = self.region.word_at(at);
        self.region
            .set_word(at, (old & 0xfc00_0000) | (w as u32 & 0x03ff_ffff));
    }

    /// The `imm19` of a `b.cc`/`cbz`/`cbnz` the cond fold made a hole: ±1 MiB.
    /// A target past it leaves the branch as it is and makes the try too far,
    /// so the code is laid out again with islands ([`Jit::in_reach`]).
    fn patch_cond(&mut self, at: u64, target: u64) {
        // On x86-64 a conditional displacement is 32 bits, so it is the same
        // arithmetic as an unconditional one and there is nothing to veneer.
        if !self.target.is_arm64() {
            self.patch_rel32(at, target);
            return;
        }
        let d = target as i64 - at as i64;
        debug_assert!(d % 4 == 0, "misaligned conditional branch");
        let w = d >> 2;
        if !(-(1 << 18)..(1 << 18)).contains(&w) {
            // Laid out again, with islands ([`Jit::in_reach`]).
            self.too_far = true;
            return;
        }
        let old = self.region.word_at(at);
        self.region
            .set_word(at, (old & 0xff00_001f) | (((w as u32) & 0x7ffff) << 5));
    }

    /// A `rel32`, measured from the end of its instruction — which is the four
    /// bytes of the field itself, for a `jmp`, a `call` and a `jcc` alike.
    ///
    /// The field cannot overflow for anything this emitter produces: a unit's
    /// code section is bounded by the program it was lowered from, and 2 GiB
    /// of it is not a section a linker would accept either.
    fn patch_rel32(&mut self, at: u64, target: u64) {
        let d = target as i64 - (at as i64 + 4);
        assert!(
            (i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(&d),
            "rel32 out of range: {d} bytes"
        );
        self.region.set_word(at, d as i32 as u32);
    }

    /// `adrp Xd, sym@PAGE` + `add Xd, Xd, sym@PAGEOFF` → `movz Xd, #lo` +
    /// `movk Xd, #hi, lsl 16`. See `library::HoleKind`.
    fn patch_imm32(&mut self, adrp: u64, add: u64, v: u32) {
        let wa = self.region.word_at(adrp);
        let wb = self.region.word_at(add);
        let rd = wa & 0x1f;
        debug_assert_eq!(wb & 0x1f, rd);
        self.region
            .set_word(adrp, 0xd280_0000 | ((v & 0xffff) << 5) | rd);
        self.region
            .set_word(add, 0xf2a0_0000 | (((v >> 16) & 0xffff) << 5) | rd);
    }

    /// The one `movz` a narrow twin keeps of a pair: `v` is under 1 << 16, as
    /// `Jit::emit` checked before copying the twin.
    fn patch_movz(&mut self, at: u64, v: u32) {
        debug_assert!(v >> 16 == 0);
        let rd = self.region.word_at(at) & 0x1f;
        self.region
            .set_word(at, 0xd280_0000 | ((v & 0xffff) << 5) | rd);
    }

    /// The `imm12` field of a load or store the library builder folded the hole
    /// into. See `extract::fold_addressing`.
    ///
    /// An offset the field's scale doesn't divide goes in the unscaled form's
    /// `imm9` instead (`library::Fit`): `ldur`/`stur` have bit 24 clear, and
    /// bits 21 and 11:10 too.
    fn patch_lo12(&mut self, at: u64, v: u32, scale: u32) {
        let w = self.region.word_at(at);
        self.region.set_word(at, lo12_word(w, v, scale));
    }

    /// A call to a function, as the relocation it is.
    ///
    /// **Every** call to a function is a relocation against its symbol, whether
    /// or not this unit owns the callee. `ir::Func::symbol` is the name both
    /// sides agree on — `ir.rs` §"a callee is named by its symbol" is the
    /// reason it exists.
    ///
    /// The intra-unit case is *not* an optimisation opportunity, and baking the
    /// displacement there is unsound. `object.rs` sets
    /// `MH_SUBSECTIONS_VIA_SYMBOLS`, which tells `ld64` that every symbol
    /// begins an independently movable atom, and `build/link.rs` passes
    /// `-Wl,-dead_strip` on every macOS link. A baked `bl` is not a reference,
    /// so nothing reaches the callee's atom, so the linker moves it and then
    /// deletes it and the branch lands on whatever took its place. This is what
    /// an assembler emits for a call to a symbol in the same file, and what
    /// any object writer emits for the same edge; the linker resolves an
    /// intra-section `BRANCH26` to the same instruction the bake would have
    /// produced, so it costs nothing and it keeps the atom alive.
    ///
    /// Recorded as the call is laid out rather than once the part is, so a
    /// part's relocations are in ascending order, which is the order
    /// `object.rs` writes them in.
    fn call_reloc(&mut self, at: u64, f: FuncIdx) {
        self.branch_reloc(at, Target::Func(f));
    }

    /// `site`'s code, laid out from `at` up to here, when it names a place.
    pub(crate) fn place(&mut self, site: ir::Site, at: u64) {
        if let Some((func, entry)) = self.here.filter(|_| site != ir::Site::NONE) {
            let from = |a: u64| u32::try_from(a.saturating_sub(entry)).unwrap_or(u32::MAX);
            self.placed.push(Placed {
                func,
                start: from(at),
                end: from(self.region.code_addr()),
                site,
            });
        }
    }

    /// Where `f` was emitted inside this **part's** region. `plan` gives every
    /// function of the program an entry — zero for one this part does not own,
    /// which is also what a `FuncIdx` from outside the program would read.
    /// `mod.rs::assemble_unit` adds the part's base to make it the unit's.
    pub fn entry_of(&self, f: FuncIdx) -> u64 {
        *self.entries.get(f)
    }
}

/// The code of one operation that names its place when it aborts: an
/// overflow's trap or a division's call is inside it. `start` and `end` are
/// from `func`'s entry, so they don't move when a part is appended.
pub struct Placed {
    pub func: FuncIdx,
    pub start: u32,
    pub end: u32,
    pub site: ir::Site,
}

// ---------------------------------------------------------------------------
// The three analyses a level's stencils are worth having
// ---------------------------------------------------------------------------

/// What a block's terminator may absorb from the block's tail.
pub(crate) struct Plan {
    pub skip: Vec<bool>,
    /// The comparison the branch will do itself: `(lhs, rhs, stencil)`, the
    /// stencil by its index in the library.
    pub cmpbr: Option<(ir::ValueId, ir::ValueId, usize)>,
    /// A `GetTag` the switch will do itself: the aggregate and its enum.
    pub tagsw: Option<(ir::ValueId, ir::EnumTy)>,
    /// A `GetTag` and its comparison with a variant the branch will do
    /// itself: the aggregate, its enum, the variant, and whether the branch is
    /// taken on any other variant.
    pub tagbr: Option<(ir::ValueId, ir::EnumTy, u64, bool)>,
    /// The increment a jump into a loop's test does itself.
    pub incbr: Option<Incbr>,
    /// Where [`Plan::cmpbr`] is a 64-bit integer in the frame tested for
    /// equality with a literal: whether the branch is taken where they differ.
    pub eqk: Option<bool>,
    /// Where the block's jump goes past the tests of the variant it passes
    /// ([`thread`]).
    pub thread: Option<Thread>,
}

/// A back edge that increments a loop's index and takes the loop's test, as
/// one `incbr/lt`: `into = from + by; if into < bound goto back else out`.
///
/// The shape is a block ending `t = add from, by; jump header(t, ..)` where
/// `t` already shares the parameter's slot, and a header that is nothing but
/// `branch (param >= bound) unsigned, out, back`. Unsigned and wrapping on
/// both sides, so the stencil's own `uint64_t` sum and comparison are the
/// same answer for every input, not only for a list's index.
#[derive(Clone, Copy)]
pub(crate) struct Incbr {
    pub from: ir::ValueId,
    pub by: u64,
    pub into: ir::ValueId,
    pub bound: ir::ValueId,
    pub back: ir::BlockId,
    pub out: ir::BlockId,
}

impl<'a> Jit<'a> {
    /// Where every value lives in the frame, and where the scratch begins.
    ///
    /// (i) **Slot coalescing.** `middle::lower` puts every loop variable in a
    /// block *parameter*, so the IR is a river of `p := a` copies: an edge's
    /// parallel copy, a `Return`'s move into the return area. Each one is a
    /// `mov` stencil — a load and a store — on top of the store the producer
    /// already did. Giving the producer the consumer's slot deletes both.
    ///
    /// This is the frame-slot half of what a register allocator's coalescing
    /// does, and it is the cheapest of the analyses here: one linear pass, a
    /// union-find, and a locality check. It is **not** a general one — it
    /// merges a single-use temporary into the class of the parameter it feeds,
    /// and never two parameters — because the safety argument then needs no
    /// liveness at all: the only place the merged slot can be read early is
    /// between the temporary's definition and the jump, which is a walk of the
    /// rest of one block.
    #[allow(clippy::too_many_arguments, reason = "the tables `emit` already built")]
    fn slots(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        frame: &FrameSig,
        uses: &ir::PerValue<u32>,
        opnd: &Operands,
        order: &[ir::BlockId],
        slot: &mut ir::PerValue<u32>,
    ) -> (u32, u32, Option<ir::ValueId>) {
        let mut pin = code.per_value_in(&mut self.bufs.pin, None);
        for (v, off) in code.entry().params.iter().zip(&frame.params) {
            *pin.get_mut(*v) = Some(*off);
        }
        let mut uf = code.per_value_from(&mut self.bufs.uf, |v| v);
        {
            self.coalesce(code, order, &mut uf, &mut pin, uses, opnd);
        }
        // Each value's width, and each class's: the widest of its values.
        let mut width = code.per_value_in(&mut self.bufs.width, 0);
        let mut wide = code.per_value_in(&mut self.bufs.wide, 0);
        let mut all = 0;
        // The widest call result that may lie where its callee's frame
        // starts ([`Jit::top_result`]).
        let mut top: Option<(ir::ValueId, u32)> = None;
        for (v, w) in width.iter_mut() {
            let c = self.slot_code(prog, code.ty_of(v));
            *w = c & !SLOT_PHASE;
            all += *w;
            if *w >= top.map_or(TOP_FROM, |t| t.1 + 1) && self.top_result(prog, code, &uf, &pin, v)
            {
                top = Some((v, *w));
            }
            let x = wide.get_mut(find(&uf, v));
            *x = (*x).max(c);
        }
        // One slot per class: the pinned offset when the class holds a
        // parameter or a return value, otherwise one laid out down
        // the dominator tree ([`homes`]).
        let mut of_root = code.per_value_in(&mut self.bufs.of_root, None);
        for (v, pinned) in pin.iter() {
            let Some(p) = *pinned else { continue };
            // `coalesce` never merges two classes pinned at different offsets.
            *of_root.get_mut(find(&uf, v)) = Some(p);
        }
        self.bufs.life = code.per_value_in(&mut self.bufs.life, 0);
        self.bufs.home = code.per_value_in(&mut self.bufs.home, None);
        let at = if code.blocks().len() == 1 || all <= SHARED_FROM {
            in_turn(code, &uf, &wide, &mut of_root, frame.param_end)
        } else {
            self.lay_out(code, opnd, order, &uf, &wide, &mut of_root, frame.param_end)
        };
        let size = (at + SCRATCH_WORDS as u32 * 8 + 15) & !15;
        // The widest call result past the scratch words, where its callee's
        // frame starts: the callee writes it in place (`Fn2::top`).
        let top = top.map(|t| t.0).filter(|d| !self.handed_on(code, *d, uses));
        let (size, top) = match top {
            Some(d) => {
                *pin.get_mut(d) = Some(size);
                ((size + *width.get(d) + 15) & !15, Some((d, size)))
            }
            None => (size, None),
        };
        self.pin_call_values(prog, code, &uf, &mut pin, size, top, &width, uses, opnd);
        // A value pinned in a callee's frame lives there, not in the slot its
        // class was laid out in.
        let Bufs {
            home, life, starts, ..
        } = &mut *self.bufs;
        for (v, pinned) in pin.iter() {
            let Some(p) = *pinned else { continue };
            let r = find(&uf, v);
            *of_root.get_mut(r) = Some(p);
            *home.get_mut(r) = None;
            *life.get_mut(r) &= READ_PAST;
        }
        // A class laid out at a home is at an offset among that home's held
        // or released slots.
        *slot = code.per_value_in(slot, 0);
        for (v, s) in slot.iter_mut() {
            let r = find(&uf, v);
            let held = usize::from(*life.get(r) & READ_PAST);
            let start = home.get(r).map_or(0, |h| ent(starts.get(h), held, 0));
            *s = of_root.get(r).unwrap_or(0) + start;
        }
        let parts = self.alias_parts(prog, code, &uf, &pin, &width, slot, uses, opnd);
        let top_bytes = top.map_or((0, 0), |(d, t)| (t, t + *width.get(d)));
        self.forward_fields(
            prog, code, &uf, &pin, &width, slot, uses, opnd, parts, at, top_bytes,
        );
        self.bufs.pin = pin;
        self.bufs.width = width;
        self.bufs.uf = uf;
        self.bufs.of_root = of_root;
        self.bufs.wide = wide;
        (at, size, top.map(|(d, _)| d))
    }

    /// Whether `v` is a result [`Jit::slots`] may lay past the scratch
    /// words, where the frame of the call that defines it starts, so the
    /// callee writes it in place rather than the caller copying it out. The
    /// widest of at least [`TOP_FROM`] bytes is laid there. A call answering
    /// a large value cost a copy of it out of the callee's frame, two hundred
    /// instructions for an ordered map's 1,288-byte element.
    ///
    /// The slot holds that one value, a class of its own nothing pinned,
    /// which only its call writes. Every other call's frame starts past it.
    fn top_result(
        &self,
        prog: &ir::Program,
        code: &ir::Code,
        uf: &ir::PerValue<ir::ValueId>,
        pin: &ir::PerValue<Option<u32>>,
        v: ir::ValueId,
    ) -> bool {
        // A parameter's `after_def` is zero, which names no instruction.
        let b = self.bufs.def_block.get(v).unwrap_or(ir::BlockId::ENTRY);
        let at = (*self.bufs.after_def.get(v) as usize).wrapping_sub(1);
        let call = match code.get(b).insts.get(at) {
            Some(ir::Inst::Call { func, .. }) => {
                matches!(prog.funcs.get(*func).body, ir::Body::Code(_))
            }
            Some(ir::Inst::CallIndirect { .. }) => true,
            _ => false,
        };
        call && single(uf, &self.bufs.grown, v) && pin.get(v).is_none()
    }

    /// Whether `d`, read once, is read as an argument of a later call in its
    /// block, which [`Jit::pin_call_values`] writes it into the frame of
    /// instead of [`Jit::top_result`]'s slot.
    fn handed_on(&self, code: &ir::Code, d: ir::ValueId, uses: &ir::PerValue<u32>) -> bool {
        if *uses.get(d) != 1 {
            return false;
        }
        let b = self.bufs.def_block.get(d).unwrap_or(ir::BlockId::ENTRY);
        let from = *self.bufs.after_def.get(d) as usize;
        code.get(b).insts.iter().skip(from).any(|i| match i {
            ir::Inst::Call { args, .. } | ir::Inst::CallIndirect { args, .. } => args.contains(&d),
            _ => false,
        })
    }

    /// [`Jit::slots`]' fresh slots: one for each class `of_root` has no
    /// offset for yet, from `base` on, and where the deepest of them end.
    ///
    /// A class is laid out at its **home**, the nearest block that dominates
    /// every member's definition, past the slots of every block above it in
    /// the dominator tree ([`homes`]). A block parameter is defined at its
    /// block's immediate dominator, which dominates every edge that writes it.
    /// A `Str` literal in a loop is at home in the entry block, where
    /// [`Jit::hoist`] may write it.
    ///
    /// A value read only in the block that defines it is dead once that
    /// block ends, so its slot is **released** there: it sits past the slots
    /// the block keeps, over the bytes of the blocks below it. A part read
    /// past its block does not live in a released whole ([`may_alias`]).
    ///
    /// Each block's slots start at a multiple of sixteen, so a class starts
    /// where its slot code asks ([`Jit::slot_code`]) whichever block it is in.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `slots` already built"
    )]
    #[inline(never)]
    fn lay_out(
        &mut self,
        code: &ir::Code,
        opnd: &Operands,
        order: &[ir::BlockId],
        uf: &ir::PerValue<ir::ValueId>,
        wide: &ir::PerValue<u32>,
        of_root: &mut ir::PerValue<Option<u32>>,
        base: u32,
    ) -> u32 {
        let Bufs {
            dom,
            def_block,
            is_param,
            home,
            life,
            loops,
            ends,
            free,
            starts,
            ..
        } = &mut *self.bufs;
        dom.compute(code, order);
        // Whether each value is read past the block that defines it.
        for (b, block) in code.iter() {
            for o in opnd.block(b, block.insts.len()) {
                *life.get_mut(*o) |= u8::from(*def_block.get(*o) != Some(b));
            }
        }
        for v in code.value_ids() {
            let r = find(uf, v);
            if of_root.get(r).is_some() {
                continue;
            }
            let d = def_block.get(v).unwrap_or(ir::BlockId::ENTRY);
            // A class of more than one value, or a parameter, which the
            // edges into its block write, is held.
            let param = *is_param.get(v);
            *life.get_mut(r) |= u8::from((r != v) | param);
            let d = if param { dom.idom(d) } else { d };
            let h = home.get_mut(r);
            *h = Some(match *h {
                None => d,
                Some(x) => dom.meet(x, d),
            });
        }
        if !loops.edges.is_empty() {
            for (bi, block) in code.iter() {
                if !loops.edges.iter().any(|(h, p)| *h <= bi && bi <= *p) {
                    continue;
                }
                for i in &block.insts {
                    if let ir::Inst::Const {
                        dest,
                        value: ir::Const::Str(_),
                    } = i
                    {
                        let r = find(uf, *dest);
                        let h = home.get_mut(r);
                        *h = h.map(|_| ir::BlockId::ENTRY);
                        *life.get_mut(r) |= READ_PAST;
                    }
                }
            }
        }
        // Each class's offset in its home's held or released slots, and
        // where they end. The entry's held slots start where `base` is past a
        // multiple of sixteen.
        let lead = base % 16;
        *ends = code.per_block_in(ends, (0, 0));
        *free = code.per_block_in(free, (0, 0));
        *ends.get_mut(ir::BlockId::ENTRY) = (lead, 0);
        for (r, h) in home.iter() {
            if let Some(h) = h {
                let held = *life.get(r) & READ_PAST != 0;
                let end = if held {
                    ends.get_mut(*h)
                } else {
                    free.get_mut(*h)
                };
                *of_root.get_mut(r) = Some(place(*wide.get(r), end));
                *life.get_mut(r) |= RELEASED * u8::from(!held);
            }
        }
        // Where each block's released and held slots start: its held ones
        // past its immediate dominator's, which `order` has before it, and
        // its released ones past its own held ones. [`Jit::slots`] adds them.
        *starts = code.per_block_in(starts, [0, 0]);
        let mut top = base;
        for b in order.iter().copied() {
            let at = if b == ir::BlockId::ENTRY {
                base - lead
            } else {
                let d = dom.idom(b);
                starts.get(d)[1] + ((ends.get(d).0 + 15) & !15)
            };
            let released = at + ((ends.get(b).0 + 15) & !15);
            *starts.get_mut(b) = [released, at];
            top = top.max(released + free.get(b).0);
        }
        top
    }

    /// (i.e) A value that is **part of another** lives there. A list's length
    /// is the second word of the list, and a field built into a struct or an
    /// enum is the bytes of that field: the load that defines it writes them in
    /// place, and the move that would have copied it becomes the identity.
    ///
    /// Only where both sides keep still for as long as the part is read:
    ///
    ///  * a **length**, of a list that is a slot class of its own and never a
    ///    loop's parameter, so nothing writes its slot again — an instruction's
    ///    result, or one of the function's own parameters;
    ///  * a **field**, defined in the block that builds the aggregate and read
    ///    only there, by a load that writes nothing else and does not read the
    ///    aggregate's class, with nothing in between touching that class. The
    ///    field is whole frame words wide, because a slot write is a whole
    ///    word, and not behind a pointer.
    ///
    /// Answers whether it ran, which is whether `bufs.aliased` is this
    /// function's.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `slots` already built"
    )]
    fn alias_parts(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        uf: &ir::PerValue<ir::ValueId>,
        pin: &ir::PerValue<Option<u32>>,
        width: &ir::PerValue<u32>,
        slot: &mut ir::PerValue<u32>,
        uses: &ir::PerValue<u32>,
        opnd: &Operands,
    ) -> bool {
        let part = |i: &ir::Inst| {
            matches!(
                i,
                ir::Inst::ArrayLen { .. } | ir::Inst::MakeStruct { .. } | ir::Inst::MakeEnum { .. }
            )
        };
        if !code.blocks().iter().any(|b| b.insts.iter().any(part)) {
            return false;
        }
        // `coalesce`'s tables, out of `bufs` while the loop below asks `self`.
        let defs = self.bufs.take_defs();
        let Defs {
            grown,
            is_param,
            def_block,
            after_def,
        } = &defs;
        let one = |v: ir::ValueId| single(uf, grown, v);
        let alone = |v: ir::ValueId| one(v) && pin.get(v).is_none();
        // The entry's parameters keep the slots the caller left them in.
        let entry: &[ir::ValueId] = &code.entry().params;
        let still = |v: ir::ValueId| {
            one(v)
                && !(*is_param.get(v) && *def_block.get(v) != Some(ir::BlockId::ENTRY))
                && (pin.get(v).is_none() || entry.contains(&v))
        };
        let mut aliased = code.per_value_in(&mut self.bufs.aliased, false);
        // Per class, the last instruction of the block at hand that touched
        // it, stamped with the block ([`Bufs::stamps`]).
        let stamp0 = self.bufs.stamps(code);
        let mut last = code.per_value_kept(&mut self.bufs.last, (0, 0));
        let mut touched_before = std::mem::take(&mut self.bufs.touched);
        let mut life = std::mem::take(&mut self.bufs.life);
        for (bid, b) in code.iter() {
            if !b.insts.iter().any(part) {
                continue;
            }
            let stamp = stamp0 + bid.index() as u64;
            // Where in this block an instruction defines `v`.
            let def_at = |v: ir::ValueId| {
                (*def_block.get(v) == Some(bid) && !*is_param.get(v))
                    .then(|| *after_def.get(v) as usize - 1)
            };
            // Per aggregate built here, the last instruction before it that
            // touches its class, filled the first time a field is too far
            // back to scan. Scanning back from each field instead is `n²` in
            // a variant's fields.
            touched_before.clear();
            for (j, i) in b.insts.iter().enumerate() {
                if let ir::Inst::ArrayLen { dest, array } = i {
                    // The length is read where it is whatever its class: a
                    // read of it is a read of its own slot (`Fn2::at`), and a
                    // copy into a merged parameter's slot or a pinned one is a
                    // move from that slot like any other. `still` keeps the
                    // list's word where it is for as long as the length lives.
                    if still(*array) & may_alias(&life, *array, *dest) {
                        *slot.get_mut(*dest) = *slot.get(*array) + 8;
                        *aliased.get_mut(*dest) = true;
                        alias_life(&mut life, *array, *dest);
                    }
                    continue;
                }
                // The fields' declared types, which say which of them is boxed.
                let (dest, fields, id, variant, ftys) = match i {
                    // Its fields are stored into the element where they are.
                    ir::Inst::MakeStruct { .. }
                        if self.element_record(prog, code, &b.insts, j, uses).is_some() =>
                    {
                        continue;
                    }
                    ir::Inst::MakeStruct { dest, ty, fields } => (
                        *dest,
                        fields,
                        ty.id(),
                        None,
                        Cow::Borrowed(prog.types.fields(*ty).as_slice()),
                    ),
                    ir::Inst::MakeEnum {
                        dest,
                        ty,
                        variant,
                        fields,
                    } => {
                        let l = self.layout_of(prog, ty.id());
                        if matches!(
                            &l.repr,
                            Repr::Enum {
                                repr: EnumRepr::Bare { .. } | EnumRepr::PointerNiche { .. },
                                ..
                            }
                        ) {
                            continue;
                        }
                        let owner = prog.type_info(ty.id()).ty;
                        let ftys = variant_types(self.tables, &owner, variant.index());
                        (
                            *dest,
                            fields,
                            ty.id(),
                            Some((*ty, *variant)),
                            Cow::Owned(ftys),
                        )
                    }
                    _ => continue,
                };
                let (l, e);
                let owner = prog.type_info(id).ty;
                let offs: &[At] = match variant {
                    None => {
                        l = self.layout_of(prog, id);
                        l.fields.as_slice()
                    }
                    Some((ty, v)) => {
                        e = self.enum_layout(prog, ty);
                        e.variants.get(v).as_slice()
                    }
                };
                // An aggregate pinned at the return area (`coalesce`) takes
                // its fields there too: only the `Return` reads it, and
                // nothing else writes there. One pinned in a callee's frame
                // (`pin_call_values`) takes none: a call between a field's
                // load and the aggregate would write over it.
                if pin.get(dest).is_some_and(|p| p != RET) {
                    continue;
                }
                let root = find(uf, dest);
                let in_class = |v: &ir::ValueId| find(uf, *v) == root;
                // A field already aliased is a length, which no load below
                // defines, or a field of an earlier aggregate, which is a
                // second use.
                for ((f, off), t) in fields.iter().zip(offs).zip(ftys.iter()) {
                    let w = self.width(prog, code.ty_of(*f));
                    if w == 0
                        || !w.is_multiple_of(8)
                        || !alone(*f)
                        || *uses.get(*f) != 1
                        || self.boxes(&owner, t)
                    {
                        continue;
                    }
                    let Some(k) = def_at(*f).filter(|k| *k < j) else {
                        continue;
                    };
                    let def = b.insts.get(k);
                    let loads = matches!(
                        def,
                        Some(
                            ir::Inst::ArrayGet { .. }
                                | ir::Inst::GetField { .. }
                                | ir::Inst::GetPayload { .. }
                                | ir::Inst::Binary { .. }
                                | ir::Inst::Unary { .. }
                        )
                    ) && def.is_some_and(|i| keeps_callee_frame(i, self.routes));
                    // A runtime row's answer, which `rt_call` writes only
                    // where its result lives: here the field's own bytes, so
                    // the copy into the aggregate is gone.
                    let row = def.is_some_and(|i| self.row_call(prog, i));
                    if !loads && !row {
                        continue;
                    }
                    let touches = |x: &ir::Inst| {
                        opnd.inst(bid, k).iter().any(&in_class) || x.results().iter().any(&in_class)
                    };
                    if def.is_some_and(touches) {
                        continue;
                    }
                    // What touched the class since may be reads of the
                    // struct's other fields, which leave this one's bytes
                    // alone until the struct is built. A class holds values
                    // of one type, since `coalesce` merges only an argument
                    // into its parameter, so a `GetField` that touches it
                    // reads one of this struct's own fields.
                    if j - k > WINDOW {
                        if touched_before.is_empty() {
                            for (x, xi) in b.insts.iter().enumerate() {
                                let mut before = None;
                                if let ir::Inst::MakeStruct { dest, .. }
                                | ir::Inst::MakeEnum { dest, .. } = xi
                                {
                                    before = Some(*last.get(find(uf, *dest)))
                                        .filter(|(lb, _)| *lb == stamp)
                                        .map(|(_, t)| t as usize);
                                }
                                touched_before.push(before);
                                for o in opnd.inst(bid, x).iter().chain(xi.results()) {
                                    *last.get_mut(find(uf, *o)) = (stamp, x as u32);
                                }
                            }
                        }
                        if touched_before
                            .get(j)
                            .copied()
                            .flatten()
                            .is_some_and(|t| t > k)
                        {
                            continue;
                        }
                    } else {
                        let (lo, hi) = (off.bytes(), off.bytes() + w);
                        let apart = |x: usize| {
                            let i = b.insts.get(x);
                            let ins = opnd.inst(bid, x).iter().any(&in_class)
                                || i.is_some_and(|i| i.results().iter().any(&in_class));
                            let other = |i: &ir::Inst| match i {
                                ir::Inst::GetField { dest: r, field, .. } => {
                                    let o = offs.get(field.index()).map_or(0, |a| a.bytes());
                                    o + *width.get(*r) <= lo || hi <= o
                                }
                                _ => false,
                            };
                            !ins || i.is_some_and(other)
                        };
                        if !(k + 1..j).all(apart) {
                            continue;
                        }
                    }
                    *slot.get_mut(*f) = *slot.get(dest) + off.bytes();
                    *aliased.get_mut(*f) = true;
                }
            }
        }
        self.bufs.aliased = aliased;
        self.bufs.put_defs(defs);
        self.bufs.last = last;
        self.bufs.touched = touched_before;
        self.bufs.life = life;
        true
    }

    /// (i.f) A field read out of a struct is read **where it is**: the
    /// `GetField`'s result takes the bytes of the field inside its struct's
    /// slot, and the load and store that would have copied it out become the
    /// identity. `ctx.Random.0` inside an effect call was two such copies.
    ///
    /// Only where the struct's bytes keep still for as long as the field is
    /// read:
    ///
    ///  * a struct **written once**: a slot class of its own, never a block's
    ///    parameter, and not pinned past the frame — the field may then be read
    ///    anywhere, and so may a field forwarded out of it in turn;
    ///  * otherwise, a field read only by later instructions of its own block,
    ///    with nothing up to the last of them writing any of the field's
    ///    bytes. An edge writes a block parameter, so a terminator's read
    ///    never qualifies.
    ///
    /// The field is whole frame words wide and not boxed, the result is a
    /// class of its own, and the struct lives inside this frame, below `end`,
    /// or in the `top` bytes [`Jit::top_result`] laid past it: past those is
    /// the callee's frame, which every call rewrites.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `slots` already built"
    )]
    fn forward_fields(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        uf: &ir::PerValue<ir::ValueId>,
        pin: &ir::PerValue<Option<u32>>,
        width: &ir::PerValue<u32>,
        slot: &mut ir::PerValue<u32>,
        uses: &ir::PerValue<u32>,
        opnd: &Operands,
        parts: bool,
        end: u32,
        top: (u32, u32),
    ) {
        let get = |i: &ir::Inst| match i {
            ir::Inst::GetField { .. } | ir::Inst::GetPayload { .. } | ir::Inst::ArrayLen { .. } => {
                true
            }
            ir::Inst::Call { func, args, .. } => self.word_of(prog, *func, args).is_some(),
            _ => false,
        };
        if !code.blocks().iter().any(|b| b.insts.iter().any(get)) {
            return;
        }
        // `coalesce`'s tables, out of `bufs` while the loop below asks `self`.
        let defs = self.bufs.take_defs();
        let Defs {
            grown,
            is_param,
            def_block,
            ..
        } = &defs;
        let one = |v: ir::ValueId| single(uf, grown, v);
        let held_parts = std::mem::take(&mut self.bufs.aliased);
        // `alias_parts`' answer, where it ran for this function.
        let aliased: Option<&ir::PerValue<bool>> = if parts { Some(&held_parts) } else { None };
        let is_aliased = |v: ir::ValueId| aliased.is_some_and(|a| *a.get(v));
        let entry: &[ir::ValueId] = &code.entry().params;
        let alone = |v: ir::ValueId| one(v) && pin.get(v).is_none() && !is_aliased(v);
        // Written once, by its definition or by the caller, and never again.
        let mut fixed = code.per_value_in(&mut self.bufs.fixed, false);
        let mut life = std::mem::take(&mut self.bufs.life);
        let narrow = self.narrow_reads(prog, code);
        for (v, f) in fixed.iter_mut() {
            *f = one(v)
                && !(*is_param.get(v) && *def_block.get(v) != Some(ir::BlockId::ENTRY))
                && !is_aliased(v)
                && (pin.get(v).is_none()
                    || entry.contains(&v)
                    || *slot.get(v) == top.0 && top.0 != top.1);
        }
        for (bid, b) in code.iter() {
            for (j, i) in b.insts.iter().enumerate() {
                // A call that copies a word out of a slot (`Jit::word_of`)
                // reads it where it is too: the word is the whole slot. So
                // does a list's length that `alias_parts` left in a slot of
                // its own, where the list may be written while it lives.
                let (dest, agg, word) = match i {
                    ir::Inst::GetField { dest, agg, .. }
                    | ir::Inst::GetPayload { dest, agg, .. } => (dest, agg, None),
                    ir::Inst::ArrayLen { dest, array } => (dest, array, Some(8)),
                    ir::Inst::Call { dest, func, args } => match self.word_of(prog, *func, args) {
                        Some((agg, off)) => (dest, agg, Some(off)),
                        None => continue,
                    },
                    _ => continue,
                };
                let w = match word {
                    Some(_) => 8,
                    None => self.width(prog, code.ty_of(*dest)),
                };
                // A slot holds a narrow number zero-extended to a word, so a
                // narrow field is read where it is only by readers of its own
                // bytes.
                let whole = w.is_multiple_of(8) || *narrow.get(*dest);
                if w == 0 || !whole || !alone(*dest) {
                    continue;
                }
                // A field read where it is in its element
                // (`Jit::fields_in_place`) has no copy in the frame to read.
                if self.bufs.in_place.contains(&(bid, j)) {
                    continue;
                }
                // Where the part sits in its aggregate, and whether
                // `middle::layout` put it behind a pointer there.
                let (off, boxed) = match i {
                    _ if let Some(off) = word => (off, false),
                    ir::Inst::GetField { ty, field, .. } => {
                        let id = ty.id();
                        let off = self.layout_of(prog, id).fields.get(*field).bytes();
                        let owner = prog.type_info(id).ty;
                        (off, self.boxes(&owner, &prog.types.field(*ty, *field)))
                    }
                    ir::Inst::GetPayload {
                        ty, variant, field, ..
                    } => {
                        let l = self.enum_layout(prog, *ty);
                        let off = l.variants.get(*variant).get(*field).bytes();
                        let head = prog.types.enum_head(*ty);
                        let boxed = matches!(l.repr, EnumRepr::PointerNiche { .. })
                            || self.boxes(&head.ty, &head.payload(self.tables, *variant, *field));
                        (off, boxed)
                    }
                    _ => continue,
                };
                if boxed {
                    continue;
                }
                let src = *slot.get(*agg) + off;
                // Past `end` are the scratch words, then the top result,
                // then the callee's frame.
                if src + w > end.max(top.1) {
                    continue;
                }
                let held = if *fixed.get(*agg) {
                    true
                } else {
                    // Every read is a later instruction of this block, and
                    // nothing up to the last one writes the field's bytes.
                    let mut seen = 0u32;
                    let mut last = j;
                    for k in j + 1..b.insts.len().min(j + 1 + WINDOW) {
                        let reads =
                            opnd.inst(bid, k).iter().filter(|o| **o == *dest).count() as u32;
                        if reads > 0 {
                            seen += reads;
                            last = k;
                        }
                    }
                    // Instructions are forwarded in order, so a later result
                    // still has a slot of its own here.
                    let writes = |k: usize| {
                        b.insts.get(k).is_some_and(|x| {
                            x.results().iter().any(|r| {
                                let at = *slot.get(*r);
                                let rw = *width.get(*r);
                                at < src + w && src < at + rw
                            })
                        })
                    };
                    // The last read may be the struct the field goes into,
                    // built over the bytes it is read from: a loop's record
                    // rebuilt in its own slot. It stores its fields in order,
                    // so it reads the field before any store lands on it but
                    // an earlier field's, and a field stored where it already
                    // is stores nothing.
                    let first = seen > 0
                        && self.reads_first(
                            prog,
                            code,
                            uf,
                            slot,
                            b.insts.get(last),
                            *dest,
                            *agg,
                            src,
                            w,
                        );
                    let writes = |k: usize| writes(k) && !(k == last && first);
                    seen == *uses.get(*dest) && seen > 0 && !(j + 1..=last).any(writes)
                };
                if !(held & may_alias(&life, *agg, *dest)) {
                    continue;
                }
                *slot.get_mut(*dest) = src;
                alias_life(&mut life, *agg, *dest);
                let still = *fixed.get(*agg);
                *fixed.get_mut(*dest) = still;
            }
        }
        self.bufs.put_defs(defs);
        self.bufs.fixed = fixed;
        self.bufs.narrow = narrow;
        self.bufs.aliased = held_parts;
        self.bufs.life = life;
    }

    /// Which values every reader of reads only the value's own bytes, rather
    /// than the zero-extended word its slot holds: an arithmetic stencil reads
    /// its operands at its type, and a record stores a field at its width.
    /// Empty where no narrow field is read.
    fn narrow_reads(&mut self, prog: &ir::Program, code: &ir::Code) -> ir::PerValue<bool> {
        let mut narrow = code.per_value_in(&mut self.bufs.narrow, false);
        let part = |i: &ir::Inst| match i {
            ir::Inst::GetField { dest, .. } | ir::Inst::GetPayload { dest, .. } => {
                matches!(
                    code.ty_of(*dest),
                    ir::Type::I1 | ir::Type::I8 | ir::Type::I16 | ir::Type::I32 | ir::Type::F32
                )
            }
            _ => false,
        };
        if !code.blocks().iter().any(|b| b.insts.iter().any(part)) {
            return narrow;
        }
        for (_, n) in narrow.iter_mut() {
            *n = true;
        }
        let mut ops = Vec::new();
        let bytes = |s| super::emit::prim_tag(s).1 / 8;
        for b in code.blocks() {
            for i in &b.insts {
                // The bytes this instruction reads of each operand, where it
                // reads no more than that operand's width.
                let reads = match i {
                    ir::Inst::Binary { prim, .. } => prim.scalar().map(|s| (bytes(s), bytes(s))),
                    ir::Inst::Unary { op, prim, .. } => {
                        let r = if matches!(op, ir::UnOp::FromBool | ir::UnOp::Not) {
                            8
                        } else {
                            bytes(*prim)
                        };
                        Some((r, r))
                    }
                    ir::Inst::MakeStruct { .. } => Some((0, 0)),
                    ir::Inst::Call { func, .. } => self.open_reads(prog, *func),
                    _ => None,
                };
                ops.clear();
                i.operands(&mut ops);
                for (k, o) in ops.iter().enumerate() {
                    // A `core/bits` count is a whole word.
                    let r = reads.map(|(first, rest)| if k == 0 { first } else { rest });
                    let ok = r.is_some_and(|r| r <= self.width(prog, code.ty_of(*o)));
                    if !ok {
                        *narrow.get_mut(*o) = false;
                    }
                }
            }
            ops.clear();
            b.term.operands(&mut ops);
            for t in b.term.targets() {
                ops.extend_from_slice(&t.args);
            }
            for o in &ops {
                *narrow.get_mut(*o) = false;
            }
        }
        narrow
    }

    /// The value and the offset in its slot of the word a call that
    /// [`Jit::open_body`] open-codes as a copy answers: a list's length, and
    /// a conversion of an unsigned integer, or a whole word, to one at least
    /// as wide, which a slot already holds zero-extended.
    fn word_of<'c>(
        &self,
        prog: &ir::Program,
        func: FuncIdx,
        args: &'c [ir::ValueId],
    ) -> Option<(&'c ir::ValueId, u32)> {
        let ir::Body::Runtime(r) = &prog.funcs.get(func).body else {
            return None;
        };
        let same = match *self.routes.bodies.get(r.key) {
            super::route::Body::ListLength => return Some((args.first()?, 8)),
            super::route::Body::Number(num, super::route::Number::Convert(to)) => {
                let from = num.scalar();
                let (_, fw, signed) = super::emit::prim_tag(from);
                let (_, tw, _) = super::emit::prim_tag(to);
                !matches!(r.answer, ir::Answer::InlineRes(_))
                    && !from.is_float()
                    && !to.is_float()
                    && fw <= tw
                    && tw <= 64
                    && (!signed || fw == 64)
            }
            _ => false,
        };
        same.then(|| args.first().map(|a| (a, 0))).flatten()
    }

    /// The bytes a call that [`Jit::open_body`] always open-codes reads of
    /// its first operand and of the rest: a number's `wrapping<Op>`, operator
    /// or negation at its type, and a `core/bits` operation at its width with
    /// its count a whole word. `None` for any other call.
    fn open_reads(&self, prog: &ir::Program, func: FuncIdx) -> Option<(u32, u32)> {
        let ir::Body::Runtime(r) = &prog.funcs.get(func).body else {
            return None;
        };
        match *self.routes.bodies.get(r.key) {
            super::route::Body::Number(
                num,
                super::route::Number::Wrapping(_)
                | super::route::Number::Bin(_)
                | super::route::Number::Negate,
            ) => {
                let b = super::emit::prim_tag(num.scalar()).1 / 8;
                Some((b, b))
            }
            super::route::Body::Bits { width, .. } => Some((width / 8, 8)),
            _ => None,
        }
    }

    /// Whether `make` reads `read`, a field of `agg` read where it is (`w`
    /// bytes at `src`), before it writes there. An arithmetic stencil reads its operands before it
    /// writes its one word of answer, so an answer stored over the word it
    /// reads is. A `MakeStruct` of `agg`'s own class stores its fields in
    /// order over `agg`'s, and a store of a field to where it already is
    /// writes nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "one question about one store order"
    )]
    fn reads_first(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        uf: &ir::PerValue<ir::ValueId>,
        slot: &ir::PerValue<u32>,
        make: Option<&ir::Inst>,
        read: ir::ValueId,
        agg: ir::ValueId,
        src: u32,
        w: u32,
    ) -> bool {
        let (dest, ty, fields) = match make {
            Some(ir::Inst::MakeStruct { dest, ty, fields }) if find(uf, *dest) == find(uf, agg) => {
                (dest, ty, fields)
            }
            Some(ir::Inst::Binary { dest, .. } | ir::Inst::Unary { dest, .. }) => {
                return w == 8
                    && *slot.get(*dest) == src
                    && self.width(prog, code.ty_of(*dest)) <= 8;
            }
            _ => return false,
        };
        // One class is one type and one slot, so `read` is at its own
        // field's place in the struct, which no other field's overlaps.
        let base = *slot.get(*dest);
        let l = self.layout_of(prog, ty.id());
        let mut clobbered = false;
        for (f, at) in fields.iter().zip(l.fields.iter()) {
            let to = base + at.bytes();
            if *f == read {
                // Its own store reads it before writing.
                if clobbered {
                    return false;
                }
            } else if to < src + w && src < to + self.width(prog, code.ty_of(*f)) {
                clobbered = true;
            }
        }
        true
    }

    /// The merges themselves. See [`Jit::slots`].
    ///
    /// (i.d) A **latch** is the one exception to "never two parameters": a
    /// block whose parameter is only passed on, by its `Jump`, to the loop
    /// header's parameter. The paths that meet there each pass the header's
    /// own value or a temporary computed from it, so the latch's parameter
    /// can take the header parameter's slot and every copy on the way round
    /// the loop becomes the identity. It is safe for the same reason the rest
    /// is: [`Jit::merge_is_safe`] finds nothing in the latch reading the header
    /// parameter's class, so the only write that moves earlier is an edge copy
    /// at the end of a predecessor, and each temporary a predecessor passes the
    /// latch afterwards is checked against the header's class, not the
    /// latch's.
    ///
    /// The same holds of any block whose parameter its `Jump` only passes on,
    /// and of a parameter at any width: an `if` or a match inside an arm meets
    /// at a join whose answer is passed straight to the outer match's join, and
    /// a record either one answers is then built once, in the outer join's
    /// slot.
    ///
    /// A tail call's loop header holds the entry's parameters, where the
    /// caller left them, and a latch merges into it too. A record each arm
    /// rebuilds from the loop's own (`St { ..s, acc: n }`) is then built over
    /// it, its unchanged fields stored where they already are, which is
    /// nothing; [`Jit::forward_fields`] reads each field in place where the
    /// struct reads it before a store lands on it.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `slots` already built"
    )]
    fn coalesce(
        &mut self,
        code: &ir::Code,
        order: &[ir::BlockId],
        uf: &mut ir::PerValue<ir::ValueId>,
        pin: &mut ir::PerValue<Option<u32>>,
        uses: &ir::PerValue<u32>,
        opnd: &Operands,
    ) {
        let mut is_param = code.per_value_in(&mut self.bufs.is_param, false);
        let mut def_block = code.per_value_in(&mut self.bufs.def_block, None);
        // The first instruction after a value's definition: a parameter's
        // block is all after it.
        let mut after_def = code.per_value_in(&mut self.bufs.after_def, 0);
        for (id, b) in code.iter() {
            for p in &b.params {
                *is_param.get_mut(*p) = true;
                *def_block.get_mut(*p) = Some(id);
            }
            for (k, i) in b.insts.iter().enumerate() {
                for d in i.results() {
                    *def_block.get_mut(*d) = Some(id);
                    *after_def.get_mut(*d) = k as u32 + 1;
                }
            }
            // The parameter of a block that holds nothing but the `Return`,
            // as an `if`'s join does, lives at the return area: each edge
            // into it writes its value there, and the `Return` copies
            // nothing. Not an entry parameter, which is where the caller
            // left it.
            if let ir::Term::Return(v) = &b.term {
                if b.insts.is_empty() && b.params.contains(v) && pin.get(*v).is_none() {
                    *pin.get_mut(*v) = Some(RET);
                }
            }
        }
        // Per class root: whether anything has merged into it.
        let mut grown = code.per_value_in(&mut self.bufs.grown, false);
        let mut pairs: Vec<(ir::ValueId, ir::ValueId)> = Vec::new();
        // The entry first, whose parameters are where a tail call's loop
        // header lives, and then every block after the blocks it jumps to,
        // but for a loop's way back: a latch is met before the arms that pass
        // it anything. `order` is the layout's, which puts the entry first.
        let rest = order.iter().skip(1).rev();
        for id in order.iter().take(1).chain(rest) {
            let b = code.get(*id);
            // (i.a) An edge's block arguments.
            pairs.clear();
            for t in b.term.targets() {
                for (p, a) in code.get(t.block).params.iter().zip(t.args.iter()) {
                    pairs.push((*p, *a));
                }
            }
            let jumps = matches!(b.term, ir::Term::Jump(_));
            // An argument has its parameter's type (`ir::verify`), so the two
            // are as wide.
            for &(p, a) in &pairs {
                // No edge enters the entry (`ir::Code`), so `p` is not an
                // entry parameter, was never an argument merged here, and is
                // not `a`.
                let root = find(uf, p);
                // Only a value defined in this block and used exactly once is
                // a candidate. A temporary, or an entry parameter, because its
                // slot is where the caller left it and the class can simply
                // take that. Or a latch's parameter that nothing has merged
                // into yet — the order above meets a latch before its arms —
                // and so is pinned nowhere. Its class may be a tail call's
                // loop header, pinned where the caller left the entry's
                // parameters: the loop's record is then built in place.
                // A class at the return area (above) takes only what a jump
                // passes it, which is then made there. A branch's edges copy
                // their values there as each is taken, so two such classes a
                // branch passes values hold neither while the other is
                // written. A jump passes one value to that class: a block's
                // parameter reaches the return area only by a jump on to it.
                // Not a value pinned elsewhere, an entry parameter's slot.
                if *pin.get(root) == Some(RET) && (!jumps || pin.get(a).is_some()) {
                    continue;
                }
                let entry_ok = pin.get(a).is_some() && *id == ir::BlockId::ENTRY;
                let latch_ok = jumps && !*grown.get(a);
                if !entry_ok && (*def_block.get(a) != Some(*id) || (*is_param.get(a) && !latch_ok))
                {
                    continue;
                }
                // Or a value the terminator alone reads, twice, still a class
                // of its own: the first edge that passes it takes it, and the
                // other edge copies it out of that class's slot, which holds it
                // from its definition on.
                let reads = *uses.get(a);
                if reads != 1
                    && (reads != 2
                        || find(uf, a) != a
                        || opnd.term(code, *id).iter().filter(|o| **o == a).count() != 2)
                {
                    continue;
                }
                // Its one read is this edge, so `a` is still a class of its
                // own, but for what a latch's predecessors passed it.
                // A second argument into a class this terminator already
                // merged into is a second read of it there, which
                // `merge_is_safe` refuses; that is also what keeps two entry
                // parameters, the only values pinned yet, out of one class.
                if !self.merge_is_safe(code, opnd, (*id, b), uf, root, a, *after_def.get(a)) {
                    continue;
                }
                *uf.get_mut(a) = root;
                *grown.get_mut(root) = true;
            }
            // (i.b) A `Return`'s move into the return area, which is the same
            // copy with a fixed destination.
            if let ir::Term::Return(v) = &b.term {
                // Read by the `Return` alone, so nothing reads or writes its
                // class past its definition, and no edge merged it. At any
                // width: the return area is as wide as the value, and nothing
                // else in the function writes it.
                if !*is_param.get(*v) && *def_block.get(*v) == Some(*id) && *uses.get(*v) == 1 {
                    // A class of one, pinned at the return area.
                    *pin.get_mut(*v) = Some(RET);
                }
            }
        }
        self.bufs.is_param = is_param;
        self.bufs.def_block = def_block;
        self.bufs.after_def = after_def;
        self.bufs.grown = grown;
    }

    /// (i.c) A value that only crosses a call lives **in the callee's
    /// frame**: an argument where the callee reads its parameter, a result
    /// where the callee left it. A direct call's callee has a frame layout of
    /// its own; a closure's is `call_indirect`'s. That deletes the copy between the value's own
    /// slot and the callee's, on each side of the call — the load and store a
    /// list loop otherwise pays per element for the element it hands its step
    /// and the answer it takes back.
    ///
    /// The callee's frame begins at `frame_size`, and nothing below it writes
    /// there; what does is a call of any kind, which lays its own frame out
    /// there. So a value is pinned only where every instruction across its
    /// life is one of [`keeps_callee_frame`]'s, and only where it is a slot
    /// class of its own, used in its defining block:
    ///
    ///  * a **result**, whose every use is in the block after the call;
    ///  * a **result passed to a later call**, in that call's parameter slot,
    ///    with the first call's frame moved up to put its result there
    ///    ([`Fn2::callee_base`]). A read past the second call needs a
    ///    parameter the callee never writes, as an argument's does, in a
    ///    callee of this unit: another unit's body may change, or be a stub,
    ///    without this unit's key moving;
    ///  * an **argument**, last read by that call, and defined by an
    ///    instruction that writes nothing but its own slot, a record, an enum,
    ///    a template or a derived leaf built for the call among them. A direct
    ///    call's argument may instead be last read by a `DecRef` past the
    ///    call, when the callee is this unit's and never writes that
    ///    parameter's slot. Its
    ///    definition must not land inside a pinned result's life, whose slot
    ///    it could overlap;
    ///  * a **constant** argument used once, by that call, which the call
    ///    writes itself ([`Fn2::sunk`]), so nothing between needs checking.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `slots` already built"
    )]
    fn pin_call_values(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        uf: &ir::PerValue<ir::ValueId>,
        pin: &mut ir::PerValue<Option<u32>>,
        frame_size: u32,
        top: Option<(ir::ValueId, u32)>,
        width: &ir::PerValue<u32>,
        uses: &ir::PerValue<u32>,
        opnd: &Operands,
    ) {
        let has_call = |b: &ir::Block| {
            b.insts
                .iter()
                .any(|i| matches!(i, ir::Inst::Call { .. } | ir::Inst::CallIndirect { .. }))
        };
        if !code.blocks().iter().any(has_call) {
            self.bufs.sunk = code.per_value_in(&mut self.bufs.sunk, None);
            return;
        }
        // `coalesce`'s tables, out of `bufs` while the loop below asks `self`.
        let tables = self.bufs.take_defs();
        let Defs {
            grown,
            is_param,
            def_block,
            after_def,
        } = &tables;
        let alone = |v: ir::ValueId, pin: &ir::PerValue<Option<u32>>| {
            single(uf, grown, v) && pin.get(v).is_none()
        };
        let calls_code = |func: &FuncIdx| matches!(prog.funcs.get(*func).body, ir::Body::Code(_));
        // A callee's entry block, where the callee shares this unit. Another
        // unit's body is no fact this unit's code may rest on: the unit's key
        // and fingerprint cover its own members' bodies and no other unit's,
        // and a program that restores that unit lowers it to a stub.
        let unit = self.unit;
        let entry_of = |func: &FuncIdx| match &prog.funcs.get(*func).body {
            ir::Body::Code(code) if prog.funcs.get(*func).unit == unit => Some(code.entry()),
            _ => None,
        };
        // Where each value is read in the block at hand — an instruction's
        // index, or `last` for the terminator — and where it is defined. One
        // entry per value, stamped with the block it describes.
        let stamp0 = self.bufs.stamps(code);
        let mut reads = code.per_value_kept(&mut self.bufs.reads, BlockUses::default());
        let mut sunk = code.per_value_in(&mut self.bufs.sunk, None);
        let mut kept = std::mem::take(&mut self.bufs.kept);
        let mut offs: Vec<u32> = Vec::new();
        // How far past `frame_size` each call of the block lays its frame:
        // zero, or the parameter slot of the call its result is handed to.
        let mut shift: Vec<u32> = Vec::new();
        for (bid, b) in code.iter() {
            if !has_call(b) {
                continue;
            }
            let last = b.insts.len();
            shift.clear();
            shift.resize(last, 0);
            // How many instructions before each index leave the callee's
            // frame alone, so a range is pure in one subtraction.
            kept.clear();
            let mut so_far = 0;
            kept.push(so_far);
            for i in &b.insts {
                so_far += usize::from(keeps_callee_frame(i, self.routes));
                kept.push(so_far);
            }
            let stamp = stamp0 + bid.index() as u64;
            for (k, row) in opnd.rows(bid, last).enumerate() {
                for o in row {
                    note_use(&mut reads, stamp, *o, k);
                }
            }
            let read_at = |v: ir::ValueId| Some(*reads.get(v)).filter(|u| u.stamp == stamp);
            let def_at = |v: ir::ValueId| {
                (*def_block.get(v) == Some(bid) && !*is_param.get(v))
                    .then(|| *after_def.get(v) as usize - 1)
            };
            let pure = |from: usize, to: usize| {
                to <= from || ent(&kept, to, 0) - ent(&kept, from, 0) == to - from
            };
            let mut results: Vec<(usize, usize)> = Vec::new();
            // Last call first, so the frame of the call a result is handed
            // to has its place already.
            for (j, i) in b.insts.iter().enumerate().rev() {
                let d = match *i {
                    ir::Inst::Call { dest, func, .. } if calls_code(&func) => dest,
                    ir::Inst::CallIndirect { dest, .. } => dest,
                    _ => continue,
                };
                let Some(dr) = read_at(d) else { continue };
                let mut end = dr.last;
                // A value is read after its definition (`ir::verify`), so
                // `dr.first` is past `j`.
                if !alone(d, pin) || dr.count != *uses.get(d) {
                    continue;
                }
                // `f(g(x))`: `g`'s frame starts at its result's parameter slot
                // in `f`'s. Nothing below that slot is live across `g`.
                let e = (j + 1..(end + 1).min(last)).find(|k| {
                    !b.insts
                        .get(*k)
                        .is_some_and(|i| keeps_callee_frame(i, self.routes))
                });
                if let Some(e) = e {
                    let once = |args: &[ir::ValueId]| args.iter().filter(|a| **a == d).count() == 1;
                    // The top result's frame is not past `frame_size`.
                    let at = match b.insts.get(e) {
                        Some(ir::Inst::Call { dest, .. } | ir::Inst::CallIndirect { dest, .. })
                            if top.is_some_and(|(t, _)| t == *dest) =>
                        {
                            None
                        }
                        Some(ir::Inst::Call { func, args, .. }) if once(args) => {
                            // A read after the call needs a parameter the
                            // callee's entry block passes on nowhere, so
                            // `coalesce` merged nothing into it.
                            let p = args.iter().position(|a| *a == d);
                            p.filter(|p| {
                                calls_code(func)
                                    && (end == e
                                        || entry_of(func).is_some_and(|e| passes_nowhere(e, *p)))
                            })
                            .and_then(|p| self.frames.get(*func).params.get(p).copied())
                        }
                        Some(ir::Inst::CallIndirect { dest, args, .. })
                            if end == e && once(args) =>
                        {
                            let mut at = RET + *width.get(*dest) + 8;
                            args.iter().find_map(|a| {
                                let here = at;
                                at += *width.get(*a);
                                (*a == d).then_some(here)
                            })
                        }
                        _ => None,
                    };
                    // Read by the terminator (`end == last`), the answer stays
                    // out of the callee's frame.
                    if let Some(at) = at.filter(|_| end < last && pure(e + 1, end + 1)) {
                        let at = ent(&shift, e, 0) + at;
                        *pin.get_mut(d) = Some(frame_size + at);
                        shift.get_mut(j).into_iter().for_each(|s| *s = at - RET);
                        if end > e {
                            results.push((e, end));
                        }
                        continue;
                    }
                }
                // A `Bool` read only to be counted shares the slot it is
                // counted from: the conversion is a copy of the same word.
                let mut alias = None;
                if dr.count == 1 {
                    // Read once, by the instruction after it
                    // (`ir::UnOp::FromBool`), so it is a class of its own and
                    // nothing pinned it.
                    let counted = match b.insts.get(dr.first) {
                        Some(ir::Inst::Unary {
                            op: ir::UnOp::FromBool,
                            dest: z,
                            ..
                        }) => read_at(*z).map(|zr| (*z, zr.last)),
                        _ => None,
                    };
                    if let Some((z, z_last)) = counted {
                        end = end.max(z_last);
                        alias = Some(z);
                    }
                }
                if !pure(j + 1, (end + 1).min(last)) {
                    continue;
                }
                *pin.get_mut(d) = Some(frame_size + RET);
                if let Some(z) = alias {
                    *pin.get_mut(z) = Some(frame_size + RET);
                }
                results.push((j, end));
            }
            for (j, i) in b.insts.iter().enumerate() {
                // Each argument's offset in the callee's frame, and the
                // callee's entry block where the call names a body this unit
                // holds.
                offs.clear();
                let (args, entry) = match i {
                    ir::Inst::Call { func, args, .. } => {
                        if !calls_code(func) {
                            continue;
                        }
                        offs.extend_from_slice(&self.frames.get(*func).params);
                        (args, entry_of(func))
                    }
                    // `call_indirect`'s layout: the result, the environment's
                    // pointer, and then each argument.
                    ir::Inst::CallIndirect { dest, args, .. } => {
                        let mut at = RET + *width.get(*dest) + 8;
                        for a in args {
                            offs.push(at);
                            at += *width.get(*a);
                        }
                        (args, None)
                    }
                    _ => continue,
                };
                let unwritten = |p: usize| entry.is_some_and(|e| passes_nowhere(e, p));
                let base = match (i, top) {
                    (
                        ir::Inst::Call { dest, .. } | ir::Inst::CallIndirect { dest, .. },
                        Some((t, at)),
                    ) if t == *dest => at,
                    _ => frame_size,
                };
                let off_base = base + ent(&shift, j, 0);
                for (p, (a, off)) in args.iter().zip(offs.iter()).enumerate() {
                    let Some(k) = def_at(*a).filter(|k| *k < j) else {
                        continue;
                    };
                    // A constant read only here is written here, whatever
                    // comes between: nothing else reads its slot. Read by
                    // nothing but a call, no edge or `Return` merged or
                    // pinned it.
                    if matches!(b.insts.get(k), Some(ir::Inst::Const { .. })) {
                        if *uses.get(*a) == 1 {
                            *pin.get_mut(*a) = Some(off_base + off);
                            *sunk.get_mut(*a) = Some(k as u32);
                        }
                        continue;
                    }
                    let defines = matches!(
                        b.insts.get(k),
                        Some(
                            ir::Inst::ArrayGet { .. }
                                | ir::Inst::ArrayLen { .. }
                                | ir::Inst::Binary { .. }
                                | ir::Inst::Unary { .. }
                                | ir::Inst::GetField { .. }
                                | ir::Inst::GetPayload { .. }
                                | ir::Inst::GetTag { .. }
                                | ir::Inst::MakeStruct { .. }
                                | ir::Inst::MakeEnum { .. }
                                | ir::Inst::CallIntrinsic { .. }
                        )
                    ) && b
                        .insts
                        .get(k)
                        .is_some_and(|i| keeps_callee_frame(i, self.routes));
                    // Read once more, by a `DecRef` after the call, in a
                    // parameter the callee leaves alone: the drop reads what
                    // the call was handed.
                    let dropped = |r: &BlockUses| {
                        r.count == 2
                            && matches!(b.insts.get(r.last), Some(ir::Inst::DecRef { .. }))
                            && unwritten(p)
                    };
                    // Every read is in this block, the last by this call or
                    // else by that `DecRef`.
                    let Some(r) = read_at(*a).filter(|r| r.count == *uses.get(*a)) else {
                        continue;
                    };
                    let end = if r.last == j {
                        j
                    } else if dropped(&r) {
                        r.last
                    } else {
                        continue;
                    };
                    // Read by instructions alone, so no edge merged it, and
                    // defined by an instruction, so it is no entry parameter.
                    // What reads it before the call reads it here. Across its
                    // life, `k + 1..=end`, only the call writes the callee's
                    // frame. Its definition lands in no other value's life in
                    // a callee's frame: a call's result, a `FromBool` read
                    // before the next call, or an argument a `DecRef` reads
                    // after its call.
                    if !defines
                        || ent(&kept, end + 1, 0) - ent(&kept, k + 1, 0) != end - k - 1
                        || results.iter().any(|(rj, re)| *rj < k && k <= *re)
                    {
                        continue;
                    }
                    *pin.get_mut(*a) = Some(off_base + off);
                    if end > j {
                        results.push((j, end));
                    }
                }
            }
        }
        self.bufs.put_defs(tables);
        self.bufs.reads = reads;
        self.bufs.sunk = sunk;
        self.bufs.kept = kept;
    }

    /// Whether nothing in `root`'s class is read or written from instruction
    /// `from` of the block, the first after `a`'s definition, to its end.
    ///
    /// It looks no further than the block, which is enough because of a
    /// rule about edges that carry arguments: **a branch or switch never
    /// hands a block that comes before it, in a loop, a value its own block
    /// defines and reads nowhere else**. Merging `a` writes the class's slot
    /// at `a`'s definition, on every way out of the block, not only the edge
    /// that passes it. The only member of the class alive past the block is
    /// `root`, a parameter, and it is alive there only where its block comes
    /// first on every path to this one: a loop around the edge back to it.
    /// Then the terminator's other target may read `root`, and would read
    /// `a`. A `Jump` has no other target, so only a branch's or a switch's
    /// edges are in question. On 2026-11-22 the rule held:
    ///
    ///  * `middle::lower` builds every branch and switch of a program's own
    ///    code with edges that carry nothing, and nothing after it threads
    ///    an edge through a block: `edge_values::sink` only writes a value
    ///    out again before the terminator that already passes it, and gives
    ///    a block past it that copy too, so the copy has two reads.
    ///    `slices` adds arguments only to a program's own loops, whose way
    ///    back is a `Jump`.
    ///  * `lower::lists` alone builds branches that carry values. Only two
    ///    go back round a loop. A sort's merge passes `from1`, which its
    ///    test reads too, and `out1`, which it passes the run's `tail` as
    ///    well: nothing from `tail` on reads `out` before the merge sets it
    ///    again.
    ///    A sort's copy passes `after` back to `to`, which the way on,
    ///    `next_run`, never reads before the copy loop sets it again.
    ///
    /// A new branch that goes back round a loop with such a value must keep
    /// to that, or this question must ask about the other targets too.
    #[allow(clippy::too_many_arguments, reason = "one question about one block")]
    fn merge_is_safe(
        &self,
        code: &ir::Code,
        opnd: &Operands,
        (id, b): (ir::BlockId, &ir::Block),
        uf: &ir::PerValue<ir::ValueId>,
        root: ir::ValueId,
        a: ir::ValueId,
        from: u32,
    ) -> bool {
        // An aggregate is built a store at a time, a discriminant first, so
        // the instruction defining `a` reads its fields after it has started
        // writing. Where one of them is in the class it would write over:
        // `deep(n - 1, .Fork(acc, s))` built its `.Fork` in `acc`'s own
        // slot, and boxed an `acc` whose tag was already the new one's.
        let builds = |k: usize| {
            matches!(
                b.insts.get(k),
                Some(ir::Inst::MakeStruct { .. } | ir::Inst::MakeEnum { .. })
            )
        };
        if let Some(def) = (from as usize).checked_sub(1).filter(|k| builds(*k)) {
            if opnd.inst(id, def).iter().any(|o| find(uf, *o) == root) {
                return false;
            }
        }
        // A write to the class is no separate question: every value merged
        // into it is a parameter or a temporary its own block's terminator
        // reads once, so one defined here is a second read below.
        for k in from as usize..b.insts.len() {
            if opnd.inst(id, k).iter().any(|o| find(uf, *o) == root) {
                return false;
            }
        }
        // The terminator reads `a` itself; anything else in the class is a
        // conflict.
        opnd.term(code, id)
            .iter()
            .all(|o| *o == a || find(uf, *o) != root)
    }

    /// (k) The order the blocks are laid out in.
    ///
    /// Copy-and-patch's fallthrough elision only pays when the block a branch
    /// goes to is the block that comes next, and IR order is not that order:
    /// `middle::lower` emits a loop as header, exit, body, so the *taken* arm of
    /// every test is the one the loop takes every iteration. Reverse postorder
    /// — depth-first, `then` before `else`, reversed — puts the else-arm and
    /// the loop body immediately after the test, which is where the elision
    /// wants them.
    fn layout(&mut self, code: &ir::Code) -> Vec<ir::BlockId> {
        // Each block's incoming edges, counted as the walk visits each edge
        // once; a block is seen once its count is not zero. The entry's count
        // is one more than its edges.
        let mut seen = code.per_block_in(&mut self.bufs.seen, 0);
        let mut post = std::mem::take(&mut self.bufs.order);
        post.clear();
        // An explicit stack, because a deeply nested function would blow a
        // recursive one and this runs on every function in the program.
        let mut stack = std::mem::take(&mut self.bufs.stack);
        stack.clear();
        *seen.get_mut(ir::BlockId::ENTRY) = 1;
        stack.push((ir::BlockId::ENTRY, 0));
        while let Some((b, k)) = stack.pop() {
            // The `k`th successor alone: a switch's block is popped once per
            // case, and listing all of them each time was quadratic in its
            // width.
            match code.get(b).term.target(k).map(|t| t.block) {
                Some(s) => {
                    stack.push((b, k + 1));
                    let n = seen.get_mut(s);
                    *n += 1;
                    if *n == 1 {
                        stack.push((s, 0));
                    }
                }
                None => post.push(b),
            }
        }
        // The entry reaches every block (`ir::Code`), so `post` lists them all.
        post.reverse();
        self.bufs.seen = seen;
        self.bufs.stack = stack;
        post
    }

    /// (j) `mem2reg`: the optimisation the paper names and does not implement.
    ///
    /// > "This mechanism can also be used to implement the `mem2reg`
    /// > optimization to keep hot local variables in registers as well."
    ///
    /// `middle::lower` puts every loop variable in a **block parameter**, so a
    /// loop's state is exactly the header block's parameter list, and the whole
    /// of `mem2reg` for this IR is: give those parameters CPS registers, fill
    /// them on the way into the loop, and update them on the back edge.
    ///
    /// The constraint that makes it sound without a liveness analysis is the
    /// **region**: the header and every block that reaches a back edge into it
    /// without passing it, all of them free of any stencil with the
    /// zero-register prototype, and enterable only at the header. Inside that
    /// region a register cannot be clobbered by anything. Outside it, the value
    /// is read from its frame slot, which the edge keeps in step — unless every
    /// use is provably a register one, and then the slot is not written at all.
    ///
    /// Every loop that can be promoted is, smallest first, unless it shares a
    /// block with one already taken. An inner loop is smaller than the loop
    /// around it, so the inner one wins; two loops one after the other both
    /// win, and use the same registers, since each region holds only its own.
    /// One loop a function used to mean the smallest, which in a lowered
    /// `sortBy` was a copy that runs once and never the merge.
    ///
    /// Which is why each region comes back out in `region`, numbered from one,
    /// and each promoted value's region number in `cross`: "outside it, from
    /// the frame slot" is a rule about a *read*, and [`Fn2::loc`] is what
    /// states it. Leaving it unsaid was
    /// buri-lang/buri#47 — a promoted loop variable read by a comparison one
    /// block past the region, after a call in between had already taken the
    /// register.
    ///
    /// Leaves how many integer and floating registers each region took in
    /// [`Loops::taken`], so that the paper's own expression-temporary
    /// allocator can have the rest there, and all of them outside every
    /// region: no variable is live outside its own.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tables `function` already built, and the ones this fills"
    )]
    fn promote(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        opnd: &Operands,
        uses: &ir::PerValue<u32>,
        out: &mut ir::PerValue<Option<Reg>>,
        wt: &mut ir::PerValue<bool>,
        cross: &mut ir::PerValue<u32>,
        region: &mut ir::PerBlock<u32>,
        spills: &mut Vec<(ir::BlockId, ir::ValueId)>,
    ) {
        let Bufs {
            loops, vars, calls, ..
        } = &mut *self.bufs;
        let tables = Reads {
            code,
            opnd,
            uses,
            math: Some((prog, self.routes)),
        };
        promote(loops, vars, tables, calls, out, wt, cross, region, spills)
    }

    /// Which instructions of `code` call out, into [`Bufs::calls`]: one flag
    /// per instruction, in block order. Every stencil that calls has the
    /// zero-register prototype, so each of these clobbers the CPS registers,
    /// and they are the barriers of the loop promotion and the local
    /// allocator alike. `Jit::emit` checks, in a debug build, that no
    /// zero-register stencil is copied for an instruction this leaves out.
    ///
    /// [`TAKES_R2`] marks a record built into an element, which takes `r2`
    /// for the element's address (`Jit::make_into`), and an element whose
    /// fields are read where they are (`Jit::fields_in_place`): a barrier to
    /// the local allocator alone. The reads of such an element go into
    /// [`Bufs::in_place`].
    ///
    /// Answers whether the function calls a function of its own convention:
    /// a Buri function, directly or through a closure.
    fn mark_calls(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        total: &ir::PerValue<u32>,
    ) -> bool {
        let mut lr = false;
        let mut calls = std::mem::take(&mut self.bufs.calls);
        calls.clear();
        let mut in_place = std::mem::take(&mut self.bufs.in_place);
        in_place.clear();
        for (b, block) in code.iter() {
            let insts = &block.insts;
            calls.extend(insts.iter().enumerate().map(|(k, i)| {
                let takes_r2 = match i {
                    ir::Inst::MakeStruct { .. } => {
                        maybe_element_record(insts, k)
                            && self.element_record(prog, code, insts, k, total).is_some()
                    }
                    ir::Inst::ArrayGet { .. } => match element_get(insts, k)
                        .and_then(|g| self.element_fields(prog, code, insts, (k, g), total))
                    {
                        Some(n) => {
                            in_place.extend((k + 1..=k + n).map(|j| (b, j)));
                            true
                        }
                        None => false,
                    },
                    _ => false,
                };
                lr |= match i {
                    ir::Inst::Call { func, .. } => {
                        matches!(prog.funcs.get(*func).body, ir::Body::Code(_))
                    }
                    ir::Inst::CallIndirect { .. } => true,
                    _ => false,
                };
                let lit = |v| literal_before(insts, k, v, code);
                u8::from(self.calls_out(prog, code, i, lit)) | (TAKES_R2 * u8::from(takes_r2))
            }));
        }
        self.bufs.calls = calls;
        self.bufs.in_place = in_place;
        lr
    }

    /// Whether `i`'s code calls a function on some path: the runtime, a
    /// generated glue body or a Buri function. `lit` answers a value's literal
    /// where the caller knows it.
    pub(crate) fn calls_out(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        i: &ir::Inst,
        lit: impl Fn(ir::ValueId) -> Option<u64>,
    ) -> bool {
        match i {
            ir::Inst::MakeStruct { .. } | ir::Inst::MakeEnum { .. } => {
                boxes_a_field(prog, self.tables, &self.layouts, i)
            }
            // The environment is a block `elemalloc` allocates.
            ir::Inst::MakeClosure { env, .. } => env.is_some(),
            ir::Inst::IncRef { value } => match code.ty_of(*value) {
                ir::Type::Agg(agg) => {
                    let ty = prog.type_info(agg.id()).ty;
                    self.rc_weight(&ty) > super::emit::RC_OUT_OF_LINE || self.retain_calls(&ty, 0)
                }
                _ => false,
            },
            // `str.length`, which `emit.rs::call` emits as the `strlen`
            // stencil, whose runtime call keeps the CPS registers.
            // A `core/bits` operation is one stencil, and only a shift's
            // range check calls, to abort: not a rotate's count, nor a
            // literal count `Emit::bits_at` takes as the immediate.
            ir::Inst::Call { func, args, .. } => match &prog.funcs.get(*func).body {
                ir::Body::Runtime(r) => match *self.routes.bodies.get(r.key) {
                    super::route::Body::StrLength
                    | super::route::Body::ListLength
                    | super::route::Body::ListEmpty
                    | super::route::Body::Alloc
                    | super::route::Body::Allocate
                    | super::route::Body::MathUnary(_) => false,
                    super::route::Body::Number(num, op) => match op {
                        super::route::Number::Bound(_)
                        | super::route::Number::Wrapping(_)
                        | super::route::Number::Negate => false,
                        super::route::Number::Bin(name) => {
                            num.scalar().bits() > 64 && matches!(name, "div" | "rem")
                        }
                        super::route::Number::Convert(_) => {
                            matches!(r.answer, ir::Answer::InlineRes(_))
                        }
                        _ => true,
                    },
                    super::route::Body::Bits {
                        stem,
                        width,
                        counted,
                    } => {
                        let n = args.get(1).and_then(|a| lit(*a));
                        counted && self.bits_count_key(stem, width, n).is_none()
                    }
                    _ => true,
                },
                _ => true,
            },
            _ => is_barrier(i),
        }
    }

    /// The CPS register assignment.
    ///
    /// The paper's Figure 8: a temporary can live in a register between the
    /// stencil that defines it and the one that consumes it, provided nothing
    /// in between clobbers it. Below [`Level::Reg`] there are no register
    /// stencils in the library, so every value is a frame slot.
    ///
    /// This is a *local* allocator on purpose. Copy-and-patch's claim is
    /// compile speed, and the paper says the same thing: "we only use registers
    /// to store temporary values while evaluating expression trees". A value
    /// that crosses a call or a block boundary stays in the frame.
    fn regalloc(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        out: &mut ir::PerValue<Option<Reg>>,
        region: &ir::PerBlock<u32>,
        total: &ir::PerValue<u32>,
        opnd: &Operands,
    ) {
        // Uses over the **whole function**, not just the defining block. A
        // value defined in one block is visible to every block it dominates,
        // and a register only survives to the end of its own block — so a value
        // with any out-of-block use has to stay in the frame. Counting uses
        // per block instead was a miscompile: the consumer read a frame slot
        // the producer had never written.
        // Where each value is used in the block being allocated: how often,
        // first and last. One entry per value of the function, stamped with
        // the block it describes, so moving to the next block, or the next
        // function, resets nothing.
        let stamp0 = self.bufs.stamps(code);
        let mut uses = code.per_value_kept(&mut self.bufs.block_uses, BlockUses::default());
        let calls = std::mem::take(&mut self.bufs.calls);
        let in_place = std::mem::take(&mut self.bufs.in_place);
        let taken = std::mem::take(&mut self.bufs.loops.taken);
        let mut at = 0;
        // The registers cross-block promotion took are not the local
        // allocator's to hand out in their region's blocks.
        let mut busy = [None::<Held>; super::abi::CPS_REGISTER_COUNT];
        let mut busyf = busy;
        for (bi, block) in code.iter() {
            let n = block.insts.len();
            // Where the barriers are: [`Jit::mark_calls`]'s instructions,
            // whose code clobbers the file.
            let barrier = calls.get(at..at + n).unwrap_or_default();
            at += n;
            let stamp = stamp0 + bi.index() as u64;
            for (k, row) in opnd.rows(bi, n).enumerate() {
                for o in row {
                    note_use(&mut uses, stamp, *o, k);
                }
            }
            // The uses of `v` in this block, if it has any.
            let used = |v: ir::ValueId| Some(*uses.get(v)).filter(|u| u.stamp == stamp);

            let (base, basef) = region
                .get(bi)
                .checked_sub(1)
                .and_then(|n| taken.get(n as usize))
                .copied()
                .unwrap_or_default();
            for (r, b) in busy.iter_mut().enumerate() {
                *b = (r < base).then_some(Held::Promoted);
            }
            for (r, b) in busyf.iter_mut().enumerate() {
                *b = (r < basef).then_some(Held::Promoted);
            }
            // How many registers hold a value this pass gave them: with none,
            // there is nothing to free.
            let mut held = 0usize;
            for (k, i) in block.insts.iter().enumerate() {
                // Free every register whose value was last used here.
                if held > 0 {
                    for b in busy.iter_mut().chain(busyf.iter_mut()) {
                        // A promoted register is not this pass's to free.
                        if let Some(Held::Value(v)) = *b {
                            // No entry means the value is not used in this
                            // block at all.
                            let live = used(v).is_some_and(|u| u.last > k);
                            if !live {
                                *b = None;
                                held -= 1;
                            }
                        }
                    }
                }
                if ent(barrier, k, 0) != 0 {
                    held = 0;
                    // Nothing survives a zero-register stencil, except the
                    // promoted values, which are not the local allocator's and
                    // whose regions contain no barrier.
                    for (r, b) in busy.iter_mut().enumerate() {
                        *b = (r < base).then_some(Held::Promoted);
                    }
                    for (r, b) in busyf.iter_mut().enumerate() {
                        *b = (r < basef).then_some(Held::Promoted);
                    }
                    continue;
                }
                // A CPS register is one machine word, so a sixteen-byte
                // operand is never a candidate: every stencil at `I128` and
                // `U128` is frame-to-frame (`sources.rs::wide`), and promoting
                // one would be a value the consumer could not read.
                let wide = |p: &crate::compiler::semantics::types::Prim| {
                    matches!(
                        p,
                        crate::compiler::semantics::types::Prim::I128
                            | crate::compiler::semantics::types::Prim::U128
                    )
                };
                let (float, dest) = match i {
                    ir::Inst::Binary { dest, op, prim, .. } if !wide(prim) => {
                        let f = matches!(
                            prim,
                            crate::compiler::semantics::types::Prim::F32
                                | crate::compiler::semantics::types::Prim::F64
                        ) && !op.is_comparison();
                        (f, *dest)
                    }
                    ir::Inst::Unary { dest, prim, op, .. }
                        if !wide(&prim.prim()) && *op != ir::UnOp::FromBool =>
                    {
                        (prim.is_float(), *dest)
                    }
                    ir::Inst::ArrayGet { dest, .. } => match elem_reg_ty(code.ty_of(*dest)) {
                        Some((f, _)) => (f, *dest),
                        None => continue,
                    },
                    ir::Inst::Call { dest, func, .. }
                        if is_math_unary(prog, self.routes, *func) =>
                    {
                        (true, *dest)
                    }
                    // The last read of an element's fields where they are
                    // (`Jit::fields_in_place`): no later one needs `r2`.
                    ir::Inst::GetField { dest, .. }
                        if in_place.contains(&(bi, k)) && !in_place.contains(&(bi, k + 1)) =>
                    {
                        (false, *dest)
                    }
                    _ => continue,
                };
                if out.get(dest).is_some() {
                    continue; // already promoted across the loop
                }
                let Some(u) = used(dest) else {
                    continue;
                };
                if u.count != 1 || *total.get(dest) != 1 {
                    continue;
                }
                // A value is read after its definition (`ir::verify`), so its
                // first use is past `k`, and `barrier` runs from the block's
                // first instruction to one past its last.
                let at = u.first;
                if barrier.iter().take(at.min(n) + 1).skip(k).any(|b| *b != 0) {
                    continue;
                }
                // The consumer has to be able to read a register operand.
                let consumes = if at == n {
                    // Only the branch's *condition* is read from a register; a
                    // value that reaches the terminator as a block argument is
                    // copied out of the frame, which a register never filled.
                    matches!(&block.term, ir::Term::Branch { cond, .. } if *cond == dest)
                } else {
                    block
                        .insts
                        .get(at)
                        .is_some_and(|i| reads_register(code, Some((prog, self.routes)), i, dest))
                };
                if !consumes {
                    continue;
                }
                let file = if float { &mut busyf } else { &mut busy };
                if let Some((r, b)) = Reg::ALL
                    .iter()
                    .zip(file.iter_mut())
                    .find(|(_, b)| b.is_none())
                {
                    *b = Some(Held::Value(dest));
                    held += 1;
                    *out.get_mut(dest) = Some(*r);
                }
            }
        }
        self.bufs.block_uses = uses;
        self.bufs.calls = calls;
        self.bufs.in_place = in_place;
        self.bufs.loops.taken = taken;
    }

    /// Which `Inst::Const`s never need a frame slot, because every use of them
    /// is an immediate operand of a stencil that has an immediate variant.
    /// Each is marked in `immediate`, and lives at [`Loc::Imm`].
    ///
    /// [`zero_divisor`] is the one use that is *not* eligible however good the
    /// stencil is.
    fn constants(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        total: &ir::PerValue<u32>,
        constants: &mut ir::PerValue<Option<u64>>,
        immediate: &mut ir::PerValue<bool>,
        (immortal, late): (&mut Vec<ir::ValueId>, &mut Vec<Late>),
    ) {
        *constants = code.per_value_in(constants, None);
        immortal.clear();
        late.clear();
        for block in code.blocks() {
            for i in &block.insts {
                if let ir::Inst::Const { dest, value } = i {
                    *constants.get_mut(*dest) = literal(value, code.ty_of(*dest));
                }
            }
        }
        // A use is immediate-eligible only as an operand of a binary operation
        // whose immediate variant this level has: the right one, or the left
        // one of a stencil such as `k - x` whose right operand is no constant.
        // A `wrapping<Op>` call is that operation (`Emit::open_body`), so its
        // right operand is one too, and so is a `core/bits` shift's literal
        // count, or else the left one of a left shift, which is `1 << n` in a
        // mask.
        let mut imm = code.per_value_in(&mut self.bufs.imm, 0);
        for block in code.blocks() {
            for i in &block.insts {
                if let Some((key, operand)) = self.call_immediate(prog, i, constants) {
                    if constants.get(operand).is_some() && self.has(key.as_str()) {
                        *imm.get_mut(operand) += 1;
                    }
                    continue;
                }
                if let ir::Inst::MakeArray { dest, ty, elems } = i {
                    if self.constant_list(prog, *ty, elems, constants).is_some() {
                        elems.iter().for_each(|e| *imm.get_mut(*e) += 1);
                        immortal.push(*dest);
                    }
                    continue;
                }
                if let ir::Inst::Binary {
                    op, prim, lhs, rhs, ..
                } = i
                {
                    // A `Str` comparison has no immediate form.
                    let Some(scalar) = prim.scalar() else {
                        continue;
                    };
                    let (tag, _, _) = super::emit::prim_tag(scalar);
                    let name = op.name();
                    if let Some(k) = *constants.get(*rhs) {
                        let key = key!["bin/", name, "/", tag, "/fi/f"];
                        if self.has(&key) && !zero_divisor(name, tag, k) {
                            *imm.get_mut(*rhs) += 1;
                        }
                    } else if constants.get(*lhs).is_some()
                        && self.has(&key!["bin/", name, "/", tag, "/if/f"])
                    {
                        *imm.get_mut(*lhs) += 1;
                    }
                }
            }
        }
        self.late_records(prog, code, total, constants, late);
        for f in late.iter().flat_map(|l| &l.fields) {
            *imm.get_mut(*f) += 1;
        }
        *immediate = code.per_value_in(immediate, false);
        for (v, i) in immediate.iter_mut() {
            let seen = *total.get(v);
            if constants.get(v).is_some() && seen > 0 && seen == *imm.get(v) {
                *i = true;
            }
        }
        self.bufs.imm = imm;
    }

    /// The records [`Fn2::late`] holds: a `MakeStruct` whose fields are all
    /// constants of one to eight bytes and whose one use is an argument of
    /// another block's jump. Its slot is its own from where it is made to
    /// that jump, so writing it at the jump instead is the same, and its
    /// fields need no slots: they are written as immediates. A record is
    /// never in a register: the `MakeStruct` writes its slot.
    fn late_records(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        total: &ir::PerValue<u32>,
        constants: &ir::PerValue<Option<u64>>,
        late: &mut Vec<Late>,
    ) {
        for (block, b) in code.iter() {
            for i in &b.insts {
                let ir::Inst::MakeStruct { dest, ty, fields } = i else {
                    continue;
                };
                let mut constant = |f: &ir::ValueId| {
                    let w = self.width_of(prog, code.ty_of(*f));
                    constants.get(*f).is_some() & w.is_power_of_two() & (w <= 8)
                };
                if (*total.get(*dest) == 1) & fields.iter().all(&mut constant) {
                    late.push(Late {
                        value: *dest,
                        block,
                        ty: Some(*ty),
                        fields: fields.clone(),
                    });
                }
            }
        }
        if !late.is_empty() {
            let mut passed = Vec::with_capacity(late.len());
            for (b, block) in code.iter() {
                if let ir::Term::Jump(t) = &block.term {
                    let elsewhere =
                        |a: &ir::ValueId| late.iter().any(|l| (l.value == *a) & (l.block != b));
                    passed.extend(t.args.iter().copied().filter(elsewhere));
                }
            }
            late.retain(|l| passed.contains(&l.value));
        }
        // A constant a jump passes and nothing else reads is written where
        // the jump copies it, as such a record is, whichever block made it:
        // its slot is its own from there to the jump. A default `getOr`
        // passes past its bounds test is the one that matters.
        for (block, b) in code.iter() {
            let ir::Term::Jump(t) = &b.term else {
                continue;
            };
            for a in &t.args {
                if constants.get(*a).is_none() || *total.get(*a) != 1 {
                    continue;
                }
                let w = self.width_of(prog, code.ty_of(*a));
                if w.is_power_of_two() & (w <= 8) {
                    late.push(Late {
                        value: *a,
                        block,
                        ty: None,
                        fields: Vec::new(),
                    });
                }
            }
        }
    }

    /// The `Str` literals of a loop that `Bufs::hoisted` has written once, at
    /// the start of the entry block, rather than on every pass: a literal is
    /// three words, written with seven instructions.
    ///
    /// A block counts as a loop's when it lies, in block order, between a back
    /// edge's target and its source. That is a guess at where the passes are,
    /// and nothing rests on it: the entry block runs first, and once, on every
    /// way through the function. What makes the early write right is that
    /// nothing writes the slot again. The literal is read only as a call's
    /// argument, which the call copies or reads and never writes, it is no
    /// argument [`Jit::pin_call_values`] sank into the call, and no other
    /// value's slot overlaps its own.
    // Out of line, as `write_hoisted` is: inlined, they changed how
    // `Jit::function` was compiled, which every function paid for.
    #[inline(never)]
    fn hoist(&mut self, code: &ir::Code, st: &mut Fn2) {
        let Bufs {
            hoisted,
            loops,
            width,
            ..
        } = &mut *self.bufs;
        for (bi, block) in code.iter() {
            if !loops.edges.iter().any(|(h, p)| *h <= bi && bi <= *p) {
                continue;
            }
            for (k, i) in block.insts.iter().enumerate() {
                if let ir::Inst::Const {
                    dest,
                    value: ir::Const::Str(_),
                } = i
                {
                    if !dropped(st, *dest) {
                        hoisted.push((*dest, bi, k as u32, 0));
                    }
                }
            }
        }
        if hoisted.is_empty() {
            return;
        }
        for block in code.blocks() {
            for i in &block.insts {
                if let ir::Inst::Call { args, .. } | ir::Inst::CallIndirect { args, .. } = i {
                    for a in args {
                        hoisted
                            .iter_mut()
                            .filter(|(v, ..)| v == a)
                            .for_each(|(.., r)| *r += 1);
                    }
                }
            }
        }
        hoisted.retain(|(v, _, _, r)| {
            let (lo, hi) = (st.at(*v), st.at(*v) + *width.get(*v));
            *r == *st.uses.get(*v)
                && st
                    .slot
                    .iter()
                    .all(|(u, at)| u == *v || *at >= hi || *at + *width.get(u) <= lo)
        });
        for (v, ..) in hoisted.iter() {
            *st.sunk.get_mut(*v) = Some(AT_ENTRY);
        }
    }

    /// The literals [`Jit::hoist`] moved to the entry block, written at its
    /// start. The list is set aside while they are written.
    #[inline(never)]
    fn write_hoisted(&mut self, prog: &ir::Program, code: &ir::Code, st: &mut Fn2) {
        let hoisted = std::mem::take(&mut self.bufs.hoisted);
        let defs = hoisted
            .iter()
            .filter_map(|(_, b, k, _)| code.get(*b).insts.get(*k as usize));
        for inst in defs {
            self.inst(prog, code, st, inst);
        }
        self.bufs.hoisted = hoisted;
    }

    /// The operand of a runtime call that `Emit::open_body` can write as an
    /// immediate, and the stencil it writes then: a `wrapping<Op>` call's
    /// right one, as the `bin/<op>` it is; a `core/bits` shift's or rotate's
    /// literal count, as `bits/<stem>/<width>/n`, where a shift's is inside
    /// the width so that there is nothing to check; and otherwise a left
    /// shift's left one, as `bits/shl/<width>/k`.
    pub(super) fn call_immediate(
        &self,
        prog: &ir::Program,
        i: &ir::Inst,
        constants: &ir::PerValue<Option<u64>>,
    ) -> Option<(super::jit::Key, ir::ValueId)> {
        let ir::Inst::Call { func, args, .. } = i else {
            return None;
        };
        let ir::Body::Runtime(r) = &prog.funcs.get(*func).body else {
            return None;
        };
        match *self.routes.bodies.get(r.key) {
            super::route::Body::Number(num, super::route::Number::Wrapping(name)) => {
                let (tag, _, _) = super::emit::prim_tag(num.scalar());
                Some((key!["bin/", name, "/", tag, "/fi/f"], *args.get(1)?))
            }
            super::route::Body::Bits {
                stem,
                width,
                counted: true,
            } => {
                let count = *args.get(1)?;
                let rotate = stem.starts_with("rotate");
                if constants
                    .get(count)
                    .is_some_and(|k| rotate || k < u64::from(width))
                {
                    Some((key!["bits/", stem, "/", width, "/n"], count))
                } else if stem == "shl" {
                    Some((key!["bits/shl/", width, "/k"], *args.first()?))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The `bits/<stem>/<width>/n` stencil that takes count `n` as its
    /// immediate: any count of a rotate, and a shift's inside the width, where
    /// the library has the stencil.
    pub(super) fn bits_count_key(&self, stem: &str, width: u32, n: Option<u64>) -> Option<Key> {
        let in_range = stem.starts_with("rotate") || n? < u64::from(width);
        let key = key!["bits/", stem, "/", width, "/n"];
        (in_range && self.has(key.as_str())).then_some(key)
    }

    /// Whether `i` calls a runtime row, which `emit.rs::call` emits as
    /// `rt_call`.
    fn row_call(&self, prog: &ir::Program, i: &ir::Inst) -> bool {
        let ir::Inst::Call { func, .. } = i else {
            return false;
        };
        let ir::Body::Runtime(r) = &prog.funcs.get(*func).body else {
            return false;
        };
        matches!(self.routes.bodies.get(r.key), super::route::Body::Row(_))
    }

    /// The library index of the `brcmp` stencil that makes `x`'s comparison
    /// and branches on it, where the library has one.
    fn brcmp_at(&self, st: &Fn2, x: &Test) -> Option<usize> {
        let s = x.prim.scalar()?;
        self.brcmp_key(st, x.op.name(), s, x.lhs, x.rhs)
    }

    /// Looks up `brcmp/{op}/{tag}/{a}{b}`, choosing the zero-compare `z`
    /// variant for floats compared against `+0.0`.
    fn brcmp_key(
        &self,
        st: &Fn2,
        op: &str,
        s: crate::compiler::semantics::types::Scalar,
        lhs: ir::ValueId,
        rhs: ir::ValueId,
    ) -> Option<usize> {
        let (tag, _, _) = super::emit::prim_tag(s);
        let a = st.loc(lhs).tag();
        let b = if s.is_float() && *st.constants.get(rhs) == Some(0) {
            "z"
        } else {
            st.loc(rhs).tag()
        };
        self.at(&key!["brcmp/", op, "/", tag, "/", a, b])
    }

    /// Where the tag a branch tests against `variant` (`ne`: for being some
    /// other variant) was made just before, at instruction `k`, by `compare`
    /// at an integer whose answer nothing else reads: that `compare`'s two
    /// operands and the `brcmp` stencil that tests them for that variant.
    /// `Less`, `Equal` and `Greater` are tags 0, 1 and 2 (`emit.rs`'s
    /// `compare_prim`).
    ///
    /// Not at a float, whose `compare` orders a NaN where `fcmp` does not.
    fn order_branch(
        &self,
        prog: &ir::Program,
        st: &Fn2,
        block: &ir::Block,
        (k, agg): (usize, ir::ValueId),
        (variant, ne): (u64, bool),
    ) -> Option<(ir::ValueId, ir::ValueId, usize)> {
        // `compare` takes two operands, so the slice pattern only restates it.
        let call = block.insts.get(k).and_then(|i| match i {
            ir::Inst::Call { dest, func, args } => Some((*dest, *func, args.as_slice())),
            _ => None,
        });
        let Some((dest, func, &[a, b])) = call else {
            return None;
        };
        let ir::Body::Runtime(r) = &prog.funcs.get(func).body else {
            return None;
        };
        let super::route::Body::Number(num, super::route::Number::Compare) =
            *self.routes.bodies.get(r.key)
        else {
            return None;
        };
        let (tag, _, _) = super::emit::prim_tag(num.scalar());
        let op = match (variant, ne) {
            (0, false) => "lt",
            (1, false) => "eq",
            (2, false) => "gt",
            (0, true) => "ge",
            (1, true) => "ne",
            (2, true) => "le",
            _ => return None,
        };
        let ok = (dest == agg)
            & (uses(st, agg) == 1)
            & !num.scalar().is_float()
            & st.sunk.get(a).is_none()
            & st.sunk.get(b).is_none();
        let (la, lb) = (st.loc(a).tag(), st.loc(b).tag());
        let at = ok.then(|| self.at(&key!["brcmp/", op, "/", tag, "/", la, lb]))??;
        Some((a, b, at))
    }

    /// Fusions the terminator can absorb.
    pub(super) fn plan_block(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &Fn2,
        block: &ir::Block,
    ) -> Plan {
        let n = block.insts.len();
        let mut skip = std::mem::take(&mut self.bufs.skip);
        skip.clear();
        skip.resize(n, false);
        let mut p = Plan {
            skip,
            cmpbr: None,
            tagsw: None,
            tagbr: None,
            incbr: None,
            eqk: None,
            thread: None,
        };
        // Every `Const` whose uses are all immediates disappears, and so does
        // one the call that reads it writes, and a record an edge builds
        // ([`Fn2::late`]).
        for (i, skip) in block.insts.iter().zip(p.skip.iter_mut()) {
            match i {
                ir::Inst::Const { dest, .. }
                    if dropped(st, *dest) || st.late.iter().any(|l| l.value == *dest) =>
                {
                    *skip = true;
                }
                ir::Inst::MakeStruct { dest, .. } if st.late.iter().any(|l| l.value == *dest) => {
                    *skip = true;
                }
                _ => {}
            }
        }
        if n == 0 {
            return p;
        }
        // The instructions the fusions below absorb, skipped once they are all
        // known: the comparison check reads the `Const`s' flags alone.
        let (mut cmp_at, mut inc_at, mut tag_test_at, mut order_at) = (None, None, None, None);
        // (d) The comparison immediately before a branch on its result.
        if let ir::Term::Branch { cond, .. } = &block.term {
            if let Some(k) = block.insts.iter().rposition(|i| i.results().contains(cond)) {
                // `k` came from a `rposition` over these same instructions and
                // `Plan::skip` has one flag per instruction, so a miss on
                // either would be this block disagreeing with itself; the
                // fusion is simply declined rather than guessed at.
                if let Some(ir::Inst::Binary {
                    op, prim, lhs, rhs, ..
                }) = block.insts.get(k)
                {
                    // Immediately before: the branch reads the operands where
                    // the comparison would have, and anything emitted between
                    // the two can reuse or clobber where that is (#297).
                    // Only a `Const` is skipped yet, so `k` is not.
                    if uses(st, *cond) == 1 && (k + 1..n).all(|j| ent(&p.skip, j, false)) {
                        let a = st.loc(*lhs).tag();
                        let b = st.loc(*rhs).tag();
                        // Fused where the library has the supernode: `sources`
                        // builds one for every operand shape of every
                        // comparison of every scalar type, and none for an
                        // operator that is not a comparison or for a `Str`.
                        let fused = prim
                            .scalar()
                            .and_then(|s| self.brcmp_key(st, op.name(), s, *lhs, *rhs));
                        if let Some(at) = fused {
                            cmp_at = Some(k);
                            p.cmpbr = Some((*lhs, *rhs, at));
                            let word = matches!(
                                prim,
                                crate::compiler::semantics::types::Prim::I64
                                    | crate::compiler::semantics::types::Prim::U64
                            );
                            if word && (a, b) == ("f", "i") {
                                p.eqk = match op {
                                    ir::BinOp::Eq => Some(false),
                                    ir::BinOp::Ne => Some(true),
                                    _ => None,
                                };
                            }
                        }
                        // (d') A test of a `GetTag` against a variant, which
                        // every refutable variant pattern is: the branch reads
                        // the tag in place, as a switch's case does, and the
                        // tag never lands in a slot.
                        if let (Some(_), ir::BinOp::Eq | ir::BinOp::Ne, Some(c)) =
                            (fused, op, *st.constants.get(*rhs))
                        {
                            let def = block.insts.get(..k).and_then(|before| {
                                before.iter().rposition(|i| i.results().contains(lhs))
                            });
                            if let Some(j) = def.filter(|j| {
                                uses(st, *lhs) == 1 && (j + 1..k).all(|x| ent(&p.skip, x, false))
                            }) {
                                // The test reads the aggregate's slot: `promote`
                                // gives no register to what a `GetTag` reads.
                                if let Some(ir::Inst::GetTag { agg, ty, .. }) = block.insts.get(j) {
                                    p.tagbr = Some((*agg, *ty, c, *op == ir::BinOp::Ne));
                                    tag_test_at = Some(j);
                                    // (d'') The tag an integer `compare` made
                                    // just before: the branch compares the
                                    // operands, and neither the call nor the
                                    // tag is emitted.
                                    let made = block.insts.get(..j).and_then(|before| {
                                        before.iter().rposition(|i| i.results().contains(agg))
                                    });
                                    let order = made
                                        .filter(|i| (i + 1..j).all(|x| ent(&p.skip, x, false)))
                                        .and_then(|i| {
                                            let ne = *op == ir::BinOp::Ne;
                                            let o = self.order_branch(
                                                prog,
                                                st,
                                                block,
                                                (i, *agg),
                                                (c, ne),
                                            );
                                            Some((i, o?))
                                        });
                                    if let Some((i, (a, b, at))) = order {
                                        p.tagbr = None;
                                        p.eqk = None;
                                        p.cmpbr = Some((a, b, at));
                                        order_at = Some(i);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some((k, incbr)) = self.incbr(code, st, block) {
            inc_at = Some(k);
            p.incbr = Some(incbr);
        }
        // (f) The tag load a switch discriminates on, folded into the first
        // comparison — the paper's `if (a[i] <op> b)` supernode, in the shape
        // this IR's `match` actually takes.
        //
        // `middle::lower` reads a `match`'s tag last thing before the switch,
        // and only the switch reads it. A merged tail-call group's dispatch
        // switch is the other kind, and it has a block with no instructions.
        // A switch with no tag load in front reads its discriminant's slot.
        let mut tag_at = None;
        if let ir::Term::Switch { .. } = &block.term {
            let k = n - 1;
            p.tagsw = match block.insts.get(k) {
                Some(ir::Inst::GetTag { agg, ty, .. }) => Some((*agg, *ty)),
                _ => None,
            };
            tag_at = p.tagsw.map(|_| k);
        }
        for (k, s) in p.skip.iter_mut().enumerate() {
            *s |= [cmp_at, inc_at, tag_at, tag_test_at, order_at].contains(&Some(k));
        }
        p
    }
}

/// The literal `v` is, where a `Const` before instruction `k` of `insts`
/// defines it.
fn literal_before(insts: &[ir::Inst], k: usize, v: ir::ValueId, code: &ir::Code) -> Option<u64> {
    insts.get(..k)?.iter().rev().find_map(|i| match i {
        ir::Inst::Const { dest, value } if *dest == v => literal(value, code.ty_of(v)),
        _ => None,
    })
}

/// [`Fn2::sunk`]'s mark for a literal [`Jit::hoist`] writes at the start of
/// the entry block: no block has an instruction at this index, so no call
/// writes it.
const AT_ENTRY: u32 = u32::MAX;

/// Whether a `Const` defining `dest` is emitted as nothing where it is
/// defined: every use of it is an immediate, the call that reads it writes
/// it, or the entry block does ([`AT_ENTRY`]).
pub(crate) fn dropped(st: &Fn2, dest: ir::ValueId) -> bool {
    matches!(st.home(dest), Loc::Imm) || st.sunk.get(dest).is_some()
}

/// The value [`Fn2::r2_for`] names: the block ends in a test of a frame word
/// against a literal, which [`Jit::chain_test`] does by loading the word into
/// `r2`, and the arithmetic emitted just before it is what defines the word.
/// `r2` is free there: the test is about to overwrite it, and `promote` keeps
/// no loop variable in it. `Plan::eqk` holds only for a word the test reads
/// from its frame slot, so the value is an `Int` or a `UInt` with a slot.
fn r2_for(block: &ir::Block, plan: &Plan) -> Option<ir::ValueId> {
    let (lhs, _, _) = plan
        .cmpbr
        .filter(|_| plan.eqk.is_some() && plan.tagbr.is_none())?;
    let last = block
        .insts
        .iter()
        .zip(plan.skip.iter())
        .rfind(|(_, skip)| !**skip)?;
    match last.0 {
        ir::Inst::Binary { dest, .. } if *dest == lhs => Some(lhs),
        _ => None,
    }
}

/// The loop test a jump to `t` can take in place of the jump: the header is
/// one instruction and a branch that passes nothing, and the jump copies
/// nothing, each argument being in its parameter's frame slot already.
pub(crate) fn copyless_test<'c>(
    code: &'c ir::Code,
    st: &Fn2,
    t: &ir::Target,
) -> Option<(&'c ir::Block, ir::ValueId, &'c ir::Target, &'c ir::Target)> {
    let header = code.get(t.block);
    let ir::Term::Branch { cond, then, else_ } = &header.term else {
        return None;
    };
    // A block whose start writes a loop variable's slot ([`Fn2::spills`])
    // is never `t`'s: its one way in is a branch out of the loop, and a jump
    // out of a loop has no way back into it, so it is not in the loop.
    if header.insts.len() != 1 || !then.args.is_empty() || !else_.args.is_empty() {
        return None;
    }
    let frame = |v: ir::ValueId| matches!(st.home(v), Loc::Frame);
    // A record an edge builds ([`Fn2::late`]) is a copy too.
    let late = |v: &ir::ValueId| st.late.iter().any(|l| l.value == *v);
    let copies = header
        .params
        .iter()
        .zip(t.args.iter())
        .any(|(p, a)| !frame(*p) || !frame(*a) || (st.at(*p) != st.at(*a)) | late(a));
    if copies {
        return None;
    }
    Some((header, *cond, then, else_))
}

/// A jump that passes a variant it built, and where it lands once the blocks
/// that only test that value's tag have chosen ([`thread`]).
#[derive(Clone, Copy)]
pub(crate) struct Thread {
    pub from: ir::BlockId,
    pub to: ir::BlockId,
    /// The block whose tag the jump reads first: its target, or the block
    /// past those that only pass their arguments on.
    pub first: ir::BlockId,
    /// How many of those blocks there are.
    pub hops: usize,
    /// How many `Const`s that block defines before it reads the tag, which
    /// the jump defines in its place, with the counts of constant lists
    /// among them, which do nothing.
    pub prefix: usize,
    /// The index of the `MakeEnum` the jump's block can leave out.
    pub skip: Option<usize>,
    /// Whether the variant is all the block builds and all the jump passes,
    /// straight to a block that reads the tag first.
    pub alone: bool,
    /// For a jump that passes a constant `Bool` past the branch on it
    /// ([`bool_thread`]): the position of the `Bool` among the block's
    /// parameters, and the arm it picks, 0 for `then` and 1 for `else`.
    pub pick: Option<(usize, usize)>,
    /// For a jump that passes the comparison it ends in as the `Bool` the
    /// branch tests ([`compare_thread`]): the comparison, which the jump
    /// makes as a test that goes to `to` or to its `else_`.
    pub test: Option<Test>,
}

/// [`Thread::test`].
#[derive(Clone, Copy)]
pub(crate) struct Test {
    pub op: ir::BinOp,
    pub prim: crate::compiler::semantics::types::Prim,
    pub lhs: ir::ValueId,
    pub rhs: ir::ValueId,
    pub else_: ir::BlockId,
    /// The library index of the `brcmp` stencil that makes it.
    pub at: usize,
}

/// The target of a block that holds nothing and only jumps.
pub(crate) fn forward(b: &ir::Block) -> Option<&ir::Target> {
    match &b.term {
        ir::Term::Jump(t) if b.insts.is_empty() => Some(t),
        _ => None,
    }
}

/// The [`Thread`] of `from`'s jump: an inlined function answering an enum to a
/// `match`, whose tag is then neither stored, read back nor tested.
///
/// The jump may reach the first test through blocks that hold nothing and
/// pass their arguments on, as an `if`'s join does, and that block may define
/// `Const`s before it reads the tag, as a default does, or count a constant
/// list, which does nothing. The jump makes those blocks' copies and defines
/// those `Const`s itself.
///
/// A block passed over after the first has no parameter, and holds nothing
/// but the tag, the literals it is tested against and the test, each read
/// once, by the test, so nothing past it misses a value it defines. The jump,
/// every block it passes and the landing are in one promotion region, so a
/// register the landing reads holds what the edges left there.
///
/// The `MakeEnum` is left out where only the first block's tag reads the
/// enum, and every edge passes it in the one slot, so they copy nothing of it
/// either.
pub(crate) fn thread(code: &ir::Code, st: &Fn2, from: ir::BlockId) -> Option<Thread> {
    if st.spills_at(from) {
        return None;
    }
    let a = code.get(from);
    let ir::Term::Jump(t) = &a.term else {
        return None;
    };
    if let Some(b) = bool_thread(code, st, from, t) {
        return Some(b);
    }
    // The block past those that only pass their arguments on. Bounded, since
    // nothing else stops a cycle of empty blocks.
    let (mut last, mut hops) = (t, 0);
    while let Some(n) = forward(code.get(last.block)) {
        hops += 1;
        if hops > 8 {
            return None;
        }
        last = n;
    }
    let first = last.block;
    let fb = code.get(first);
    let prefix = fb.insts.iter().position(|i| match i {
        ir::Inst::Const { .. } => false,
        ir::Inst::IncRef { value } | ir::Inst::DecRef { value, .. } => !st.immortal.contains(value),
        _ => true,
    })?;
    let Some(ir::Inst::GetTag { agg: p, .. }) = fb.insts.get(prefix) else {
        return None;
    };
    // Back from the first block to the jump: the value each edge passes as
    // the parameter the next one passes on, and the tag reads at the end.
    // Each edge is found again from the jump, as there are seldom any.
    let region = *st.region.get(from);
    let (mut arg, mut only, mut apart) = (*p, uses(st, *p) == 1, false);
    for k in (0..=hops).rev() {
        let mut e = t;
        for _ in 0..k {
            e = forward(code.get(e.block))?;
        }
        apart |= *st.region.get(e.block) != region;
        let i = code.get(e.block).params.iter().position(|q| *q == arg)?;
        arg = *e.args.get(i)?;
        only &= (uses(st, arg) == 1) & (st.at(arg) == st.at(*p));
    }
    let made = a.insts.iter().rposition(|i| i.results().contains(&arg))?;
    let Some(ir::Inst::MakeEnum { variant, .. }) = a.insts.get(made) else {
        return None;
    };
    let v = variant.index() as u64;
    // A block an edge with no arguments enters has no parameters, so only
    // the first one has any.
    let past = tag_test(fb.insts.get(prefix..)?, &fb.term, st, *p, v)?;
    let to = std::iter::successors(Some(past), |b| {
        let b = code.get(*b);
        tag_test(&b.insts, &b.term, st, *p, v)
    })
    .take(64)
    .last()?;
    if apart | (*st.region.get(to) != region) {
        return None;
    }
    Some(Thread {
        from,
        to,
        first,
        hops,
        prefix,
        skip: only.then_some(made),
        alone: (a.insts.len() == 1) & (t.args.len() == 1) & (hops == 0) & (prefix == 0),
        pick: None,
        test: None,
    })
}

/// The [`Thread`] of `from`'s jump to a block that holds nothing and branches
/// on a parameter the jump passes a constant `Bool` for: an `==` of two tags,
/// made on each side of its test and tested again where they meet, as
/// `number.min` does. Or that holds only the `!` of that parameter and
/// branches on it, as a `!=` of two tags makes. The jump makes the block's other copies and then the
/// arm's, and goes on to the arm's block. Nothing is copied into the `Bool`,
/// and its `Const` is left out where the jump is its one reader.
///
/// The branch is the parameter's one reader, and the jump, the block and the
/// arm's block are in one promotion region, so a register the arm's block
/// reads holds what the edges left there.
fn bool_thread(code: &ir::Code, st: &Fn2, from: ir::BlockId, t: &ir::Target) -> Option<Thread> {
    let e = code.get(t.block);
    let ir::Term::Branch { cond, then, else_ } = &e.term else {
        return None;
    };
    // The `Bool` whose `!` the branch tests, where the block makes one.
    let not = match e.insts.as_slice() {
        [ir::Inst::Unary {
            dest,
            op: ir::UnOp::Not,
            arg,
            ..
        }] => Some((*dest, *arg)),
        _ => None,
    }
    .filter(|(dest, _)| dest == cond)
    .map(|(_, arg)| arg);
    let tested = not.unwrap_or(*cond);
    // The position of the `Bool` the jump passes.
    let (i, arg) = (e.params.iter().zip(&t.args).enumerate())
        .find_map(|(i, (p, a))| (*p == tested).then_some((i, *a)))?;
    let region = *st.region.get(from);
    let ok = (e.insts.is_empty() | not.is_some())
        & (t.block != from)
        & (uses(st, *cond) == 1)
        & (uses(st, tested) == 1)
        & (*st.region.get(t.block) == region);
    let insts = &code.get(from).insts;
    let Some(k) = *st.constants.get(arg) else {
        let plain = ok & not.is_none();
        return plain.then(|| compare_thread(code, st, from, t, (i, arg), (then, else_)))?;
    };
    let (arm, to) = if (k != 0) == not.is_none() {
        (0, then)
    } else {
        (1, else_)
    };
    let skip = insts.iter().position(|i| match i {
        ir::Inst::Const { dest, .. } => (*dest == arg) & (uses(st, arg) == 1),
        _ => false,
    });
    (ok & stays_or_leaves(st, region, to.block)).then_some(Thread {
        from,
        to: to.block,
        first: t.block,
        hops: 0,
        prefix: 0,
        skip,
        alone: (insts.len() == usize::from(skip.is_some()))
            & (t.args.len() == 1)
            & to.args.is_empty(),
        pick: Some((i, arm)),
        test: None,
    })
}

/// Whether a [`bool_thread`] in `region` may go on to `to`: inside the
/// region, or out of every region, as the branch it goes past may. A
/// register of the region still holds its variable there: the jump goes to
/// a block of the region that isn't its header, so `promote` wrote no next
/// value into one, and `exit_spills` writes the slots at `to`'s start.
fn stays_or_leaves(st: &Fn2, region: u32, to: ir::BlockId) -> bool {
    let r = *st.region.get(to);
    (r == region) | (r == 0)
}

/// [`bool_thread`]'s jump where the `Bool` is the comparison `from` ends
/// with, such as each side of an `||` makes for the `if` it is the
/// condition of: the jump makes the comparison as the branch would, and the
/// `Bool` is neither written nor read back.
///
/// The `Bool` is all the jump passes, so no copy on the way can overwrite an
/// operand, and the arms take no arguments, so the test goes to them
/// straight. Every instruction after the comparison is a `Const` that isn't
/// made where it is defined.
fn compare_thread(
    code: &ir::Code,
    st: &Fn2,
    from: ir::BlockId,
    t: &ir::Target,
    (i, arg): (usize, ir::ValueId),
    (then, else_): (&ir::Target, &ir::Target),
) -> Option<Thread> {
    let insts = &code.get(from).insts;
    let k = insts.iter().rposition(|i| i.results().contains(&arg))?;
    let Some(&ir::Inst::Binary {
        op, prim, lhs, rhs, ..
    }) = insts.get(k)
    else {
        return None;
    };
    let region = *st.region.get(from);
    let after = insts
        .get(k + 1..)
        .unwrap_or_default()
        .iter()
        .all(|i| match i {
            ir::Inst::Const { dest, .. } => dropped(st, *dest),
            _ => false,
        });
    let ok = op.is_comparison()
        & after
        & (uses(st, arg) == 1)
        & (t.args.len() == 1)
        & then.args.is_empty()
        & else_.args.is_empty()
        & (then.block != else_.block)
        & stays_or_leaves(st, region, then.block)
        & stays_or_leaves(st, region, else_.block);
    ok.then_some(Thread {
        from,
        to: then.block,
        first: t.block,
        hops: 0,
        prefix: 0,
        skip: Some(k),
        alone: false,
        pick: Some((i, 0)),
        test: Some(Test {
            op,
            prim,
            lhs,
            rhs,
            else_: else_.block,
            at: 0,
        }),
    })
}

/// Lays out the `else_` of each test a [`thread`]ed jump makes right after
/// the jump's block, so that a missed test falls into it rather than
/// branching twice: the layout was fixed before the threads were known.
/// Only forward, where the jump's block doesn't fall into the test's other
/// arm, where the block before the `else_` doesn't go to it, and where the
/// `else_` isn't a `Switch`, whose last case the layout put after it.
fn fall_into_else(code: &ir::Code, threads: &[Thread], order: &mut Vec<ir::BlockId>) {
    for t in threads {
        let Some(x) = t.test else { continue };
        let at = |b: ir::BlockId| order.iter().position(|y| *y == b);
        let moved = at(t.from).zip(at(x.else_)).filter(|&(f, e)| {
            let goes = |p: &ir::BlockId| code.get(*p).term.targets().any(|y| y.block == x.else_);
            let before = order.get(e.wrapping_sub(1));
            let switch = matches!(code.get(x.else_).term, ir::Term::Switch { .. });
            (e > f + 1) & (order.get(f + 1) != Some(&t.to)) & !before.is_some_and(goes) & !switch
        });
        if let Some((f, e)) = moved {
            let b = order.remove(e);
            order.insert(f + 1, b);
        }
    }
}

/// The blocks a jump or branch still goes to once each [`thread`]ed jump goes
/// past its tests, which are the blocks emitted: one every way into which a
/// thread passes runs nothing. A branch counts as going both to its target
/// and to where [`hop`] sends it, since not every way of emitting one hops.
fn live(code: &ir::Code, st: &Fn2) -> ir::PerBlock<bool> {
    let mut live = code.per_block(false);
    let mut stack = vec![ir::BlockId::ENTRY];
    *live.get_mut(ir::BlockId::ENTRY) = true;
    while let Some(b) = stack.pop() {
        let mut go = |to: ir::BlockId| {
            if !*live.get(to) {
                *live.get_mut(to) = true;
                stack.push(to);
            }
        };
        if let Some(t) = st.threads.iter().find(|t| t.from == b) {
            go(t.to);
            if let Some(x) = t.test {
                go(x.else_);
            }
            continue;
        }
        for t in code.get(b).term.targets() {
            go(t.block);
            go(hop(st, t.block));
        }
    }
    live
}

/// Where a branch to `b` can go instead: past `b` where all it does is the
/// [`thread`]ed jump of a variant it leaves out, since `b` then runs nothing.
/// The branch needs no registers loaded on the way: `b` is in no promotion
/// region or in the branch's, as a region is entered only at its header, and
/// a header has parameters.
pub(crate) fn hop(st: &Fn2, b: ir::BlockId) -> ir::BlockId {
    st.threads
        .iter()
        .find(|t| (t.from == b) & t.alone & (t.skip.is_some() | t.pick.is_some()))
        .map_or(b, |t| t.to)
}

/// The block a block that only tests `p`'s tag goes to when the tag is `v`.
fn tag_test(
    insts: &[ir::Inst],
    term: &ir::Term,
    st: &Fn2,
    p: ir::ValueId,
    v: u64,
) -> Option<ir::BlockId> {
    let (mut tag, mut test, mut ok) = (None, None, true);
    for i in insts {
        ok &= i.results().iter().all(|r| uses(st, *r) == 1);
        match i {
            ir::Inst::GetTag { dest, agg, .. } => {
                ok &= (*agg == p) & tag.is_none();
                tag = Some(*dest);
            }
            ir::Inst::Const { .. } => {}
            ir::Inst::Binary {
                dest,
                op: ir::BinOp::Eq,
                lhs,
                rhs,
                ..
            } => {
                let k = *st.constants.get(*rhs);
                ok &= (tag == Some(*lhs)) & test.is_none() & k.is_some();
                test = Some((*dest, k == Some(v)));
            }
            _ => return None,
        }
    }
    let to = match (term, test) {
        (ir::Term::Switch { on, cases, default }, None) => {
            ok &= tag == Some(*on);
            cases
                .iter()
                .find(|(k, _)| *k == v)
                .map(|(_, t)| t)
                .or(default.as_ref())?
        }
        (ir::Term::Branch { cond, then, else_ }, Some((c, taken))) => {
            ok &= *cond == c;
            if taken {
                then
            } else {
                else_
            }
        }
        _ => return None,
    };
    (ok & to.args.is_empty()).then_some(to.block)
}

impl Jit<'_> {
    /// The [`Incbr`] this block's jump is, and the index of the increment it
    /// absorbs.
    fn incbr(&mut self, code: &ir::Code, st: &Fn2, block: &ir::Block) -> Option<(usize, Incbr)> {
        use crate::compiler::semantics::types::Prim;
        let ir::Term::Jump(t) = &block.term else {
            return None;
        };
        // The header's own shape, and that the jump copies nothing into it,
        // is [`copyless_test`]'s, asked last: it is the dearer question.
        let header = code.get(t.block);
        let Some(ir::Inst::Binary {
            dest,
            op: ir::BinOp::Ge,
            prim: Prim::U64,
            lhs,
            rhs,
            ..
        }) = header.insts.first()
        else {
            return None;
        };
        let k = header.params.iter().position(|p| p == lhs)?;
        let m = block.insts.len().checked_sub(1)?;
        let Some(ir::Inst::Binary {
            dest: sum,
            op: ir::BinOp::Add,
            prim,
            lhs: from,
            rhs: by,
            ..
        }) = block.insts.get(m)
        else {
            return None;
        };
        // The stencil reads `from` and `bound` from their frame slots, and
        // writes the sum to its own, which the jump shares with `into`. A
        // folded constant has no slot: the step is the stencil's immediate,
        // and a bound must be a slot. Only `middle::lower`'s walks over a list
        // (`lower/lists.rs`) have this header, bounded by a length.
        let frame = |v: ir::ValueId| matches!(st.home(v), Loc::Frame);
        if !matches!(prim, Prim::I64 | Prim::U64)
            || t.args.get(k) != Some(sum)
            || !matches!(st.home(*by), Loc::Imm)
            || !frame(*from)
            || !frame(*rhs)
        {
            return None;
        }
        let (_, cond, then, else_) = copyless_test(code, st, t)?;
        if *dest != cond {
            return None;
        }
        let by = (*st.constants.get(*by))?;
        Some((
            m,
            Incbr {
                from: *from,
                by,
                into: *lhs,
                bound: *rhs,
                back: else_.block,
                out: then.block,
            },
        ))
    }
}

/// Which blocks dominate which, for [`Jit::promote`]'s candidate filter.
///
/// Rooted at a virtual block that jumps to the entry and to every block that
/// nothing jumps to, because those are what `promote`'s walk counts as a way
/// in. Built once per function, by Cooper, Harvey and Kennedy's iteration ("A
/// Simple, Fast Dominance Algorithm"), and asked in constant time.
#[derive(Default)]
struct Dominance {
    /// Each node's entry in a preorder walk of the dominator tree, and one
    /// past its last descendant's: `a` dominates `b` exactly when `b`'s entry
    /// is inside `a`'s range. `None` for a block no way in reaches.
    range: PerNode<Option<(u32, u32)>>,
    /// The walks' storage, kept from one function to the next.
    succ: Lists<Node>,
    children: Lists<Node>,
    number: PerNode<usize>,
    post: Vec<Node>,
    seen: PerNode<bool>,
    idom: PerNode<Option<Node>>,
    /// A node, the next child to visit, and the clock when it was entered.
    stack: Vec<(Node, usize, u32)>,
}

impl Dominance {
    fn compute(&mut self, code: &ir::Code, preds: &Lists<ir::BlockId>) {
        let Dominance {
            range,
            succ,
            children,
            number,
            post,
            seen,
            idom,
            stack,
        } = self;
        let root = Node::Root;
        let way_in = |x: Node| x == Node::Block(ir::BlockId::ENTRY) || preds.of(x).is_empty();
        succ.fill(
            code,
            code.iter()
                .flat_map(|(x, _)| {
                    preds
                        .of(Node::Block(x))
                        .iter()
                        .map(move |p| (Node::Block(*p), Node::Block(x)))
                })
                .chain(
                    code.iter()
                        .map(|(x, _)| Node::Block(x))
                        .filter(move |x| way_in(*x))
                        .map(move |x| (root, x)),
                ),
        );

        // Postorder from the root.
        number.refill(code, usize::MAX);
        post.clear();
        seen.refill(code, false);
        *seen.get_mut(root) = true;
        stack.clear();
        stack.push((root, 0, 0));
        while let Some((x, k, _)) = stack.pop() {
            match succ.of(x).get(k).copied() {
                Some(y) => {
                    stack.push((x, k + 1, 0));
                    if !*seen.get(y) {
                        *seen.get_mut(y) = true;
                        stack.push((y, 0, 0));
                    }
                }
                None => {
                    *number.get_mut(x) = post.len();
                    post.push(x);
                }
            }
        }

        idom.refill(code, None);
        *idom.get_mut(root) = Some(root);
        let number: &PerNode<usize> = number;
        // Every node `intersect` meets has its immediate dominator already:
        // `a` and `b` do, and so does every node above them.
        let up = |idom: &PerNode<Option<Node>>, x: Node| idom.get(x).unwrap_or(root);
        let intersect = |idom: &PerNode<Option<Node>>, mut a: Node, mut b: Node| {
            while a != b {
                while number.get(a) < number.get(b) {
                    a = up(idom, a);
                }
                while number.get(b) < number.get(a) {
                    b = up(idom, b);
                }
            }
            a
        };
        let mut changed = true;
        while changed {
            changed = false;
            // Reverse postorder, the root (which is last) left out.
            for b in post.iter().rev().skip(1).copied() {
                let from_root = way_in(b).then_some(root);
                let mut next = None;
                for p in preds.of(b).iter().map(|p| Node::Block(*p)).chain(from_root) {
                    if idom.get(p).is_none() {
                        continue;
                    }
                    next = if let Some(n) = next {
                        Some(intersect(idom, p, n))
                    } else {
                        Some(p)
                    };
                }
                if *idom.get(b) != next {
                    *idom.get_mut(b) = next;
                    changed = true;
                }
            }
        }

        // The tree, numbered in preorder. Every node of `post` is one the
        // root reaches, so it has its immediate dominator.
        let idom: &PerNode<Option<Node>> = idom;
        children.fill(code, post.iter().rev().skip(1).map(|b| (up(idom, *b), *b)));
        range.refill(code, None);
        let mut clock = 0u32;
        stack.clear();
        stack.push((root, 0, 0));
        while let Some((x, k, mut entered)) = stack.pop() {
            if k == 0 {
                entered = clock;
                clock += 1;
            }
            match children.of(x).get(k).copied() {
                Some(y) => {
                    stack.push((x, k + 1, entered));
                    stack.push((y, 0, 0));
                }
                None => *range.get_mut(x) = Some((entered, clock)),
            }
        }
    }

    /// Whether every way from the root to `b` passes `a`, both being blocks
    /// some way in reaches.
    fn dominates(&self, a: ir::BlockId, b: ir::BlockId) -> bool {
        match (
            *self.range.get(Node::Block(a)),
            *self.range.get(Node::Block(b)),
        ) {
            (Some((lo, hi)), Some((at, _))) => lo <= at && at < hi,
            _ => false,
        }
    }

    /// Whether [`Jit::promote`]'s walk could accept the back edge from `p` to
    /// `h`. A `false` is certain; a `true` is for the walk to decide.
    ///
    /// The walk visits every predecessor of every block it reaches except the
    /// header, and gives up on reaching the entry or a block nothing jumps to.
    /// So it gives up exactly when one of those reaches `p` without passing
    /// `h`, which is when `h` does not dominate `p` from the virtual root. No
    /// edge enters the entry, and no block branches to itself (`ir::Code`), so
    /// `h` is neither the entry nor `p`.
    fn may_loop(&self, h: ir::BlockId, p: ir::BlockId) -> bool {
        match (
            *self.range.get(Node::Block(h)),
            *self.range.get(Node::Block(p)),
        ) {
            // No way in reaches `p`, so the walk cannot reach one either.
            (_, None) => true,
            (None, Some(_)) => false,
            (Some((lo, hi)), Some((at, _))) => lo <= at && at < hi,
        }
    }
}

/// What [`promote`] reads of the function: its code, what each instruction
/// and terminator reads ([`Operands`]), and how often each value is read.
#[derive(Clone, Copy)]
struct Reads<'t> {
    code: &'t ir::Code,
    opnd: &'t Operands,
    uses: &'t ir::PerValue<u32>,
    math: Option<(&'t ir::Program, &'t super::route::Routes<'t>)>,
}

/// Whether no block of `code` can reach itself. Blocks come off in
/// topological order once every edge into them has, and a cycle keeps its
/// blocks from ever coming off. `ways_in` and `ready` are storage only.
fn acyclic(code: &ir::Code, ways_in: &mut ir::PerBlock<u32>, ready: &mut Vec<ir::BlockId>) -> bool {
    *ways_in = code.per_block_in(ways_in, 0);
    for (_, b) in code.iter() {
        for t in b.term.targets() {
            *ways_in.get_mut(t.block) += 1;
        }
    }
    ready.clear();
    ready.extend(
        code.iter()
            .map(|(id, _)| id)
            .filter(|id| *ways_in.get(*id) == 0),
    );
    let mut done = 0;
    while let Some(x) = ready.pop() {
        done += 1;
        for t in code.get(x).term.targets() {
            let n = ways_in.get_mut(t.block);
            *n -= 1;
            if *n == 0 {
                ready.push(t.block);
            }
        }
    }
    done == code.blocks().len()
}

/// [`Jit::promote`], over the buffers it keeps between functions.
#[allow(
    clippy::too_many_arguments,
    reason = "the buffers `Jit` keeps between functions, each filled here"
)]
fn promote(
    loops_buf: &mut Loops,
    vars_buf: &mut ir::PerValue<Var>,
    tables: Reads<'_>,
    calls: &[u8],
    out: &mut ir::PerValue<Option<Reg>>,
    wt: &mut ir::PerValue<bool>,
    cross: &mut ir::PerValue<u32>,
    region: &mut ir::PerBlock<u32>,
    spills: &mut Vec<(ir::BlockId, ir::ValueId)>,
) {
    let Reads {
        code,
        opnd,
        uses,
        math,
    } = tables;
    spills.clear();
    loops_buf.taken.clear();
    // Every register but the last: one has to be left for the expression
    // temporaries the paper's own allocator keeps there, or the arithmetic
    // inside the loop loses more than the loop variable gains.
    const PROMOTABLE: [Reg; super::abi::CPS_REGISTER_COUNT - 1] = [Reg::R0, Reg::R1];
    // Only a back edge into a block with parameters can make a candidate
    // below, and most functions have none: they skip the tables.
    let back_edge = code.iter().any(|(p, b)| {
        b.term
            .targets()
            .any(|t| t.block <= p && !code.get(t.block).params.is_empty())
    });
    // A match's join is laid out ahead of its arms, so an edge back in the
    // layout is not a loop by itself. Where no block reaches itself, no
    // header dominates the source of an edge into it, and the search below
    // finds nothing at the cost of a dominator tree.
    if !back_edge || acyclic(code, &mut loops_buf.stamp, &mut loops_buf.stack) {
        // [`Jit::hoist`] reads the back edges this function has: none.
        loops_buf.edges.clear();
        return;
    }
    crate::profile::work(crate::profile::Work::LoopSearches, 1);
    let mut loops = std::mem::take(loops_buf);
    loops.promotable(code, calls);
    // `region` has a row per block, every one `0` (`Jit::function`), and
    // region `n`'s header is `headers[n - 1]`.
    let mut headers = std::mem::take(&mut loops.headers);
    headers.clear();
    for (h, lo, hi) in &loops.found {
        let blocks = loops.blocks.get(*lo..*hi).unwrap_or_default();
        if blocks.iter().any(|x| *region.get(*x) != 0) {
            continue;
        }
        headers.push(*h);
        let n = headers.len() as u32;
        for x in blocks {
            *region.get_mut(*x) = n;
        }
    }
    if headers.is_empty() {
        loops.headers = headers;
        *loops_buf = loops;
        return;
    }
    let body: &ir::PerBlock<u32> = region;
    let init = Var {
        owner: 0,
        gain: 0,
        stuck: 0,
        reg_ok: true,
        slot_inside: false,
        outside: false,
    };
    let mut vars = code.per_value_in(vars_buf, init);
    for (n, h) in (1u32..).zip(headers.iter()) {
        for p in &code.get(*h).params {
            vars.get_mut(*p).owner = n;
        }
    }
    // A join inside a loop that hands its parameter straight back to the
    // header, as a `filter`'s does with the count it keeps, can hold that
    // parameter in the loop variable's own register.
    let mut joins = std::mem::take(&mut loops.joins);
    joins.clear();
    for (j, b) in code.iter() {
        let Some(h) = body
            .get(j)
            .checked_sub(1)
            .and_then(|k| headers.get(k as usize))
        else {
            continue;
        };
        let ir::Term::Jump(t) = &b.term else { continue };
        if t.block != *h {
            continue;
        }
        for (p, q) in code.get(*h).params.iter().zip(t.args.iter()) {
            if let Some(at) = b.params.iter().position(|x| x == q) {
                join_feeds(&loops.preds, tables, (j, at), *q, *p, &mut joins);
            }
        }
    }

    // Where every value is used, and whether every one of those uses can
    // read a register: one inside the value's own region.
    let outside = &mut loops.outside;
    outside.clear();
    for (bi, b) in code.iter() {
        let inside = *body.get(bi);
        let mut note = |o: ir::ValueId, ok: bool| {
            let v = vars.get_mut(o);
            let ours = inside != 0 && v.owner == inside;
            if ours {
                v.gain += if ok { 1 } else { -1 };
            }
            v.slot_inside |= ours && !ok;
            v.outside |= !ours;
            v.reg_ok &= ok && ours;
            if v.owner != 0 && !ours {
                outside.push((o, bi));
            }
        };
        let mut rows = opnd.rows(bi, b.insts.len());
        for (i, row) in b.insts.iter().zip(&mut rows) {
            for o in row {
                note(*o, reads_register(code, math, i, *o));
            }
        }
        // The terminator's row is its own operands and then its edges'
        // arguments, which are read below.
        let row = rows.next().unwrap_or_default();
        let args: usize = b.term.targets().map(|t| t.args.len()).sum();
        let ok = matches!(b.term, ir::Term::Branch { .. });
        for o in row.iter().take(row.len().saturating_sub(args)) {
            note(*o, ok);
        }
        // An edge argument is a register use only when it lands in the same
        // register it already sits in, which the edge emitter turns into
        // nothing at all: a loop variable handed back to its own header, or
        // to a join that hands it on there in that register.
        for t in b.term.targets() {
            for (p, a) in code.get(t.block).params.iter().zip(t.args.iter()) {
                let own = vars.get(*p).owner != 0;
                let same = (*p == *a && own) || joins.contains(&(*p, *a));
                let v = vars.get_mut(*a);
                let ours = inside != 0 && v.owner == inside;
                v.slot_inside |= ours && !same;
                v.outside |= !ours;
                v.reg_ok &= same;
                if v.owner != 0 && !ours {
                    outside.push((*a, bi));
                }
            }
        }
    }
    outside.sort_unstable();
    outside.dedup();
    // The next values the hand-over below can't put in the register: those
    // read elsewhere too.
    for (bi, b) in code.iter() {
        let n = *body.get(bi);
        let Some(header) = n.checked_sub(1).and_then(|k| headers.get(k as usize)) else {
            continue;
        };
        for t in b.term.targets().filter(|t| t.block == *header) {
            for (p, a) in code.get(t.block).params.iter().zip(t.args.iter()) {
                let free = p == a || joins.contains(&(*a, *p));
                if !free && next_value(tables, bi, *a).is_none() {
                    vars.get_mut(*p).stuck += 1;
                }
            }
        }
    }

    // Each region numbers its registers from the first: none is live
    // outside its own region, so two regions never meet in one. The
    // registers go to the variables read most inside the loop, less two for
    // each way back that stores and reloads one, the first parameter on a
    // tie: matmul's `dot` reads `k` five times a step and `i` once, and `i`
    // comes first.
    for (n, h) in (1u32..).zip(headers.iter()) {
        let (mut ki, mut kf) = (0usize, 0usize);
        for r in PROMOTABLE {
            for float in [false, true] {
                let mut best: Option<(ir::ValueId, i32)> = None;
                for p in &code.get(*h).params {
                    let ty = code.ty_of(*p);
                    let scalar = matches!(
                        ty,
                        ir::Type::I64
                            | ir::Type::Ptr
                            | ir::Type::I1
                            | ir::Type::I8
                            | ir::Type::I16
                            | ir::Type::I32
                            | ir::Type::F64
                    );
                    let v = vars.get(*p);
                    let rank = v.gain - 2 * v.stuck;
                    if !scalar
                        || (ty == ir::Type::F64) != float
                        || out.get(*p).is_some()
                        || *uses.get(*p) == 0
                        || v.gain <= 0
                        || best.is_some_and(|(_, r)| r >= rank)
                    {
                        continue;
                    }
                    best = Some((*p, rank));
                }
                let Some((p, _)) = best else {
                    continue;
                };
                *out.get_mut(p) = Some(r);
                *cross.get_mut(p) = n;
                *wt.get_mut(p) = !vars.get(p).reg_ok;
                if float {
                    kf += 1;
                } else {
                    ki += 1;
                }
            }
        }
        loops.taken.push((ki, kf));
    }
    for (v, p) in &joins {
        if let Some(r) = *out.get(*p) {
            *out.get_mut(*v) = Some(r);
            *cross.get_mut(*v) = *cross.get(*p);
            *wt.get_mut(*v) = false;
        }
    }
    // The value the back edge hands the parameter belongs in the parameter's
    // own register, or the loop-carried chain still goes through memory:
    // `add x8, x2, #2 ; str x8, [fp] ; ldr x2, [fp]` instead of
    // `add x2, x2, #2`. Measured, this is the whole of the difference —
    // without it the promotion is 36% *slower* than leaving the variable in
    // the frame, because it adds a reload to a chain that already had a
    // store-to-load forward in it.
    for (bi, b) in code.iter() {
        let n = *body.get(bi);
        let Some(header) = n.checked_sub(1).and_then(|k| headers.get(k as usize)) else {
            continue;
        };
        // Only where every way on is a back edge or out of the region. The
        // value takes the parameter's register before the terminator, so a
        // block of the region past it would read the parameter's register and
        // find the next value in it. Out of the region, `exit_spills` leaves
        // such a block's ways out alone.
        if b.term
            .targets()
            .any(|t| t.block != *header && *body.get(t.block) == n)
        {
            continue;
        }
        for t in b.term.targets() {
            if t.block != *header {
                continue;
            }
            for (p, a) in code.get(t.block).params.iter().zip(t.args.iter()) {
                let Some(k) = *out.get(*p) else {
                    continue;
                };
                if p == a || out.get(*a).is_some() {
                    continue;
                }
                // `a` has `p`'s type (`ir::verify`), so it reads the same
                // register file.
                let Some(di) = next_value(tables, bi, *a) else {
                    continue;
                };
                // The rows past `a`'s definition, the terminator's with its
                // edges' arguments. The hand-over itself, `a` at `p` in `t`,
                // reads no register: `a` has none yet. A register of the
                // other file has the same number and is another register.
                let float = code.ty_of(*a) == ir::Type::F64;
                let clash = (di + 1..=b.insts.len())
                    .flat_map(|k| opnd.inst(bi, k))
                    .any(|o| *out.get(*o) == Some(k) && (code.ty_of(*o) == ir::Type::F64) == float);
                if clash {
                    continue;
                }
                *out.get_mut(*a) = Some(k);
                *cross.get_mut(*a) = n;
                *wt.get_mut(*a) = false;
            }
        }
    }
    for (n, h) in (1u32..).zip(headers.iter()) {
        exit_spills(&loops, &vars, code, body, n, *h, out, wt, spills);
    }
    spills.sort_unstable();
    *vars_buf = vars;
    loops.headers = headers;
    loops.joins = joins;
    *loops_buf = loops;
}

/// The values that can take loop variable `p`'s register where block `j`
/// jumps to `p`'s header and hands it its parameter `q`, the `at`th, as `p`:
/// `q` itself and what each edge into `j` passes it, pushed to `joins` as
/// `(value, p)`, or nothing when one of them cannot.
///
/// From the edge into `j` on, `p`'s register holds `q`, so nothing in `j`
/// may read `p`, and the jump alone reads `q`. An edge that passes `p` leaves
/// the register as it is. Any other passes a [`next_value`] of its block,
/// past which the block reads `p` nowhere, and the block only jumps to `j`:
/// as `promote` hands a loop's next value to its header in the register it
/// is meant for.
fn join_feeds(
    preds: &Lists<ir::BlockId>,
    tables: Reads<'_>,
    (j, at): (ir::BlockId, usize),
    q: ir::ValueId,
    p: ir::ValueId,
    joins: &mut Vec<(ir::ValueId, ir::ValueId)>,
) {
    let Reads {
        code, opnd, uses, ..
    } = tables;
    let reads_p = |b: ir::BlockId, from: usize| {
        (from..=code.get(b).insts.len()).any(|k| opnd.inst(b, k).contains(&p))
    };
    if *uses.get(q) != 1 || reads_p(j, 0) {
        return;
    }
    let start = joins.len();
    joins.push((q, p));
    for s in preds.of(Node::Block(j)) {
        let sb = code.get(*s);
        let args = sb.term.targets().filter(|t| t.block == j);
        for a in args.filter_map(|t| t.args.get(at).copied()) {
            if a == p {
                continue;
            }
            let ok = matches!(sb.term, ir::Term::Jump(_))
                && next_value(tables, *s, a).is_some_and(|di| !reads_p(*s, di + 1));
            if !ok {
                joins.truncate(start);
                return;
            }
            joins.push((a, p));
        }
    }
}

/// Where block `bi` defines `a` as a value an edge can hand on in a register:
/// by arithmetic with a register result, and read nowhere but by that edge
/// and by instructions after it in the block that take a register, as the
/// loop's own test of `i + 1` does. A read anywhere else would find the slot,
/// which nothing writes.
fn next_value(tables: Reads<'_>, bi: ir::BlockId, a: ir::ValueId) -> Option<usize> {
    let Reads {
        code,
        opnd,
        uses,
        math,
    } = tables;
    let b = code.get(bi);
    let di = b.insts.iter().position(|i| i.results().contains(&a))?;
    let mut here = 0;
    for (k, i) in b.insts.iter().enumerate().skip(di + 1) {
        let n = opnd.inst(bi, k).iter().filter(|o| **o == a).count() as u32;
        if n != 0 && !reads_register(code, math, i, a) {
            here = u32::MAX;
            break;
        }
        here += n;
    }
    if here.saturating_add(1) != *uses.get(a) {
        return None;
    }
    let def = b.insts.get(di);
    let writes_reg = match def {
        Some(ir::Inst::Unary {
            op: ir::UnOp::FromBool,
            ..
        }) => false,
        Some(ir::Inst::Binary { .. } | ir::Inst::Unary { .. }) => true,
        Some(ir::Inst::ArrayGet { dest, .. }) => elem_reg_ty(code.ty_of(*dest)).is_some(),
        Some(ir::Inst::Call { func, .. }) => math.is_some_and(|(p, r)| is_math_unary(p, r, *func)),
        _ => false,
    };
    writes_reg.then_some(di)
}

/// The loop variables of region `n`, headed by `h`, that are read outside the
/// region but only from their registers inside it. Each one's slot is written
/// where the loop is left rather than on every way back: once, at the start of
/// each block outside the region that a read of it is past, where `wt` had
/// the edges write it on each step.
///
/// A block the loop is left into has the block it is left from as its only
/// way in, and a read past it is past nothing but that way out since the
/// last time the loop ran: the loop is entered only at its header, so getting
/// back to the block means leaving through it again. So its register still
/// holds the variable there, unless the block left from also goes back to the
/// header, where `promote` may have written the next value into it: such a
/// way out is not counted. A variable some read of which is past no counted
/// way out keeps `wt`.
#[allow(
    clippy::too_many_arguments,
    reason = "the tables `promote` has just filled"
)]
fn exit_spills(
    loops: &Loops,
    vars: &ir::PerValue<Var>,
    code: &ir::Code,
    body: &ir::PerBlock<u32>,
    n: u32,
    h: ir::BlockId,
    out: &ir::PerValue<Option<Reg>>,
    wt: &mut ir::PerValue<bool>,
    spills: &mut Vec<(ir::BlockId, ir::ValueId)>,
) {
    let wanted = |p: ir::ValueId| {
        let v = vars.get(p);
        out.get(p).is_some() && *wt.get(p) && v.outside && !v.slot_inside
    };
    let wanted: Vec<ir::ValueId> = code
        .get(h)
        .params
        .iter()
        .copied()
        .filter(|p| wanted(*p))
        .collect();
    if wanted.is_empty() {
        return;
    }
    // The blocks the region is left into that nothing else enters, from a
    // block that does not also go back.
    let mut exits: Vec<ir::BlockId> = Vec::new();
    for (x, b) in code.iter() {
        if *body.get(x) != n || b.term.targets().any(|t| t.block == h) {
            continue;
        }
        for t in b.term.targets() {
            let y = t.block;
            let only = loops.preds.of(Node::Block(y)).iter().all(|p| *p == x);
            if *body.get(y) != n && only {
                exits.push(y);
            }
        }
    }
    for p in wanted {
        let start = spills.len();
        let mut every = true;
        let from = loops.outside.partition_point(|(v, _)| *v < p);
        let reads = loops.outside.get(from..).unwrap_or_default();
        for (_, z) in reads.iter().take_while(|(v, _)| *v == p) {
            let z = *z;
            match exits.iter().find(|y| loops.dom.dominates(**y, z)) {
                Some(y) => spills.push((*y, p)),
                None => {
                    every = false;
                    break;
                }
            }
        }
        if every {
            *wt.get_mut(p) = false;
        } else {
            spills.truncate(start);
        }
    }
    spills.dedup();
}

/// How many times each value of `code` is read: as an instruction's operand, as
/// a terminator's, and as an edge's argument.
fn count_uses(
    code: &ir::Code,
    opnd: &Operands,
    spare: &mut ir::PerValue<u32>,
) -> ir::PerValue<u32> {
    let mut uses = code.per_value_in(spare, 0);
    for o in &opnd.ops {
        *uses.get_mut(*o) += 1;
    }
    uses
}

/// How many times `v` is read in the function `st` was built for. A value is
/// read only after the instruction that defines it, so this is every read of it
/// past that instruction.
fn uses(st: &Fn2, v: ir::ValueId) -> usize {
    *st.uses.get(v) as usize
}

/// Whether an instruction leaves the area past the frame alone — the callee's
/// frame, which [`Jit::pin_call_values`] keeps values in. Every call lays its
/// own frame out there, and so may anything that reaches a helper; what is
/// listed here writes only frame slots and scratch, or calls only C, which
/// runs on the machine stack.
fn keeps_callee_frame(i: &ir::Inst, routes: &super::route::Routes<'_>) -> bool {
    use super::route::Call;
    use crate::compiler::backend::intrinsic_keys::Leaf;
    match i {
        // A template's `str.concat` and a derived `show` or `hash` leaf call
        // only C. Any other intrinsic has a runtime row, which may run a Buri
        // step in the frame past this one (`glue.rs`'s entry thunk).
        ir::Inst::CallIntrinsic { key, .. } => matches!(
            routes.calls.get(*key),
            Call::Concat(_) | Call::Derive(Leaf::Show | Leaf::Hash, _)
        ),
        ir::Inst::Binary { prim, .. } => !matches!(
            prim,
            crate::compiler::semantics::types::Prim::Str
                | crate::compiler::semantics::types::Prim::Template
        ),
        ir::Inst::Const { .. }
        | ir::Inst::Unary { .. }
        | ir::Inst::MakeStruct { .. }
        | ir::Inst::MakeEnum { .. }
        | ir::Inst::GetField { .. }
        | ir::Inst::GetPayload { .. }
        | ir::Inst::GetTag { .. }
        | ir::Inst::ArrayLen { .. }
        | ir::Inst::ArrayGet { .. }
        | ir::Inst::ArraySet { .. }
        | ir::Inst::ArrayPrefix { .. }
        // A count is open-coded, and a dying block's glue runs on the
        // machine stack (`glue.rs`).
        | ir::Inst::IncRef { .. }
        | ir::Inst::DecRef { .. }
        | ir::Inst::Unbox { .. } => true,
        _ => false,
    }
}

/// The list a call at `k` is handed first, where the instruction after it
/// releases that list and is not skipped: what a `list.push` there may take
/// over (`Jit::dies_next`).
fn released_next(insts: &[ir::Inst], k: usize, skip: &[bool]) -> Option<ir::ValueId> {
    let (Some(ir::Inst::Call { args, .. }), Some(&ir::Inst::DecRef { value })) =
        (insts.get(k), insts.get(k + 1))
    else {
        return None;
    };
    (args.first() == Some(&value) && skip.get(k + 1) == Some(&false)).then_some(value)
}

/// An index worked out just before its bounds check and read again only by
/// the element read the check guards, as `xs.get(i * n + k).withDefault(0)`
/// is, goes to `r2` and not to its slot: the check and the read both take it
/// from there, so it is neither stored nor loaded back.
///
/// `regalloc` keeps a value in a register only within its block. This one
/// lives past the block's branch into the arm that reads the element, which
/// is safe because nothing in between writes `r2`: after the index come only
/// the list's length (a field read where it lies), literals and the
/// comparison, the branch writes no register, and the element read is the
/// first thing that arm does, whose one way in is the branch. A value
/// `regalloc` put in `r2` in this block is read by the index's own
/// definition or not after it, and the comparison's other operand is kept
/// out of `r2`.
fn checked_index_in_r2(code: &ir::Code, st: &mut Fn2) {
    for (id, block) in code.iter() {
        let ir::Term::Branch { cond, then, else_ } = &block.term else {
            continue;
        };
        let Some(k) = (block.insts.iter()).rposition(|i| !matches!(i, ir::Inst::Const { .. }))
        else {
            continue;
        };
        let Some(&ir::Inst::Binary {
            dest, op, lhs, rhs, ..
        }) = block.insts.get(k)
        else {
            continue;
        };
        if (dest != *cond) | !op.is_comparison() {
            continue;
        }
        let Some(j) = (block.insts.get(..k).unwrap_or_default().iter())
            .rposition(|i| !matches!(i, ir::Inst::Const { .. } | ir::Inst::ArrayLen { .. }))
        else {
            continue;
        };
        let Some(def @ &ir::Inst::Binary { dest: index, .. }) = block.insts.get(j) else {
            continue;
        };
        let read = |b: ir::BlockId| match code.get(b).insts.first() {
            Some(&ir::Inst::ArrayGet { index: i, .. }) => i == index,
            _ => false,
        };
        let arm = [then, else_].into_iter().find(|t| {
            t.args.is_empty() & (t.block != id) & (*st.npred.get(t.block) == 1) & read(t.block)
        });
        let ok = arm.is_some()
            & (index == lhs)
            & (code.ty_of(index) == ir::Type::I64)
            & !is_barrier(def)
            & (uses(st, index) == 2)
            & (*st.cross.get(index) == 0)
            & st.reg.get(index).is_none()
            & (*st.reg.get(rhs) != Some(Reg::R2));
        if ok {
            *st.reg.get_mut(index) = Some(Reg::R2);
        }
    }
}

/// Scalar element types that [`Inst::ArrayGet`] and [`Inst::ArraySet`] can
/// transfer directly into or out of a CPS register: `(is_f64, byte_width)`.
pub(crate) fn elem_reg_ty(ty: ir::Type) -> Option<(bool, u32)> {
    match ty {
        ir::Type::I1 | ir::Type::I8 => Some((false, 1)),
        ir::Type::I16 => Some((false, 2)),
        ir::Type::I32 => Some((false, 4)),
        ir::Type::I64 | ir::Type::Ptr => Some((false, 8)),
        ir::Type::F64 => Some((true, 8)),
        _ => None,
    }
}

/// Whether `func` is `math.squareRoot` or `math.absoluteFloat`, which
/// open-codes to a register-aware `{sqrt,abs}/f64` stencil.
fn is_math_unary(prog: &ir::Program, routes: &super::route::Routes<'_>, func: FuncIdx) -> bool {
    matches!(
        &prog.funcs.get(func).body,
        ir::Body::Runtime(r)
            if matches!(routes.bodies.get(r.key), super::route::Body::MathUnary(_))
    )
}

/// Whether `i` can read its operand `o` from a CPS register: an arithmetic
/// operand, a hardware `MathUnary` argument, any element's index, or a scalar
/// element stored by [`ir::Inst::ArraySet`].
fn reads_register(
    code: &ir::Code,
    math: Option<(&ir::Program, &super::route::Routes<'_>)>,
    i: &ir::Inst,
    o: ir::ValueId,
) -> bool {
    match i {
        ir::Inst::Unary {
            op: ir::UnOp::FromBool,
            ..
        } => false,
        ir::Inst::Binary { .. } | ir::Inst::Unary { .. } => true,
        // An array is never its own index or element.
        ir::Inst::ArrayGet { index, .. } => o == *index,
        ir::Inst::ArraySet {
            array,
            index,
            value,
            ..
        } => o == *index || (o != *array && elem_reg_ty(code.ty_of(*value)).is_some()),
        ir::Inst::Call { func, .. } => math.is_some_and(|(p, r)| is_math_unary(p, r, *func)),
        _ => false,
    }
}

/// Whether `i` builds a record or variant with a field behind a pointer, whose
/// `box/*` stencil allocates it: a call, so as much a barrier as
/// [`is_barrier`]'s.
#[inline]
fn boxes_a_field(prog: &ir::Program, tables: &Tables, layouts: &Layouts<'_>, i: &ir::Inst) -> bool {
    match i {
        ir::Inst::MakeStruct { ty, .. } => {
            let owner = &prog.type_info(ty.id()).ty;
            layouts.recursive(owner)
                && prog
                    .types
                    .fields(*ty)
                    .iter()
                    .any(|t| layouts.boxes(owner, t))
        }
        ir::Inst::MakeEnum {
            ty,
            variant,
            fields,
            ..
        } if !fields.is_empty() => {
            let owner = &prog.type_info(ty.id()).ty;
            layouts.is_pointer_niche(owner)
                || (layouts.recursive(owner)
                    && variant_types(tables, owner, variant.index())
                        .iter()
                        .any(|t| layouts.boxes(owner, t)))
        }
        _ => false,
    }
}

/// Whether the instruction at `k` is a `MakeStruct` the `ArraySet` after it
/// stores, which is the shape [`Jit::element_record`] asks the rest about. Every
/// instruction asks this, and few are one.
#[inline]
fn maybe_element_record(insts: &[ir::Inst], k: usize) -> bool {
    matches!(
        (insts.get(k), insts.get(k + 1)),
        (
            Some(ir::Inst::MakeStruct { .. }),
            Some(ir::Inst::ArraySet { .. })
        )
    )
}

/// An `ArrayGet` a `GetField` follows, which is the shape
/// [`Jit::element_fields`] asks the rest about.
#[derive(Clone, Copy)]
pub(crate) struct ElementGet {
    pub(crate) dest: ir::ValueId,
    pub(crate) array: ir::ValueId,
    pub(crate) index: ir::ValueId,
    pub(crate) list: ir::ListTy,
}

/// The instruction at `k`, if it is an [`ElementGet`].
#[inline]
fn element_get(insts: &[ir::Inst], k: usize) -> Option<ElementGet> {
    match (insts.get(k), insts.get(k + 1)) {
        (
            Some(&ir::Inst::ArrayGet {
                dest,
                array,
                ty,
                index,
            }),
            Some(ir::Inst::GetField { .. }),
        ) => Some(ElementGet {
            dest,
            array,
            index,
            list: ty,
        }),
        _ => None,
    }
}

/// A `GetField`'s result, record type and field.
pub(crate) fn field_read(
    i: &ir::Inst,
) -> Option<(
    ir::ValueId,
    ir::RecTy,
    crate::compiler::semantics::types::FieldId,
)> {
    match *i {
        ir::Inst::GetField {
            dest, ty, field, ..
        } => Some((dest, ty, field)),
        _ => None,
    }
}

/// [`Jit::mark_calls`]'s flag for an instruction that calls.
const CALLS: u8 = 1;
/// [`Jit::mark_calls`]'s flag for a record built into an element.
const TAKES_R2: u8 = 2;

fn is_barrier(i: &ir::Inst) -> bool {
    match i {
        ir::Inst::CallIntrinsic { .. } => true,
        // A comparison of two `Str`s is a *call* — `stencil_str_cmp` — and every
        // stencil that calls uses the zero-register prototype, so nothing may
        // be live in the CPS file across one. Missing this is not a slow
        // program, it is a wrong one: the register a loop variable was
        // promoted into comes back holding whatever the helper left.
        // So is a 128-bit divide or remainder, which the runtime works out
        // (`sources.rs::wide`).
        ir::Inst::Binary { prim, op, .. } => {
            use crate::compiler::semantics::types::Prim;
            matches!(prim, Prim::Str | Prim::Template)
                || matches!(prim, Prim::I128 | Prim::U128)
                    && matches!(
                        op,
                        ir::BinOp::Div
                            | ir::BinOp::Rem
                            | ir::BinOp::DivUnchecked
                            | ir::BinOp::RemUnchecked
                    )
        }
        ir::Inst::Call { .. }
        | ir::Inst::Parallel(_)
        | ir::Inst::Handover(_)
        | ir::Inst::CallIndirect { .. }
        | ir::Inst::ShowPrim { .. }
        | ir::Inst::Abort { .. }
        | ir::Inst::MakeArray { .. }
        | ir::Inst::ArraySlice { .. }
        | ir::Inst::ArrayAlloc { .. }
        // A box that isn't unique is released, which may run its glue.
        | ir::Inst::Unbox { .. }
        | ir::Inst::DecRef { .. } => true,
        _ => false,
    }
}

fn literal(c: &ir::Const, ty: ir::Type) -> Option<u64> {
    Some(match c {
        ir::Const::Bool(b) => u64::from(*b),
        ir::Const::Char(ch) => u32::from(*ch) as u64,
        ir::Const::Int { bits, negative } => {
            let x = bits.get() as u64;
            if *negative {
                x.wrapping_neg()
            } else {
                x
            }
        }
        ir::Const::Float(f) => {
            if ty == ir::Type::F32 {
                (*f as f32).to_bits() as u64
            } else {
                f.to_bits()
            }
        }
        _ => return None,
    })
}

/// The symbols a stencil body may reach on its own, as opposed to through a
/// hole the emitter binds.
///
/// Every one is a symbol the linker resolves out of the runtime archive or the
/// C library — the boundary `runtime.rs` draws — so this list is checked
/// against `cli/runtime/lib.rs`'s exports by a test rather than left to a link
/// error to discover.
pub const EXTERNALS: [&str; 8] = [
    runtime::ABORT,
    runtime::ABORT_DIV_ZERO,
    runtime::ABORT_UNREACHABLE,
    runtime::ALLOC,
    runtime::DROP,
    runtime::FREE,
    runtime::I128_DIVMOD,
    "memcpy",
];

/// The symbol a function of this program is emitted under.
///
/// `ir::Func::symbol` and nothing else: `FuncIdx` is a whole-program index and
/// would put every unit's key in every other unit's, which is the reason
/// `ir.rs` §"a callee is named by its symbol" gives for the field existing.
pub fn symbol_of(prog: &ir::Program, f: FuncIdx) -> &str {
    &prog.funcs.get(f).symbol
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::semantics::types::Prim;

    /// **A literal whose slot another literal holds is still cached.** It
    /// takes the next free slot and leaves the other one where it was.
    #[test]
    fn a_literal_whose_slot_is_taken_takes_the_next_one() {
        let Some(lib) = StencilTarget::ALL
            .into_iter()
            .find_map(|t| super::super::load(t).ok())
        else {
            panic!("no stencil library was built");
        };
        let key: &'static str = "ret";
        let home = Literals::slot(key);
        let mut literals = Literals {
            lib,
            ..Literals::default()
        };
        literals.slots[home] = (1, 1, 7);
        assert_eq!(literals.at(lib, key), lib.at(key).map(|(i, _)| i));
        assert_eq!(literals.slots[home], (1, 1, 7));
        let next = literals.slots[(home + 1) % LITERAL_SLOTS];
        assert_eq!((next.0, next.1), (key.as_ptr() as usize, 3));
    }

    fn bin(
        code: &mut ir::Code,
        at: ir::BlockId,
        op: ir::BinOp,
        lhs: ir::ValueId,
        rhs: ir::ValueId,
    ) -> ir::ValueId {
        let ty = match op {
            ir::BinOp::Add => ir::Type::I64,
            _ => ir::Type::I1,
        };
        let dest = code.value(ty);
        code.get_mut(at).insts.push(ir::Inst::Binary {
            site: ir::Site::NONE,
            dest,
            op,
            prim: Prim::I64,
            lhs,
            rhs,
        });
        dest
    }

    /// Where the block `b2` of [`next_value_registers`] goes.
    #[derive(Clone, Copy)]
    enum Way {
        /// Back to the header, and nowhere else.
        Back,
        /// Back to the header, or on to a block of the loop that reads `i`.
        Inside,
        /// Back to the header, or out of the loop to a block that reads `i`.
        Out,
    }

    /// A loop over `i` whose block `b2` computes `i + 1` and hands it back to
    /// the header, going on as `way` says to `b3`, which reads `i`. Answers
    /// the register `i` took and the one `i + 1` took.
    fn next_value_registers(way: Way) -> (Option<Reg>, Option<Reg>) {
        let mut code = ir::Code::new(&[ir::Type::I64, ir::Type::I64]);
        let [n, one] = code.entry().params[..] else {
            panic!("the entry takes two parameters")
        };
        let (header, [i, acc]) = code.block_of([ir::Type::I64; 2]);
        let b2 = code.block(&[]);
        let b3 = code.block(&[]);
        let exit = code.block(&[]);
        code.get_mut(ir::BlockId::ENTRY).term =
            ir::Term::Jump(ir::Target::new(header, vec![one, one]));
        let ended = bin(&mut code, header, ir::BinOp::Ge, i, n);
        code.get_mut(header).term = ir::Term::Branch {
            cond: ended,
            then: ir::Target::to(exit),
            else_: ir::Target::to(b2),
        };
        let next = bin(&mut code, b2, ir::BinOp::Add, i, one);
        let back = bin(&mut code, b2, ir::BinOp::Eq, acc, one);
        let again = ir::Target::new(header, vec![next, acc]);
        code.get_mut(b2).term = match way {
            Way::Back => ir::Term::Jump(again),
            Way::Inside | Way::Out => ir::Term::Branch {
                cond: back,
                then: again,
                else_: ir::Target::to(b3),
            },
        };
        // `b3` reads `i`, and is part of the loop only when it goes back.
        let i2 = bin(&mut code, b3, ir::BinOp::Add, i, i);
        let acc2 = bin(&mut code, b3, ir::BinOp::Add, acc, i);
        code.get_mut(b3).term = match way {
            Way::Inside => ir::Term::Jump(ir::Target::new(header, vec![i2, acc2])),
            Way::Back | Way::Out => ir::Term::Return(acc2),
        };
        code.get_mut(exit).term = ir::Term::Return(acc);
        let mut spare = code.per_value(Var {
            owner: 0,
            gain: 0,
            stuck: 0,
            reg_ok: true,
            slot_inside: false,
            outside: false,
        });
        let mut out = code.per_value(None);
        let mut wt = code.per_value(true);
        let mut cross = code.per_value(0);
        let mut region = code.per_block(0);
        let mut opnd = Operands::default();
        opnd.fill(&code);
        let uses = count_uses(&code, &opnd, &mut code.per_value(0));
        let tables = Reads {
            code: &code,
            opnd: &opnd,
            uses: &uses,
            math: None,
        };
        let calls: Vec<u8> = code
            .iter()
            .flat_map(|(_, b)| b.insts.iter().map(|i| u8::from(is_barrier(i))))
            .collect();
        promote(
            &mut Loops::default(),
            &mut spare,
            tables,
            &calls,
            &mut out,
            &mut wt,
            &mut cross,
            &mut region,
            &mut Vec::new(),
        );
        (*out.get(i), *out.get(next))
    }

    /// The back edge's value takes its parameter's register only where every
    /// way on is back to the header or out of the loop: a block of the loop
    /// past it would read the parameter there. A block out of it reads the
    /// parameter's slot, which every way back writes, because the block left
    /// from may have overwritten the register.
    #[test]
    fn a_next_value_shares_its_register_only_when_the_loop_reads_no_more() {
        for way in [Way::Back, Way::Out] {
            let (i, next) = next_value_registers(way);
            assert!(i.is_some());
            assert_eq!(next, i);
        }
        let (i, next) = next_value_registers(Way::Inside);
        assert!(i.is_some());
        assert_eq!(next, None);
    }
}
