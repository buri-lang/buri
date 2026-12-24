//! The value model, as a computed table.
//!
//! Sizes, alignments, strides, field offsets, discriminant encodings and the
//! two niches, computed once per type and memoised. It is in the middle end
//! rather than in a backend because both native backends must agree byte for
//! byte: an `[T]` whose element stride the two native backends disagree about is a
//! miscompile that only shows up between profiles.
//!
//! It is also the reason this directory is called `middle` and not `transform`.
//! A layout table is not a transformation of anything.
//!
//! # The interface, fixed before the content
//!
//! `middle::lower` depends on this module's *interface* and not its content —
//! the lowering asks for sizes and offsets and does not care how they were
//! computed. So the signature is stated here, and everything that reads a
//! layout is written against it:
//!
//! ```text
//! pub struct Layout {
//!     pub size: u32,      // bytes the value occupies
//!     pub align: u32,     // power of two
//!     pub stride: u32,    // size rounded up to align; what `[T]` indexes by
//!     pub fields: Dense<FieldId, At>, // byte offset per field
//! }
//!
//! pub struct Layouts { .. }   // the memo table, one per compilation
//!
//! impl Layouts {
//!     pub fn new(tables: &Tables) -> Layouts;
//!     pub fn of(&mut self, ty: Ty) -> Layout;
//! }
//! ```
//!
//! `of` takes `&mut self` because it memoises, and it is infallible because
//! every type reaching it has been checked: a type the front end admitted has a
//! layout, and a recursive one is behind a pointer.
//!
//! [`Layout`] carries one field beyond the four agreed — [`Layout::repr`],
//! which says *what shape* the four numbers describe. `middle::lower` ignores
//! it; the backends cannot, because "24 bytes at alignment 8" does not say
//! which of the three words is the pointer a `decref` takes, and neither
//! backend should be rediscovering that from the `Ty`.
//!
//! # What is decided here
//!
//! * **Scalars**. `Int` is `i64`, `Char` is `i32`, `Bool` is one byte in
//!   memory, `()` is nothing.
//! * **`Str`** is `{ base, ptr, len }`, 24 bytes, with the ASCII flag in bit 63
//!   of `len` ([`STR_ASCII_FLAG`]). `Template` is `Str`.
//! * **`[T]`** is `{ ptr, len }`, 16 bytes, elements at `stride(T)`.
//! * **Tuples and structs** are declaration order, natural alignment, C rules,
//!   nothing reordered.
//! * **Enums** are `tag ++ payload`, with the two day-one niches: an enum whose
//!   payload area is empty is a bare integer, and `Option<T>` over a `T`
//!   carrying a known-non-null pointer is that `T` with null for `.None`. A
//!   recursive enum's variants put their fields from the end of the tag in
//!   ascending alignment, so small fields share the tag's word
//!   (`Layouts::packed_enum`).
//! * **Closures** are `{ code, env }`, 16 bytes.
//! * **Contexts** are a record of exactly the implementations that carry state,
//!   which for `platform/host` is none of them — so the context is zero-sized
//!   and [`Layouts::zero_sized`] is what drops it from a signature.
//! * **The heap header** is [`HEADER_BYTES`] immediately before every payload,
//!   which is why `[T]`'s `ptr` is a payload start and `Str`'s is not.
//! * **The `Allocator` cost model** is [`Layouts::charge_list`] and friends: a
//!   *defined* charge computed from this table, so both backends charge the
//!   same number for the same program.

use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::{
    self, FieldId, Prim, Tables, Ty, TyConId, TyDef, TyKind, VariantId,
};
use crate::hash::{Map, Set};
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// The constants the model pins
// ---------------------------------------------------------------------------

/// The reference-count header, immediately before every heap payload:
/// `{ rc: u64, cap: u64 }`.
///
/// Sixteen and not eight so the payload stays 16-byte aligned and so `cap` is
/// there for the free path and for in-place reuse.
pub const HEADER_BYTES: u32 = 16;

/// Byte offset of `rc` from a payload pointer. Negative: the header is behind
/// the value, so that a `Str` view and a `[T]` payload are the same kind of
/// pointer.
pub const HEADER_RC_OFFSET: i32 = -16;

/// Byte offset of `cap` from a payload pointer.
///
/// The word holds the usable payload bytes in its low 63 bits and
/// [`CAP_SHARED_FLAG`] in bit 63, so every reader masks with [`CAP_MASK`].
pub const HEADER_CAP_OFFSET: i32 = -8;

/// Bit 63 of `cap`: **reserved** for the multi-threaded mark, and never set.
///
/// Set will mean "this block may be reached from more than one thread", which
/// is the question `incref`/`decref` will branch on to choose an atomic
/// count. Nothing in the tree sets it yet; the reservation is here so that the
/// readers already mask, and so the bit cannot be spent twice.
///
/// **Why `cap` and not `rc`.** A bit of the count would cost both of the two
/// properties the count has. `IMMORTAL` is `u64::MAX` and `incref` is a
/// *saturating* add precisely so the sentinel is a fixed point with no branch
/// on the hot side ([`IMMORTAL`]); a tag bit in the same word makes the
/// saturating add wrong. And the whole licence for in-place reuse is the
/// literal test `rc == 1` (`memory.rs::buri_rt_unique_cap`), which a tagged
/// count fails for a block that is unique. `cap` has neither problem: it is a
/// byte count nobody does arithmetic on without knowing it is one, it is read
/// on cold paths (the free path, a growth decision, a drop glue's element
/// count), and a capacity is bounded by the address space long before bit 63.
///
/// This follows [`STR_ASCII_FLAG`], which spends bit 63 of `Str::len` the same
/// way.
pub const CAP_SHARED_FLAG: u64 = 1 << 63;

/// Bit 62 of `cap`: the block was served out of a `core/alloc::scoped` arena
/// and is not the platform allocator's to give back.
///
/// Set and read by the **runtime** alone
/// (`cli/runtime/memory.rs`'s `BURI_RT_CAP_ARENA`): a scope's `free` does the
/// accounting and returns, and the pages go back in one `munmap` when the scope
/// ends. A backend tests it only to keep such a block out of its own reuse
/// (LLVM's `Reuse`). It is declared here because
/// [`CAP_MASK`] is, and every reader of a `cap` word in emitted code masks with
/// that — so the bit cannot be spent twice and an element count cannot pick it
/// up.
pub const CAP_ARENA_FLAG: u64 = 1 << 62;

/// Bit 61 of `cap`: the block is settled, in no arena and pointing only at
/// settled blocks, so a copy out of every arena may share it.
///
/// Set and read by the **runtime** alone, for [`CAP_ARENA_FLAG`]'s reason
/// (`cli/runtime/memory.rs`'s `BURI_RT_CAP_SETTLED`). It is declared here so
/// that [`CAP_MASK`] takes it off too.
pub const CAP_SETTLED_FLAG: u64 = 1 << 61;

/// The most bytes the runtime's `buri_rt_list_reserve` sets aside ahead of a
/// counted push loop (`cli/runtime/splice.rs`, which keeps its own copy). A
/// loop entered with a count of more pushes than fit in it gets no promise of
/// room, so its pushes test for it.
pub const RESERVED_AT_MOST: u64 = 1 << 26;

/// The usable payload bytes of a block, once the flag bits are off.
pub const CAP_MASK: u64 = !(CAP_SHARED_FLAG | CAP_ARENA_FLAG | CAP_SETTLED_FLAG);

/// `rc == IMMORTAL` is a value that is never counted and never freed: every
/// literal, every interned constant aggregate, every zero-sized value.
/// `incref` saturates, so `IMMORTAL` stays `IMMORTAL` without a branch.
pub const IMMORTAL: u64 = u64::MAX;

/// Bit 63 of `Str::len`: set means every byte of the view is below `0x80`, so
/// the scalar count is the byte count and `str.length()` is a mask.
pub const STR_ASCII_FLAG: u64 = 1 << 63;

/// The byte length of a `Str`, once the ASCII flag is off it.
pub const STR_LEN_MASK: u64 = !STR_ASCII_FLAG;

/// Field indices into a `Str`'s [`Layout::fields`].
pub const STR_BASE: usize = 0;
/// The bytes themselves. Non-null even for the empty string, which is what
/// makes it the niche `Option<Str>` uses.
pub const STR_PTR: usize = 1;
/// Scalar count, with [`STR_ASCII_FLAG`] in the top bit.
pub const STR_LEN: usize = 2;

/// Field indices into a `[T]`'s [`Layout::fields`].
pub const LIST_PTR: usize = 0;
/// Element count, exactly — no flag, because `list.length()` is always O(1).
pub const LIST_LEN: usize = 1;

/// Field indices into a closure's [`Layout::fields`].
pub const CLOSURE_CODE: usize = 0;
/// Null when the lambda captured nothing.
pub const CLOSURE_ENV: usize = 1;

/// A pointer, on every target this compiles for.
const POINTER: u32 = 8;

/// A byte offset that is a whole number of words: where a pointer can sit, and
/// so where anything holding one can.
///
/// The reference-count walks read their pointers and tags at these offsets
/// (`backend::counts`). A word offset is a multiple of every load width, so a
/// walk needs no case for an unaligned one.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Words(u32);

impl Words {
    pub const ZERO: Words = Words(0);

    /// Word `index` of a record of words: a `Str`, a `[T]` or a closure.
    pub const fn nth(index: usize) -> Words {
        Words(index as u32)
    }

    /// The fewest words that hold `bytes`.
    pub const fn covering(bytes: u32) -> Words {
        Words(bytes.div_ceil(POINTER))
    }

    pub const fn plus(self, other: Words) -> Words {
        Words(self.0.saturating_add(other.0))
    }

    pub const fn bytes(self) -> u32 {
        self.0.saturating_mul(POINTER)
    }
}

/// In bytes, the way an offset reads everywhere else.
impl std::fmt::Debug for Words {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.bytes().fmt(f)
    }
}

/// A field's byte offset, and whether its alignment makes it a word one.
///
/// Every type that holds a pointer is word-aligned, so a field placed at a
/// [`At::Byte`] offset holds no pointer and no count.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// A field aligned to a word or more.
    Word(Words),
    /// A field aligned to less than a word.
    Byte(u32),
}

impl At {
    pub const ZERO: At = At::Word(Words::ZERO);

    /// Where a field of alignment `align` goes once `end` bytes are used.
    fn place(end: u32, align: u32) -> At {
        let at = align_up(end, align);
        if align >= POINTER {
            At::Word(Words(at / POINTER))
        } else {
            At::Byte(at)
        }
    }

    pub fn bytes(self) -> u32 {
        match self {
            At::Word(w) => w.bytes(),
            At::Byte(b) => b,
        }
    }

    /// The offset as words, for a word-aligned field.
    pub fn words(self) -> Option<Words> {
        match self {
            At::Word(w) => Some(w),
            At::Byte(_) => None,
        }
    }

    /// This offset, from a start `by` bytes in. Word-aligned only when both
    /// are.
    fn shift(self, by: At) -> At {
        match (self, by) {
            (At::Word(a), At::Word(b)) => At::Word(a.plus(b)),
            _ => At::Byte(self.bytes().saturating_add(by.bytes())),
        }
    }
}

/// In bytes, the way an offset reads everywhere else.
impl std::fmt::Debug for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.bytes().fmt(f)
    }
}

#[cfg(test)]
impl PartialEq<u32> for At {
    fn eq(&self, other: &u32) -> bool {
        self.bytes() == *other
    }
}

#[cfg(test)]
impl PartialEq<u32> for Words {
    fn eq(&self, other: &u32) -> bool {
        self.bytes() == *other
    }
}

// ---------------------------------------------------------------------------
// Layouts
// ---------------------------------------------------------------------------

/// One machine scalar: what a backend puts in a register.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scalar {
    /// `i1` in a register, one byte in memory, values 0 and 1 only.
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    F32,
    F64,
    /// An address. Whether it may be null is the [`Repr`]'s business, not the
    /// scalar's.
    Ptr,
}

impl Scalar {
    pub fn size(self) -> u32 {
        match self {
            Scalar::Bool | Scalar::I8 => 1,
            Scalar::I16 => 2,
            Scalar::I32 | Scalar::F32 => 4,
            Scalar::I64 | Scalar::F64 | Scalar::Ptr => 8,
            Scalar::I128 => 16,
        }
    }

    /// Natural alignment, which for every scalar here is its size. `i128` is
    /// 16-aligned rather than 8-aligned: this is what LLVM, clang and the SysV
    /// ABI all mean by `i128`, so choosing anything else would make
    /// `cli/runtime`'s `#[repr(C)]` types disagree with generated code at the
    /// one boundary that must not drift.
    pub fn align(self) -> u32 {
        self.size()
    }

    pub fn name(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::I8 => "i8",
            Scalar::I16 => "i16",
            Scalar::I32 => "i32",
            Scalar::I64 => "i64",
            Scalar::I128 => "i128",
            Scalar::F32 => "f32",
            Scalar::F64 => "f64",
            Scalar::Ptr => "ptr",
        }
    }
}

/// How an enum carries its discriminant.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EnumRepr {
    /// The value *is* the tag: every variant's payload area is empty (the first
    /// niche). Equality is an integer compare.
    Bare { tag: Scalar },
    /// `Option<T>` where `T` carries a pointer that is never null: the value is
    /// a `T`, and `.None` is that pointer set to null. `null_at` is its offset,
    /// and `payload` is `T`.
    Niche { null_at: Words, payload: Ty },
    /// A 2-variant recursive enum with one empty (`null`) variant and one
    /// heap-allocated variant (`>= 1` fields).
    ///
    /// Inline representation is one pointer (`Ptr`, size 8, align 8, stride 8,
    /// `niche = None`). `empty_variant` is `null`; `box_variant` is a non-null
    /// pointer to `[rc: u64, cap: u64 | payload_bytes...]` with `box_variant`'s
    /// fields stored inline inside that heap block at `variants[box_variant]`
    /// offsets (relative to payload start `0`), packed in ascending alignment
    /// order to minimize heap node size.
    PointerNiche {
        empty_variant: VariantId,
        box_variant: VariantId,
        payload_size: u32,
        payload_align: u32,
    },
    /// `tag ++ payload`. The tag is at offset 0 and holds the variant's index
    /// in declaration order; the payload area starts at `payload`.
    ///
    /// `head` is where the fields a recursive enum packs into the tag's word
    /// end (`Layouts::packed_enum`); the rest of the area starts at the next
    /// word. It is `payload` when nothing is packed there. A backend that
    /// holds the area as integers can hold the two parts apart, so the packed
    /// fields are one narrow integer and each word-aligned field sits at a
    /// word-aligned position in the other.
    Tagged {
        tag: Scalar,
        payload: u32,
        head: u32,
    },
}

