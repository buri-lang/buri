//! The value model, in LLVM types.
//!
//! `middle::ir` hands a backend a struct, list, `Str`, closure, context or enum
//! as **one SSA value** of [`ir::Type::Agg`] naming the source type whose
//! layout it has (`ir.rs`'s module header, "Aggregates are values"). LLVM
//! cannot hold that: it needs a type. So this file flattens aggregates into
//! scalar slots, computed from [`middle::layout`] and from
//! nothing else, so that the one place the value model is decided stays the one
//! place.
//!
//! # Two forms, and why there are two
//!
//! **The register form** is what an SSA value *is*: a sequence of [`Slot`]s
//! with no padding between them, held as an LLVM literal struct (or, for one
//! slot, as the bare scalar). Nothing about it is a statement about bytes —
//! padding does not exist in a register, and an SSA value never has an address.
//!
//! **The memory form** is what a heap block or a stack aggregate holds: the
//! same slots at the byte offsets `Layout` gives them, reached by `getelementptr
//! inbounds` ([`byte_offset`]) and moved by one `load`/`store` per slot at the
//! alignment [`access_align`] allows. Loading an aggregate is a load per slot rather than one
//! load of a padded struct type, because a padded LLVM struct type would be a
//! second spelling of the layout table — and two spellings of a layout are how
//! two backends come to disagree about a byte.
//!
//! The pair is what keeps every value up to [`WIDEST_IN_REGISTERS`] in
//! registers: an aggregate is built with `insertvalue` and taken
//! apart with `extractvalue`, both of which are register operations.
//!
//! **A wider value is held in memory.** Its SSA value is a pointer to its
//! memory form in an entry-block `alloca`, a call passes that pointer and
//! returns through `sret`, and a move is one `memcpy`. Values are immutable, so
//! a copy shares the pointer and a field of one is a `getelementptr` into it.
//!
//! # The one place bytes are opaque: a tagged enum's payload
//!
//! A tagged enum's payload area is a **union** — variant 0 may put a pointer at
//! offset 8 and variant 1 an `F64` — so there is no one typed decomposition of
//! it, and any attempt to find one has to answer "what is the type of the slot
//! two variants disagree about". [`SlotTy::Blob`] declines the question: the
//! payload area is one `iN` of exactly its bytes (past [`WIDEST_INT_BLOB`], an
//! array of narrower integers), a variant's fields are shifted into and out of it, and the only variant whose fields are ever read is the
//! one a `Switch` on the tag has just established (`ir.rs`, [`ir::Inst::GetPayload`]).
//! A recursive enum that packs small fields beside the tag holds those in a
//! narrow blob of their own and the rest from the next word ([`tagged`]).
//!
//! What that costs is alias information *inside* a tagged enum: a `Str` in a
//! `Result`'s payload round-trips through `ptrtoint`/`inttoptr`, so LLVM will
//! not reason about it as a pointer while it is in there. What it buys is that
//! `Option<Str>` — the case that matters, and the case that got a
//! niche precisely because it matters — is *not* a tagged enum, so it keeps
//! typed pointer slots. The growth path, if a profile ever asks for it, is a
//! per-offset slot union with a canonical type and `bitcast`s at the
//! disagreements; it is a change to this file and to nothing else.

use inkwell::context::Context;
use inkwell::types::{BasicTypeEnum, StructType};
use inkwell::values::{ArrayValue, BasicValueEnum, IntValue};

use super::build::At;
use crate::compiler::backend::counts::{Counted, Counts, Site};
use crate::compiler::middle::ir;
use crate::compiler::middle::layout::{
    Cycles, EnumLayout, EnumRepr, Layout, Layouts, Repr as LayoutRepr, Scalar,
};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::{FieldId, Tables, Ty};
use crate::hash::Map;

/// What one machine-sized piece of an aggregate is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SlotTy {
    Scalar(Scalar),
    /// A tagged enum's payload area, as an integer of exactly its bytes.
    Blob(u32),
}

impl SlotTy {
    pub fn size(self) -> u32 {
        match self {
            SlotTy::Scalar(s) => s.size(),
            SlotTy::Blob(bytes) => bytes,
        }
    }

    /// The alignment a `load` or `store` of this slot may claim.
    ///
    /// A blob is aligned to what its enum is aligned to, which the caller
    /// knows and this does not; the conservative answer here is one byte, and
    /// [`access_align`] raises it from the layout.
    pub fn align(self) -> u32 {
        match self {
            SlotTy::Scalar(s) => s.align(),
            SlotTy::Blob(_) => 1,
        }
    }

    pub fn is_pointer(self) -> bool {
        matches!(self, SlotTy::Scalar(Scalar::Ptr))
    }
}

/// One piece of an aggregate: what it is, and where it is in the bytes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Slot {
    pub offset: u32,
    pub ty: SlotTy,
}

/// One aggregate type's flattening: the whole answer, computed once.
pub struct Repr {
    pub layout: Layout,
    pub slots: Vec<Slot>,
    /// The slot range `[start, end)` of each field, in declaration order.
    /// Empty for an enum and for a scalar.
    pub fields: Dense<FieldId, (usize, usize)>,
    /// For each slot, whether a reference count lives behind it.
    pub counted: Vec<Option<Counted>>,
    /// The source type, kept so that an enum's variants and a list's element
    /// can be asked about without a second lookup.
    pub ty: Ty,
}

