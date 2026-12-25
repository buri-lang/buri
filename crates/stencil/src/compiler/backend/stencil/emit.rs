//! Stencil selection: one IR instruction to one or more stencils.
//!
//! This is the whole of the paper's §4 "code generation" for this IR. Each arm
//! either names a stencil key directly or falls back to a shorter sequence of
//! more general ones — which is what makes a configuration *level* meaningful:
//! a level that lacks `bin/add/i32/ff/f` gets `sext` + `bin/add/i64/ff/f` +
//! `zext`, and the sweep measures exactly that difference.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "the sums are addresses in a frame and positions inside a value \
              that has already been laid out. A frame offset comes from \
              `Fn2::at`, `Fn2::scratch` or a `FrameSig`, and what is added to \
              it is a field offset, a scratch word or a callee's frame base — \
              all of them inside the frame `jit::frame_sigs` sized from the \
              same slot widths, so the address exists before this file names \
              it. A field offset and the width beside it come from one \
              `middle::layout` entry for the aggregate being read, which is \
              why `field_room` can subtract them: layout put the later field \
              after the earlier one. The rest counts the IR's own vectors — a \
              variant's fields, a call's arguments, a switch's cases — and is \
              bounded by a program already in memory"
)]

use super::abi::{Jump, Lit, Loc, Reg, Word};
use super::jit::KeyArg;
use crate::compiler::backend::intrinsic_keys::{
    checked_kind, json_arm, native_body, CheckedKind, JsonArm, Leaf, Num,
};
use crate::compiler::semantics::types::variant_types;
use crate::diagnostics::Invariant as _;

/// Where an edge's register half reads from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RSrc {
    Reg(Reg),
    Slot(u32),
}
use super::glue::Helper;
use super::jit::{
    copyless_test, dropped, field_read, forward, hop, Bind, Carry, CopySite, ElementGet, Fn2, Jit,
    Label, Plan, Sym, RET, SCRATCH_WORDS, V,
};
use super::route;
use super::rtcall::{source_ty, Src, EQUAL, GREATER, LESS, STR_LEN, STR_PTR};
use super::runtime;
use crate::compiler::backend::counts::{Field, Glue, Op, Site};
use crate::compiler::middle::ir::{self, BinOp, Const, Inst, Target, Term, UnOp};
use crate::compiler::middle::layout::{At, EnumRepr, Repr};
use crate::compiler::semantics::types::{FieldId, FuncIdx, IntPrim, Prim, Scalar, Ty, VariantId};

/// How deep an inline reference-count walk goes.
///
/// [`Jit::field_out_of_line`] sends every compound field two levels short of
/// this into its type's glue, so a walk ends here at the latest: one level for
/// a niche `Option`'s payload and one for that payload's `Str`, `[T]` or
/// closure fields.
pub(crate) const RC_DEPTH: u32 = 8;

/// How many levels of a compound type's counted-pointer walk are emitted
/// inline before the rest goes through the type's own glue. See
/// [`Jit::walk_field`].
const RC_INLINE: u32 = 2;

/// The heaviest field, by `Counts::weight`, that stays inline past
/// [`RC_INLINE`]. Its whole walk is at most this many tests and pointer
/// operations, so inlining it cannot multiply the way a deep record can, and
/// the call it replaces — a frame, a copy of the value into it and back out —
/// cost more than the walk.
const RC_LIGHT: u32 = 4;

/// The heaviest value, by `Counts::weight`, whose reference operation is
/// written out where it happens. A heavier one calls its type's glue: a walk
/// is a test per counted variant and an operation per counted field, and a
/// function makes a reference operation per arm or per field it reads, so
/// writing each one out made a match over `n` counted variants `n²` code.
pub(crate) const RC_OUT_OF_LINE: u32 = 16;

/// The narrowest copy [`Jit::mv`] makes with `mov/128n`'s loop rather than a
/// run of `mov/128`s.
const MOV_LOOP_BYTES: u32 = 256;

/// Each count's stencils, plain and `/shared`, then their `/at` twins, in the
/// order `Jit::count_stencil` picks from.
const INCREF: [&str; 4] = ["incref", "incref/shared", "incref/at", "incref/shared/at"];
const DROP: [&str; 4] = [
    "decref/drop",
    "decref/drop/shared",
    "decref/drop/at",
    "decref/drop/shared/at",
];
/// The branch an `Inst::Unbox` takes on a box nothing else holds. It has no
/// `/at` twins: an `unbox` reads the box's pointer from a frame slot.
const UNIQUE: [&str; 4] = ["unique/br", "unique/br/shared", "", ""];
const FREE: [&str; 4] = [
    "decref/free",
    "decref/free/shared",
    "decref/free/at",
    "decref/free/shared/at",
];

/// A scalar's stencil tag, its width in bits, and whether it is signed.
pub fn prim_tag(s: Scalar) -> (&'static str, u32, bool) {
    match s {
        Scalar::Bool => ("u64", 64, false),
        Scalar::I8 => ("i8", 8, true),
        Scalar::I16 => ("i16", 16, true),
        Scalar::I32 => ("i32", 32, true),
        Scalar::I64 => ("i64", 64, true),
        Scalar::U8 => ("u8", 8, false),
        Scalar::U16 => ("u16", 16, false),
        Scalar::U32 => ("u32", 32, false),
        Scalar::U64 => ("u64", 64, false),
        Scalar::Char => ("u32", 32, false),
        Scalar::F32 => ("f32", 32, true),
        Scalar::F64 => ("f64", 64, true),
        // Sixteen bytes, and the register file is eight: every stencil at
        // these two widths is frame-to-frame (`sources.rs::wide`), which is
        // what the `Loc` tests at each call site already fall back to.
        Scalar::I128 => ("i128", 128, true),
        Scalar::U128 => ("u128", 128, false),
    }
}

/// The literal `v` holds when a stencil can take it as an immediate, or zero —
/// which is the same zero the immediate hole is ignored at when it cannot.
fn constant(st: &Fn2, v: ir::ValueId) -> u64 {
    st.constants.get(v).unwrap_or(0)
}

impl Jit<'_> {
    /// A bound the word in `v`'s slot is under, where the build can see one:
    /// `k + 1` for a literal `k`, the mask plus one for an `&` with a literal,
    /// and the operand's own bound through an integer conversion that keeps
    /// the value.
    ///
    /// Asked only of a shift's count, so the function's other code pays
    /// nothing, and the function's blocks are searched for the definition: a
    /// value has one, and whatever block it is in, it holds wherever it is
    /// read. A parameter answers `None`, which costs the range check and
    /// nothing else. The search ends, because a definition's operands are
    /// defined before it.
    ///
    /// Rule: the bound is of the slot's word, which holds an integer
    /// zero-extended at its own width. A conversion keeps the value only when
    /// the source is an integer under half of both widths, so it is neither
    /// negative nor cut short by the target; that is the one case it passes
    /// on. A float's word is its bits, not its value, so a float source
    /// passes nothing on.
    fn bound_of(
        &self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &Fn2,
        v: ir::ValueId,
    ) -> Option<u64> {
        if let Some(k) = *st.constants.get(v) {
            return Some(k.saturating_add(1));
        }
        let def = code
            .blocks()
            .iter()
            .flat_map(|b| &b.insts)
            .find(|i| i.results().contains(&v))?;
        match *def {
            Inst::Binary {
                op: BinOp::BitAnd,
                lhs,
                rhs,
                ..
            } => [lhs, rhs]
                .iter()
                .filter_map(|o| *st.constants.get(*o))
                .min()
                .map(|k| k.saturating_add(1)),
            Inst::Call { func, ref args, .. } => {
                let ir::Body::Runtime(r) = &prog.funcs.get(func).body else {
                    return None;
                };
                let route::Body::Number(num, route::Number::Convert(to)) =
                    *self.routes.bodies.get(r.key)
                else {
                    return None;
                };
                let from = num.scalar();
                if from.is_float() {
                    return None;
                }
                let b = args
                    .first()
                    .and_then(|a| self.bound_of(prog, code, st, *a))?;
                let half = 1 << from.bits().min(to.bits()).min(64).saturating_sub(1);
                (b <= half).then_some(b)
            }
            _ => None,
        }
    }
}

/// Whether `v` is a `Str` literal defined in the block being emitted, which is
/// where a template puts its text: `str.concat` asks it of its left side
/// (`rtcall.rs::str_concat`). Asked only at a concatenation, so the function's
/// other code pays nothing; a literal from another block is answered `false`,
/// which only costs the call.
fn str_literal(code: &ir::Code, st: &Fn2, v: Option<&ir::ValueId>) -> bool {
    v.is_some_and(|v| {
        code.get(st.cur)
            .insts
            .iter()
            .any(|i| matches!(i, Inst::Const { dest, value: ir::Const::Str(_) } if dest == v))
    })
}

/// Whether a register-promoted `v` also needs its frame slot kept in step.
fn write_through(st: &Fn2, v: ir::ValueId) -> bool {
    *st.wt.get(v)
}

impl<'a> Jit<'a> {
    // -- primitives --------------------------------------------------------

    /// [`Jit::mv`], counting its holes against `site`.
    fn mv_at(&mut self, site: CopySite, dst: u32, src: u32, bytes: u32) {
        let before = self.patched;
        self.mv(dst, src, bytes);
        self.copying.add(site, self.patched - before);
    }

