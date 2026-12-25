//! Block-argument SSA, native backends only.
//!
//! A per-function control-flow graph of basic blocks with **block parameters**
//! and no phi instruction, every value defined once. It is the shape a
//! retargetable code generator wants, which is not a coincidence: it was chosen
//! so that lowering to a machine backend is a transliteration and lowering to
//! LLVM is a mechanical block-parameters-to-phis rewrite, rather than a
//! compromise between the two.
//!
//! The alternative — no shared CFG, and each native backend building its own
//! SSA — is rejected because LLVM should get optimized SSA, not `mem2reg`
//! input. A backend with an SSA-building frontend would build SSA for us and
//! LLVM would not, so one backend's SSA would be real and the other's an
//! artifact of `alloca`, which is exactly the divergence that makes two
//! backends disagree.
//!
//! The JavaScript backend does not consume this, deliberately: everything it
//! needs from the shared work is in layer A, and going from a CFG back to
//! structured JavaScript needs a relooper.
//!
//! The shape: `Func { sig, blocks, unit, facts }`,
//! `Block { params, insts, term }`, and a `Term` of `Jump` / `Branch` /
//! `Switch` / `Return` / `Unreachable`, where `Switch`'s `default` is `None`
//! wherever the middle end proved the table total — which for an enum is
//! always.
//!
//! # Where this differs from the sketch in the design, and why
//!
//! Three places. Each is a decision rather than a drift, so each is named here
//! and a backend reading the design will find the correspondence.
//!
//!  * **A value's type is written down once.** The sketch spells a block's
//!    parameters `Vec<(ValueId, Type)>`. An instruction result needs a type
//!    too — LLVM cannot build a phi without one — so the types have to live
//!    somewhere anyway, and [`Code`] holds one row per value. A `(ValueId,
//!    Type)` pair *beside* that table is the same fact in two places, which is
//!    the skew this compiler keeps deleting (`monomorphize::DescField`,
//!    `tail_calls::Plan`). So [`Block::params`] is a list of values and
//!    [`Code::ty_of`] is how anything learns a type.
//!  * **Every edge is a [`Target`].** The sketch gives `Switch`'s default a
//!    bare `BlockId` and no arguments. One shape for all five kinds of edge
//!    means [`Term::targets`] exists, which is what a verifier, a predecessor
//!    map and both backends' phi-filling passes each want.
//!  * **Aggregates are values.** The sketch says a signature carries flattened
//!    scalar leaves. Flattening an *enum* into leaves is a statement about its
//!    bytes — the payload is a union — so it cannot be done without the layout
//!    table, and the interface [`super::layout`] presents answers sizes and
//!    field offsets rather than leaves. So this IR keeps a struct, list,
//!    closure or context as one SSA value of [`Type::Agg`], carrying the source
//!    `Ty` whose layout it has, and each backend flattens at the ABI boundary
//!    from `Layouts`. A lowering that flattened would be computing the value
//!    model a second time, in the one place the design says there must be
//!    exactly one.
//!
//! Zero-sized values are kept, not dropped: `()` and a context of empty
//! implementations are ordinary values of [`Type::Unit`] and [`Type::Agg`]
//! here, and a backend drops them where a *signature* is built, from the
//! layout table. Dropping them here would mean lowering
//! deciding what is zero-sized, which is the same second implementation of the
//! value model.
//!
//! # What is opaque on purpose
//!
//! [`Inst::IncRef`] and [`Inst::DecRef`] carry no meaning of their own here.
//! `middle::rc` decides where they go.
//! They are in the instruction set rather than in those passes' private
//! vocabularies so that the backends have one shape to lower and the passes
//! that fill them write to a fixed target rather than a negotiated one.

use std::fmt;

use crate::compiler::backend::intrinsic_keys::{ComputeRow, Handoff, PressRow, Tasks, WalkRow};
use crate::compiler::middle::layout::EnumHead;
use crate::compiler::middle::lower::Types;
pub use crate::compiler::middle::monomorphize::Root;
use crate::compiler::semantics::layered::{Dense, DenseId, Mint};
use crate::compiler::semantics::typed::Magnitude;
use crate::compiler::semantics::types::{
    self, FieldId, FuncIdx, Prim, ResultShape, Scalar, Tables, Ty, VariantId,
};
use crate::diagnostics::{invariant_with, Span};
use crate::hash::Map as HashMap;

pub mod packed;

// ---------------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------------

macro_rules! ir_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        ///
        /// Only its owner mints one, at the length its table then grows past,
        /// so an id indexes that table.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name(u32);

        impl $name {
            pub fn index(self) -> usize {
                self.0 as usize
            }

            /// The id at index `i` of its table.
            pub fn at(i: usize) -> $name {
                $name(i as u32)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

ir_id!(
    ValueId,
    "One SSA value: a block parameter or an instruction result."
);
ir_id!(
    BlockId,
    "One basic block within a function. `BlockId(0)` is the entry."
);
ir_id!(TypeId, "One source type, interned in [`Program::types`].");
ir_id!(
    IntrinsicId,
    "One key an [`Inst::CallIntrinsic`] names, interned in [`Program::intrinsics`]."
);
ir_id!(
    RuntimeId,
    "One key a [`Body::Runtime`] names, interned in [`Program::runtimes`]."
);

// A key table is a `Dense`, so a backend's table of what each key resolved to
// is one too, and reading either by an id `lower` minted is total.
impl DenseId for IntrinsicId {
    fn from_index(i: usize, _: Mint) -> Self {
        IntrinsicId::at(i)
    }

    fn to_index(self) -> usize {
        self.index()
    }
}

impl DenseId for RuntimeId {
    fn from_index(i: usize, _: Mint) -> Self {
        RuntimeId::at(i)
    }

    fn to_index(self) -> usize {
        self.index()
    }
}

macro_rules! kind_id {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        ///
        /// Only [`TypeList::ty`] makes one, from the kind the interner recorded
        /// for the type, so the id and its kind always agree. `row` is where
        /// the interner keeps what only this kind has, so reading that needs
        /// no check.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub struct $name {
            id: TypeId,
            row: u32,
        }

        impl $name {
            /// The interned type.
            pub fn id(self) -> TypeId {
                self.id
            }
        }
    };
}

kind_id!(
    RecTy,
    "A struct, tuple, context or `Str`: fields at offsets, and no tag."
);
kind_id!(
    EnumTy,
    "An enum: a tag, or a niche, and each variant's fields."
);
kind_id!(ListTy, "A list, `[T]`.");

/// A closure: a function and its environment.
///
/// Only [`TypeList::ty`] makes one, from the kind the interner recorded for the
/// type, so the id and its kind always agree.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FnTy(TypeId);

impl FnTy {
    /// The interned type.
    pub fn id(self) -> TypeId {
        self.0
    }
}

/// A `Result`: an [`EnumTy`] whose constructor is `core/result`'s, so
/// [`TypeList::result_shape`] reads its arms and arguments without a check.
///
/// Lowering makes one where the constructor is known to be `Result`'s: a row
/// that answers one, or a destination it has checked.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ResTy(EnumTy);

impl ResTy {
    /// `e`, whose constructor is `core/result`'s.
    pub(crate) fn new(e: EnumTy) -> ResTy {
        ResTy(e)
    }

    /// The enum it is.
    pub fn enum_ty(self) -> EnumTy {
        self.0
    }

    /// The interned type.
    pub fn id(self) -> TypeId {
        self.0.id
    }
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// What a value is, at the machine level.
///
/// Scalars are register shapes. Everything else is an [`Type::Agg`] naming the
/// source type whose layout it has, which is what a backend hands to
/// `Layouts::of`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    /// `Bool` in a register. One byte in memory, values 0 and 1 only.
    I1,
    I8,
    I16,
    I32,
    I64,
    I128,
    F32,
    F64,
    /// A raw address. Produced by nothing in lowering today; the RC hooks and
    /// the backends' own open-coding are what need it to exist.
    Ptr,
    /// `()`, and anything else with no bytes. Never loaded, never stored, and
    /// dropped where a signature is built.
    Unit,
    /// A struct, tuple, enum, list, `Str`, closure or context: one value whose
    /// layout is the source type's.
    Agg(Agg),
}

/// An aggregate [`Type`], by what its layout holds.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Agg {
    Record(RecTy),
    Enum(EnumTy),
    List(ListTy),
    Fn(FnTy),
}

impl Agg {
    /// The interned type.
    pub fn id(self) -> TypeId {
        match self {
            Agg::Record(t) => t.id(),
            Agg::Enum(t) => t.id(),
            Agg::List(t) => t.id(),
            Agg::Fn(t) => t.id(),
        }
    }
}

/// Which [`Agg`] an interned type is, and for a kind with a row in the
/// [`TypeList`], which row.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Record(u32),
    Enum(u32),
    List(u32),
    Fn,
}

impl Type {
    /// The register shape of a primitive, where it has one.
    ///
    /// `Str` and `Template` are aggregates and answer `None`, because naming
    /// their type needs the interner.
    pub fn of_prim(p: Prim) -> Option<Type> {
        Some(match p {
            Prim::Bool => Type::I1,
            Prim::I8 | Prim::U8 => Type::I8,
            Prim::I16 | Prim::U16 => Type::I16,
            Prim::I32 | Prim::U32 => Type::I32,
            Prim::I64 | Prim::U64 => Type::I64,
            Prim::I128 | Prim::U128 => Type::I128,
            Prim::F32 => Type::F32,
            Prim::F64 => Type::F64,
            Prim::Char => Type::I32,
            Prim::Str | Prim::Template => return None,
        })
    }

    /// Whether this is an integer a `Switch` may discriminate on.
    pub fn is_integer(self) -> bool {
        matches!(
            self,
            Type::I1 | Type::I8 | Type::I16 | Type::I32 | Type::I64 | Type::I128
        )
    }
}

/// One interned source type: what a backend asks the layout table about, and
/// what the printer names.
#[derive(Clone)]
pub struct TypeInfo {
    /// The type as a program would write it — `Point`, `[Int]`, `Option<Str>`.
    /// For reading the IR, and for nothing else.
    pub name: String,
    pub ty: Ty,
    kind: Kind,
}

/// Interned types, by [`TypeId`]. Only [`TypeList::push`] mints an id.
///
/// What only one kind has (a record's field types, an enum's constructor, a
/// list's element) is kept in a row of its own, read off the source type once, when the type is
/// interned. The kind's id carries its row, so a backend holding an
/// [`EnumTy`] reads its head without asking the source type again what it is.
#[derive(Default, Clone)]
pub struct TypeList {
    infos: Vec<TypeInfo>,
    records: Vec<Dense<FieldId, Ty>>,
    enums: Vec<EnumHead>,
    lists: Vec<Ty>,
}

/// The row the next push to `rows` makes.
fn next_row<T>(rows: &[T]) -> u32 {
    rows.len() as u32
}

#[expect(
    clippy::indexing_slicing,
    reason = "only a `push_*` mints an id or a row, at the length its table then grows past"
)]
impl TypeList {
    fn push(&mut self, name: String, ty: Ty, kind: Kind) -> TypeId {
        let id = TypeId::at(self.infos.len());
        self.infos.push(TypeInfo { name, ty, kind });
        id
    }

    /// Interns a struct, tuple, context or `Str` under `name`, with its
    /// fields' types.
    pub fn push_record(&mut self, name: String, ty: Ty, fields: Dense<FieldId, Ty>) -> RecTy {
        let row = next_row(&self.records);
        self.records.push(fields);
        let id = self.push(name, ty, Kind::Record(row));
        RecTy { id, row }
    }

    /// Interns an enum under `name`.
    pub fn push_enum(&mut self, name: String, head: EnumHead) -> EnumTy {
        let row = next_row(&self.enums);
        self.enums.push(head);
        let id = self.push(name, head.ty, Kind::Enum(row));
        EnumTy { id, row }
    }

    /// Interns `ty`, the list of `elem`, under `name`.
    pub fn push_list(&mut self, name: String, ty: Ty, elem: Ty) -> ListTy {
        let row = next_row(&self.lists);
        self.lists.push(elem);
        let id = self.push(name, ty, Kind::List(row));
        ListTy { id, row }
    }

    /// Interns a closure type under `name`.
    pub fn push_fn(&mut self, name: String, ty: Ty) -> FnTy {
        FnTy(self.push(name, ty, Kind::Fn))
    }

    pub fn get(&self, id: TypeId) -> &TypeInfo {
        &self.infos[id.index()]
    }

    /// The aggregate an interned type is.
    pub fn agg(&self, id: TypeId) -> Agg {
        match self.get(id).kind {
            Kind::Record(row) => Agg::Record(RecTy { id, row }),
            Kind::Enum(row) => Agg::Enum(EnumTy { id, row }),
            Kind::List(row) => Agg::List(ListTy { id, row }),
            Kind::Fn => Agg::Fn(FnTy(id)),
        }
    }

    /// The [`Type`] of an interned type.
    pub fn ty(&self, id: TypeId) -> Type {
        Type::Agg(self.agg(id))
    }

    /// A record's field types, under its fields' ids.
    pub fn fields(&self, r: RecTy) -> &Dense<FieldId, Ty> {
        &self.records[r.row as usize]
    }

    /// The type of one of a record's fields.
    pub fn field(&self, r: RecTy, field: FieldId) -> Ty {
        *self.fields(r).get(field)
    }

    /// An enum's constructor and the arguments it is applied to.
    pub fn enum_head(&self, e: EnumTy) -> EnumHead {
        self.enums[e.row as usize]
    }

    /// What a `Result`'s arms carry.
    pub fn result_shape(&self, r: ResTy) -> ResultShape {
        types::result_shape(self.enum_head(r.0).args)
    }

    /// A list's element type.
    pub fn elem(&self, l: ListTy) -> Ty {
        self.lists[l.row as usize]
    }

    pub fn len(&self) -> usize {
        self.infos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.infos.is_empty()
    }

    /// A row per type interned so far, each `init`.
    pub fn per_type<T: Clone>(&self, init: T) -> PerType<T> {
        PerType(vec![init; self.infos.len()])
    }

    pub fn iter(&self) -> impl Iterator<Item = (TypeId, &TypeInfo)> {
        self.infos
            .iter()
            .enumerate()
            .map(|(i, t)| (TypeId::at(i), t))
    }