/// An enum type, by its constructor and the arguments it is applied to: what
/// [`Layouts::of_enum`] lays out. `ir::TypeList` reads one off the source type
/// when it interns an enum.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EnumHead {
    pub ty: Ty,
    pub con: TyConId,
    pub args: &'static [Ty],
}

impl EnumHead {
    /// The type of one field of one variant, with the arguments put in.
    pub fn payload(&self, tables: &Tables, variant: VariantId, field: FieldId) -> Ty {
        let declared = tables.tycon(self.con).variant(variant).fields.get(field);
        types::substitute(&declared.ty, self.args, None)
    }

    /// The types of one variant's fields, with the arguments put in, under
    /// their ids.
    pub fn payloads<'t>(
        &self,
        tables: &'t Tables,
        variant: VariantId,
    ) -> impl Iterator<Item = (FieldId, Ty)> + 't {
        let args = self.args;
        let fields = &tables.tycon(self.con).variant(variant).fields;
        fields
            .entries()
            .map(move |(id, f)| (id, types::substitute(&f.ty, args, None)))
    }
}

/// An enum's layout: its [`Layout`]'s numbers, and the discriminant and
/// variant offsets only an enum has.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EnumLayout {
    pub size: u32,
    pub align: u32,
    pub stride: u32,
    pub repr: EnumRepr,
    /// Each variant's field offsets, absolute, as in [`Repr::Enum`], under the
    /// ids the enum's declaration gives its variants and their fields.
    pub variants: Dense<VariantId, Dense<FieldId, At>>,
}

/// What shape a [`Layout`]'s numbers describe.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Repr {
    /// Never passed, never stored, never loaded: `()`, an empty struct, a
    /// context of zero-sized implementations.
    Zero,
    Scalar(Scalar),
    /// `{ base, ptr, len }`. `base` is null for a literal.
    Str,
    /// `{ ptr, len }`. `ptr` is a payload start, so the header is at
    /// `ptr - 16`.
    List,
    /// `{ code, env }`. `env` is null when nothing was captured.
    Closure,
    /// Fields at [`Layout::fields`], in declaration order.
    Aggregate,
    /// Variant field offsets are absolute — from the start of the enum value,
    /// not from the start of the payload area — so a projection needs no
    /// second addition.
    Enum {
        repr: EnumRepr,
        variants: Vec<Vec<At>>,
    },
}

/// What a type looks like in memory.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Layout {
    /// Bytes the value occupies.
    pub size: u32,
    /// Power of two, at least 1.
    pub align: u32,
    /// `size` rounded up to `align`; what `[T]` indexes by.
    pub stride: u32,
    /// Byte offset per field, under the ids the type's declaration gives its
    /// fields: [`types::tuple_fields`]' for a tuple, and a word's position
    /// for `Str`, `[T]` and a closure. Empty for a scalar and for an enum,
    /// whose offsets are per variant and live in [`Repr::Enum`].
    pub fields: Dense<FieldId, At>,
    pub repr: Repr,
}

impl Layout {
    /// Never passed, never stored, never loaded — and dropped from every
    /// signature it appears in.
    pub fn is_zero_sized(&self) -> bool {
        self.size == 0
    }

    const fn zero() -> Layout {
        Layout {
            size: 0,
            align: 1,
            stride: 0,
            fields: Dense::new(),
            repr: Repr::Zero,
        }
    }

    fn scalar(s: Scalar) -> Layout {
        Layout {
            size: s.size(),
            align: s.align(),
            stride: s.size(),
            fields: Dense::new(),
            repr: Repr::Scalar(s),
        }
    }

    /// The three fixed shapes: `Str`, `[T]` and a closure. Each is a record of
    /// pointer-sized words, so one constructor covers all three.
    fn words(count: u32, repr: Repr) -> Layout {
        let size = POINTER.saturating_mul(count);
        Layout {
            size,
            align: POINTER,
            stride: size,
            fields: (0..count).map(|i| At::Word(Words(i))).collect(),
            repr,
        }
    }
}

/// Which type constructors are recursive together: a function of the checker's
/// tables and of nothing else.
///
/// Separate from [`Layouts`] because the two have different lifetimes. A memo
/// table is per compilation *unit* — it holds `Rc<Layout>` handles a unit's
/// emission owns — but this is a walk of every constructor in the program
/// followed by a strongly-connected-components pass, and building one per unit
/// made a native build quadratic in the number of units. Build one and hand it
/// to every [`Layouts::with_cycles`].
pub struct Cycles {
    /// Recursion group per type constructor: the strongly connected components
    /// of "mentions, in a position that would be stored inline" (after cutting
    /// at [`EnumRepr::PointerNiche`] constructors, which are already 8-byte
    /// pointers inline). Two constructors share a group exactly when laying
    /// either out inline would need the other, and that is what
    /// [`Layouts::boxes`] tests.
    groups: Dense<TyConId, Group>,
    /// Constructors qualifying for [`EnumRepr::PointerNiche`]: 2-variant enums
    /// with one empty variant and one non-empty variant that participate in a
    /// type cycle.
    pointer_niche: Dense<TyConId, bool>,
}

/// One constructor's recursion group.
#[derive(Clone, Copy)]
struct Group {
    id: usize,
    /// Whether the group is a genuine cycle — more than one constructor, or one
    /// that mentions itself.
    ///
    /// Without this, `Option<Option<T>>` would box its own payload: the outer
    /// and the inner are the same constructor, so they share a group, and
    /// "shares a group with the owner" would be true of a type that is
    /// strictly smaller than the one holding it. `Option`'s declared field is
    /// its parameter, so it mentions nothing and its group is not a cycle.
    recursive: bool,
}

impl Cycles {
    /// Whether `con` is in a cycle, so that some field of a value of it may be
    /// boxed: [`Cycles::boxes`] is `false` for every field of any other.
    pub fn recursive(&self, con: TyConId) -> bool {
        self.groups.get(con).recursive
    }

    /// Whether `con` qualifies for [`EnumRepr::PointerNiche`].
    pub fn is_pointer_niche_con(&self, con: TyConId) -> bool {
        *self.pointer_niche.get(con)
    }

    /// Whether `ty` is an instantiation of an [`EnumRepr::PointerNiche`] enum.
    pub fn is_pointer_niche(&self, ty: &Ty) -> bool {
        ty.head().is_some_and(|con| self.is_pointer_niche_con(con))
    }

    /// [`Layouts::boxes`], which is this analysis's answer alone: a pass with
    /// no layout table asks it here.
    pub fn boxes(&self, owner: &Ty, field: &Ty) -> bool {
        let Some(con) = owner.head() else {
            return false;
        };
        if self.is_pointer_niche_con(con) {
            return false;
        }
        let group = self.groups.get(con);
        if !group.recursive {
            return false;
        }
        let mut mentioned = Vec::new();
        inline_cons_skip_niche(field, &self.pointer_niche, &mut mentioned);
        mentioned
            .into_iter()
            .any(|c| self.groups.get(c).id == group.id)
    }

    pub fn new(tables: &Tables) -> Cycles {
        let edges_with = |skip: Option<&Dense<TyConId, bool>>| -> Dense<TyConId, Vec<TyConId>> {
            tables
                .tycons
                .iter()
                .map(|con| {
                    let mut out = Vec::new();
                    for f in con.fields() {
                        match skip {
                            Some(niche) => inline_cons_skip_niche(&f.ty, niche, &mut out),
                            None => inline_cons(&f.ty, &mut out),
                        }
                    }
                    for v in con.variants() {
                        for f in &v.fields {
                            match skip {
                                Some(niche) => inline_cons_skip_niche(&f.ty, niche, &mut out),
                                None => inline_cons(&f.ty, &mut out),
                            }
                        }
                    }
                    out.sort_unstable();
                    out.dedup();
                    out
                })
                .collect()
        };
        Cycles::build(
            edges_with(None),
            |id| {
                let con = tables.tycons.get(id);
                matches!(&con.def, TyDef::Enum { variants } if variants.len() == 2 && {
                    let f0 = variants
                        .as_slice()
                        .first()
                        .is_some_and(|v| v.fields.is_empty());
                    let f1 = variants
                        .as_slice()
                        .get(1)
                        .is_some_and(|v| v.fields.is_empty());
                    f0 != f1
                })
            },
            |niche| edges_with(Some(niche)),
        )
    }

    /// The same analysis from the declared field types `monomorphize::Shapes`
    /// records, for a pass that holds a `Program` and no `Tables`.
    pub fn from_shapes(shapes: &crate::compiler::middle::monomorphize::Shapes) -> Cycles {
        use crate::compiler::middle::monomorphize::ConShape;
        let edges_with = |skip: Option<&Dense<TyConId, bool>>| -> Dense<TyConId, Vec<TyConId>> {
            shapes
                .cons
                .iter()
                .map(|con| {
                    let mut out = Vec::new();
                    if let ConShape::Struct(tys) | ConShape::Enum(tys) = con {
                        for ty in tys {
                            match skip {
                                Some(niche) => inline_cons_skip_niche(ty, niche, &mut out),
                                None => inline_cons(ty, &mut out),
                            }
                        }
                    }
                    out.sort_unstable();
                    out.dedup();
                    out
                })
                .collect()
        };
        Cycles::build(
            edges_with(None),
            |id| {
                shapes
                    .pointer_niche_candidates
                    .get(id.index())
                    .copied()
                    .unwrap_or(false)
            },
            |niche| edges_with(Some(niche)),
        )
    }

    /// [`Cycles::recursive`] for one constructor, walking only the
    /// constructors it reaches: for a pass that asks about a few of a
    /// program's many.
    pub fn reaches_itself(
        shapes: &crate::compiler::middle::monomorphize::Shapes,
        con: TyConId,
    ) -> bool {
        use crate::compiler::middle::monomorphize::ConShape;
        use crate::diagnostics::Invariant;
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![con];
        while let Some(at) = stack.pop() {
            let shape = shapes
                .cons
                .get(at.index())
                .or_ice("every constructor a field names has a shape");
            let fields: &[Ty] = match shape {
                ConShape::Struct(tys) | ConShape::Enum(tys) => tys,
                ConShape::Prim(_) => &[],
            };
            let mut next = Vec::new();
            for ty in fields {
                inline_cons(ty, &mut next);
            }
            for c in next {
                if c == con {
                    return true;
                }
                if seen.insert(c) {
                    stack.push(c);
                }
            }
        }
        false
    }

    /// Builds inline recursion groups and `PointerNiche` markers without
    /// allocating per-constructor field lists or running SCC a second time
    /// when no recursive `PointerNiche` constructor exists.
    fn build(
        full_edges: Dense<TyConId, Vec<TyConId>>,
        is_candidate: impl Fn(TyConId) -> bool,
        rebuild_edges: impl FnOnce(&Dense<TyConId, bool>) -> Dense<TyConId, Vec<TyConId>>,
    ) -> Cycles {
        let mut pointer_niche: Dense<TyConId, bool> = full_edges.map(|_| false);
        let mut groups = full_edges.map(|_| Group {
            id: 0,
            recursive: false,
        });
        let mut needs_rebuild = false;
        for (id, group) in super::strongly_connected(&full_edges).iter().enumerate() {
            match group {
                [only] => {
                    let self_loop = full_edges.get(*only).contains(only);
                    if self_loop && is_candidate(*only) {
                        *pointer_niche.get_mut(*only) = true;
                        *groups.get_mut(*only) = Group {
                            id,
                            recursive: false,
                        };
                    } else {
                        *groups.get_mut(*only) = Group {
                            id,
                            recursive: self_loop,
                        };
                    }
                }
                _ => {
                    for &con in group {
                        *groups.get_mut(con) = Group {
                            id,
                            recursive: true,
                        };
                        if is_candidate(con) {
                            *pointer_niche.get_mut(con) = true;
                            needs_rebuild = true;
                        }
                    }
                }
            }
        }
        if !needs_rebuild {
            return Cycles {
                groups,
                pointer_niche,
            };
        }
        // Recompute inline cycles after cutting at `PointerNiche` constructors
        // (which are 8-byte pointers inline and need no inner boxing).
        let edges = rebuild_edges(&pointer_niche);
        for (id, group) in super::strongly_connected(&edges).iter().enumerate() {
            // One constructor that mentions itself is a cycle; one that does
            // not is a group of one and nothing more.
            let recursive = match group {
                [only] => edges.get(*only).contains(only),
                _ => true,
            };
            for &con in group {
                *groups.get_mut(con) = Group { id, recursive };
            }
        }
        Cycles {
            groups,
            pointer_niche,
        }
    }
}

/// The memo table, one per compilation.
pub struct Layouts<'a> {
    tables: &'a Tables,
    /// The memoised layouts, behind a handle. An enum's [`Repr::Enum`] carries
    /// one `Vec<u32>` per variant, so a `Layout` is O(variants) to copy and a
    /// caller that asks per instruction would be quadratic in the width of the
    /// widest enum it touches; [`Layouts::shared`] is what makes an answer
    /// O(1) to hand out.
    memo: Map<Ty, Rc<Layout>>,
    /// See [`Cycles`]. Shared, because it is the same answer for every table
    /// built over one program's `Tables` and it is not cheap to derive.
    ///
    /// `Arc` and not `Rc` for the one reason an immutable analysis is ever
    /// atomic: the stencil backend compiles its codegen units on a thread each
    /// (`stencil/mod.rs::emit_units`), and one `Cycles` is what those threads
    /// share. Nothing else in a `Layouts` crosses a thread — the memo, the
    /// and the layout handles are one worker's own — so this is
    /// the only handle that pays for it.
    cycles: Arc<Cycles>,
    /// The types whose layout is being built, outermost first. One of them
    /// met again inside itself is a cycle [`Layouts::boxes`] failed to cut,
    /// which no program can cause: it is reported rather than left to loop.
    /// How deep the nesting goes is not limited; a chain of declarations
    /// each holding the last is as deep as the program is long.
    open: Set<Ty>,
    /// See [`Layouts::glue_key`].
    glue_keys: Map<Ty, GlueKey>,
    /// See [`Layouts::of_enum`].
    enums: Map<Ty, Rc<EnumLayout>>,
}

/// A memoised glue key.
struct GlueKey {
    key: Rc<str>,
    /// The types on a cycle the walk passed through, `None` if none. The key
    /// stands in for a walk only when none of these is on the current path.
    reach: Option<Rc<Set<Ty>>>,
}

