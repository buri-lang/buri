//! One call into `libburi_rt.a`, from a frame-threaded body.
//!
//! `runtime.rs` is the table; this is the emission rule it drives, and it is
//! the same three steps every backend here takes:
//!
//! ```text
//!   1. the Buri arguments, flattened into scalar leaves
//!   2. the element pair — stride, then retain glue
//!   3. the out-pointer
//! ```
//!
//! The difference is where an argument *is*. A register-machine backend builds
//! a value list and lets its allocator place it; this one has no register
//! allocator at the call boundary, so where an argument is has to be spelled in the
//! stencil. There are two families for that and [`Jit::c_call_to`] picks
//! between them per call site:
//!
//! * **`crts`, the slots family** — one frame-offset hole per argument, which
//!   `extract::fold_addressing` puts in the `imm12` of the load that uses it.
//!   An argument that is already a whole frame word costs one instruction and
//!   no store at all. This is the one taken whenever every offset the call
//!   names fits that field;
//! * **`crt`, the array family** — the arguments copied into a **contiguous
//!   scratch area** with the ordinary `mov` and `imm` stencils, and one stencil
//!   reading them off consecutively into `x0`–`x7` and `d0`–`d1`. A folded
//!   `imm12` reaches 32 KiB into a frame and this is what a wider frame still
//!   uses.
//!
//! Both are `(integers, doubles, result)` and nothing else — the cross product
//! `sources.rs`'s header rejects is over operand *kinds*, and every argument of
//! either family is a slot. An operand that is not already a frame word — a
//! literal, a narrow field, an address, a glue symbol — is materialised into
//! the scratch area first in **both**, and read from there.
//!
//! Writing such an argument out to memory before a call is not a cost this
//! convention pays extra: a Buri call already writes its arguments into the
//! callee's frame, and this is the same store to a different address.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every operation here is a byte offset within one frame this \
              emitter laid out, or an index into an argument list bounded by \
              `MAX_INT_ARGS` before it is used. The frame's size is a `u32` \
              computed by `jit::frame_sigs` from the same program, so no offset \
              can exceed it and no sum of two of them can wrap"
)]

// How many integer and float registers a call may use: the widest `crt` shape
// the stencil library holds, read from `abi.rs` — the one file the library
// builder and this emitter both compile — rather than written down twice.
use super::abi::{Jump, Lit, Word, MAX_FLOAT_ARGS as MAX_FLOAT, MAX_INT_ARGS as MAX_INT};
use super::jit::{Bind, Fn2, Jit, KeyArg, Sym, V};
use super::runtime::{self, Arg, CScalar, Entry, Extra, OptRepr, Ret, BURI_OK};
use crate::compiler::backend::counts::Op;
use crate::compiler::middle::ir::{self, Answer};
use crate::compiler::middle::layout::{EnumRepr, Repr, Words};
use crate::compiler::semantics::types::{self as types, FieldId, Ty, TyKind, VariantId};

/// Where the C argument area starts inside the scratch words `jit::frame_sigs`
/// reserves.
///
/// Past the sixteen the emitter uses for its own temporaries.
pub const CARG_WORD: u32 = 16;

/// The scratch word a fallible entry's discriminant lands in.
///
/// Past the argument area, and **not** the destination: the payload of an
/// `Option` has already been written through the out-pointer by the time the
/// call returns, and a niche `Option`'s payload is at offset zero — so storing
/// the discriminant into the destination would overwrite the answer with the
/// question.
const DISC_WORD: u32 = CARG_WORD + MAX_INT as u32 + MAX_FLOAT as u32;

/// One more scratch word, for the sequences that need a second operand alive
/// beside the one they are writing.
pub(crate) const SPARE_WORD: u32 = DISC_WORD + 1;

/// Where a three-way comparison's raw answer waits while the boolean an
/// ordering operator wants is built out of it.
///
/// Three more words follow it: `emit.rs`'s widening sequences take `RAW_WORD +
/// 1`, and [`Jit::walk_field`](super::emit) takes `RAW_WORD + 3` for the address
/// it hands the out-of-line reference walk. [`RESERVED_WORDS`] is where that
/// ends.
pub(crate) const RAW_WORD: u32 = SPARE_WORD + 1;

/// The first scratch word the *emitter* does not claim.
///
/// Everything above — the C argument area, the discriminant word, the spare,
/// and `RAW_WORD`'s own run of four — is written by sequences that can appear
/// **anywhere**, and it is where a frame's scratch ends
/// (`jit::SCRATCH_WORDS`).
pub(crate) const RESERVED_WORDS: u32 = RAW_WORD + 4;

fn round8(n: u32) -> u32 {
    (n + 7) & !7
}

/// What goes into one C argument register.
#[derive(Clone, Copy)]
pub(crate) enum Src {
    /// The word at a frame offset, already whole.
    Word(u32),
    /// A literal.
    Imm(u64),
    /// The address of a frame offset.
    Addr(u32),
    /// The address of a function this unit generated (`glue.rs`).
    Sym(Sym),
}

/// `Str` is `{ base, ptr, len }`, and bit 63 of `len` is
/// the ASCII flag rather than part of the count.
pub(super) const STR_PTR: u32 = 8;
pub(super) const STR_LEN: u32 = 16;

/// Every runtime row fits a `crt` stencil, checked as this crate builds. A
/// `Ret::Res` row counts both out-pointers, whether or not it needs them.
const _: () = {
    let mut rows = runtime::ENTRIES;
    while let [row, rest @ ..] = rows {
        let (mut ints, mut floats) = (0, 0);
        let (mut drops, mut walks) = (false, false);
        let mut args = row.args;
        while let [arg, rest @ ..] = args {
            match *arg {
                Arg::Float => floats += 1,
                Arg::Dropped => drops = true,
                Arg::Walk => {
                    walks = true;
                    ints += Arg::Walk.leaves();
                }
                arg => ints += arg.leaves(),
            }
            args = rest;
        }
        // A walk that keeps the context it drops: four more (`Arg::Walk`).
        if drops && walks {
            ints += 4;
        }
        ints += match row.ret {
            Ret::Sum | Ret::Out => 1,
            Ret::Res | Ret::ResMsg => 2,
            Ret::Void | Ret::Scalar(_) | Ret::NoReturn | Ret::Bool | Ret::Order => 0,
        };
        assert!(
            ints <= MAX_INT && floats <= MAX_FLOAT,
            "past what a `crt` stencil holds"
        );
        rows = rest;
    }
};