    /// Each entry, in id order, by what interning it again reads.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = Entry> + '_ {
        self.infos.iter().map(|info| match info.kind {
            Kind::Record(_) => Entry::Record(info.ty),
            Kind::Enum(row) => Entry::Enum(self.enums[row as usize]),
            Kind::List(row) => Entry::List(self.lists[row as usize]),
            Kind::Fn => Entry::Fn(info.ty),
        })
    }

    /// Each entry interned again in `to`, by kind, in id order, so the entry
    /// keeps its kind.
    pub(super) fn remap(self, to: &mut Types, tables: &Tables) -> Remap {
        let mut remap = Remap {
            aggs: Vec::with_capacity(self.infos.len()),
            records: Vec::with_capacity(self.records.len()),
            enums: Vec::with_capacity(self.enums.len()),
            lists: Vec::with_capacity(self.lists.len()),
        };
        // Not through `entries` and `Remap::adopt`: this runs for every
        // function lowered, and the direct match is cheaper.
        for info in self.infos {
            let agg = match info.kind {
                Kind::Record(_) => {
                    let r = to.record(tables, info.ty);
                    remap.records.push(r);
                    Agg::Record(r)
                }
                Kind::Enum(row) => {
                    let e = to.enum_head(tables, self.enums[row as usize]);
                    remap.enums.push(e);
                    Agg::Enum(e)
                }
                Kind::List(row) => {
                    let l = to.list_of(tables, self.lists[row as usize]);
                    remap.lists.push(l);
                    Agg::List(l)
                }
                Kind::Fn => Agg::Fn(to.closure(tables, info.ty)),
            };
            remap.aggs.push(agg);
        }
        remap
    }
}

/// One entry of a [`TypeList`], by what interning it again reads: the source
/// type of a record or a closure, an enum's head, a list's element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Entry {
    Record(Ty),
    Enum(EnumHead),
    List(Ty),
    Fn(Ty),
}

/// The aggregates one [`TypeList`] minted, mapped to another's: by id, and
/// for the kinds with rows, by row.
pub struct Remap {
    aggs: Vec<Agg>,
    records: Vec<RecTy>,
    enums: Vec<EnumTy>,
    lists: Vec<ListTy>,
}

#[expect(
    clippy::indexing_slicing,
    reason = "a function's ids and rows come from the list the remap was made from, one entry each"
)]
impl Remap {
    /// `entries`, a list's entries in id order, each interned again in `to`
    /// as its own kind.
    pub(super) fn adopting(entries: Vec<Entry>, to: &mut Types, tables: &Tables) -> Remap {
        let mut remap = Remap {
            aggs: Vec::with_capacity(entries.len()),
            records: Vec::new(),
            enums: Vec::new(),
            lists: Vec::new(),
        };
        for entry in entries {
            let agg = match entry {
                Entry::Record(ty) => {
                    let r = to.record(tables, ty);
                    remap.records.push(r);
                    Agg::Record(r)
                }
                Entry::Enum(head) => {
                    let e = to.enum_head(tables, head);
                    remap.enums.push(e);
                    Agg::Enum(e)
                }
                Entry::List(elem) => {
                    let l = to.list_of(tables, elem);
                    remap.lists.push(l);
                    Agg::List(l)
                }
                Entry::Fn(ty) => Agg::Fn(to.closure(tables, ty)),
            };
            remap.aggs.push(agg);
        }
        remap
    }

    pub fn id(&self, id: TypeId) -> TypeId {
        self.aggs[id.index()].id()
    }

    /// A type in the list this remap maps to: the same kind, since
    /// [`TypeList::remap`] adopts each entry as its own kind.
    pub fn ty(&self, ty: &mut Type) {
        if let Type::Agg(agg) = ty {
            *agg = self.aggs[agg.id().index()];
        }
    }

    pub fn rec(&self, r: RecTy) -> RecTy {
        self.records[r.row as usize]
    }

    pub fn enum_ty(&self, e: EnumTy) -> EnumTy {
        self.enums[e.row as usize]
    }

    pub fn list(&self, l: ListTy) -> ListTy {
        self.lists[l.row as usize]
    }

    pub fn result(&self, r: ResTy) -> ResTy {
        ResTy(self.enum_ty(r.0))
    }

    /// A [`Passing`], with the aggregate it borrows remapped.
    pub fn passing(&self, p: Passing) -> Passing {
        match p {
            Passing::Borrow(agg) => Passing::Borrow(self.aggs[agg.id().index()]),
            Passing::Own => Passing::Own,
        }
    }

    /// An [`Answer`], with the enum it names remapped.
    pub fn answer(&self, a: Answer) -> Answer {
        match a {
            Answer::Sum(e) => Answer::Sum(self.enum_ty(e)),
            Answer::Order(e) => Answer::Order(self.enum_ty(e)),
            Answer::Res(r) => Answer::Res(self.result(r)),
            Answer::ResMsg(r) => Answer::ResMsg(self.result(r)),
            Answer::Inline(e) => Answer::Inline(e.map(|e| self.enum_ty(e))),
            Answer::InlineRes(r) => Answer::InlineRes(self.result(r)),
            other => other,
        }
    }
}

// ---------------------------------------------------------------------------
// Instructions
// ---------------------------------------------------------------------------

/// A compile-time constant. The front end's spelling, not the target's: an
/// integer is a magnitude and a sign rather than a two's-complement bit
/// pattern, because choosing the width is the layout table's job.
#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Unit,
    Bool(bool),
    Int {
        bits: Magnitude,
        negative: bool,
    },
    Float(f64),
    /// UTF-8 bytes. A literal is `IMMORTAL` with a null `base`, so it touches
    /// no allocator.
    Str(Box<str>),
    Char(char),
    /// A null pointer: a closure with no environment, a literal `Str`'s base.
    Null,
    /// A value nothing reads, at the type of its result.
    ///
    /// One producer: the padding of a merged tail-call group's argument list.
    /// A member with fewer parameters than the widest one has nothing to pass
    /// for the extra slots, and the entry it selects never reads them. LLVM
    /// spells it `poison`; a machine backend has no such value and a zero of
    /// each leaf type is the honest stand-in, since the claim is that nothing observes
    /// it.
    Undef,
}

/// A one-operand primitive operation, at the type in the instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnOp {
    /// At a signed integer type, aborts on the minimum, which has no negation
    /// in the type (SPEC 6.2).
    Neg,
    Not,
    BitNot,
    /// A `Bool` as the `I64` it counts as, `0` or `1`; `prim` is `Bool`. What
    /// `list.count` adds per element, so that the count needs no branch. Its
    /// result is read once, by the add right after it, which the stencil
    /// backend relies on.
    FromBool,
}

/// A two-operand primitive operation, at the type in the instruction.
///
/// The operand type is a `Prim` rather than a [`Type`] because signedness is
/// not a register shape: `I64` and `U64` are the same bits and different
/// division, comparison and rendering. Carrying the source primitive is one
/// field that answers all three, instead of a signed/unsigned pair per
/// operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BinOp {
    /// Wraps at the type's width. Only the middle end's own arithmetic uses
    /// it, on values it knows stay in range: indices, lengths and counts.
    Add,
    Sub,
    Mul,
    /// A program's `+`, `-` and `*` at an integer type: aborts when the answer
    /// leaves the type's range (SPEC 6.2). At a float type they are `Add`,
    /// `Sub` and `Mul`.
    AddChecked,
    SubChecked,
    MulChecked,
    /// Truncates toward zero. Division by zero aborts, and so does a signed
    /// minimum divided by `-1`, whose quotient the type can't hold (SPEC 6.2).
    Div,
    /// Takes the sign of the dividend.
    Rem,
    /// Division statically proven safe (divisor != 0 and no signed MIN / -1).
    DivUnchecked,
    /// Remainder statically proven safe (divisor != 0 and no signed MIN % -1).
    RemUnchecked,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    /// Whether the result is a `Bool` rather than a value of the operand type.
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    /// Whether the operation may abort rather than answer: a division, or a
    /// program's integer `+`, `-` or `*`.
    pub fn may_abort(self) -> bool {
        matches!(
            self,
            BinOp::Div | BinOp::Rem | BinOp::AddChecked | BinOp::SubChecked | BinOp::MulChecked
        )
    }

    /// The operation's short name: `add`, `and`, `le`. A checked operation's
    /// ends in `v`, for the overflow flag it tests: `addv`.
    pub fn name(self) -> &'static str {
        match self {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::AddChecked => "addv",
            BinOp::SubChecked => "subv",
            BinOp::MulChecked => "mulv",
            BinOp::Div => "div",
            BinOp::Rem => "rem",
            BinOp::DivUnchecked => "divu",
            BinOp::RemUnchecked => "remu",
            BinOp::BitAnd => "and",
            BinOp::BitOr => "or",
            BinOp::BitXor => "xor",
            BinOp::Eq => "eq",
            BinOp::Ne => "ne",
            BinOp::Lt => "lt",
            BinOp::Le => "le",
            BinOp::Gt => "gt",
            BinOp::Ge => "ge",
        }
    }
}

/// Where an operation that may abort was written in the program's own
/// source: an index into its function's [`Code::sites`], or [`Site::NONE`]
/// for one written in the standard library or made by the middle end.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Site(pub u32);

impl Site {
    pub const NONE: Site = Site(u32::MAX);
}

/// One instruction. Every one either defines its results or is executed for
/// effect; none of them transfers control, which is [`Term`]'s job.
#[derive(Clone, Debug)]
pub enum Inst {
    Const {
        dest: ValueId,
        value: Const,
    },
    Unary {
        dest: ValueId,
        op: UnOp,
        prim: Scalar,
        arg: ValueId,
        /// Where a negation that may abort was written.
        site: Site,
    },
    Binary {
        dest: ValueId,
        op: BinOp,
        prim: Prim,
        lhs: ValueId,
        rhs: ValueId,
        /// Where an operation that may abort ([`BinOp::may_abort`]) was
        /// written.
        site: Site,
    },

    // -- aggregates ---------------------------------------------------------
    /// A struct, tuple or context value, from its fields in declaration order.
    MakeStruct {
        dest: ValueId,
        ty: RecTy,
        fields: Vec<ValueId>,
    },
    /// One variant of an enum, from the variant's fields in declaration order.
    MakeEnum {
        dest: ValueId,
        ty: EnumTy,
        variant: VariantId,
        fields: Vec<ValueId>,
    },
    /// A `[T]` of exactly these elements: one allocation.
    MakeArray {
        dest: ValueId,
        ty: ListTy,
        elems: Vec<ValueId>,
    },
    /// `{ code, env }`. `env` is `None` for a lambda that captures nothing,
    /// which is a null environment and a direct call at every site the middle
    /// end can see.
    MakeClosure {
        dest: ValueId,
        func: FuncIdx,
        env: Option<Env>,
    },
    /// A field of a struct, tuple or context. A tuple's elements and a
    /// context's bindings have field ids of their own, in order.
    GetField {
        dest: ValueId,
        agg: ValueId,
        ty: RecTy,
        field: FieldId,
    },
    /// A field of the payload of a *known* variant. Reaching one whose tag is
    /// something else is a lowering bug, not a run-time condition: a payload
    /// projection is only ever emitted where a test has just established the
    /// tag.
    GetPayload {
        dest: ValueId,
        agg: ValueId,
        ty: EnumTy,
        variant: VariantId,
        field: FieldId,
    },
    /// [`Inst::GetPayload`] of a **boxed** field that also takes the box's
    /// count: `dest` owns the counts inside the value, and the box is gone.
    /// `middle::rc` has a match arm take its scrutinee apart this way, so
    /// nothing releases the scrutinee after it.
    ///
    /// A backend frees a box nothing else holds without touching what is in
    /// it, or keeps it for the next box of its size; one that is shared gives
    /// the value counts of its own and releases the box. Emitted once the
    /// arm's tests have passed, so it is never undone.
    Unbox {
        dest: ValueId,
        agg: ValueId,
        ty: EnumTy,
        variant: VariantId,
        field: FieldId,
    },
    /// The discriminant, as an `i32`. The width it is *stored* at is the layout
    /// table's answer and widening on load is the backend's; the IR names the
    /// variant number, which is what a `Switch` discriminates on.
    GetTag {
        dest: ValueId,
        agg: ValueId,
        ty: EnumTy,
    },
    /// The element count of a `[T]`. Always O(1).
    ArrayLen {
        dest: ValueId,
        array: ValueId,
    },
    /// An element, with the bounds check already done. Every emission site is
    /// guarded by a comparison against [`Inst::ArrayLen`] in a dominating
    /// block, which is what `list.get`'s `Option` return means in the source.
    ArrayGet {
        dest: ValueId,
        array: ValueId,
        ty: ListTy,
        index: ValueId,
    },
    /// `xs[from..]`, for the `..rest` of an array pattern.
    ///
    /// An `owned` slice also takes `array`'s count, in place of the `decref`
    /// that followed it, so a list nothing else holds loses its head in place
    /// rather than being copied (`middle::slices`).
    ArraySlice {
        dest: ValueId,
        array: ValueId,
        ty: ListTy,
        from: ValueId,
        owned: bool,
    },
    /// A fresh `[T]` of `len` elements that nothing has stored yet. A loop
    /// fills it with [`Inst::ArraySet`] before anything else reads it, and
    /// [`Inst::ArrayPrefix`] is how a loop that filled fewer says so. The
    /// three are what `lower`'s `core/list` loops build their answers from
    /// (`lower/lists.rs`).
    ///
    /// No elements is no allocation, as for [`Inst::MakeArray`].
    ///
    /// `partial` is set where the loop may store fewer than `len` and ends in
    /// an [`Inst::ArrayPrefix`]. Otherwise every element is stored before the
    /// block is read or released, so a backend need not clear it.
    ArrayAlloc {
        dest: ValueId,
        ty: ListTy,
        len: ValueId,
        partial: bool,
    },
    /// Stores `value` as element `index` of a block an [`Inst::ArrayAlloc`]
    /// in this function made, which nothing else holds yet. The value's counts
    /// move into the block. `ty` is the list the `ArrayAlloc` made.
    ///
    /// A record the instruction just before it makes is read by nothing
    /// else. Only a `map` storing what its step answers and a `zip` storing
    /// its pair put a `MakeStruct` there, and neither loop reads the record
    /// again; any other read would come after the store, in a block the
    /// store's own dominates, and those are the loop's own (`lower/lists.rs`).
    /// So a backend may build such a record straight into the element.
    ArraySet {
        array: ValueId,
        ty: ListTy,
        index: ValueId,
        value: ValueId,
    },
    /// The first `len` elements of such a block, which a loop stored, as the
    /// list. `array` is consumed. A backend may keep the block or copy the
    /// prefix into an exact one, and nothing reads the elements past `len`.
    ArrayPrefix {
        dest: ValueId,
        array: ValueId,
        ty: ListTy,
        len: ValueId,
    },