impl<'a> Layouts<'a> {
    pub fn new(tables: &'a Tables) -> Layouts<'a> {
        Layouts::with_cycles(tables, Arc::new(Cycles::new(tables)))
    }

    /// A fresh memo table over a recursion analysis somebody else already paid
    /// for. What a per-unit backend wants.
    pub fn with_cycles(tables: &'a Tables, cycles: Arc<Cycles>) -> Layouts<'a> {
        Layouts {
            tables,
            memo: Map::default(),
            cycles,
            open: Set::default(),
            glue_keys: Map::default(),
            enums: Map::default(),
        }
    }

    /// The layout of an enum, with its discriminant and variants, read without
    /// asking whether it is one. Memoised, and shared as [`Layouts::shared`]
    /// is.
    pub fn of_enum(&mut self, e: &EnumHead) -> Rc<EnumLayout> {
        self.enum_layout(&e.ty, e.con, e.args)
    }

    fn enum_layout(&mut self, ty: &Ty, con: TyConId, args: &[Ty]) -> Rc<EnumLayout> {
        if let Some(layout) = self.enums.get(ty) {
            return Rc::clone(layout);
        }
        let layout = Rc::new(self.build_enum(ty, con, args));
        self.enums.insert(*ty, Rc::clone(&layout));
        layout
    }

    /// The layout of a type. Memoised; infallible.
    pub fn of(&mut self, ty: Ty) -> Layout {
        Layout::clone(&self.compute(&ty))
    }

    /// The same answer, shared rather than copied.
    ///
    /// Every caller in a loop over instructions must use this: copying a
    /// `Layout` copies one `Vec<u32>` per variant, and an enum with a thousand
    /// variants makes a per-instruction copy a thousand allocations.
    pub fn shared(&mut self, ty: &Ty) -> Rc<Layout> {
        self.compute(ty)
    }

    /// Whether a value of this type occupies nothing, and so is dropped from
    /// every signature it appears in.
    ///
    /// The rule: every implementation `platform/host` exports is an empty
    /// struct, a context is a record of its implementations, and a record of
    /// nothing is nothing. So on the platform context `ctx` is not a parameter
    /// at all, and `list.map(ctx, f)` is `map(xs, f)`. A `FixedBuffer` holding
    /// a budget is not zero-sized, and a context binding one is passed — the
    /// cost is exactly the state a capability holds.
    pub fn zero_sized(&mut self, ty: &Ty) -> bool {
        self.compute(ty).is_zero_sized()
    }

    /// Whether a field of type `field`, inside a value of type `owner`, is
    /// stored behind a pointer rather than inline.
    ///
    /// This is where the indirection in a recursive type is introduced, and
    /// it is the whole of it. `enum Tree<T> { Leaf, Node(Tree<T>, T, Tree<T>) }`
    /// is "boxed by the runtime" in SPEC.md's own words (SPEC 5.4); the
    /// question this answers is *which* slot the box goes in, and the answer
    /// has to be a property of the type rather than of the order layouts were
    /// asked for, or `Tree` would have two layouts depending on which of a
    /// mutually recursive pair was requested first.
    ///
    /// So: a field is boxed exactly when the owner's constructor is in a
    /// recursion group that is a genuine cycle, and the field's type mentions
    /// a constructor of that group in a position that would be stored inline.
    /// In a cycle `A -> B -> A` both edges are boxed rather than one, which
    /// costs an indirection a cleverer rule would not, and buys an answer that
    /// does not depend on where the walk started.
    ///
    /// The "genuine cycle" half is what keeps `Option<Option<T>>` inline: the
    /// two are the same constructor and so share a group, but `Option`'s
    /// declared payload is its own parameter, so nothing about `Option`
    /// recurses and the inner one is strictly smaller than the outer.
    ///
    /// `[T]` and a closure are not inline positions, which is why
    /// `enum Rose { Node([Rose]) }` needs no box at all: a list is already a
    /// pointer and a length, and laying one out never asks for its element's
    /// layout.
    pub fn boxes(&self, owner: &Ty, field: &Ty) -> bool {
        self.cycles.boxes(owner, field)
    }

    /// Whether `owner` is in a cycle, so that some field of it may be boxed:
    /// [`Layouts::boxes`] is `false` for every field of any other type.
    #[inline]
    pub fn recursive(&self, owner: &Ty) -> bool {
        owner
            .head()
            .is_some_and(|con| self.cycles.groups.get(con).recursive)
    }

    /// Whether `ty` is an instantiation of an [`EnumRepr::PointerNiche`] enum.
    pub fn is_pointer_niche(&self, ty: &Ty) -> bool {
        self.cycles.is_pointer_niche(ty)
    }

    fn compute(&mut self, ty: &Ty) -> Rc<Layout> {
        if let Some(layout) = self.memo.get(ty) {
            return Rc::clone(layout);
        }
        crate::diagnostics::invariant(
            self.open.insert(*ty),
            "a type inside itself in middle::layout: a recursive type reached it without \
             an indirection to cut it",
        );
        let layout = self.build(ty);
        self.open.remove(ty);
        let layout = Rc::new(layout);
        self.memo.insert(*ty, Rc::clone(&layout));
        layout
    }

    fn build(&mut self, ty: &Ty) -> Layout {
        let tables = self.tables;
        match ty.kind() {
            // `[T]` and a closure are the two places the element type is not
            // consulted, which is exactly why they are where recursion stops.
            TyKind::Array(_) => Layout::words(2, Repr::List),
            TyKind::Fn(_, _) => Layout::words(2, Repr::Closure),
            TyKind::Tuple(elements) => {
                let elements: &[Ty] = elements;
                let (size, align, fields) = self.record(None, elements);
                // A tuple of nothing but zero-sized members is itself nothing,
                // and says so the same way an empty struct does — one
                // predicate drops both from a signature.
                let repr = if size == 0 {
                    Repr::Zero
                } else {
                    Repr::Aggregate
                };
                Layout {
                    size,
                    align,
                    stride: size,
                    fields,
                    repr,
                }
            }
            TyKind::Ctx(..) => {
                let bindings = types::field_types(tables, ty);
                let (size, align, fields) = self.record(None, &bindings);
                let repr = if size == 0 {
                    Repr::Zero
                } else {
                    Repr::Aggregate
                };
                Layout {
                    size,
                    align,
                    stride: size,
                    fields,
                    repr,
                }
            }
            TyKind::Con(id, args) => match &tables.tycon(*id).def {
                TyDef::Prim(p) => match scalar_of(*p) {
                    Some(s) => Layout::scalar(s),
                    // `Str`, and `Template`, which is `Str`.
                    None => Layout::words(3, Repr::Str),
                },
                // `derive Flags`: one word, a bit per field (`middle::flags`).
                TyDef::Struct { .. } if tables.flags_word(*id).is_some() => Layout::scalar(
                    tables
                        .flags_word(*id)
                        .and_then(scalar_of)
                        .unwrap_or(Scalar::I64),
                ),
                TyDef::Struct { fields, .. } => {
                    let tys: Vec<Ty> = fields
                        .iter()
                        .map(|f| types::substitute(&f.ty, args, None))
                        .collect();
                    let (size, align, offsets) = self.record(Some(ty), &tys);
                    let repr = if size == 0 {
                        Repr::Zero
                    } else {
                        Repr::Aggregate
                    };
                    Layout {
                        size,
                        align,
                        stride: size,
                        fields: offsets,
                        repr,
                    }
                }
                TyDef::Enum { .. } => {
                    let e = self.enum_layout(ty, *id, args);
                    Layout {
                        size: e.size,
                        align: e.align,
                        stride: e.stride,
                        fields: Dense::new(),
                        repr: Repr::Enum {
                            repr: e.repr.clone(),
                            variants: e.variants.iter().map(|v| v.as_slice().to_vec()).collect(),
                        },
                    }
                }
            },
            // `Self` is not a type a monomorphized program contains: a trait's
            // signature is abstract, and an `impl`'s is elaborated against the
            // head's own type (`semantics::resolve`'s `self_scope`), so nothing
            // downstream is left holding a `Ty::SelfTy` to substitute. Zero was
            // the answer here once, and it made a written `Self` in an `impl`
            // method's parameter a silently zero-sized value rather than a
            // reported mistake — the failure this arm exists to make loud.
            TyKind::SelfTy => crate::diagnostics::ice(
                "`Self` reached middle::layout: a signature left an `impl` with its receiver \
                 type unresolved",
            ),
            // `()` is nothing. `Var`, `Param` and `Error` are not types a
            // monomorphized program contains either — a body reaching the
            // native branch has been checked and instantiated, and a build that
            // produced an `Error` stopped before it — but a defined empty
            // layout rather than an internal error is what keeps `of` total for
            // a caller asking about a half-checked program.
            TyKind::Unit | TyKind::Var(_) | TyKind::Param(_) | TyKind::Error => Layout::zero(),
        }
    }

    /// Fields in declaration order, at natural alignment, C rules, size rounded
    /// up to the alignment. Nothing is reordered.
    ///
    /// `owner` is `None` for a tuple and for a context, neither of which is a
    /// nominal type and so neither of which can be the head of a recursion
    /// group. A tuple inside a recursive type is boxed whole, by the field
    /// that holds it.
    fn record(&mut self, owner: Option<&Ty>, fields: &[Ty]) -> (u32, u32, Dense<FieldId, At>) {
        let mut end = 0u32;
        let mut align = 1u32;
        let mut offsets = Dense::new();
        for field in fields {
            let (size, field_align) = if owner.is_some_and(|o| self.boxes(o, field))
                || self.cycles.is_pointer_niche(field)
            {
                (POINTER, POINTER)
            } else {
                let l = self.compute(field);
                (l.size, l.align)
            };
            let at = At::place(end, field_align);
            offsets.push(at);
            end = at.bytes().saturating_add(size);
            align = align.max(field_align);
        }
        (align_up(end, align), align, offsets)
    }

    fn build_enum(&mut self, ty: &Ty, con: TyConId, args: &[Ty]) -> EnumLayout {
        let tables = self.tables;

        // The `Option<T>` niche first, because it is the case with no tag.
        // `Option<Option<T>>` is excluded by name rather than by looking for a
        // free bit pattern: the inner `Option` has already spent the pointer,
        // and reusing it is precisely the collision `runtime.js:24-27` records
        // on the JavaScript side. Natively `Some(None)` and `None` differ, and
        // this is where that is decided.
        if tables.is_option(con) {
            if let Some(payload) = args.first().filter(|p| !tables.is_option_ty(p)) {
                let payload = *payload;
                if let Some(null_at) = self.niche(&payload) {
                    let inner = self.compute(&payload);
                    return EnumLayout {
                        size: inner.size,
                        align: inner.align,
                        stride: inner.stride,
                        repr: EnumRepr::Niche { null_at, payload },
                        // `.Some`'s payload is the whole value; `.None` has
                        // none.
                        variants: tables
                            .tycon(con)
                            .variants()
                            .map(|v| v.fields.map(|_| At::ZERO)),
                    };
                }
            }
        }

        // An enum with no variants is refused before layout, and would lay out
        // as a bare tag no value has anyway.
        let variants = tables.tycon(con).variants();

        // 2-variant recursive enum with one empty (`null`) variant and one
        // non-empty heap-allocated payload variant (`EnumRepr::PointerNiche`).
        // Pack the box variant's fields in ascending alignment order (like
        // `packed_enum`, without a tag) so small fields share one word.
        if self.cycles.is_pointer_niche_con(con) {
            let (empty_variant, box_variant) =
                if variants.get(VariantId::declared(0)).fields.is_empty() {
                    (VariantId::declared(0), VariantId::declared(1))
                } else {
                    (VariantId::declared(1), VariantId::declared(0))
                };
            let mut payload_size = 0u32;
            let mut payload_align = 1u32;
            let relative: Dense<VariantId, Dense<FieldId, At>> = variants.map(|variant| {
                if variant.fields.is_empty() {
                    return Dense::new();
                }
                let shapes: Vec<(u32, u32)> = variant
                    .fields
                    .iter()
                    .map(|f| {
                        let field = types::substitute(&f.ty, args, None);
                        if self.cycles.is_pointer_niche(&field) {
                            (POINTER, POINTER)
                        } else {
                            let l = self.compute(&field);
                            (l.size, l.align)
                        }
                    })
                    .collect();
                let mut order: Vec<(usize, (u32, u32))> = shapes.into_iter().enumerate().collect();
                order.sort_by_key(|&(_, (_, field_align))| field_align);
                let mut at = Vec::with_capacity(order.len());
                let mut used = 0u32;
                let mut align = 1u32;
                for (i, (size, field_align)) in order {
                    let placed = At::place(used, field_align);
                    used = placed.bytes().saturating_add(size);
                    align = align.max(field_align);
                    at.push((i, placed));
                }
                payload_size = align_up(used, align);
                payload_align = align;
                at.sort_by_key(|&(i, _)| i);
                at.into_iter().map(|(_, placed)| placed).collect()
            });
            return EnumLayout {
                size: POINTER,
                align: POINTER,
                stride: POINTER,
                repr: EnumRepr::PointerNiche {
                    empty_variant,
                    box_variant,
                    payload_size,
                    payload_align,
                },
                variants: relative,
            };
        }

        // Each variant is laid out independently, from the start of the payload
        // area. `record` answers one offset per field, in order.
        let mut payload_size = 0u32;
        let mut payload_align = 1u32;
        let relative: Dense<VariantId, Dense<FieldId, At>> = variants.map(|variant| {
            let tys: Vec<Ty> = variant
                .fields
                .iter()
                .map(|f| types::substitute(&f.ty, args, None))
                .collect();
            let (size, align, offsets) = self.record(Some(ty), &tys);
            payload_size = payload_size.max(size);
            payload_align = payload_align.max(align);
            offsets
        });

        // A payload area of no bytes is the first niche: the value is the tag,
        // and equality on it is `a == b`. In fields that is "a payload-free
        // enum"; in bytes it is the same set plus `Option<()>`, whose one field
        // occupies nothing.
        //
        // The variant offsets are kept rather than emptied: a zero-sized field
        // is still a field, and a `derive Show` folding over them needs the
        // arity even where every offset is 0.
        let tag = tag_scalar(variants.len());
        if payload_size == 0 {
            return EnumLayout {
                size: tag.size(),
                align: tag.align(),
                stride: tag.size(),
                repr: EnumRepr::Bare { tag },
                variants: relative,
            };
        }

        let align = tag.align().max(payload_align);
        if self.recursive(ty) {
            return self.packed_enum(ty, args, variants, tag, align);
        }
        let start = At::place(tag.size(), payload_align);
        let payload = start.bytes();
        let size = align_up(payload.saturating_add(payload_size), align);
        let absolute = relative.map(|offsets| offsets.map(|o| o.shift(start)));
        EnumLayout {
            size,
            align,
            stride: size,
            repr: EnumRepr::Tagged {
                tag,
                payload,
                head: payload,
            },
            variants: absolute,
        }
    }

    /// A recursive enum's tagged layout: each variant's fields from the end of
    /// the tag, in ascending alignment, declaration order among equals.
    ///
    /// A recursive enum is the one whose values mostly live in heap blocks of
    /// their own, one per node, so its padding is paid once per node. Packing
    /// small fields into the tag's word is what brings a red-black tree's
    /// `Node(Color, Tree, Int, Bool, Tree)` from 48 bytes to 32, and its block
    /// from 64 to 48. Other enums keep [`Layouts::record`]'s declaration order
    /// behind a payload area at the payload's alignment.
    ///
    /// A field that fits in the tag's word goes there whole: one that would
    /// reach past the word starts at the next word instead, so no field
    /// crosses from the tag's word into the next, and `head` is where the
    /// packed ones end. `payload` is the lowest offset any field
    /// has, so the area every backend treats as the union of the variants
    /// still covers each of them.
    fn packed_enum(
        &mut self,
        ty: &Ty,
        args: &[Ty],
        variants: &types::Variants,
        tag: Scalar,
        align: u32,
    ) -> EnumLayout {
        let mut end = tag.size();
        let mut payload = u32::MAX;
        let mut head = 0;
        let offsets: Dense<VariantId, Dense<FieldId, At>> = variants.map(|variant| {
            let shapes: Vec<(u32, u32)> = variant
                .fields
                .iter()
                .map(|f| {
                    let field = types::substitute(&f.ty, args, None);
                    if self.boxes(ty, &field) || self.cycles.is_pointer_niche(&field) {
                        (POINTER, POINTER)
                    } else {
                        let l = self.compute(&field);
                        (l.size, l.align)
                    }
                })
                .collect();
            let mut order: Vec<(usize, (u32, u32))> = shapes.into_iter().enumerate().collect();
            order.sort_by_key(|&(_, (_, field_align))| field_align);
            let mut at = Vec::with_capacity(order.len());
            let mut used = tag.size();
            for (i, (size, field_align)) in order {
                let mut placed = At::place(used, field_align);
                if placed.bytes() < POINTER && placed.bytes().saturating_add(size) > POINTER {
                    placed = At::place(POINTER, field_align);
                }
                payload = payload.min(placed.bytes());
                used = placed.bytes().saturating_add(size);
                if placed.bytes() < POINTER {
                    head = head.max(used);
                }
                at.push((i, placed));
            }
            end = end.max(used);
            at.sort_by_key(|&(i, _)| i);
            at.into_iter().map(|(_, placed)| placed).collect()
        });
        let size = align_up(end, align);
        let payload = payload.min(size);
        EnumLayout {
            size,
            align,
            stride: size,
            repr: EnumRepr::Tagged {
                tag,
                payload,
                head: head.clamp(payload, size),
            },
            variants: offsets,
        }
    }

    /// The offset of a pointer inside `ty` that is never null, if there
    /// is one — the invariant the `Option<T>` niche spends.
    ///
    /// Two shapes carry one directly: a `Str`'s `ptr` (non-null even for the
    /// empty string, which points at a static) and a closure's `code`. `base`
    /// and `env` are nullable and so are not candidates. Structs and tuples
    /// are searched in declaration order, lowest offset wins, and a boxed
    /// field — the indirection in a recursive type — is a candidate too, which
    /// is what makes `Option<Box-shaped struct>` free.
    ///
    /// **A `[T]`'s `ptr` is not one, and the reason is a fact about the
    /// runtime rather than about the model.** An empty list has no payload to
    /// point at, and every producer of one says so with a null word:
    /// `list.empty` is two immediates in both backends, and
    /// `buri_rt_list_new(0, _)` answers a null block. So a `[T]` niche made
    /// `.Some(xs)` indistinguishable from `.None` whenever `xs` was empty —
    /// `Option<[Int]>` over `list.empty()` answered `.None`, and so did
    /// `queue.pop` at the moment it emptied a side, because a `Queue<T>` is
    /// two lists and the tuple it returns is niched on the first of them.
    /// `Str` is the shape that *does* hold: `BuriStr::empty` points at a
    /// one-byte static for exactly this reason, which is what the empty list
    /// has no counterpart of.
    ///
    /// An enum is not searched. Which of its pointers exist depends on the
    /// tag, so none of them is unconditionally there; general niche discovery
    /// is deferred.
    fn niche(&mut self, ty: &Ty) -> Option<Words> {
        let tables = self.tables;
        match ty.kind() {
            TyKind::Array(_) => None,
            TyKind::Fn(_, _) => Some(Words::nth(CLOSURE_CODE)),
            TyKind::Tuple(elements) => {
                let elements: &[Ty] = elements;
                self.niche_in(ty, elements)
            }
            TyKind::Ctx(..) => {
                let bindings = types::field_types(tables, ty);
                self.niche_in(ty, &bindings)
            }
            TyKind::Con(id, args) => match &tables.tycon(*id).def {
                TyDef::Prim(Prim::Str | Prim::Template) => Some(Words::nth(STR_PTR)),
                TyDef::Prim(_) | TyDef::Enum { .. } => None,
                TyDef::Struct { fields, .. } => {
                    let tys: Vec<Ty> = fields
                        .iter()
                        .map(|f| types::substitute(&f.ty, args, None))
                        .collect();
                    self.niche_in(ty, &tys)
                }
            },
            TyKind::Unit | TyKind::Var(_) | TyKind::Param(_) | TyKind::SelfTy | TyKind::Error => {
                None
            }
        }
    }

    /// A field that holds a pointer is word-aligned, so its offset is in
    /// words.
    fn niche_in(&mut self, owner: &Ty, fields: &[Ty]) -> Option<Words> {
        let offsets = self.compute(owner).fields.clone();
        for (field, offset) in fields.iter().zip(offsets.iter()) {
            if self.boxes(owner, field) {
                return offset.words();
            }
            if let Some(inner) = self.niche(field) {
                return offset.words().map(|o| o.plus(inner));
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // The `Allocator` cost model
    // -----------------------------------------------------------------------
    //
    // A *defined* charge, computed from the types, so that both backends and
    // both platforms charge the same number for the same program and a test
    // asserting one is not flaky. The rows that are zero are zero because the
    // language says so: a `Str` view has no `Allocator` bound (`str.buri:26-45`),
    // and SPEC 10.5 says fixed-size construction never requires `Allocator`.
    //
    // **Nothing in the compiler calls these, and that is not a reason to delete
    // them.** The table is named three times over — here, in
    // `platform/effect`'s source above the `Allocator` declaration, and in
    // `core/alloc`'s `strBytes`, `listBytes` and `closureBytes` — and a change
    // to any row is a breaking change to observable behaviour. The charge a
    // running program accounts for is `core/alloc`'s spelling; this one is the
    // model as the layout table computes it, and the tests below are what would
    // notice the two spellings parting company.

    /// `16 + n * stride(T)` for a `[T]` of `n` elements.
    pub fn charge_list(&mut self, element: &Ty, n: u64) -> u64 {
        let stride = u64::from(self.compute(element).stride);
        u64::from(HEADER_BYTES).saturating_add(n.saturating_mul(stride))
    }

    /// `16 + size(record(F))` for a closure environment of captures `F`. The
    /// environment is an ordinary record of the captured locals, so it is laid
    /// out like any other.
    pub fn charge_closure_env(&mut self, captures: &[Ty]) -> u64 {
        let (size, _, _) = self.record(None, captures);
        u64::from(HEADER_BYTES).saturating_add(u64::from(size))
    }

    /// A name for the drop and copy glue of a type: a hash of everything the
    /// glue reads, and nothing else.
    ///
    /// The glue walks a value by its layout, the types of its fields, and which
    /// fields are boxed. Two types that agree on all three, all the way down,
    /// get the same glue, so the backends emit it once per program under this
    /// name rather than once per unit. No `TyConId` goes in: a cached object
    /// from another program can define the same name, and it has to mean the
    /// same code there too.
    ///
    /// A recursive type reaches itself through a box. The walk back up is
    /// written as how many levels up it goes, so a subtree that points at
    /// nothing above it hashes the same wherever it appears, and is memoised.
    ///
    /// The key never depends on what this table was asked before: the stencil
    /// backend reuses one table per worker, and workers are dealt parts at random.
    pub fn glue_key(&mut self, ty: &Ty) -> Rc<str> {
        let mut out = String::new();
        self.write_glue_shape(ty, &mut Vec::new(), &mut Set::default(), &mut out);
        match self.glue_keys.get(ty) {
            Some(memo) => Rc::clone(&memo.key),
            // The root has nothing above it to point at, so it is always
            // memoised; the text itself is the answer that cannot be wrong.
            None => Rc::from(out.as_str()),
        }
    }

    /// Writes `ty`'s glue shape onto `out` and answers the shallowest entry of
    /// `path` it points back at, or `usize::MAX` if none, and whether the walk
    /// passed through a cycle, adding each type on one to `reach`.
    fn write_glue_shape(
        &mut self,
        ty: &Ty,
        path: &mut Vec<Ty>,
        reach: &mut Set<Ty>,
        out: &mut String,
    ) -> (usize, bool) {
        if let Some(k) = path.iter().position(|p| p == ty) {
            let _ = write!(out, "^{}", path.len().saturating_sub(k));
            return (k, true);
        }
        if let Some(memo) = self.glue_keys.get(ty) {
            let returns = memo
                .reach
                .as_ref()
                .is_some_and(|r| path.iter().any(|p| r.contains(p)));
            if !returns {
                out.push('#');
                out.push_str(&memo.key);
                let Some(seen) = &memo.reach else {
                    return (usize::MAX, false);
                };
                reach.extend(seen.iter().cloned());
                return (usize::MAX, true);
            }
        }
        let depth = path.len();
        path.push(*ty);
        let layout = self.shared(ty);
        // A niche's payload is a type, whose `Debug` spells its constructor by
        // id, and ids depend on what else the compilation holds. The payload
        // is walked below as its variant's field anyway.
        let mut inner = match &layout.repr {
            Repr::Enum {
                repr: EnumRepr::Niche { null_at, .. },
                variants,
            } => format!(
                "{} {} {} {:?} Niche({null_at:?}) {variants:?}",
                layout.size, layout.align, layout.stride, layout.fields
            ),
            _ => format!("{:?}", *layout),
        };
        let lists: Vec<Vec<Ty>> = match (&layout.repr, ty.kind()) {
            (Repr::List, TyKind::Array(elem)) => vec![vec![*elem]],
            (Repr::Aggregate, _) => vec![types::field_types(self.tables, ty)],
            (Repr::Enum { .. }, TyKind::Con(id, _)) => (0..self.tables.tycon(*id).variants().len())
                .map(|v| types::variant_types(self.tables, ty, v))
                .collect(),
            _ => Vec::new(),
        };
        let mut shallowest = usize::MAX;
        let mut cyclic = false;
        let mut mine = Set::default();
        for list in lists {
            inner.push('(');
            for f in list {
                if self.boxes(ty, &f) {
                    inner.push('*');
                }
                let (back, through) = self.write_glue_shape(&f, path, &mut mine, &mut inner);
                shallowest = shallowest.min(back);
                cyclic |= through;
                inner.push(',');
            }
            inner.push(')');
        }
        path.pop();
        if cyclic {
            mine.insert(*ty);
        }
        if shallowest >= depth {
            let digest = crate::build::sha256::hash_bytes(inner.as_bytes());
            let key: Rc<str> = Rc::from(digest.get(..32).unwrap_or(&digest));
            out.push('#');
            out.push_str(&key);
            let seen = cyclic.then(|| Rc::new(mine));
            if let Some(seen) = &seen {
                reach.extend(seen.iter().cloned());
            }
            self.glue_keys.insert(*ty, GlueKey { key, reach: seen });
            return (usize::MAX, cyclic);
        }
        reach.extend(mine);
        out.push('{');
        out.push_str(&inner);
        out.push('}');
        (shallowest, cyclic)
    }
}

// ---------------------------------------------------------------------------
// The small arithmetic
// ---------------------------------------------------------------------------

/// `16 + n` for a `Str` of `n` UTF-8 bytes.
pub fn charge_str(bytes: u64) -> u64 {
    u64::from(HEADER_BYTES).saturating_add(bytes)
}

/// A `Str` view — `slice`, `trim`, `splitOnce` — charges nothing, because the
/// language says so: none of them carries an `Allocator` bound. The same zero is
/// the charge for a fixed-size construction, which SPEC 10.5 says never
/// requires `Allocator` even where the implementation allocates.
pub const CHARGE_VIEW: u64 = 0;

/// `offset` rounded up to `align`, which is a power of two and at least 1.
///
/// Saturating rather than wrapping: a type whose layout overflows a `u32` does
/// not exist, and if one ever did, a size that stops growing is a build that
/// fails somewhere legible rather than a struct that wraps to a small one.
fn align_up(offset: u32, align: u32) -> u32 {
    match align.checked_sub(1) {
        Some(mask) => offset.saturating_add(mask) & !mask,
        None => offset,
    }
}

/// The smallest of `i8`/`i16`/`i32` that holds a discriminant for `count`
/// variants. Tags are `0..count`, so 256 variants fit in a byte.
fn tag_scalar(count: usize) -> Scalar {
    match count {
        0..=256 => Scalar::I8,
        257..=65536 => Scalar::I16,
        _ => Scalar::I32,
    }
}

fn scalar_of(p: Prim) -> Option<Scalar> {
    Some(match p {
        Prim::Bool => Scalar::Bool,
        Prim::I8 | Prim::U8 => Scalar::I8,
        Prim::I16 | Prim::U16 => Scalar::I16,
        // `Char` is a Unicode scalar value, not a code unit.
        Prim::I32 | Prim::U32 | Prim::Char => Scalar::I32,
        Prim::I64 | Prim::U64 => Scalar::I64,
        Prim::I128 | Prim::U128 => Scalar::I128,
        Prim::F32 => Scalar::F32,
        Prim::F64 => Scalar::F64,
        Prim::Str | Prim::Template => return None,
    })
}

/// Every type constructor `ty` mentions in a position that would be stored
/// *inline*.
///
/// A generic argument counts, because a `Pair<Rose>` stores its `Rose`s
/// inline. `[T]` and `fn(..) => T` do not, because neither consults `T`'s
/// layout — which is exactly why they are the two places a recursive type
/// terminates without a box.
fn inline_cons(ty: &Ty, out: &mut Vec<TyConId>) {
    match ty.kind() {
        TyKind::Con(id, args) => {
            out.push(*id);
            for arg in args.iter() {
                inline_cons(arg, out);
            }
        }
        TyKind::Tuple(elements) => {
            for element in elements.iter() {
                inline_cons(element, out);
            }
        }
        TyKind::Array(_) | TyKind::Fn(_, _) => {}
        TyKind::Unit
        | TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => {}
    }
}

fn inline_cons_skip_niche(ty: &Ty, pointer_niche: &Dense<TyConId, bool>, out: &mut Vec<TyConId>) {
    match ty.kind() {
        TyKind::Con(id, args) => {
            if *pointer_niche.get(*id) {
                return;
            }
            out.push(*id);
            for arg in args.iter() {
                inline_cons_skip_niche(arg, pointer_niche, out);
            }
        }
        TyKind::Tuple(elements) => {
            for element in elements.iter() {
                inline_cons_skip_niche(element, pointer_niche, out);
            }
        }
        TyKind::Array(_) | TyKind::Fn(_, _) => {}
        TyKind::Unit
        | TyKind::Var(_)
        | TyKind::Param(_)
        | TyKind::Ctx(..)
        | TyKind::SelfTy
        | TyKind::Error => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The debug renderer: one type's layout as text, so a change to the model
    /// is a visible diff rather than a number that moved in a backend.
    /// A `*` before an offset means the slot holds a pointer to the value
    /// rather than the value.
    impl Layouts<'_> {
        /// Several types, one block each, newline separated and with no trailing
        /// newline — the shape a golden test compares.
        fn describe_all(&mut self, tys: &[Ty]) -> String {
            let mut out = String::new();
            for (i, ty) in tys.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                self.write_description(&mut out, ty);
            }
            out
        }

        fn write_description(&mut self, out: &mut String, ty: &Ty) {
            let layout = self.of(*ty);
            let name = self.name(ty);
            // Writing to a `String` cannot fail; the result is discarded rather
            // than unwrapped so that no path here can panic.
            let _ = writeln!(
                out,
                "{name}: size {}, align {}, stride {}",
                layout.size, layout.align, layout.stride
            );
            match &layout.repr {
                Repr::Zero => out.push_str("  zero-sized\n"),
                Repr::Scalar(s) => {
                    let _ = writeln!(out, "  scalar {}", s.name());
                }
                Repr::Str | Repr::List | Repr::Closure | Repr::Aggregate => {
                    let kind = match &layout.repr {
                        Repr::Str => "str",
                        Repr::List => "list",
                        Repr::Closure => "closure",
                        _ => "aggregate",
                    };
                    let names = self.field_names(ty);
                    let slots = self.slots(ty);
                    let mut body = String::new();
                    for (i, offset) in layout.fields.iter().enumerate() {
                        if i > 0 {
                            body.push_str(", ");
                        }
                        let label = names.get(i).cloned().unwrap_or_else(|| i.to_string());
                        let boxed = if slots.get(i).copied().unwrap_or(false) {
                            "*"
                        } else {
                            ""
                        };
                        let _ = write!(body, "{label} {boxed}@{}", offset.bytes());
                    }
                    let _ = writeln!(out, "  {kind} {{ {body} }}");
                }
                Repr::Enum { repr, variants } => {
                    match repr {
                        EnumRepr::Bare { tag } => {
                            let _ = writeln!(out, "  enum bare tag {}", tag.name());
                        }
                        EnumRepr::Niche { null_at, .. } => {
                            let _ = writeln!(
                                out,
                                "  enum niche, .None is a null pointer @{}",
                                null_at.bytes()
                            );
                        }
                        EnumRepr::Tagged { tag, payload, .. } => {
                            let _ =
                                writeln!(out, "  enum tag {} @0, payload @{payload}", tag.name());
                        }
                        EnumRepr::PointerNiche {
                            empty_variant,
                            box_variant,
                            payload_size,
                            payload_align,
                        } => {
                            let _ = writeln!(
                                out,
                                "  enum pointer-niche, empty #{} is null, box #{} payload {payload_size}B (align {payload_align})",
                                empty_variant.index(),
                                box_variant.index(),
                            );
                        }
                    }
                    let names = self.variant_names(ty);
                    let boxed = self.variant_slots(ty);
                    for (i, offsets) in variants.iter().enumerate() {
                        let label = names.get(i).cloned().unwrap_or_else(|| i.to_string());
                        let empty: Vec<bool> = Vec::new();
                        let slots = boxed.get(i).unwrap_or(&empty);
                        let mut body = String::new();
                        for (f, offset) in offsets.iter().enumerate() {
                            if f > 0 {
                                body.push_str(", ");
                            }
                            let star = if slots.get(f).copied().unwrap_or(false) {
                                "*"
                            } else {
                                ""
                            };
                            let _ = write!(body, "{star}@{}", offset.bytes());
                        }
                        if offsets.is_empty() {
                            let _ = writeln!(out, "    .{label}");
                        } else {
                            let _ = writeln!(out, "    .{label}({body})");
                        }
                    }
                }
            }
            // The block ends with the last line rather than with a blank one.
            out.truncate(out.trim_end_matches('\n').len());
        }

        /// How a program would write the type. `Ty::Ctx` has no spelling — it is
        /// never written down (SPEC 11.3) — so it is named by what it binds, which
        /// is what a reader of a layout diff needs anyway.
        fn name(&self, ty: &Ty) -> String {
            match ty.kind() {
                TyKind::Ctx(id, _) => {
                    let names: Vec<&str> = self
                        .tables
                        .ctx_type(*id)
                        .bindings
                        .iter()
                        .map(|(t, _)| self.tables.trait_(*t).name.as_str())
                        .collect();
                    format!("context {{ {} }}", names.join(", "))
                }
                _ => types::show(self.tables, None, &[], ty),
            }
        }

        fn field_names(&self, ty: &Ty) -> Vec<String> {
            let tables = self.tables;
            match ty.kind() {
                TyKind::Array(_) => vec!["ptr".into(), "len".into()],
                TyKind::Fn(_, _) => vec!["code".into(), "env".into()],
                TyKind::Tuple(elements) => (0..elements.len()).map(|i| i.to_string()).collect(),
                TyKind::Ctx(id, _) => tables
                    .ctx_type(*id)
                    .bindings
                    .iter()
                    .map(|(t, _)| tables.trait_(*t).name.clone())
                    .collect(),
                TyKind::Con(id, _) => match &tables.tycon(*id).def {
                    TyDef::Prim(Prim::Str | Prim::Template) => {
                        vec!["base".into(), "ptr".into(), "len".into()]
                    }
                    TyDef::Struct { fields, form } => fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| {
                            if form.is_record() {
                                f.name.clone()
                            } else {
                                i.to_string()
                            }
                        })
                        .collect(),
                    TyDef::Prim(_) | TyDef::Enum { .. } => Vec::new(),
                },
                _ => Vec::new(),
            }
        }

        /// Which of a value's own fields are behind a pointer.
        fn slots(&self, ty: &Ty) -> Vec<bool> {
            let tables = self.tables;
            match ty.kind() {
                TyKind::Con(id, args) => match &tables.tycon(*id).def {
                    TyDef::Struct { fields, .. } => fields
                        .iter()
                        .map(|f| self.boxes(ty, &types::substitute(&f.ty, args, None)))
                        .collect(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            }
        }

        fn variant_names(&self, ty: &Ty) -> Vec<String> {
            match ty.head() {
                Some(con) => self
                    .tables
                    .tycon(con)
                    .variants()
                    .iter()
                    .map(|v| v.name.clone())
                    .collect(),
                None => Vec::new(),
            }
        }

        fn variant_slots(&self, ty: &Ty) -> Vec<Vec<bool>> {
            let TyKind::Con(id, args) = ty.kind() else {
                return Vec::new();
            };
            self.tables
                .tycon(*id)
                .variants()
                .iter()
                .map(|v| {
                    v.fields
                        .iter()
                        .map(|f| self.boxes(ty, &types::substitute(&f.ty, args, None)))
                        .collect()
                })
                .collect()
        }
    }

    use crate::compiler::semantics::types::{
        CtxType, CtxTypeId, FieldInfo, FieldList, GenericInfo, ModuleId, TraitId, TraitInfo, TyCon,
        VariantInfo,
    };
    use crate::diagnostics::Span;

    // -----------------------------------------------------------------------
    // Building tables by hand
    // -----------------------------------------------------------------------
    //
    // A `Tables` with the primitives registered and whatever declarations a
    // test needs. Building one by hand rather than compiling Buri source keeps
    // these tests about the layout rules: a shape that no program can spell —
    // an enum with 300 variants, a struct that recurses through a generic
    // wrapper — is one line here.

    fn tables() -> Tables {
        Tables::default()
    }

    /// A primitive, without borrowing the tables.
    fn p(prim: Prim) -> Ty {
        Ty::con(prim.con(), [])
    }

    fn generics(names: &[&str]) -> Vec<GenericInfo> {
        names
            .iter()
            .map(|n| GenericInfo {
                name: (*n).into(),
                bounds: Vec::new(),
                span: Span::NONE,
            })
            .collect()
    }

    fn field(name: &str, ty: &Ty) -> FieldInfo {
        FieldInfo {
            name: name.into(),
            ty: *ty,
            exported: true,
            span: Span::NONE,
        }
    }

    fn fields(named: &[(&str, Ty)]) -> FieldList {
        named.iter().map(|(n, t)| field(n, t)).collect()
    }

    /// A tuple-like variant: fields named by position, the way the checker
    /// names them.
    /// The offsets of one variant's fields, absolute.
    fn offsets_of(layout: &Layout, index: usize) -> &[At] {
        match &layout.repr {
            Repr::Enum { variants, .. } => &variants[index],
            other => panic!("expected an enum, got {other:?}"),
        }
    }

    fn variant(name: &str, tys: &[Ty]) -> VariantInfo {
        VariantInfo {
            name: name.into(),
            fields: tys
                .iter()
                .enumerate()
                .map(|(i, t)| field(&i.to_string(), t))
                .collect(),
            record: false,
            exported: true,
            span: Span::NONE,
            decl: buri_syntax::parsing::tree::Variant {
                name: buri_syntax::parsing::tree::Name::new(Span::NONE),
                payload: buri_syntax::parsing::tree::VariantPayload::None,
                span: Span::NONE,
                docs: Default::default(),
            },
        }
    }

    fn add_struct(
        t: &mut Tables,
        name: &str,
        generic_names: &[&str],
        named: &[(&str, Ty)],
    ) -> TyConId {
        t.add_tycon(TyCon {
            name: name.into(),
            module: ModuleId::PRIMITIVES,
            generics: generics(generic_names),
            def: TyDef::Struct {
                fields: fields(named),
                form: types::StructForm::Record,
            },
            exported: true,
            span: Span::NONE,
            cut_short: false,
            methods_cut_short: false,
            has_invariant: false,
        })
    }

    fn add_enum(
        t: &mut Tables,
        name: &str,
        generic_names: &[&str],
        variants: Vec<VariantInfo>,
    ) -> TyConId {
        t.add_tycon(TyCon {
            name: name.into(),
            module: ModuleId::PRIMITIVES,
            generics: generics(generic_names),
            def: TyDef::Enum {
                variants: variants.into_iter().collect(),
            },
            exported: true,
            span: Span::NONE,
            cut_short: false,
            methods_cut_short: false,
            has_invariant: false,
        })
    }

    /// A type constructor declared before its own definition, which is how a
    /// recursive one has to be built here: the definition mentions the id.
    fn declare(t: &mut Tables, name: &str, generic_names: &[&str]) -> TyConId {
        add_enum(t, name, generic_names, Vec::new())
    }

    fn define_enum(t: &mut Tables, con: TyConId, variants: Vec<VariantInfo>) {
        t.tycon_mut(con).def = TyDef::Enum {
            variants: variants.into_iter().collect(),
        };
    }

    /// `Option<T>`, in exactly the shape `Tables::is_option` recognises.
    fn add_option(t: &mut Tables) -> TyConId {
        add_enum(
            t,
            "Option",
            &["T"],
            vec![variant("Some", &[Ty::param(0)]), variant("None", &[])],
        )
    }

    fn con(id: TyConId) -> Ty {
        Ty::con(id, [])
    }

    fn at(id: TyConId, args: &[Ty]) -> Ty {
        Ty::con(id, args.to_vec())
    }

    fn add_trait(t: &mut Tables, name: &str) -> TraitId {
        t.add_trait(TraitInfo {
            name: name.into(),
            module: ModuleId::PRIMITIVES,
            generics: Vec::new(),
            methods: Default::default(),
            is_effect: true,
            exported: true,
            span: Span::NONE,
            cut_short: false,
        })
    }

    fn add_ctx(t: &mut Tables, bindings: Vec<(TraitId, Ty)>) -> CtxTypeId {
        t.add_ctx_type(CtxType {
            bindings: bindings.into_iter().collect(),
        })
    }

    // -----------------------------------------------------------------------
    // Scalars
    // -----------------------------------------------------------------------

    #[test]
    fn every_primitive_has_the_width_the_model_gives_it() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let expected = [
            (Prim::Bool, 1, 1, Scalar::Bool),
            (Prim::I8, 1, 1, Scalar::I8),
            (Prim::U8, 1, 1, Scalar::I8),
            (Prim::I16, 2, 2, Scalar::I16),
            (Prim::U16, 2, 2, Scalar::I16),
            (Prim::I32, 4, 4, Scalar::I32),
            (Prim::U32, 4, 4, Scalar::I32),
            (Prim::I64, 8, 8, Scalar::I64),
            (Prim::U64, 8, 8, Scalar::I64),
            (Prim::I128, 16, 16, Scalar::I128),
            (Prim::U128, 16, 16, Scalar::I128),
            (Prim::F32, 4, 4, Scalar::F32),
            (Prim::F64, 8, 8, Scalar::F64),
            // A Unicode scalar value, not a code unit.
            (Prim::Char, 4, 4, Scalar::I32),
        ];
        for (prim, size, align, scalar) in expected {
            let layout = l.of(p(prim));
            assert_eq!(layout.size, size, "{}", prim.name());
            assert_eq!(layout.align, align, "{}", prim.name());
            assert_eq!(layout.stride, size, "{}", prim.name());
            assert_eq!(layout.repr, Repr::Scalar(scalar), "{}", prim.name());
        }
    }

    /// Unsigned is the same bits and different operations, so it is the same
    /// layout.
    #[test]
    fn signedness_is_not_a_layout_question() {
        let t = tables();
        let mut l = Layouts::new(&t);
        for (a, b) in [
            (Prim::I8, Prim::U8),
            (Prim::I16, Prim::U16),
            (Prim::I32, Prim::U32),
            (Prim::I64, Prim::U64),
            (Prim::I128, Prim::U128),
        ] {
            assert_eq!(l.of(p(a)), l.of(p(b)));
        }
    }

    #[test]
    fn unit_is_nothing() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let layout = l.of(Ty::UNIT);
        assert!(layout.is_zero_sized());
        assert_eq!(layout.align, 1);
        assert_eq!(layout.repr, Repr::Zero);
    }

    // -----------------------------------------------------------------------
    // Str and [T]
    // -----------------------------------------------------------------------

    #[test]
    fn a_string_is_a_base_a_pointer_and_a_length() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let layout = l.of(p(Prim::Str));
        assert_eq!(layout.size, 24);
        assert_eq!(layout.align, 8);
        assert_eq!(layout.fields.as_slice(), vec![0, 8, 16]);
        assert_eq!(layout.repr, Repr::Str);
        assert_eq!(layout.fields.as_slice()[STR_BASE], 0);
        assert_eq!(layout.fields.as_slice()[STR_PTR], 8);
        assert_eq!(layout.fields.as_slice()[STR_LEN], 16);
    }

    /// `Template` is `Str`; there is no `Template` value at run time on either
    /// backend.
    #[test]
    fn a_template_is_a_string() {
        let t = tables();
        let mut l = Layouts::new(&t);
        assert_eq!(l.of(p(Prim::Template)), l.of(p(Prim::Str)));
    }

    #[test]
    fn the_ascii_flag_is_the_top_bit_of_the_length() {
        assert_eq!(STR_ASCII_FLAG, 1 << 63);
        assert_eq!(STR_LEN_MASK, u64::MAX >> 1);
        // Strings are capped at 2^63 - 1 bytes, which is not a cap.
        assert_eq!(STR_LEN_MASK, (1u64 << 63) - 1);
        assert_eq!(STR_ASCII_FLAG & STR_LEN_MASK, 0);
    }

    /// The reserved multi-threaded bit is the top bit of `cap`, and masking is
    /// the identity on every capacity a block can actually have.
    #[test]
    fn the_shared_flag_is_the_top_bit_of_the_capacity() {
        assert_eq!(CAP_SHARED_FLAG, 1 << 63);
        assert_eq!(CAP_ARENA_FLAG, 1 << 62);
        assert_eq!(CAP_SETTLED_FLAG, 1 << 61);
        assert_eq!(CAP_MASK, u64::MAX >> 3);
        assert_eq!(CAP_SHARED_FLAG & CAP_MASK, 0);
        assert_eq!(CAP_ARENA_FLAG & CAP_MASK, 0);
        assert_eq!(CAP_SETTLED_FLAG & CAP_MASK, 0);
        assert_eq!(CAP_SHARED_FLAG & CAP_ARENA_FLAG, 0);
        // The three boundaries a reader has to survive: an empty block, the
        // largest capacity the low 63 bits can spell, and the same capacity
        // with the flag on.
        for cap in [0u64, 1, 64, CAP_MASK] {
            assert_eq!(cap & CAP_MASK, cap);
            assert_eq!((cap | CAP_SHARED_FLAG) & CAP_MASK, cap);
            assert_eq!((cap | CAP_ARENA_FLAG) & CAP_MASK, cap);
            assert_eq!((cap | CAP_SHARED_FLAG | CAP_ARENA_FLAG) & CAP_MASK, cap);
            assert_eq!((cap | CAP_SHARED_FLAG | CAP_SETTLED_FLAG) & CAP_MASK, cap);
        }
        // It is a different bit from the one `Str::len` already spends, but the
        // same bit position — the precedent, not a collision: the two words are
        // eight bytes apart.
        assert_eq!(CAP_SHARED_FLAG, STR_ASCII_FLAG);
    }

    #[test]
    fn a_list_is_a_pointer_and_a_length_whatever_it_holds() {
        let t = tables();
        let mut l = Layouts::new(&t);
        for element in [Ty::UNIT, p(Prim::I8), p(Prim::Str), p(Prim::I128)] {
            let layout = l.of(Ty::array(element));
            assert_eq!(layout.size, 16);
            assert_eq!(layout.align, 8);
            assert_eq!(layout.fields.as_slice(), vec![0, 8]);
            assert_eq!(layout.fields.as_slice()[LIST_PTR], 0);
            assert_eq!(layout.fields.as_slice()[LIST_LEN], 8);
            assert_eq!(layout.repr, Repr::List);
        }
    }

    #[test]
    fn the_heap_header_is_sixteen_bytes_behind_the_payload() {
        assert_eq!(HEADER_BYTES, 16);
        assert_eq!(HEADER_RC_OFFSET, -16);
        assert_eq!(HEADER_CAP_OFFSET, -8);
        assert_eq!(IMMORTAL, u64::MAX);
        // Which is what keeps every payload 16-byte aligned, for `core/simd`.
        assert_eq!(HEADER_BYTES % 16, 0);
    }

    // -----------------------------------------------------------------------
    // Tuples and structs
    // -----------------------------------------------------------------------

    #[test]
    fn fields_are_in_declaration_order_with_c_padding() {
        let mut t = tables();
        let s = add_struct(
            &mut t,
            "Padded",
            &[],
            &[
                ("a", p(Prim::Bool)),
                ("b", p(Prim::I64)),
                ("c", p(Prim::Bool)),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(s));
        // Nothing is reordered, so the two booleans do not share a word.
        assert_eq!(layout.fields.as_slice(), vec![0, 8, 16]);
        assert_eq!(layout.size, 24);
        assert_eq!(layout.align, 8);
        assert_eq!(layout.stride, 24);
    }

    #[test]
    fn a_nested_struct_pads_to_its_own_alignment() {
        let mut t = tables();
        let inner = add_struct(
            &mut t,
            "Inner",
            &[],
            &[("a", p(Prim::I16)), ("b", p(Prim::I8))],
        );
        let outer = add_struct(
            &mut t,
            "Outer",
            &[],
            &[("x", p(Prim::Bool)), ("y", con(inner)), ("z", p(Prim::I32))],
        );
        let mut l = Layouts::new(&t);
        let i = l.of(con(inner));
        assert_eq!(i.fields.as_slice(), vec![0, 2]);
        assert_eq!((i.size, i.align), (4, 2));
        let o = l.of(con(outer));
        assert_eq!(o.fields.as_slice(), vec![0, 2, 8]);
        assert_eq!((o.size, o.align), (12, 4));
    }

    #[test]
    fn a_struct_with_no_fields_is_zero_sized() {
        let mut t = tables();
        let host = add_struct(&mut t, "HostFileSystem", &[], &[]);
        let mut l = Layouts::new(&t);
        assert!(l.zero_sized(&con(host)));
        assert_eq!(l.of(con(host)).repr, Repr::Zero);
    }

    #[test]
    fn a_zero_sized_field_takes_no_room_and_moves_nothing() {
        let mut t = tables();
        let empty = add_struct(&mut t, "Empty", &[], &[]);
        let s = add_struct(
            &mut t,
            "Holder",
            &[],
            &[("a", p(Prim::I32)), ("e", con(empty)), ("b", p(Prim::I32))],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(s));
        assert_eq!(layout.fields.as_slice(), vec![0, 4, 4]);
        assert_eq!(layout.size, 8);
    }

    #[test]
    fn a_tuple_is_a_struct_without_a_name() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let layout = l.of(Ty::tuple([p(Prim::Str), p(Prim::Bool)]));
        assert_eq!(layout.fields.as_slice(), vec![0, 24]);
        assert_eq!((layout.size, layout.align), (32, 8));
    }

    /// Whatever it was built out of, a value of no bytes is a value of no
    /// bytes: one predicate drops all of them from a signature.
    #[test]
    fn everything_empty_is_the_same_kind_of_empty() {
        let mut t = tables();
        let empty = add_struct(&mut t, "Empty", &[], &[]);
        let mut l = Layouts::new(&t);
        for ty in [Ty::UNIT, Ty::tuple([]), Ty::tuple([Ty::UNIT]), con(empty)] {
            let layout = l.of(ty);
            assert!(layout.is_zero_sized(), "{ty:?}");
            assert_eq!(layout.repr, Repr::Zero, "{ty:?}");
            assert_eq!(layout.align, 1, "{ty:?}");
        }
    }

    /// A generic struct is laid out at its arguments, not at its parameters.
    #[test]
    fn a_generic_struct_is_laid_out_after_substitution() {
        let mut t = tables();
        let pair = add_struct(
            &mut t,
            "Pair",
            &["T"],
            &[("a", Ty::param(0)), ("b", Ty::param(0))],
        );
        let mut l = Layouts::new(&t);
        assert_eq!(l.of(at(pair, &[p(Prim::I8)])).size, 2);
        assert_eq!(l.of(at(pair, &[p(Prim::I64)])).size, 16);
        assert_eq!(l.of(at(pair, &[p(Prim::Str)])).size, 48);
    }

    // -----------------------------------------------------------------------
    // The four enum shapes
    // -----------------------------------------------------------------------

    #[test]
    fn a_payload_free_enum_is_a_bare_integer() {
        let mut t = tables();
        let order = add_enum(
            &mut t,
            "Order",
            &[],
            vec![
                variant("Less", &[]),
                variant("Equal", &[]),
                variant("Greater", &[]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(order));
        assert_eq!((layout.size, layout.align, layout.stride), (1, 1, 1));
        match layout.repr {
            Repr::Enum {
                repr: EnumRepr::Bare { tag },
                ref variants,
            } => {
                assert_eq!(tag, Scalar::I8);
                assert_eq!(variants.len(), 3);
                assert!(variants.iter().all(Vec::is_empty));
            }
            other => panic!("expected a bare tag, got {other:?}"),
        }
    }

    #[test]
    fn a_tagged_enum_puts_the_payload_after_the_tag() {
        let mut t = tables();
        let shape = add_enum(
            &mut t,
            "Shape",
            &[],
            vec![
                variant("Empty", &[]),
                variant("Circle", &[p(Prim::F64)]),
                variant("Rect", &[p(Prim::F64), p(Prim::F64)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(shape));
        assert_eq!((layout.size, layout.align), (24, 8));
        match layout.repr {
            Repr::Enum {
                repr: EnumRepr::Tagged { tag, payload, .. },
                ref variants,
            } => {
                assert_eq!(tag, Scalar::I8);
                assert_eq!(payload, 8);
                // Absolute offsets, and each variant is laid out on its own.
                assert_eq!(variants, &vec![vec![], vec![8], vec![8, 16]]);
            }
            other => panic!("expected a tag, got {other:?}"),
        }
        assert_eq!(offsets_of(&layout, 2), &[8, 16]);
    }

    /// The payload area is the union at the widest alignment, and a narrow
    /// variant does not shrink it.
    #[test]
    fn the_payload_area_is_the_widest_variant() {
        let mut t = tables();
        let e = add_enum(
            &mut t,
            "Mixed",
            &[],
            vec![
                variant("Small", &[p(Prim::I8)]),
                variant("Big", &[p(Prim::Str)]),
                variant("Wide", &[p(Prim::I128)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(e));
        // `I128` aligns the payload to 16, and `Str` is the widest at 24.
        assert_eq!((layout.size, layout.align), (48, 16));
        assert_eq!(offsets_of(&layout, 0), &[16]);
        assert_eq!(offsets_of(&layout, 1), &[16]);
        assert_eq!(offsets_of(&layout, 2), &[16]);
    }

    #[test]
    fn the_tag_widens_with_the_variant_count() {
        assert_eq!(tag_scalar(1), Scalar::I8);
        assert_eq!(tag_scalar(256), Scalar::I8);
        assert_eq!(tag_scalar(257), Scalar::I16);
        assert_eq!(tag_scalar(65536), Scalar::I16);
        assert_eq!(tag_scalar(65537), Scalar::I32);
    }

    #[test]
    fn a_wide_enum_pays_for_its_tag_in_a_wider_word() {
        let mut t = tables();
        let variants: Vec<VariantInfo> = (0..300)
            .map(|i| variant(&format!("V{i}"), &[p(Prim::I64)]))
            .collect();
        let wide = add_enum(&mut t, "Wide", &[], variants);
        let mut l = Layouts::new(&t);
        match l.of(con(wide)).repr {
            Repr::Enum {
                repr: EnumRepr::Tagged { tag, payload, .. },
                ..
            } => {
                assert_eq!(tag, Scalar::I16);
                assert_eq!(payload, 8);
            }
            other => panic!("expected a tag, got {other:?}"),
        }
    }

    #[test]
    fn option_of_a_string_is_the_string_with_a_null_pointer() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let layout = l.of(at(option, &[p(Prim::Str)]));
        // Exactly a `Str`: the niche costs nothing.
        assert_eq!((layout.size, layout.align, layout.stride), (24, 8, 24));
        match layout.repr {
            // `base` is null for a literal, so the niche has to be `ptr`.
            Repr::Enum {
                repr: EnumRepr::Niche { null_at, .. },
                ref variants,
            } => {
                assert_eq!(null_at, 8);
                assert_eq!(variants, &vec![vec![0], vec![]]);
            }
            other => panic!("expected a niche, got {other:?}"),
        }
    }

    /// A list pointer is null when the list is empty, so it is a tag and not a
    /// niche: `.Some(list.empty())` and `.None` would otherwise be the same
    /// two words.
    #[test]
    fn option_of_a_list_is_tagged_because_an_empty_list_is_a_null_pointer() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let layout = l.of(at(option, &[Ty::array(p(Prim::I64))]));
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Tagged { .. },
                ..
            }
        ));
    }

    /// And a type that *holds* a list niches past it, on the next pointer that
    /// really is unconditional — which is what keeps `Option<(Str, [Int])>`
    /// free.
    #[test]
    fn a_niche_search_steps_over_a_list_and_takes_the_string() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let pair = Ty::tuple([Ty::array(p(Prim::I64)), p(Prim::Str)]);
        let layout = l.of(at(option, &[pair]));
        match layout.repr {
            Repr::Enum {
                repr: EnumRepr::Niche { null_at, .. },
                ..
            } => {
                // 16 bytes of `[Int]`, then the `Str`'s `ptr` at its offset 8.
                assert_eq!(null_at, 24);
            }
            other => panic!("expected a niche, got {other:?}"),
        }
    }

    #[test]
    fn option_of_a_closure_niches_on_the_code_pointer() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let f = Ty::func([p(Prim::I64)], p(Prim::Bool));
        let layout = l.of(at(option, &[f]));
        assert_eq!(layout.size, 16);
        // `env` is null when nothing was captured, so it cannot be the niche.
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Niche {
                    null_at: Words::ZERO,
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn option_of_a_box_shaped_struct_niches_on_the_pointer_inside_it() {
        let mut t = tables();
        let option = add_option(&mut t);
        let boxy = add_struct(
            &mut t,
            "Boxy",
            &[],
            &[("n", p(Prim::I64)), ("s", p(Prim::Str))],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(at(option, &[con(boxy)]));
        // The struct is `{ i64 @0, Str @8 }`, so the `Str`'s `ptr` is at 16.
        assert_eq!(layout.size, 32);
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Niche { null_at, .. },
                ..
            } if null_at == 16
        ));
    }

    #[test]
    fn option_of_something_with_no_pointer_gets_a_tag() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let layout = l.of(at(option, &[p(Prim::I64)]));
        assert_eq!((layout.size, layout.align), (16, 8));
        match layout.repr {
            Repr::Enum {
                repr: EnumRepr::Tagged { tag, payload, .. },
                ref variants,
            } => {
                assert_eq!(tag, Scalar::I8);
                assert_eq!(payload, 8);
                assert_eq!(variants, &vec![vec![8], vec![]]);
            }
            other => panic!("expected a tag, got {other:?}"),
        }
    }

    /// `Option<()>` has a field, so it is not payload-*free*, but its payload
    /// area is empty, which is the same statement in bytes.
    #[test]
    fn option_of_unit_is_a_bare_tag() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let layout = l.of(at(option, &[Ty::UNIT]));
        assert_eq!(layout.size, 1);
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Bare { .. },
                ..
            }
        ));
        // The field is still a field, at an offset that costs nothing.
        assert_eq!(offsets_of(&layout, 0), &[0]);
        assert!(offsets_of(&layout, 1).is_empty());
    }

    /// `Some(None)` and `None` collide on JavaScript and do not collide
    /// natively.
    #[test]
    fn option_of_option_gets_a_real_tag() {
        let mut t = tables();
        let option = add_option(&mut t);
        let mut l = Layouts::new(&t);
        let inner = at(option, &[p(Prim::Str)]);
        let outer = at(option, std::slice::from_ref(&inner));
        // The inner one still gets its niche.
        assert!(matches!(
            l.of(inner).repr,
            Repr::Enum {
                repr: EnumRepr::Niche { .. },
                ..
            }
        ));
        let layout = l.of(outer);
        assert_eq!((layout.size, layout.align), (32, 8));
        match layout.repr {
            Repr::Enum {
                repr: EnumRepr::Tagged { tag, payload, .. },
                ref variants,
            } => {
                assert_eq!(tag, Scalar::I8);
                assert_eq!(payload, 8);
                assert_eq!(variants, &vec![vec![8], vec![]]);
            }
            other => panic!("expected a tag, got {other:?}"),
        }
    }

    #[test]
    fn a_result_gets_a_tag_because_both_arms_carry_a_payload() {
        let mut t = tables();
        let result = add_enum(
            &mut t,
            "Result",
            &["T", "E"],
            vec![
                variant("Ok", &[Ty::param(0)]),
                variant("Err", &[Ty::param(1)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(at(result, &[Ty::UNIT, p(Prim::Str)]));
        assert_eq!((layout.size, layout.align), (32, 8));
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Tagged { payload: 8, .. },
                ..
            }
        ));
    }

    // -----------------------------------------------------------------------
    // Closures
    // -----------------------------------------------------------------------

    #[test]
    fn a_closure_is_a_code_pointer_and_an_environment() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let layout = l.of(Ty::func([p(Prim::I64)], p(Prim::Str)));
        assert_eq!((layout.size, layout.align), (16, 8));
        assert_eq!(layout.fields.as_slice(), vec![0, 8]);
        assert_eq!(layout.fields.as_slice()[CLOSURE_CODE], 0);
        assert_eq!(layout.fields.as_slice()[CLOSURE_ENV], 8);
        assert_eq!(layout.repr, Repr::Closure);
    }

    /// A closure is the second place a type stops recursing: the environment
    /// is a separate record, so the signature never reaches the layout.
    #[test]
    fn a_closure_does_not_consult_its_signature_for_a_layout() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let a = l.of(Ty::func([], Ty::UNIT));
        let b = l.of(Ty::func(vec![p(Prim::I128); 8], p(Prim::Str)));
        assert_eq!(a, b);
    }

    /// The environment is an ordinary record of the captured locals, so it is
    /// laid out and charged like any other record.
    #[test]
    fn a_closure_environment_is_an_ordinary_record() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let env = Ty::tuple([p(Prim::Bool), p(Prim::Str)]);
        let layout = l.of(env);
        assert_eq!(layout.fields.as_slice(), vec![0, 8]);
        assert_eq!(layout.size, 32);
    }

    // -----------------------------------------------------------------------
    // Contexts
    // -----------------------------------------------------------------------

    #[test]
    fn a_context_of_zero_sized_implementations_is_zero_sized() {
        let mut t = tables();
        let alloc = add_trait(&mut t, "Allocator");
        let stdout = add_trait(&mut t, "Stdout");
        let host_alloc = add_struct(&mut t, "HostAllocator", &[], &[]);
        let host_stdout = add_struct(&mut t, "HostStdout", &[], &[]);
        let ctx = add_ctx(
            &mut t,
            vec![(alloc, con(host_alloc)), (stdout, con(host_stdout))],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(Ty::ctx(ctx));
        assert!(layout.is_zero_sized());
        assert_eq!(layout.repr, Repr::Zero);
        // Which is what drops `ctx` from every signature in the program.
        assert!(l.zero_sized(&Ty::ctx(ctx)));
    }

    #[test]
    fn a_context_that_holds_state_is_a_record_of_exactly_that() {
        let mut t = tables();
        let alloc = add_trait(&mut t, "Allocator");
        let stdout = add_trait(&mut t, "Stdout");
        // A `FixedBuffer` holds a budget and a total; `HostStdout` holds
        // nothing, and costs nothing even beside one that does.
        let buffer = add_struct(
            &mut t,
            "FixedBuffer",
            &[],
            &[("budget", p(Prim::I64)), ("used", p(Prim::I64))],
        );
        let host_stdout = add_struct(&mut t, "HostStdout", &[], &[]);
        let ctx = add_ctx(
            &mut t,
            vec![(alloc, con(buffer)), (stdout, con(host_stdout))],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(Ty::ctx(ctx));
        assert_eq!((layout.size, layout.align), (16, 8));
        // One offset per binding, in binding order, including the one that
        // occupies nothing.
        assert_eq!(layout.fields.as_slice(), vec![0, 16]);
        assert!(!l.zero_sized(&Ty::ctx(ctx)));
    }

    // -----------------------------------------------------------------------
    // Recursive types
    // -----------------------------------------------------------------------

    /// `enum Tree<T> { Leaf, Node(Tree<T>, T, Tree<T>) }` — a two-variant
    /// recursive enum gets `EnumRepr::PointerNiche`: one pointer inline, null
    /// for `.Leaf`, and a heap block holding the `.Node` fields directly.
    #[test]
    fn a_recursive_enum_is_cut_by_a_pointer() {
        let mut t = tables();
        let tree = declare(&mut t, "Tree", &["T"]);
        let self_ty = at(tree, &[Ty::param(0)]);
        define_enum(
            &mut t,
            tree,
            vec![
                variant("Leaf", &[]),
                variant("Node", &[self_ty, Ty::param(0), self_ty]),
            ],
        );
        let mut l = Layouts::new(&t);
        let ty = at(tree, &[p(Prim::I64)]);
        let layout = l.of(ty);
        assert_eq!((layout.size, layout.align), (8, 8));
        assert_eq!(offsets_of(&layout, 1), &[0, 8, 16]);
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::PointerNiche {
                    empty_variant,
                    box_variant,
                    payload_size: 24,
                    payload_align: 8,
                },
                ..
            } if empty_variant.index() == 0 && box_variant.index() == 1
        ));
        assert!(!l.boxes(&ty, &ty));
        assert!(!l.boxes(&ty, &p(Prim::I64)));
    }

    /// A red-black tree's `Node(Color, Tree, Int, Bool, Tree)` uses
    /// `PointerNiche` with ascending-alignment payload packing (32B payload,
    /// 8B inline), while a 3+-variant recursive enum still packs small fields
    /// beside its tag.
    #[test]
    fn a_recursive_enum_packs_small_fields_beside_the_tag() {
        let mut t = tables();
        let color = add_enum(
            &mut t,
            "Color",
            &[],
            vec![variant("Red", &[]), variant("Black", &[])],
        );
        let tree = declare(&mut t, "Tree", &[]);
        let self_ty = con(tree);
        define_enum(
            &mut t,
            tree,
            vec![
                variant("Leaf", &[]),
                variant(
                    "Node",
                    &[con(color), self_ty, p(Prim::I64), p(Prim::Bool), self_ty],
                ),
                variant("Stub", &[p(Prim::I64)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(self_ty);
        assert_eq!((layout.size, layout.align), (32, 8));
        assert_eq!(offsets_of(&layout, 1), &[1, 8, 16, 2, 24]);
        let Repr::Enum { repr, .. } = &layout.repr else {
            panic!("{layout:?}");
        };
        assert_eq!(
            repr,
            &EnumRepr::Tagged {
                tag: Scalar::I8,
                payload: 1,
                head: 3
            }
        );
        assert!(l.boxes(&self_ty, &self_ty));

        // And the two-variant red-black tree gets PointerNiche with 32B payload.
        let mut t2 = tables();
        let color2 = add_enum(
            &mut t2,
            "Color",
            &[],
            vec![variant("Red", &[]), variant("Black", &[])],
        );
        let rb = declare(&mut t2, "RbTree", &[]);
        let rb_ty = con(rb);
        define_enum(
            &mut t2,
            rb,
            vec![
                variant("Leaf", &[]),
                variant(
                    "Node",
                    &[con(color2), rb_ty, p(Prim::I64), p(Prim::Bool), rb_ty],
                ),
            ],
        );
        let mut l2 = Layouts::new(&t2);
        let rbl = l2.of(rb_ty);
        assert_eq!((rbl.size, rbl.align), (8, 8));
        assert!(matches!(
            rbl.repr,
            Repr::Enum {
                repr: EnumRepr::PointerNiche {
                    payload_size: 32,
                    payload_align: 8,
                    ..
                },
                ..
            }
        ));
        assert_eq!(offsets_of(&rbl, 1), &[0, 8, 16, 1, 24]);
    }

    /// A field that would reach past the tag's word starts at the next word,
    /// so no field crosses from it into the next.
    #[test]
    fn a_packed_field_too_wide_for_the_tags_word_starts_the_next() {
        let mut t = tables();
        let pair = add_struct(
            &mut t,
            "Pair",
            &[],
            &[("a", p(Prim::I32)), ("b", p(Prim::I32))],
        );
        let tree = declare(&mut t, "Tree", &[]);
        let self_ty = con(tree);
        define_enum(
            &mut t,
            tree,
            vec![
                variant("Leaf", &[]),
                variant("Node", &[con(pair), self_ty, p(Prim::Bool)]),
                variant("Empty2", &[]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(self_ty);
        assert_eq!((layout.size, layout.align), (24, 8));
        let Repr::Enum { repr, .. } = &layout.repr else {
            panic!("{layout:?}");
        };
        assert_eq!(
            repr,
            &EnumRepr::Tagged {
                tag: Scalar::I8,
                payload: 1,
                head: 2
            }
        );
        let at: Vec<u32> = offsets_of(&layout, 1).iter().map(|a| a.bytes()).collect();
        assert_eq!(at, [8, 16, 1]);
    }

    /// The answer does not depend on which of a mutually recursive pair was
    /// asked for first, which is the property that makes a memo table safe.
    #[test]
    fn the_boxes_do_not_move_with_the_order_of_the_questions() {
        fn build() -> (Tables, TyConId, TyConId) {
            let mut t = tables();
            let a = declare(&mut t, "A", &[]);
            let b = declare(&mut t, "B", &[]);
            define_enum(
                &mut t,
                a,
                vec![variant("A0", &[]), variant("A1", &[con(b)])],
            );
            define_enum(
                &mut t,
                b,
                vec![variant("B0", &[]), variant("B1", &[con(a)])],
            );
            (t, a, b)
        }
        let (t1, a1, b1) = build();
        let mut first = Layouts::new(&t1);
        let a_first = (first.of(con(a1)), first.of(con(b1)));
        let (t2, a2, b2) = build();
        let mut second = Layouts::new(&t2);
        // The other order, on a fresh table.
        let b_first = (second.of(con(b2)), second.of(con(a2)));
        assert_eq!(a_first.0, b_first.1);
        assert_eq!(a_first.1, b_first.0);
    }

    /// `Doc` and `Entry` reach each other, so each one's walk passes through
    /// the other; the order they are asked in must not change either key.
    #[test]
    fn a_glue_key_does_not_move_with_the_order_of_the_questions() {
        let mut t = tables();
        let doc = declare(&mut t, "Doc", &[]);
        let entry = add_struct(
            &mut t,
            "Entry",
            &[],
            &[("key", p(Prim::Str)), ("value", con(doc))],
        );
        define_enum(
            &mut t,
            doc,
            vec![
                variant("Null", &[]),
                variant("Arr", &[Ty::array(con(doc))]),
                variant("Obj", &[Ty::array(con(entry))]),
            ],
        );
        let entries = Ty::array(con(entry));
        let tys = [con(doc), con(entry), entries];
        let fresh: Vec<Rc<str>> = tys.iter().map(|ty| Layouts::new(&t).glue_key(ty)).collect();
        for first in &tys {
            let mut l = Layouts::new(&t);
            l.glue_key(first);
            for (ty, alone) in tys.iter().zip(&fresh) {
                assert_eq!(&l.glue_key(ty), alone, "{ty:?} asked after {first:?}");
            }
        }
    }

    /// `enum Json { .., Array([Json]), Object([(Str, Json)]) }` —
    /// `core/json`'s own shape. A list is already an indirection, so nothing
    /// is boxed and the recursion still terminates.
    #[test]
    fn recursion_through_a_list_needs_no_box() {
        let mut t = tables();
        let json = declare(&mut t, "Json", &[]);
        let self_ty = con(json);
        define_enum(
            &mut t,
            json,
            vec![
                variant("Null", &[]),
                variant("Bool", &[p(Prim::Bool)]),
                variant("Num", &[p(Prim::F64)]),
                variant("Str", &[p(Prim::Str)]),
                variant("Array", &[Ty::array(self_ty)]),
                variant("Object", &[Ty::array(Ty::tuple([p(Prim::Str), self_ty]))]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(json));
        // The widest payload is the 24-byte `Str`, at 8.
        assert_eq!((layout.size, layout.align), (32, 8));
        assert!(!l.boxes(&con(json), &Ty::array(con(json))));
        // And the element of that list is an ordinary `Json`, inline inside
        // the array's one allocation.
        assert_eq!(
            l.of(Ty::tuple([p(Prim::Str), con(json)])).fields.as_slice(),
            vec![0, 24]
        );
    }

    #[test]
    fn mutual_recursion_boxes_both_edges() {
        let mut t = tables();
        let a = add_struct(&mut t, "A", &[], &[]);
        let b = add_enum(
            &mut t,
            "B",
            &[],
            vec![
                variant("Stop", &[]),
                variant("Go", &[con(a)]),
                variant("Other", &[p(Prim::I64)]),
            ],
        );
        t.tycon_mut(a).def = TyDef::Struct {
            fields: fields(&[("n", p(Prim::I64)), ("b", con(b))]),
            form: types::StructForm::Record,
        };
        let mut l = Layouts::new(&t);
        let la = l.of(con(a));
        assert_eq!(la.fields.as_slice(), vec![0, 8]);
        assert_eq!((la.size, la.align), (16, 8));
        assert!(l.boxes(&con(a), &con(b)));
        assert!(l.boxes(&con(b), &con(a)));
        // And `B` is a tag plus the pointer that cuts the other edge.
        let lb = l.of(con(b));
        assert_eq!((lb.size, lb.align), (16, 8));
        assert_eq!(offsets_of(&lb, 1), &[8]);
    }

    /// A recursive type reached through a generic wrapper: the wrapper is not
    /// in the group, so the box goes on the field that names the cycle.
    #[test]
    fn recursion_through_a_generic_wrapper_terminates() {
        let mut t = tables();
        let pair = add_struct(
            &mut t,
            "Pair",
            &["T"],
            &[("a", Ty::param(0)), ("b", Ty::param(0))],
        );
        let node = declare(&mut t, "Node", &[]);
        define_enum(
            &mut t,
            node,
            vec![
                variant("Tip", &[]),
                variant("Fork", &[at(pair, &[con(node)])]),
                variant("Single", &[p(Prim::I64)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(node));
        // tag, then a pointer to the pair.
        assert_eq!((layout.size, layout.align), (16, 8));
        assert_eq!(offsets_of(&layout, 1), &[8]);
        // The pair itself holds two `Node`s inline, each of them 16 bytes.
        assert_eq!(l.of(at(pair, &[con(node)])).size, 32);
    }

    /// A recursive type through a tuple: the tuple is boxed whole, by the
    /// field that holds it.
    #[test]
    fn recursion_through_a_tuple_boxes_the_tuple() {
        let mut t = tables();
        let e = declare(&mut t, "E", &[]);
        define_enum(
            &mut t,
            e,
            vec![
                variant("Stop", &[]),
                variant("Go", &[Ty::tuple([p(Prim::I64), con(e)])]),
                variant("Alt", &[p(Prim::I64)]),
            ],
        );
        let mut l = Layouts::new(&t);
        let layout = l.of(con(e));
        assert_eq!((layout.size, layout.align), (16, 8));
        assert!(l.boxes(&con(e), &Ty::tuple([p(Prim::I64), con(e)])));
        // The tuple behind that pointer holds the `E` inline.
        assert_eq!(
            l.of(Ty::tuple([p(Prim::I64), con(e)])).fields.as_slice(),
            vec![0, 8]
        );
    }

    /// One constructor inside itself at smaller arguments is not a cycle, and
    /// boxing it would be a pointer for nothing.
    #[test]
    fn a_nested_instantiation_of_one_constructor_is_not_a_cycle() {
        let mut t = tables();
        let pair = add_struct(
            &mut t,
            "Pair",
            &["T"],
            &[("a", Ty::param(0)), ("b", Ty::param(0))],
        );
        let mut l = Layouts::new(&t);
        let inner = at(pair, &[p(Prim::I64)]);
        let outer = at(pair, std::slice::from_ref(&inner));
        assert!(!l.boxes(&outer, &inner));
        assert_eq!(l.of(outer).fields.as_slice(), vec![0, 16]);
    }

    /// A boxed field is a pointer that is never null, so an `Option` of a
    /// recursive struct still niches.
    #[test]
    fn option_of_a_struct_whose_field_is_boxed_niches_on_the_box() {
        let mut t = tables();
        let option = add_option(&mut t);
        let node = add_struct(&mut t, "Node", &[], &[]);
        t.tycon_mut(node).def = TyDef::Struct {
            fields: fields(&[("next", con(node)), ("n", p(Prim::I64))]),
            form: types::StructForm::Record,
        };
        let mut l = Layouts::new(&t);
        assert_eq!(l.of(con(node)).fields.as_slice(), vec![0, 8]);
        let layout = l.of(at(option, &[con(node)]));
        assert_eq!(layout.size, 16);
        assert!(matches!(
            layout.repr,
            Repr::Enum {
                repr: EnumRepr::Niche {
                    null_at: Words::ZERO,
                    ..
                },
                ..
            }
        ));
    }

    // -----------------------------------------------------------------------
    // Memoisation
    // -----------------------------------------------------------------------

    #[test]
    fn a_layout_is_computed_once() {
        let mut t = tables();
        let s = add_struct(
            &mut t,
            "S",
            &[],
            &[("a", p(Prim::I64)), ("b", p(Prim::Str))],
        );
        let mut l = Layouts::new(&t);
        let first = l.of(con(s));
        let entries = l.memo.len();
        let second = l.of(con(s));
        assert_eq!(first, second);
        assert_eq!(
            l.memo.len(),
            entries,
            "the second ask allocated a second layout"
        );
        // And the members were interned on the way, rather than recomputed.
        assert!(l.memo.contains_key(&p(Prim::Str)));
    }

    // -----------------------------------------------------------------------
    // Properties
    // -----------------------------------------------------------------------

    /// A deterministic pool of types wide enough to reach every branch.
    fn pool(t: &mut Tables) -> Vec<Ty> {
        let option = add_option(t);
        let empty = add_struct(t, "Empty", &[], &[]);
        let mixed = add_struct(
            t,
            "Mixed",
            &[],
            &[
                ("a", p(Prim::Bool)),
                ("b", p(Prim::I128)),
                ("c", p(Prim::Char)),
            ],
        );
        let flags = add_enum(
            t,
            "Flags",
            &[],
            vec![variant("On", &[]), variant("Off", &[])],
        );
        let shape = add_enum(
            t,
            "Shape",
            &[],
            vec![variant("Empty", &[]), variant("Circle", &[p(Prim::F64)])],
        );
        let mut out = vec![Ty::UNIT, Ty::array(p(Prim::I64))];
        out.push(Ty::func([p(Prim::I64)], Ty::UNIT));
        for prim in Prim::all() {
            out.push(p(*prim));
        }
        out.push(con(empty));
        out.push(con(mixed));
        out.push(con(flags));
        out.push(con(shape));
        out.push(at(option, &[p(Prim::Str)]));
        out.push(at(option, &[p(Prim::I64)]));
        out.push(at(option, &[at(option, &[p(Prim::Str)])]));
        out.push(Ty::tuple([p(Prim::Bool), con(mixed)]));
        out
    }

    /// A tiny linear congruential generator, so the property tests run the
    /// same cases on every machine and in every order.
    fn next(seed: &mut u64) -> u64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *seed >> 33
    }

    #[test]
    fn every_offset_respects_its_own_alignment() {
        let mut t = tables();
        let members = pool(&mut t);
        let mut l = Layouts::new(&t);
        let mut seed = 0x5eed_u64;
        for _ in 0..2000 {
            let count = (next(&mut seed) % 6) as usize;
            let chosen: Vec<Ty> = (0..count)
                .map(|_| members[(next(&mut seed) as usize) % members.len()])
                .collect();
            let layout = l.of(Ty::tuple(chosen.clone()));
            assert!(layout.align.is_power_of_two(), "{layout:?}");
            assert_eq!(
                layout.size % layout.align,
                0,
                "size is not rounded up: {layout:?}"
            );
            assert_eq!(layout.stride, layout.size);
            let mut sum = 0u32;
            for (member, offset) in chosen.iter().zip(&layout.fields) {
                let m = l.of(*member);
                let offset = offset.bytes();
                assert_eq!(offset % m.align, 0, "{member:?} at {offset} is misaligned");
                assert!(
                    offset + m.size <= layout.size,
                    "{member:?} runs past the end"
                );
                assert!(m.align <= layout.align, "a member out-aligns its container");
                sum += m.size;
            }
            assert!(
                layout.size >= sum,
                "the total is smaller than its parts: {layout:?}"
            );
        }
    }

    #[test]
    fn every_type_in_the_pool_is_self_consistent() {
        let mut t = tables();
        let members = pool(&mut t);
        let mut l = Layouts::new(&t);
        for ty in &members {
            let layout = l.of(*ty);
            assert!(layout.align.is_power_of_two(), "{ty:?}");
            assert_eq!(layout.stride, align_up(layout.size, layout.align), "{ty:?}");
            assert_eq!(layout.size % layout.align, 0, "{ty:?}");
            // A list of it is a pointer and a length, whatever it is.
            assert_eq!(l.of(Ty::array(*ty)).size, 16);
        }
    }

    /// Deep is not the same as cyclic. A type nested as far as the parser
    /// would ever hand over is laid out, not fused.
    #[test]
    fn deep_nesting_is_not_mistaken_for_a_cycle() {
        let t = tables();
        let mut l = Layouts::new(&t);
        let mut ty = p(Prim::I64);
        for _ in 0..300 {
            ty = Ty::tuple([ty]);
        }
        let layout = l.of(ty);
        assert_eq!((layout.size, layout.align), (8, 8));
    }

    #[test]
    fn align_up_rounds_and_does_not_overflow() {
        assert_eq!(align_up(0, 8), 0);
        assert_eq!(align_up(1, 8), 8);
        assert_eq!(align_up(8, 8), 8);
        assert_eq!(align_up(9, 16), 16);
        assert_eq!(align_up(7, 1), 7);
        assert_eq!(align_up(u32::MAX, 16), 0xffff_fff0);
    }

    // -----------------------------------------------------------------------
    // The `Allocator` cost model
    // -----------------------------------------------------------------------

    #[test]
    fn the_charge_for_a_list_is_the_header_plus_the_elements() {
        let t = tables();
        let mut l = Layouts::new(&t);
        assert_eq!(l.charge_list(&p(Prim::I64), 10), 16 + 80);
        assert_eq!(l.charge_list(&p(Prim::Str), 3), 16 + 72);
        // `[(A, B)]` from `list.zip` is one block, at the pair's stride.
        let pairs = Ty::tuple([p(Prim::I64), p(Prim::Bool)]);
        assert_eq!(l.charge_list(&pairs, 4), 16 + 64);
        assert_eq!(l.charge_list(&Ty::UNIT, 1000), 16);
    }

    #[test]
    fn the_charge_for_a_string_is_the_header_plus_its_bytes() {
        assert_eq!(charge_str(0), 16);
        assert_eq!(charge_str(7), 23);
        // A view charges nothing, because `slice` carries no `Allocator` bound.
        assert_eq!(CHARGE_VIEW, 0);
    }

    #[test]
    fn the_charge_for_a_closure_environment_is_its_record() {
        let t = tables();
        let mut l = Layouts::new(&t);
        assert_eq!(l.charge_closure_env(&[]), 16);
        assert_eq!(
            l.charge_closure_env(&[p(Prim::Bool), p(Prim::I64)]),
            16 + 16
        );
        assert_eq!(l.charge_closure_env(&[p(Prim::Str)]), 16 + 24);
    }

    // -----------------------------------------------------------------------
    // The golden rendering
    // -----------------------------------------------------------------------

    #[test]
    fn a_representative_set_renders_the_model() {
        let mut t = tables();
        let option = add_option(&mut t);
        let point = add_struct(
            &mut t,
            "Point",
            &[],
            &[("x", p(Prim::F64)), ("y", p(Prim::F64))],
        );
        let padded = add_struct(
            &mut t,
            "Padded",
            &[],
            &[
                ("a", p(Prim::Bool)),
                ("b", p(Prim::I64)),
                ("c", p(Prim::Bool)),
            ],
        );
        let order = add_enum(
            &mut t,
            "Order",
            &[],
            vec![
                variant("Less", &[]),
                variant("Equal", &[]),
                variant("Greater", &[]),
            ],
        );
        let shape = add_enum(
            &mut t,
            "Shape",
            &[],
            vec![
                variant("Empty", &[]),
                variant("Circle", &[p(Prim::F64)]),
                variant("Rect", &[p(Prim::F64), p(Prim::F64)]),
            ],
        );
        let host = add_struct(&mut t, "HostFileSystem", &[], &[]);
        let fs = add_trait(&mut t, "Fs");
        let free = add_ctx(&mut t, vec![(fs, con(host))]);
        let chain = declare(&mut t, "Chain", &[]);
        define_enum(
            &mut t,
            chain,
            vec![
                variant("Nil", &[]),
                variant("Cons", &[p(Prim::I64), con(chain)]),
            ],
        );

        let types = vec![
            Ty::UNIT,
            p(Prim::Bool),
            p(Prim::I64),
            p(Prim::Char),
            p(Prim::I128),
            p(Prim::Str),
            Ty::array(p(Prim::I64)),
            Ty::func([p(Prim::I64)], p(Prim::Bool)),
            Ty::tuple([p(Prim::Str), p(Prim::Bool)]),
            con(point),
            con(padded),
            con(order),
            con(shape),
            at(option, &[p(Prim::Str)]),
            at(option, &[p(Prim::I64)]),
            at(option, &[at(option, &[p(Prim::Str)])]),
            con(host),
            Ty::ctx(free),
            con(chain),
        ];
        let mut l = Layouts::new(&t);
        let rendered = l.describe_all(&types);
        assert_eq!(rendered, GOLDEN, "\n--- actual ---\n{rendered}\n");
    }

    /// The value model, printed. A change to any rule above moves a line here,
    /// which is the point: a layout that drifts is a diff and not a surprise
    /// in a backend.
    const GOLDEN: &str = "\
(): size 0, align 1, stride 0
  zero-sized
Bool: size 1, align 1, stride 1
  scalar bool
I64: size 8, align 8, stride 8
  scalar i64
Char: size 4, align 4, stride 4
  scalar i32
I128: size 16, align 16, stride 16
  scalar i128
Str: size 24, align 8, stride 24
  str { base @0, ptr @8, len @16 }
[I64]: size 16, align 8, stride 16
  list { ptr @0, len @8 }
fn(I64) => Bool: size 16, align 8, stride 16
  closure { code @0, env @8 }
(Str, Bool): size 32, align 8, stride 32
  aggregate { 0 @0, 1 @24 }
Point: size 16, align 8, stride 16
  aggregate { x @0, y @8 }
Padded: size 24, align 8, stride 24
  aggregate { a @0, b @8, c @16 }
Order: size 1, align 1, stride 1
  enum bare tag i8
    .Less
    .Equal
    .Greater
Shape: size 24, align 8, stride 24
  enum tag i8 @0, payload @8
    .Empty
    .Circle(@8)
    .Rect(@8, @16)
Option<Str>: size 24, align 8, stride 24
  enum niche, .None is a null pointer @8
    .Some(@0)
    .None
Option<I64>: size 16, align 8, stride 16
  enum tag i8 @0, payload @8
    .Some(@8)
    .None
Option<Option<Str>>: size 32, align 8, stride 32
  enum tag i8 @0, payload @8
    .Some(@8)
    .None
HostFileSystem: size 0, align 1, stride 0
  zero-sized
context { Fs }: size 0, align 1, stride 0
  zero-sized
Chain: size 8, align 8, stride 8
  enum pointer-niche, empty #0 is null, box #1 payload 16B (align 8)
    .Nil
    .Cons(@0, @8)";
}