impl Repr {
    pub fn field_range(&self, field: FieldId) -> (usize, usize) {
        *self.fields.get(field)
    }
}

/// The flattening table, one per unit. Memoised on the interned
/// [`ir::TypeId`], because a unit names the same twenty types thousands of
/// times.
pub struct Reprs<'a> {
    tables: &'a Tables,
    layouts: Layouts<'a>,
    /// Keyed on the id rather than indexed by it: a row per type the *program*
    /// interned, built fresh per unit, is a large allocation and a large memset
    /// for the twenty entries a unit fills.
    memo: Map<usize, Repr>,
    by_ty: Map<Ty, usize>,
    side: Vec<Repr>,
    /// The answer for a lookup that cannot happen: every id was minted by this
    /// table, so a miss is an internal inconsistency. A zero-sized repr rather
    /// than a panic, because the lint set forbids one and "this value occupies
    /// nothing" degrades rather than crashes.
    empty: Repr,
    counts: Counts,
}

impl<'a> Reprs<'a> {
    /// Whether `owner` keeps `member` behind an indirection — the box
    /// `middle::layout` puts where a recursive field would be.
    ///
    /// [`Reprs::place`] already asks it while flattening, and a backend has to
    /// ask it again for a different reason: a boxed field's *slots* are one
    /// pointer, and the value being stored into it has the field's own. So
    /// building one is an allocation and reading one is a load, and this is
    /// the question that says which fields those are.
    pub fn boxes(&mut self, owner: &Ty, member: &Ty) -> bool {
        self.layouts.boxes(owner, member)
    }