    // -- calls --------------------------------------------------------------
    /// A direct call. After monomorphization every call to a known function is
    /// one of these, because there is no dynamic dispatch in the language.
    Call {
        dest: ValueId,
        func: FuncIdx,
        args: Vec<ValueId>,
    },
    /// A call through a closure value: load `code` and `env`, then
    /// `call_indirect`.
    CallIndirect {
        dest: ValueId,
        callee: ValueId,
        args: Vec<ValueId>,
    },
    /// An operation the runtime supplies, by intrinsic key — `str.concat`,
    /// `host.HostFileSystem.readFile`. One symbol each.
    ///
    /// The key is an id into [`Program::intrinsics`], which is what lets a
    /// backend resolve every key once, before it emits, into a table this id
    /// reads. The arguments are a boxed slice rather than a `Vec`, which keeps
    /// this variant inside the 40 bytes every other instruction fits in.
    CallIntrinsic {
        dest: ValueId,
        key: IntrinsicId,
        answer: Answer,
        args: Box<[ValueId]>,
    },
    /// `Tasks.parallel`: every element of a list through a step, on a
    /// scheduler the runtime drives. Boxed for the 40 bytes.
    Parallel(Box<Parallel>),
    /// A runtime row that takes a closure the runtime calls on its own.
    /// Boxed for the 40 bytes.
    Handover(Box<Handover>),
    /// A template hole's primitive as a `Str`, the way `runtime.js`'s `$str`
    /// renders it: a `Char` as its own bytes, a number as `show` does.
    ShowPrim {
        dest: ValueId,
        prim: Prim,
        value: ValueId,
        /// Set only by `lower::template`, on an integer of 64 bits or fewer:
        /// the answer may be a view of this thread's digit slot `k`
        /// (`buri_rt_str_from_int_in`), which takes no count and is never
        /// freed. **Rule:** the slot holds its digits only until the next
        /// rendering into it, so `lower::template` renders into slots after
        /// every hole has run, gives each number of one template its own
        /// slot, and lets only that template's joins read them; nothing
        /// moves a `ShowPrim` (`jit.rs` and `llvm/emit.rs` treat it as a call
        /// out).
        slot: Option<u8>,
    },

    // -- reference counting -------------------------------------------------
    /// A saturating increment of the header count. Open-coded by both backends,
    /// never called. **Placed from `middle::rc`'s plan.**
    IncRef {
        value: ValueId,
    },
    /// A decrement. Each backend derives the drop to call on the cold path
    /// where the count reaches zero from the value's type. **Placed from
    /// `middle::rc`'s plan.**
    DecRef {
        value: ValueId,
    },

    /// `buri_abort(msg)`, which does not return (SPEC 6.9). It is an
    /// instruction rather than a terminator so that [`Term`] stays the five
    /// cases the design names; the block it appears in ends immediately, with
    /// [`Term::Unreachable`], and [`verify`] checks that.
    Abort {
        message: String,
    },
}

/// A closure's environment: the record of what it captured, and that
/// record's type, which is the lifted lambda's first parameter.
#[derive(Clone, Copy, Debug)]
pub struct Env {
    pub value: ValueId,
    pub ty: RecTy,
}

/// How an intrinsic's result comes back, with the type each shape needs.
///
/// `middle::lower` writes it from the key's runtime row
/// (`runtime_table::Ret`) and the result's type, so a backend reads the
/// destination's enum from here rather than asking whether the destination's
/// type is one. A key with no row is one the backend writes itself:
/// [`Answer::Inline`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    /// `Ret::Void`.
    Void,
    /// `Ret::Scalar`: the one C scalar the row answers.
    Scalar(crate::compiler::backend::runtime_table::CScalar),
    /// `Ret::NoReturn`.
    NoReturn,
    /// `Ret::Bool`: a C `u8`, narrowed to the destination.
    Bool,
    /// `Ret::Order`: a C `i32`, narrowed to the `Order` the destination is.
    Order(EnumTy),
    /// `Ret::Out`.
    Out,
    /// `Ret::Sum`: the `Option` the destination is.
    Sum(EnumTy),
    /// `Ret::Res`: the `Result` the destination is.
    Res(ResTy),
    /// `Ret::ResMsg`: the `Result` the destination is.
    ResMsg(ResTy),
    /// A key with no row: the enum the destination is, where it is one and
    /// isn't a `Result`.
    Inline(Option<EnumTy>),
    /// A key with no row whose destination is a `Result`: a checked
    /// conversion.
    InlineRes(ResTy),
}

/// One [`Inst::Parallel`]: `tasks.parallel(sched, ctx, items, step)`.
///
/// The step is a `fn(C, Int, A) => B` and the answer a `[B]`. Its operands are
/// named, and its signature is the semantic one the checker gave it, so a
/// backend reaches the step, its context and its list without counting
/// arguments or asking what a type is. It reads its operands as a call to a
/// runtime function does: none of them is consumed.
#[derive(Clone, Debug)]
pub struct Parallel {
    pub dest: ValueId,
    pub tasks: Tasks,
    /// The receiver, which carries the effect: an empty `HostTasks`, or a
    /// `TestTasks` handle the runtime reads its order from.
    pub sched: ValueId,
    /// The caller's context, which every step is handed.
    pub ctx: ValueId,
    /// The `[A]` the runtime walks.
    pub items: ValueId,
    /// The closure each element goes through.
    pub step: ValueId,
    /// The step's parameters `C`, `Int` and `A`, in order.
    pub params: [Ty; 3],
    /// The step's answer, `B`.
    pub ret: Ty,
    /// How the row's result comes back.
    pub answer: Answer,
}

/// One [`Inst::Handover`]: a runtime row's arguments, then the closure the
/// runtime keeps or runs.
///
/// The closure is named, and its signature is the semantic one the checker gave
/// it, in the shape its row takes, so a backend reaches the closure and its
/// parameters without counting arguments. It reads its operands as a call to a
/// runtime function does: none of them is consumed.
#[derive(Clone, Debug)]
pub struct Handover {
    pub dest: ValueId,
    /// The row's arguments before the closure, in order.
    pub args: Box<[ValueId]>,
    /// The closure.
    pub closure: ValueId,
    /// The closure's type.
    pub ty: Ty,
    /// The closure's answer.
    pub ret: Ty,
    /// The row, with the closure's parameters.
    pub kept: Kept,
    /// How the row's result comes back.
    pub answer: Answer,
}

/// A [`Handover`]'s row, with its closure's parameters in that row's shape.
#[derive(Clone, Copy, Debug)]
pub enum Kept {
    /// A deferred body's `Scope`.
    Compute(ComputeRow, [Ty; 1]),
    /// A walk's context, builder and node.
    Walk(WalkRow, [Ty; 3]),
    /// A handler's context and event.
    Press(PressRow, [Ty; 2]),
}

impl Kept {
    /// The row.
    pub fn row(self) -> Handoff {
        match self {
            Kept::Compute(r, _) => Handoff::Compute(r),
            Kept::Walk(r, _) => Handoff::Walk(r),
            Kept::Press(r, _) => Handoff::Press(r),
        }
    }
}

impl Handover {
    /// The row's arguments, then the closure.
    pub fn operands(&self) -> impl Iterator<Item = ValueId> + '_ {
        self.args.iter().copied().chain([self.closure])
    }
}

impl Inst {
    /// The values this instruction defines.
    pub fn results(&self) -> &[ValueId] {
        match self {
            Inst::Const { dest, .. }
            | Inst::Unary { dest, .. }
            | Inst::Binary { dest, .. }
            | Inst::MakeStruct { dest, .. }
            | Inst::MakeEnum { dest, .. }
            | Inst::MakeArray { dest, .. }
            | Inst::MakeClosure { dest, .. }
            | Inst::GetField { dest, .. }
            | Inst::GetPayload { dest, .. }
            | Inst::Unbox { dest, .. }
            | Inst::GetTag { dest, .. }
            | Inst::ArrayLen { dest, .. }
            | Inst::ArrayGet { dest, .. }
            | Inst::ArraySlice { dest, .. }
            | Inst::ArrayAlloc { dest, .. }
            | Inst::ArrayPrefix { dest, .. }
            | Inst::ShowPrim { dest, .. }
            | Inst::Call { dest, .. }
            | Inst::CallIndirect { dest, .. }
            | Inst::CallIntrinsic { dest, .. } => std::slice::from_ref(dest),
            Inst::Parallel(p) => std::slice::from_ref(&p.dest),
            Inst::Handover(h) => std::slice::from_ref(&h.dest),
            Inst::IncRef { .. }
            | Inst::DecRef { .. }
            | Inst::Abort { .. }
            | Inst::ArraySet { .. } => &[],
        }
    }

    /// The values this instruction reads, in operand order.
    pub fn operands(&self, out: &mut Vec<ValueId>) {
        crate::profile::work(crate::profile::Work::OperandListsRead, 1);
        match self {
            Inst::Const { .. } | Inst::Abort { .. } => {}
            Inst::Unary { arg, .. } => out.push(*arg),
            Inst::Binary { lhs, rhs, .. } => {
                out.push(*lhs);
                out.push(*rhs);
            }
            Inst::MakeStruct { fields, .. } | Inst::MakeEnum { fields, .. } => {
                out.extend_from_slice(fields)
            }
            Inst::MakeArray { elems, .. } => out.extend_from_slice(elems),
            Inst::MakeClosure { env, .. } => out.extend(env.iter().map(|e| e.value)),
            Inst::GetField { agg, .. }
            | Inst::GetPayload { agg, .. }
            | Inst::Unbox { agg, .. }
            | Inst::GetTag { agg, .. } => out.push(*agg),
            Inst::ArrayLen { array, .. } => out.push(*array),
            Inst::ArrayGet {
                array,
                index: other,
                ..
            }
            | Inst::ArraySlice {
                array, from: other, ..
            }
            | Inst::ArrayPrefix {
                array, len: other, ..
            } => {
                out.push(*array);
                out.push(*other);
            }
            Inst::ArrayAlloc { len, .. } => out.push(*len),
            Inst::ArraySet {
                array,
                index,
                value,
                ..
            } => {
                out.push(*array);
                out.push(*index);
                out.push(*value);
            }
            Inst::Call { args, .. } => out.extend_from_slice(args),
            Inst::CallIntrinsic { args, .. } => out.extend_from_slice(args),
            Inst::Parallel(p) => out.extend_from_slice(&[p.sched, p.ctx, p.items, p.step]),
            Inst::Handover(h) => out.extend(h.operands()),
            Inst::CallIndirect { callee, args, .. } => {
                out.push(*callee);
                out.extend_from_slice(args);
            }
            Inst::ShowPrim { value, .. } => out.push(*value),
            Inst::IncRef { value } | Inst::DecRef { value, .. } => out.push(*value),
        }
    }

    /// Reads `to` wherever this instruction read `old`.
    pub fn rename(&mut self, old: ValueId, to: ValueId) {
        self.operands_mut(renamer(old, to));
    }

    /// Calls `swap` on each value this instruction reads, to change in place.
    pub fn operands_mut(&mut self, mut swap: impl FnMut(&mut ValueId)) {
        let swap = &mut swap;
        match self {
            Inst::Const { .. } | Inst::Abort { .. } => {}
            Inst::Unary { arg: v, .. }
            | Inst::GetField { agg: v, .. }
            | Inst::GetPayload { agg: v, .. }
            | Inst::Unbox { agg: v, .. }
            | Inst::GetTag { agg: v, .. }
            | Inst::ArrayLen { array: v, .. }
            | Inst::ArrayAlloc { len: v, .. }
            | Inst::ShowPrim { value: v, .. }
            | Inst::IncRef { value: v }
            | Inst::DecRef { value: v } => swap(v),
            Inst::Binary { lhs: a, rhs: b, .. }
            | Inst::ArrayGet {
                array: a, index: b, ..
            }
            | Inst::ArraySlice {
                array: a, from: b, ..
            }
            | Inst::ArrayPrefix {
                array: a, len: b, ..
            } => {
                swap(a);
                swap(b);
            }
            Inst::ArraySet {
                array,
                index,
                value,
                ..
            } => [array, index, value].into_iter().for_each(swap),
            Inst::MakeStruct { fields: vs, .. }
            | Inst::MakeEnum { fields: vs, .. }
            | Inst::MakeArray { elems: vs, .. }
            | Inst::Call { args: vs, .. } => vs.iter_mut().for_each(swap),
            Inst::CallIntrinsic { args, .. } => args.iter_mut().for_each(swap),
            Inst::MakeClosure { env, .. } => env.iter_mut().for_each(|e| swap(&mut e.value)),
            Inst::Parallel(p) => [&mut p.sched, &mut p.ctx, &mut p.items, &mut p.step]
                .into_iter()
                .for_each(swap),
            Inst::Handover(h) => h.args.iter_mut().chain([&mut h.closure]).for_each(swap),
            Inst::CallIndirect { callee, args, .. } => {
                swap(callee);
                args.iter_mut().for_each(swap);
            }
        }
    }

    /// [`Inst::results`], to change in place.
    pub fn results_mut(&mut self) -> Option<&mut ValueId> {
        match self {
            Inst::Const { dest, .. }
            | Inst::Unary { dest, .. }
            | Inst::Binary { dest, .. }
            | Inst::MakeStruct { dest, .. }
            | Inst::MakeEnum { dest, .. }
            | Inst::MakeArray { dest, .. }
            | Inst::MakeClosure { dest, .. }
            | Inst::GetField { dest, .. }
            | Inst::GetPayload { dest, .. }
            | Inst::Unbox { dest, .. }
            | Inst::GetTag { dest, .. }
            | Inst::ArrayLen { dest, .. }
            | Inst::ArrayGet { dest, .. }
            | Inst::ArraySlice { dest, .. }
            | Inst::ArrayAlloc { dest, .. }
            | Inst::ArrayPrefix { dest, .. }
            | Inst::ShowPrim { dest, .. }
            | Inst::Call { dest, .. }
            | Inst::CallIndirect { dest, .. }
            | Inst::CallIntrinsic { dest, .. } => Some(dest),
            Inst::Parallel(p) => Some(&mut p.dest),
            Inst::Handover(h) => Some(&mut h.dest),
            Inst::IncRef { .. }
            | Inst::DecRef { .. }
            | Inst::Abort { .. }
            | Inst::ArraySet { .. } => None,
        }
    }
}