impl Jit<'_> {
    /// Emits a call to `entry`, with `tail` after the words its arguments
    /// make: a step's four ([`Self::step_words`]), a closure's
    /// ([`Self::handover_words`]), or nothing.
    pub(crate) fn rt_call(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        (entry, answer): (&Entry, ir::Answer),
        dest: (u32, ir::Type),
        args: &[(u32, ir::Type)],
        tail: Vec<Src>,
    ) {
        let (dslot, dty) = dest;
        if answer == Answer::Out
            && (self.splice(prog, entry, dest, args) || self.push(prog, entry, dest, args))
        {
            return;
        }
        let mut ints: Vec<Src> = Vec::new();
        let mut floats: Vec<Src> = Vec::new();
        let extra = entry.extra();
        let by_ref = entry.by_ref();

        // Each Buri argument flattens as its row says, not as its type does.
        //
        // A **context argument is dropped** ([`Arg::Dropped`]), whatever it
        // weighs and whatever type it turned out to be. The runtime allocates
        // through `buri_rt_alloc` and has no use for one, so the C signature
        // has no parameter for it. Asking "is this a `Ty::Ctx`?" was the rule
        // here once, and it is the right answer only while every
        // `C: Allocator` is instantiated at a `context { … }`. `C` is an
        // ordinary type parameter with an ordinary bound (SPEC 10.1), so a
        // value that *implements* `Allocator` satisfies it without being a
        // context — SPEC 10.8's attenuating `ReadOnly<C>`, and
        // `platform/effect/testing`'s `alloc()`, which is a
        // `struct TestAllocator(I64)` carrying a handle. One of those slipped
        // past the type test, spread to a leaf, and shifted every argument
        // after it one register down: `push` reached `buri_rt_list_push` with
        // the handle where the pointer belongs and died in `memmove` before
        // the first test block.
        // A closure's words are `tail`, and the extras come below.
        let shapes = entry.args.iter().copied().filter(|a| a.consumes());
        for (shape, (slot, _)) in shapes.zip(args.iter().copied()) {
            match shape {
                Arg::Scalar => ints.push(Src::Word(slot)),
                Arg::Float => floats.push(Src::Word(slot)),
                Arg::Spilled => ints.push(Src::Addr(slot)),
                Arg::List | Arg::Elems => ints.extend([Src::Word(slot), Src::Word(slot + 8)]),
                Arg::Str => ints.extend([0, STR_PTR, STR_LEN].map(|at| Src::Word(slot + at))),
                Arg::Dropped
                | Arg::Step
                | Arg::Compute
                | Arg::Walk
                | Arg::Press
                | Arg::Stride
                | Arg::Retain
                | Arg::Release
                | Arg::Equal => {}
            }
        }

        if matches!(extra, Extra::Element | Extra::Owned) {
            // The pair, from the `[T]` this walks — or, where the row carries
            // one whole value, from that value's own type
            // ([`Self::bare_carrier`]). **Which of the two it is is the row's
            // to say** ([`Entry::whole_value`]): a `Signal<[Account]>` hands `signal` an
            // array-typed argument exactly as `list.push` hands its receiver
            // one, so a search for the first list in sight would give the cell
            // an `Account`'s width and an `Account`'s glue.
            let found = if entry.whole_value {
                None
            } else {
                self.element_ty(prog, dty, args)
            };
            let (stride, carried) = match found {
                Some(elem) => {
                    let stride = u64::from(self.layouts_of(elem).stride.max(1));
                    (stride, Some(elem))
                }
                None => {
                    let bare = by_ref
                        .and_then(|i| args.get(i).map(|(_, t)| *t))
                        .unwrap_or(dty);
                    self.bare_carrier(prog, bare)
                }
            };
            ints.push(Src::Imm(stride));
            // The retain glue of `lib.rs` §2 rule 4: the per-element function
            // that increfs whatever counted pointers one element holds, and a
            // **null** pointer for an element type that holds none — which is
            // the common case and what the runtime tests for.
            let glue = carried.and_then(|ty| self.element_glue(ty));
            match glue {
                Some(name) => ints.push(Src::Sym(name)),
                None => ints.push(Src::Imm(0)),
            }
            // And, where the runtime *keeps* what it was given, the release
            // after it ([`Extra::Owned`]): the same walk with a decref where
            // the retain has an incref, which is the one `emit.rs` already
            // emits for a value going out of scope.
            if extra == Extra::Owned {
                match carried.and_then(|ty| self.value_release(ty)) {
                    Some(name) => ints.push(Src::Sym(name)),
                    None => ints.push(Src::Imm(0)),
                }
                // And the equality after it: the question a write asks before
                // it stores anything. `==` is structural, so the runtime — for
                // which a cell is bytes and a `Str` in one is a pointer —
                // cannot answer "is this the value already there" itself.
                match carried.and_then(|ty| self.value_equal(prog, ty)) {
                    Some(name) => ints.push(Src::Sym(name)),
                    None => ints.push(Src::Imm(0)),
                }
            }
        }

        ints.extend(tail);

        // The call reads the frame words it is handed when it runs, and the
        // destination is zeroed before that. A value that dies at this call can
        // share its slot with the destination, so each argument word that
        // overlaps it is read into its own argument word first. Otherwise
        // `xs.replaceAt(…)` handed straight to a tail call read a zeroed list.
        if matches!(answer, Answer::Out | Answer::Res(_) | Answer::ResMsg(_)) {
            let end = dslot + round8(self.width_of(prog, dty));
            let base = st.scratch + CARG_WORD * 8;
            for (srcs, at) in [(&mut ints, base), (&mut floats, base + MAX_INT as u32 * 8)] {
                for (i, src) in srcs.iter_mut().enumerate() {
                    let from = match *src {
                        Src::Word(from) => from,
                        _ => continue,
                    };
                    if from < end && dslot < from + 8 {
                        let to = at + i as u32 * 8;
                        self.marshal(to, src);
                        *src = Src::Word(to);
                    }
                }
            }
        }
        let opt = match answer {
            Answer::Sum(e) => {
                let l = self.enum_layout(prog, e);
                let o = OptRepr::of(&l);
                ints.push(Src::Addr(dslot + o.payload));
                Some(o)
            }
            Answer::Out => {
                // A `Str` or a list fills its slot: every row that answers one
                // writes each of its words on every path that returns, the
                // way LLVM's `call_out` already relies on. Any other type may
                // be a generic row's, which can return without writing.
                if !self.fills_slot(prog, dty) {
                    let width = self.width_of(prog, dty);
                    self.clear_slot(dslot, width);
                }
                ints.push(Src::Addr(dslot));
                None
            }
            Answer::Void
            | Answer::NoReturn
            | Answer::Scalar(_)
            | Answer::Bool
            | Answer::Order(_)
            | Answer::Res(_)
            | Answer::ResMsg(_)
            | Answer::Inline(_)
            | Answer::InlineRes(_) => None,
        };

        // `lib.rs` §2.1's `Result<T, E>`: `.Ok`'s payload through an
        // out-pointer where it has bytes, and then **`E`'s own shape** decides
        // the failure side. There are three shapes and the type picks which:
        // an enum error whose variants carry nothing is named by the
        // discriminant's index alone; an enum error with one trailing
        // message-carrying variant — `IoError`'s `Other(Str)` — has somewhere
        // to put a sentence, at the offset
        // `runtime_native::error_message_offset` reads off the layout; and
        // anything that is not an enum — `bytes.fromUtf8`'s `Utf8Error(Int)` —
        // is a value with one place to go, so it goes through a second
        // out-pointer whole and the discriminant carries nothing but "it
        // failed". Which of the three is not a column in the table and must not
        // be: it is a fact the type already makes, and a column could disagree
        // with it.
        //
        // Whether an entry *uses* the third one's message is the one thing here
        // that is a column ([`Ret::ResMsg`]), and it is about the entry rather
        // than about `E`: `HostFileSystem` can meet an `EISDIR` and `TestFileSystem` is a map
        // in memory, and the five stream writers stay out of it because the
        // pointer is an address into this destination and a function that
        // prints would stop keeping its `Result` in registers.
        let res = match answer {
            Answer::Res(r) | Answer::ResMsg(r) => {
                let types::ResultShape { t, e } = prog.types.result_shape(r);
                let variants = self.enum_layout(prog, r.enum_ty());
                let variants = &variants.variants;
                let err_l = self.layouts_of(e);
                // From `T` rather than from the enum: a variant records
                // *where* a field is and never how big it is, and
                // `Result<(), E>` has a field of no size.
                let ok_bytes = self.layouts_of(t).size;
                // A payload with bytes is a field of the `Ok` variant.
                if ok_bytes > 0 {
                    ints.push(Src::Addr(
                        dslot + variants.get(VariantId::OK).get(FieldId::FIRST).bytes(),
                    ));
                }
                // `E`'s own shape, as one question: an enum error is named by
                // its tag's width, and anything else has none and goes through
                // a second out-pointer instead.
                let tag_w = match &err_l.repr {
                    Repr::Enum {
                        repr: EnumRepr::Bare { tag },
                        ..
                    }
                    | Repr::Enum {
                        repr: EnumRepr::Tagged { tag, .. },
                        ..
                    } => Some(tag.size()),
                    _ => None,
                };
                let err_at = variants.get(VariantId::ERR).get(FieldId::FIRST).bytes();
                if tag_w.is_none() {
                    ints.push(Src::Addr(dslot + err_at));
                }
                // The message shape: the entry writes `E`'s one `Str` where the
                // variant that carries it keeps it, so the failure path zeroes
                // only the bytes in front of it rather than the whole area.
                let message_at =
                    crate::compiler::backend::runtime_native::error_message_offset(&err_l)
                        // A message offset is a tagged enum's, which has a tag.
                        .filter(|_| matches!(answer, Answer::ResMsg(_)));
                if let Some(at) = message_at {
                    ints.push(Src::Addr(dslot + err_at + at));
                    // The half of the shape the **caller** owes, and it is paid
                    // *before* the call rather than after it: the message area
                    // is zeroed here, so an entry that answered a classified
                    // variant and wrote nothing leaves an empty `Str` behind
                    // rather than whatever the frame held. Writing it here is
                    // what lets the same C signature serve `HostFileSystem`, which has
                    // a message for `.Other`, and `TestFileSystem`, which never
                    // produces one — and on the `.Ok` path the entry's own
                    // out-pointer write lands on top of these zeros, because
                    // the two payloads share the destination's payload area and
                    // the call happens after this.
                    // The message is the last 24 bytes (`error_message_offset`),
                    // three whole words.
                    let mut off = at;
                    while off + 8 <= err_l.size {
                        self.imm_to(dslot + err_at + off, 0);
                        off += 8;
                    }
                }
                let zero_bytes = message_at.unwrap_or(err_l.size);
                Some((r.enum_ty(), err_at, tag_w, zero_bytes))
            }
            _ => None,
        };

        // The result's register shape, which is the destination's own except
        // where the discriminant of a fallible entry is what comes back.
        // A row's answer is never `Inline`, which is a key with no row.
        let kind = match answer {
            Answer::Void
            | Answer::NoReturn
            | Answer::Out
            | Answer::Inline(_)
            | Answer::InlineRes(_) => "v",
            // An `i32` from C, and a frame slot holds an integer
            // zero-extended — so a tag that fits its own field is the whole
            // word, and one that is written into an aggregate needs the narrow
            // store below.
            Answer::Sum(_) | Answer::Order(_) | Answer::Res(_) | Answer::ResMsg(_) => "w",
            // The C return type's own width (`abi::RETURN_SHAPES`): a `u8`
            // read as `uint64_t` has unspecified upper bits.
            Answer::Bool | Answer::Scalar(CScalar::U8) => "b",
            Answer::Scalar(CScalar::U32) => "u",
            Answer::Scalar(CScalar::U64) => "i",
            Answer::Scalar(CScalar::F64) => "d",
        };

        // An `Order` lands at its tag's own width. `Order` carries nothing in
        // any variant (`every_declared_answer_has_its_shape`), so its layout
        // is the bare tag and the layout's size is the tag's.
        let narrow = match answer {
            Answer::Order(e) => Some(self.enum_layout(prog, e).size),
            _ => None,
        };
        let into = if opt.is_some() || narrow.is_some() || res.is_some() {
            st.scratch + DISC_WORD * 8
        } else {
            dslot
        };
        // Every row fits a `crt` stencil, which this crate checks as it builds.
        if matches!(entry.key, "str.equal" | "str.compare") {
            let at = |i: usize| args.get(i).map_or(0, |a| a.0);
            self.str_order(entry.key == "str.equal", at(0), at(1), into);
        } else {
            let callee = V::Sym(self.runtime_sym(entry));
            self.c_call_to(callee, st, &ints, &floats, into, kind);
        }
        if let Some(o) = opt {
            self.store_option_tag(st, dslot, &o);
        }
        if let Some(w) = narrow {
            self.store_w(dslot, into, w);
        }
        if let Some((result, err_at, tag_w, zero_bytes)) = res {
            self.store_result_tag(prog, st, dslot, result, err_at, tag_w, zero_bytes);
        }
    }

    /// `.Ok`'s discriminant or `.Err`'s, once a `Ret::Res` entry has answered.
    ///
    /// Both payloads are already where they belong — the runtime wrote them
    /// through the out-pointers — so what is left is the label, and on the
    /// failure side of an *enum* error the variant index the discriminant is.
    ///
    /// The backend cannot enforce `lib.rs` §2.1's "the variant it names carries
    /// no fields": `n` is a register. So the error's payload area is **zeroed**,
    /// which makes an entry that broke the promise produce an empty payload —
    /// wrong, and safely wrong — rather than a reference count on whatever the
    /// frame held. `llvm/emit.rs::call_result` zeroes the same bytes for the
    /// same reason.
    ///
    /// `zero_bytes` is how far that zeroing reaches, and it is the whole of
    /// §2.1's message shape on this side: for an `E` whose last variant carries
    /// a `Str` the entry has *already written* that `Str` at the offset
    /// `runtime_native::error_message_offset` named, so the zeroing stops in
    /// front of it and what the runtime wrote is what the program reads. For
    /// every other `E` it is the error's whole size, which is what this did
    /// before the shape existed.
    #[allow(
        clippy::too_many_arguments,
        reason = "the program and the result's type say where its tag goes, and \
                  the rest is what `rt_call` worked out about the error side"
    )]
    fn store_result_tag(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        dslot: u32,
        result: ir::EnumTy,
        err_at: u32,
        tag_w: Option<u32>,
        zero_bytes: u32,
    ) {
        let disc = st.scratch + DISC_WORD * 8;
        let bad = st.label();
        let done = st.label();
        // `BURI_OK` is `-1` as an `i32`, and the `w` result shape put it in the
        // slot zero-extended, so the comparison is against its unsigned form.
        let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(disc)),
                Word::K.lit(u64::from(BURI_OK as u32)),
                Jump::T.to(V::Fall),
                Jump::F.to(V::Blk(bad)),
            ],
        );
        self.put_tag(prog, st, dslot, result, VariantId::OK);
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(bad, here);
        if let Some(w) = tag_w {
            let mut off = 0u32;
            while off + 8 <= zero_bytes {
                self.imm_to(dslot + err_at + off, 0);
                off += 8;
            }
            while off < zero_bytes {
                self.imm_w(dslot + err_at + off, 1, 0);
                off += 1;
            }
            // The index is the discriminant itself, at the error enum's own tag
            // width — one store at offset zero, because `middle/layout.rs`
            // gives a niche only to `Option<T>`.
            self.store_w(dslot + err_at, disc, w);
        }
        self.put_tag(prog, st, dslot, result, VariantId::ERR);
        let here = self.label_here();
        st.place(done, here);
    }

    /// One C call: the arguments into the scratch area, then the `crt` stencil
    /// whose shape they make.
    ///
    /// Separate from [`Jit::rt_call`] because the runtime is reached two ways.
    /// Most entries come from `runtime.rs`'s table and have a Buri signature to
    /// flatten; the handful `middle::derives` and `core/testing/assert` leave
    /// behind — a renderer chosen by primitive, a failure report taking three
    /// borrowed `Str`s — have no table row and a shape the emitter knows
    /// outright. Both are the same three instructions once the arguments are
    /// placed, and this is that.
    pub(crate) fn c_call<const I: usize, const F: usize>(
        &mut self,
        symbol: &'static str,
        st: &Fn2,
        ints: &[Src; I],
        floats: &[Src; F],
        dslot: u32,
        kind: &'static str,
    ) {
        const {
            assert!(
                I <= MAX_INT && F <= MAX_FLOAT,
                "past what a `crt` stencil holds"
            )
        };
        self.c_call_to(V::Ext(symbol), st, ints, floats, dslot, kind);
    }

    /// [`Jit::c_call`] to a function **this unit generated** (`glue.rs`), whose
    /// name is chosen at emission time and so cannot be a `&'static str`.
    pub(crate) fn c_call_sym<const I: usize>(&mut self, symbol: Sym, st: &Fn2, ints: &[Src; I]) {
        const { assert!(I <= MAX_INT, "past what a `crt` stencil holds") };
        let callee = V::Sym(symbol);
        self.c_call_to(callee, st, ints, &[], 0, "v");
    }

    /// The call itself, for at most `MAX_INT` and `MAX_FLOAT` arguments.
    fn c_call_to(
        &mut self,
        callee_v: V,
        st: &Fn2,
        ints: &[Src],
        floats: &[Src],
        dslot: u32,
        kind: &'static str,
    ) {
        let base = st.scratch + CARG_WORD * 8;
        let fbase = base + MAX_INT as u32 * 8;
        let callee = super::abi::rt_callee(ints.len(), floats.len(), kind);

        // Where each argument will be **read from**. An operand that is already
        // a whole frame word is read where it lies; everything else — a literal,
        // a narrow field, an address, a glue symbol — is materialised into the
        // scratch area first, exactly as it always was, and read from there.
        //
        // An address as the last of the integers, an out-pointer, is computed
        // by the `crts/<n>/0/<ret>/a` stencil from its own frame offset
        // instead, so it is not written to the frame first either.
        let addr_last = floats.is_empty() && matches!(ints.last(), Some(Src::Addr(_)));
        let place = |i: usize, at: u32, src: &Src| match src {
            Src::Word(from) => *from,
            _ => at + i as u32 * 8,
        };
        // On the stack: one runtime call is at most `MAX_INT` and `MAX_FLOAT`
        // arguments, checked above.
        let mut iat = [0u32; MAX_INT];
        for ((i, s), at) in ints.iter().enumerate().zip(iat.iter_mut()) {
            *at = place(i, base, s);
        }
        if let (true, Some(Src::Addr(from)), Some(at)) = (
            addr_last,
            ints.last(),
            iat.get_mut(ints.len().wrapping_sub(1)),
        ) {
            *at = *from;
        }
        let iat = iat.get(..ints.len()).unwrap_or_default();
        let mut fat = [0u32; MAX_FLOAT];
        for ((i, s), at) in floats.iter().enumerate().zip(fat.iter_mut()) {
            *at = place(i, fbase, s);
        }
        let fat = fat.get(..floats.len()).unwrap_or_default();

        // The slots family is the fast one and the array family is the fallback,
        // and the question that decides is whether every offset fits the field
        // the fold puts it in. `Jit::emit` takes a folded twin only when *all*
        // of its `imm12` holes fit, so a single offset past 32 KiB would leave
        // the whole call materialising an offset per argument — worse than the
        // form it replaced. Asking here instead makes that case the array one.
        // Only the reach is asked: every offset here is a frame word's, which
        // is a multiple of eight, and `Jit::emit` checks the scale itself.
        let fits = |o: &u32| u64::from(*o) / 8 < 4096;
        let dfits = kind == "v" || fits(&dslot);
        if dfits && iat.iter().chain(fat).all(fits) {
            let marshalled = ints.len().saturating_sub(usize::from(addr_last));
            for (src, at) in ints
                .iter()
                .zip(iat)
                .take(marshalled)
                .chain(floats.iter().zip(fat))
            {
                if !matches!(src, Src::Word(_)) {
                    self.marshal(*at, src);
                }
            }
            // One hole per argument, then three, on the stack. An unused
            // entry names no hole, so `emit` never reads it.
            let names = (0..ints.len())
                .map(super::abi::rt_slot)
                .chain((0..floats.len()).map(super::abi::rt_float_slot));
            let mut binds: [Bind; MAX_INT + MAX_FLOAT + 3] =
                std::array::from_fn(|_| Jump::Cont0.to(V::Fall));
            let args = ints.len() + floats.len();
            for ((b, n), at) in binds.iter_mut().zip(names).zip(iat.iter().chain(fat)) {
                *b = n.of(u64::from(*at));
            }
            let tail = [
                Lit::D.of(u64::from(dslot)),
                callee.to(callee_v),
                Jump::Cont0.to(V::Fall),
            ];
            for (b, t) in binds.iter_mut().skip(args).zip(tail) {
                *b = t;
            }
            let binds = binds.get(..args + 3).unwrap_or_default();
            let shape = key!["crts/", ints.len(), "/", floats.len(), "/", kind];
            if addr_last {
                self.emit(&key![shape.as_str(), "/a"], binds);
            } else {
                self.emit(&shape, binds);
            }
            return;
        }

        for (i, src) in ints.iter().enumerate() {
            self.marshal(base + i as u32 * 8, src);
        }
        for (i, src) in floats.iter().enumerate() {
            self.marshal(fbase + i as u32 * 8, src);
        }
        self.emit(
            &key!["crt/", ints.len(), "/", floats.len(), "/", kind],
            &[
                Lit::A.of(u64::from(base)),
                Lit::B.of(u64::from(fbase)),
                Lit::D.of(u64::from(dslot)),
                callee.to(callee_v),
                Jump::Cont0.to(V::Fall),
            ],
        );
    }

    /// A borrowed `Str`'s bytes, as the `(ptr, len)` pair `lib.rs` §2 rule 1
    /// passes one as.
    ///
    /// The tag bits the length carries are masked off, because what a runtime
    /// entry is handed is a byte count — the same masking every backend does
    /// before a runtime call. The mask costs a scratch word, which is why the
    /// caller says which one.
    pub(crate) fn str_arg(&mut self, slot: u32, scratch: u32) -> (Src, Src) {
        self.emit(
            "bin/and/u64/fi/f",
            &[
                Lit::D.of(u64::from(scratch)),
                Lit::A.of(u64::from(slot + STR_LEN)),
                Word::K.lit(crate::compiler::middle::layout::STR_LEN_MASK),
                Jump::Cont.to(V::Fall),
            ],
        );
        (Src::Word(slot + STR_PTR), Src::Word(scratch))
    }

    /// The per-element retain glue for an element type, or `None` where the
    /// element owns no counted block — which is what `cli/runtime/list.rs`
    /// reads a null pointer as.
    pub(crate) fn element_glue(&mut self, elem: Ty) -> Option<Sym> {
        self.rc_counted(&elem).then(|| {
            self.helper(super::glue::Helper::Walk {
                ty: elem,
                op: Op::Retain,
            })
        })
    }

    /// [`Self::element_glue`]'s mirror: the release, for a value the runtime
    /// stores and later writes over ([`Extra::Owned`]).
    ///
    /// The same walk `emit.rs` emits for a value going out of scope. It is
    /// reached from here because the runtime is the side that knows *when* a
    /// store ends and this is the side that knows *what* is in it.
    pub(crate) fn value_release(&mut self, ty: Ty) -> Option<Sym> {
        self.rc_counted(&ty).then(|| {
            self.helper(super::glue::Helper::Walk {
                ty,
                op: Op::Release,
            })
        })
    }

    /// The per-value **equality** glue for a type the reactive graph keeps a
    /// value of, or `None` where `middle::derives` generated no comparison —
    /// and then the graph falls back to the bytes, which is the whole of the
    /// value for a scalar.
    ///
    /// The two beside it are walks this backend generates; this one wraps a
    /// function the *middle end* generated, because "are these the same value"
    /// is `==` and `==` is a language question rather than a layout one.
    fn value_equal(&mut self, prog: &ir::Program, ty: Ty) -> Option<Sym> {
        let func = prog.cell_equal.get(&ty).copied()?;
        Some(self.helper(super::glue::Helper::Equal { ty, func }))
    }

    /// One argument into its place in the scratch area.
    pub(crate) fn marshal(&mut self, at: u32, src: &Src) {
        match *src {
            Src::Word(from) => self.mv(at, from, 8),
            Src::Imm(v) => self.imm_to(at, v),
            Src::Sym(name) => self.emit(
                "imm/64",
                &[
                    Lit::D.of(u64::from(at)),
                    Word::M.sym(name),
                    Jump::Cont.to(V::Fall),
                ],
            ),
            Src::Addr(from) => self.emit(
                "lea",
                &[
                    Lit::D.of(u64::from(at)),
                    Lit::A.of(u64::from(from)),
                    Jump::Cont.to(V::Fall),
                ],
            ),
        }
    }

    /// The discriminant of an entry that answered an `Option`.
    ///
    /// The payload is already where it belongs — it was written through the
    /// out-pointer — so all that is left is to label the slot, and to do it
    /// without the emitter learning whether the layout chose a tag or a niche.
    /// A niche needs nothing on the success side, because the pointer the
    /// runtime wrote *is* the discriminant.
    fn store_option_tag(&mut self, st: &mut Fn2, dslot: u32, o: &OptRepr) {
        let disc = st.scratch + DISC_WORD * 8;
        let some = st.label();
        let done = st.label();
        // `BURI_OK` is `-1` as an `i32`, and the `w` result shape put it in the
        // slot zero-extended, so the comparison is against its unsigned form.
        let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(disc)),
                Word::K.lit(u64::from(BURI_OK as u32)),
                Jump::T.to(V::Blk(some)),
                Jump::F.to(V::Fall),
            ],
        );
        // The failure arm. A niche `Option` says `.None` with a null pointer,
        // which is the same store at a different width and is why the emitter
        // never learns which of the two the layout chose.
        let (at, w, v) = if o.niche {
            (dslot + o.tag.0, 8, 0)
        } else {
            (dslot + o.tag.0, o.tag.1, o.none)
        };
        self.imm_w(at, w, v);
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(some, here);
        if !o.niche {
            self.imm_w(dslot + o.tag.0, o.tag.1, o.some);
        }
        let here = self.label_here();
        st.place(done, here);
    }

    /// A step's four words: the generated entry thunk, the state record, and
    /// the two element strides. They follow the row's own words, so the call
    /// has the C signature the LLVM backend writes with the `Arg::Step` in
    /// place; `{ code, env }` is this backend's business and crosses inside
    /// the record rather than flattened.
    ///
    /// The runtime's own loop counter is the fifth thing the boundary carries
    /// and it is **not** one of these: it is an argument of the thunk rather
    /// than of the entry, because it changes per element and these do not.
    ///
    /// The record's shape is `glue.rs`'s [`super::glue::E_FRAME`] — the
    /// closure's two words, the frame the entry thunk is to work in, and the
    /// step's context. It is built **past this function's own frame**, which is
    /// where a Buri callee's frame begins, and the entry thunk's frame is put past the
    /// record in turn. Nothing else is live up there while a call is in
    /// flight, and putting the record in a scratch word instead would have
    /// bounded the contexts it can carry by a constant.
    ///
    /// The runtime never looks inside any of it: it is handed the address and
    /// hands it back to the thunk.
    pub(crate) fn step_words(&mut self, st: &Fn2, p: &ir::Parallel) -> Vec<Src> {
        let [_, _, elem] = p.params;
        let in_stride = self.layouts_of(elem).stride.max(1);
        let out_stride = self.layouts_of(p.ret).stride.max(1);
        let widths = p.params.map(|t| self.layouts_of(t).size);
        // The step's index is its second parameter.
        let index = Some(1);
        let (ctx_at, bytes) = super::glue::state_shape(&widths, index);
        // A context is a *value* here rather than the dropped argument a
        // runtime entry takes, because what reads it is the step and not the
        // runtime. The record lends it: the caller keeps its count for the
        // whole call, and the entry thunk takes one per element. A zero-width
        // context moves nothing.
        let [ctx_width, _, _] = widths;
        for off in ctx_at {
            self.mv(st.frame.size + off.bytes(), st.at(p.ctx), round8(ctx_width));
        }
        let state = st.frame.size;
        self.mv(state, st.at(p.step), 16);
        self.emit(
            "lea",
            &[
                Lit::D.of(u64::from(state + super::glue::E_FRAME)),
                Lit::A.of(u64::from(state + bytes)),
                Jump::Cont.to(V::Fall),
            ],
        );
        let thunk = self.helper(super::glue::Helper::Entry {
            params: p.params.to_vec(),
            ret: p.ret,
            index,
            lent: true,
        });
        vec![
            Src::Sym(thunk),
            Src::Addr(state),
            Src::Imm(u64::from(in_stride)),
            Src::Imm(u64::from(out_stride)),
        ]
    }

    /// Whether a value of type `t` is a `Str` or a list: words a runtime row
    /// writes whole, so the slot it lands in needs no clearing first.
    fn fills_slot(&mut self, prog: &ir::Program, t: ir::Type) -> bool {
        let ir::Type::Agg(agg) = t else { return false };
        let ty = prog.type_info(agg.id()).ty;
        matches!(self.layouts_of(ty).repr, Repr::Str | Repr::List)
    }

    /// Zeroes the whole of the frame slot a `width`-byte result is about to be
    /// written into.
    ///
    /// **A frame slot is eight-byte granular and a value need not be.** A
    /// `Bool` is one byte; `br/f` reads the whole word. So a runtime entry that
    /// writes a byte through an out-pointer leaves the seven above it holding
    /// whatever the last value in that slot was, and the branch that reads it
    /// answers by that rubbish. It stayed invisible for as long as those bytes
    /// happened to be zero: a `Bool` signal read inside a memo answered `true`
    /// after being written `false`, but only in a program where some earlier
    /// computation had run on the same Buri stack and left a non-zero word at
    /// that offset.
    ///
    /// Zeroing here rather than widening what the runtime writes, because the
    /// bytes it writes are the bytes the *cell keeps* — `write` compares them
    /// to decide whether anything changed — and a cell holding a slot's worth
    /// of a neighbour's leftovers would make "the same value is not a change"
    /// depend on what ran before.
    ///
    /// The other direction needs nothing: an argument the runtime *reads* out
    /// of a slot reads exactly the value's own bytes.
    fn clear_slot(&mut self, slot: u32, width: u32) {
        let mut at = 0;
        while at < width {
            self.imm_to(slot + at, 0);
            at += 8;
        }
    }

    /// Zeroes the context slots of the record at `state`, for a row whose
    /// context the runtime supplies rather than the caller.
    ///
    /// The thunk reads every context out of the record and hands it to a Buri
    /// function that owns it, so the bytes must be a value. Zero is one that
    /// holds no count. The context is always the closure's first parameter, so
    /// `ctx_at`'s offsets pair with `widths` from the front.
    fn clear_ctx(&mut self, state: u32, ctx_at: &[Words], widths: &[u32]) {
        for (off, w) in ctx_at.iter().copied().zip(widths.iter().copied()) {
            self.clear_slot(state + off.bytes(), round8(w));
        }
    }

    /// The words a [`ir::Handover`]'s closure crosses as, after its row's
    /// own: a body's seven, a walk's three or seven, or a handler's five.
    pub(crate) fn handover_words(
        &mut self,
        st: &mut Fn2,
        entry: &Entry,
        h: &ir::Handover,
        args: &[(u32, ir::Type)],
    ) -> Vec<Src> {
        match h.kept {
            ir::Kept::Compute(_, params) => self.compute_words(st, h, params),
            ir::Kept::Walk(_, params) => self.walk_words(st, entry, h, args, params),
            ir::Kept::Press(_, params) => self.press_words(st, entry, h, args, params),
        }
    }

    /// [`Arg::Compute`](super::runtime::Arg::Compute)'s seven words: a body
    /// the runtime keeps and calls later.
    ///
    /// It is [`Self::step_extra`] with the lifetime turned around. The record
    /// is built in the same place and holds the same first two words, and the
    /// thunk is the same `Helper::Entry` — a body is `fn(Scope) => T`, which is
    /// a step of one element whose element is the scope, so the generator needs
    /// no second shape. What differs is everything about *when*: the runtime
    /// copies the record, because this frame will be gone; it supplies the
    /// working frame, because this one will be gone too; and it holds the
    /// closure for the life of the program, so the count on the closure's
    /// environment is taken **here**, at the call site, exactly as
    /// `emit::json_prim` takes one on a `Str` an intrinsic put in an enum.
    fn compute_words(&mut self, st: &mut Fn2, h: &ir::Handover, params: [Ty; 1]) -> Vec<Src> {
        let (fslot, ty, ret) = (st.at(h.closure), h.ty, h.ret);
        let mut ints = Vec::new();
        let widths = params.map(|t| self.layouts_of(t).size);
        let (_, bytes) = super::glue::state_shape(&widths, None);
        let state = st.frame.size;
        self.mv(state, fslot, 16);
        // The graph keeps the closure, so the graph owes it a reference.
        // `middle::rc` releases the argument at this call, which is its last
        // use, and without this the environment would be freed under a memo
        // that has not run yet.
        self.walk_rc(st, &ty, state, Op::Retain, 0);
        let stride = u64::from(self.layouts_of(ret).stride);
        let release = self.value_release(ret);
        let thunk = self.helper(super::glue::Helper::Entry {
            params: params.to_vec(),
            ret,
            index: None,
            lent: false,
        });
        ints.push(Src::Sym(thunk));
        ints.push(Src::Addr(state));
        ints.push(Src::Imm(u64::from(bytes)));
        // This backend's record keeps a frame word, and `E_FRAME` is where.
        ints.push(Src::Imm(u64::from(super::glue::E_FRAME)));
        ints.push(Src::Imm(stride));
        match release {
            Some(name) => ints.push(Src::Sym(name)),
            None => ints.push(Src::Imm(0)),
        }
        // And the record's own walk, which is the closure's: what gives back
        // the reference taken above, at exit, when the graph lets the body go.
        match self.value_release(ty) {
            Some(name) => ints.push(Src::Sym(name)),
            None => ints.push(Src::Imm(0)),
        }
        ints
    }

    /// [`Arg::Walk`](super::runtime::Arg::Walk)'s three words: a
    /// `fn(Builder, Node) => ()` the runtime invokes once, to walk a tree into
    /// the document.
    ///
    /// [`Self::compute_words`] with the keeping taken out. The record holds the
    /// closure's two words and the frame past them, exactly as a body's does,
    /// and the thunk is the same [`super::glue::Helper::Entry`] — but the walk
    /// takes **two** parameters, the builder handle and the node, and the
    /// builder is the one the runtime supplies, so `index` names it (`Some(0)`)
    /// and the node is the element the thunk reads out of `arg`. There is no
    /// stride and no release: the walk answers `()` and is invoked in place, so
    /// the runtime keeps nothing and its argument is released here at its last
    /// use, the way a step's is. A row that drops a context, `mount`, adds four
    /// words after the three: where the context is in the record, its width, and
    /// its retain and release glue ([`Arg::Walk`](super::runtime::Arg::Walk)).
    fn walk_words(
        &mut self,
        st: &mut Fn2,
        entry: &Entry,
        h: &ir::Handover,
        args: &[(u32, ir::Type)],
        params: [Ty; 3],
    ) -> Vec<Src> {
        let (fslot, ret) = (st.at(h.closure), h.ret);
        let mut ints = Vec::new();
        let widths = params.map(|t| self.layouts_of(t).size);
        let (ctx_at, _bytes) = super::glue::state_shape(&widths, Some(1));
        let state = st.frame.size;
        self.mv(state, fslot, 16);
        // The runtime writes the document's context into the record before it
        // drives the walk. Until then the slot is zeroed, a context holding no
        // count, so it is never whatever an earlier call left on the stack
        // (buri-lang/buri#241).
        self.clear_ctx(state, &ctx_at, &widths);
        // A row that drops a context (`mount`) hands it to the document, inside
        // the record: the runtime keeps a copy with a count of its own and
        // supplies it to every walk and handler the document drives later.
        let dropped = (0..args.len()).find(|i| entry.dropped(*i));
        let kept = dropped
            .and_then(|i| args.get(i).copied())
            .zip(ctx_at.first().copied());
        let [cty, _, _] = params;
        let [cwidth, _, _] = widths;
        if let Some(((from, _), off)) = kept {
            self.mv(state + off.bytes(), from, round8(cwidth));
        }
        let thunk = self.helper(super::glue::Helper::Entry {
            params: params.to_vec(),
            ret,
            index: Some(1),
            lent: false,
        });
        ints.push(Src::Sym(thunk));
        ints.push(Src::Addr(state));
        // This backend's record keeps a frame word, and `E_FRAME` is where the
        // runtime writes the one it acquires before it drives the walk.
        ints.push(Src::Imm(u64::from(super::glue::E_FRAME)));
        // And where it is, how wide, and the glue that takes and gives back its
        // count.
        if let Some((_, off)) = kept {
            ints.push(Src::Imm(u64::from(off.bytes())));
            ints.push(Src::Imm(u64::from(cwidth)));
            for glue in [self.element_glue(cty), self.value_release(cty)] {
                match glue {
                    Some(name) => ints.push(Src::Sym(name)),
                    None => ints.push(Src::Imm(0)),
                }
            }
        }
        ints
    }

    /// [`Arg::Press`](super::runtime::Arg::Press)'s five words: a
    /// `fn(C, Event) => ()` the runtime keeps on an element and fires later.
    ///
    /// [`Self::compute_words`] for a handler rather than a body: the record and
    /// its retain are the same — the graph keeps the closure, so its environment
    /// is retained here and given back at exit through the record's own walk —
    /// but a handler answers `()`, so there is no stride and no release for a
    /// value, and its two parameters (the dropped context and the event) mean
    /// the thunk carries `index = None` with the event the element.
    fn press_words(
        &mut self,
        st: &mut Fn2,
        entry: &Entry,
        h: &ir::Handover,
        args: &[(u32, ir::Type)],
        params: [Ty; 2],
    ) -> Vec<Src> {
        let (fslot, ty, ret) = (st.at(h.closure), h.ty, h.ret);
        let mut ints = Vec::new();
        let widths = params.map(|t| self.layouts_of(t).size);
        let (ctx_at, bytes) = super::glue::state_shape(&widths, None);
        // The context, where the row drops one (`core/tasks`'s timers): it goes
        // into the record beside the closure, as a step's does, so the handler
        // is handed the caller's context when it fires. A row that drops none
        // (`ui/node`'s handlers) gets its document's context from the runtime
        // when it fires, so the slot is zeroed until then, as a walk's is.
        let dropped = (0..args.len()).find(|i| entry.dropped(*i));
        if dropped.is_none() {
            self.clear_ctx(st.frame.size, &ctx_at, &widths);
        }
        // A context that owns a count: the record keeps one of its own until
        // the runtime lets the handler go, and lends it to the handler each
        // time it fires, as a step's record does.
        let mut kept = None;
        let [cty, _] = params;
        if let (Some(i), Some(off)) = (dropped, ctx_at.first().copied()) {
            let [w, _] = widths;
            if let Some((from, _)) = args.get(i).copied().filter(|_| w > 0) {
                self.mv(st.frame.size + off.bytes(), from, round8(w));
                if self.rc_counted(&cty) {
                    self.walk_rc(st, &cty, st.frame.size + off.bytes(), Op::Retain, 0);
                    kept = Some((cty, off));
                }
            }
        }
        let state = st.frame.size;
        self.mv(state, fslot, 16);
        // The graph keeps the closure, so the graph owes it a reference — taken
        // here, at the handler's last use, exactly as `compute_words` takes one.
        self.walk_rc(st, &ty, state, Op::Retain, 0);
        let thunk = self.helper(super::glue::Helper::Entry {
            params: params.to_vec(),
            ret,
            index: None,
            lent: kept.is_some(),
        });
        ints.push(Src::Sym(thunk));
        ints.push(Src::Addr(state));
        ints.push(Src::Imm(u64::from(bytes)));
        // The frame word, as a body's: the runtime supplies one before it fires.
        ints.push(Src::Imm(u64::from(super::glue::E_FRAME)));
        // The record's own walk, which gives back the references taken above
        // when the graph lets the handler go.
        let give_back = match kept {
            Some((ctx, at)) => Some(self.helper(super::glue::Helper::Kept { body: ty, ctx, at })),
            None => self.value_release(ty),
        };
        match give_back {
            Some(name) => ints.push(Src::Sym(name)),
            None => ints.push(Src::Imm(0)),
        }
        ints
    }

    /// The element type of the `[T]` an `Extra::Element` row operates on: the
    /// result's where the result is a list, and the first list argument's
    /// otherwise. Both orders are needed — `list.repeat` mentions `T` only in
    /// its result — and it is the order the LLVM backend reads `Arg::Elems` rows
    /// in.
    /// `insertAt`, `replaceAt` or `removeAt` of a list whose elements hold no
    /// counts and are whole words, or `core/map`'s `putAt` or `swapRemove` of
    /// one, as one `splice/*` stencil: the write in
    /// place when the block is held once, and the runtime entry otherwise.
    /// False, with nothing emitted, for any other row or element.
    fn splice(
        &mut self,
        prog: &ir::Program,
        entry: &Entry,
        (dslot, dty): (u32, ir::Type),
        args: &[(u32, ir::Type)],
    ) -> bool {
        let key = match (entry.runs, self.shares) {
            ("map.insertAt", false) => "splice/ins",
            ("map.insertAt", true) => "splice/ins/shared",
            ("map.replaceAt", false) => "splice/put",
            ("map.replaceAt", true) => "splice/put/shared",
            ("map.removeAt", false) => "splice/del",
            ("map.removeAt", true) => "splice/del/shared",
            ("map.putAt", false) => "splice/putat",
            ("map.putAt", true) => "splice/putat/shared",
            ("map.swapRemove", false) => "splice/swap",
            ("map.swapRemove", true) => "splice/swap/shared",
            _ => return false,
        };
        let elem = self.element_ty(prog, dty, args);
        let stride = elem.map_or(0, |e| u64::from(self.layouts_of(e).stride));
        let fits =
            stride != 0 && stride.is_multiple_of(8) && elem.is_some_and(|e| !self.rc_counted(&e));
        let (mut list, mut at, mut item) = (None, None, None);
        let shapes = entry.args.iter().copied().filter(|a| a.consumes());
        for (shape, (slot, _)) in shapes.zip(args.iter().copied()) {
            match shape {
                Arg::Elems => list = Some(slot),
                Arg::Scalar => at = Some(slot),
                Arg::Spilled => item = Some(slot),
                _ => {}
            }
        }
        let (Some(list), Some(at), true) = (list, at, fits) else {
            return false;
        };
        let mask = if self.shares {
            Word::R.ext(runtime::SHARED_MASK)
        } else {
            Word::R.lit(0)
        };
        // A stride with a stencil of its own (`sources.rs::splices`).
        let fixed = key![key, "/", stride / 8];
        let key = if self.has(&fixed) {
            KeyArg::Spelled(fixed.as_str())
        } else {
            KeyArg::Literal(key)
        };
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(list)),
                Lit::B.of(u64::from(at)),
                Lit::C.of(u64::from(item.unwrap_or(0))),
                Lit::D.of(u64::from(dslot)),
                Lit::N.of(stride),
                mask,
                Jump::Cont0.to(V::Fall),
            ],
        );
        true
    }

    /// `list.push` of an element of one, two or four bytes or of up to eight
    /// whole words, as a stencil that pushes in place when the block is held
    /// once and has room, and calls the entry otherwise
    /// (`sources.rs::pushes`). Answers whether it emitted one.
    fn push(
        &mut self,
        prog: &ir::Program,
        entry: &Entry,
        (dslot, dty): (u32, ir::Type),
        args: &[(u32, ir::Type)],
    ) -> bool {
        if entry.runs != "list.push" {
            return false;
        }
        let (mut list, mut item) = (None, None);
        let shapes = entry.args.iter().copied().filter(|a| a.consumes());
        for (shape, (slot, _)) in shapes.zip(args.iter().copied()) {
            match shape {
                Arg::Elems => list = Some(slot),
                Arg::Spilled => item = Some(slot),
                _ => {}
            }
        }
        // One decision: a list push always has an element type.
        let Some((elem, stride, list, item)) = self
            .element_ty(prog, dty, args)
            .zip(list.zip(item))
            .map(|(elem, (list, item))| (elem, self.layouts_of(elem).stride, list, item))
            .filter(|&(_, stride, _, _)| {
                matches!(stride, 1 | 2 | 4 | 8 | 16 | 24 | 32 | 40 | 48 | 56 | 64)
            })
        else {
            return false;
        };
        let glue = self.element_glue(elem);
        // The release the instruction after this one would make, taken over
        // where its glue has a hole: `R`, which a `/shared` stencil needs for
        // the mask.
        let dies = self.dies_next && !(self.shares && glue.is_some());
        let freed = if dies && glue.is_some() {
            Some(self.helper(super::glue::Helper::Elems {
                ty: elem,
                op: Op::Release,
            }))
        } else {
            None
        };
        let key = key![
            "push",
            if self.shares { "/shared" } else { "" },
            "/",
            stride,
            if glue.is_some() { "/spare" } else { "" },
            if dies { "/dies" } else { "" },
        ];
        let mut binds = vec![
            Lit::A.of(u64::from(list)),
            Lit::C.of(u64::from(item)),
            Lit::D.of(u64::from(dslot)),
            Jump::Cont0.to(V::Fall),
        ];
        if self.shares {
            binds.push(Word::R.ext(runtime::SHARED_MASK));
        }
        if let Some(name) = freed {
            binds.push(Word::R.sym(name));
        }
        if let Some(name) = glue {
            binds.push(Word::M.sym(name));
        }
        self.emit(KeyArg::Spelled(key.as_str()), &binds);
        if dies {
            self.dies_next = false;
        }
        true
    }

    fn element_ty(
        &mut self,
        prog: &ir::Program,
        dest: ir::Type,
        args: &[(u32, ir::Type)],
    ) -> Option<Ty> {
        let of = |t: ir::Type| -> Option<Ty> {
            let ir::Type::Agg(agg) = t else { return None };
            let id = agg.id();
            match prog.type_info(id).ty.kind() {
                TyKind::Array(e) => Some(*e),
                _ => None,
            }
        };
        of(dest).or_else(|| args.iter().find_map(|(_, t)| of(*t)))
    }

    /// The stride and glue of a row that carries **one whole value** rather
    /// than a `[T]`'s element ([`Entry::whole_value`]).
    ///
    /// `platform/effect`'s graph is where this shape arrives: `signal(initial: T)`
    /// names its type in a `by_ref` argument and `read(id): T` names it only in
    /// the result. What the runtime needs is the same pair either way — how
    /// many bytes one value is, and how to take a reference on what it holds —
    /// so this answers the width and the type behind it, and the two glue
    /// functions are read off that type.
    ///
    /// **Reached from the row and not from a failed search.** `T` may be a
    /// list, and a `Signal<[Account]>` then puts an array-typed argument where
    /// [`Self::element_ty`] would find one and answer `Account`: the wrong
    /// width to store and the wrong walk to retain it with.
    ///
    /// A scalar has no `Ty` to ask, because the IR keeps one only for an
    /// aggregate. It needs none: its width is its `ir::Type`, and a scalar
    /// holds no counted pointer, so the glue is null.
    fn bare_carrier(&mut self, prog: &ir::Program, t: ir::Type) -> (u64, Option<Ty>) {
        match t {
            ir::Type::Agg(agg) => {
                let id = agg.id();
                let ty = prog.type_info(id).ty;
                let stride = u64::from(self.layouts_of(ty).stride.max(1));
                (stride, Some(ty))
            }
            ir::Type::Unit => (1, None),
            ir::Type::I1 | ir::Type::I8 => (1, None),
            ir::Type::I16 => (2, None),
            ir::Type::I32 | ir::Type::F32 => (4, None),
            ir::Type::I64 | ir::Type::Ptr | ir::Type::F64 => (8, None),
            ir::Type::I128 => (16, None),
        }
    }
}