    /// The layout table itself, for a question asked without the slots —
    /// `emit::Boxes`, which asks [`Reprs::boxes`]'s question of the IR.
    pub fn layouts(&self) -> &Layouts<'a> {
        &self.layouts
    }

    /// `cycles` is the recursion analysis of these same `tables`, taken once
    /// for the emission rather than once per unit: see [`Cycles`].
    pub fn new(tables: &'a Tables, cycles: std::sync::Arc<Cycles>) -> Reprs<'a> {
        Reprs {
            tables,
            layouts: Layouts::with_cycles(tables, cycles),
            memo: Map::default(),
            by_ty: Map::default(),
            side: Vec::new(),
            empty: Repr {
                layout: Layout {
                    size: 0,
                    align: 1,
                    stride: 0,
                    fields: Dense::new(),
                    repr: LayoutRepr::Zero,
                },
                slots: Vec::new(),
                fields: Dense::new(),
                counted: Vec::new(),
                ty: Ty::UNIT,
            },
            counts: Counts::default(),
        }
    }

    /// The flattening of an interned IR type.
    pub fn of(&mut self, program: &ir::Program, id: ir::TypeId) -> &Repr {
        if !self.memo.contains_key(&id.index()) {
            let ty = program.type_info(id).ty;
            let repr = self.build(&ty);
            self.memo.insert(id.index(), repr);
        }
        self.memo.get(&id.index()).unwrap_or(&self.empty)
    }

    /// An interned enum's layout: its discriminant encoding and its variants.
    pub fn of_enum(&mut self, program: &ir::Program, e: ir::EnumTy) -> std::rc::Rc<EnumLayout> {
        self.layouts.of_enum(&program.types.enum_head(e))
    }

    /// Whether `ty` is a pointer-niche recursive enum.
    pub fn is_pointer_niche(&self, ty: &Ty) -> bool {
        self.layouts.is_pointer_niche(ty)
    }

    /// The flattening of a type that is not interned in the IR — an enum's
    /// variant field, a list's element, a boxed payload.
    pub fn of_ty(&mut self, ty: &Ty) -> &Repr {
        if let Some(&at) = self.by_ty.get(ty) {
            return self.side.get(at).unwrap_or(&self.empty);
        }
        let repr = self.build(ty);
        let at = self.side.len();
        self.side.push(repr);
        self.by_ty.insert(*ty, at);
        self.side.get(at).unwrap_or(&self.empty)
    }

    fn build(&mut self, ty: &Ty) -> Repr {
        let layout = self.layouts.of(*ty);
        let mut slots = Vec::new();
        let mut counted = Vec::new();
        let mut fields = Dense::new();
        match &layout.repr {
            // A zero-sized struct, tuple or context still has fields, each
            // with no slots.
            LayoutRepr::Zero => fields = layout.fields.map(|_| (0, 0)),
            LayoutRepr::Scalar(s) => {
                slots.push(Slot {
                    offset: 0,
                    ty: SlotTy::Scalar(*s),
                });
                counted.push(None);
            }
            // `{ base, ptr, len }`. `base` is the count — `ptr` is a view into
            // it and is not a payload start — and `base` is
            // null for a literal, which is why it is `Nullable`.
            LayoutRepr::Str => {
                slots.extend(STR);
                counted.extend([Some(Counted::Nullable), None, None]);
                fields = [(0, 1), (1, 2), (2, 3)].into_iter().collect();
            }
            // `{ ptr, len }`. A list is never a view, so `ptr` is a payload
            // start and the header is at `ptr - 16`.
            //
            // **`Nullable`, not `NonNull`.** A list is one block, so `NonNull`
            // describes every *non-empty* list. It does not describe every list
            // that reaches this backend: `cli/runtime/list.rs`'s `block`
            // answers a null `ptr` for a list of no elements — "an empty `[T]`
            // allocates nothing, which is what makes `list.empty` free" — so
            // `xs.slice(ctx, 2, 2)` comes back with one, and so does
            // `emit.rs`'s own `empty_list`. A `NonNull` claim on that value is
            // a `load` at `null - 16` in the first `incref` or `decref` that
            // touches it, which is a segfault rather than a wrong answer.
            //
            // The alternative, rejected: keep `NonNull` and have every
            // list-producing entry in `runtime::ENTRIES` normalize a null `ptr`
            // to a real zero-byte block. That is a branch and possibly an
            // allocation per call, at every one of them, to save a null test
            // that only the ones that can be empty ever fail — and it would
            // have to be repeated in the debug backend, where the same runtime
            // answers the same null.
            LayoutRepr::List => {
                slots.extend(LIST);
                counted.extend([Some(Counted::Nullable), None]);
                fields = [(0, 1), (1, 2)].into_iter().collect();
            }
            // `{ code, env }`. `code` is a function pointer and never counted;
            // `env` is null when nothing was captured.
            LayoutRepr::Closure => {
                slots.extend(CLOSURE);
                counted.extend([None, Some(Counted::Nullable)]);
                fields = [(0, 1), (1, 2)].into_iter().collect();
            }
            LayoutRepr::Aggregate => {
                let members = self.members(ty);
                for (member, at) in members.iter().zip(layout.fields.iter()) {
                    let at = at.bytes();
                    let start = slots.len();
                    self.place(ty, member, at, &mut slots, &mut counted);
                    fields.push((start, slots.len()));
                }
            }
            LayoutRepr::Enum { repr, .. } => match repr {
                // The value *is* the tag, so there is nothing to flatten and
                // nothing to count (the first niche).
                EnumRepr::Bare { tag } => {
                    slots.push(Slot {
                        offset: 0,
                        ty: SlotTy::Scalar(*tag),
                    });
                    counted.push(None);
                }
                // The value *is* the payload, with null for `.None` (the
                // second niche), so its slots are the payload's — and every
                // count in them becomes nullable, because `.None` is the null
                // this niche spends.
                EnumRepr::Niche { payload, .. } => {
                    self.place(ty, payload, 0, &mut slots, &mut counted);
                    for c in &mut counted {
                        if c.is_some() {
                            *c = Some(Counted::Nullable);
                        }
                    }
                }
                // `tag ++ payload`, with the payload area opaque — see the
                // module header. Counts inside it are reached by the generated
                // drop glue, which switches on the tag first, and not by a
                // slot walk, which is why every slot here is `None`. An enum
                // with no payload bytes is `Bare`.
                EnumRepr::Tagged { tag, payload, head } => {
                    let parts = tagged(*tag, *payload, *head, layout.size);
                    counted.extend(parts.iter().map(|_| None));
                    slots.extend(parts);
                }
                // A 2-variant recursive enum whose empty variant is `null` and
                // whose non-empty variant lives behind a 16-byte heap header:
                // inline value is one nullable pointer (`Counted::Nullable`).
                EnumRepr::PointerNiche { .. } => {
                    slots.push(Slot {
                        offset: 0,
                        ty: ptr(),
                    });
                    counted.push(Some(Counted::Nullable));
                }
            },
        }
        Repr {
            layout,
            slots,
            fields,
            counted,
            ty: *ty,
        }
    }

    /// Places one member's slots inside its owner, at `at`.
    ///
    /// A member the layout table boxes — the indirection a recursive type gets
    /// — is one non-null pointer slot and the recursion
    /// stops there, which is the same place it stops in `layout::record` and is
    /// what makes this terminate for `enum Tree { Node(Tree, Tree) }`.
    fn place(
        &mut self,
        owner: &Ty,
        member: &Ty,
        at: u32,
        slots: &mut Vec<Slot>,
        counted: &mut Vec<Option<Counted>>,
    ) {
        if self.layouts.boxes(owner, member) {
            slots.push(Slot {
                offset: at,
                ty: ptr(),
            });
            counted.push(Some(Counted::NonNull));
            return;
        }
        let inner = self.of_ty(member);
        let inner_slots = inner.slots.clone();
        let inner_counted = inner.counted.clone();
        for (slot, count) in inner_slots.into_iter().zip(inner_counted) {
            slots.push(Slot {
                offset: at.saturating_add(slot.offset),
                ty: slot.ty,
            });
            counted.push(count);
        }
    }

    /// The declared members of a record-shaped type, substituted.
    ///
    /// The same walk `layout::build` does, and it has to be: a member list that
    /// disagreed with the one the offsets were computed from is a value whose
    /// fields are read from the wrong words.
    fn members(&self, ty: &Ty) -> Vec<Ty> {
        field_types(self.tables, ty)
    }

    /// The stride `middle::layout` gives an element type, never zero.
    ///
    /// A zero stride would make a `[T]`'s element count unrecoverable from
    /// `cap` and would make the release loop over its elements not terminate;
    /// a zero-sized element has no counts to release either way, so one is the
    /// harmless floor.
    pub fn stride_of(&mut self, ty: &Ty) -> u32 {
        self.of_ty(ty).layout.stride.max(1)
    }

    /// See `Layouts::glue_key`.
    pub fn glue_key(&mut self, ty: &Ty) -> std::rc::Rc<str> {
        self.layouts.glue_key(ty)
    }

    /// Whether a value of this type owns any reference count at all.
    pub fn counted_type(&mut self, ty: &Ty) -> bool {
        self.counts.counted(self.tables, &mut self.layouts, ty)
    }

    /// Every place a reference count lives inside one value of this type.
    pub fn sites(&mut self, ty: &Ty) -> std::rc::Rc<[Site]> {
        self.counts.sites(self.tables, &mut self.layouts, ty)
    }

    /// See `Counts::weight`.
    pub fn rc_weight(&mut self, ty: &Ty) -> u32 {
        self.counts.weight(self.tables, &mut self.layouts, ty)
    }

    /// See `Counts::pointer_niche_fields`.
    pub fn pointer_niche_fields(
        &mut self,
        ty: &Ty,
    ) -> Vec<crate::compiler::backend::counts::Field> {
        self.counts
            .pointer_niche_fields(self.tables, &mut self.layouts, ty)
    }
}