/// Makes a value that read `old` read `to`.
fn renamer(old: ValueId, to: ValueId) -> impl Fn(&mut ValueId) + Copy {
    move |v| {
        if *v == old {
            *v = to;
        }
    }
}

// ---------------------------------------------------------------------------
// Blocks and terminators
// ---------------------------------------------------------------------------

/// One edge: where control goes, and what the destination's parameters are
/// bound to on *this* edge.
///
/// Per-edge arguments are why there is no critical-edge splitting anywhere in
/// this design: the case that forces edge splitting in a mutable-slot IR — two
/// predecessors wanting different values in one slot — is unrepresentable here.
#[derive(Clone, Debug)]
pub struct Target {
    pub block: BlockId,
    pub args: Vec<ValueId>,
}

impl Target {
    pub fn new(block: BlockId, args: Vec<ValueId>) -> Target {
        Target { block, args }
    }

    /// An edge to a block with no parameters.
    pub fn to(block: BlockId) -> Target {
        Target {
            block,
            args: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Term {
    Jump(Target),
    Branch {
        cond: ValueId,
        then: Target,
        else_: Target,
    },
    /// A discriminant switch. `default` is `None` where the middle end proved
    /// the table total, which for an enum is always; `Profile::defensive_aborts`
    /// is what decides whether a backend emits an unreachable default anyway.
    Switch {
        on: ValueId,
        cases: Vec<(u64, Target)>,
        default: Option<Target>,
    },
    Return(ValueId),
    Unreachable,
}

impl Term {
    /// Every edge out of the block, in order: a branch's `then` before its
    /// `else`, a switch's cases before its default.
    ///
    /// An iterator rather than a `Vec`, because every pass over a CFG asks
    /// this of every block, and a `Vec` per question was an allocation per
    /// block per pass.
    pub fn targets(&self) -> impl Iterator<Item = &Target> + Clone {
        // Up to two plain edges, then a switch's cases and its default.
        type Edges<'t> = (
            [Option<&'t Target>; 2],
            &'t [(u64, Target)],
            Option<&'t Target>,
        );
        let (pair, cases, default): Edges<'_> = match self {
            Term::Jump(t) => ([Some(t), None], &[], None),
            Term::Branch { then, else_, .. } => ([Some(then), Some(else_)], &[], None),
            Term::Switch { cases, default, .. } => ([None, None], cases, default.as_ref()),
            Term::Return(_) | Term::Unreachable => ([None, None], &[], None),
        };
        pair.into_iter()
            .flatten()
            .chain(cases.iter().map(|(_, t)| t))
            .chain(default)
    }

    /// [`Term::targets`], to change in place.
    pub fn targets_mut(&mut self) -> impl Iterator<Item = &mut Target> {
        let (pair, cases, default) = match self {
            Term::Jump(t) => ([Some(t), None], &mut [][..], None),
            Term::Branch { then, else_, .. } => ([Some(then), Some(else_)], &mut [][..], None),
            Term::Switch { cases, default, .. } => ([None, None], &mut cases[..], default.as_mut()),
            Term::Return(_) | Term::Unreachable => ([None, None], &mut [][..], None),
        };
        pair.into_iter()
            .flatten()
            .chain(cases.iter_mut().map(|(_, t)| t))
            .chain(default)
    }

    /// Reads `to` wherever this terminator or one of its edges read `old`.
    pub fn rename(&mut self, old: ValueId, to: ValueId) {
        let swap = renamer(old, to);
        match self {
            Term::Branch { cond: v, .. } | Term::Switch { on: v, .. } | Term::Return(v) => swap(v),
            Term::Jump(_) | Term::Unreachable => {}
        }
        self.targets_mut()
            .flat_map(|t| t.args.iter_mut())
            .for_each(swap);
    }

    /// The `k`th of [`Term::targets`], without walking the ones before it.
    pub fn target(&self, k: usize) -> Option<&Target> {
        match self {
            Term::Jump(t) => (k == 0).then_some(t),
            Term::Branch { then, else_, .. } => match k {
                0 => Some(then),
                1 => Some(else_),
                _ => None,
            },
            Term::Switch { cases, default, .. } => match cases.get(k) {
                Some((_, t)) => Some(t),
                None if k == cases.len() => default.as_ref(),
                None => None,
            },
            Term::Return(_) | Term::Unreachable => None,
        }
    }

    /// The values read by the terminator itself, not counting block arguments.
    pub fn operands(&self, out: &mut Vec<ValueId>) {
        crate::profile::work(crate::profile::Work::OperandListsRead, 1);
        match self {
            Term::Jump(_) | Term::Unreachable => {}
            Term::Branch { cond, .. } => out.push(*cond),
            Term::Switch { on, .. } => out.push(*on),
            Term::Return(v) => out.push(*v),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    /// The parameters, which are this block's phis in the other notation.
    /// Their types are in [`Code`], because a value's type is written down
    /// once.
    pub params: Vec<ValueId>,
    pub insts: Vec<Inst>,
    pub term: Term,
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

/// The flattened signature. Aggregates are one entry each here and are
/// flattened into scalar leaves by the backend, from the layout table — see
/// the module header.
#[derive(Clone, Debug)]
pub struct Signature {
    pub params: Vec<Type>,
    /// `()` included — a zero-sized result is dropped where the machine
    /// signature is built, with the zero-sized parameters, rather than here.
    pub ret: Type,
}

/// Whether the callee takes a reference count for a parameter or relies on the
/// caller's, as `middle::rc` plans it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ownership {
    Own,
    Borrow,
}

/// An [`Ownership`] as a backend reads it: a borrowed parameter names the
/// aggregate whose count the caller keeps, since only an aggregate is counted.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Passing {
    Own,
    Borrow(Agg),
}

/// What SPEC 10.4's purity theorem says about a function, which is what the
/// LLVM backend turns into `memory(...)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purity {
    /// No `ctx`, no effect-carrying `self`, cannot abort: `memory(none)`.
    Pure,
    /// Bounded only by `Allocator`, which is inaccessible memory.
    Allocating,
    /// Bounded by an observable effect: no memory attribute at all.
    Effectful,
}

/// What a backend may assume about a function.
///
/// Every field is *conservative* out of `lower` alone: owning every parameter,
/// `Effectful` and abort-capable are all the answer that costs
/// performance and cannot be wrong. `middle::rc` computes the ownership column
/// and the two effect fixpoints, and `lower` copies them on from its plan;
/// where a field keeps the conservative answer, LLVM emits fewer attributes and
/// the debug backend emits more reference counting, which is the correct
/// direction to be wrong in.
///
/// `nounwind` is not a field. It is true of every function in the language —
/// there is no unwinding at all (SPEC 6.9) — and a constant stored per
/// function is a constant somebody eventually sets to `false`.
#[derive(Clone, Debug)]
pub struct Facts {
    /// One per [`Signature::params`] entry.
    pub params: Vec<Passing>,
    pub purity: Purity,
    /// Whether the function, or anything it calls, can reach `buri_abort`.
    pub can_abort: bool,
    /// Whether the answer is part of a borrowed argument, handed back with no
    /// count of its own (`rc::infer_lent`), rather than a block of its own.
    pub lends: bool,
}

/// What a function *is*: blocks, or a symbol the runtime supplies.
///
/// The third case `monomorphize::FuncKind` has — `Unbuilt` — is not here.
/// Lowering turns one into a body that aborts, because reaching one at run
/// time is a compiler bug and an abort is what says so at the site rather than
/// at the far end of a `return 0`.
#[derive(Clone, Debug)]
pub enum Body {
    Code(Code),
    /// An intrinsic key, by its id in [`Program::runtimes`]. The backend
    /// declares an import and defines nothing.
    Runtime(Runtime),
}

/// A [`Body::Runtime`]: the key, and how its result comes back.
#[derive(Clone, Copy, Debug)]
pub struct Runtime {
    pub key: RuntimeId,
    pub answer: Answer,
}

/// The blocks of one function, and the type of every value in it.
#[derive(Clone, Debug)]
pub struct Code {
    /// `blocks[0]` is the entry, which [`Code::new`] makes, and nothing
    /// branches to it: the entry's parameters are the function's parameters,
    /// and both backends forbid a branch to their entry block. A loop header is
    /// therefore always a second block (see `lower`'s tail-call loops).
    ///
    /// No block branches to itself: a back edge comes from a loop's body,
    /// which `lower` always opens in a block of its own after the header. And
    /// the entry reaches every block, because `lower` ends with
    /// [`Code::retain_reachable`].
    blocks: Vec<Block>,
    /// One row per value, by id. A value is defined exactly once, so this is
    /// the one place its type is written down.
    values: Vec<Type>,
    /// Each [`Site`]'s `file:line:col`, by index: what an abort there prints
    /// under its reason.
    sites: Vec<Box<str>>,
}

impl BlockId {
    /// The block [`Code::new`] makes first.
    pub const ENTRY: BlockId = BlockId(0);
}

/// A row per value of one [`Code`], made by [`Code::per_value`].
///
/// Values are only ever added, so a table made from a code covers every id
/// that code had minted when it was made.
#[derive(Clone, Debug)]
pub struct PerValue<T>(Vec<T>);

/// A row per block of one [`Code`], made by [`Code::per_block`].
#[derive(Debug)]
pub struct PerBlock<T>(Vec<T>);

/// A row per type of one [`TypeList`], made by [`TypeList::per_type`].
///
/// Types are only ever interned, so a table made from a list covers every id
/// that list had minted when it was made.
#[derive(Debug)]
pub struct PerType<T>(Vec<T>);

macro_rules! side_table {
    ($table:ident, $id:ident) => {
        #[expect(
            clippy::indexing_slicing,
            reason = "only the code mints an id, and the table has a row for every id it had"
        )]
        impl<T> $table<T> {
            pub fn get(&self, id: $id) -> &T {
                &self.0[id.index()]
            }

            pub fn get_mut(&mut self, id: $id) -> &mut T {
                &mut self.0[id.index()]
            }

            pub fn iter(&self) -> impl Iterator<Item = ($id, &T)> {
                self.0.iter().enumerate().map(|(i, t)| ($id::at(i), t))
            }

            pub fn iter_mut(&mut self) -> impl Iterator<Item = ($id, &mut T)> {
                self.0.iter_mut().enumerate().map(|(i, t)| ($id::at(i), t))
            }
        }
    };
}

impl<T> Default for PerValue<T> {
    fn default() -> Self {
        PerValue(Vec::new())
    }
}

impl<T> Default for PerBlock<T> {
    fn default() -> Self {
        PerBlock(Vec::new())
    }
}

impl<T> Default for PerType<T> {
    fn default() -> Self {
        PerType(Vec::new())
    }
}

side_table!(PerValue, ValueId);
side_table!(PerBlock, BlockId);
side_table!(PerType, TypeId);

#[expect(
    clippy::indexing_slicing,
    reason = "only `value` and `push_block` mint an id, at the length the table then grows past; `retain_reachable` renumbers every id it keeps"
)]
impl Code {
    /// A new [`Site`] at `place`, a `file:line:col`.
    pub fn site(&mut self, place: String) -> Site {
        let site = Site(u32::try_from(self.sites.len()).unwrap_or(u32::MAX));
        self.sites.push(place.into_boxed_str());
        site
    }

    /// The `file:line:col` a [`Site`] names, or `None` for [`Site::NONE`].
    pub fn site_place(&self, site: Site) -> Option<&str> {
        self.sites.get(site.0 as usize).map(|s| &**s)
    }

    /// Every site's `file:line:col`, by index.
    pub fn sites(&self) -> &[Box<str>] {
        &self.sites
    }

    /// Code whose entry takes `params`.
    pub fn new(params: &[Type]) -> Code {
        let mut code = Code {
            blocks: Vec::new(),
            values: Vec::new(),
            sites: Vec::new(),
        };
        code.block(params);
        code
    }

    /// Rewrites every `TypeId` this code holds through `remap`, which maps a
    /// local interner's ids to a whole-program one's. `lower` builds each
    /// function against a private interner, across the cores, and folds the
    /// interners together afterwards; this is how a function's ids follow. The
    /// places a `TypeId` reaches are a value's [`Type`] and the kind-typed id an
    /// instruction carries.
    pub fn remap_types(&mut self, remap: &Remap) {
        for ty in &mut self.values {
            remap.ty(ty);
        }
        for inst in self.blocks.iter_mut().flat_map(|b| b.insts.iter_mut()) {
            match inst {
                Inst::MakeStruct { ty, .. }
                | Inst::GetField { ty, .. }
                | Inst::MakeClosure {
                    env: Some(Env { ty, .. }),
                    ..
                } => *ty = remap.rec(*ty),
                Inst::MakeEnum { ty, .. }
                | Inst::GetPayload { ty, .. }
                | Inst::Unbox { ty, .. }
                | Inst::GetTag { ty, .. } => *ty = remap.enum_ty(*ty),
                Inst::MakeArray { ty, .. }
                | Inst::ArrayGet { ty, .. }
                | Inst::ArraySlice { ty, .. }
                | Inst::ArrayAlloc { ty, .. }
                | Inst::ArraySet { ty, .. }
                | Inst::ArrayPrefix { ty, .. } => *ty = remap.list(*ty),
                Inst::CallIntrinsic { answer, .. } => *answer = remap.answer(*answer),
                Inst::Parallel(p) => p.answer = remap.answer(p.answer),
                Inst::Handover(h) => h.answer = remap.answer(h.answer),
                _ => {}
            }
        }
    }

    /// Rewrites every [`IntrinsicId`] this code holds through `remap`, which
    /// maps a function's own key table onto the program's, as
    /// [`Code::remap_types`] does for its types.
    pub fn remap_intrinsics(&mut self, remap: &Dense<IntrinsicId, IntrinsicId>) {
        for inst in self.blocks.iter_mut().flat_map(|b| b.insts.iter_mut()) {
            if let Inst::CallIntrinsic { key, .. } = inst {
                *key = *remap.get(*key);
            }
        }
    }