/// The width a **signed** integer narrower than a frame word has, and `None`
/// for everything else — an unsigned one, or one that already fills the word.
///
/// A slot holds an integer zero-extended, so this is the set of types whose
/// value has to be widened before it can cross to a C signature that takes a
/// signed sixty-four-bit one.
fn int_bits(prim: crate::compiler::semantics::types::Prim) -> Option<u32> {
    use crate::compiler::semantics::types::Prim;
    Some(match prim {
        Prim::I8 => 8,
        Prim::I16 => 16,
        Prim::I32 => 32,
        _ => return None,
    })
}

pub(crate) fn source_ty(prog: &ir::Program, t: ir::Type) -> Option<Ty> {
    match t {
        ir::Type::Agg(id) => Some(prog.type_info(id.id()).ty),
        _ => None,
    }
}

/// `core/order`'s three variants, in declaration order, which is what
/// `middle::layout` gives a three-variant enum as a bare tag and what
/// `strcmp` answers.
pub(crate) const LESS: u64 = 0;
pub(crate) const EQUAL: u64 = 1;
pub(crate) const GREATER: u64 = 2;

impl Jit<'_> {
    /// `Equal` or `compare` at `Str`, with the answer in `dest`: the `Bool`,
    /// or `Order`'s tag as a whole word.
    ///
    /// One stencil and no call. `streq` and `strcmp` compare the bytes
    /// themselves, a word at a time, as `cli/runtime/text.rs`'s
    /// `buri_rt_str_equal` and `buri_rt_str_compare` do. The call they replace
    /// cost six arguments and the CPS registers saved around it, more than
    /// the comparison of most texts. Every route a program asks by comes
    /// here: an operator ([`Jit::order_test`] tests the answer), a call of
    /// `equal` or `compare`, and a derived leaf ([`Jit::rt_call`]).
    pub(crate) fn str_order(&mut self, equal: bool, a: u32, b: u32, dest: u32) {
        self.emit(
            if equal { "streq" } else { "strcmp" },
            &[
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(b)),
                Lit::D.of(u64::from(dest)),
                Jump::Cont0.to(V::Fall),
            ],
        );
    }

    /// Turns `strcmp`'s three-way answer into the boolean an
    /// ordering operator wants.
    ///
    /// `raw` is the answer and `dest` is where the boolean goes, and they are
    /// **two different slots** on purpose: `<=` is two equality tests of the
    /// same three-way answer, and writing the first test's result over the
    /// answer would leave the second comparing a boolean.
    ///
    /// `want` empty means the answer is already the boolean, which is
    /// `streq`'s; `BinOp::Ne` is that answer inverted.
    pub(crate) fn order_test(
        &mut self,
        st: &Fn2,
        raw: u32,
        dest: u32,
        op: ir::BinOp,
        want: &[u64],
    ) {
        let scratch = st.scratch + SPARE_WORD * 8;
        match (op, want) {
            (ir::BinOp::Eq, []) => self.mv(dest, raw, 8),
            (ir::BinOp::Ne, []) => self.eq_imm(dest, raw, 0),
            _ => {
                // One equality test per accepted variant, or-ed together. Two
                // is the widest case — `<=` is `Less` or `Equal` — so this is
                // never more than three stencils.
                for (i, v) in want.iter().enumerate() {
                    if i == 0 {
                        self.eq_imm(dest, raw, *v);
                        continue;
                    }
                    self.eq_imm(scratch, raw, *v);
                    self.emit(
                        "bin/or/u64/ff/f",
                        &[
                            Lit::D.of(u64::from(dest)),
                            Lit::A.of(u64::from(dest)),
                            Lit::B.of(u64::from(scratch)),
                            Jump::Cont.to(V::Fall),
                        ],
                    );
                }
            }
        }
    }

    fn eq_imm(&mut self, dest: u32, src: u32, v: u64) {
        self.emit(
            "bin/eq/u64/fi/f",
            &[
                Lit::D.of(u64::from(dest)),
                Lit::A.of(u64::from(src)),
                Word::K.lit(v),
                Jump::Cont.to(V::Fall),
            ],
        );
    }
}