fn ptr() -> SlotTy {
    SlotTy::Scalar(Scalar::Ptr)
}

/// A slot of `scalar` at `offset`.
const fn word(offset: u32, scalar: Scalar) -> Slot {
    Slot {
        offset,
        ty: SlotTy::Scalar(scalar),
    }
}

/// A `Str`'s slots, `{ base, ptr, len }`, one per word and
/// in `middle::layout`'s field order (`layout::STR_BASE` and the rest).
pub const STR: [Slot; 3] = [
    word(0, Scalar::Ptr),
    word(8, Scalar::Ptr),
    word(16, Scalar::I64),
];

/// A `[T]`'s slots, `{ ptr, len }`, in `layout::LIST_PTR` order.
pub const LIST: [Slot; 2] = [word(0, Scalar::Ptr), word(8, Scalar::I64)];

/// A closure's slots, `{ code, env }`, in `layout::CLOSURE_CODE` order.
pub const CLOSURE: [Slot; 2] = [word(0, Scalar::Ptr), word(8, Scalar::Ptr)];

/// A tagged enum's slots: the tag at 0, and the payload area from `payload`
/// to the enum's `size` as one blob. When a recursive enum packs small fields
/// into the tag's word (`layout::EnumRepr::Tagged`), those fields, up to
/// `head`, are a blob of their own, and the rest of the area, from the next
/// word, is another. The packed fields then load and store as one narrow
/// integer, and each word-aligned field sits at a word-aligned bit.
pub fn tagged(tag: Scalar, payload: u32, head: u32, size: u32) -> Vec<Slot> {
    let tag = Slot {
        offset: 0,
        ty: SlotTy::Scalar(tag),
    };
    let blob = |from: u32, to: u32| Slot {
        offset: from,
        ty: SlotTy::Blob(to.saturating_sub(from)),
    };
    if payload >= head {
        return vec![tag, blob(payload, size)];
    }
    // A recursive enum holds a pointer, so a packed one always has words
    // past the tag's.
    vec![tag, blob(payload, head), blob(body_at(head), size)]
}

/// Where the second blob of a [`tagged`] enum whose packed fields end at
/// `head` starts: the next word.
pub fn body_at(head: u32) -> u32 {
    head.div_ceil(8).saturating_mul(8)
}

/// The one slot a value held in memory crosses a call as: its address.
pub const ADDRESS: Slot = Slot {
    offset: 0,
    ty: SlotTy::Scalar(Scalar::Ptr),
};

/// What is inside a struct, a tuple, a context or one enum variant.
///
/// `semantics::types` owns the walk; it is re-exported here because `repr::`
/// is where this file's callers already look for it.
pub use crate::compiler::semantics::types::{field_types, variant_types};

// ---------------------------------------------------------------------------
// Slots as LLVM types
// ---------------------------------------------------------------------------

/// The LLVM type of one slot.
pub fn slot_type<'ctx>(ctx: &'ctx Context, ty: SlotTy) -> BasicTypeEnum<'ctx> {
    match ty {
        SlotTy::Scalar(Scalar::Bool) => ctx.bool_type().into(),
        SlotTy::Scalar(Scalar::I8) => ctx.i8_type().into(),
        SlotTy::Scalar(Scalar::I16) => ctx.i16_type().into(),
        SlotTy::Scalar(Scalar::I32) => ctx.i32_type().into(),
        SlotTy::Scalar(Scalar::I64) => ctx.i64_type().into(),
        SlotTy::Scalar(Scalar::I128) => ctx.i128_type().into(),
        SlotTy::Scalar(Scalar::F32) => ctx.f32_type().into(),
        SlotTy::Scalar(Scalar::F64) => ctx.f64_type().into(),
        SlotTy::Scalar(Scalar::Ptr) => ctx.ptr_type(inkwell::AddressSpace::default()).into(),
        SlotTy::Blob(bytes) => blob_type(ctx, bytes),
    }
}