    /// Rewrites every [`FuncIdx`] this code names through `remap`, as
    /// [`Code::remap_types`] does for its types: for code another program
    /// lowered, whose callees have other ids here.
    pub fn remap_funcs(&mut self, mut remap: impl FnMut(FuncIdx) -> FuncIdx) {
        for inst in self.blocks.iter_mut().flat_map(|b| b.insts.iter_mut()) {
            if let Inst::Call { func, .. } | Inst::MakeClosure { func, .. } = inst {
                *func = remap(*func);
            }
        }
    }

    /// The type of a value.
    ///
    /// Nothing removes a row — [`Code::retain_reachable`] drops blocks and
    /// leaves the value table alone precisely so that this stays true.
    pub fn ty_of(&self, v: ValueId) -> Type {
        self.values[v.index()]
    }

    pub fn values(&self) -> usize {
        self.values.len()
    }

    /// Every value, in id order.
    pub fn value_ids(&self) -> impl Iterator<Item = ValueId> {
        (0..self.values.len()).map(ValueId::at)
    }

    /// A row per value, each `init`.
    pub fn per_value<T: Clone>(&self, init: T) -> PerValue<T> {
        PerValue(vec![init; self.values.len()])
    }

    /// A row per block, each `init`.
    pub fn per_block<T: Clone>(&self, init: T) -> PerBlock<T> {
        PerBlock(vec![init; self.blocks.len()])
    }

    /// [`Code::per_value`], in `spare`'s storage, which is left empty.
    pub fn per_value_in<T: Clone>(&self, spare: &mut PerValue<T>, init: T) -> PerValue<T> {
        let mut rows = std::mem::take(&mut spare.0);
        rows.clear();
        rows.resize(self.values.len(), init);
        PerValue(rows)
    }

    /// [`Code::per_value_in`] that refills nothing: the rows `spare` has keep
    /// what an earlier code wrote, and only the rows it lacks are `init`. For
    /// a table whose rows say themselves whether they are this code's.
    pub fn per_value_kept<T: Clone>(&self, spare: &mut PerValue<T>, init: T) -> PerValue<T> {
        let mut rows = std::mem::take(&mut spare.0);
        if rows.len() < self.values.len() {
            crate::profile::work(
                crate::profile::Work::StampedRowsCleared,
                self.values.len().saturating_sub(rows.len()),
            );
            rows.resize(self.values.len(), init);
        }
        PerValue(rows)
    }

    /// A row per value, from each value in order, in `spare`'s storage, which
    /// is left empty.
    pub fn per_value_from<T>(
        &self,
        spare: &mut PerValue<T>,
        f: impl FnMut(ValueId) -> T,
    ) -> PerValue<T> {
        let mut rows = std::mem::take(&mut spare.0);
        rows.clear();
        rows.extend(self.value_ids().map(f));
        PerValue(rows)
    }

    /// [`Code::per_block`], in `spare`'s storage, which is left empty.
    pub fn per_block_in<T: Clone>(&self, spare: &mut PerBlock<T>, init: T) -> PerBlock<T> {
        let mut rows = std::mem::take(&mut spare.0);
        rows.clear();
        rows.resize(self.blocks.len(), init);
        PerBlock(rows)
    }

    /// A row per block, from each block in order.
    pub fn map_blocks<T>(&self, f: impl FnMut((BlockId, &Block)) -> T) -> PerBlock<T> {
        PerBlock(self.iter().map(f).collect())
    }

    /// Mints a value of a type.
    pub fn value(&mut self, ty: Type) -> ValueId {
        let id = ValueId::at(self.values.len());
        self.values.push(ty);
        id
    }

    /// Appends a block taking these parameter types, and returns it. The
    /// parameters are minted here, so a block's parameters and their types
    /// cannot fall out of step.
    pub fn block(&mut self, params: &[Type]) -> BlockId {
        let ps: Vec<ValueId> = params.iter().map(|t| self.value(*t)).collect();
        self.push_block(ps)
    }

    /// A block of `N` parameters, with the values they are, so a caller that
    /// needs them never reads them back out of the block.
    pub fn block_of<const N: usize>(&mut self, params: [Type; N]) -> (BlockId, [ValueId; N]) {
        let values = params.map(|t| self.value(t));
        (self.push_block(values.to_vec()), values)
    }

    fn push_block(&mut self, params: Vec<ValueId>) -> BlockId {
        let id = BlockId::at(self.blocks.len());
        self.blocks.push(Block {
            params,
            insts: Vec::new(),
            term: Term::Unreachable,
        });
        id
    }

    /// Puts `n` empty blocks in right after `after`, and returns them. Every
    /// later block moves along by `n`, and the jumps to it with it, so a jump
    /// to an earlier block is still a way back.
    pub fn open_after(&mut self, after: BlockId, n: usize) -> Vec<BlockId> {
        let at = after.index().saturating_add(1);
        for t in self.blocks.iter_mut().flat_map(|b| b.term.targets_mut()) {
            if t.block.index() >= at {
                t.block = BlockId::at(t.block.index().saturating_add(n));
            }
        }
        let empty = (0..n).map(|_| Block {
            params: Vec::new(),
            insts: Vec::new(),
            term: Term::Unreachable,
        });
        self.blocks.splice(at..at, empty);
        (at..at.saturating_add(n)).map(BlockId::at).collect()
    }

    pub fn get(&self, b: BlockId) -> &Block {
        &self.blocks[b.index()]
    }

    pub fn get_mut(&mut self, b: BlockId) -> &mut Block {
        &mut self.blocks[b.index()]
    }

    pub fn entry(&self) -> &Block {
        self.get(BlockId::ENTRY)
    }

    /// The blocks, in id order.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The blocks, in id order, to change in place.
    pub fn blocks_mut(&mut self) -> &mut [Block] {
        &mut self.blocks
    }

    /// Every block with its id, in id order.
    pub fn iter(&self) -> impl Iterator<Item = (BlockId, &Block)> {
        self.blocks
            .iter()
            .enumerate()
            .map(|(i, b)| (BlockId::at(i), b))
    }

    /// The predecessors of every block, in block order.
    pub fn preds(&self) -> PerBlock<Vec<BlockId>> {
        let mut preds = self.per_block(Vec::new());
        for (id, b) in self.iter() {
            for t in b.term.targets() {
                preds.get_mut(t.block).push(id);
            }
        }
        preds
    }

    /// Which blocks the entry reaches.
    pub fn reachable(&self) -> PerBlock<bool> {
        let mut seen = self.per_block(false);
        let mut stack = vec![BlockId::ENTRY];
        while let Some(b) = stack.pop() {
            let s = seen.get_mut(b);
            if !*s {
                *s = true;
                stack.extend(self.get(b).term.targets().map(|t| t.block));
            }
        }
        seen
    }

    /// Drops every block the entry does not reach, renumbering the rest in
    /// place.
    ///
    /// Lowering produces unreachable blocks routinely and on purpose: an
    /// expression after an `abort`, a `match` arm after one that diverges, and
    /// the continuation of a tail call that became a back edge are all lowered
    /// into a fresh block nothing jumps to, which is what lets an expression
    /// that does not return a value still *be* a value in the tree. Removing
    /// them here rather than teaching every producer to stop early keeps the
    /// producers straight-line, and it is why the printed CFG has no dead
    /// blocks in it.
    ///
    /// The value table is left alone. A value defined in a dropped block is
    /// used only in dropped blocks — that is what dominance means — so nothing
    /// dangles, and renumbering values would invalidate every id a caller
    /// holds for no gain.
    /// Returns where a block jumps to one that does nothing but return.
    ///
    /// A block with no instructions whose terminator is `Return(v)` returns
    /// its argument for `v` where `v` is one of its parameters, and `v` itself
    /// otherwise, since `v`'s definition then dominates every block that
    /// jumps there. So each `Jump` to such a block becomes that `Return`, and
    /// the value a native backend returns is defined where it is returned,
    /// rather than in a predecessor and copied through the block's parameter.
    /// Answers whether any jump became a return; the blocks no edge reaches
    /// any more are [`Code::retain_reachable`]'s to drop.
    pub fn return_in_place(&mut self) -> bool {
        let bare = |b: &Block| b.insts.is_empty() && matches!(b.term, Term::Return(_));
        if !self.blocks.iter().any(bare) {
            return false;
        }
        let returns: Vec<Option<ValueId>> = self
            .blocks
            .iter()
            .map(|b| {
                let Term::Jump(t) = &b.term else { return None };
                let to = self.get(t.block);
                let Term::Return(v) = to.term else {
                    return None;
                };
                let arg = to.params.iter().zip(&t.args).find(|(p, _)| **p == v);
                to.insts.is_empty().then(|| arg.map_or(v, |(_, a)| *a))
            })
            .collect();
        let mut folded = false;
        for (b, r) in self.blocks.iter_mut().zip(returns) {
            if let Some(v) = r {
                b.term = Term::Return(v);
                folded = true;
            }
        }
        folded
    }