    pub(crate) fn mv(&mut self, dst: u32, src: u32, bytes: u32) {
        if bytes == 0 || dst == src {
            return;
        }
        // Decomposed into fixed-width copies rather than a `memcpy` call: a
        // stencil that calls anything has to preserve the CPS register file
        // across it, and the widest of these is four `ldp`/`stp` pairs.
        let (mut d, mut s, mut left) = (dst, src, bytes);
        // A wide aggregate is one looping stencil and its tail, so a copy is a
        // few stencils however wide it is.
        if left >= MOV_LOOP_BYTES {
            let runs = left / 128;
            self.emit(
                "mov/128n",
                &[
                    Lit::D.of(d as u64),
                    Lit::A.of(s as u64),
                    Lit::N.of(u64::from(runs)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            d += runs * 128;
            s += runs * 128;
            left -= runs * 128;
        }
        while left > 0 {
            let (n, key) = [
                (128u32, "mov/128"),
                (96, "mov/96"),
                (64, "mov/64"),
                (48, "mov/48"),
                (32, "mov/32"),
                (24, "mov/24"),
                (16, "mov/16"),
                (8, "mov/8"),
                (4, "mov/4"),
                (2, "mov/2"),
            ]
            .into_iter()
            .find(|(n, _)| *n <= left)
            .unwrap_or((1, "mov/1"));
            self.emit(
                key,
                &[
                    Lit::D.of(d as u64),
                    Lit::A.of(s as u64),
                    Jump::Cont.to(V::Fall),
                ],
            );
            d += n;
            s += n;
            left -= n;
        }
    }

    pub(crate) fn imm_to(&mut self, dst: u32, v: u64) {
        if v == 0 {
            self.emit("imm/z", &[Lit::D.of(dst as u64), Jump::Cont.to(V::Fall)]);
        } else if v < (1u64 << 32) {
            self.emit(
                "imm/32",
                &[Lit::D.of(dst as u64), Lit::N.of(v), Jump::Cont.to(V::Fall)],
            );
        } else {
            self.emit(
                "imm/64",
                &[
                    Lit::D.of(dst as u64),
                    Word::M.lit(v),
                    Jump::Cont.to(V::Fall),
                ],
            );
        }
    }

    /// [`Jit::imm_to`] for a value that is an address inside the region. Always
    /// the 64-bit form: a region address never fits 32 bits, and the pooled
    /// word it produces is what `cache.rs` relocates.
    pub(crate) fn imm_to_ptr(&mut self, dst: u32, v: u64) {
        debug_assert!(
            super::region::is_pool_handle(v),
            "not a constant-pool handle"
        );
        self.emit(
            "imm/64",
            &[
                Lit::D.of(dst as u64),
                Word::M.ptr(v),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// Stores a frame word's low `w` bytes into a narrower field.
    pub(crate) fn store_w(&mut self, dst: u32, src: u32, w: u32) {
        match w {
            0 => {}
            1 | 2 | 4 => self.emit(
                match w {
                    1 => "store/1",
                    2 => "store/2",
                    _ => "store/4",
                },
                &[
                    Lit::D.of(dst as u64),
                    Lit::A.of(src as u64),
                    Jump::Cont.to(V::Fall),
                ],
            ),
            _ => self.mv(dst, src, w),
        }
    }

    /// Loads a narrow field into a whole frame word, zero-extended — the
    /// invariant every frame slot holds.
    pub(crate) fn load_w(&mut self, dst: u32, src: u32, w: u32) {
        // A field read where it is (`Jit::forward_fields`).
        if dst == src {
            return;
        }
        match w {
            0 => {}
            1 | 2 | 4 => self.emit(
                match w {
                    1 => "loadu/1",
                    2 => "loadu/2",
                    _ => "loadu/4",
                },
                &[
                    Lit::D.of(dst as u64),
                    Lit::A.of(src as u64),
                    Jump::Cont.to(V::Fall),
                ],
            ),
            _ => self.mv(dst, src, w),
        }
    }

    // -- instructions ------------------------------------------------------

    pub(crate) fn inst(&mut self, prog: &ir::Program, code: &ir::Code, st: &mut Fn2, i: &Inst) {
        match i {
            Inst::Const { dest, value } => {
                let off = st.at(*dest);
                let ty = code.ty_of(*dest);
                match value {
                    Const::Unit | Const::Undef | Const::Null => self.imm_to(off, 0),
                    Const::Bool(b) => self.imm_to(off, u64::from(*b)),
                    Const::Char(c) => self.imm_to(off, u32::from(*c) as u64),
                    Const::Int { bits, negative } => {
                        let bits = bits.get();
                        let w = self.width_of(prog, ty);
                        // A literal wider than a word is two stores: truncating
                        // it to one would silently drop the top half of every
                        // `I128` constant in the program.
                        if w > 8 {
                            let x = if *negative { bits.wrapping_neg() } else { bits };
                            self.imm_to(off, x as u64);
                            self.imm_to(off + 8, (x >> 64) as u64);
                            return;
                        }
                        let x = bits as u64;
                        let x = if *negative { x.wrapping_neg() } else { x };
                        let x = if w >= 8 {
                            x
                        } else {
                            x & ((1u64 << (w * 8)) - 1)
                        };
                        self.imm_to(off, x);
                    }
                    Const::Float(f) => {
                        let bits = if ty == ir::Type::F32 {
                            (*f as f32).to_bits() as u64
                        } else {
                            f.to_bits()
                        };
                        self.imm_to(off, bits);
                    }
                    Const::Str(s) => {
                        // A literal is `{ base: null, ptr, len }` and
                        // IMMORTAL, so it touches no allocator; bit 63 of `len`
                        // is the ASCII flag.
                        let bytes = s.as_bytes();
                        let ptr = self.region.pool_bytes(bytes);
                        let ascii = bytes.iter().all(|b| *b < 0x80);
                        let len = bytes.len() as u64 | (u64::from(ascii) << 63);
                        self.imm_to(off, 0);
                        self.imm_to_ptr(off + 8, ptr);
                        self.imm_to(off + 16, len);
                    }
                }
            }
            Inst::Unary {
                dest,
                op,
                prim,
                arg,
                site,
            } => {
                let at = self.region.code_addr();
                self.unary(prog, code, st, *dest, *op, *prim, *arg);
                self.place(*site, at);
            }
            Inst::Binary {
                dest,
                op,
                prim,
                lhs,
                rhs,
                site,
            } => {
                let at = self.region.code_addr();
                self.binary(st, *dest, *op, *prim, *lhs, *rhs);
                self.place(*site, at);
            }
            Inst::Call { dest, func, args } => self.call(prog, code, st, *dest, *func, args),
            Inst::CallIndirect { dest, callee, args } => {
                self.call_indirect(prog, code, st, *dest, *callee, args)
            }
            Inst::CallIntrinsic {
                dest,
                key,
                answer,
                args,
            } => {
                let route = *self.routes.calls.get(*key);
                self.intrinsic(prog, code, st, *dest, (route, *answer), args)
            }
            // The row's three arguments, and the step after them.
            Inst::Parallel(p) => {
                let tail = self.step_words(st, p);
                let list: Vec<(u32, ir::Type)> = [p.sched, p.ctx, p.items]
                    .iter()
                    .map(|a| (st.at(*a), code.ty_of(*a)))
                    .collect();
                let dest = (st.at(p.dest), code.ty_of(p.dest));
                let entry = runtime::parallel(p.tasks);
                self.rt_call(prog, st, (entry, p.answer), dest, &list, tail);
            }
            // The row's arguments, and the closure after them.
            Inst::Handover(h) => {
                let entry = runtime::handoff(h.kept.row());
                let list: Vec<(u32, ir::Type)> =
                    h.args.iter().map(|a| (st.at(*a), code.ty_of(*a))).collect();
                let tail = self.handover_words(st, entry, h, &list);
                let dest = (st.at(h.dest), code.ty_of(h.dest));
                self.rt_call(prog, st, (entry, h.answer), dest, &list, tail);
            }
            Inst::MakeStruct { dest, ty, fields } => {
                let d = st.at(*dest);
                let l = self.layout_id_shared(prog, ty.id());
                let owner = &prog.type_info(ty.id()).ty;
                let ftys = prog.types.fields(*ty);
                for ((f, at), t) in fields.iter().zip(l.fields.iter()).zip(ftys.iter()) {
                    let w = self.width_of(prog, code.ty_of(*f));
                    if w == 0 {
                        continue;
                    }
                    let off = at.bytes();
                    if self.boxes(owner, t) {
                        self.box_into(d + off, st.at(*f), w, t);
                        continue;
                    }
                    self.store_w(d + off, st.at(*f), w);
                }
            }
            Inst::GetField {
                dest,
                agg,
                ty,
                field,
            } => {
                let l = self.layout_id_shared(prog, ty.id());
                let owner = &prog.type_info(ty.id()).ty;
                let w = self.width_of(prog, code.ty_of(*dest));
                let off = l.fields.get(*field).bytes();
                let src = st.at(*agg) + off;
                if self.boxes(owner, &prog.types.field(*ty, *field)) {
                    self.unbox_from(st.at(*dest), src, w);
                    return;
                }
                self.load_w(st.at(*dest), src, w);
            }
            Inst::MakeEnum {
                dest,
                ty,
                variant,
                fields,
            } => self.make_enum(prog, code, st, *dest, *ty, *variant, fields),
            Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                let l = self.enum_layout(prog, *ty);
                let at = l.variants.get(*variant).get(*field).bytes();
                let w = self.width_of(prog, code.ty_of(*dest));
                if matches!(l.repr, EnumRepr::PointerNiche { .. }) {
                    if w > 0 {
                        self.ptr_load(st.at(*dest), st.at(*agg), at, w);
                    }
                    return;
                }
                let src = st.at(*agg) + at;
                let head = prog.types.enum_head(*ty);
                if self.boxes(&head.ty, &head.payload(self.tables, *variant, *field)) {
                    self.unbox_from(st.at(*dest), src, w);
                    return;
                }
                self.load_w(st.at(*dest), src, w)
            }
            // A box nothing else holds is freed and its value keeps the
            // box's counts; otherwise the value takes counts of its own and
            // the box is released, as `llvm/emit.rs`'s `unbox` does.
            Inst::Unbox {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                let at = self
                    .enum_layout(prog, *ty)
                    .variants
                    .get(*variant)
                    .get(*field)
                    .bytes();
                let src = st.at(*agg) + at;
                let w = self.width_of(prog, code.ty_of(*dest));
                let head = prog.types.enum_head(*ty);
                let field_ty = head.payload(self.tables, *variant, *field);
                // The value may take the slot the box's pointer is in, so the
                // pointer is kept in scratch first: the first word, which no
                // retain or release writes (the spare is a walk's).
                self.mv(st.scratch, src, 8);
                let block = st.scratch;
                self.unbox_from(st.at(*dest), block, w);
                let (shared, done) = (st.label(), st.label());
                let (key, mask) = self.count_key(UNIQUE, None);
                self.emit(
                    key,
                    &[
                        Lit::A.of(u64::from(block)),
                        mask,
                        Jump::T.to(V::Fall),
                        Jump::F.to(V::Blk(shared)),
                    ],
                );
                self.count_block(st, block, None, Op::Release, None);
                self.emit("jump", &[Jump::T.to(V::Blk(done))]);
                let here = self.label_here();
                st.place(shared, here);
                self.rc(prog, code, st, *dest, Op::Retain);
                let glue = self.rc_counted(&field_ty).then(|| {
                    self.helper(Helper::Walk {
                        ty: field_ty,
                        op: Op::Release,
                    })
                });
                self.count_block(st, block, None, Op::Release, glue);
                let here = self.label_here();
                st.place(done, here);
            }
            Inst::GetTag { dest, agg, ty } => self.get_tag(prog, st, *dest, *agg, *ty),
            Inst::MakeClosure { dest, func, env } => {
                // `{ code, env }` has one shape whatever the target is, and a
                // **thunk** is what makes that true: a lambda lifted by
                // `middle::closures` takes the environment as its first
                // parameter, and a named function referenced as a value
                // (`let f = identity<Int>`) does not.
                // `llvm/emit.rs::make_closure` builds the same two words.
                let d = st.at(*dest);
                let thunk = self.helper(super::glue::Helper::Thunk {
                    func: *func,
                    boxed: env.is_some(),
                });
                self.emit(
                    "imm/64",
                    &[
                        Lit::D.of(d as u64),
                        Word::M.sym(thunk),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                match env {
                    Some(e) => self.build_env(prog, code, st, d + super::glue::ENV_WORD, e.value),
                    None => self.imm_to(d + super::glue::ENV_WORD, 0),
                }
            }
            // A list of constant numbers is `IMMORTAL` (`Inst::MakeArray`):
            // counting it changes nothing.
            Inst::IncRef { value } | Inst::DecRef { value, .. } if st.immortal.contains(value) => {}
            Inst::IncRef { value } => self.rc(prog, code, st, *value, Op::Retain),
            Inst::DecRef { value, .. } => self.rc(prog, code, st, *value, Op::Release),
            Inst::Abort { message } => {
                // `buri_rt_abort` is `noreturn`, so whatever the block's
                // terminator was is dead. The census counts 6,870 `abort +
                // unreachable` pairs at 104k lines; this is the other half of
                // the same observation.
                //
                // It takes the bytes and a count rather than a NUL-terminated
                // string, because that is the shape `cli/runtime/lib.rs` §2
                // rule 1 gives a borrowed `Str` and the abort message the other
                // two backends pass is one.
                let b = message.as_bytes();
                let p = self.region.pool_bytes(b);
                self.emit("abort", &[Word::M.ptr(p), Lit::N.of(b.len() as u64)]);
            }
            Inst::MakeArray { dest, ty, elems } => {
                let d0 = st.at(*dest);
                // A list of constant numbers is a zero-filled block of the
                // unit's, which its first use copies in from the pool and
                // makes `IMMORTAL`, as LLVM's is a block of its data: nothing
                // frees it or counts it, and anything that writes to it
                // copies it first.
                if let Some(stride) = self.constant_list(prog, *ty, elems, &st.constants) {
                    let bytes = (elems.len() * stride) as u64;
                    let mut template = Vec::with_capacity(16 + elems.len() * stride);
                    template.extend_from_slice(&u64::MAX.to_le_bytes());
                    template.extend_from_slice(&bytes.to_le_bytes());
                    for e in elems {
                        let k = st.constants.get(*e).unwrap_or(0).to_le_bytes();
                        template.extend_from_slice(k.get(..stride).unwrap_or_default());
                    }
                    template.resize(template.len().next_multiple_of(8), 0);
                    let words = (template.len() / 8 - 1) as u64;
                    let from = self.region.pool_bytes(&template);
                    let block = self.region.zero_block(8 + words * 8);
                    self.emit(
                        "list/const",
                        &[
                            Lit::D.of(u64::from(d0)),
                            Lit::C.of(elems.len() as u64),
                            Lit::N.of(words),
                            Word::R.ptr(block),
                            Word::M.ptr(from),
                            Jump::Cont.to(V::Fall),
                        ],
                    );
                    return;
                }
                // One allocation and `n` stores.
                let stride = u64::from(self.list_elem(prog, *ty).0);
                // One block of `n * stride` bytes with the 16-byte header,
                // and the count beside it; the elements are stored
                // below. `elemalloc/raw` is `buri_rt_alloc` behind the
                // null-for-empty rule, which is the same block
                // `buri_rt_list_new` would have answered. Every element is
                // stored, so the block isn't cleared first.
                let n = st.scratch;
                self.imm_to(n, elems.len() as u64);
                self.emit(
                    "elemalloc/raw",
                    &[
                        Lit::D.of(d0 as u64),
                        Lit::A.of(n as u64),
                        Lit::P.of(stride),
                        Jump::Cont0.to(V::Fall),
                    ],
                );
                self.imm_to(d0 + 8, elems.len() as u64);
                for (i, e) in elems.iter().enumerate() {
                    let w = self.width_of(prog, code.ty_of(*e)).min(stride as u32);
                    let src = st.at(*e);
                    let base = i as u64 * stride;
                    // A wide element is one looping copy, as `mv`'s is, so
                    // the code is a few stencils however wide the element is.
                    if w >= MOV_LOOP_BYTES {
                        let off = u32::try_from(base).ok().or_ice("a list literal over 4 GiB");
                        self.ptr_store(src, d0, off, w);
                        continue;
                    }
                    // An element wider than a word is copied a word at a time,
                    // which is what the aggregate's flat frame layout allows.
                    let (mut done, mut k) = (0u32, 0u64);
                    while done < w {
                        let (n, key) = [(8u32, "pstore/8"), (4, "pstore/4"), (2, "pstore/2")]
                            .into_iter()
                            .find(|(n, _)| *n <= w - done)
                            .unwrap_or((1, "pstore/1"));
                        self.emit(
                            key,
                            &[
                                Lit::A.of(d0 as u64),
                                Lit::B.of((src + done) as u64),
                                Lit::N.of(base + k),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        done += n;
                        k += u64::from(n);
                    }
                }
            }
            // "An element, with the bounds check already done" — every
            // emission site is guarded by a comparison against `ArrayLen` in a
            // dominating block (`middle/ir.rs`), so this is one indexed copy
            // and nothing else. A register-machine backend spells the same
            // three pieces; `eload` is the three of them as one stencil.
            Inst::ArrayGet {
                dest,
                array,
                ty,
                index,
            } => {
                let (li, ld) = (st.loc(*index), st.home(*dest));
                // `reads_register` lets any element's index be a register, and
                // scalar element loads (`F64` into `g0..g2`, integer/bool/char
                // into `r0..r2`) write straight into their destination register.
                if let Some((is_f64, w)) = super::jit::elem_reg_ty(code.ty_of(*dest)) {
                    if is_f64 && matches!(ld, Loc::Reg(_)) {
                        self.emit(
                            &key!["eloadf/", li.tag(), ld.tag()],
                            &[
                                Lit::D.of(u64::from(st.at(*dest))),
                                Lit::A.of(u64::from(st.at(*array))),
                                Lit::B.of(u64::from(st.at(*index))),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        return;
                    }
                    if li != Loc::Frame || ld != Loc::Frame {
                        let fam = if w == 8 { "eload/" } else { "eloadz/" };
                        self.emit(
                            &key![fam, w, "/", li.tag(), ld.tag()],
                            &[
                                Lit::D.of(u64::from(st.at(*dest))),
                                Lit::A.of(u64::from(st.at(*array))),
                                Lit::B.of(u64::from(st.at(*index))),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        return;
                    }
                }
                let (_, w, _) = self.list_elem(prog, *ty);
                self.elem_load(st.at(*dest), st.at(*array), st.at(*index), li.reg(), w);
            }
            Inst::ArrayLen { dest, array } => {
                // `[T]` is `{ ptr, len }`, so the length is O(1).
                self.mv(st.at(*dest), st.at(*array) + 8, 8)
            }
            // The count goes through scratch first, because the destination's
            // slot may be the one the count dies in.
            Inst::ArrayAlloc {
                dest,
                ty,
                len,
                partial,
            } => {
                let stride = u64::from(self.list_elem(prog, *ty).0);
                let (d, n) = (st.at(*dest), st.scratch);
                self.mv(n, st.at(*len), 8);
                self.emit(
                    if *partial {
                        "elemalloc"
                    } else {
                        "elemalloc/raw"
                    },
                    &[
                        Lit::D.of(u64::from(d)),
                        Lit::A.of(u64::from(n)),
                        Lit::P.of(stride),
                        Jump::Cont0.to(V::Fall),
                    ],
                );
                self.mv(d + 8, n, 8);
            }
            Inst::ArraySet {
                array,
                ty,
                index,
                value,
            } => {
                let (li, lv) = (st.loc(*index), st.loc(*value));
                if let Some((is_f64, w)) = super::jit::elem_reg_ty(code.ty_of(*value)) {
                    if is_f64 && matches!(lv, Loc::Reg(_)) {
                        self.emit(
                            &key!["estoref/", li.tag(), lv.tag()],
                            &[
                                Lit::D.of(u64::from(st.at(*value))),
                                Lit::A.of(u64::from(st.at(*array))),
                                Lit::B.of(u64::from(st.at(*index))),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        return;
                    }
                    if li != Loc::Frame || lv != Loc::Frame {
                        self.emit(
                            &key!["estore/", w, "/", li.tag(), lv.tag()],
                            &[
                                Lit::D.of(u64::from(st.at(*value))),
                                Lit::A.of(u64::from(st.at(*array))),
                                Lit::B.of(u64::from(st.at(*index))),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        return;
                    }
                }
                let (_, w, _) = self.list_elem(prog, *ty);
                // `reads_register` lets any element's index be a register.
                self.elem_store(st.at(*value), st.at(*array), st.at(*index), li.reg(), w);
            }
            // `elemalloc` zeroes the block, so the elements past `len` are the
            // spare slots the drop glue skips, and the block is kept.
            Inst::ArrayPrefix {
                dest, array, len, ..
            } => {
                let (d, n) = (st.at(*dest), st.scratch);
                self.mv(n, st.at(*len), 8);
                self.mv(d, st.at(*array), 8);
                self.mv(d + 8, n, 8);
            }
            // `xs[from..]`, for the `..rest` of an array pattern. A **copy**,
            // not a view: a `[T]` is never one — its header is at `ptr - 16` —
            // so handing back an interior pointer would make the next `decref`
            // read a header that is not one. Every element is retained on the
            // way out, so the counts balance against the copy's own eventual
            // release.
            Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned: true,
            } => {
                let (stride, _, _) = self.list_elem(prog, *ty);
                let elem = prog.types.elem(*ty);
                let glue = |name: Option<Sym>| name.map_or(Src::Imm(0), Src::Sym);
                let retain = glue(self.element_glue(elem));
                let release = glue(self.value_release(elem));
                let src = st.at(*array);
                let dst = st.at(*dest);
                // `buri_rt_list_slice_owned(ptr, len, from, stride, retain,
                // release, out)`, which takes the list's count.
                let args = [
                    Src::Word(src),
                    Src::Word(src + 8),
                    Src::Word(st.at(*from)),
                    Src::Imm(u64::from(stride)),
                    retain,
                    release,
                    Src::Addr(dst),
                ];
                self.c_call("buri_rt_list_slice_owned", st, &args, &[], dst, "v");
            }
            Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned: false,
            } => {
                let (stride, _, _) = self.list_elem(prog, *ty);
                let glue = self.element_glue(prog.types.elem(*ty));
                let src = st.at(*array);
                let dst = st.at(*dest);
                // `buri_rt_list_slice(ptr, len, start, end, stride, retain,
                // out)`: **seven** parameters, and `end` is the length because
                // `ArraySlice` is `xs[from..]`. A `[T]` is two words, not the
                // three a `Str` is, so reading a third slid every argument
                // along and handed the entry a null out-pointer.
                let args = [
                    Src::Word(src),
                    Src::Word(src + 8),
                    Src::Word(st.at(*from)),
                    Src::Word(src + 8),
                    Src::Imm(u64::from(stride)),
                    match glue {
                        Some(name) => Src::Sym(name),
                        None => Src::Imm(0),
                    },
                    Src::Addr(dst),
                ];
                self.c_call("buri_rt_list_slice", st, &args, &[], dst, "v");
            }
            Inst::ShowPrim {
                dest,
                prim,
                value,
                slot,
            } => {
                let (d, a) = (st.at(*dest), st.at(*value));
                match slot {
                    Some(k) => self.show_int_in(st, *prim, a, d, *k),
                    // `quoted = false`: a `Char` renders as its own bytes.
                    None => self.show_prim(st, *prim, a, d, false),
                }
            }
        }
    }

    /// The `ArrayGet` `get`, at `k`, of a record every read of which is a
    /// `GetField` of an `Int` right after it: how many such reads follow.
    /// Each read where it is costs a load and a store, and the copy of the
    /// record about an `ldp` and `stp` pair every four words, so there are no
    /// more reads than that. `middle::layout` never puts an `Int` field
    /// behind a pointer.
    pub(crate) fn element_fields(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        insts: &[Inst],
        (k, get): (usize, ElementGet),
        uses: &ir::PerValue<u32>,
    ) -> Option<usize> {
        let n = *uses.get(get.dest) as usize;
        let ints = insts.get(k + 1..k + 1 + n)?.iter().all(|i| {
            matches!(i, Inst::GetField { dest, agg, .. }
                if *agg == get.dest && code.ty_of(*dest) == ir::Type::I64)
        });
        let size = self.list_elem(prog, get.list).0;
        (ints && n <= (size as usize / 8).div_ceil(4)).then_some(n)
    }

    /// The fields the `GetField`s after the `ArrayGet` at `k` read
    /// ([`Jit::element_fields`]), each loaded from the element where it is:
    /// `eaddr` puts the element's address in `r2`, which `regalloc` keeps
    /// free there, and each `Int` is loaded through it, where a frame temp
    /// and a copy of the whole record were. Answers how many reads it made,
    /// so they are passed over, or zero where it made none.
    pub(crate) fn fields_in_place(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &Fn2,
        block: &ir::Block,
        (k, get): (usize, ElementGet),
    ) -> usize {
        let Some(n) = self.element_fields(prog, code, &block.insts, (k, get), &st.uses) else {
            return 0;
        };
        let stride = self.list_elem(prog, get.list).0;
        self.eaddr(st, get.array, get.index, stride);
        let reads = block
            .insts
            .iter()
            .skip(k + 1)
            .take(n)
            .filter_map(field_read);
        for (dest, ty, field) in reads {
            let off = self
                .layout_id_shared(prog, ty.id())
                .fields
                .get(field)
                .bytes();
            // Only the last read may be in a register (`regalloc`).
            self.emit(
                &key!["rget/8/", st.home(dest).tag()],
                &[
                    Lit::D.of(u64::from(st.at(dest))),
                    Lit::N.of(u64::from(off)),
                    Jump::Cont.to(V::Fall),
                ],
            );
        }
        n
    }

    /// `r2` takes the address of `array`'s element at `index`, whose stride
    /// `eaddr` bakes in where it has a stencil for it.
    fn eaddr(&mut self, st: &Fn2, array: ir::ValueId, index: ir::ValueId, stride: u32) {
        let b = st.loc(index).tag();
        let binds = [
            Lit::A.of(u64::from(st.at(array))),
            Lit::B.of(u64::from(st.at(index))),
            Lit::N.of(u64::from(stride)),
            Jump::Cont.to(V::Fall),
        ];
        // `sources.rs` has one for each power of two from 8 to 64.
        if stride.is_power_of_two() && (8..=64).contains(&stride) {
            self.emit(&key!["eaddr/", b, "/", stride], &binds);
        } else {
            self.emit(&key!["eaddr/", b], &binds);
        }
    }

    /// The `MakeStruct` at `k`, where the `ArraySet` after it stores the
    /// record, no field is made here for it alone, and every field is whole
    /// frame words, not boxed:
    /// `(fields, record, array, list, index)`. A narrower field leaves padding
    /// a copy of the whole record would have written, and a boxed one is a
    /// block `box_into` makes in the frame.
    pub(crate) fn element_record<'c>(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        insts: &'c [Inst],
        k: usize,
        uses: &ir::PerValue<u32>,
    ) -> Option<(
        &'c [ir::ValueId],
        ir::RecTy,
        ir::ValueId,
        ir::ListTy,
        ir::ValueId,
    )> {
        let (
            Some(Inst::MakeStruct { dest, ty, fields }),
            Some(Inst::ArraySet {
                array,
                ty: list,
                index,
                value,
            }),
        ) = (insts.get(k), insts.get(k + 1))
        else {
            return None;
        };
        // The store is the record's one read ([`Inst::ArraySet`]), so its
        // frame temp, which is never written, is never read either.
        if value != dest {
            return None;
        }
        // A field a load or arithmetic defines here for the record alone is
        // written into the frame temp where it is defined (`alias_parts`), and
        // building into the element would load it again, which costs more
        // than the copy of a record of such fields saves.
        let made = |f: &ir::ValueId| {
            *uses.get(*f) == 1
                && insts.iter().take(k).any(|i| {
                    matches!(
                        i,
                        Inst::ArrayGet { .. } | Inst::Binary { .. } | Inst::Unary { .. }
                    ) && i.results().contains(f)
                })
        };
        if fields.iter().any(made) {
            return None;
        }
        let owner = &prog.type_info(ty.id()).ty;
        let ftys = prog.types.fields(*ty);
        let words = fields.iter().zip(ftys.iter()).all(|(f, t)| {
            self.width_of(prog, code.ty_of(*f)).is_multiple_of(8) && !self.boxes(owner, t)
        });
        words.then_some((fields.as_slice(), *ty, *array, *list, *index))
    }

    /// The record a `MakeStruct` at `k` makes, built straight into the element
    /// the `ArraySet` after it stores it in ([`Jit::element_record`]). `eaddr`
    /// puts the element's address in `r2`, which `regalloc` keeps free there,
    /// and each word of each field is stored through it, where a frame temp
    /// and a copy of the whole record were. Answers whether it did, so the
    /// store is passed over.
    pub(crate) fn make_into(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &Fn2,
        block: &ir::Block,
        k: usize,
    ) -> bool {
        let Some((fields, ty, array, list, index)) =
            self.element_record(prog, code, &block.insts, k, &st.uses)
        else {
            return false;
        };
        let stride = self.list_elem(prog, list).0;
        self.eaddr(st, array, index, stride);
        let l = self.layout_id_shared(prog, ty.id());
        for (f, at) in fields.iter().zip(l.fields.iter()) {
            let w = self.width_of(prog, code.ty_of(*f));
            for word in (0..w).step_by(8) {
                self.emit(
                    "rput/8",
                    &[
                        Lit::A.of(u64::from(st.at(*f) + word)),
                        Lit::N.of(u64::from(at.bytes() + word)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
        }
        true
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the `MakeEnum` instruction's operands, its enum among them"
    )]
    fn make_enum(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        e: ir::EnumTy,
        variant: VariantId,
        fields: &[ir::ValueId],
    ) {
        let d = st.at(dest);
        let l = self.enum_layout(prog, e);
        if let EnumRepr::PointerNiche {
            empty_variant,
            payload_size,
            ..
        } = l.repr
        {
            if variant == empty_variant {
                self.imm_to(d, 0);
                return;
            }
            let offs: Vec<At> = l.variants.get(variant).as_slice().to_vec();
            let (block, one) = (st.scratch, st.scratch + 8);
            self.imm_to(one, 1);
            self.emit(
                "elemalloc",
                &[
                    Lit::D.of(u64::from(block)),
                    Lit::A.of(u64::from(one)),
                    Lit::P.of(u64::from(payload_size.max(1))),
                    Jump::Cont0.to(V::Fall),
                ],
            );
            for (f, o) in fields.iter().zip(offs) {
                let w = self.width_of(prog, code.ty_of(*f));
                if w > 0 {
                    self.ptr_store(st.at(*f), block, o.bytes(), w);
                }
            }
            self.mv(d, block, 8);
            return;
        }
        self.put_enum(prog, st, d, e, variant, |s, st, offs, owner, ftys| {
            for ((f, o), t) in fields.iter().zip(offs.iter().copied()).zip(ftys) {
                let w = s.width_of(prog, code.ty_of(*f));
                if s.boxes(owner, t) {
                    s.box_into(d + o.bytes(), st.at(*f), w, t);
                    continue;
                }
                s.store_w(d + o.bytes(), st.at(*f), w);
            }
        });
    }

    /// Variant `variant` of `e` at frame offset `d`: its discriminant where
    /// the layout has one, and `payload` to store its fields where it has any,
    /// handed their offsets, the enum's type and their declared types.
    fn put_enum(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        d: u32,
        e: ir::EnumTy,
        variant: VariantId,
        payload: impl FnOnce(&mut Self, &mut Fn2, &[At], &Ty, &[Ty]),
    ) {
        let owner = &prog.type_info(e.id()).ty;
        let l = self.enum_layout(prog, e);
        let ftys = variant_types(self.tables, owner, variant.index());
        let offs: &[At] = l.variants.get(variant).as_slice();
        match &l.repr {
            EnumRepr::Bare { tag } => self.imm_w(d, tag.size(), variant.index() as u64),
            EnumRepr::Tagged { tag, .. } => {
                self.imm_w(d, tag.size(), variant.index() as u64);
                payload(self, st, offs, owner, &ftys);
            }
            EnumRepr::Niche { null_at, .. } => {
                if offs.is_empty() {
                    // The null variant of a niche-encoded enum.
                    self.imm_to(d + null_at.bytes(), 0);
                } else {
                    payload(self, st, offs, owner, &ftys);
                }
            }
            EnumRepr::PointerNiche { .. } => {}
        }
    }

    /// Variant `variant` of `e` at frame offset `d`, around a payload already
    /// in place: [`Self::put_enum`] with nothing to store.
    pub(crate) fn put_tag(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        d: u32,
        e: ir::EnumTy,
        variant: VariantId,
    ) {
        self.put_enum(prog, st, d, e, variant, |_, _, _, _, _| {});
    }

    /// `derivePrimJson.<T>` — one primitive as a `Json`, which is
    /// `middle::derives`' third type-directed leaf.
    ///
    /// `llvm/emit.rs::json_prim` is the twin, and the two agree because the
    /// three decisions are made in one place each: [`json_arm`] says which arm
    /// a primitive encodes to, [`JsonArm::variant`] says where that arm sits
    /// in `core/json`'s declaration, and `middle::layout` says where its payload
    /// sits in the value. Nothing here reads a variant number or an offset it
    /// wrote down itself.
    ///
    /// The `Str` arm is the one with a count in it. `middle::rc`'s contract is
    /// that a runtime intrinsic **borrows** its arguments and returns a fresh
    /// count (`rc.rs`'s header), and this one's result *keeps* the argument's
    /// block — so the retain is the difference between that contract and a
    /// double free, and it is the whole walk rather than one `incref` because
    /// what is retained may be a struct with a counted field rather than a bare
    /// pointer.
    fn json_prim(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        (prim, e): (Prim, ir::EnumTy),
        arg: ir::ValueId,
        dest: ir::ValueId,
    ) {
        let arm = json_arm(prim).or_ice("a number encodes through `derivePrimShow`");
        let (d, a) = (st.at(dest), st.at(arg));
        // Where the payload is before it is stored: the argument itself, or a
        // scratch word the conversion wrote it to.
        let src = match arm {
            JsonArm::Bool => a,
            JsonArm::Str => match prim {
                Prim::Str | Prim::Template => {
                    self.rc(prog, code, st, arg, Op::Retain);
                    a
                }
                // A `Char` is a one-scalar string, and the runtime already
                // builds it: `buri_rt_char_to_str` is the unquoted half of
                // `show_prim`'s `Char` arm, and the block it answers is fresh,
                // so this arm needs no retain.
                _ => {
                    let at = [Src::Word(a), Src::Addr(st.scratch)];
                    self.c_call(runtime::CHAR_TO_STR, st, &at, &[], st.scratch, "v");
                    st.scratch
                }
            },
        };
        let variant = arm.variant();
        self.put_enum(prog, st, d, e, variant, |s, _, offs, _, ftys| {
            for (o, t) in offs.iter().zip(ftys) {
                let w = s.layout_of_type(*t).size;
                s.store_w(d + o.bytes(), src, w);
            }
        });
    }

    /// A **boxed** field: `middle::layout` puts a pointer where the field would
    /// be, for the field that would otherwise make the owner recursive
    /// (`Layouts::boxes`). So writing one is an allocation, a copy and a store
    /// of the pointer — the shape a boxed `counts::Field` releases.
    ///
    /// When `ty` is an enum with variants that have no fields, a value of one
    /// of them is `buri_rt_fieldless`'s `IMMORTAL` block for its tag instead
    /// ([`Self::fieldless_mask`]): a tree's `.Leaf` was half its allocations.
    fn box_into(&mut self, dest: u32, src: u32, size: u32, ty: &Ty) {
        let mask = self.fieldless_mask(ty, size);
        let (fixed, sized) = if mask == 0 {
            (key!["box/", size], "box/n")
        } else {
            (key!["box/fl/", size], "box/fl/n")
        };
        let mut holes = vec![
            Lit::D.of(u64::from(dest)),
            Lit::A.of(u64::from(src)),
            Jump::Cont0.to(V::Fall),
        ];
        if mask != 0 {
            holes.push(Lit::P.of(mask));
            holes.push(Word::R.ext(runtime::FIELDLESS));
        }
        if self.has(&fixed) {
            self.emit(&fixed, &holes);
            return;
        }
        holes.push(Lit::N.of(u64::from(size)));
        self.emit(sized, &holes);
    }

    /// Bit `t` set for each variant `t` of `ty` that has no fields and a
    /// `buri_rt_fieldless` block, or `0` when `ty` isn't a tagged enum with
    /// one, or a box of `size` bytes is wider than the blocks. The variants
    /// are fewer than 64, so the stencil's shift by the tag stays in range.
    fn fieldless_mask(&mut self, ty: &Ty, size: u32) -> u64 {
        if size > runtime::FIELDLESS_BYTES {
            return 0;
        }
        let l = self.layout_shared(ty);
        let Repr::Enum {
            repr: EnumRepr::Tagged { .. },
            variants,
        } = &l.repr
        else {
            return 0;
        };
        if variants.len() > 64 {
            return 0;
        }
        variants
            .iter()
            .take(runtime::FIELDLESS_TAGS as usize)
            .enumerate()
            .filter(|(_, fields)| fields.is_empty())
            .fold(0, |m, (t, _)| m | 1 << t)
    }

    /// Reading one back: the field holds the block's pointer, and the value is
    /// the bytes it names.
    fn unbox_from(&mut self, dest: u32, at: u32, size: u32) {
        self.ptr_load(dest, at, 0, size);
    }

    pub(crate) fn imm_w(&mut self, dst: u32, w: u32, v: u64) {
        match w {
            1 | 2 | 4 => self.emit(
                match w {
                    1 => "immw/1",
                    2 => "immw/2",
                    _ => "immw/4",
                },
                &[Lit::D.of(dst as u64), Lit::N.of(v), Jump::Cont.to(V::Fall)],
            ),
            _ => self.imm_to(dst, v),
        }
    }

    fn get_tag(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        dest: ir::ValueId,
        agg: ir::ValueId,
        e: ir::EnumTy,
    ) {
        let l = self.enum_layout(prog, e);
        let d = st.at(dest);
        let a = st.at(agg);
        match &l.repr {
            EnumRepr::Bare { tag } | EnumRepr::Tagged { tag, .. } => self.load_w(d, a, tag.size()),
            // Only `Option` has the niche: a null pointer is `.None`.
            EnumRepr::Niche { null_at, .. } => {
                self.emit(
                    "niche_tag",
                    &[
                        Lit::D.of(d as u64),
                        Lit::A.of((a + null_at.bytes()) as u64),
                        Lit::N.of(VariantId::NONE.index() as u64),
                        Lit::P.of(VariantId::SOME.index() as u64),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            EnumRepr::PointerNiche {
                empty_variant,
                box_variant,
                ..
            } => {
                self.emit(
                    "niche_tag",
                    &[
                        Lit::D.of(d as u64),
                        Lit::A.of(a as u64),
                        Lit::N.of(empty_variant.index() as u64),
                        Lit::P.of(box_variant.index() as u64),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
        }
    }

    /// `Inst::IncRef` and `Inst::DecRef`: the saturating increment
    /// and its decrement, over **every** counted block the value owns.
    ///
    /// A missing release is a leak, and a leak that compiles is a wrong program
    /// that passes its tests: `cli/tests/native/runtime.rs` holds the toolchain
    /// to "every allocation is freed at exit".
    fn rc(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        value: ir::ValueId,
        op: Op,
    ) {
        // A scalar has no counts.
        let agg = match code.ty_of(value) {
            ir::Type::Agg(agg) => agg,
            _ => return,
        };
        let id = agg.id();
        // Borrowed, not cloned: a `Ty` is a tree and this is asked once per
        // reference operation in the program, which is the most common
        // instruction `middle::rc` emits.
        let ty = &prog.type_info(id).ty;
        let at = st.at(value);
        // A heavy walk goes through the type's glue, so that a function
        // holding `n` reference operations on an enum of `n` counted variants
        // is not `n²` tests.
        if self.rc_weight(ty) > RC_OUT_OF_LINE {
            self.walk_out_of_line(st, *ty, at, op);
        } else {
            self.walk_rc(st, ty, at, op, 0);
        }
    }

    /// `op` over a value's counted blocks through its type's glue,
    /// `fn(*mut u8)`, handed the value's address.
    fn walk_out_of_line(&mut self, st: &mut Fn2, ty: Ty, at: u32, op: Op) {
        let sym = self.helper(Helper::Walk { ty, op });
        let addr = st.scratch + (super::rtcall::RAW_WORD + 3) * 8;
        self.emit(
            "lea",
            &[
                Lit::D.of(u64::from(addr)),
                Lit::A.of(u64::from(at)),
                Jump::Cont.to(V::Fall),
            ],
        );
        self.c_call_sym(sym, st, &[Src::Word(addr)]);
    }

    /// `op` over one value's counted blocks, at frame offset `at`
    /// (`backend/counts.rs`).
    ///
    /// [`Op::Copy`] replaces each block with `buri_rt_copy_block`'s answer and
    /// stores it back where the pointer was. Nothing in a copy increments a
    /// count: *a copy is not a share*.
    ///
    /// `depth` is how far into the walk this is, and never passes
    /// [`RC_DEPTH`]: a recursive type reaches itself through a **box**, which is
    /// a leaf here, and a deep non-recursive one goes out of line into its own
    /// glue.
    pub(crate) fn walk_rc(&mut self, st: &mut Fn2, ty: &Ty, at: u32, op: Op, depth: u32) {
        let sites = self.rc_sites(ty);
        for site in sites.iter() {
            match site {
                Site::Block { offset, glue } => {
                    self.block_op(st, at + offset.bytes(), None, glue, op)
                }
                Site::Field(f) => self.walk_field(st, f, at, op, depth),
                // One arm per variant that owns something, dispatched on the
                // tag the same way a `match` is.
                //
                // The tag is read in place by the fused `tagbr` test a `match`
                // uses, where its width has one: loading it into a scratch slot
                // and comparing that was a load, a store and a reload per arm,
                // and an enum's walk runs on every retain and release of it.
                Site::Tagged { tag, arms } => {
                    let done = st.label();
                    let known = self.lib.known;
                    let fused = match tag.size() {
                        1 => Some(known.tag_eq8),
                        4 => Some(known.tag_eq32),
                        8 => Some(known.tag_eq),
                        _ => None,
                    };
                    for (i, arm) in arms.iter().enumerate() {
                        let next = st.label();
                        if let Some(base) = fused {
                            let key = self.arm_key(base, Jump::T);
                            self.emit(
                                key,
                                &[
                                    Lit::A.of(u64::from(at)),
                                    Lit::N.of(u64::from(arm.variant)),
                                    Jump::T.to(V::Fall),
                                    Jump::F.to(V::Blk(next)),
                                ],
                            );
                        } else {
                            let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
                            self.load_w(scr, at, tag.size());
                            let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::T);
                            self.emit(
                                key,
                                &[
                                    Lit::A.of(u64::from(scr)),
                                    Word::K.lit(u64::from(arm.variant)),
                                    Jump::T.to(V::Fall),
                                    Jump::F.to(V::Blk(next)),
                                ],
                            );
                        }
                        for f in arm.fields.iter() {
                            self.walk_field(st, f, at, op, depth);
                        }
                        // The last arm's `next` is `done`, so it falls there.
                        if i + 1 < arms.len() {
                            self.emit("jump", &[Jump::T.to(V::Blk(done))]);
                        }
                        let here = self.label_here();
                        st.place(next, here);
                    }
                    let here = self.label_here();
                    st.place(done, here);
                }
                // A niche `Option<T>`: `.None` is written by storing null at
                // `null_at` and nothing else (`Lower::store_disc`,
                // `rtcall::store_option_tag`), so the rest of the payload is
                // whatever the frame last held and the walk is behind the test.
                Site::Guarded { null_at, ty } => {
                    let skip = st.label();
                    let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::F);
                    self.emit(
                        key,
                        &[
                            Lit::A.of(u64::from(at + null_at.bytes())),
                            Word::K.lit(0),
                            Jump::T.to(V::Blk(skip)),
                            Jump::F.to(V::Fall),
                        ],
                    );
                    self.walk_rc(st, ty, at, op, depth + 1);
                    let here = self.label_here();
                    st.place(skip, here);
                }
            }
        }
    }

    /// One field with counts in it, inside a value at `at`.
    ///
    /// A **boxed** field is the block's pointer, so it is one operation and no
    /// descent: whatever is inside is the block's own glue's business.
    ///
    /// A compound field deep in the walk goes through its own glue rather than
    /// inline, at **every** level. A type graph is a DAG whose nodes are
    /// revisited along every path, so an inline walk of a record of records
    /// expands once per path rather than once per type
    /// (`conformance/lib/semantics/test/generics.buri`). Going through here, an
    /// emitted body holds at most [`RC_INLINE`] levels plus one call per deeper
    /// field. A `Str`, a `[T]` and a closure never go out of line: the call
    /// would cost more than the instruction it replaced.
    pub(crate) fn walk_field(&mut self, st: &mut Fn2, f: &Field, at: u32, op: Op, depth: u32) {
        let at = at + f.offset.bytes();
        if f.boxed {
            let glue = (op != Op::Retain && self.rc_counted(&f.ty))
                .then(|| self.helper(Helper::Walk { ty: f.ty, op }));
            return self.count_block(st, at, None, op, glue);
        }
        if self.field_out_of_line(&f.ty, depth) {
            return self.walk_out_of_line(st, f.ty, at, op);
        }
        self.walk_rc(st, &f.ty, at, op, depth + 1)
    }

    /// Whether [`Jit::walk_rc`]'s retain of a `ty`, `depth` levels into the
    /// walk, reaches a field that goes through its type's glue, which is a
    /// call. A retain of a block is the `incref` stencil, which calls nothing.
    pub(crate) fn retain_calls(&mut self, ty: &Ty, depth: u32) -> bool {
        let sites = self.rc_sites(ty);
        sites.iter().any(|site| match site {
            Site::Block { .. } => false,
            Site::Field(f) => self.retain_field_calls(f, depth),
            Site::Tagged { arms, .. } => arms
                .iter()
                .any(|arm| arm.fields.iter().any(|f| self.retain_field_calls(f, depth))),
            Site::Guarded { ty, .. } => self.retain_calls(ty, depth + 1),
        })
    }

    /// [`Jit::retain_calls`] for one field, as [`Jit::walk_field`] retains it.
    fn retain_field_calls(&mut self, f: &Field, depth: u32) -> bool {
        !f.boxed && (self.field_out_of_line(&f.ty, depth) || self.retain_calls(&f.ty, depth + 1))
    }

    /// Whether an unboxed field of `ty`, `depth` levels into a walk, goes
    /// through its type's glue rather than inline ([`Jit::walk_field`]).
    pub(crate) fn field_out_of_line(&mut self, ty: &Ty, depth: u32) -> bool {
        let compound = matches!(
            self.layout_shared(ty).repr,
            Repr::Aggregate | Repr::Enum { .. }
        );
        // A light field stays inline however deep, until the walk nears
        // [`RC_DEPTH`]; the glue starts its own count from zero.
        let light = depth + 2 < RC_DEPTH && self.rc_weight(ty) <= RC_LIGHT;
        compound && depth >= RC_INLINE && !light
    }

    /// Fuses `[IncRef(f1), ..., IncRef(fm), DecRef(agg)]` when `agg` is a
    /// [`EnumRepr::PointerNiche`] value and `f1..fm` are every counted payload
    /// field unpacked from `agg`'s box variant.
    ///
    /// When `agg` is uniquely owned (`rc == 1`, unmarked), its children keep
    /// the counts the node already held and only the node's shell block is
    /// freed — zero child RC traffic and no drop-helper call. When `agg` is
    /// shared, the slow path retains each field and releases `agg` as usual.
    ///
    /// Returns the number of following non-skipped instructions consumed
    /// (`m`, covering the remaining `m - 1` `IncRef`s and the `DecRef`), or
    /// `0` when the sequence does not match.
    pub(super) fn try_pointer_niche_unpack(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        block: &ir::Block,
        start: usize,
        skip: &[bool],
    ) -> usize {
        // Zero-allocation scan: almost all `IncRef`s are not immediately
        // followed by a `DecRef` of a `PointerNiche` enum.
        let mut inc_count = 0usize;
        let mut iter = block.insts.iter().zip(skip.iter()).skip(start);
        let agg = loop {
            match iter.next() {
                Some((ir::Inst::IncRef { .. }, false)) => inc_count += 1,
                Some((ir::Inst::DecRef { value }, false)) => break *value,
                _ => return 0,
            }
        };
        let agg_ty = match code.ty_of(agg) {
            ir::Type::Agg(agg_ty) => agg_ty,
            _ => return 0,
        };
        let ty = prog.type_info(agg_ty.id()).ty;
        let Some((_, counted_fields)) = self.pointer_niche_counted(&ty) else {
            return 0;
        };
        if inc_count != counted_fields.len() {
            return 0;
        }
        let inc_insts = block
            .insts
            .get(start..start + inc_count)
            .unwrap_or_default();
        let is_inc = |v: ir::ValueId| {
            inc_insts
                .iter()
                .any(|inst| matches!(inst, ir::Inst::IncRef { value } if *value == v))
        };
        let mut matched: Vec<FieldId> = Vec::with_capacity(inc_count);
        for (_, blk) in code.iter() {
            for inst in &blk.insts {
                if let ir::Inst::GetPayload {
                    dest,
                    agg: src,
                    field,
                    ..
                } = *inst
                {
                    if src == agg && is_inc(dest) {
                        matched.push(field);
                    }
                }
            }
        }
        if !counted_fields.iter().all(|f| matched.contains(f)) {
            return 0;
        }
        #[cfg(debug_assertions)]
        self.allow_call();
        let ptr_slot = st.at(agg);
        let (shared, done) = (st.label(), st.label());
        let (key, mask) = self.count_key(UNIQUE, None);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(ptr_slot)),
                mask,
                Jump::T.to(V::Fall),
                Jump::F.to(V::Blk(shared)),
            ],
        );
        self.count_block(st, ptr_slot, None, Op::Release, None);
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(shared, here);
        for inst in inc_insts {
            self.inst(prog, code, st, inst);
        }
        self.rc(prog, code, st, agg, Op::Release);
        let here = self.label_here();
        st.place(done, here);
        inc_count
    }

    /// `op` on one nullable block pointer, with the glue its contents need. The
    /// pointer is at frame offset `at`, or with `field`, at that offset into
    /// the block whose address is at frame offset `at`.
    pub(crate) fn block_op(
        &mut self,
        st: &mut Fn2,
        at: u32,
        field: Option<u32>,
        glue: &Glue,
        op: Op,
    ) {
        let glue = match glue {
            // A `Str` is `{ base, ptr, len }` and `ptr` points *into* `base`,
            // so a copy rebases as well as replaces (`buri_rt_copy_str`).
            Glue::Str if op == Op::Copy => {
                self.c_call(runtime::COPY_STR, st, &[Src::Addr(at)], &[], 0, "v");
                return;
            }
            Glue::Str => None,
            // A closure's environment carries its own release in its first
            // word and its copy in its second (`glue.rs`), because `Ty::Fn`
            // does not record what was captured.
            Glue::Env => (op != Op::Retain).then(|| self.helper(Helper::Env { op })),
            Glue::Elems(elem) => (op != Op::Retain && self.rc_counted(elem))
                .then(|| self.helper(Helper::Elems { ty: *elem, op })),
            Glue::PointerNiche(ty) => (op != Op::Retain
                && !self.rc_pointer_niche_fields(ty).is_empty())
            .then(|| self.helper(Helper::PointerNiche { ty: *ty, op })),
        };
        self.count_block(st, at, field, op, glue)
    }

    /// `op` on the block whose pointer is at frame offset `at`, or with
    /// `field`, at that offset into the block whose address is there.
    ///
    /// `glue` releases or copies the block's *contents*, and is `None` for a
    /// block of bytes — a `Str`'s allocation, a `[Int]`. A retain never needs
    /// one. A null pointer copies to a null pointer, so a niche and a static
    /// `Str`'s absent base need no test.
    fn count_block(
        &mut self,
        st: &mut Fn2,
        at: u32,
        field: Option<u32>,
        op: Op,
        glue: Option<Sym>,
    ) {
        let keys = match (op, &glue) {
            (Op::Retain, _) => return self.count_stencil(INCREF, Jump::Cont, at, field, None),
            (Op::Release, Some(_)) => DROP,
            (Op::Release, None) => FREE,
            (Op::Copy, _) => {
                let g = glue.map_or(Src::Imm(0), Src::Sym);
                return self.c_call(runtime::COPY_BLOCK, st, &[Src::Word(at), g], &[], at, "i");
            }
        };
        self.count_stencil(keys, Jump::Cont0, at, field, glue)
    }

    /// A retain of the block whose pointer is at frame offset `at`.
    pub(crate) fn incref(&mut self, at: u32) {
        self.count_stencil(INCREF, Jump::Cont, at, None, None)
    }

    /// A count stencil of `keys`, with `glue` for a dying block's contents.
    ///
    /// A program that can fan out ([`Jit::shares`]) takes the `/shared` key,
    /// which ORs `buri_rt_shared_mask` into the bit its fork tests, so a block
    /// allocated before the first fan-out is counted atomically after it
    /// (buri-lang/buri#243). With `field`, it takes the key's `/at` twin. A
    /// stencil without one of the holes bound here never reads its binding.
    fn count_stencil(
        &mut self,
        keys: [&'static str; 4],
        cont: Jump,
        at: u32,
        field: Option<u32>,
        glue: Option<Sym>,
    ) {
        let (key, mask) = self.count_key(keys, field);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(at)),
                Lit::N.of(u64::from(field.unwrap_or(0))),
                glue.map_or(Word::M.lit(0), |g| Word::M.sym(g)),
                mask,
                cont.to(V::Fall),
            ],
        );
    }

    /// The key of `keys` a count of a block takes, `/at` with `field`, and
    /// the binding of its `R` hole.
    fn count_key(&self, keys: [&'static str; 4], field: Option<u32>) -> (&'static str, Bind) {
        let mask = if self.shares {
            Word::R.ext(runtime::SHARED_MASK)
        } else {
            Word::R.lit(0)
        };
        let [plain, shared, plain_at, shared_at] = keys;
        let key = match (self.shares, field.is_some()) {
            (false, false) => plain,
            (true, false) => shared,
            (false, true) => plain_at,
            (true, true) => shared_at,
        };
        (key, mask)
    }

    /// A comparison of two `Str`s, through one helper. The six orderings are
    /// one three-way compare and a test of its answer, so the helper takes the
    /// operator rather than there being six of them.
    fn str_binary(
        &mut self,
        st: &mut Fn2,
        dest: ir::ValueId,
        op: BinOp,
        lhs: ir::ValueId,
        rhs: ir::ValueId,
    ) {
        let d = st.at(dest);
        let (a, b) = (st.at(lhs), st.at(rhs));
        let raw = st.scratch + super::rtcall::RAW_WORD * 8;
        // `Equal` answers the equality directly; every ordering is a test of
        // `compare`'s three-way answer, whose variants are `Less`, `Equal`,
        // `Greater` in that order (`core/order`).
        let (equal, want): (bool, &[u64]) = match op {
            BinOp::Eq | BinOp::Ne => (true, &[]),
            BinOp::Lt => (false, &[LESS]),
            BinOp::Le => (false, &[LESS, EQUAL]),
            BinOp::Gt => (false, &[GREATER]),
            BinOp::Ge => (false, &[GREATER, EQUAL]),
            other => crate::diagnostics::ice(&format!("stencil: Binary {other:?} at Str")),
        };
        self.str_order(equal, a, b, raw);
        self.order_test(st, raw, d, op, want);
    }

    // -- arithmetic --------------------------------------------------------

    fn binary(
        &mut self,
        st: &mut Fn2,
        dest: ir::ValueId,
        op: BinOp,
        prim: Prim,
        lhs: ir::ValueId,
        rhs: ir::ValueId,
    ) {
        // `Str` has no arithmetic and no `bin/*` stencil: a comparison of two
        // is a length-and-bytes question, which the `streq` and `strcmp`
        // stencils answer.
        let Some(scalar) = prim.scalar() else {
            return self.str_binary(st, dest, op, lhs, rhs);
        };
        let op = match op {
            BinOp::DivUnchecked => BinOp::Div,
            BinOp::RemUnchecked => BinOp::Rem,
            other => other,
        };
        let (tag, _, _) = prim_tag(scalar);
        let name = op.name();
        let d = st.at(dest);
        let a = st.at(lhs);
        let b = st.at(rhs);
        // The paper's stencil configuration: which of constant, register and
        // stack each operand and the result is.
        let la = st.loc(lhs);
        // A `Const` every use of which is an immediate lives at `Loc::Imm`.
        let lb = st.loc(rhs);
        let ld = st.home(dest);
        // A word the block's closing test compares with constants is written
        // to `r2` as well as its slot, so the first test reads `r2` rather
        // than loading the slot it was just stored to (`Fn2::r2_for`).
        let to_r2 = st.r2_for == Some(dest);
        let ld = if to_r2 { Loc::Reg(Reg::R2) } else { ld };
        if !self.binary_pow2(st, op, scalar, (la, ld), (a, d), rhs) {
            let key = key![
                "bin/",
                name,
                "/",
                tag,
                "/",
                la.tag(),
                lb.tag(),
                "/",
                ld.tag()
            ];
            // `sources.rs` generates every operation at every type and location
            // the IR can ask for, so the key is always in the library.
            // At most one operand is an immediate (`Jit::constants`), and only a
            // `k - x` has it on the left.
            let k = constant(st, if la == Loc::Imm { lhs } else { rhs });
            self.emit(
                &key,
                &[
                    Lit::A.of(a as u64),
                    Lit::B.of(b as u64),
                    Lit::D.of(d as u64),
                    Word::K.lit(k),
                    Jump::Cont.to(V::Fall),
                    // A 128-bit divide is a *call* — the runtime owns it
                    // (`sources.rs::wide`) — so its stencil has the
                    // zero-register prototype and names its continuation
                    // `JIT_CONT0`. Binding both costs nothing: `emit` looks a
                    // hole up by name and a stencil that has neither ignores
                    // the other.
                    Jump::Cont0.to(V::Fall),
                ],
            );
        }
        if to_r2 {
            self.emit(
                &key!["stw/r", Reg::R2],
                &[Lit::D.of(d as u64), Jump::Cont.to(V::Fall)],
            );
            st.carry = Some(Carry {
                key: Carry::key(d, false),
                at: self.region.code_addr(),
            });
        }
    }

    /// Strength-reduces integer `Div`/`Rem` by a positive power-of-two constant
    /// `rhs` (`bin/shr` / `bin/and` for unsigned; `sdiv2` / `srem2` / `sdivp2`
    /// / `sremp2` for signed), preserving divide-by-zero and
    /// truncation-toward-zero semantics.
    fn binary_pow2(
        &mut self,
        st: &Fn2,
        op: BinOp,
        scalar: Scalar,
        (la, ld): (Loc, Loc),
        (a, d): (u32, u32),
        rhs: ir::ValueId,
    ) -> bool {
        if !matches!(op, BinOp::Div | BinOp::Rem) {
            return false;
        }
        let (tag, bits, signed) = prim_tag(scalar);
        if scalar.is_float() || bits > 64 {
            return false;
        }
        let Some(k) = (*st.constants.get(rhs)).filter(|k| k.is_power_of_two()) else {
            return false;
        };
        let shift = k.trailing_zeros();
        if !signed {
            let (op_name, arg_k) = if op == BinOp::Div {
                ("shr", u64::from(shift))
            } else {
                ("and", k - 1)
            };
            let key = key!["bin/", op_name, "/", tag, "/", la.tag(), "i/", ld.tag()];
            self.emit(
                &key,
                &[
                    Lit::A.of(u64::from(a)),
                    Lit::D.of(u64::from(d)),
                    Word::K.lit(arg_k),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return true;
        }
        if k < 2 || shift >= bits - 1 {
            return false;
        }
        if k == 2 {
            let stem = if op == BinOp::Div { "sdiv2" } else { "srem2" };
            let key = key![stem, "/", tag, "/", la.tag(), "/", ld.tag()];
            self.emit(
                &key,
                &[
                    Lit::A.of(u64::from(a)),
                    Lit::D.of(u64::from(d)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return true;
        }
        let stem = if op == BinOp::Div { "sdivp2" } else { "sremp2" };
        let key = key![stem, "/", tag, "/", la.tag(), "/", ld.tag()];
        self.emit(
            &key,
            &[
                Lit::A.of(u64::from(a)),
                Lit::D.of(u64::from(d)),
                Lit::N.of(u64::from(64 - shift)),
                Lit::P.of(u64::from(shift)),
                Jump::Cont.to(V::Fall),
            ],
        );
        true
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one instruction's operands, as `Lower::binary` above"
    )]
    fn unary(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        op: UnOp,
        prim: Scalar,
        arg: ir::ValueId,
    ) {
        let d = st.at(dest);
        let a = st.at(arg);
        // A `Bool`'s frame word is already the whole zero-extended integer, so
        // the conversion is the copy. `Jit::regalloc` leaves both in the frame.
        if op == UnOp::FromBool {
            return self.mv(d, a, 8);
        }
        if op == UnOp::Not {
            // The operand and the result may be in CPS registers, exactly as
            // for any other unary operation. Spelling this `f/f` was a real
            // miscompile: the stencil wrote the frame while the consumer read
            // the register.
            let key = key!["un/lnot/b/", st.loc(arg).tag(), "/", st.home(dest).tag()];
            return self.emit(
                &key,
                &[
                    Lit::A.of(a as u64),
                    Lit::D.of(d as u64),
                    Jump::Cont.to(V::Fall),
                ],
            );
        }
        let (tag, _, _) = prim_tag(prim);
        let name = if op == UnOp::Neg { "neg" } else { "bnot" };
        let key = key![
            "un/",
            name,
            "/",
            tag,
            "/",
            st.loc(arg).tag(),
            "/",
            st.home(dest).tag()
        ];
        self.emit(
            &key,
            &[
                Lit::A.of(a as u64),
                Lit::D.of(d as u64),
                Jump::Cont.to(V::Fall),
            ],
        );
        let _ = (prog, code);
    }

    // -- calls -------------------------------------------------------------

    fn call(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        func: FuncIdx,
        args: &[ir::ValueId],
    ) {
        if let ir::Body::Runtime(r) = &prog.funcs.get(func).body {
            // The archive boundary, **emitted here rather than called**, which
            // is every backend's first act at a `Body::Runtime` call.
            //
            // Called, `a.get(i)` costs two frames: the caller copies the `[T]`
            // and the index into the callee's parameter slots and branches; the
            // generated `core/list$get` body then copies the same words again
            // into its C argument area and branches into `libburi_rt.a`. The
            // second copy is the whole of the difference — the marshalling the
            // generated body does is exactly the marshalling the caller could
            // have done, from the operands it already has in its own frame.
            // Measured on a matrix multiply whose inner loop is two `list.get`
            // per element, that was ~40 instructions against the incumbent's
            // ten, thirty-two million times.
            //
            // Sound because the *shape* of a marshalled call is a function of
            // the key and of the operand and result IR types alone, and those
            // are the same at the two sites: the `Body::Runtime` function's
            // signature **is** the caller's argument and destination types.
            // `rt_call` is the one implementation of `cli/runtime/lib.rs` §2's
            // rule, and `runtime_body` hands it the same list from the callee's
            // parameter offsets — so the two sites marshal alike.
            //
            // A key with no row in `runtime.rs`'s table is `str.length`,
            // `number.<T>.<op>` and the rest, whose bodies `runtime_body`
            // generates from the signature; those are called, but for the
            // short ones below.
            if let route::Body::Row(entry) = *self.routes.bodies.get(r.key) {
                let list: Vec<(u32, ir::Type)> =
                    args.iter().map(|a| (st.at(*a), code.ty_of(*a))).collect();
                let dest = (st.at(dest), code.ty_of(dest));
                self.rt_call(prog, st, (entry, r.answer), dest, &list, Vec::new());
                return;
            }
            // `str.length`, emitted here for the same reason: the `strlen`
            // stencil reads the count straight out of the caller's `Str` where
            // the ASCII flag is set, which is most text, and calls the runtime
            // only where it is not. The call it replaces copied the `Str` into
            // a frame whose body then called the runtime every time.
            if let (route::Body::StrLength, [s]) = (*self.routes.bodies.get(r.key), args) {
                let s = st.at(*s);
                return self.emit(
                    "strlen",
                    &[
                        Lit::A.of(u64::from(s + STR_LEN)),
                        Lit::B.of(u64::from(s + STR_PTR)),
                        Lit::D.of(u64::from(st.at(dest))),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            // The bodies that are a stencil or two, emitted here for the same
            // reason: the call around them was most of their cost.
            let body = *self.routes.bodies.get(r.key);
            if self.open_body(prog, code, st, dest, (body, r.answer), args) {
                return;
            }
            // `compare` at a number, a `Bool` or a `Char`, emitted here for the
            // same reason: the body is one stencil, and the call around it
            // was three times its length. The operands and the tag go where
            // the generated body would have read and written them, from the
            // caller's own slots — `compare_prim` and `prim_trait_at` read
            // both operands before they store the tag.
            let tag = match code.ty_of(dest) {
                ir::Type::Agg(id) => self.tag_width(prog, id.id()),
                _ => None,
            };
            if let (Some(w), [a, b]) = (tag, args) {
                let (a, b, d) = (st.at(*a), st.at(*b), st.at(dest));
                match *self.routes.bodies.get(r.key) {
                    route::Body::Number(num, route::Number::Compare) => {
                        return self.compare_prim(st, num.scalar(), a, b, d, w);
                    }
                    route::Body::PrimTrait(prim, route::PrimOp::Compare) => {
                        return self.prim_trait_at(
                            st,
                            prim,
                            route::PrimOp::Compare,
                            d,
                            a,
                            b,
                            Some(w),
                        );
                    }
                    _ => {}
                }
            }
        }
        let base = st.callee_base(dest);
        self.sunk_args(prog, code, st, args);
        let callee = self.frame_sig_of(func);
        for (a, off) in args.iter().zip(&callee.params) {
            // A zero-sized argument — a lifted lambda's empty environment —
            // has no bytes for the callee to read.
            if self.width_of(prog, code.ty_of(*a)) == 0 {
                continue;
            }
            let n = self.slot_bytes_of(prog, code.ty_of(*a));
            self.mv_at(CopySite::Arguments, base + *off, st.at(*a), n);
        }
        self.emit(
            if st.lr { "call/bare" } else { "call" },
            &[
                Lit::N.of(base as u64),
                Lit::P.of(base as u64),
                Jump::Callee.to(V::Fn(func)),
                Jump::Cont0.to(V::Fall),
            ],
        );
        let n = self.slot_bytes_of(prog, code.ty_of(dest));
        self.mv_at(CopySite::Results, st.at(dest), base + RET, n);
    }

    /// A trivial `Body::Runtime` body at its call site, reading the caller's
    /// own slots. Answers whether it was emitted; where it was not, the call
    /// stands.
    ///
    /// A body reads its parameters from slots nothing else writes, and a
    /// caller's destination can share a slot with one of its operands, the
    /// loop variable that `i = i.wrappingAdd(1)` hands back. So an operation
    /// that writes its answer before it has read every operand is emitted here
    /// only where the destination overlaps none of them; the ones that read
    /// first are emitted either way.
    fn open_body(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        (body, answer): (route::Body<'_>, ir::Answer),
        args: &[ir::ValueId],
    ) -> bool {
        let d = st.at(dest);
        let at = |i: usize| args.get(i).map_or(0, |v| st.at(*v));
        match body {
            route::Body::ListLength => self.mv(d, at(0) + 8, 8),
            route::Body::ListEmpty => {
                self.imm_to(d, 0);
                self.imm_to(d + 8, 0);
            }
            route::Body::Alloc => self.imm_to(d, 0),
            route::Body::Allocate => self.mv(d, at(1), 8),
            route::Body::MathUnary(op) => {
                let la = args.first().map_or(Loc::Frame, |v| st.loc(*v)).tag();
                let ld = st.home(dest).tag();
                let key = key![op.stem(), "/f64/", la, "/", ld];
                self.emit(
                    &key,
                    &[
                        Lit::A.of(u64::from(at(0))),
                        Lit::D.of(u64::from(d)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            // `"text".concat(ctx, s)`: the `strcat` stencil, which needs to
            // know the left side is a literal, and only the caller knows.
            route::Body::Concat(room) if str_literal(code, st, args.first()) => {
                let strs = Self::concat_strs(args.len(), room).map(at);
                let rest = Self::concat_rest(args, room);
                self.str_concat(st, strs, d, true, rest);
            }
            // `core/bits`: each stencil reads its operands before it writes
            // the answer, so the answer may share a slot with either.
            route::Body::Bits {
                stem,
                width,
                counted,
            } => {
                // A literal count, or else a literal left operand of a left
                // shift, is the stencil's immediate (`Jit::call_immediate`).
                // A count is, too, where it also has a slot for another use:
                // `Jit::calls_out` counted on it.
                let imm = |a: &&ir::ValueId| st.loc(**a) == Loc::Imm;
                let n = args
                    .get(1)
                    .and_then(|a| *st.constants.get(*a))
                    .filter(|k| self.bits_count_key(stem, width, Some(*k)).is_some());
                let lit = args.first().filter(imm).map(|a| constant(st, *a));
                let below = match n {
                    Some(_) => None,
                    None => args.get(1).and_then(|v| self.bound_of(prog, code, st, *v)),
                };
                self.bits_at(st, stem, width, counted, d, (at(0), lit), (at(1), below, n));
            }
            route::Body::Number(num, op) => {
                let reads_first = match (op, answer) {
                    (route::Number::Convert(_), ir::Answer::InlineRes(_)) => false,
                    (
                        route::Number::Bin(_)
                        | route::Number::Negate
                        | route::Number::Wrapping(_)
                        | route::Number::Bound(_)
                        | route::Number::Convert(_),
                        _,
                    ) => true,
                    (
                        route::Number::Checked(_)
                        | route::Number::Saturating(..)
                        | route::Number::AbsSignum(_),
                        _,
                    ) => false,
                    (route::Number::Show | route::Number::Hash | route::Number::Compare, _) => {
                        return false;
                    }
                };
                let dn = self.slot_bytes_of(prog, code.ty_of(dest));
                let mut apart = true;
                for a in args {
                    let (o, n) = (st.at(*a), self.slot_bytes_of(prog, code.ty_of(*a)));
                    apart &= o + n <= d || d + dn <= o;
                }
                if !reads_first && !apart {
                    return false;
                }
                // A constant right operand of `wrapping<Op>` is the stencil's
                // immediate, as it is for the operator (`Jit::constants`).
                if let (route::Number::Wrapping(name), [_, b]) = (op, args) {
                    if st.loc(*b) == Loc::Imm {
                        let (tag, _, _) = prim_tag(num.scalar());
                        self.emit(
                            &key!["bin/", name, "/", tag, "/fi/f"],
                            &[
                                Lit::A.of(u64::from(at(0))),
                                Lit::D.of(u64::from(d)),
                                Word::K.lit(constant(st, *b)),
                                Jump::Cont.to(V::Fall),
                            ],
                        );
                        return true;
                    }
                }
                self.number_at(prog, st, num.scalar(), (op, answer), (at(0), at(1)), d);
            }
            _ => return false,
        }
        true
    }

    /// The constant arguments pinned in the callee's frame ([`Fn2::sunk`]),
    /// written just before the call.
    fn sunk_args(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        args: &[ir::ValueId],
    ) {
        for a in args {
            let block = &code.get(st.cur).insts;
            if let Some(c) = st.sunk.get(*a).and_then(|k| block.get(k as usize)) {
                self.inst(prog, code, st, c);
            }
        }
    }

    fn call_indirect(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        callee: ir::ValueId,
        args: &[ir::ValueId],
    ) {
        // The environment is prepended to the argument list as a pointer, so
        // the callee's frame is laid out for `[Ptr] ++ args`.
        let base = st.callee_base(dest);
        let ret_n = self.slot_bytes_of(prog, code.ty_of(dest));
        let mut at = RET + ret_n;
        let env_at = at;
        at += 8;
        let mut params = Vec::new();
        for a in args {
            params.push(at);
            at += self.slot_bytes_of(prog, code.ty_of(*a));
        }
        self.sunk_args(prog, code, st, args);
        let c = st.at(callee);
        self.mv_at(CopySite::Arguments, base + env_at, c + 8, 8);
        // `params` was pushed one entry per argument just above, so zipping it
        // back is the same pairing an index would give.
        for (a, off) in args.iter().zip(&params) {
            let n = self.slot_bytes_of(prog, code.ty_of(*a));
            self.mv_at(CopySite::Arguments, base + *off, st.at(*a), n);
        }
        self.emit(
            if st.lr { "calli/bare" } else { "calli" },
            &[
                Lit::A.of(c as u64),
                Lit::N.of(base as u64),
                Lit::P.of(base as u64),
                Jump::Cont0.to(V::Fall),
            ],
        );
        self.mv_at(CopySite::Results, st.at(dest), base + RET, ret_n);
    }

    /// One `Inst::CallIntrinsic`. `middle` emits one for the keys it writes
    /// itself — a template's `str.concat`, a derived leaf, the test runner's
    /// hooks and a failed assertion's shown report — and every other key reaches
    /// here as a call to its `Body::Runtime` function instead.
    fn intrinsic(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        dest: ir::ValueId,
        (route, answer): (route::Call, ir::Answer),
        args: &[ir::ValueId],
    ) {
        let scr = st.scratch;
        let d = st.at(dest);
        let arg = |st: &Fn2, i: usize| -> u32 { args.get(i).map(|v| st.at(*v)).unwrap_or(0) };
        match (route, answer) {
            // A failed assertion is an abort, and the kind is what makes it
            // attributable (`cli/runtime/testing.rs`). Both are the shape
            // `llvm/emit.rs` emits, symbol for symbol, because what `buri test`
            // parses out of the process's output is the runtime's writing and
            // not the backend's.
            //
            // `failExpected<T, R>(kind, got): R` answers the bottom type: the
            // call does not come back, and the destination the IR gives it is
            // unreachable.
            (route::Call::FailExpectedShown, _) => {
                let (kp, kl) = self.str_arg(arg(st, 0), scr);
                let (vp, vl) = self.str_arg(arg(st, 1), scr + 8);
                self.c_call(
                    runtime::TEST_FAIL_EXPECTED,
                    st,
                    &[kp, kl, vp, vl],
                    &[],
                    0,
                    "v",
                );
            }
            (route::Call::ReportShown, _) => {
                let (kp, kl) = self.str_arg(arg(st, 0), scr);
                let (ap, al) = self.str_arg(arg(st, 1), scr + 8);
                let (ep, el) = self.str_arg(arg(st, 2), scr + 16);
                self.c_call(
                    runtime::TEST_FAIL_COMPARED,
                    st,
                    &[kp, kl, ap, al, ep, el],
                    &[],
                    0,
                    "v",
                );
            }
            // `str.concat` is a runtime call with no table row, so its
            // arguments are narrowed here rather than flattened: the two
            // `Str`s and nothing else (`rtcall.rs`'s `str_concat`).
            (route::Call::Concat(room), _) => {
                let strs = Self::concat_strs(args.len(), room).map(|i| arg(st, i));
                let literal = str_literal(code, st, args.first());
                let rest = Self::concat_rest(args, room);
                self.str_concat(st, strs, d, literal, rest);
            }
            // `middle::derives` names each leaf by its primitive's type.
            (route::Call::Derive(Leaf::Hash, prim), _) => {
                self.hash_prim(st, prim, arg(st, 0), arg(st, 1), d);
            }
            (route::Call::Derive(Leaf::Show, prim), _) => {
                self.show_prim(st, prim, arg(st, 0), d, true);
            }
            // `middle::lower` answers a key with no row with its destination's
            // enum, which for a `ToJson` leaf is `core/json`'s `Json`; there is
            // nothing to write into any other destination.
            (route::Call::Derive(Leaf::Json, prim), ir::Answer::Inline(Some(e))) => {
                let value = args.first().copied().unwrap_or(dest);
                self.json_prim(prog, code, st, (prim, e), value, dest)
            }
            (route::Call::Derive(Leaf::Json, _), _) => {}
            // `middle` writes every other key itself, and each has a row.
            (route::Call::Row(entry), _) => {
                let list: Vec<(u32, ir::Type)> =
                    args.iter().map(|a| (st.at(*a), code.ty_of(*a))).collect();
                self.rt_call(
                    prog,
                    st,
                    (entry, answer),
                    (d, code.ty_of(dest)),
                    &list,
                    Vec::new(),
                );
            }
        }
    }

    // -- terminators -------------------------------------------------------

    pub(crate) fn term(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        next: Option<ir::BlockId>,
        t: &Term,
        plan: &Plan,
    ) {
        match t {
            Term::Jump(x) => {
                let fall = Some(x.block) == next;
                if let Some(b) = plan.incbr {
                    let out = if Some(b.out) == next {
                        V::Fall
                    } else {
                        V::Blk(Label::of(b.out))
                    };
                    let key = self.arm_key(self.lib.known.inc_lt, Jump::F);
                    self.emit(
                        key,
                        &[
                            Lit::D.of(u64::from(st.at(b.into))),
                            Lit::A.of(u64::from(st.at(b.from))),
                            Lit::N.of(b.by),
                            Lit::B.of(u64::from(st.at(b.bound))),
                            Jump::T.to(V::Blk(Label::of(b.back))),
                            Jump::F.to(out),
                        ],
                    );
                    return;
                }
                if let Some(th) = plan.thread {
                    // The copies of each block on the way, then the
                    // `Const`s the first test's block defines, as running
                    // those blocks would have made them.
                    let first = code.get(th.first);
                    // The branch is the `Bool`'s one reader, and the jump
                    // goes past it, so nothing is copied into it.
                    let picked = th.pick.map(|(i, _)| {
                        let mut x = x.clone();
                        for (a, p) in x.args.iter_mut().zip(&first.params).skip(i).take(1) {
                            *a = *p;
                        }
                        x
                    });
                    self.edge(prog, code, st, picked.as_ref().unwrap_or(x));
                    let on = std::iter::successors(forward(code.get(x.block)), |e| {
                        forward(code.get(e.block))
                    });
                    for e in on.take(th.hops) {
                        self.edge(prog, code, st, e);
                    }
                    let defs: Vec<&Inst> = (code.get(th.first).insts.iter().take(th.prefix))
                        .filter(|i| i.results().iter().all(|d| !dropped(st, *d)))
                        .collect();
                    for inst in defs {
                        self.inst(prog, code, st, inst);
                    }
                    if let Some(x) = th.test {
                        let to = |b: ir::BlockId| {
                            if Some(b) == next {
                                V::Fall
                            } else {
                                V::Blk(Label::of(hop(st, b)))
                            }
                        };
                        let (tv, fv) = (to(th.to), to(x.else_));
                        let fall = if matches!(tv, V::Fall) {
                            Jump::T
                        } else {
                            Jump::F
                        };
                        let key = self.arm_key(x.at, fall);
                        self.emit(
                            key,
                            &[
                                Lit::A.of(st.at(x.lhs) as u64),
                                Lit::B.of(st.at(x.rhs) as u64),
                                Word::K.lit(constant(st, x.rhs)),
                                Jump::T.to(tv),
                                Jump::F.to(fv),
                            ],
                        );
                        return;
                    }
                    if let Some((_, arm)) = th.pick {
                        let arm = first.term.targets().nth(arm);
                        self.edge(prog, code, st, arm.or_ice("a picked arm is a branch's"));
                    }
                    let to = if Some(th.to) == next {
                        V::Fall
                    } else {
                        V::Blk(Label::of(th.to))
                    };
                    self.emit("jump", &[Jump::T.to(to)]);
                    return;
                }
                if !fall && self.jump_into_test(prog, code, st, x) {
                    return;
                }
                if self.jump_fused(prog, code, st, x, fall) {
                    return;
                }
                self.edge(prog, code, st, x);
                if fall {
                    self.emit("jump", &[Jump::T.to(V::Fall)]);
                } else {
                    self.emit("jump", &[Jump::T.to(V::Blk(Label::of(x.block)))]);
                }
            }
            Term::Branch { cond, then, else_ } => {
                // (g) Branch mechanics. Two instructions are on the table: the
                // arm that falls through should be the stencil's elidable one,
                // and the second arm's `jump` should fall through to the block
                // laid out next.
                //
                // One arm is always next. `middle::lower` gives every branch a
                // target only that branch enters, and the layout's depth-first
                // walk reaches it from the branch and places one of the two
                // targets right after it.
                if then.args.is_empty() && else_.args.is_empty() {
                    let ft = Some(then.block) == next;
                    let fe = Some(else_.block) == next;
                    let tv = if ft {
                        V::Fall
                    } else {
                        V::Blk(Label::of(hop(st, then.block)))
                    };
                    let fv = if fe {
                        V::Fall
                    } else {
                        V::Blk(Label::of(hop(st, else_.block)))
                    };
                    let fall = if ft { Jump::T } else { Jump::F };
                    let held = self.test(prog, st, *cond, plan, tv, fv, fall);
                    st.carry = held.map(|key| Carry {
                        key,
                        at: self.region.code_addr(),
                    });
                    return;
                }
                // With edge copies, one arm's copies fall through and the
                // other's sit behind a label; the label goes to the arm whose
                // own target is the next block, so that its jump goes too.
                let y_is_then = Some(then.block) == next;
                let (x, y) = if y_is_then {
                    (else_, then)
                } else {
                    (then, else_)
                };
                let lf = st.label();
                let (tv, fv) = if y_is_then {
                    (V::Blk(lf), V::Fall)
                } else {
                    (V::Fall, V::Blk(lf))
                };
                let fall = if y_is_then { Jump::F } else { Jump::T };
                let _ = self.test(prog, st, *cond, plan, tv, fv, fall);
                self.edge(prog, code, st, x);
                self.emit("jump", &[Jump::T.to(V::Blk(Label::of(x.block)))]);
                let here = self.label_here();
                st.place(lf, here);
                // `y` is the arm laid out next.
                self.edge(prog, code, st, y);
                self.emit("jump", &[Jump::T.to(V::Fall)]);
            }
            Term::Switch { on, cases, default } => {
                // What the comparison reads: the discriminant's frame slot, or
                // — when the level has the supernode — the enum's tag field
                // directly, so that `GetTag` never lands in a slot at all.
                // Where the comparison reads its discriminant, and whether the
                // fused `tagbr` stencil can read it in place. A niche-encoded
                // tag is a *test* rather than a field: the fused stencil reads
                // the pointer itself, and a case is null or not null.
                let mut src = st.at(*on);
                let mut fusedw: Option<usize> = None;
                let mut null_case: Option<u64> = None;
                let tagsw_info = plan.tagsw.map(|(agg, e)| self.tag_field(prog, st, agg, e));
                if self.try_switch_jump_table(st, *on, tagsw_info, cases, default.as_ref()) {
                    return;
                }
                if let Some((off, w, niche)) = tagsw_info {
                    let s0 = st.scratch + 24;
                    if niche {
                        fusedw = Some(self.lib.known.tag_eq);
                        null_case = Some(u64::from(w));
                        src = off;
                    } else {
                        match w {
                            1 => fusedw = Some(self.lib.known.tag_eq8),
                            4 => fusedw = Some(self.lib.known.tag_eq32),
                            8 => fusedw = Some(self.lib.known.tag_eq),
                            _ => {}
                        }
                        match fusedw {
                            Some(_) => src = off,
                            None => {
                                self.load_w(s0, off, w);
                                src = s0;
                            }
                        }
                    }
                }
                // (l) The total chain, ported from the removed backend's
                // `compare_chain`.
                // `middle::exhaustiveness` has proved the match total and this
                // IR hands every `Switch` over with `default: None`, so once
                // every other arm has been refused the tag *is* the last one:
                // its test, and the `unreachable` behind the chain, are both
                // dead. On the two-arm `Option` match that is 58% of the
                // corpus's switches this halves the dispatch.
                let total = default.is_none() && cases.len() > 1;
                let last = cases.len() - 1;
                // (m) A byte tag or a frame word is read once, into `r2`, and
                // every case after the first compares the register.
                let known = self.lib.known;
                let chain = match fusedw {
                    None => Some(false),
                    Some(f) => (f == known.tag_eq8).then_some(true),
                };
                for (ci, (k, tgt)) in cases.iter().enumerate() {
                    // The last case is laid out next: every case is a block
                    // only this switch enters, and the layout's depth-first
                    // walk visits them in order.
                    if total && ci == last {
                        self.edge(prog, code, st, tgt);
                        self.emit("jump", &[Jump::T.to(V::Fall)]);
                        return;
                    }
                    if let Some(byte) = chain {
                        let case = V::Blk(Label::of(hop(st, tgt.block)));
                        self.chain_test(st, src, byte, *k, case, V::Fall, Jump::F);
                        st.carry = Some(Carry {
                            key: Carry::key(src, byte),
                            at: self.region.code_addr(),
                        });
                        continue;
                    }
                    // (g) The next case's test falls through, so the test's
                    // `JIT_F` arm is the one that has to be the elidable one:
                    // a matched tag is one taken branch, and a refused one
                    // none.
                    // (2) The census says `tagbr + jump` is the commonest
                    // adjacent pair in the corpus after the constant
                    // stores: every `match` arm is a tag test followed by a
                    // jump to the arm's block. A case's edge carries no copies
                    // (`middle::lower` gives every case a block of its own with
                    // no parameters), so the test names the block itself.
                    let case = V::Blk(Label::of(tgt.block));
                    let (hit, miss, fall, n) = match null_case {
                        // A niche's case other than the null one is taken on
                        // a pointer that is not null: the same test against
                        // zero, with its arms the other way round.
                        Some(null) if null != *k => (V::Fall, case, Jump::T, 0),
                        Some(_) => (case, V::Fall, Jump::F, 0),
                        None => (case, V::Fall, Jump::F, *k),
                    };
                    // A tag that is not read in place is a frame word,
                    // which `chain` took above.
                    let key = self.arm_key(fusedw.unwrap_or(known.tag_eq), fall);
                    let binds = [
                        Lit::A.of(src as u64),
                        Jump::T.to(hit),
                        Jump::F.to(miss),
                        Lit::N.of(n),
                    ];
                    self.emit(key, &binds);
                }
                match default {
                    Some(tgt) => {
                        self.edge(prog, code, st, tgt);
                        self.emit("jump", &[Jump::T.to(V::Blk(Label::of(tgt.block)))]);
                    }
                    None => self.emit("unreachable", &[]),
                }
            }
            Term::Return(v) => {
                let n = self.slot_bytes_of(prog, code.ty_of(*v));
                self.mv_at(CopySite::Returns, RET, st.at(*v), n);
                self.emit(if st.lr { "ret/lr" } else { "ret" }, &[]);
            }
            Term::Unreachable => self.emit("unreachable", &[]),
        }
    }

    /// ARM64 dense `Switch` dispatch via an inline branch table: one indexed
    /// load/move into `x8`, optional lower-bound subtraction and unsigned range
    /// check to `default`, then `adr x9, .+12; add x9, x9, x8, lsl #2; br x9`
    /// into a contiguous table of `b <case>` entries. Emits all words in a
    /// single [`Jit::put_code`] call so branch islands never split the table.
    fn try_switch_jump_table(
        &mut self,
        st: &Fn2,
        on: ir::ValueId,
        tagsw: Option<(u32, u32, bool)>,
        cases: &[(u64, Target)],
        default: Option<&Target>,
    ) -> bool {
        if !self.target.is_arm64() || matches!(tagsw, Some((_, _, true))) {
            return false;
        }
        let Some((min_k, entries, def)) = switch_table_plan(cases, default) else {
            return false;
        };
        let load_word = match tagsw {
            Some((off, w, false)) => match arm64_switch_load(off, w) {
                Some(word) => word,
                None => return false,
            },
            _ => match st.read_reg(on) {
                Some(r) => 0xaa00_03e8 | (((r as u32) + 1) << 16),
                None => match arm64_switch_load(st.at(on), 8) {
                    Some(word) => word,
                    None => return false,
                },
            },
        };
        let span = entries.len() as u32;
        let mut words: Vec<u32> = Vec::with_capacity(8 + entries.len());
        words.push(load_word);
        if min_k > 0 {
            words.push(0xd100_0108 | ((min_k as u32) << 10));
        }
        let def_word = if def.is_some() {
            words.push(0xf100_011f | (((span - 1) & 0xfff) << 10));
            words.push(0x5400_0049);
            let idx = words.len();
            words.push(0x1400_0000);
            Some(idx)
        } else {
            None
        };
        words.push(0x1000_0069);
        words.push(0x8b08_0929);
        words.push(0xd61f_0120);
        let table_word = words.len();
        words.resize(table_word + entries.len(), 0x1400_0000);
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in &words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        let base = self.put_code(&bytes);
        if let (Some(idx), Some(fallback)) = (def_word, def) {
            self.push_block_fix(base + (idx as u64) * 4, Label::of(hop(st, fallback)));
        }
        for (i, entry) in entries.into_iter().enumerate() {
            self.push_block_fix(
                base + ((table_word + i) as u64) * 4,
                Label::of(hop(st, entry)),
            );
        }
        true
    }

    /// A branch on a condition: either the `br` stencil reading a materialised
    /// boolean, or — from [`Level::CmpBr`] — the comparison and the branch as
    /// one stencil, which is the paper's Figure 11b supernode.
    /// The stencil this terminator's test wants, by its index.
    fn cond_key(&self, st: &Fn2, cond: ir::ValueId, plan: &Plan) -> usize {
        if let Some((_, _, at)) = plan.cmpbr {
            return at;
        }
        self.lib.known.br(st.read_reg(cond))
    }

    /// The twin of a two-target stencil whose **last** branch is the arm named
    /// by `fall` — the only arm copy-and-patch can elide. See
    /// `extract::swap_arms` for why this is a choice the library has to offer
    /// rather than one the emitter can make by negating the test.
    ///
    /// Asked and answered by index into the library, which `emit` then
    /// copies without looking the name up again: this is asked once per
    /// conditional branch, and the twin is found by index rather than by
    /// building its name.
    pub(crate) fn arm_key(&self, at: usize, fall: Jump) -> KeyArg<'static> {
        if self.elidable_at(at) == Some(fall) {
            return KeyArg::At(at);
        }
        // The twin has the arms the other way round, so its last branch is
        // the other hole: the one this base does not end in.
        match self.lib.swap_twin(at) {
            Some((sw, _)) => KeyArg::At(sw),
            None => KeyArg::At(at),
        }
    }

    fn cond(&mut self, st: &Fn2, cond: ir::ValueId, plan: &Plan, tv: V, fv: V, fall: Jump) {
        let key = self.arm_key(self.cond_key(st, cond, plan), fall);
        if let Some((lhs, rhs, _)) = plan.cmpbr {
            let k = constant(st, rhs);
            self.emit(
                key,
                &[
                    Lit::A.of(st.at(lhs) as u64),
                    Lit::B.of(st.at(rhs) as u64),
                    Word::K.lit(k),
                    Jump::T.to(tv),
                    Jump::F.to(fv),
                ],
            );
            return;
        }
        self.emit(
            key,
            &[
                Lit::A.of(st.at(cond) as u64),
                Jump::T.to(tv),
                Jump::F.to(fv),
            ],
        );
    }

    /// A branch's test: [`Plan::tagbr`]'s where the plan has one, the tag
    /// read in place and compared with the variant the way a switch's case
    /// is, so the tag is never stored to a slot and read back; otherwise
    /// [`Jit::cond`]'s.
    ///
    /// Answers what the test left in `r2` for the block laid out next, if it
    /// was [`Jit::chain_test`]'s and that block is where it fails to, as a
    /// [`Carry::key`].
    #[allow(clippy::too_many_arguments, reason = "`cond`'s, and the program")]
    fn test(
        &mut self,
        prog: &ir::Program,
        st: &Fn2,
        cond: ir::ValueId,
        plan: &Plan,
        tv: V,
        fv: V,
        fall: Jump,
    ) -> Option<u64> {
        let Some((agg, e, variant, other)) = plan.tagbr else {
            if let (Some(ne), Some((lhs, rhs, _))) = (plan.eqk, plan.cmpbr) {
                let (t, f, fall) = if ne {
                    (fv, tv, other_arm(fall))
                } else {
                    (tv, fv, fall)
                };
                let slot = st.at(lhs);
                let miss_falls = matches!(f, V::Fall);
                self.chain_test(st, slot, false, constant(st, rhs), t, f, fall);
                return miss_falls.then_some(Carry::key(slot, false));
            }
            self.cond(st, cond, plan, tv, fv, fall);
            return None;
        };
        let (mut src, w, niche) = self.tag_field(prog, st, agg, e);
        let known = self.lib.known;
        // The stencil's `T` arm is taken where the field equals `n`. A
        // niche's field is the pointer, null on the variant `w` names.
        let (base, n, equal_is_variant) = if niche {
            (Some(known.tag_eq), 0, u64::from(w) == variant)
        } else {
            // A byte, which all but enums of over 256 variants have.
            let base = (w == 1).then_some(known.tag_eq8);
            // The variant as the tag's width holds it, whatever the
            // constant's own sign extension.
            let n = variant & (u64::MAX >> (64 - 8 * w.clamp(1, 8)));
            (base, n, true)
        };
        let (t, f, fall) = if equal_is_variant != other {
            (tv, fv, fall)
        } else {
            (fv, tv, other_arm(fall))
        };
        if base == Some(known.tag_eq8) {
            let miss_falls = matches!(f, V::Fall);
            self.chain_test(st, src, true, n, t, f, fall);
            return miss_falls.then_some(Carry::key(src, true));
        }
        let (key, k) = match base {
            Some(base) => (self.arm_key(base, fall), Lit::N.of(n)),
            // A wider tag, widened into a scratch word first.
            None => {
                let s0 = st.scratch + 24;
                self.load_w(s0, src, w);
                src = s0;
                (self.arm_key(known.eq_u64_fi, fall), Word::K.lit(n))
            }
        };
        let binds = [Jump::T.to(t), Jump::F.to(f), k, Lit::A.of(u64::from(src))];
        self.emit(key, &binds);
        None
    }

    /// (m) A test of a frame word, or of a byte tag, against `k`: of `r2`
    /// where [`Fn2::carry`] says the code so far left those bytes there,
    /// otherwise of the bytes themselves, read into `r2` for the next test.
    /// The `T` arm is taken where they are equal, and only the `F` arm keeps
    /// `r2`.
    #[allow(clippy::too_many_arguments, reason = "a test's operands and arms")]
    fn chain_test(&mut self, st: &Fn2, slot: u32, byte: bool, k: u64, t: V, f: V, fall: Jump) {
        let known = self.lib.known;
        let here = self.region.code_addr();
        let held = st
            .carry
            .is_some_and(|c| c.key == Carry::key(slot, byte) && c.at == here);
        let binds = [
            Word::K.lit(k),
            Jump::T.to(t),
            Jump::F.to(f),
            Lit::A.of(u64::from(slot)),
        ];
        let (base, binds) = match (held, byte) {
            (true, _) => (known.eq_r2, &binds[..3]),
            (false, true) => (known.ld_eq8, &binds[..]),
            (false, false) => (known.ld_eq, &binds[..]),
        };
        let key = self.arm_key(base, fall);
        self.emit(key, binds);
    }

    /// `(byte offset, width-or-null-variant, is a niche)` for an enum's
    /// discriminant. For a niche the second field is the *variant index* the
    /// null pointer stands for, because there is no tag field to read.
    fn tag_field(
        &mut self,
        prog: &ir::Program,
        st: &Fn2,
        agg: ir::ValueId,
        e: ir::EnumTy,
    ) -> (u32, u32, bool) {
        let base = st.at(agg);
        let l = self.enum_layout(prog, e);
        match &l.repr {
            EnumRepr::Bare { tag } | EnumRepr::Tagged { tag, .. } => (base, tag.size(), false),
            // Only `Option` has the niche: a null pointer is `.None`.
            EnumRepr::Niche { null_at, .. } => {
                (base + null_at.bytes(), VariantId::NONE.index() as u32, true)
            }
            EnumRepr::PointerNiche { empty_variant, .. } => {
                (base, empty_variant.index() as u32, true)
            }
        }
    }

    /// A jump to a block that is nothing but a fused compare-and-branch — a
    /// loop's header — takes that branch itself, so a back edge costs one
    /// conditional branch rather than a jump and then the test.
    ///
    /// Only where the edge copies nothing, which slot coalescing makes the
    /// common case for a loop's index, and where nothing the test reads lives
    /// in a register: the register half of an edge is [`Jit::edge`]'s, and a
    /// read here is from the jumping block's side of a promotion's region.
    fn jump_into_test(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        t: &Target,
    ) -> bool {
        let Some((header, cond, then, else_)) = copyless_test(code, st, t) else {
            return false;
        };
        let frame = |v: ir::ValueId| matches!(st.home(v), Loc::Frame);
        let plan = self.plan_block(prog, code, st, header);
        let Some((lhs, rhs, _)) = plan.cmpbr.filter(|_| plan.tagbr.is_none()) else {
            return false;
        };
        if !frame(lhs) || !frame(rhs) {
            return false;
        }
        // The loop's way back is the `else` arm (`lower/lists.rs`), so the
        // `then` arm is the one left for the trailing jump.
        self.cond(
            st,
            cond,
            &plan,
            V::Blk(Label::of(then.block)),
            V::Blk(Label::of(else_.block)),
            Jump::T,
        );
        true
    }

    /// The records of constant fields edge `t` passes that were held back to
    /// be built here ([`Fn2::late`]), each field stored as an immediate.
    fn build_late(&mut self, prog: &ir::Program, code: &ir::Code, st: &Fn2, t: &Target) {
        for a in &t.args {
            let Some(r) = st.late.iter().find(|l| l.value == *a) else {
                continue;
            };
            let d = st.at(*a);
            // A lone constant is written as its `Const` writes it: the whole
            // word, zero above its width.
            let Some(ty) = r.ty else {
                let w = self.width_of(prog, code.ty_of(*a));
                let x = st.constants.get(*a).unwrap_or(0);
                self.imm_to(d, if w >= 8 { x } else { x & ((1 << (w * 8)) - 1) });
                continue;
            };
            let l = self.layout_id_shared(prog, ty.id());
            for (f, at) in r.fields.iter().zip(l.fields.iter()) {
                let w = self.width_of(prog, code.ty_of(*f));
                self.imm_w(d + at.bytes(), w, st.constants.get(*f).unwrap_or(0));
            }
        }
    }

    /// (e) The edge copies and the jump as one stencil. Every loop back edge in
    /// this IR is a run of moves followed by a jump, and at Base each move is
    /// its own stencil.
    fn jump_fused(
        &mut self,
        prog: &ir::Program,
        code: &ir::Code,
        st: &mut Fn2,
        t: &Target,
        fall: bool,
    ) -> bool {
        if fall {
            return false;
        }
        let params = code.get(t.block).params.clone();
        if params.iter().any(|p| matches!(st.home(*p), Loc::Reg(_))) {
            return false;
        }
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (p, a) in params.iter().zip(t.args.iter()) {
            if self.slot_bytes_of(prog, code.ty_of(*p)) != 8 {
                return false;
            }
            let (d, s) = (st.at(*p), st.at(*a));
            if d != s {
                pairs.push((d, s));
            }
        }
        let n = pairs.len();
        if n == 0 || n > 4 {
            return false;
        }
        // `sources.rs` builds `movjump/1` to `movjump/4`.
        let key = key!["movjump/", n];
        let src = [Lit::A, Lit::B, Lit::C, Lit::E];
        let dst = [Lit::D, Lit::N, Lit::P, Lit::Q];
        let mut binds: Vec<Bind> = Vec::new();
        // `movjump/{n}` has `n` source holes and `n` destination holes, and
        // `n` is `pairs.len()`, which the test above holds to four — so the
        // zip runs out with the pairs and not with the hole names.
        for ((d, s), (sh, dh)) in pairs.iter().zip(src.into_iter().zip(dst)) {
            binds.push(sh.of(*s as u64));
            binds.push(dh.of(*d as u64));
        }
        binds.push(Jump::T.to(V::Blk(Label::of(t.block))));
        self.build_late(prog, code, st, t);
        self.emit(&key, &binds);
        true
    }

    /// The parallel copy an edge's block arguments are.
    ///
    /// (j) With cross-block promotion there are two halves: the CPS registers,
    /// which are done first because the frame half can overwrite the slots they
    /// read, and the frame slots, which a promoted parameter only takes part in
    /// when something that cannot read a register reads it.
    fn edge(&mut self, prog: &ir::Program, code: &ir::Code, st: &mut Fn2, t: &Target) {
        self.build_late(prog, code, st, t);
        let before = self.patched;
        let params = code.get(t.block).params.clone();
        let mut pend: Vec<(Reg, bool, RSrc)> = Vec::new();
        for (p, a) in params.iter().zip(t.args.iter()) {
            // The *home* of the target's parameter: the edge lands where the
            // parameter lives, and the block it lives in is the region's
            // header however far outside the region this edge starts.
            let Loc::Reg(k) = st.home(*p) else { continue };
            let src = match st.loc(*a) {
                Loc::Reg(j) if j == k => {
                    // The definition wrote the register in place; the frame
                    // slot still needs it when anything reads the slot, unless
                    // the value is the parameter's own, whose slot has it.
                    if write_through(st, *p) && p != a {
                        self.emit(
                            &key![
                                if code.ty_of(*p) == ir::Type::F64 {
                                    "stwg"
                                } else {
                                    "stw"
                                },
                                "/r",
                                k
                            ],
                            &[Lit::D.of(st.at(*p) as u64), Jump::Cont.to(V::Fall)],
                        );
                    }
                    continue;
                }
                Loc::Reg(j) => RSrc::Reg(j),
                _ => RSrc::Slot(st.at(*a)),
            };
            pend.push((k, code.ty_of(*p) == ir::Type::F64, src));
        }
        // Integers and floats each number their registers from zero, so a
        // register is its number and its class.
        let mut tmp = st.scratch + 56;
        loop {
            let ready = pend
                .iter()
                .position(|(k, f, _)| !pend.iter().any(|(_, g, s)| g == f && *s == RSrc::Reg(*k)));
            if let Some(i) = ready {
                let (k, f, src) = pend.remove(i);
                self.reg_move(k, f, src);
                continue;
            }
            // Only an entry that reads a register keeps another from being
            // ready. So with none left the edge is done, and otherwise the
            // entries are a permutation of the register file: break it
            // through a scratch slot at the first one, as the frame half does.
            let reads = |(_, f, s): &(Reg, bool, RSrc)| match s {
                RSrc::Reg(j) => Some((*f, *j)),
                RSrc::Slot(_) => None,
            };
            let Some((f, j)) = pend.iter().find_map(reads) else {
                break;
            };
            self.emit(
                &key![if f { "stwg" } else { "stw" }, "/r", j],
                &[Lit::D.of(tmp as u64), Jump::Cont.to(V::Fall)],
            );
            for p in pend.iter_mut() {
                if p.1 == f && p.2 == RSrc::Reg(j) {
                    p.2 = RSrc::Slot(tmp);
                }
            }
            tmp += 8;
        }
        let mut pending: Vec<(u32, u32, u32)> = Vec::new();
        // A parameter in a register whose slot is kept in step takes the
        // slot's copy from the register, which holds it by now: one store
        // rather than a load and a store. Last, since a frame copy below may
        // read the slot's old value.
        let mut late: Vec<(Reg, bool, u32)> = Vec::new();
        for (p, a) in params.iter().zip(t.args.iter()) {
            if let Loc::Reg(k) = st.home(*p) {
                // Written back above, or not written at all.
                if !write_through(st, *p) || st.loc(*a) == Loc::Reg(k) {
                    continue;
                }
                if st.at(*p) != st.at(*a) {
                    late.push((k, code.ty_of(*p) == ir::Type::F64, st.at(*p)));
                }
                continue;
            }
            let n = self.slot_bytes_of(prog, code.ty_of(*p));
            let (d, s) = (st.at(*p), st.at(*a));
            if d != s {
                pending.push((d, s, n));
            }
        }
        while !pending.is_empty() {
            match pending
                .iter()
                .position(|(d, _, _)| !pending.iter().any(|(_, s, _)| s == d))
            {
                Some(i) => {
                    let (d, s, n) = pending.remove(i);
                    self.mv(d, s, n);
                }
                None => self.rotate(st, &mut pending),
            }
        }
        for (k, f, d) in late {
            self.emit(
                &key![if f { "stwg" } else { "stw" }, "/r", k],
                &[Lit::D.of(u64::from(d)), Jump::Cont.to(V::Fall)],
            );
        }
        self.copying.add(CopySite::Edges, self.patched - before);
    }

    /// One cycle of an edge's frame copies, which [`Jit::edge`] calls when no
    /// copy is ready: then every destination is some copy's source, so the
    /// copies left are cycles, and the first one starts one.
    ///
    /// A copy's parameter and argument have one type, so every copy in a cycle
    /// is as wide as the first. The cycle turns a piece at a time through the
    /// scratch from `ROTATE_AT` to the end of the frame: the first copy's
    /// destination is saved, each copy along the cycle overwrites the source
    /// the one before it has read, and the last takes the saved piece. So a
    /// value of any width turns through the same scratch, and no scratch byte
    /// is read after the next cycle writes it.
    fn rotate(&mut self, st: &Fn2, pending: &mut Vec<(u32, u32, u32)>) {
        const ROTATE_AT: u32 = 48;
        const PIECE: u32 = SCRATCH_WORDS as u32 * 8 - ROTATE_AT;
        let (d0, mut s, n) = pending.remove(0);
        let mut cycle = vec![(d0, s)];
        // The copy that overwrites what the last one read. The first one's
        // destination is no longer pending, so the walk stops at the copy
        // that reads it.
        while let Some(i) = pending.iter().position(|(d, _, _)| *d == s) {
            let (d, next, _) = pending.remove(i);
            cycle.push((d, next));
            s = next;
        }
        let tmp = st.scratch + ROTATE_AT;
        let mut off = 0;
        while off < n {
            let k = PIECE.min(n - off);
            self.mv(tmp, d0 + off, k);
            for (d, s) in &cycle {
                let from = if *s == d0 { tmp } else { s + off };
                self.mv(d + off, from, k);
            }
            off += k;
        }
    }

    /// The slots [`Fn2::spills`] has written at the start of block `b`, from
    /// the registers their loop left them in.
    pub(crate) fn spill(&mut self, code: &ir::Code, st: &Fn2, b: ir::BlockId) {
        let at = st.spills.partition_point(|(y, _)| *y < b);
        for (_, p) in st.spills.iter().skip(at).take_while(|(y, _)| *y == b) {
            let k = (*st.reg.get(*p)).or_ice("`promote` spills only a variable it gave a register");
            let g = code.ty_of(*p) == ir::Type::F64;
            self.emit(
                &key![if g { "stwg" } else { "stw" }, "/r", k],
                &[Lit::D.of(u64::from(st.at(*p))), Jump::Cont.to(V::Fall)],
            );
        }
    }

    fn reg_move(&mut self, k: Reg, float: bool, src: RSrc) {
        match src {
            RSrc::Reg(j) => self.emit(
                &key![if float { "mvg" } else { "mvr" }, "/r", k, "/r", j],
                &[Jump::Cont.to(V::Fall)],
            ),
            RSrc::Slot(o) => self.emit(
                &key![if float { "ldg" } else { "ld" }, "/r", k],
                &[Lit::A.of(o as u64), Jump::Cont.to(V::Fall)],
            ),
        }
    }

    // -- runtime-supplied bodies -------------------------------------------

    pub(crate) fn runtime_body(
        &mut self,
        prog: &ir::Program,
        fi: FuncIdx,
        (route, answer): (route::Body<'_>, ir::Answer),
        st: &mut Fn2,
    ) {
        let fs = self.frame_sig_of(fi);
        let ret0 = RET;
        let p = |i: usize| fs.params.get(i).copied().unwrap_or(0);

        match route {
            // `core/alloc`'s `copyOut(value)`: the value, and then every
            // counted block inside it, copied. The type is the signature's —
            // this function is one of `middle::monomorphize`'s instantiations,
            // so the erasure the key suffers is repaired by the *body* being
            // generated here, where the instantiation is known
            // (`GENERIC_INTRINSICS`).
            route::Body::CopyOut => {
                let arg = prog
                    .funcs
                    .get(fi)
                    .sig
                    .params
                    .first()
                    .copied()
                    .and_then(|t| source_ty(prog, t));
                match arg {
                    Some(ty) => {
                        let size = self.layouts_of(ty).size;
                        self.mv(ret0, p(0), size);
                        if self.rc_counted(&ty) {
                            self.walk_rc(st, &ty, ret0, Op::Copy, 0);
                        }
                    }
                    // A scalar or a unit: the move above is the whole copy,
                    // and there is no source type to walk. The whole slot
                    // moves, so a narrow scalar lands zero-extended, as every
                    // frame slot holds it, and not over the word's old bytes.
                    None => {
                        let t = prog.funcs.get(fi).sig.params.first().copied();
                        let size = match t {
                            Some(t) if self.width_of(prog, t) > 0 => self.slot_bytes_of(prog, t),
                            _ => 0,
                        };
                        self.mv(ret0, p(0), size);
                    }
                }
            }
            // `failExpected(kind, got)` where `got` has no `Show`: the abort
            // names the kind alone. Where it has one, `hand_written.rs` writes
            // a body that reaches `failExpectedShown` as an
            // `Inst::CallIntrinsic`, as `report`'s reaches `reportShown`.
            route::Body::FailExpected => {
                let (kp, kl) = self.str_arg(p(0), fs.param_end);
                self.c_call(runtime::ABORT_ASSERT, st, &[kp, kl], &[], 0, "v");
            }
            route::Body::FailWith => {
                let (kp, kl) = self.str_arg(p(0), fs.param_end);
                self.c_call(runtime::ABORT, st, &[kp, kl], &[], 0, "v");
            }
            // `number.<T>.<op>`, which the native backends open-code.
            route::Body::Number(num, op) => {
                self.number_body(prog, fi, st, num.scalar(), (op, answer))
            }
            route::Body::Row(entry) => self.runtime_intrinsic(prog, fi, (entry, answer), fs, st),
            // `str.length` is the number of Unicode scalar values: the `strlen`
            // stencil, as `call` emits it in place. This body is reached only
            // through a function value.
            route::Body::StrLength => self.emit(
                "strlen",
                &[
                    Lit::A.of(u64::from(p(0) + STR_LEN)),
                    Lit::B.of(u64::from(p(0) + STR_PTR)),
                    Lit::D.of(u64::from(ret0)),
                    Jump::Cont.to(V::Fall),
                ],
            ),
            // The test allocator, as a runtime-supplied body rather than as an
            // intrinsic call: `alloc` reads no state, so the handle is zero and
            // `allocate` answers the request.
            route::Body::Alloc => self.imm_to(ret0, 0),
            route::Body::Allocate => self.mv(ret0, p(1), 8),
            route::Body::ListLength => self.mv(ret0, p(0) + 8, 8),
            // `str.format(ctx, s)` answers its last argument — the template
            // has already been built by `str.concat` — and is `llvm/emit.rs`'s
            // arm exactly: three words copied, and **a count taken**, because
            // the copy is a second name for one block rather than a second
            // reference to it, and without the retain the second drop is a
            // double free.
            route::Body::StrFormat => {
                let last = fs.params.last().copied().unwrap_or(0);
                self.mv(ret0, last, 24);
                self.incref(ret0);
            }
            route::Body::ListEmpty => {
                self.imm_to(ret0, 0);
                self.imm_to(ret0 + 8, 0);
            }
            route::Body::MathUnary(op) => self.emit(
                &key![op.stem(), "/f64/f/f"],
                &[
                    Lit::A.of(u64::from(p(0))),
                    Lit::D.of(u64::from(ret0)),
                    Jump::Cont.to(V::Fall),
                ],
            ),
            // The surfaces this backend open-codes, which reach it as a call
            // to the `Body::Runtime` function whose body this is.
            route::Body::PrimTrait(prim, op) => {
                let ret_tag = self.ret_tag(prog, fi);
                self.prim_trait_at(st, prim, op, ret0, p(0), p(1), ret_tag);
            }
            route::Body::Bits {
                stem,
                width,
                counted,
            } => self.bits_at(
                st,
                stem,
                width,
                counted,
                ret0,
                (p(0), None),
                (p(1), None, None),
            ),
            // Only `str.concat` is declared, so only it has a body; a
            // `str.concatRoom` is a template's, and never a function.
            route::Body::Concat(_) => {
                let argc = prog.funcs.get(fi).sig.params.len();
                self.str_concat(st, Self::concat_strs(argc, false).map(p), ret0, false, &[]);
            }
        }
        self.emit("ret", &[]);
    }

    /// A `number.<T>.<op>` body, short of its `ret`.
    fn number_body(
        &mut self,
        prog: &ir::Program,
        fi: FuncIdx,
        st: &mut Fn2,
        prim: Scalar,
        (op, answer): (route::Number, ir::Answer),
    ) {
        let fs = self.frame_sig_of(fi);
        let ret0 = RET;
        let p = |i: usize| fs.params.get(i).copied().unwrap_or(0);
        match (op, answer) {
            (route::Number::Show, _) => self.show_prim(st, prim.prim(), p(0), ret0, true),
            // `Hash::hash` takes no accumulator, so it is the seeded form
            // (`cli/runtime/hash.rs`), and a float hashes through the double
            // it widens to.
            (route::Number::Hash, _) => {
                let seed = fs.param_end;
                self.imm_to(seed, runtime::HASH_SEED);
                self.hash_prim(st, prim.prim(), seed, p(0), ret0);
            }
            // `Ordered::compare` answers an `Order`, which is an enum and not a
            // register.
            (route::Number::Compare, _) => match self.ret_tag(prog, fi) {
                Some(w) => self.compare_prim(st, prim, p(0), p(1), ret0, w),
                None => crate::diagnostics::ice(&format!(
                    "stencil: number.{}.compare into a destination that is not a tag",
                    prim.name()
                )),
            },
            _ => self.number_at(prog, st, prim, (op, answer), (p(0), p(1)), ret0),
        }
    }

    /// The `number.<T>.<op>` operations that read their operands at `a` and
    /// `b` and write their answer at `d`, wherever those are: a body's own
    /// parameter slots, or a caller's. `show`, `hash` and `compare` are
    /// [`Jit::number_body`]'s.
    fn number_at(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        prim: Scalar,
        (op, answer): (route::Number, ir::Answer),
        (a, b): (u32, u32),
        ret0: u32,
    ) {
        let p = |i: usize| if i == 0 { a } else { b };
        match (op, answer) {
            (route::Number::Show | route::Number::Hash | route::Number::Compare, _) => {
                crate::diagnostics::ice("stencil: number_at reached for show, hash or compare")
            }
            // `Bounded::minValue` and `Bounded::maxValue`. The type comes from
            // the key — `middle::lower`'s `bounded_key` puts it there, because
            // the methods take no argument and the IR type of the result has
            // lost the signedness that separates `0` from `-128`. The bounds
            // are the **type's**, not JavaScript's exactly-representable ones:
            // `exact_int_range` is the JavaScript backend's business alone.
            (route::Number::Bound(bits), _) => self.imm_num(ret0, prim, bits),
            // A conversion is named by its target: `toU8`, `wrapToI32`,
            // `toChar`. Between two integers it is a truncation and a
            // re-widening, because a frame slot holds an integer zero-extended
            // at its own width — so the source is sign-extended first where it
            // is signed, and masked to the target's width after.
            (route::Number::Convert(to), _) => {
                // An **aggregate** result is the whole of the test, and it is
                // the same one `llvm/emit.rs::numeric` makes before its
                // `toChar` arm: an exact conversion, a `wrapTo` among them,
                // answers the target type and an inexact one answers
                // `Result<T, RangeError>` (SPEC 6.2.1), so the result's
                // *shape* says which this is without a second table.
                // `U32.toChar` is the case that needs it — not every `U32` is
                // a scalar value — and casting anyway would have written a
                // `Char` into a `Result` and called it success. An inexact one
                // is a range test and two arms rather than a cast.
                if let ir::Answer::InlineRes(r) = answer {
                    self.convert_checked(prog, st, r, prim, to, p(0), ret0);
                } else {
                    self.convert(st, prim, to, p(0), ret0);
                }
            }
            // `Checked`, `Saturating`, `Wrapping`, `abs` and `signum`, which
            // `core/number` declares without a body and every backend
            // open-codes. `llvm/emit.rs::numeric` is the twin, and the bound
            // each one checks is the **type's own range** — SPEC 6.2.2.
            // `middle::lower` answers a key with no row with its destination's
            // enum, which for a checked operation is `Option<T>`; there is
            // nothing to write into any other destination.
            (route::Number::Checked(kind), ir::Answer::Inline(Some(e))) => {
                self.checked(prog, st, (prim, e), kind, p(0), p(1), ret0);
            }
            (route::Number::Checked(_), _) => {}
            (route::Number::Saturating(int, kind), _) => {
                self.saturating(st, int, kind, p(0), p(1), ret0);
            }
            // Wrapping **is** the machine operation: two's complement at the
            // operand's own width is what an `i8` addition already does, and a
            // frame slot holds the answer re-truncated.
            (route::Number::Wrapping(kind), _) => self.wrapping(prim, kind, p(0), p(1), ret0),
            (route::Number::AbsSignum(abs), _) => self.abs_signum(st, prim, abs, p(0), ret0),
            // A number operator answers `Self`, one result.
            (route::Number::Bin(name), _) => {
                let (tag, _, _) = prim_tag(prim);
                self.emit(
                    &key!["bin/", name, "/", tag, "/ff/f"],
                    &[
                        Lit::A.of(p(0) as u64),
                        Lit::B.of(p(1) as u64),
                        Lit::D.of(ret0 as u64),
                        Jump::Cont.to(V::Fall),
                        Jump::Cont0.to(V::Fall),
                    ],
                );
            }
            // `Negate::negate(self)` takes its one operand.
            (route::Number::Negate, _) => {
                let (tag, _, _) = prim_tag(prim);
                self.emit(
                    &key!["un/neg/", tag, "/f/f"],
                    &[
                        Lit::A.of(p(0) as u64),
                        Lit::D.of(ret0 as u64),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
        }
    }
}

impl<'a> Jit<'a> {
    /// A `Body::Runtime` whose key `runtime.rs`'s table has a row for.
    ///
    /// `middle::lower` leaves `core/str`, `core/list`, `core/character`,
    /// `core/math` and the host capabilities as bodyless functions carrying an
    /// intrinsic key, exactly as it does for the other two backends, and the
    /// body is one call to the archive. There is no second implementation of
    /// any of them here: that was the prototype's shape, and it was
    /// `libburi_rt.a` written twice.
    ///
    /// The parameters are already in the frame at the offsets `frame_sigs`
    /// gave them, so the argument list is the signature's types paired with
    /// those offsets — the same list `Lower::intrinsic` builds from an
    /// `Inst::CallIntrinsic`'s values.
    fn runtime_intrinsic(
        &mut self,
        prog: &ir::Program,
        fi: FuncIdx,
        (entry, answer): (&'static runtime::Entry, ir::Answer),
        fs: &super::jit::FrameSig,
        st: &mut Fn2,
    ) {
        let f = prog.funcs.get(fi);
        let args: Vec<(u32, ir::Type)> = f
            .sig
            .params
            .iter()
            .enumerate()
            .map(|(i, t)| (fs.params.get(i).copied().unwrap_or(0), *t))
            .collect();
        let dest = (RET, f.sig.ret);
        self.rt_call(prog, st, (entry, answer), dest, &args, Vec::new());
    }
}

impl Jit<'_> {
    /// The `Equal`/`Ordered`/`Hash`/`Show` leaves at `Bool` and `Char`, plus
    /// `Char::toU32`, with their operands as frame offsets.
    ///
    /// `tag` is the destination's tag width where the destination is an enum,
    /// as `compare`'s `Order` is.
    #[allow(
        clippy::too_many_arguments,
        reason = "the primitive and the operation are the route, and the rest \
                  are the frame offsets the sequence reads and writes"
    )]
    pub(crate) fn prim_trait_at(
        &mut self,
        st: &mut Fn2,
        prim: Prim,
        op: route::PrimOp,
        d: u32,
        a: u32,
        b: u32,
        tag: Option<u32>,
    ) {
        // `str`'s `equal`, `compare` and `hash` are runtime rows, which
        // resolve before this, and only a `Char` has a `toU32`.
        match op {
            // `show` is `$str`, not `$show`: the trait method renders the value
            // and the *derived* one quotes it.
            route::PrimOp::Show => self.show_prim(st, prim, a, d, false),
            // A frame slot holds a `Bool` and a `Char` zero-extended, so both
            // compare at sixty-four bits whatever their own width is, and
            // `false` sorting before `true` is what an unsigned compare says.
            route::PrimOp::Equal => {
                self.emit(
                    "bin/eq/u64/ff/f",
                    &[
                        Lit::D.of(u64::from(d)),
                        Lit::A.of(u64::from(a)),
                        Lit::B.of(u64::from(b)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            route::PrimOp::Compare if matches!(tag, Some(1 | 2 | 4 | 8)) => {
                self.cmp3("u64", a, b, d, tag.unwrap_or(8));
            }
            route::PrimOp::Compare => {
                let raw = st.scratch + super::rtcall::RAW_WORD * 8;
                let entry: &[(&'static str, u64)] =
                    &[("bin/lt/u64/ff/f", LESS), ("bin/gt/u64/ff/f", GREATER)];
                // `Less`, `Equal`, `Greater` in declaration order, which is
                // what `middle::layout` gives a three-variant enum as a bare
                // tag: `Equal` unless one of the two tests says otherwise.
                self.imm_to(raw, EQUAL);
                for (k, v) in entry {
                    let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
                    self.emit(
                        *k,
                        &[
                            Lit::D.of(u64::from(scr)),
                            Lit::A.of(u64::from(a)),
                            Lit::B.of(u64::from(b)),
                            Jump::Cont.to(V::Fall),
                        ],
                    );
                    let skip = st.label();
                    let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
                    self.emit(
                        brkey,
                        &[
                            Lit::A.of(u64::from(scr)),
                            Jump::T.to(V::Fall),
                            Jump::F.to(V::Blk(skip)),
                        ],
                    );
                    self.imm_to(raw, *v);
                    let here = self.label_here();
                    st.place(skip, here);
                }
                match tag {
                    Some(w) => self.store_w(d, raw, w),
                    None => crate::diagnostics::ice(&format!(
                        "stencil: {}.compare into a destination that is not a tag",
                        prim.name()
                    )),
                }
            }
            // `$hashInto` at a `Bool` or a `Char`, from `core/order`'s offset
            // basis. A `Char` is one *string* of one character, so an astral
            // scalar is two mixes and the runtime owns that; a `Bool` is one
            // mix of its low word.
            route::PrimOp::Hash => {
                let symbol = if prim == Prim::Char {
                    runtime::HASH_CHAR
                } else {
                    runtime::MIX
                };
                let seed = st.scratch + super::rtcall::SPARE_WORD * 8;
                self.imm_to(seed, runtime::HASH_SEED);
                let args = [Src::Word(seed), Src::Word(a)];
                self.c_call(symbol, st, &args, &[], d, "i");
            }
            // `Char::toU32` and a `charOf` are the representation: a `Char`
            // **is** a `U32` holding a Unicode scalar value.
            route::PrimOp::Same => self.mv(d, a, 8),
        }
    }

    // -- the numeric surface ------------------------------------------------
    //
    // `Checked` and `Saturating` are one stencil and a branch apiece: the
    // stencil answers `(result, did it overflow)` at the operand's own width
    // (`sources.rs::checks`) and the branch turns that pair into the `Option`
    // one wants and the clamp the other does. Splitting it that way is what
    // keeps the *test* — which is different at every width — out of this file.

    /// The two scratch words the overflow pair lands in: the result, and the
    /// flag beside it.
    fn overflow_slots(st: &Fn2) -> (u32, u32) {
        (
            st.scratch + super::rtcall::RAW_WORD * 8,
            st.scratch + super::rtcall::SPARE_WORD * 8,
        )
    }

    /// `chk/<op>/<tag>` — the result and the overflow flag.
    fn overflowing(&mut self, st: &Fn2, prim: Scalar, op: route::Overflow, a: u32, b: u32) {
        let (tag, _, _) = prim_tag(prim);
        let name = op.stencil();
        let key = key!["chk/", name, "/", tag];
        let (res, flag) = Self::overflow_slots(st);
        self.emit(
            &key,
            &[
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(b)),
                Lit::D.of(u64::from(res)),
                Lit::N.of(u64::from(flag)),
                Jump::Cont.to(V::Fall),
                Jump::Cont0.to(V::Fall),
            ],
        );
    }

    /// `checkedAdd`, `checkedSubtract`, `checkedMultiply`, `checkedDivide` — an `Option<T>`.
    ///
    /// `Divide` is where "the type's own range" is not the same statement as "the
    /// machine did not wrap": `MIN / -1` is `2^63`, which the width cannot
    /// hold, so the stencil reports it alongside a zero divisor.
    #[allow(
        clippy::too_many_arguments,
        reason = "one operation's operands and the two programs it is read \
                  against, which is what naming the destination's layout needs"
    )]
    fn checked(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        (prim, answer): (Scalar, ir::EnumTy),
        kind: route::Overflow,
        a: u32,
        b: u32,
        dest: u32,
    ) -> bool {
        let (_, bits, _) = prim_tag(prim);
        self.overflowing(st, prim, kind, a, b);
        let (res, flag) = Self::overflow_slots(st);
        let pay = self
            .enum_layout(prog, answer)
            .variants
            .get(VariantId::SOME)
            .get(FieldId::FIRST)
            .bytes();
        let some = st.label();
        let done = st.label();
        let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(flag)),
                Word::K.lit(0),
                Jump::T.to(V::Blk(some)),
                Jump::F.to(V::Fall),
            ],
        );
        self.put_tag(prog, st, dest, answer, VariantId::NONE);
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(some, here);
        self.store_w(dest + pay, res, bits / 8);
        self.put_tag(prog, st, dest, answer, VariantId::SOME);
        let here = self.label_here();
        st.place(done, here);
        true
    }

    /// `x.toT()` where not every `x` fits, which answers
    /// `Result<T, RangeError>` (SPEC 6.2.1).
    ///
    /// The test is at the **source's** width against the **target's** own
    /// range, because "does not fit `T`" is a fact about `T`. A bound the
    /// source cannot reach is not tested at all: `I64 -> U64` cannot exceed
    /// `U64`'s maximum, and `U64 -> I64` cannot fall below `I64`'s minimum, so
    /// each of those is one comparison rather than two.
    ///
    /// The `.Err` arm renders the value it was handed, so a value that had
    /// already lost digits would say so rather than hide behind the message.
    ///
    /// # The four shapes
    ///
    /// [`Checked`] names them. Three of the four have a *source* the machine
    /// can compare directly against the target's ends; the fourth, `F64 -> F32`,
    /// has no integer range at all and asks a different question — whether the
    /// value survived as a finite one.
    #[allow(
        clippy::too_many_arguments,
        reason = "the program and the answer locate the `Result`'s layout, \
                  the two primitives are the conversion, and the two offsets are \
                  where the value comes from and where the answer goes; none is \
                  derivable from another"
    )]
    fn convert_checked(
        &mut self,
        prog: &ir::Program,
        st: &mut Fn2,
        answer: ir::ResTy,
        from: Scalar,
        to: Scalar,
        src: u32,
        dest: u32,
    ) {
        let kind = checked_kind(from.prim(), to.prim());
        let shape = prog.types.result_shape(answer);
        // `middle::layout` gives a niche only to an `Option`, so the result
        // keeps a tag and each payload at its own offset. The error is
        // `core/number`'s `RangeError`: its value, then its target.
        let error = self.layout_of_type(shape.e);
        let variants = &self.enum_layout(prog, answer.enum_ty()).variants;
        let ok_at = variants.get(VariantId::OK).get(FieldId::FIRST).bytes();
        let err_at = variants.get(VariantId::ERR).get(FieldId::FIRST);

        let bound = st.scratch + super::rtcall::SPARE_WORD * 8;
        let verdict = st.scratch;
        let err = st.label();
        let done = st.label();
        match kind {
            // Integer to integer. The test is at the **source's** width, and a
            // bound the source cannot reach is not tested at all.
            CheckedKind::Ints(source, target) => {
                let (tag, _, _) = prim_tag(from);
                let ((from_lo, from_hi), (to_lo, to_hi)) = (source.range(), target.range());
                for (op, needed, pattern) in [
                    ("lt", to_lo > from_lo, to_lo as u128),
                    ("gt", to_hi < from_hi, to_hi),
                ] {
                    if !needed {
                        continue;
                    }
                    self.imm_num(bound, from, pattern);
                    self.cmp_to(tag, op, src, bound, verdict, err);
                }
                self.convert(st, from, to, src, dest + ok_at);
            }
            // A float source, which has three ways not to fit where an integer
            // one has two: it can be fractional, it can be `NaN`, and it can be
            // infinite. JavaScript answers all three with the same `.Err`
            // (`runtime.js`'s `$convChecked` tests `Number.isInteger` first and
            // the range second), and so does this.
            //
            // **The bounds are written one past the end.** `v > I64::MAX` is
            // not a comparison a double can make — `I64::MAX` has no double —
            // and rounding it up would accept `2^63`, which JavaScript's
            // `BigInt` comparison rejects. Every `hi + 1` is a power of two and
            // every `lo` is zero or a negative one, so both bounds are exact
            // doubles and `v >= hi + 1` is the same question with an answer.
            CheckedKind::FloatToInt(target) => {
                let v = self.as_f64(st, from, src);
                let (to_lo, to_hi) = target.range();
                let (ttag, tw, _) = prim_tag(to);
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "every integer type's lower bound is zero or a negative power \
                              of two, which a double holds exactly"
                )]
                let lo = to_lo as f64;
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "every `hi + 1` here is a power of two at most 2^128, which a \
                              double holds exactly, and `U128`'s saturated `hi` rounds up to \
                              it; that is the property the bound relies on"
                )]
                let over = to_hi.saturating_add(1) as f64;
                self.imm_num(bound, Scalar::F64, u128::from(lo.to_bits()));
                self.cmp_to("f64", "lt", v, bound, verdict, err);
                self.imm_num(bound, Scalar::F64, u128::from(over.to_bits()));
                self.cmp_to("f64", "ge", v, bound, verdict, err);
                // In range, so the truncation is exact and the round trip back
                // through a double says whether the value was an integer at
                // all. `NaN` never gets this far — it fails both comparisons
                // above the way JavaScript's `isInteger` fails it.
                let back = st.scratch + (super::rtcall::RAW_WORD + 2) * 8;
                if tw == 128 {
                    // Two words, so the value goes straight into the `.Ok`.
                    let ok = dest + ok_at;
                    self.cvt(&key!["cvt/to/", ttag, "/f"], ok, v);
                    self.cvt(&key!["cvt/from/", ttag, "/f"], back, ok);
                    self.cmp_to("f64", "ne", back, v, verdict, err);
                } else {
                    let raw = st.scratch + (super::rtcall::RAW_WORD + 1) * 8;
                    let unsigned = !to.is_signed();
                    self.cvt(if unsigned { "cvt/f2u" } else { "cvt/f2i" }, raw, v);
                    self.cvt(if unsigned { "cvt/u2f" } else { "cvt/i2f" }, back, raw);
                    self.cmp_to("f64", "ne", back, v, verdict, err);
                    self.narrow(raw, dest + ok_at, tw);
                }
            }
            // `U32 -> Char`, where the target is a set of scalar values rather
            // than a range: everything above U+10FFFF is out, and so is the
            // surrogate block in the middle of it (`runtime.js`'s `$toChar`).
            CheckedKind::ToChar => {
                let (tag, _, _) = prim_tag(from);
                let scalar = st.label();
                self.imm_num(bound, from, 0x0010_ffff);
                self.cmp_to(tag, "gt", src, bound, verdict, err);
                self.imm_num(bound, from, 0xd800);
                self.cmp_to(tag, "lt", src, bound, verdict, scalar);
                self.imm_num(bound, from, 0xdfff);
                self.cmp_to(tag, "gt", src, bound, verdict, scalar);
                self.emit("jump", &[Jump::T.to(V::Blk(err))]);
                let here = self.label_here();
                st.place(scalar, here);
                self.convert(st, from, to, src, dest + ok_at);
            }
            // `F64 -> F32`, which fails only where the value does not survive
            // as a finite binary32. Asked of the answer rather than of the
            // input: the rounded value is infinite exactly when the input
            // overflowed — or was infinite already, and an infinity converts to
            // an infinity rather than failing.
            CheckedKind::ToF32 => {
                let back = st.scratch + super::rtcall::RAW_WORD * 8;
                self.cvt("cvt/f2f32", dest + ok_at, src);
                self.cvt("cvt/f322f", back, dest + ok_at);
                for infinite in [f64::INFINITY, f64::NEG_INFINITY] {
                    let survived = st.label();
                    self.imm_num(bound, Scalar::F64, u128::from(infinite.to_bits()));
                    self.cmp_to("f64", "ne", back, bound, verdict, survived);
                    self.cmp_to("f64", "ne", src, bound, verdict, err);
                    let here = self.label_here();
                    st.place(survived, here);
                }
            }
        }
        self.put_tag(prog, st, dest, answer.enum_ty(), VariantId::OK);
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);

        let here = self.label_here();
        st.place(err, here);
        self.show_prim(
            st,
            from.prim(),
            src,
            dest + err_at.bytes() + error.fields.get(FieldId::RANGE_ERROR_VALUE).bytes(),
            false,
        );
        let target = error.fields.get(FieldId::RANGE_ERROR_TARGET).bytes();
        self.str_literal(dest + err_at.bytes() + target, to.name().as_bytes());
        self.put_tag(prog, st, dest, answer.enum_ty(), VariantId::ERR);
        let here = self.label_here();
        st.place(done, here);
    }

    /// `frame[verdict] = frame[a] <op> frame[b]`, and a branch to `target`
    /// when the answer is true.
    #[allow(
        clippy::too_many_arguments,
        reason = "a comparison and its branch: the two operands, where the answer \
                  lands, the width to compare at, and where a true answer goes"
    )]
    fn cmp_to(&mut self, tag: &str, op: &str, a: u32, b: u32, verdict: u32, target: Label) {
        self.emit(
            &key!["bin/", op, "/", tag, "/ff/f"],
            &[
                Lit::D.of(u64::from(verdict)),
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(b)),
                Jump::Cont.to(V::Fall),
            ],
        );
        let brkey = self.arm_key(self.lib.known.br_f, Jump::F);
        self.emit(
            brkey,
            &[
                Lit::A.of(u64::from(verdict)),
                Jump::T.to(V::Blk(target)),
                Jump::F.to(V::Fall),
            ],
        );
    }

    /// One `cvt/*` stencil, which every conversion here is a sequence of.
    fn cvt<'k>(&mut self, key: impl Into<KeyArg<'k>>, dest: u32, src: u32) {
        self.emit(
            key,
            &[
                Lit::D.of(u64::from(dest)),
                Lit::A.of(u64::from(src)),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// A whole word as the target's own width, which is how a frame slot holds
    /// an integer: zero-extended at that width, whatever its signedness
    /// (`sources.rs::write`).
    fn narrow(&mut self, src: u32, dest: u32, bits: u32) {
        if bits >= 64 {
            self.mv(dest, src, 8);
        } else {
            self.emit(
                &key!["zext/", bits],
                &[
                    Lit::D.of(u64::from(dest)),
                    Lit::A.of(u64::from(src)),
                    Jump::Cont.to(V::Fall),
                ],
            );
        }
    }

    /// A float operand as a **double**, wherever it started.
    ///
    /// An `F32` sits in its frame slot as its own thirty-two bits, and every
    /// sequence below reads a slot as a double — so the widening happens once,
    /// here, and it is exact. It is also what JavaScript compares: an `F32`
    /// there is a `number`, which is the double this produces.
    fn as_f64(&mut self, st: &Fn2, from: Scalar, src: u32) -> u32 {
        if from == Scalar::F32 {
            let wide = st.scratch + super::rtcall::RAW_WORD * 8;
            self.cvt("cvt/f322f", wide, src);
            return wide;
        }
        src
    }

    /// `saturatingAdd`, `saturatingSubtract`, `saturatingMultiply`.
    ///
    /// The overflow is detected and the **end** it ran off is chosen, which is
    /// the same answer a wider type would give without there being one. Which
    /// end is a property of the operands' signs, not of the wrapped result —
    /// the wrapped result is precisely the thing that is wrong.
    fn saturating(
        &mut self,
        st: &mut Fn2,
        int: IntPrim,
        kind: route::Overflow,
        a: u32,
        b: u32,
        dest: u32,
    ) -> bool {
        let prim = int.scalar();
        let (tag, _, signed) = prim_tag(prim);
        // `core/number` declares no saturating division: it has no end to run off.
        self.overflowing(st, prim, kind, a, b);
        let (res, flag) = Self::overflow_slots(st);
        let (lo, hi) = (int_pattern(int, true), int_pattern(int, false));
        let ok = st.label();
        let done = st.label();
        let key = self.arm_key(self.lib.known.eq_u64_fi, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(flag)),
                Word::K.lit(0),
                Jump::T.to(V::Blk(ok)),
                Jump::F.to(V::Fall),
            ],
        );
        if !signed {
            // Unsigned: an addition or a multiplication can only run off the
            // top, and a subtraction only off the bottom.
            self.imm_num(
                dest,
                prim,
                if kind == route::Overflow::Subtract {
                    lo
                } else {
                    hi
                },
            );
        } else {
            // The sum of two operands that overflowed is negative exactly when
            // they were both positive, so the sign of `x` decides — and for
            // `Subtract` the same test is right for the same reason, because the
            // only way to underflow is a negative `x` against a positive `y`.
            // A product runs off the bottom when the signs differ.
            // Past `overflow_slots`' two words, which hold the result and the
            // flag this branch was reached on.
            let scr = st.scratch + (super::rtcall::RAW_WORD + 1) * 8;
            self.lt_zero(scr, a, tag);
            if kind == route::Overflow::Multiply {
                let other = scr + 8;
                self.lt_zero(other, b, tag);
                self.emit(
                    "bin/xor/u64/ff/f",
                    &[
                        Lit::D.of(u64::from(scr)),
                        Lit::A.of(u64::from(scr)),
                        Lit::B.of(u64::from(other)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            let top = st.label();
            let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
            self.emit(
                brkey,
                &[
                    Lit::A.of(u64::from(scr)),
                    Jump::T.to(V::Fall),
                    Jump::F.to(V::Blk(top)),
                ],
            );
            self.imm_num(dest, prim, lo);
            self.emit("jump", &[Jump::T.to(V::Blk(done))]);
            let here = self.label_here();
            st.place(top, here);
            self.imm_num(dest, prim, hi);
        }
        self.emit("jump", &[Jump::T.to(V::Blk(done))]);
        let here = self.label_here();
        st.place(ok, here);
        self.mv(dest, res, if prim.bits() > 64 { 16 } else { 8 });
        let here = self.label_here();
        st.place(done, here);
        true
    }

    /// `frame[d] = frame[a] < 0` for a signed operand.
    ///
    /// At sixteen bytes there is no immediate stencil — `_JIT_K` is one word —
    /// so the sign test is a signed compare of the **high** half, which is the
    /// same question one instruction narrower.
    fn lt_zero(&mut self, d: u32, a: u32, tag: &str) {
        let (key, at) = if tag == "i128" {
            (key!["bin/lt/i64/fi/f"], a + 8)
        } else {
            (key!["bin/lt/", tag, "/fi/f"], a)
        };
        self.emit(
            &key,
            &[
                Lit::D.of(u64::from(d)),
                Lit::A.of(u64::from(at)),
                Word::K.lit(0),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// A literal into a destination at the type's own width: one store, or two
    /// where the type is sixteen bytes.
    fn imm_num(&mut self, dest: u32, prim: Scalar, v: u128) {
        if prim.bits() > 64 {
            self.imm_to(dest, v as u64);
            self.imm_to(dest + 8, (v >> 64) as u64);
            return;
        }
        self.imm_to(dest, v as u64);
    }

    /// `wrappingAdd`, `wrappingSubtract`, `wrappingMultiply` — the machine operation at
    /// the operand's own width, which is what the ordinary stencil already is.
    fn wrapping(&mut self, prim: Scalar, name: &str, a: u32, b: u32, dest: u32) {
        let (tag, _, _) = prim_tag(prim);
        let key = key!["bin/", name, "/", tag, "/ff/f"];
        self.emit(
            &key,
            &[
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(b)),
                Lit::D.of(u64::from(dest)),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// `abs` and `signum`.
    ///
    /// `abs` of a signed minimum aborts in `un/neg`'s overflow check
    /// (SPEC 6.2). A float's is the sign bit
    /// cleared, which is exact for every value including the infinities and
    /// leaves a NaN a NaN.
    fn abs_signum(&mut self, st: &mut Fn2, prim: Scalar, abs: bool, a: u32, dest: u32) {
        let (tag, bits, _) = prim_tag(prim);
        let mask = if bits >= 64 {
            u64::MAX
        } else {
            (1u64 << bits) - 1
        };
        // A sign test at sixteen bytes reads the high half, which the `signum`
        // comparisons below cannot: they are `bin/{lt,gt}/{tag}/fi/f` and there
        // is no immediate form that wide. So it goes through the same wide
        // compare against a materialised zero.
        if abs {
            if prim.is_float() {
                let sign = if prim == Scalar::F32 {
                    0x7fff_ffffu64
                } else {
                    !(1u64 << 63)
                };
                self.emit(
                    "bin/and/u64/fi/f",
                    &[
                        Lit::D.of(u64::from(dest)),
                        Lit::A.of(u64::from(a)),
                        Word::K.lit(sign),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                return;
            }
            // The checker declares `abs` on signed integers and floats only.
            self.mv(dest, a, if bits > 64 { 16 } else { 8 });
            let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
            self.lt_zero(scr, a, tag);
            let skip = st.label();
            let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
            self.emit(
                brkey,
                &[
                    Lit::A.of(u64::from(scr)),
                    Jump::T.to(V::Fall),
                    Jump::F.to(V::Blk(skip)),
                ],
            );
            self.emit(
                &key!["un/neg/", tag, "/f/f"],
                &[
                    Lit::A.of(u64::from(a)),
                    Lit::D.of(u64::from(dest)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            let here = self.label_here();
            st.place(skip, here);
            return;
        }
        // `signum`: zero, then one test per end. A `Float`'s answers are
        // `1.0`, `-1.0` and `0.0`, so a NaN — which is neither above nor
        // below — answers zero, exactly as the two `select`s `llvm/emit.rs`
        // chains do.
        let (zero, one, minus) = if prim == Scalar::F64 {
            (
                0u128,
                u128::from(1.0f64.to_bits()),
                u128::from((-1.0f64).to_bits()),
            )
        } else if prim == Scalar::F32 {
            (
                0,
                u128::from(1.0f32.to_bits()),
                u128::from((-1.0f32).to_bits()),
            )
        } else if bits > 64 {
            (0, 1, u128::MAX)
        } else {
            (0, 1, u128::from(mask))
        };
        self.imm_num(dest, prim, zero);
        // At sixteen bytes there is no immediate operand — `_JIT_K` is one
        // word — so the zero the two tests compare against is materialised.
        let wide = bits > 64;
        let zslot = st.scratch + (super::rtcall::RAW_WORD + 1) * 8;
        if wide {
            self.imm_num(zslot, prim, 0);
        }
        for (op, v) in [("gt", one), ("lt", minus)] {
            let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
            let key = key![
                "bin/",
                op,
                "/",
                tag,
                "/",
                if wide { "ff" } else { "fi" },
                "/f"
            ];
            self.emit(
                &key,
                &[
                    Lit::D.of(u64::from(scr)),
                    Lit::A.of(u64::from(a)),
                    Lit::B.of(u64::from(zslot)),
                    Word::K.lit(0),
                    Jump::Cont.to(V::Fall),
                ],
            );
            let skip = st.label();
            let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
            self.emit(
                brkey,
                &[
                    Lit::A.of(u64::from(scr)),
                    Jump::T.to(V::Fall),
                    Jump::F.to(V::Blk(skip)),
                ],
            );
            self.imm_num(dest, prim, v);
            let here = self.label_here();
            st.place(skip, here);
        }
    }

    /// `Ordered::compare` at a primitive: `Less`, `Equal`, `Greater` in
    /// declaration order, which is what `middle::layout` gives `core/order`'s
    /// three-variant enum as a bare tag.
    ///
    /// Two tests of the operands rather than one three-way instruction, because
    /// `Equal` is the answer neither test claims — and the tests are at the
    /// operand's *own* type, so a signed compare is signed and a `Float`'s is
    /// `fcmp`.
    fn compare_prim(&mut self, st: &mut Fn2, prim: Scalar, a: u32, b: u32, dest: u32, w: u32) {
        let (tag, _, _) = prim_tag(prim);
        if prim.is_float() {
            return self.compare_float(st, prim, a, b, dest, w);
        }
        if tag != "i128" && tag != "u128" && matches!(w, 1 | 2 | 4 | 8) {
            return self.cmp3(tag, a, b, dest, w);
        }
        let raw = st.scratch + super::rtcall::RAW_WORD * 8;
        self.imm_to(raw, EQUAL);
        for (op, v) in [("lt", LESS), ("gt", GREATER)] {
            let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
            self.emit(
                &key!["bin/", op, "/", tag, "/ff/f"],
                &[
                    Lit::D.of(u64::from(scr)),
                    Lit::A.of(u64::from(a)),
                    Lit::B.of(u64::from(b)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            let skip = st.label();
            let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
            self.emit(
                brkey,
                &[
                    Lit::A.of(u64::from(scr)),
                    Jump::T.to(V::Fall),
                    Jump::F.to(V::Blk(skip)),
                ],
            );
            self.imm_to(raw, v);
            let here = self.label_here();
            st.place(skip, here);
        }
        self.store_w(dest, raw, w);
    }

    /// An integer `compare` in one stencil (`sources.rs::compares`): `a` and
    /// `b` are both read before the `w`-byte tag is stored at `dest`, so
    /// `dest` may share a slot with either.
    fn cmp3(&mut self, tag: &str, a: u32, b: u32, dest: u32, w: u32) {
        self.emit(
            &key!["cmp3/", tag, "/", w],
            &[
                Lit::D.of(u64::from(dest)),
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(b)),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// [`Self::compare_prim`] at a float: `-inf < … < -0.0 == 0.0 < … < inf <
    /// NaN`, every NaN equal to every other. `llvm/emit.rs`'s `float_order` is
    /// the twin.
    ///
    /// A run of guarded stores into the answer, each later one overriding the
    /// earlier. `eq` at a float is SPEC 7.2's, where every NaN equals every
    /// other, so `x == NaN` is how a NaN is found; two equal numbers, the two
    /// zeros included, keep the `EQUAL` stored first.
    fn compare_float(&mut self, st: &mut Fn2, prim: Scalar, a: u32, b: u32, dest: u32, w: u32) {
        let (tag, _, _) = prim_tag(prim);
        let word = |k: u32| st.scratch + (super::rtcall::RAW_WORD + k) * 8;
        let (raw, constant) = (word(0), word(1));
        let nan = if prim == Scalar::F32 {
            u64::from(f32::NAN.to_bits())
        } else {
            f64::NAN.to_bits()
        };
        let bin = |op: &str| key!["bin/", op, "/", tag, "/ff/f"];
        self.imm_to(constant, nan);
        self.imm_to(raw, EQUAL);
        // Each row's tests, all of which must hold, then the answer it stores.
        type Test<'t> = (&'t str, u32, u32);
        let rows: [(&[Test<'_>], u64); 5] = [
            (&[("lt", a, b)], LESS),
            (&[("gt", a, b)], GREATER),
            (&[("eq", b, constant)], LESS),
            (&[("eq", a, constant)], GREATER),
            (&[("eq", a, constant), ("eq", b, constant)], EQUAL),
        ];
        for (tests, value) in rows {
            let skip = st.label();
            for &(op, x, y) in tests {
                let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
                self.emit(
                    &bin(op),
                    &[
                        Lit::D.of(u64::from(scr)),
                        Lit::A.of(u64::from(x)),
                        Lit::B.of(u64::from(y)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                let brkey = self.arm_key(self.lib.known.br_f, Jump::T);
                self.emit(
                    brkey,
                    &[
                        Lit::A.of(u64::from(scr)),
                        Jump::T.to(V::Fall),
                        Jump::F.to(V::Blk(skip)),
                    ],
                );
            }
            self.imm_to(raw, value);
            let here = self.label_here();
            st.place(skip, here);
        }
        self.store_w(dest, raw, w);
    }

    /// `derivePrimHash.<T>` — `(U64, T) -> U64`, the accumulator then the
    /// value.
    ///
    /// `llvm/emit.rs::hash_prim` is the twin and the symbols are the same
    /// ones, because what a hash has to agree with is `runtime.js`'s: a `Char`
    /// is a one-character *string* on JavaScript, so an astral scalar is two
    /// mixes and the runtime owns that, and a `Float` hashes through the double
    /// it widens to.
    fn hash_prim(&mut self, st: &mut Fn2, prim: Prim, acc: u32, v: u32, dest: u32) {
        use crate::compiler::semantics::types::Prim as P;
        let (a, w) = (Src::Word(acc), Src::Word(v));
        let (w8, w16) = (Src::Word(v + 8), Src::Word(v + 16));
        match prim {
            P::Str | P::Template => {
                self.c_call(runtime::HASH_STR, st, &[a, w, w8, w16], &[], dest, "i")
            }
            P::Char => self.c_call(runtime::HASH_CHAR, st, &[a, w], &[], dest, "i"),
            P::F32 | P::F64 => {
                let wide = if prim == P::F32 {
                    let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
                    self.emit(
                        "cvt/f322f",
                        &[
                            Lit::D.of(u64::from(scr)),
                            Lit::A.of(u64::from(v)),
                            Jump::Cont.to(V::Fall),
                        ],
                    );
                    scr
                } else {
                    v
                };
                self.c_call(runtime::HASH_F64, st, &[a], &[Src::Word(wide)], dest, "i");
            }
            P::I128 => self.c_call(runtime::HASH_I128, st, &[a, w, w8], &[], dest, "i"),
            P::U128 => self.c_call(runtime::HASH_U128, st, &[a, w, w8], &[], dest, "i"),
            P::I64 => self.c_call(runtime::HASH_I64, st, &[a, w], &[], dest, "i"),
            P::U64 => self.c_call(runtime::HASH_U64, st, &[a, w], &[], dest, "i"),
            // A slot holds a narrow integer zero-extended, and JavaScript
            // mixes a negative one's sign bits too (`ToUint32`).
            P::I8 | P::I16 => {
                let bits = if prim == P::I8 { 8 } else { 16 };
                let scr = st.scratch + super::rtcall::SPARE_WORD * 8;
                let at = self.widen(v, scr, bits, true);
                self.c_call(runtime::MIX, st, &[a, Src::Word(at)], &[], dest, "i");
            }
            _ => self.c_call(runtime::MIX, st, &[a, w], &[], dest, "i"),
        }
    }

    /// One numeric conversion, between two types a frame slot can hold.
    ///
    /// Integer to integer is the interesting case and it is two steps: widen
    /// the *source* if it is signed, because a slot holds it zero-extended and
    /// the bits above its own width are zero rather than its sign; then narrow
    /// to the target, which is the same zero-extension at the new width. A
    /// 128-bit type on either side has stencils of its own, because it is two
    /// words rather than one.
    fn convert(&mut self, st: &Fn2, from: Scalar, to: Scalar, src: u32, dest: u32) {
        let (ftag, fw, fsigned) = prim_tag(from);
        let (ttag, tw, _) = prim_tag(to);
        // The sixteen-byte types, first, because everything below assumes a
        // value that fits one frame word.
        if fw == 128 || tw == 128 {
            if fw == 128 && tw == 128 {
                self.mv(dest, src, 16);
                return;
            }
            if tw == 128 {
                if from.is_float() {
                    let wide = self.as_f64(st, from, src);
                    self.cvt(&key!["cvt/to/", ttag, "/f"], dest, wide);
                    return;
                }
                let wide = st.scratch + super::rtcall::SPARE_WORD * 8;
                let at = self.widen(src, wide, fw, fsigned);
                self.emit(
                    &key!["cvt/to/", ttag, "/", if fsigned { "i" } else { "u" }],
                    &[
                        Lit::D.of(u64::from(dest)),
                        Lit::A.of(u64::from(at)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
                return;
            }
            let key = match to {
                Scalar::F32 => key!["cvt/from/", ftag, "/f32"],
                Scalar::F64 => key!["cvt/from/", ftag, "/f"],
                _ => key!["cvt/from/", ftag, "/", tw],
            };
            self.emit(
                &key,
                &[
                    Lit::D.of(u64::from(dest)),
                    Lit::A.of(u64::from(src)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return;
        }
        match (from.is_float(), to.is_float()) {
            (true, true) => {
                let key = if to == Scalar::F32 {
                    "cvt/f2f32"
                } else {
                    "cvt/f322f"
                };
                if from == to {
                    self.mv(dest, src, 8);
                    return;
                }
                self.emit(
                    key,
                    &[
                        Lit::D.of(u64::from(dest)),
                        Lit::A.of(u64::from(src)),
                        Jump::Cont.to(V::Fall),
                    ],
                );
            }
            (false, true) => {
                let wide = st.scratch + super::rtcall::SPARE_WORD * 8;
                let at = self.widen(src, wide, fw, fsigned);
                let key = match (fsigned, to == Scalar::F32) {
                    (true, true) => "cvt/i2f32",
                    (true, false) => "cvt/i2f",
                    (false, true) => "cvt/u2f32",
                    (false, false) => "cvt/u2f",
                };
                self.cvt(key, dest, at);
            }
            // Float to integer truncates toward zero and keeps the low bits,
            // with `NaN` and the infinities at zero — `sources.rs`'s `cvt/f2i`,
            // and `llvm/emit.rs::float_to_int` on the other backend.
            //
            // **Signed, whatever the target is.** This arm is the *wrapping*
            // family's and a checked conversion's `.Ok` both, and the wrapping
            // one takes the low bits of a two's-complement truncation: JavaScript
            // reads `(-1.5).wrapToU8()` as `asUintN(8, -1n)`, which is `255`, and
            // a truncation toward zero followed by the target's own width is that
            // number. `convert_checked` is the one caller that wants the other
            // direction — a `U64` above `2^63` — and it emits its own conversion
            // for that reason.
            (true, false) => {
                let wide = self.as_f64(st, from, src);
                let raw = st.scratch + super::rtcall::RAW_WORD * 8 + 8;
                self.cvt("cvt/f2i", raw, wide);
                self.narrow(raw, dest, tw);
            }
            (false, false) => {
                let wide = st.scratch + super::rtcall::SPARE_WORD * 8;
                let at = self.widen(src, wide, fw, fsigned);
                // An unsigned widening's word is already zero-extended, so it
                // is a copy, and none where it is read in place
                // (`Jit::word_of`).
                if tw >= 64 || (at == src && fw <= tw) {
                    self.mv(dest, at, 8);
                } else {
                    self.emit(
                        &key!["zext/", tw],
                        &[
                            Lit::D.of(u64::from(dest)),
                            Lit::A.of(u64::from(at)),
                            Jump::Cont.to(V::Fall),
                        ],
                    );
                }
            }
        }
    }

    /// A source value as a whole sixty-four-bit word, sign-extended where its
    /// type is signed. Answers where the widened value is, which is the source
    /// itself when nothing had to be done.
    fn widen(&mut self, src: u32, scratch: u32, bits: u32, signed: bool) -> u32 {
        if !signed || bits >= 64 {
            return src;
        }
        self.emit(
            &key!["sext/", bits],
            &[
                Lit::D.of(u64::from(scratch)),
                Lit::A.of(u64::from(src)),
                Jump::Cont.to(V::Fall),
            ],
        );
        scratch
    }

    /// The tag width of a function's first result, where that result is an
    /// enum. `None` covers both "not an aggregate" and "an aggregate that is
    /// not an enum", which is what the caller declines on either way.
    fn ret_tag(&mut self, prog: &ir::Program, fi: FuncIdx) -> Option<u32> {
        match prog.funcs.get(fi).sig.ret {
            ir::Type::Agg(id) => self.tag_width(prog, id.id()),
            _ => None,
        }
    }

    /// The tag width of an enum destination, or `None` when it is not one.
    fn tag_width(&mut self, prog: &ir::Program, id: ir::TypeId) -> Option<u32> {
        match &self.layout_id_shared(prog, id).repr {
            Repr::Enum {
                repr: EnumRepr::Bare { tag },
                ..
            }
            | Repr::Enum {
                repr: EnumRepr::Tagged { tag, .. },
                ..
            } => Some(tag.size()),
            _ => None,
        }
    }

    /// `core/bits`, open-coded, for the `Body::Runtime` function
    /// `middle::lower` leaves.
    ///
    /// Every one is a single machine instruction behind a range check, which is
    /// why none is a runtime call. The check is the whole of what is not the
    /// instruction: `$shiftCount` aborts on a count that is negative or at or
    /// beyond the operand's width, and `cli/tests/crash/shift_*` pins the
    /// message — so every count the build cannot see is checked, and the abort
    /// is the runtime's shared one. A machine shift *masks* the count instead, which is a
    /// different answer rather than an undefined one and would be silently
    /// wrong.
    #[allow(
        clippy::too_many_arguments,
        reason = "the stem, width and count are the route, and the rest are \
                  the frame offsets the sequence reads and writes"
    )]
    pub(crate) fn bits_at(
        &mut self,
        st: &mut Fn2,
        stem: &str,
        width: u32,
        counted: bool,
        d: u32,
        (a, lit): (u32, Option<u64>),
        (count, below, n): (u32, Option<u64>, Option<u64>),
    ) {
        // The one-operand family: three counts and the byte reversal, none of
        // which takes a shift count and so none of which needs the range check.
        if !counted {
            // `sources.rs` generates every width `core/bits` declares.
            let k = key!["bits/", stem, "/", width];
            self.emit(
                &k,
                &[
                    Lit::D.of(u64::from(d)),
                    Lit::A.of(u64::from(a)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return;
        }
        // A literal count is inside the width, or the count of a rotate.
        if let Some(n) = n {
            self.emit(
                &key!["bits/", stem, "/", width, "/n"],
                &[
                    Lit::D.of(u64::from(d)),
                    Lit::A.of(u64::from(a)),
                    Word::K.lit(n),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return;
        }
        // A rotate's stencil masks its count, which is the count modulo the
        // width, so every count has an answer and only a shift is checked.
        if !stem.starts_with("rotate") {
            self.shift_count_check(st, count, width, below);
        }
        if let Some(k) = lit {
            self.emit(
                &key!["bits/", stem, "/", width, "/k"],
                &[
                    Lit::D.of(u64::from(d)),
                    Word::K.lit(k),
                    Lit::B.of(u64::from(count)),
                    Jump::Cont.to(V::Fall),
                ],
            );
            return;
        }
        let key2 = key!["bits/", stem, "/", width];
        self.emit(
            &key2,
            &[
                Lit::D.of(u64::from(d)),
                Lit::A.of(u64::from(a)),
                Lit::B.of(u64::from(count)),
                Jump::Cont.to(V::Fall),
            ],
        );
    }

    /// `$shiftCount`'s range check: negative, or at or beyond the operand's
    /// width, aborts through the runtime's shared message.
    ///
    /// The count arrives as an `Int` — sixty-four bits — whatever the operand's
    /// width is, so the check is at sixty-four bits and the shift takes the
    /// value unchanged.
    ///
    /// A count known to be in range has nothing to check: `below` is a bound
    /// the count's word is under, when the build knows one ([`Jit::bound_of`]),
    /// and a negative count reads as a word past any width. Any other count is
    /// one fused compare and branch, falling into the abort.
    fn shift_count_check(&mut self, st: &mut Fn2, count: u32, width: u32, below: Option<u64>) {
        if below.is_some_and(|b| b <= u64::from(width)) {
            return;
        }
        let ok = st.label();
        let key = self.arm_key(self.lib.known.lt_u64_fi, Jump::F);
        self.emit(
            key,
            &[
                Lit::A.of(u64::from(count)),
                Word::K.lit(u64::from(width)),
                Jump::T.to(V::Blk(ok)),
                Jump::F.to(V::Fall),
            ],
        );
        self.c_call(runtime::ABORT_SHIFT, st, &[], &[], 0, "v");
        let here = self.label_here();
        st.place(ok, here);
    }
}

/// The bit pattern of a type's lowest or highest value, at the width a frame
/// slot holds it in.
///
/// The pattern, not the number: `u64::MAX` is not an `i64`, and a slot holds an
/// integer zero-extended at its own width. A float's bounds are its largest
/// finite magnitude, signed, and an `F32` is its own thirty-two bits.
pub(crate) fn bound_pattern(num: Num, low: bool) -> u128 {
    match num {
        Num::Int(int) => int_pattern(int, low),
        Num::F32 if low => u128::from((-f32::MAX).to_bits()),
        Num::F32 => u128::from(f32::MAX.to_bits()),
        Num::F64 if low => u128::from(f64::MIN.to_bits()),
        Num::F64 => u128::from(f64::MAX.to_bits()),
    }
}

/// [`bound_pattern`] for an integer.
fn int_pattern(int: IntPrim, low: bool) -> u128 {
    let (lo, hi) = int.range();
    let bits = int.bits();
    let pattern = if low { lo as u128 } else { hi };
    if bits >= 128 {
        return pattern;
    }
    let mask = if bits == 64 {
        u128::from(u64::MAX)
    } else {
        (1u128 << bits) - 1
    };
    pattern & mask
}

/// Which intrinsic keys this backend has a body for, asked ahead of emission.
///
/// `Backend::missing_intrinsics` is the *up-front* answer, so this is
/// deliberately the set of keys `Lower::intrinsic` and `Lower::runtime_body`
/// dispatch on, and not a claim that every program using one compiles: a shape
/// they decline — an argument list wider than a `crt` stencil, an element that
/// needs retain glue — is refused during emission with a sentence naming it.
/// The two answers are different questions and this is the cheaper one.
pub fn implemented(key: &str) -> bool {
    super::runtime::entry(key).is_some() || open_coded_key(key) || native_body(key)
}

/// The keys that are instructions rather than calls.
fn open_coded_key(key: &str) -> bool {
    matches!(
        key,
        "list.length"
            | "list.empty"
            | "str.concat"
            | "str.concatRoom"
            | "host_testing.alloc"
            | "host_testing.TestAllocator.allocate"
            | "str.length"
            | "str.format"
            | "str.equal"
            | "str.compare"
            | "str.show"
            | "testing_assert.report"
            | "testing_assert.reportShown"
            | "testing_assert.failWith"
            | "testing_assert.failExpected"
            | "testing_assert.failExpectedShown"
            // `core/alloc`'s copy-out: a move and the per-type copy glue, so
            // it is emitted into its own generated body and reaches no runtime
            // table row (G5, `glue.rs`'s `Helper::Walk`).
            | "alloc.copyOut"
    )
}

/// The other arm of a two-target stencil.
fn other_arm(j: Jump) -> Jump {
    match j {
        Jump::T => Jump::F,
        _ => Jump::T,
    }
}

/// Encodes an ARM64 unsigned-offset load (`ldrb`/`ldrh`/`ldr w`/`ldr x`) into
/// `x8`/`w8` from `[x0, #off]` for `w` in `{1, 2, 4, 8}`, when `off` fits the
/// scaled 12-bit immediate. `middle::layout` guarantees `off` is aligned to
/// `w`.
fn arm64_switch_load(off: u32, w: u32) -> Option<u32> {
    let shift = match w {
        1 => 0,
        2 => 1,
        4 => 2,
        8 => 3,
        _ => return None,
    };
    debug_assert_eq!(off & (w - 1), 0);
    let scaled = off >> shift;
    (scaled < 4096).then_some(((shift << 30) | 0x3940_0008) | (scaled << 10))
}

/// Plans a dense ARM64 jump table for a `Switch`: `(min_k, entries, default)`.
/// Declines when there are fewer than 5 cases, the keys are too sparse
/// (`span > 2 * cases.len()`), or `min_k` / `span` exceeds the 12-bit
/// immediate range. `middle::lower` guarantees `Switch` edges carry no
/// arguments and case keys are distinct.
#[expect(
    clippy::indexing_slicing,
    reason = "cases.len() >= 5 and idx = (*k - min_k) < span == entries.len()"
)]
fn switch_table_plan(
    cases: &[(u64, Target)],
    default: Option<&Target>,
) -> Option<(u64, Vec<ir::BlockId>, Option<ir::BlockId>)> {
    if cases.len() < 5 {
        return None;
    }
    debug_assert!(default.is_none_or(|t| t.args.is_empty()));
    debug_assert!(cases.iter().all(|(_, t)| t.args.is_empty()));
    let (mut min_k, mut max_k) = (u64::MAX, 0u64);
    for (k, _) in cases {
        min_k = min_k.min(*k);
        max_k = max_k.max(*k);
    }
    let span = max_k.saturating_sub(min_k).saturating_add(1);
    if (min_k >= 4096) | (span > ((cases.len() as u64) * 2).min(4096)) {
        return None;
    }
    let def = default.map(|t| t.block);
    let fallback = def.unwrap_or(cases[0].1.block);
    let mut entries = vec![fallback; span as usize];
    for (k, tgt) in cases {
        let idx = (*k - min_k) as usize;
        entries[idx] = tgt.block;
    }
    Some((min_k, entries, def))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm64_switch_load_encodes_widths_and_rejects_invalid() {
        assert_eq!(arm64_switch_load(16, 1), Some(0x3940_4008));
        assert_eq!(arm64_switch_load(16, 2), Some(0x7940_2008));
        assert_eq!(arm64_switch_load(16, 4), Some(0xb940_1008));
        assert_eq!(arm64_switch_load(16, 8), Some(0xf940_0808));
        assert_eq!(arm64_switch_load(16, 3), None);
        assert_eq!(arm64_switch_load(4096, 1), None);
        assert_eq!(arm64_switch_load(4096 * 8, 8), None);
    }

    #[test]
    fn switch_table_plan_handles_dense_sparse_offset_and_invalid_cases() {
        let mut code = ir::Code::new(&[ir::Type::I64]);
        let bs: Vec<ir::BlockId> = (0..7).map(|_| code.block(&[])).collect();
        let def_b = code.block(&[]);
        let mk = |keys: &[u64]| -> Vec<(u64, Target)> {
            keys.iter()
                .enumerate()
                .map(|(i, &k)| (k, Target::to(bs[i])))
                .collect()
        };

        // Too few cases.
        assert!(switch_table_plan(&mk(&[0, 1, 2, 3]), None).is_none());
        // Dense exhaustive starting at 0.
        let (min_k, entries, def) = switch_table_plan(&mk(&[0, 1, 2, 3, 4]), None).unwrap();
        assert_eq!((min_k, def), (0, None));
        assert_eq!(entries, bs[..5]);
        // Non-zero base with a gap filled by default.
        let def_t = Target::to(def_b);
        let (min_k, entries, def) =
            switch_table_plan(&mk(&[10, 11, 13, 14, 15]), Some(&def_t)).unwrap();
        assert_eq!((min_k, def), (10, Some(def_b)));
        assert_eq!(entries, vec![bs[0], bs[1], def_b, bs[2], bs[3], bs[4]]);
        // Too sparse (span 11 > 2 * 5).
        assert!(switch_table_plan(&mk(&[0, 1, 2, 3, 10]), Some(&def_t)).is_none());
        // Base >= 4096.
        assert!(switch_table_plan(&mk(&[4096, 4097, 4098, 4099, 4100]), None).is_none());
    }
}