/// The widest payload area held as one integer. A wider one is an array.
///
/// InstCombine's cost on an `iN` grows with `N` *and* with the number of
/// fields shifted into it, so a struct of 200 strings in a `Result` — 600
/// `shl`/`or`s into an `i38400`, then 600 `lshr`/`trunc`s out of it — took
/// a minute to optimize. 64 bytes keeps every payload
/// up to eight words in the integer form a small `Result` or `Option` already
/// had.
pub const WIDEST_INT_BLOB: u32 = 64;

/// How a payload area wider than [`WIDEST_INT_BLOB`] is held: an array of
/// `count` integers of `bytes` each, the widest of 8, 4, 2 and 1 that divides
/// the area. `None` for an area held as one integer.
pub fn blob_elements(bytes: u32) -> Option<(u32, u32)> {
    if bytes <= WIDEST_INT_BLOB {
        return None;
    }
    let each = [8, 4, 2, 1]
        .into_iter()
        .find(|e| bytes.is_multiple_of(*e))
        .unwrap_or(1);
    Some((each, bytes.checked_div(each).unwrap_or(bytes)))
}

/// The register type of a payload area of `bytes` bytes: one `iN`, or past
/// [`WIDEST_INT_BLOB`] an array of [`blob_elements`].
pub fn blob_type(ctx: &Context, bytes: u32) -> BasicTypeEnum<'_> {
    match blob_elements(bytes) {
        Some((each, count)) => int_type(ctx, each).array_type(count).into(),
        None => int_type(ctx, bytes).into(),
    }
}

/// `iN` for `bytes` bytes.
///
/// `NonZeroU32::new` is checked rather than asserted because the lint set
/// forbids a panic; a zero-byte blob is not produced (a payload area of no
/// bytes is the bare-integer niche) and `i8` is the harmless answer if one
/// ever were.
pub fn int_type(ctx: &Context, bytes: u32) -> inkwell::types::IntType<'_> {
    match std::num::NonZeroU32::new(bytes.saturating_mul(8)) {
        Some(bits) => ctx
            .custom_width_int_type(bits)
            .unwrap_or_else(|_| ctx.i8_type()),
        None => ctx.i8_type(),
    }
}

/// The register form of a list of slots.
///
/// One slot is the bare scalar rather than a struct of one, because a `Str`
/// length that arrived as `{ i64 }` would need an `extractvalue` in front of
/// every arithmetic operation on it and would read that way in the dump.
pub fn register_type<'ctx>(ctx: &'ctx Context, slots: &[Slot]) -> BasicTypeEnum<'ctx> {
    match slots {
        [] => ctx.struct_type(&[], false).into(),
        [one] => slot_type(ctx, one.ty),
        many => struct_of(ctx, many).into(),
    }
}

/// The literal struct of `slots`, one field per slot: the register form of
/// two slots or more.
fn struct_of<'ctx>(ctx: &'ctx Context, slots: &[Slot]) -> StructType<'ctx> {
    let tys: Vec<BasicTypeEnum<'ctx>> = slots.iter().map(|s| slot_type(ctx, s.ty)).collect();
    ctx.struct_type(&tys, false)
}

/// The register form of an [`ir::Type`].
pub fn ir_type<'ctx>(
    ctx: &'ctx Context,
    reprs: &mut Reprs<'_>,
    program: &ir::Program,
    ty: ir::Type,
) -> BasicTypeEnum<'ctx> {
    match ty {
        ir::Type::I1 => ctx.bool_type().into(),
        ir::Type::I8 => ctx.i8_type().into(),
        ir::Type::I16 => ctx.i16_type().into(),
        ir::Type::I32 => ctx.i32_type().into(),
        ir::Type::I64 => ctx.i64_type().into(),
        ir::Type::I128 => ctx.i128_type().into(),
        ir::Type::F32 => ctx.f32_type().into(),
        ir::Type::F64 => ctx.f64_type().into(),
        ir::Type::Ptr => ctx.ptr_type(inkwell::AddressSpace::default()).into(),
        ir::Type::Unit => ctx.struct_type(&[], false).into(),
        ir::Type::Agg(agg) => {
            let id = agg.id();
            let slots = reprs.of(program, id).slots.clone();
            register_type(ctx, &slots)
        }
    }
}

/// The slots of an [`ir::Type`]: one for a scalar, none for `()`, the
/// aggregate's own for an [`ir::Type::Agg`].
pub fn ir_slots(reprs: &mut Reprs<'_>, program: &ir::Program, ty: ir::Type) -> Vec<Slot> {
    let scalar = |s: Scalar| {
        vec![Slot {
            offset: 0,
            ty: SlotTy::Scalar(s),
        }]
    };
    match ty {
        ir::Type::I1 => scalar(Scalar::Bool),
        ir::Type::I8 => scalar(Scalar::I8),
        ir::Type::I16 => scalar(Scalar::I16),
        ir::Type::I32 => scalar(Scalar::I32),
        ir::Type::I64 => scalar(Scalar::I64),
        ir::Type::I128 => scalar(Scalar::I128),
        ir::Type::F32 => scalar(Scalar::F32),
        ir::Type::F64 => scalar(Scalar::F64),
        ir::Type::Ptr => scalar(Scalar::Ptr),
        ir::Type::Unit => Vec::new(),
        ir::Type::Agg(id) => reprs.of(program, id.id()).slots.clone(),
    }
}