impl Jit<'_> {
    /// A template's integer hole rendered into digit slot `slot`, a view the
    /// template's joins copy (`ir::Inst::ShowPrim`'s `slot`).
    /// `llvm/emit.rs::show_int_in` is the twin.
    pub(crate) fn show_int_in(
        &mut self,
        st: &mut Fn2,
        prim: crate::compiler::semantics::types::Prim,
        src: u32,
        dest: u32,
        slot: u8,
    ) {
        let at = self.widened(st, prim, src);
        // The first slot's entry takes no slot, so a template of one number
        // passes what `buri_rt_str_from_int` took.
        if slot == 0 {
            let args = [Src::Word(at), Src::Addr(dest)];
            self.c_call(runtime::SHOW_INT_IN, st, &args, &[], dest, "v");
        } else {
            let args = [Src::Word(at), Src::Imm(u64::from(slot)), Src::Addr(dest)];
            self.c_call(runtime::SHOW_INT_AT, st, &args, &[], dest, "v");
        }
    }

    /// The frame word holding the integer at `src` as the `i64`
    /// `buri_rt_str_from_int` takes: `src` itself, or the scratch word a
    /// narrow signed one is sign-extended into ([`Jit::show_prim`] says why).
    fn widened(
        &mut self,
        st: &Fn2,
        prim: crate::compiler::semantics::types::Prim,
        src: u32,
    ) -> u32 {
        let scr = st.scratch;
        match int_bits(prim) {
            Some(bits) => {
                self.emit(
                    &key!["sext/", bits],
                    &[
                        Lit::D.of(u64::from(scr)),
                        Lit::A.of(u64::from(src)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                scr
            }
            None => src,
        }
    }

    /// `derivePrimShow.<T>` and the template hole `middle::derives` leaves
    /// behind, at a primitive.
    ///
    /// `llvm/emit.rs::show_prim` is the twin and the renderers are the same
    /// symbols, so that two backends cannot render a `Float` differently.
    /// `quoted` is the whole of the difference between the two holes: `$show`
    /// quotes a `Str` and a `Char`, `$str` does not.
    ///
    /// Two arms are open-coded rather than called. A `Str` at `$str` is its own
    /// answer — three words, copied — and a `Bool` is one of two literals, for
    /// which a call would allocate a string the compiler already has.
    pub(crate) fn show_prim(
        &mut self,
        st: &mut Fn2,
        prim: crate::compiler::semantics::types::Prim,
        src: u32,
        dest: u32,
        quoted: bool,
    ) {
        use crate::compiler::semantics::types::Prim;
        let scr = st.scratch;
        match prim {
            Prim::Str if !quoted => self.mv(dest, src, 24),
            Prim::Str => {
                let (p, l) = self.str_arg(src, scr);
                self.c_call(
                    runtime::SHOW_STR,
                    st,
                    &[p, l, Src::Addr(dest)],
                    &[],
                    dest,
                    "v",
                );
            }
            // A `Template` has no `Show`, and a hole can't hold one.
            Prim::Template => {
                crate::diagnostics::ice("stencil: the checker refuses to show a Template")
            }
            Prim::Char => {
                let symbol = if quoted {
                    runtime::SHOW_CHAR
                } else {
                    runtime::CHAR_TO_STR
                };
                self.c_call(
                    symbol,
                    st,
                    &[Src::Word(src), Src::Addr(dest)],
                    &[],
                    dest,
                    "v",
                );
            }
            Prim::F64 => self.c_call(
                runtime::SHOW_F64,
                st,
                &[Src::Addr(dest)],
                &[Src::Word(src)],
                dest,
                "v",
            ),
            Prim::Bool => self.show_bool(st, src, dest),
            // Every integer that fits an `i64`. `buri_rt_str_from_int` takes a
            // signed one, so a `U64` above `i64::MAX` would render negative —
            // which is a wrong answer rather than a missing one, so it is
            // refused here rather than rounded off.
            //
            // A **narrow signed** value has to be widened first. A frame slot
            // holds an integer zero-extended, whatever its type
            // (`sources.rs::write`), and the typed stencils reinterpret the low
            // bytes — so an `I8` of `-3` is `0xfd` in its slot, and handing that
            // to an `i64` parameter renders `253`. `sext` is the widening the
            // C signature asks for, and it is needed at exactly the four signed
            // widths below sixty-four.
            Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 | Prim::U8 | Prim::U16 | Prim::U32 => {
                let at = self.widened(st, prim, src);
                self.c_call(
                    runtime::SHOW_INT,
                    st,
                    &[Src::Word(at), Src::Addr(dest)],
                    &[],
                    dest,
                    "v",
                );
            }
            // Every integer wider than an `i64`, through the runtime's own
            // 128-bit decimal. A `U64` above `i64::MAX` is one of them: it is
            // not an `i64` and `buri_rt_str_from_int` would render it negative,
            // so it goes across as a `u128` whose high half is zero rather than
            // through a signed parameter it does not fit.
            Prim::U64 => self.c_call(
                runtime::SHOW_U128,
                st,
                &[Src::Word(src), Src::Imm(0), Src::Addr(dest)],
                &[],
                dest,
                "v",
            ),
            Prim::I128 | Prim::U128 => {
                let symbol = if prim == Prim::I128 {
                    runtime::SHOW_I128
                } else {
                    runtime::SHOW_U128
                };
                self.c_call(
                    symbol,
                    st,
                    &[Src::Word(src), Src::Word(src + 8), Src::Addr(dest)],
                    &[],
                    dest,
                    "v",
                );
            }
            // A `crt` stencil passes every float as a `double`, and an `F32`
            // slot holds thirty-two bits, so `buri_rt_show_f32` takes the
            // widened value: widen it here.
            Prim::F32 => {
                self.emit(
                    "cvt/f322f",
                    &[
                        Lit::D.of(u64::from(scr)),
                        Lit::A.of(u64::from(src)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                self.c_call(
                    runtime::SHOW_F32,
                    st,
                    &[Src::Addr(dest)],
                    &[Src::Word(scr)],
                    dest,
                    "v",
                );
            }
        }
    }

    /// `true` and `false` as literals, which is what the two backends that
    /// generate a helper for this produce and one allocation less than a call.
    fn show_bool(&mut self, st: &mut Fn2, src: u32, dest: u32) {
        let yes = st.label();
        let done = st.label();
        let key = self.arm_key(self.lib.known.br_f, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(src)),
                Jump::T.to(V::Blk(yes)),
                Jump::F.to(V::Fall),
            ],
        );
        self.str_literal(dest, b"false");
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(yes, here);
        self.str_literal(dest, b"true");
        let here = self.label_here();
        st.place(done, here);
    }

    /// A `Str` literal into a frame slot: `{ base: null, ptr, len }` with the
    /// ASCII flag set, and IMMORTAL by construction because a null `base` owns
    /// nothing.
    pub(crate) fn str_literal(&mut self, dest: u32, bytes: &[u8]) {
        let at = self.region.pool_bytes(bytes);
        let ascii = bytes.iter().all(|b| *b < 0x80);
        self.imm_to(dest, 0);
        self.imm_to_ptr(dest + 8, at);
        self.imm_to(dest + 16, bytes.len() as u64 | (u64::from(ascii) << 63));
    }
}

impl Jit<'_> {
    /// Which argument of `str.concat` [`Jit::str_concat`] never sees, at the
    /// arity this call arrived with.
    ///
    /// `str.concat` has no table row, so the rule [`Arg::Dropped`](super::runtime::Arg::Dropped) states for
    /// every other key is stated here instead, and it is the same rule read off
    /// the same place — the **declaration**. `Str.concat<C: Allocator>(self,
    /// ctx: C, other: Str)` is three arguments and the middle one is the context;
    /// `lower::template`'s `str.concat(a, b)` is two and never had one. Either
    /// way `buri_rt_str_concat` sees two `Str`s and nothing else.
    ///
    /// By position rather than by type, for [`Arg::Dropped`](super::runtime::Arg::Dropped)'s reason: a `C:
    /// Allocator` instantiated at a value that merely *implements* `Allocator`
    /// is not a `Ty::Ctx`, and `s.concat(alloc(), t)` used to reach `str_concat`
    /// as three arguments — which this backend refuses by arity, so it was a "report it"
    /// diagnostic on a program the front end was right to accept.
    ///
    /// A `str.concatRoom` (`room`) is a template's and has no context either:
    /// its two `Str`s come first, and the parts still to come follow them.
    pub(crate) const fn concat_strs(argc: usize, room: bool) -> [usize; 2] {
        if argc == 3 && !room {
            [0, 2]
        } else {
            [0, 1]
        }
    }

    /// The parts a `str.concatRoom` (`room`) joins after this one: its
    /// arguments past the two `Str`s. A `str.concat` has none.
    pub(crate) fn concat_rest(args: &[ir::ValueId], room: bool) -> &[ir::ValueId] {
        match args {
            [_, _, rest @ ..] if room => rest,
            _ => &[],
        }
    }

    /// `str.concat(a, b)`, and the `str.concat(self, ctx, other)` a method call
    /// spells: one call to `buri_rt_str_concat`.
    ///
    /// The context is dropped whatever it weighs, which is the same rule
    /// [`Jit::rt_call`] applies to a `buri_rt_*` entry and for the same reason.
    /// `emit.rs`'s arm has already dropped it, picking the two `Str`s
    /// [`Jit::concat_strs`] names.
    ///
    /// **A call, where the other backend open-codes.** `llvm/emit.rs::concat`
    /// emits the three in-place-growth paths as instructions; this backend
    /// emitted the *exact* path only and always allocated, which
    /// showed up as `core/alloc`'s `count` and `total` — observable numbers —
    /// disagreeing with the release build's. The three paths are now
    /// `cli/runtime/text.rs`'s `buri_rt_str_concat` and this is the call to
    /// them, which is the shape `[T]` append already has: a
    /// header load, two compares, three arms and a `memmove` are a dozen
    /// stencils and a block layout here, against one `crt` stencil for a call.
    ///
    /// The two length words go **unmasked**, unlike every other `Str` argument
    /// this file passes ([`Jit::str_arg`] masks). The ASCII flag in bit 63 is an
    /// input to a concatenation rather than a tag to be stripped — the answer
    /// is ASCII exactly when both halves are — and the callee masks what it
    /// needs as a count.
    ///
    /// A `literal` left side, a template's text before its first hole, has no
    /// block to grow in place, so the answer is a fresh block of both lengths:
    /// the `strcat` stencil allocates a short one and copies both sides
    /// itself, and makes the call only for the rest.
    ///
    /// A non-empty `rest` is a template's first join and the parts it joins
    /// after this one. The fresh block is then exactly the size of every part,
    /// so the later joins write into it (`buri_rt_str_concat_room`). One part
    /// passes its length word as it lies, and more are summed into the first
    /// scratch word, which the call's own arguments start past.
    pub(crate) fn str_concat(
        &mut self,
        st: &Fn2,
        [a, b]: [u32; 2],
        dest: u32,
        literal: bool,
        rest: &[ir::ValueId],
    ) {
        if let Some((first, more)) = rest.split_first() {
            let room = if more.is_empty() {
                st.at(*first) + STR_LEN
            } else {
                self.imm_to(st.scratch, 0);
                for part in rest {
                    self.emit(
                        "strroom",
                        &[
                            Lit::A.of(u64::from(st.at(*part) + STR_LEN)),
                            Lit::D.of(u64::from(st.scratch)),
                            Jump::Cont0.to(V::Fall),
                        ],
                    );
                }
                st.scratch
            };
            return self.str_concat_room(st, [a, b], dest, literal, room);
        }
        if literal {
            return self.emit(
                "strcat",
                &[
                    Lit::A.of(u64::from(a)),
                    Lit::B.of(u64::from(b)),
                    Lit::D.of(u64::from(dest)),
                    Jump::Cont0.to(V::Fall),
                ],
            );
        }
        self.c_call(
            "buri_rt_str_concat",
            st,
            &[
                Src::Word(a),
                Src::Word(a + STR_PTR),
                Src::Word(a + STR_LEN),
                Src::Word(b),
                Src::Word(b + STR_PTR),
                Src::Word(b + STR_LEN),
                Src::Addr(dest),
            ],
            &[],
            0,
            "v",
        );
    }

    /// [`Jit::str_concat`]'s first join of a template, with `room` the slot of
    /// the byte count of the parts still to come; the callee masks it.
    fn str_concat_room(&mut self, st: &Fn2, [a, b]: [u32; 2], dest: u32, literal: bool, room: u32) {
        if literal {
            return self.emit(
                "strcat/room",
                &[
                    Lit::A.of(u64::from(a)),
                    Lit::B.of(u64::from(b)),
                    Lit::C.of(u64::from(room)),
                    Lit::D.of(u64::from(dest)),
                    Jump::Cont0.to(V::Fall),
                ],
            );
        }
        self.c_call(
            "buri_rt_str_concat_room",
            st,
            &[
                Src::Word(a),
                Src::Word(a + STR_PTR),
                Src::Word(a + STR_LEN),
                Src::Word(b + STR_PTR),
                Src::Word(b + STR_LEN),
                Src::Word(room),
                Src::Addr(dest),
            ],
            &[],
            0,
            "v",
        );
    }
}