    pub fn retain_reachable(&mut self) {
        let keep = self.reachable();
        // A kept block's new id; a dropped block's is never read, because
        // only a reachable block's successors are retargeted, and they are
        // reachable too.
        let mut renumber = self.per_block(BlockId::ENTRY);
        let mut next = 0;
        for (id, k) in keep.iter() {
            if *k {
                *renumber.get_mut(id) = BlockId::at(next);
                next = next.saturating_add(1);
            }
        }
        let mut kept = keep.0.iter();
        self.blocks
            .retain(|_| kept.next().copied().unwrap_or(false));
        for b in &mut self.blocks {
            for t in b.term.targets_mut() {
                t.block = *renumber.get(t.block);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Func {
    /// The symbol the linker sees, from `monomorphize::Func::symbol`.
    pub symbol: String,
    /// `module:owner.name`, for a backtrace and for the printer.
    pub debug_name: String,
    pub sig: Signature,
    pub facts: Facts,
    /// Whether the first parameter is an environment, which a closure's
    /// `env` word holds: `closures` lifted this function out of a lambda.
    pub env: bool,
    /// The codegen unit this function belongs to: an index into
    /// [`Program::units`].
    pub unit: u32,
    pub body: Body,
    pub span: Span,
}

impl Func {
    pub fn code(&self) -> Option<&Code> {
        match &self.body {
            Body::Code(c) => Some(c),
            Body::Runtime(_) => None,
        }
    }

    /// [`Func::code`], to change in place.
    pub fn code_mut(&mut self) -> Option<&mut Code> {
        match &mut self.body {
            Body::Code(c) => Some(c),
            Body::Runtime(_) => None,
        }
    }

    /// The runtime key this function's body is, where it is one.
    pub fn runtime(&self) -> Option<Runtime> {
        match &self.body {
            Body::Runtime(r) => Some(*r),
            Body::Code(_) => None,
        }
    }
}

/// One program's worth of CFGs: what `middle::lower` produces and what both
/// native backends consume.
pub struct Program {
    /// One per `monomorphize::Func`, under the same id, so a `FuncIdx` in an
    /// [`Inst::Call`] means the same thing on both sides of the lowering.
    pub funcs: Dense<FuncIdx, Func>,
    /// Codegen units, in first-appearance order: `core_list`, `main`. The
    /// object file for unit `u` is `units[u].o`.
    pub units: Vec<Unit>,
    /// Every source type the IR names, interned.
    pub types: TypeList,
    /// Whether any value of this program can come to be reachable from a
    /// second thread — `middle::rc::crosses_tasks`, carried here because both
    /// native backends need it at their **entry points**, which is the one
    /// place in an artifact that is not a function of any one `Func`.
    ///
    /// True makes `main` call `buri_rt_values_may_cross_tasks`, which marks
    /// every block the program allocates and lets `Tasks.parallel` fan its
    /// steps out. False emits nothing, and a program that emits nothing is the
    /// program it was before track G — the *safe* answer either way, because
    /// the runtime's fan-out is gated on the same latch.
    pub crosses_tasks: bool,
    /// The generated `Equal` for each type a reactive **cell** holds, where
    /// `middle::derives` generated one.
    ///
    /// `ui/signal`'s rule is that writing a value equal to the one a cell holds
    /// re-runs nothing, and `==` is structural (SPEC 7.2) — so the runtime,
    /// which holds a cell as bytes, cannot decide it: two equal strings are two
    /// pointers. What the graph is handed instead is a comparison **at the
    /// type**, and this is where a backend finds the function to wrap in one
    /// (`cli/runtime/ui.rs`'s `Equal`, `runtime_table.rs`'s `Extra::Owned`).
    ///
    /// Keyed by the source type rather than by the call site, because the two
    /// keys that carry it — `signal` and `write` — name that type in a bare
    /// argument and there is one comparison per type however many cells hold
    /// one. Empty for every program with no signals, and for every program the
    /// JavaScript backend compiles: `middle::run` does not run `derives`.
    pub cell_equal: HashMap<Ty, FuncIdx>,
    /// Every key an [`Inst::CallIntrinsic`] names, once each.
    pub intrinsics: Dense<IntrinsicId, Box<str>>,
    /// Every key a [`Body::Runtime`] names, once each. A table of its own
    /// rather than [`Program::intrinsics`] because a backend answers the two
    /// differently: a call is emitted where it stands, and a runtime body is a
    /// function.
    pub runtimes: Dense<RuntimeId, Box<str>>,
    /// Where the program starts.
    pub roots: Roots,
}

/// Where a program starts: a binary's `main`, or a test binary's `test`
/// blocks. Only one of them exists in any program, and each takes nothing.
#[derive(Clone, Debug)]
pub enum Roots {
    Main(Main),
    Tests(Vec<Root>),
}

/// A binary's `main`, and the `Result<(), Str>` it answers.
#[derive(Clone, Copy, Debug)]
pub struct Main {
    pub root: Root,
    pub ret: EnumTy,
}

impl Program {
    /// The key an [`Inst::CallIntrinsic`] names.
    pub fn intrinsic(&self, id: IntrinsicId) -> &str {
        self.intrinsics.get(id)
    }

    /// The key a [`Body::Runtime`] names.
    pub fn runtime(&self, id: RuntimeId) -> &str {
        self.runtimes.get(id)
    }

    /// The runtime key a function's body is, where it is one.
    pub fn runtime_key(&self, func: &Func) -> Option<&str> {
        func.runtime().map(|r| self.runtime(r.key))
    }

    pub fn type_info(&self, id: TypeId) -> &TypeInfo {
        self.types.get(id)
    }

    pub fn unit_name(&self, unit: u32) -> &str {
        self.units
            .get(unit as usize)
            .map_or("?", |u| u.name.as_str())
    }
}

/// One codegen unit.
#[derive(Clone)]
pub struct Unit {
    pub name: String,
    /// The index of every function the unit owns, ascending — exactly the
    /// order and membership `funcs.iter().filter(|f| f.unit == u)` yields.
    /// That equivalence is load-bearing: both native backends derive a
    /// `codegen` cache key by concatenating the rendered text of a unit's
    /// functions, and a different order is a different key.
    pub funcs: Vec<FuncIdx>,
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

/// Stops the build with an internal error if one function is malformed.
///
/// This is not a debug assertion that fires in a developer's build and is
/// absent in a user's: a backend calls it behind `cfg!(debug_assertions)`
/// (`stencil/mod.rs::emit_units`), so every debug build checks the IR it was
/// handed. Each check is a claim about the lowering, which no input can break.
///
/// What it checks, and why each one is a bug worth a check rather than a
/// convention worth a comment:
///
///  * **Every edge's arguments match the destination's parameters**, in count
///    and in type. This is the whole of the block-parameter contract, and it is
///    what LLVM's phi construction reads directly — a mismatch there is an
///    `add_incoming` with the wrong arity, which LLVM accepts and miscompiles.
///  * **Every value is defined before it is used**, in the dominance sense.
///    An SSA form where that does not hold is one where a backend's own
///    verifier reports "instruction result used before definition" a wave
///    later, with no lowering site to point at.
///  * **Every value is defined exactly once.**
///  * **An abort ends its block.** `buri_abort` does not return, so anything
///    after it in the same block is unreachable code the backends would have
///    to invent a rule for.
///
/// Critical edges are *not* checked for, because the design does not forbid
/// them: a per-edge argument list is what makes them harmless.
#[expect(
    clippy::single_match,
    reason = "match avoids branch-coverage counters on invariant checks"
)]
fn verify_func(program: &Program, func: &Func) {
    let Some(code) = func.code() else { return };
    let name = &func.debug_name;
    let holds = |ok: bool, why: &dyn Fn() -> String| {
        invariant_with(ok, || {
            format!("the lowered IR is malformed: {name}: {}", why())
        });
    };

    // Entry parameters are the signature's parameters.
    let entry = code.entry();
    holds(entry.params.len() == func.sig.params.len(), &|| {
        format!(
            "the entry block takes {} parameters and the signature declares {}",
            entry.params.len(),
            func.sig.params.len()
        )
    });
    for (i, (p, t)) in entry.params.iter().zip(func.sig.params.iter()).enumerate() {
        holds(code.ty_of(*p) == *t, &|| {
            format!(
                "entry parameter {i} is {:?} and the signature says {t:?}",
                code.ty_of(*p)
            )
        });
    }

    // One definition per value, and where.
    //
    // A position is `0` for a block parameter and `1 + index` for an
    // instruction result, so that "defined earlier in the same block" is a
    // comparison rather than two cases.
    let mut def: PerValue<Option<(usize, usize)>> = code.per_value(None);
    let mut define = |v: ValueId, at: (usize, usize)| {
        let slot = def.get_mut(v);
        holds(slot.is_none(), &|| format!("v{v} is defined twice"));
        *slot = Some(at);
    };
    for (bi, b) in code.blocks.iter().enumerate() {
        for p in &b.params {
            define(*p, (bi, 0));
        }
        for (ii, inst) in b.insts.iter().enumerate() {
            for r in inst.results() {
                define(*r, (bi, ii.saturating_add(1)));
            }
        }
    }

    // Aborts end their block, and nothing else does; every instruction obeys
    // operand/result type and aggregate-bounds invariants.
    for (bi, b) in code.blocks.iter().enumerate() {
        for (ii, inst) in b.insts.iter().enumerate() {
            match inst {
                Inst::Call {
                    dest,
                    func: callee,
                    args,
                } => {
                    let c = program.funcs.get(*callee);
                    holds(args.len() == c.sig.params.len(), &|| {
                        format!(
                            "b{bi} calls {} with {} arguments and it takes {}",
                            c.debug_name,
                            args.len(),
                            c.sig.params.len()
                        )
                    });
                    let shared_derive = is_shape_shared_derive_symbol(&c.symbol);
                    for (ai, (arg, param_ty)) in args.iter().zip(c.sig.params.iter()).enumerate() {
                        let arg_ty = code.ty_of(*arg);
                        let compatible = (arg_ty == *param_ty)
                            | (shared_derive & same_ir_agg_kind(arg_ty, *param_ty));
                        holds(compatible, &|| {
                            format!(
                                "b{bi} calls {} arg {ai} with type {:?}, expected {:?}",
                                c.debug_name, arg_ty, param_ty
                            )
                        });
                    }
                    holds(code.ty_of(*dest) == c.sig.ret, &|| {
                        format!(
                            "b{bi} calls {} into {:?}, expected return {:?}",
                            c.debug_name,
                            code.ty_of(*dest),
                            c.sig.ret
                        )
                    });
                }
                Inst::CallIndirect { callee, .. } => {
                    holds(
                        matches!(code.ty_of(*callee), Type::Agg(Agg::Fn(_))),
                        &|| {
                            format!(
                                "b{bi} CallIndirect callee has non-function type {:?}",
                                code.ty_of(*callee)
                            )
                        },
                    );
                }
                Inst::Unary {
                    dest,
                    op,
                    prim,
                    arg,
                    ..
                } => match op {
                    UnOp::FromBool => {
                        holds(
                            (*prim == Scalar::Bool)
                                & (code.ty_of(*arg) == Type::I1)
                                & (code.ty_of(*dest) == Type::I64),
                            &|| {
                                format!(
                                    "b{bi} Unary FromBool at {:?} has arg {:?}, dest {:?}, expected Bool I1 -> I64",
                                    prim,
                                    code.ty_of(*arg),
                                    code.ty_of(*dest),
                                )
                            },
                        );
                    }
                    _ => match Type::of_prim(prim.prim()) {
                        Some(expected) => {
                            holds(
                                (code.ty_of(*arg) == expected) & (code.ty_of(*dest) == expected),
                                &|| {
                                    format!(
                                        "b{bi} Unary at {:?} has arg {:?}, dest {:?}, expected {:?}",
                                        prim,
                                        code.ty_of(*arg),
                                        code.ty_of(*dest),
                                        expected
                                    )
                                },
                            );
                        }
                        None => {}
                    },
                },
                Inst::Binary {
                    dest,
                    op,
                    prim,
                    lhs,
                    rhs,
                    ..
                } => {
                    let lhs_ty = code.ty_of(*lhs);
                    let rhs_ty = code.ty_of(*rhs);
                    let dest_ty = code.ty_of(*dest);
                    match Type::of_prim(*prim) {
                        Some(expected) => {
                            holds((lhs_ty == expected) & (rhs_ty == expected), &|| {
                                format!(
                                    "b{bi} Binary {:?} at {:?} has operands ({:?}, {:?}), expected {:?}",
                                    op, prim, lhs_ty, rhs_ty, expected
                                )
                            });
                        }
                        None => {}
                    }
                    #[expect(
                        clippy::match_bool,
                        reason = "match avoids a branch-coverage counter in IR verification"
                    )]
                    let expected_dest = match op.is_comparison() {
                        true => Type::I1,
                        false => lhs_ty,
                    };
                    holds(dest_ty == expected_dest, &|| {
                        format!(
                            "b{bi} Binary {:?} dest {:?} != expected {:?}",
                            op, dest_ty, expected_dest
                        )
                    });
                }
                Inst::MakeStruct { dest, ty, fields } => {
                    let expected_fields = program.types.fields(*ty).len();
                    holds(fields.len() == expected_fields, &|| {
                        format!(
                            "b{bi} MakeStruct has {} fields, expected {}",
                            fields.len(),
                            expected_fields
                        )
                    });
                    holds(code.ty_of(*dest) == Type::Agg(Agg::Record(*ty)), &|| {
                        format!("b{bi} MakeStruct dest type mismatch")
                    });
                }
                Inst::GetField { agg, ty, field, .. } => {
                    let field_count = program.types.fields(*ty).len();
                    holds(field.index() < field_count, &|| {
                        format!(
                            "b{bi} GetField index {} out of bounds ({})",
                            field.index(),
                            field_count
                        )
                    });
                    holds(code.ty_of(*agg) == Type::Agg(Agg::Record(*ty)), &|| {
                        format!("b{bi} GetField agg type mismatch")
                    });
                }
                Inst::MakeEnum { dest, ty, .. } => {
                    holds(code.ty_of(*dest) == Type::Agg(Agg::Enum(*ty)), &|| {
                        format!("b{bi} MakeEnum dest type mismatch")
                    });
                }
                Inst::GetTag { dest, agg, ty } => {
                    holds(code.ty_of(*agg) == Type::Agg(Agg::Enum(*ty)), &|| {
                        format!("b{bi} GetTag agg type mismatch")
                    });
                    holds(code.ty_of(*dest).is_integer(), &|| {
                        format!(
                            "b{bi} GetTag dest {:?} is not an integer",
                            code.ty_of(*dest)
                        )
                    });
                }
                Inst::GetPayload { agg, ty, .. } | Inst::Unbox { agg, ty, .. } => {
                    holds(code.ty_of(*agg) == Type::Agg(Agg::Enum(*ty)), &|| {
                        format!("b{bi} GetPayload/Unbox agg type mismatch")
                    });
                }
                Inst::ArrayLen { dest, array } => {
                    holds(
                        matches!(code.ty_of(*array), Type::Agg(Agg::List(_))),
                        &|| format!("b{bi} ArrayLen operand is not a list"),
                    );
                    holds(code.ty_of(*dest) == Type::I64, &|| {
                        format!("b{bi} ArrayLen dest is not I64")
                    });
                }
                Inst::ArrayGet {
                    array, ty, index, ..
                } => {
                    holds(code.ty_of(*array) == Type::Agg(Agg::List(*ty)), &|| {
                        format!("b{bi} ArrayGet array type mismatch")
                    });
                    holds(code.ty_of(*index).is_integer(), &|| {
                        format!("b{bi} ArrayGet index is not an integer")
                    });
                }
                Inst::ArraySlice {
                    dest,
                    array,
                    ty,
                    from,
                    ..
                } => {
                    let list_ty = Type::Agg(Agg::List(*ty));
                    holds(
                        (code.ty_of(*array) == list_ty) & (code.ty_of(*dest) == list_ty),
                        &|| format!("b{bi} ArraySlice list type mismatch"),
                    );
                    holds(code.ty_of(*from).is_integer(), &|| {
                        format!("b{bi} ArraySlice from is not an integer")
                    });
                }
                Inst::ArrayAlloc { dest, ty, len, .. } => {
                    holds(code.ty_of(*dest) == Type::Agg(Agg::List(*ty)), &|| {
                        format!("b{bi} ArrayAlloc dest type mismatch")
                    });
                    holds(code.ty_of(*len).is_integer(), &|| {
                        format!("b{bi} ArrayAlloc len is not an integer")
                    });
                }
                Inst::ArraySet {
                    array, ty, index, ..
                } => {
                    holds(code.ty_of(*array) == Type::Agg(Agg::List(*ty)), &|| {
                        format!("b{bi} ArraySet array type mismatch")
                    });
                    holds(code.ty_of(*index).is_integer(), &|| {
                        format!("b{bi} ArraySet index is not an integer")
                    });
                }
                Inst::ArrayPrefix {
                    dest,
                    array,
                    ty,
                    len,
                } => {
                    let list_ty = Type::Agg(Agg::List(*ty));
                    holds(
                        (code.ty_of(*array) == list_ty) & (code.ty_of(*dest) == list_ty),
                        &|| format!("b{bi} ArrayPrefix list type mismatch"),
                    );
                    holds(code.ty_of(*len).is_integer(), &|| {
                        format!("b{bi} ArrayPrefix len is not an integer")
                    });
                }
                Inst::IncRef { value } | Inst::DecRef { value } => {
                    holds(
                        matches!(code.ty_of(*value), Type::Agg(_) | Type::Ptr),
                        &|| {
                            format!(
                                "b{bi} IncRef/DecRef targets non-counted scalar {:?}",
                                code.ty_of(*value)
                            )
                        },
                    );
                }
                Inst::Abort { .. } => {
                    holds(ii.saturating_add(1) == b.insts.len(), &|| {
                        format!("b{bi} continues after an abort")
                    });
                    holds(matches!(b.term, Term::Unreachable), &|| {
                        format!("b{bi} aborts and does not end unreachable")
                    });
                }
                _ => {}
            }
        }
    }

    let dom = dominators(code);

    // Edges, and uses.
    let mut uses: Vec<ValueId> = Vec::new();
    for (bi, b) in code.blocks.iter().enumerate() {
        let check_use = |v: ValueId, at: (usize, usize)| {
            let defined = *def.get(v);
            let ok = defined.is_some_and(|(db, dp)| {
                if db == at.0 {
                    dp < at.1
                } else {
                    dom.dominates(db, at.0)
                }
            });
            holds(ok, &|| match defined {
                Some((db, _)) => {
                    format!("b{bi} uses v{v}, defined in b{db}, which does not dominate it")
                }
                None => format!("b{bi} uses v{v}, which nothing defines"),
            });
        };

        for (ii, inst) in b.insts.iter().enumerate() {
            uses.clear();
            inst.operands(&mut uses);
            for v in &uses {
                check_use(*v, (bi, ii.saturating_add(1)));
            }
        }
        let end = b.insts.len().saturating_add(1);
        uses.clear();
        b.term.operands(&mut uses);
        for v in &uses {
            check_use(*v, (bi, end));
        }
        for t in b.term.targets() {
            for v in &t.args {
                check_use(*v, (bi, end));
            }
        }
    }

    for (bi, b) in code.blocks.iter().enumerate() {
        if let Term::Branch { cond, .. } = &b.term {
            holds(code.ty_of(*cond) == Type::I1, &|| {
                format!("b{bi} branches on a value that is not a Bool")
            });
        }
        if let Term::Switch {
            on, cases, default, ..
        } = &b.term
        {
            holds(code.ty_of(*on).is_integer(), &|| {
                format!("b{bi} switches on a value that is not an integer")
            });
            holds(default.is_some() | !cases.is_empty(), &|| {
                format!("b{bi} switches with no cases and no default")
            });
            let mut seen: Vec<u64> = cases.iter().map(|(k, _)| *k).collect();
            seen.sort_unstable();
            let before = seen.len();
            seen.dedup();
            holds(seen.len() == before, &|| {
                format!("b{bi} switches on a duplicated case value")
            });
        }
        if let Term::Return(v) = &b.term {
            holds(code.ty_of(*v) == func.sig.ret, &|| {
                format!("b{bi} returns a value of the wrong type")
            });
        }
        for t in b.term.targets() {
            let dest = code.get(t.block);
            holds(dest.params.len() == t.args.len(), &|| {
                format!(
                    "b{bi} passes {} arguments to b{}, which takes {}",
                    t.args.len(),
                    t.block.0,
                    dest.params.len()
                )
            });
            for (a, p) in t.args.iter().zip(dest.params.iter()) {
                holds(code.ty_of(*a) == code.ty_of(*p), &|| {
                    format!(
                        "b{bi} passes v{} to b{}, whose parameter is a different type",
                        a.0, t.block.0
                    )
                });
            }
        }
    }
    verify_rc_borrows(program, func, code, &holds);
}

#[inline]
fn is_shape_shared_derive_symbol(symbol: &str) -> bool {
    symbol.starts_with("$derive$")
}

#[inline]
fn same_ir_agg_kind(left: Type, right: Type) -> bool {
    matches!(
        (left, right),
        (Type::Agg(Agg::Record(_)), Type::Agg(Agg::Record(_)))
            | (Type::Agg(Agg::Enum(_)), Type::Agg(Agg::Enum(_)))
            | (Type::Agg(Agg::List(_)), Type::Agg(Agg::List(_)))
            | (Type::Agg(Agg::Fn(_)), Type::Agg(Agg::Fn(_)))
    )
}

/// Always-on ownership verification over borrowed entry parameters using the
/// formally verified `buri_kernel::rc_ir` transition rules.
///
/// Tracks the owned-count balance of every borrowed parameter across the CFG
/// and rejects any path that:
/// - decrements a borrowed parameter without a prior `IncRef` (freeing a
///   caller-owned value / double-free);
/// - passes a borrowed parameter into an `Own` callee parameter without a
///   prior `IncRef`;
/// - returns a borrowed parameter from a non-lending function without a prior
///   `IncRef`; or
/// - leaves a non-zero extra `IncRef` balance on a normal return (leak).
#[expect(
    clippy::single_match,
    reason = "match avoids branch-coverage counters on invariant checks"
)]
fn verify_rc_borrows(
    program: &Program,
    func: &Func,
    code: &Code,
    holds: &dyn Fn(bool, &dyn Fn() -> String),
) {
    use buri_kernel::rc_ir::{self as kernel_rc, RcOp, SlotState};

    let entry = code.entry();
    let mut borrowed_values: Vec<ValueId> = Vec::new();
    for (&param_val, &passing) in entry.params.iter().zip(func.facts.params.iter()) {
        matches!(passing, Passing::Borrow(_)).then(|| borrowed_values.push(param_val));
    }
    if borrowed_values.is_empty() {
        return;
    }

    let slot_of = |v: ValueId| borrowed_values.iter().position(|&p| p == v);
    let init_state: Vec<SlotState> = vec![SlotState::BORROWED; borrowed_values.len()];
    let mut block_entry: Vec<Option<(Vec<SlotState>, Vec<bool>)>> = vec![None; code.blocks.len()];
    let _ = block_entry
        .first_mut()
        .map(|first| *first = Some((init_state, vec![false; borrowed_values.len()])));
    let mut worklist: Vec<usize> = vec![0];

    while let Some(bi) = worklist.pop() {
        let (mut state, mut destructured, block) = match (
            block_entry.get(bi).and_then(Clone::clone),
            code.blocks.get(bi),
        ) {
            (Some((s, d)), Some(b)) => (s, d, b),
            _ => continue,
        };
        for inst in &block.insts {
            match inst {
                Inst::IncRef { value } =>
                {
                    #[expect(
                        clippy::single_match,
                        reason = "match avoids an uncovered branch counter when every IncRef targets a tracked slot or none does"
                    )]
                    match slot_of(*value) {
                        Some(slot) => {
                            holds(
                                kernel_rc::step_rc_op(&mut state, RcOp::IncRef { value: slot }),
                                &|| {
                                    format!(
                                        "b{bi} RC IncRef overflow on borrowed param v{}",
                                        value.0
                                    )
                                },
                            );
                        }
                        None => {}
                    }
                }
                Inst::DecRef { value } =>
                {
                    #[expect(
                        clippy::single_match,
                        reason = "match avoids an uncovered branch counter when DecRef targets a tracked slot"
                    )]
                    match slot_of(*value) {
                        Some(slot) => {
                            holds(
                                kernel_rc::step_rc_op(&mut state, RcOp::DecRef { value: slot }),
                                &|| {
                                    format!(
                                        "b{bi} DecRef on borrowed param v{} with zero owned count",
                                        value.0
                                    )
                                },
                            );
                        }
                        None => {}
                    }
                }
                Inst::Call {
                    func: callee, args, ..
                } => {
                    let c = program.funcs.get(*callee);
                    for (arg, passing) in args.iter().zip(c.facts.params.iter()) {
                        match (passing, slot_of(*arg)) {
                            (Passing::Own, Some(slot)) => {
                                holds(
                                    kernel_rc::step_rc_op(
                                        &mut state,
                                        RcOp::Consume { value: slot },
                                    ),
                                    &|| {
                                        format!(
                                            "b{bi} passes borrowed param v{} as Own to {} without IncRef",
                                            arg.0, c.debug_name
                                        )
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Inst::CallIndirect { args, .. } => {
                    // Indirect closure thunks take every argument owned (`rc.rs`).
                    for arg in args {
                        match slot_of(*arg) {
                            Some(slot) => {
                                holds(
                                    kernel_rc::step_rc_op(
                                        &mut state,
                                        RcOp::Consume { value: slot },
                                    ),
                                    &|| {
                                        format!(
                                            "b{bi} passes borrowed param v{} to CallIndirect without IncRef",
                                            arg.0
                                        )
                                    },
                                );
                            }
                            None => {}
                        }
                    }
                }
                Inst::CallIntrinsic { key, args, .. } => {
                    let key_str: &str = program.intrinsics.get(*key);
                    for (ai, arg) in args.iter().enumerate() {
                        let takes = crate::compiler::middle::rc::takes_argument(key_str, ai)
                            | ((key_str == "str.concatRoom") & (ai == 0));
                        match (takes, slot_of(*arg)) {
                            (true, Some(slot)) => {
                                holds(
                                    kernel_rc::step_rc_op(
                                        &mut state,
                                        RcOp::Consume { value: slot },
                                    ),
                                    &|| {
                                        format!(
                                            "b{bi} passes borrowed param v{} to consuming intrinsic `{key_str}` arg {ai} without IncRef",
                                            arg.0
                                        )
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                }
                Inst::MakeClosure {
                    env: Some(Env { value, .. }),
                    ..
                } => match slot_of(*value) {
                    Some(slot) => {
                        holds(
                            kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot }),
                            &|| {
                                format!(
                                    "b{bi} moves borrowed param v{} into closure env without IncRef",
                                    value.0
                                )
                            },
                        );
                    }
                    None => {}
                },
                Inst::MakeStruct { dest, fields, .. } | Inst::MakeEnum { dest, fields, .. } => {
                    for f in fields {
                        match slot_of(*f) {
                            Some(slot) => {
                                let has_owned = state.get(slot).is_some_and(|s| s.owned > 0);
                                #[expect(
                                    clippy::match_bool,
                                    reason = "match avoids a branch-coverage counter in RC verification"
                                )]
                                let ok = match has_owned {
                                    true => kernel_rc::step_rc_op(
                                        &mut state,
                                        RcOp::Consume { value: slot },
                                    ),
                                    false => is_lent_aggregate(program, func, code, *dest),
                                };
                                holds(ok, &|| {
                                    format!(
                                        "b{bi} moves borrowed param v{} into aggregate without IncRef",
                                        f.0
                                    )
                                });
                            }
                            None => {}
                        }
                    }
                }
                Inst::MakeArray { elems: fields, .. } => {
                    for f in fields {
                        match slot_of(*f) {
                            Some(slot) => {
                                holds(
                                    kernel_rc::step_rc_op(
                                        &mut state,
                                        RcOp::Consume { value: slot },
                                    ),
                                    &|| {
                                        format!(
                                            "b{bi} moves borrowed param v{} into array without IncRef",
                                            f.0
                                        )
                                    },
                                );
                            }
                            None => {}
                        }
                    }
                }
                Inst::ArraySet { value, .. } => match slot_of(*value) {
                    Some(slot) => {
                        holds(
                            kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot }),
                            &|| {
                                format!(
                                    "b{bi} stores borrowed param v{} into array without IncRef",
                                    value.0
                                )
                            },
                        );
                    }
                    None => {}
                },
                Inst::ArraySlice {
                    array, owned: true, ..
                }
                | Inst::ArrayPrefix { array, .. } => match slot_of(*array) {
                    Some(slot) => {
                        holds(
                            kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot }),
                            &|| {
                                format!(
                                    "b{bi} consumes borrowed param v{} in owned slice/prefix without IncRef",
                                    array.0
                                )
                            },
                        );
                    }
                    None => {}
                },
                Inst::Unbox { agg, .. } => match slot_of(*agg) {
                    Some(slot) => {
                        holds(
                            kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot }),
                            &|| format!("b{bi} unboxes borrowed param v{} without IncRef", agg.0),
                        );
                    }
                    None => {}
                },
                Inst::GetPayload { agg, .. } | Inst::GetField { agg, .. } => {
                    let _ = slot_of(*agg)
                        .and_then(|slot| destructured.get_mut(slot))
                        .map(|flag| *flag = true);
                }
                _ => {}
            }
        }
        match &block.term {
            Term::Return(v) => {
                match (!func.facts.lends, slot_of(*v)) {
                    (true, Some(slot)) => {
                        holds(
                            kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot }),
                            &|| {
                                format!(
                                    "b{bi} returns borrowed param v{} from non-lending function without IncRef",
                                    v.0
                                )
                            },
                        );
                    }
                    _ => {}
                }
                // A flat aggregate whose owned count was taken apart via
                // `GetPayload`/`GetField` (`rc::taken_apart`) transfers its
                // single owned count into its extracted payload fields.
                for (slot, &was_destructured) in destructured.iter().enumerate() {
                    (was_destructured & state.get(slot).is_some_and(|s| s.owned == 1)).then(|| {
                        let _ = kernel_rc::step_rc_op(&mut state, RcOp::Consume { value: slot });
                    });
                }
                holds(kernel_rc::all_owned_released(&state), &|| {
                    format!("b{bi} returns with leaked extra IncRef on borrowed param")
                });
            }
            Term::Unreachable => {}
            _ => {
                for target in block.term.targets() {
                    let mut edge_state = state.clone();
                    let edge_destructured = destructured.clone();
                    // Passing a borrowed param with a newly-acquired owned count
                    // as a block argument transfers that owned count to the
                    // destination block parameter (e.g. `if c { fresh } else { incref(p); p }`).
                    for arg in &target.args {
                        let _ = slot_of(*arg).map(|slot| {
                            edge_state.get(slot).is_some_and(|s| s.owned > 0).then(|| {
                                let _ = kernel_rc::step_rc_op(
                                    &mut edge_state,
                                    RcOp::Consume { value: slot },
                                );
                            });
                        });
                    }
                    let ti = target.block.index();
                    match block_entry.get_mut(ti) {
                        None => {}
                        Some(slot) => match slot {
                            None => {
                                *slot = Some((edge_state, edge_destructured));
                                worklist.push(ti);
                            }
                            Some((existing, existing_destr)) => {
                                holds(kernel_rc::states_equal(existing, &edge_state), &|| {
                                    format!(
                                        "b{bi} -> b{ti} borrowed-param RC state disagrees at join"
                                    )
                                });
                                let mut changed = false;
                                for (dst, &src) in existing_destr.iter_mut().zip(&edge_destructured)
                                {
                                    (src & !*dst).then(|| {
                                        *dst = true;
                                        changed = true;
                                    });
                                }
                                changed.then(|| worklist.push(ti));
                            }
                        },
                    }
                }
            }
        }
    }
}