// ---------------------------------------------------------------------------
// A value held in memory
// ---------------------------------------------------------------------------

/// The widest value held in registers. A wider one is held in memory: an SSA
/// value is then a pointer to its memory form, a call passes that pointer and
/// returns through `sret`, and a move is one `memcpy`.
///
/// Moved slot by slot, a value is a run of loads and stores between two calls,
/// and `llc`'s two schedulers are quadratic in such a run: a 200-field struct
/// cost `llc` 174 B instructions in one unit. The
/// measured crossover was between 8 and 16 three-word fields.
pub const WIDEST_IN_REGISTERS: u32 = 256;

/// The bytes a value's slots reach: its layout size less trailing padding.
pub fn extent(slots: &[Slot]) -> u32 {
    slots
        .iter()
        .map(|s| s.offset.saturating_add(s.ty.size()))
        .max()
        .unwrap_or(0)
}

/// The bytes a value of these slots occupies in memory: its [`extent`] rounded
/// up to its alignment, which is its layout's size, padding and all.
pub fn padded(slots: &[Slot]) -> u32 {
    let align = memory_align(slots);
    extent(slots).div_ceil(align).saturating_mul(align)
}

/// The byte ranges `[start, end)` of a value's memory form that no slot covers:
/// its padding, up to [`padded`].
///
/// A list's glue and the runtime ask whether an element is all zero bytes
/// (`Unit::unless_spare`, `cli/runtime/list.rs`'s `spare`), so a store of a
/// whole value writes these too. Only for slots that start at 0: a lone slot
/// at an offset is part of a value, and its neighbours are someone else's.
pub fn gaps(slots: &[Slot]) -> Vec<(u32, u32)> {
    if slots.first().is_none_or(|s| s.offset != 0) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut at = 0u32;
    for slot in slots {
        if slot.offset > at {
            out.push((at, slot.offset));
        }
        at = at.max(slot.offset.saturating_add(slot.ty.size()));
    }
    let end = padded(slots);
    if end > at {
        out.push((at, end));
    }
    out
}

/// Whether a value of these slots is held in memory ([`WIDEST_IN_REGISTERS`]).
pub fn in_memory(slots: &[Slot]) -> bool {
    slots.len() > 1 && extent(slots) > WIDEST_IN_REGISTERS
}

/// The alignment a value of these slots may claim wherever it is: the widest
/// natural alignment among them. No more than its layout's, so it holds for a
/// value inside another one too.
pub fn memory_align(slots: &[Slot]) -> u32 {
    slots.iter().map(|s| s.ty.align()).max().unwrap_or(1).max(1)
}

/// A Buri signature as the machine sees it.
///
/// A value held in memory crosses as one pointer, and a result held in memory
/// comes back through a leading `sret` pointer the caller supplies.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    /// One per LLVM parameter after the `sret` one.
    pub params: Vec<Slot>,
    /// For each of `params`, whether it is the address of a value in memory.
    pub indirect: Vec<bool>,
    /// The register result. Empty for `()` and for a result through `sret`.
    pub rets: Vec<Slot>,
    /// The extent of the result written through the leading pointer.
    pub sret: Option<u32>,
}

impl Machine {
    /// The machine signature of these parameter values and this result.
    pub fn of(params: &[Vec<Slot>], ret: Vec<Slot>) -> Machine {
        let mut out = Machine::default();
        for slots in params {
            if in_memory(slots) {
                out.params.push(ADDRESS);
                out.indirect.push(true);
            } else {
                out.indirect.extend(slots.iter().map(|_| false));
                out.params.extend(slots.iter().copied());
            }
        }
        if in_memory(&ret) {
            out.sret = Some(extent(&ret));
        } else {
            out.rets = ret;
        }
        out
    }

    /// The index of the first parameter after the `sret` pointer.
    pub fn first(&self) -> u32 {
        u32::from(self.sret.is_some())
    }
}

// ---------------------------------------------------------------------------
// Moving a value between the register form and memory
// ---------------------------------------------------------------------------

/// The alignment a slot's access may claim: the natural alignment of the slot,
/// capped by what the containing value is aligned to and by where in it the
/// slot sits. A slot at an odd offset inside an 8-aligned value is 1-aligned,
/// and claiming more would be a lie LLVM is entitled to act on.
pub fn access_align(container_align: u32, slot: Slot) -> u32 {
    let from_offset = if slot.offset == 0 {
        container_align
    } else {
        1 << slot.offset.trailing_zeros()
    };
    slot.ty.align().min(container_align).min(from_offset).max(1)
}

/// Assembles a register value from its slot values.
pub fn assemble<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    slots: &[Slot],
    values: &[BasicValueEnum<'ctx>],
) -> BasicValueEnum<'ctx> {
    match (slots, values) {
        ([], _) => ctx.struct_type(&[], false).const_zero().into(),
        ([_], [one]) => *one,
        (many, vals) => {
            let mut acc = struct_of(ctx, many).get_poison();
            for (i, v) in vals.iter().enumerate() {
                acc = b.insert_field(acc, *v, i as u32, "agg");
            }
            acc.into()
        }
    }
}

/// The slot values at `range` of a register value, and no others.
///
/// A field read wants a few slots of a value that may have hundreds. Taking
/// the whole value apart for it wrote an `extractvalue` per slot per read: a
/// derived `Equal` on a 200-field struct read 400 fields of 600 slots each,
/// 240k instructions of which all but three per read were dead.
pub fn disassemble_range<'ctx>(
    b: At<'ctx>,
    slots: &[Slot],
    value: BasicValueEnum<'ctx>,
    range: std::ops::Range<usize>,
) -> Vec<BasicValueEnum<'ctx>> {
    let range = range.start.min(slots.len())..range.end.min(slots.len());
    range.map(|i| slot_at(b, value, i as u32)).collect()
}

/// The slot value at `index` of a register value. A value of one slot is its
/// slot value, and every slot type is a scalar, a blob or an array of blob
/// words, so a struct is a value of two slots or more.
pub fn slot_at<'ctx>(b: At<'ctx>, value: BasicValueEnum<'ctx>, index: u32) -> BasicValueEnum<'ctx> {
    match value {
        BasicValueEnum::StructValue(s) => b.extract(s, index, "slot"),
        one => one,
    }
}

/// A register value of `N` slots, taken apart.
pub fn disassemble_n<'ctx, const N: usize>(
    b: At<'ctx>,
    value: BasicValueEnum<'ctx>,
) -> [BasicValueEnum<'ctx>; N] {
    let mut index = 0u32;
    [(); N].map(|()| {
        let piece = slot_at(b, value, index);
        index = index.saturating_add(1);
        piece
    })
}

/// A slot's value as an integer of its own width, for packing into a blob.
pub fn slot_to_bits<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    slot: Slot,
    value: BasicValueEnum<'ctx>,
) -> IntValue<'ctx> {
    let int = int_type(ctx, slot.ty.size());
    match value {
        BasicValueEnum::PointerValue(p) => b.ptr_to_int(p, ctx.i64_type(), "p2i"),
        BasicValueEnum::FloatValue(f) => b.bitcast(f, int, "f2i").into_int_value(),
        BasicValueEnum::IntValue(i) => b.zext(i, int, "widen"),
        _ => int.const_zero(),
    }
}

/// The inverse of [`slot_to_bits`].
pub fn slot_from_bits<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    slot: Slot,
    bits: IntValue<'ctx>,
) -> BasicValueEnum<'ctx> {
    match slot_type(ctx, slot.ty) {
        BasicTypeEnum::PointerType(p) => b.int_to_ptr(bits, p, "i2p").into(),
        BasicTypeEnum::FloatType(f) => b.bitcast(bits, f, "i2f"),
        BasicTypeEnum::IntType(i) => b.trunc(bits, i, "narrow").into(),
        other => other.const_zero(),
    }
}

// ---------------------------------------------------------------------------
// A payload area wider than `WIDEST_INT_BLOB`
// ---------------------------------------------------------------------------
//
// The area is an array of `e`-byte integers ([`blob_elements`]). A field goes
// in as pieces of at most `e` bytes each, and a piece lands in one element or
// straddles two. Every shift here is on an `e`-byte integer, so nothing wider
// than a word reaches InstCombine however wide the payload.

/// Puts `value`, held as `slot`, at byte `at` of a wide payload area whose
/// bytes there are still zero.
pub fn put_in_blob<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    at: u32,
    slot: Slot,
    value: BasicValueEnum<'ctx>,
) -> ArrayValue<'ctx> {
    let each = element_bytes(blob);
    let mut blob = blob;
    for (offset, piece) in pieces_of(ctx, b, slot, value, each) {
        blob = put_piece(ctx, b, blob, each, at.saturating_add(offset), piece);
    }
    blob
}

/// The value held as `want` at byte `at` of a wide payload area.
pub fn take_from_blob<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    at: u32,
    want: Slot,
) -> BasicValueEnum<'ctx> {
    let each = element_bytes(blob);
    match slot_type(ctx, want.ty) {
        BasicTypeEnum::ArrayType(array) => {
            let inner = blob_elements(want.ty.size()).map_or(1, |(e, _)| e);
            let mut out = array.const_zero();
            for k in 0..array.len() {
                let start = at.saturating_add(k.saturating_mul(inner));
                let element = take_int(ctx, b, blob, each, start, inner);
                out = b.insert_element(out, element, k, "blob");
            }
            out.into()
        }
        _ => {
            let bits = take_int(ctx, b, blob, each, at, want.ty.size());
            slot_from_bits(ctx, b, want, bits)
        }
    }
}

/// The width of one element of a wide payload area.
fn element_bytes(blob: ArrayValue<'_>) -> u32 {
    match blob.get_type().get_element_type() {
        BasicTypeEnum::IntType(i) => i.get_bit_width().checked_div(8).unwrap_or(1).max(1),
        _ => 1,
    }
}