/// Whether an aggregate value `root` constructed from a borrowed parameter
/// without `IncRef` is genuinely a lent aggregate (`rc::lent_builds` or
/// `rc::lent_tuple` scrutinee): its transitive SSA aliases are never `DecRef`'d,
/// never passed into an owned sink, and never returned from a non-lending
/// function.
fn is_lent_aggregate(program: &Program, func: &Func, code: &Code, root: ValueId) -> bool {
    let mut tracked: Vec<ValueId> = vec![root];
    let mut cursor = 0usize;
    let mut ok = true;
    while let Some(&val) = tracked.get(cursor) {
        cursor = cursor.saturating_add(1);
        for block in &code.blocks {
            for inst in &block.insts {
                match inst {
                    Inst::DecRef { value } | Inst::Unbox { agg: value, .. } => {
                        ok &= *value != val;
                    }
                    Inst::Call {
                        func: callee, args, ..
                    } => {
                        let c = program.funcs.get(*callee);
                        for (arg, passing) in args.iter().zip(c.facts.params.iter()) {
                            ok &= !((*arg == val) & matches!(passing, Passing::Own));
                        }
                    }
                    Inst::CallIndirect { args, .. } => {
                        ok &= !args.contains(&val);
                    }
                    Inst::CallIntrinsic { key, args, .. } => {
                        let key_str: &str = program.intrinsics.get(*key);
                        for (ai, arg) in args.iter().enumerate() {
                            let takes = crate::compiler::middle::rc::takes_argument(key_str, ai)
                                | ((key_str == "str.concatRoom") & (ai == 0));
                            ok &= !((*arg == val) & takes);
                        }
                    }
                    Inst::MakeClosure {
                        env: Some(Env { value, .. }),
                        ..
                    } => {
                        ok &= *value != val;
                    }
                    Inst::MakeArray { elems, .. } => {
                        ok &= !elems.contains(&val);
                    }
                    Inst::ArraySet { value, .. } => {
                        ok &= *value != val;
                    }
                    Inst::ArraySlice {
                        array, owned: true, ..
                    }
                    | Inst::ArrayPrefix { array, .. } => {
                        ok &= *array != val;
                    }
                    Inst::MakeStruct { dest, fields, .. } | Inst::MakeEnum { dest, fields, .. } => {
                        (fields.contains(&val) & !tracked.contains(dest))
                            .then(|| tracked.push(*dest));
                    }
                    _ => {}
                }
            }
            match &block.term {
                Term::Return(v) => {
                    ok &= !((*v == val) & !func.facts.lends);
                }
                _ => {
                    for target in block.term.targets() {
                        let dest_block = code.get(target.block);
                        for (arg, &param) in target.args.iter().zip(dest_block.params.iter()) {
                            ((*arg == val) & !tracked.contains(&param))
                                .then(|| tracked.push(param));
                        }
                    }
                }
            }
        }
    }
    ok
}