/// `value` as integers of at most `each` bytes, with their byte offsets in it.
fn pieces_of<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    slot: Slot,
    value: BasicValueEnum<'ctx>,
    each: u32,
) -> Vec<(u32, IntValue<'ctx>)> {
    match value {
        BasicValueEnum::ArrayValue(array) => {
            let inner = element_bytes(array);
            let mut out = Vec::new();
            for k in 0..array.get_type().len() {
                let element = b.extract(array, k, "blob.e").into_int_value();
                let base = k.saturating_mul(inner);
                for (offset, piece) in split(ctx, b, element, inner, each) {
                    out.push((base.saturating_add(offset), piece));
                }
            }
            out
        }
        other => {
            let bits = slot_to_bits(ctx, b, slot, other);
            split(ctx, b, bits, slot.ty.size(), each)
        }
    }
}

/// An integer of `bytes` bytes as pieces of at most `each` bytes.
fn split<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    bits: IntValue<'ctx>,
    bytes: u32,
    each: u32,
) -> Vec<(u32, IntValue<'ctx>)> {
    if bytes <= each {
        return vec![(0, bits)];
    }
    (0..bytes)
        .step_by(each as usize)
        .map(|offset| {
            let moved = shift_right(b, bits, offset);
            let narrow = int_type(ctx, each.min(bytes.saturating_sub(offset)));
            (offset, b.trunc(moved, narrow, "blob.cut"))
        })
        .collect()
}

/// Ors a piece of at most `each` bytes into the elements it covers at byte
/// `at`. A piece that fills an element whole replaces it.
fn put_piece<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    each: u32,
    at: u32,
    piece: IntValue<'ctx>,
) -> ArrayValue<'ctx> {
    let index = at.checked_div(each).unwrap_or(0);
    let within = at.checked_rem(each).unwrap_or(0);
    let bytes = piece.get_type().get_bit_width().checked_div(8).unwrap_or(0);
    if within == 0 && bytes == each {
        return b.insert_element(blob, piece, index, "blob");
    }
    let wide = b.zext(piece, int_type(ctx, each), "blob.w");
    let low = shift_left(b, wide, within);
    let mut blob = or_into(b, blob, index, low);
    if within.saturating_add(bytes) > each {
        let high = shift_right(b, wide, each.saturating_sub(within));
        blob = or_into(b, blob, index.saturating_add(1), high);
    }
    blob
}

/// The `bytes` bytes at byte `at`, as one integer.
fn take_int<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    each: u32,
    at: u32,
    bytes: u32,
) -> IntValue<'ctx> {
    if bytes <= each {
        return take_piece(ctx, b, blob, each, at, bytes);
    }
    let whole = int_type(ctx, bytes);
    let mut acc = whole.const_zero();
    for offset in (0..bytes).step_by(each as usize) {
        let piece = take_piece(
            ctx,
            b,
            blob,
            each,
            at.saturating_add(offset),
            each.min(bytes.saturating_sub(offset)),
        );
        let wide = b.zext(piece, whole, "blob.w");
        let placed = shift_left(b, wide, offset);
        acc = b.or(acc, placed, "blob.or");
    }
    acc
}

/// The `bytes` bytes at byte `at`, where `bytes` is at most `each`: from one
/// element, or from the two it straddles.
fn take_piece<'ctx>(
    ctx: &'ctx Context,
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    each: u32,
    at: u32,
    bytes: u32,
) -> IntValue<'ctx> {
    let index = at.checked_div(each).unwrap_or(0);
    let within = at.checked_rem(each).unwrap_or(0);
    let first = b.extract(blob, index, "blob.e").into_int_value();
    if within == 0 && bytes == each {
        return first;
    }
    let mut bits = shift_right(b, first, within);
    if within.saturating_add(bytes) > each {
        let next = b
            .extract(blob, index.saturating_add(1), "blob.e")
            .into_int_value();
        let high = shift_left(b, next, each.saturating_sub(within));
        bits = b.or(bits, high, "blob.or");
    }
    b.trunc(bits, int_type(ctx, bytes), "blob.cut")
}

/// `bits << bytes * 8`, or `bits` itself for no shift.
fn shift_left<'ctx>(b: At<'ctx>, bits: IntValue<'ctx>, bytes: u32) -> IntValue<'ctx> {
    if bytes == 0 {
        return bits;
    }
    let by = bits
        .get_type()
        .const_int(u64::from(bytes).saturating_mul(8), false);
    b.shl(bits, by, "blob.shl")
}

/// `bits >> bytes * 8`, logical, or `bits` itself for no shift.
fn shift_right<'ctx>(b: At<'ctx>, bits: IntValue<'ctx>, bytes: u32) -> IntValue<'ctx> {
    if bytes == 0 {
        return bits;
    }
    let by = bits
        .get_type()
        .const_int(u64::from(bytes).saturating_mul(8), false);
    b.lshr(bits, by, "blob.shr")
}

/// The area with `bits` ored into element `index`.
fn or_into<'ctx>(
    b: At<'ctx>,
    blob: ArrayValue<'ctx>,
    index: u32,
    bits: IntValue<'ctx>,
) -> ArrayValue<'ctx> {
    let current = b.extract(blob, index, "blob.e").into_int_value();
    let merged = b.or(current, bits, "blob.or");
    b.insert_element(blob, merged, index, "blob")
}