/// Stops the build with an internal error if any function in the program is
/// malformed.
pub fn verify(program: &Program) {
    for f in &program.funcs {
        verify_func(program, f);
    }
}

/// Which blocks dominate which: the dominator tree, numbered in preorder and
/// postorder so that one question is two comparisons.
///
/// Cooper, Harvey and Kennedy's iteration over reverse postorder. A bitset per
/// block was `n²` in the blocks, and a long `match` is thousands of them.
pub struct Dominance {
    reachable: Vec<bool>,
    pre: Vec<usize>,
    post: Vec<usize>,
}

impl Dominance {
    /// Whether `a` dominates `b`. An unreachable block dominates nothing and
    /// is dominated by nothing.
    pub fn dominates(&self, a: usize, b: usize) -> bool {
        let reached = |i: usize| self.reachable.get(i).copied().unwrap_or(false);
        let at = |v: &Vec<usize>, i: usize| v.get(i).copied().unwrap_or(0);
        // `&`, not `&&`: every operand is cheap, and IR that holds its
        // invariants never makes one false.
        reached(a)
            & reached(b)
            & (at(&self.pre, a) <= at(&self.pre, b))
            & (at(&self.post, b) <= at(&self.post, a))
    }
}

/// The dominator tree of code with at least one block, which `verify_func`
/// checks before it asks.
#[expect(
    clippy::indexing_slicing,
    reason = "every index is a block of this code: the entry, a branch target, a predecessor, or an immediate dominator"
)]
pub fn dominators(code: &Code) -> Dominance {
    let n = code.blocks.len();
    let reachable = code.reachable().0;
    let preds = code.preds().0;
    // Postorder of the reachable blocks, by an explicit stack.
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut number = vec![usize::MAX; n];
    let mut seen = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, next)) = stack.last_mut().map(|(b, k)| (*b, k)) {
        if let Some(t) = code.blocks[b].term.targets().nth(*next) {
            *next = next.saturating_add(1);
            let t = t.block.index();
            if !seen[t] {
                seen[t] = true;
                stack.push((t, 0));
            }
        } else {
            stack.pop();
            number[b] = order.len();
            order.push(b);
        }
    }
    let po = |b: usize| number[b];
    let mut idom = vec![usize::MAX; n];
    idom[0] = 0;
    let mut changed = true;
    let mut steps = 0;
    while changed {
        changed = false;
        for &b in order.iter().rev().skip(1) {
            steps = usize::saturating_add(steps, 1);
            let mut new = usize::MAX;
            for p in &preds[b] {
                let p = p.index();
                if idom[p] == usize::MAX {
                    continue;
                }
                new = if new == usize::MAX {
                    p
                } else {
                    let (mut x, mut y) = (p, new);
                    while x != y {
                        while po(x) < po(y) {
                            x = idom[x];
                            steps = usize::saturating_add(steps, 1);
                        }
                        while po(y) < po(x) {
                            y = idom[y];
                            steps = usize::saturating_add(steps, 1);
                        }
                    }
                    x
                };
            }
            if idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
    }
    crate::profile::work(crate::profile::Work::DominatorSteps, steps);
    // Number the tree in preorder and postorder.
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &b in order.iter().rev().skip(1) {
        children[idom[b]].push(b);
    }
    let (mut pre, mut post) = (vec![0; n], vec![0; n]);
    let (mut next_pre, mut next_post) = (1usize, 0usize);
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    while let Some((b, k)) = stack.last_mut().map(|(b, k)| (*b, k)) {
        if let Some(&c) = children[b].get(*k) {
            *k = k.saturating_add(1);
            pre[c] = next_pre;
            next_pre = next_pre.saturating_add(1);
            stack.push((c, 0));
        } else {
            stack.pop();
            post[b] = next_post;
            next_post = next_post.saturating_add(1);
        }
    }
    Dominance {
        reachable,
        pre,
        post,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A function with one block that adds its two parameters, built by hand
    /// so that the verifier is tested without a front end in
    /// the way.
    fn adder() -> Program {
        let mut code = Code::new(&[Type::I64, Type::I64]);
        let entry = BlockId::ENTRY;
        let [a, b] = code.entry().params[..] else {
            panic!("the entry takes two parameters")
        };
        let sum = code.value(Type::I64);
        code.get_mut(entry).insts.push(Inst::Binary {
            site: Site::NONE,
            dest: sum,
            op: BinOp::Add,
            prim: Prim::I64,
            lhs: a,
            rhs: b,
        });
        code.get_mut(entry).term = Term::Return(sum);
        Program {
            funcs: [Func {
                symbol: "m$add".into(),
                debug_name: "m:add".into(),
                sig: Signature {
                    params: vec![Type::I64, Type::I64],
                    ret: Type::I64,
                },
                facts: Facts {
                    params: vec![Passing::Own, Passing::Own],
                    purity: Purity::Effectful,
                    can_abort: true,
                    lends: false,
                },
                env: false,
                unit: 0,
                body: Body::Code(code),
                span: Span::NONE,
            }]
            .into_iter()
            .collect(),
            units: vec![Unit {
                name: "m".into(),
                funcs: vec![crate::compiler::middle::func_id(0)],
            }],
            types: TypeList::default(),
            crosses_tasks: false,
            cell_equal: HashMap::default(),
            intrinsics: Dense::default(),
            runtimes: Dense::default(),
            roots: Roots::Tests(Vec::new()),
        }
    }

    #[test]
    fn a_well_formed_function_verifies() {
        verify(&adder());
    }

    #[test]
    fn a_block_that_does_not_dominate_another_is_told_apart() {
        let mut p = adder();
        let Body::Code(code) = &mut p.funcs.get_mut(crate::compiler::middle::func_id(0)).body
        else {
            return;
        };
        // b1 defines a value; b2 uses it; b0 branches to both, so b1 does not
        // dominate b2.
        let b1 = code.block(&[]);
        let b2 = code.block(&[]);
        let v = code.value(Type::I64);
        code.get_mut(b1).insts.push(Inst::Const {
            dest: v,
            value: Const::Int {
                bits: Magnitude::new(1),
                negative: false,
            },
        });
        code.get_mut(b1).term = Term::Return(v);
        code.get_mut(b2).term = Term::Return(v);
        let cond = code.value(Type::I1);
        code.get_mut(BlockId::ENTRY).insts.push(Inst::Const {
            dest: cond,
            value: Const::Bool(true),
        });
        code.get_mut(BlockId::ENTRY).term = Term::Branch {
            cond,
            then: Target::to(b1),
            else_: Target::to(b2),
        };
        let dom = dominators(code);
        assert!(dom.dominates(0, b2.index()));
        assert!(!dom.dominates(b1.index(), b2.index()));
    }

    #[test]
    fn an_unreachable_block_is_dropped_and_the_rest_renumbered() {
        let mut code = Code::new(&[]);
        let entry = BlockId::ENTRY;
        let dead = code.block(&[]);
        let live = code.block(&[]);
        code.get_mut(entry).term = Term::Jump(Target::to(live));
        code.get_mut(dead).term = Term::Jump(Target::to(live));
        let unit = code.value(Type::Unit);
        code.get_mut(live).term = Term::Return(unit);
        code.retain_reachable();
        assert_eq!(code.blocks().len(), 2);
        // `live` was b2 and is now b1, and the entry's jump names the new one.
        match &code.get(BlockId::ENTRY).term {
            Term::Jump(t) => assert_eq!(t.block, BlockId::at(1)),
            other => panic!("expected a jump, got {other:?}"),
        }
    }

    /// The environment variable that turns a test into its own child.
    const CHILD: &str = "BURI_IR_VERIFY_CHILD";

    /// What `verify` says about the program `bad` builds.
    ///
    /// A malformed program stops the process with the internal-error report,
    /// so the test runs itself again as a child, which builds the program and
    /// verifies it, and reads the report from there. The child must exit 70:
    /// a child that verifies the program and returns has let it through.
    fn rejected(test: &str, bad: impl FnOnce() -> Program) -> String {
        if std::env::var_os(CHILD).is_some() {
            verify(&bad());
            return String::new();
        }
        let path = module_path!()
            .split_once("::")
            .expect("a test module is in a crate")
            .1;
        let out = std::process::Command::new(
            std::env::current_exe().expect("this test's own executable"),
        )
        .args([
            &format!("{path}::{test}"),
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .expect("the test re-runs itself");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(
            out.status.code(),
            Some(70),
            "the verifier let the program through:\n{stderr}"
        );
        stderr
    }

    #[test]
    fn an_edge_whose_arguments_do_not_match_its_destination_is_reported() {
        let report = rejected(
            "an_edge_whose_arguments_do_not_match_its_destination_is_reported",
            || {
                let mut p = adder();
                if let Body::Code(code) =
                    &mut p.funcs.get_mut(crate::compiler::middle::func_id(0)).body
                {
                    let b1 = code.block(&[Type::I64, Type::I64]);
                    code.get_mut(b1).term = Term::Unreachable;
                    let entry_param = code.get(BlockId::ENTRY).params[0];
                    code.get_mut(BlockId::ENTRY).term =
                        Term::Jump(Target::new(b1, vec![entry_param]));
                }
                p
            },
        );
        assert!(
            report.contains("m:add: b0 passes 1 arguments to b1, which takes 2"),
            "{report}"
        );
    }

    #[test]
    fn a_block_that_continues_after_an_abort_is_reported() {
        let report = rejected("a_block_that_continues_after_an_abort_is_reported", || {
            let mut p = adder();
            if let Body::Code(code) = &mut p.funcs.get_mut(crate::compiler::middle::func_id(0)).body
            {
                let v = code.value(Type::I64);
                let entry = code.get_mut(BlockId::ENTRY);
                entry.insts.insert(
                    0,
                    Inst::Abort {
                        message: "boom".into(),
                    },
                );
                entry.insts.push(Inst::Const {
                    dest: v,
                    value: Const::Int {
                        bits: Magnitude::new(0),
                        negative: false,
                    },
                });
                entry.term = Term::Unreachable;
            }
            p
        });
        assert!(
            report.contains("m:add: b0 continues after an abort"),
            "{report}"
        );
    }

    #[test]
    fn a_scalar_decref_is_reported() {
        let report = rejected("a_scalar_decref_is_reported", || {
            let mut p = adder();
            if let Body::Code(code) = &mut p.funcs.get_mut(crate::compiler::middle::func_id(0)).body
            {
                let a = code.get(BlockId::ENTRY).params[0];
                code.get_mut(BlockId::ENTRY)
                    .insts
                    .insert(0, Inst::DecRef { value: a });
            }
            p
        });
        assert!(
            report.contains("IncRef/DecRef targets non-counted scalar I64"),
            "{report}"
        );
    }

    #[test]
    fn a_borrowed_param_freed_without_incref_is_reported() {
        let report = rejected("a_borrowed_param_freed_without_incref_is_reported", || {
            let mut p = adder();
            let rec = p
                .types
                .push_record("Box".into(), Ty::UNIT, Dense::default());
            let f = p.funcs.get_mut(crate::compiler::middle::func_id(0));
            f.sig.params = vec![Type::Agg(Agg::Record(rec))];
            f.facts.params = vec![Passing::Borrow(Agg::Record(rec))];
            f.sig.ret = Type::Unit;
            let mut code = Code::new(&[Type::Agg(Agg::Record(rec))]);
            let param = code.get(BlockId::ENTRY).params[0];
            let unit = code.value(Type::Unit);
            let entry = code.get_mut(BlockId::ENTRY);
            entry.insts.push(Inst::DecRef { value: param });
            entry.insts.push(Inst::Const {
                dest: unit,
                value: Const::Unit,
            });
            entry.term = Term::Return(unit);
            f.body = Body::Code(code);
            p
        });
        assert!(
            report.contains("DecRef on borrowed param v0 with zero owned count"),
            "{report}"
        );
    }

    #[test]
    fn a_borrowed_param_with_unbalanced_incref_is_reported() {
        let report = rejected(
            "a_borrowed_param_with_unbalanced_incref_is_reported",
            || {
                let mut p = adder();
                let rec = p
                    .types
                    .push_record("Box".into(), Ty::UNIT, Dense::default());
                let f = p.funcs.get_mut(crate::compiler::middle::func_id(0));
                f.sig.params = vec![Type::Agg(Agg::Record(rec))];
                f.facts.params = vec![Passing::Borrow(Agg::Record(rec))];
                f.sig.ret = Type::Unit;
                let mut code = Code::new(&[Type::Agg(Agg::Record(rec))]);
                let param = code.get(BlockId::ENTRY).params[0];
                let unit = code.value(Type::Unit);
                let entry = code.get_mut(BlockId::ENTRY);
                entry.insts.push(Inst::IncRef { value: param });
                entry.insts.push(Inst::Const {
                    dest: unit,
                    value: Const::Unit,
                });
                entry.term = Term::Return(unit);
                f.body = Body::Code(code);
                p
            },
        );
        assert!(
            report.contains("returns with leaked extra IncRef on borrowed param"),
            "{report}"
        );
    }

    #[test]
    fn an_empty_switch_without_default_is_reported() {
        let report = rejected("an_empty_switch_without_default_is_reported", || {
            let mut p = adder();
            if let Body::Code(code) = &mut p.funcs.get_mut(crate::compiler::middle::func_id(0)).body
            {
                let a = code.get(BlockId::ENTRY).params[0];
                code.get_mut(BlockId::ENTRY).term = Term::Switch {
                    on: a,
                    cases: Vec::new(),
                    default: None,
                };
            }
            p
        });
        assert!(
            report.contains("switches with no cases and no default"),
            "{report}"
        );
    }
}
