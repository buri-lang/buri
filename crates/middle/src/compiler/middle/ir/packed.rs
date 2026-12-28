//! One lowered function as a run of bytes, and a store that keeps many.
//!
//! A build that lowers several programs over the same `Tables` keeps what it
//! lowered of a function for the programs after it (`cli`'s `UnitMemo`). Kept
//! as live IR, each function was a few hundred small blocks that outlived the
//! program around them, and that pinned the allocator's pages. Kept here, a
//! function is one run of varints in a [`Store`]'s few large chunks.
//!
//! A packed function names its callees by symbol and its source types by
//! their place in the store's own table, so it unpacks into any program over
//! the same `Tables`, where function ids differ. What it unpacks to is the
//! function as lowering made it, with its own type list and key tables,
//! before the fold that makes them the program's.

use super::*;
use crate::compiler::backend::runtime_table::CScalar;
use crate::diagnostics::Invariant as _;

/// One function as [`pack`] wrote it: its bytes, and the source types and
/// enum heads those bytes name by place.
pub struct Packed {
    bytes: Vec<u8>,
    tys: Vec<Ty>,
    heads: Vec<EnumHead>,
}

/// One function as lowering made it, before the fold: its code, which names
/// its types by their ids in `types`; its own intrinsic and runtime keys; and
/// the calls a list loop makes to its step.
pub struct Unpacked {
    pub func: Func,
    pub types: Vec<Entry>,
    pub calls: Vec<Box<str>>,
    pub runtimes: Vec<Box<str>>,
    pub steps: Vec<ValueId>,
}

/// Writes `func` as lowering made it, against its own `types`, `calls` and
/// `runtimes`, with its `steps`. `symbol` names each function its code names.
///
/// Debug builds unpack what they wrote and check that writing that again
/// gives the same bytes.
pub fn pack<'s>(
    func: &Func,
    types: &TypeList,
    calls: &[Box<str>],
    runtimes: &[Box<str>],
    steps: &[ValueId],
    symbol: &dyn Fn(FuncIdx) -> &'s str,
) -> Packed {
    let (packed, callees) = write(func, types.entries(), calls, runtimes, steps, symbol);
    #[cfg(debug_assertions)]
    {
        let back = unpack(&packed.bytes, &packed.tys, &packed.heads, &|s| {
            callees
                .iter()
                .copied()
                .find(|&f| symbol(f) == s)
                .or_ice("a packed callee is one the code names")
        });
        let (again, _) = write(
            &back.func,
            back.types.into_iter(),
            &back.calls,
            &back.runtimes,
            &back.steps,
            symbol,
        );
        invariant_with(
            (&again.bytes, &again.tys, &again.heads) == (&packed.bytes, &packed.tys, &packed.heads),
            || format!("`{}` unpacks as it was packed", func.symbol),
        );
    }
    #[cfg(not(debug_assertions))]
    let _ = callees;
    packed
}

/// [`pack`], less its check, with the functions the code names in the order
/// it wrote them.
fn write<'s>(
    func: &Func,
    types: impl ExactSizeIterator<Item = Entry>,
    calls: &[Box<str>],
    runtimes: &[Box<str>],
    steps: &[ValueId],
    symbol: &dyn Fn(FuncIdx) -> &'s str,
) -> (Packed, Vec<FuncIdx>) {
    let mut w = Writer::default();
    let mut callees: Vec<FuncIdx> = Vec::new();
    if let Some(code) = func.code() {
        for inst in code.blocks.iter().flat_map(|b| &b.insts) {
            if let Inst::Call { func, .. } | Inst::MakeClosure { func, .. } = inst {
                if !w.callees.contains_key(func) {
                    w.callees.insert(*func, callees.len() as u32);
                    callees.push(*func);
                }
            }
        }
    }
    w.len(callees.len());
    for &f in &callees {
        w.str(symbol(f));
    }
    w.len(types.len());
    for entry in types {
        w.entry(entry);
    }
    w.func(func);
    w.strs(calls);
    w.strs(runtimes);
    w.values(steps);
    let packed = Packed {
        bytes: w.out,
        tys: w.tys,
        heads: w.heads,
    };
    (packed, callees)
}

/// The function `bytes` holds, written by [`pack`] against `tys` and
/// `heads`, in a program where `func` names the function each symbol does.
/// Its unit is 0.
pub fn unpack(
    bytes: &[u8],
    tys: &[Ty],
    heads: &[EnumHead],
    func: &dyn Fn(&str) -> FuncIdx,
) -> Unpacked {
    let mut r = Reader {
        buf: bytes,
        at: 0,
        tys,
        heads,
        aggs: Vec::new(),
        records: Vec::new(),
        enums: Vec::new(),
        lists: Vec::new(),
        callees: Vec::new(),
    };
    let n = r.len();
    r.callees = (0..n).map(|_| func(&r.str())).collect();
    let n = r.len();
    let types = (0..n).map(|_| r.entry()).collect();
    let func = r.func();
    let calls = r.strs();
    let runtimes = r.strs();
    let steps = r.values();
    Unpacked {
        func,
        types,
        calls,
        runtimes,
        steps,
    }
}

/// Where a [`Store`] keeps one function.
#[derive(Clone, Copy)]
pub struct At {
    chunk: u32,
    start: u32,
    len: u32,
}

/// A function taken out of a [`Store`], ready to [`unpack`]: its bytes, and
/// the source types and heads they name.
pub struct Restorable {
    bytes: Vec<u8>,
    tys: Vec<Ty>,
    heads: Vec<EnumHead>,
}

impl Restorable {
    /// [`unpack`]s it.
    pub fn unpack(&self, func: &dyn Fn(&str) -> FuncIdx) -> Unpacked {
        unpack(&self.bytes, &self.tys, &self.heads, func)
    }
}

/// Packed functions, in a few large chunks, with one table of the source
/// types and enum heads they name.
#[derive(Default)]
pub struct Store {
    chunks: Vec<Vec<u8>>,
    tys: Vec<Ty>,
    ty_at: HashMap<Ty, u32>,
    heads: Vec<EnumHead>,
    head_at: HashMap<EnumHead, u32>,
}

/// A [`Store`]'s chunk size: large enough that the allocator maps it on its
/// own, rather than on one of the pages it shares out.
const CHUNK: usize = 1 << 20;

impl Store {
    /// Keeps `packed`, and says where.
    pub fn put(&mut self, packed: Packed) -> At {
        let mut w = Writer::default();
        w.len(packed.tys.len());
        for ty in packed.tys {
            let next = self.tys.len() as u32;
            let at = *self.ty_at.entry(ty).or_insert(next);
            if at == next {
                self.tys.push(ty);
            }
            w.n(u64::from(at));
        }
        w.len(packed.heads.len());
        for head in packed.heads {
            let next = self.heads.len() as u32;
            let at = *self.head_at.entry(head).or_insert(next);
            if at == next {
                self.heads.push(head);
            }
            w.n(u64::from(at));
        }
        let len = w.out.len().wrapping_add(packed.bytes.len());
        let fits = self
            .chunks
            .last()
            .is_some_and(|c| c.capacity().wrapping_sub(c.len()) >= len);
        if !fits {
            self.chunks.push(Vec::with_capacity(len.max(CHUNK)));
        }
        let chunk = self.chunks.len().wrapping_sub(1);
        let to = self
            .chunks
            .last_mut()
            .or_ice("a store has a chunk to write to");
        let start = to.len();
        to.extend_from_slice(&w.out);
        to.extend_from_slice(&packed.bytes);
        At {
            chunk: chunk as u32,
            start: start as u32,
            len: len as u32,
        }
    }

    /// The function kept at `at`.
    #[expect(
        clippy::indexing_slicing,
        reason = "only `put` makes an `At`, for the bytes it wrote"
    )]
    pub fn get(&self, at: At) -> Restorable {
        let start = at.start as usize;
        let bytes = self
            .chunks
            .get(at.chunk as usize)
            .and_then(|chunk| {
                let (lo, hi) =
                    buri_kernel::rc_opt::packed_take_span(start, at.len as usize, chunk.len())?;
                chunk.get(lo..hi)
            })
            .unwrap_or(&[]);
        let mut r = Reader {
            buf: bytes,
            at: 0,
            tys: &[],
            heads: &[],
            aggs: Vec::new(),
            records: Vec::new(),
            enums: Vec::new(),
            lists: Vec::new(),
            callees: Vec::new(),
        };
        let n = r.len();
        let tys = (0..n).map(|_| self.tys[r.len()]).collect();
        let n = r.len();
        let heads = (0..n).map(|_| self.heads[r.len()]).collect();
        Restorable {
            bytes: bytes[r.at..].to_vec(),
            tys,
            heads,
        }
    }

    /// The bytes it holds, chunks' spare room included.
    pub fn bytes(&self) -> usize {
        self.chunks.iter().map(Vec::capacity).sum()
    }
}

/// The register shapes, in the order their codes count.
const SCALAR_TYPES: [Type; 10] = [
    Type::I1,
    Type::I8,
    Type::I16,
    Type::I32,
    Type::I64,
    Type::I128,
    Type::F32,
    Type::F64,
    Type::Ptr,
    Type::Unit,
];

/// The constants with no payload, in the order their codes count.
const BARE: [Const; 3] = [Const::Unit, Const::Null, Const::Undef];

/// Each field-less enum below, in declaration order, which is the order
/// `as u8` counts.
const PRIMS: [Prim; 16] = [
    Prim::Bool,
    Prim::I8,
    Prim::I16,
    Prim::I32,
    Prim::I64,
    Prim::I128,
    Prim::U8,
    Prim::U16,
    Prim::U32,
    Prim::U64,
    Prim::U128,
    Prim::F32,
    Prim::F64,
    Prim::Char,
    Prim::Str,
    Prim::Template,
];
const SCALARS: [Scalar; 14] = [
    Scalar::Bool,
    Scalar::I8,
    Scalar::I16,
    Scalar::I32,
    Scalar::I64,
    Scalar::I128,
    Scalar::U8,
    Scalar::U16,
    Scalar::U32,
    Scalar::U64,
    Scalar::U128,
    Scalar::F32,
    Scalar::F64,
    Scalar::Char,
];
const UN_OPS: [UnOp; 4] = [UnOp::Neg, UnOp::Not, UnOp::BitNot, UnOp::FromBool];
const BIN_OPS: [BinOp; 19] = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::AddChecked,
    BinOp::SubChecked,
    BinOp::MulChecked,
    BinOp::Div,
    BinOp::Rem,
    BinOp::DivUnchecked,
    BinOp::RemUnchecked,
    BinOp::BitAnd,
    BinOp::BitOr,
    BinOp::BitXor,
    BinOp::Eq,
    BinOp::Ne,
    BinOp::Lt,
    BinOp::Le,
    BinOp::Gt,
    BinOp::Ge,
];
const PURITIES: [Purity; 3] = [Purity::Pure, Purity::Allocating, Purity::Effectful];
const C_SCALARS: [CScalar; 4] = [CScalar::U8, CScalar::U32, CScalar::U64, CScalar::F64];
const COMPUTE_ROWS: [ComputeRow; 4] = [
    ComputeRow::HeadlessMemo,
    ComputeRow::HeadlessWatch,
    ComputeRow::Reactive,
    ComputeRow::TasksChoose,
];
const WALK_ROWS: [WalkRow; 3] = [WalkRow::Mount, WalkRow::RebuildRegion, WalkRow::Reconcile];
const PRESS_ROWS: [PressRow; 9] = [
    PressRow::TimerStart,
    PressRow::HeadlessTimerStart,
    PressRow::Press,
    PressRow::Outside,
    PressRow::Follow,
    PressRow::Key,
    PressRow::Pick,
    PressRow::Pointer,
    PressRow::Edge,
];

/// What [`pack`] writes into: the bytes, and the source types, heads and
/// callees they name by place.
#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    tys: Vec<Ty>,
    ty_at: HashMap<Ty, u32>,
    heads: Vec<EnumHead>,
    callees: HashMap<FuncIdx, u32>,
}

impl Writer {
    /// A LEB128 varint.
    fn n(&mut self, v: u64) {
        let (buf, len) = buri_kernel::codecs::encode_leb128_u64(v);
        let _ = buf
            .get(..len)
            .map(|slice| self.out.extend_from_slice(slice));
    }

    fn len(&mut self, n: usize) {
        self.n(n as u64);
    }

    fn byte(&mut self, b: u8) {
        self.out.push(b);
    }

    fn flag(&mut self, b: bool) {
        self.out.push(u8::from(b));
    }

    fn str(&mut self, s: &str) {
        self.len(s.len());
        self.out.extend_from_slice(s.as_bytes());
    }

    fn strs(&mut self, ss: &[Box<str>]) {
        self.len(ss.len());
        for s in ss {
            self.str(s);
        }
    }

    fn value(&mut self, v: ValueId) {
        self.n(u64::from(v.0));
    }

    fn values(&mut self, vs: &[ValueId]) {
        self.len(vs.len());
        for &v in vs {
            self.value(v);
        }
    }

    fn ty(&mut self, ty: Ty) {
        let next = self.tys.len() as u32;
        let at = *self.ty_at.entry(ty).or_insert(next);
        if at == next {
            self.tys.push(ty);
        }
        self.n(u64::from(at));
    }

    fn tys(&mut self, tys: &[Ty]) {
        for &ty in tys {
            self.ty(ty);
        }
    }

    /// A type list holds each enum once, so each head is new.
    fn head(&mut self, head: EnumHead) {
        self.len(self.heads.len());
        self.heads.push(head);
    }

    fn entry(&mut self, entry: Entry) {
        match entry {
            Entry::Record(ty) => {
                self.byte(0);
                self.ty(ty);
            }
            Entry::Enum(head) => {
                self.byte(1);
                self.head(head);
            }
            Entry::List(elem) => {
                self.byte(2);
                self.ty(elem);
            }
            Entry::Fn(ty) => {
                self.byte(3);
                self.ty(ty);
            }
        }
    }

    /// A [`Type`]: a register shape's place in [`SCALAR_TYPES`], or past them,
    /// an aggregate's id.
    fn typ(&mut self, t: Type) {
        let n = match t {
            Type::Agg(agg) => (SCALAR_TYPES.len() as u64).wrapping_add(u64::from(agg.id().0)),
            t => SCALAR_TYPES.iter().position(|&s| s == t).unwrap_or(0) as u64,
        };
        self.n(n);
    }

    /// A record, enum or list type, by its row.
    fn row(&mut self, row: u32) {
        self.n(u64::from(row));
    }

    fn func_ref(&mut self, f: FuncIdx) {
        let at = self.callees.get(&f).copied().unwrap_or(0);
        self.n(u64::from(at));
    }

    fn site(&mut self, site: Site) {
        // `Site::NONE` wraps to 0.
        self.n(u64::from(site.0.wrapping_add(1)));
    }

    fn span(&mut self, span: Span) {
        self.n(u64::from(span.file.0));
        self.n(u64::from(span.start));
        self.n(u64::from(span.end));
    }

    fn passing(&mut self, p: Passing) {
        match p {
            Passing::Own => self.n(0),
            Passing::Borrow(agg) => self.n(1 + u64::from(agg.id().0)),
        }
    }

    fn func(&mut self, func: &Func) {
        let Func {
            symbol,
            debug_name,
            sig: Signature { params, ret },
            facts:
                Facts {
                    params: passing,
                    purity,
                    can_abort,
                    lends,
                },
            env,
            unit: _,
            body,
            span,
        } = func;
        self.str(symbol);
        self.str(debug_name);
        self.len(params.len());
        for &p in params {
            self.typ(p);
        }
        self.typ(*ret);
        self.len(passing.len());
        for &p in passing {
            self.passing(p);
        }
        self.byte(*purity as u8);
        self.flag(*can_abort);
        self.flag(*lends);
        self.flag(*env);
        self.span(*span);
        match body {
            Body::Runtime(Runtime { key, answer }) => {
                self.byte(0);
                self.n(u64::from(key.0));
                self.answer(*answer);
            }
            Body::Code(code) => {
                self.byte(1);
                self.code(code);
            }
        }
    }

    fn code(&mut self, code: &Code) {
        let Code {
            blocks,
            values,
            sites,
        } = code;
        self.len(values.len());
        for &t in values {
            self.typ(t);
        }
        self.strs(sites);
        self.len(blocks.len());
        for Block {
            params,
            insts,
            term,
        } in blocks
        {
            self.values(params);
            self.len(insts.len());
            for inst in insts {
                self.inst(inst);
            }
            self.term(term);
        }
    }

    fn target(&mut self, t: &Target) {
        self.n(u64::from(t.block.0));
        self.values(&t.args);
    }

    fn term(&mut self, term: &Term) {
        match term {
            Term::Jump(t) => {
                self.byte(0);
                self.target(t);
            }
            Term::Branch { cond, then, else_ } => {
                self.byte(1);
                self.value(*cond);
                self.target(then);
                self.target(else_);
            }
            Term::Switch { on, cases, default } => {
                self.byte(2);
                self.value(*on);
                self.len(cases.len());
                for (n, t) in cases {
                    self.n(*n);
                    self.target(t);
                }
                self.flag(default.is_some());
                if let Some(t) = default {
                    self.target(t);
                }
            }
            Term::Return(v) => {
                self.byte(3);
                self.value(*v);
            }
            Term::Unreachable => self.byte(4),
        }
    }

    fn answer(&mut self, a: Answer) {
        match a {
            Answer::Void => self.byte(0),
            Answer::Scalar(c) => {
                self.byte(1);
                self.byte(c as u8);
            }
            Answer::NoReturn => self.byte(2),
            Answer::Bool => self.byte(3),
            Answer::Order(e) => {
                self.byte(4);
                self.row(e.row);
            }
            Answer::Out => self.byte(5),
            Answer::Sum(e) => {
                self.byte(6);
                self.row(e.row);
            }
            Answer::Res(r) => {
                self.byte(7);
                self.row(r.0.row);
            }
            Answer::ResMsg(r) => {
                self.byte(8);
                self.row(r.0.row);
            }
            Answer::Inline(e) => {
                self.byte(9);
                self.flag(e.is_some());
                if let Some(e) = e {
                    self.row(e.row);
                }
            }
            Answer::InlineRes(r) => {
                self.byte(10);
                self.row(r.0.row);
            }
        }
    }

    fn konst(&mut self, c: &Const) {
        match c {
            bare @ (Const::Unit | Const::Null | Const::Undef) => {
                self.byte(0);
                self.byte(BARE.iter().position(|b| b == bare).unwrap_or(0) as u8);
            }
            Const::Bool(b) => {
                self.byte(1);
                self.flag(*b);
            }
            Const::Int { bits, negative } => {
                self.byte(2);
                let v = bits.get();
                self.n(v as u64);
                self.n((v >> 64) as u64);
                self.flag(*negative);
            }
            Const::Float(f) => {
                self.byte(3);
                self.out.extend_from_slice(&f.to_bits().to_le_bytes());
            }
            Const::Str(s) => {
                self.byte(4);
                self.str(s);
            }
            Const::Char(c) => {
                self.byte(5);
                self.n(u64::from(u32::from(*c)));
            }
        }
    }

    fn inst(&mut self, inst: &Inst) {
        match inst {
            Inst::Const { dest, value } => {
                self.byte(0);
                self.value(*dest);
                self.konst(value);
            }
            Inst::Unary {
                dest,
                op,
                prim,
                arg,
                site,
            } => {
                self.byte(1);
                self.value(*dest);
                self.byte(*op as u8);
                self.byte(*prim as u8);
                self.value(*arg);
                self.site(*site);
            }
            Inst::Binary {
                dest,
                op,
                prim,
                lhs,
                rhs,
                site,
            } => {
                self.byte(2);
                self.value(*dest);
                self.byte(*op as u8);
                self.byte(*prim as u8);
                self.value(*lhs);
                self.value(*rhs);
                self.site(*site);
            }
            Inst::MakeStruct { dest, ty, fields } => {
                self.byte(3);
                self.value(*dest);
                self.row(ty.row);
                self.values(fields);
            }
            Inst::MakeEnum {
                dest,
                ty,
                variant,
                fields,
            } => {
                self.byte(4);
                self.value(*dest);
                self.row(ty.row);
                self.len(variant.index());
                self.values(fields);
            }
            Inst::MakeArray { dest, ty, elems } => {
                self.byte(5);
                self.value(*dest);
                self.row(ty.row);
                self.values(elems);
            }
            Inst::MakeClosure { dest, func, env } => {
                self.byte(6);
                self.value(*dest);
                self.func_ref(*func);
                self.flag(env.is_some());
                if let Some(Env { value, ty }) = env {
                    self.value(*value);
                    self.row(ty.row);
                }
            }
            Inst::GetField {
                dest,
                agg,
                ty,
                field,
            } => {
                self.byte(7);
                self.value(*dest);
                self.value(*agg);
                self.row(ty.row);
                self.len(field.index());
            }
            Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                self.byte(8);
                self.value(*dest);
                self.value(*agg);
                self.row(ty.row);
                self.len(variant.index());
                self.len(field.index());
            }
            Inst::Unbox {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                self.byte(25);
                self.value(*dest);
                self.value(*agg);
                self.row(ty.row);
                self.len(variant.index());
                self.len(field.index());
            }
            Inst::GetTag { dest, agg, ty } => {
                self.byte(9);
                self.value(*dest);
                self.value(*agg);
                self.row(ty.row);
            }
            Inst::ArrayLen { dest, array } => {
                self.byte(10);
                self.value(*dest);
                self.value(*array);
            }
            Inst::ArrayGet {
                dest,
                array,
                ty,
                index,
            } => {
                self.byte(11);
                self.value(*dest);
                self.value(*array);
                self.row(ty.row);
                self.value(*index);
            }
            Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned,
            } => {
                self.byte(12);
                self.value(*dest);
                self.value(*array);
                self.row(ty.row);
                self.value(*from);
                self.flag(*owned);
            }
            Inst::ArrayAlloc {
                dest,
                ty,
                len,
                partial,
            } => {
                self.byte(13);
                self.value(*dest);
                self.row(ty.row);
                self.value(*len);
                self.flag(*partial);
            }
            Inst::ArraySet {
                array,
                ty,
                index,
                value,
            } => {
                self.byte(14);
                self.value(*array);
                self.row(ty.row);
                self.value(*index);
                self.value(*value);
            }
            Inst::ArrayPrefix {
                dest,
                array,
                ty,
                len,
            } => {
                self.byte(15);
                self.value(*dest);
                self.value(*array);
                self.row(ty.row);
                self.value(*len);
            }
            Inst::Call { dest, func, args } => {
                self.byte(16);
                self.value(*dest);
                self.func_ref(*func);
                self.values(args);
            }
            Inst::CallIndirect { dest, callee, args } => {
                self.byte(17);
                self.value(*dest);
                self.value(*callee);
                self.values(args);
            }
            Inst::CallIntrinsic {
                dest,
                key,
                answer,
                args,
            } => {
                self.byte(18);
                self.value(*dest);
                self.n(u64::from(key.0));
                self.answer(*answer);
                self.values(args);
            }
            Inst::Parallel(p) => {
                let Parallel {
                    dest,
                    tasks,
                    sched,
                    ctx,
                    items,
                    step,
                    params,
                    ret,
                    answer,
                } = &**p;
                self.byte(19);
                self.value(*dest);
                self.byte(*tasks as u8);
                self.values(&[*sched, *ctx, *items, *step]);
                self.tys(params);
                self.ty(*ret);
                self.answer(*answer);
            }
            Inst::Handover(h) => {
                let Handover {
                    dest,
                    args,
                    closure,
                    ty,
                    ret,
                    kept,
                    answer,
                } = &**h;
                self.byte(20);
                self.value(*dest);
                self.values(args);
                self.value(*closure);
                self.ty(*ty);
                self.ty(*ret);
                match kept {
                    Kept::Compute(row, tys) => {
                        self.byte(0);
                        self.byte(*row as u8);
                        self.tys(tys);
                    }
                    Kept::Walk(row, tys) => {
                        self.byte(1);
                        self.byte(*row as u8);
                        self.tys(tys);
                    }
                    Kept::Press(row, tys) => {
                        self.byte(2);
                        self.byte(*row as u8);
                        self.tys(tys);
                    }
                }
                self.answer(*answer);
            }
            Inst::ShowPrim {
                dest,
                prim,
                value,
                slot,
            } => {
                self.byte(21);
                self.value(*dest);
                self.byte(*prim as u8);
                self.value(*value);
                self.n(slot.map_or(0, |s| u64::from(s) + 1));
            }
            Inst::IncRef { value } => {
                self.byte(22);
                self.value(*value);
            }
            Inst::DecRef { value } => {
                self.byte(23);
                self.value(*value);
            }
            Inst::Abort { message } => {
                self.byte(24);
                self.str(message);
            }
        }
    }
}

/// What [`unpack`] reads from: the bytes, the types and heads they name by
/// place, and as the function's own type list is read, each of its entries
/// by id and by row, and each callee by place.
struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
    tys: &'a [Ty],
    heads: &'a [EnumHead],
    aggs: Vec<Agg>,
    records: Vec<RecTy>,
    enums: Vec<EnumTy>,
    lists: Vec<ListTy>,
    callees: Vec<FuncIdx>,
}

#[expect(
    clippy::indexing_slicing,
    reason = "the bytes are what `pack` wrote, each place one it wrote a row for"
)]
impl Reader<'_> {
    fn n(&mut self) -> u64 {
        let (v, next) = buri_kernel::codecs::decode_leb128_u64(self.buf, self.at)
            .unwrap_or((0, self.buf.len()));
        self.at = next;
        v
    }

    fn u32(&mut self) -> u32 {
        self.n() as u32
    }

    fn len(&mut self) -> usize {
        self.n() as usize
    }

    fn take(&mut self, len: usize) -> &[u8] {
        match buri_kernel::rc_opt::packed_take_span(self.at, len, self.buf.len()) {
            Some((start, next)) => {
                self.at = next;
                self.buf.get(start..next).unwrap_or(&[])
            }
            None => {
                self.at = self.buf.len();
                &[]
            }
        }
    }

    fn byte(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    fn flag(&mut self) -> bool {
        self.byte() != 0
    }

    fn str(&mut self) -> String {
        let n = self.len();
        String::from_utf8_lossy(self.take(n)).into_owned()
    }

    fn strs(&mut self) -> Vec<Box<str>> {
        let n = self.len();
        (0..n).map(|_| self.str().into_boxed_str()).collect()
    }

    fn value(&mut self) -> ValueId {
        ValueId(self.u32())
    }

    fn values(&mut self) -> Vec<ValueId> {
        let n = self.len();
        (0..n).map(|_| self.value()).collect()
    }

    fn ty(&mut self) -> Ty {
        {
            let at = self.len();
            self.tys[at]
        }
    }

    fn tys<const N: usize>(&mut self) -> [Ty; N] {
        std::array::from_fn(|_| self.ty())
    }

    fn entry(&mut self) -> Entry {
        let id = TypeId::at(self.aggs.len());
        let (entry, agg) = match self.byte() {
            0 => {
                let ty = self.ty();
                let r = RecTy {
                    id,
                    row: next_row(&self.records),
                };
                self.records.push(r);
                (Entry::Record(ty), Agg::Record(r))
            }
            1 => {
                let head = {
                    let at = self.len();
                    self.heads[at]
                };
                let e = EnumTy {
                    id,
                    row: next_row(&self.enums),
                };
                self.enums.push(e);
                (Entry::Enum(head), Agg::Enum(e))
            }
            2 => {
                let elem = self.ty();
                let l = ListTy {
                    id,
                    row: next_row(&self.lists),
                };
                self.lists.push(l);
                (Entry::List(elem), Agg::List(l))
            }
            _ => (Entry::Fn(self.ty()), Agg::Fn(FnTy(id))),
        };
        self.aggs.push(agg);
        entry
    }

    fn typ(&mut self) -> Type {
        let n = self.len();
        match n.checked_sub(SCALAR_TYPES.len()) {
            Some(id) => Type::Agg(self.aggs[id]),
            None => SCALAR_TYPES[n],
        }
    }

    fn rec(&mut self) -> RecTy {
        {
            let at = self.len();
            self.records[at]
        }
    }

    fn enum_ty(&mut self) -> EnumTy {
        {
            let at = self.len();
            self.enums[at]
        }
    }

    fn list(&mut self) -> ListTy {
        {
            let at = self.len();
            self.lists[at]
        }
    }

    fn res(&mut self) -> ResTy {
        ResTy(self.enum_ty())
    }

    fn func_ref(&mut self) -> FuncIdx {
        {
            let at = self.len();
            self.callees[at]
        }
    }

    fn site(&mut self) -> Site {
        Site(self.u32().wrapping_sub(1))
    }

    fn span(&mut self) -> Span {
        Span {
            file: crate::diagnostics::FileId(self.u32()),
            start: self.u32(),
            end: self.u32(),
        }
    }

    fn passing(&mut self) -> Passing {
        match self.len().checked_sub(1) {
            Some(id) => Passing::Borrow(self.aggs[id]),
            None => Passing::Own,
        }
    }

    fn variant(&mut self) -> VariantId {
        VariantId::declared(self.len())
    }

    fn field(&mut self) -> FieldId {
        FieldId::declared(self.len())
    }

    fn prim(&mut self) -> Prim {
        PRIMS[usize::from(self.byte())]
    }

    fn func(&mut self) -> Func {
        let symbol = self.str();
        let debug_name = self.str();
        let n = self.len();
        let params = (0..n).map(|_| self.typ()).collect();
        let ret = self.typ();
        let n = self.len();
        let passing = (0..n).map(|_| self.passing()).collect();
        let purity = PURITIES[usize::from(self.byte())];
        let can_abort = self.flag();
        let lends = self.flag();
        let env = self.flag();
        let span = self.span();
        let body = if self.byte() == 0 {
            Body::Runtime(Runtime {
                key: RuntimeId(self.u32()),
                answer: self.answer(),
            })
        } else {
            Body::Code(self.code())
        };
        Func {
            symbol,
            debug_name,
            sig: Signature { params, ret },
            facts: Facts {
                params: passing,
                purity,
                can_abort,
                lends,
            },
            env,
            unit: 0,
            body,
            span,
        }
    }

    fn code(&mut self) -> Code {
        let n = self.len();
        let values = (0..n).map(|_| self.typ()).collect();
        let sites = self.strs();
        let n = self.len();
        let blocks = (0..n)
            .map(|_| {
                let params = self.values();
                let n = self.len();
                let insts = (0..n).map(|_| self.inst()).collect();
                let term = self.term();
                Block {
                    params,
                    insts,
                    term,
                }
            })
            .collect();
        Code {
            blocks,
            values,
            sites,
        }
    }

    fn target(&mut self) -> Target {
        Target {
            block: BlockId(self.u32()),
            args: self.values(),
        }
    }

    fn term(&mut self) -> Term {
        match self.byte() {
            0 => Term::Jump(self.target()),
            1 => Term::Branch {
                cond: self.value(),
                then: self.target(),
                else_: self.target(),
            },
            2 => {
                let on = self.value();
                let n = self.len();
                let cases = (0..n).map(|_| (self.n(), self.target())).collect();
                let default = self.flag().then(|| self.target());
                Term::Switch { on, cases, default }
            }
            3 => Term::Return(self.value()),
            _ => Term::Unreachable,
        }
    }

    fn answer(&mut self) -> Answer {
        match self.byte() {
            0 => Answer::Void,
            1 => Answer::Scalar(C_SCALARS[usize::from(self.byte())]),
            2 => Answer::NoReturn,
            3 => Answer::Bool,
            4 => Answer::Order(self.enum_ty()),
            5 => Answer::Out,
            6 => Answer::Sum(self.enum_ty()),
            7 => Answer::Res(self.res()),
            8 => Answer::ResMsg(self.res()),
            9 => Answer::Inline(self.flag().then(|| self.enum_ty())),
            _ => Answer::InlineRes(self.res()),
        }
    }

    fn konst(&mut self) -> Const {
        match self.byte() {
            0 => BARE[usize::from(self.byte())].clone(),
            1 => Const::Bool(self.flag()),
            2 => {
                let low = u128::from(self.n());
                let high = u128::from(self.n());
                Const::Int {
                    bits: Magnitude::new(high << 64 | low),
                    negative: self.flag(),
                }
            }
            3 => {
                let bits: [u8; 8] = self.take(8).try_into().unwrap_or([0; 8]);
                Const::Float(f64::from_bits(u64::from_le_bytes(bits)))
            }
            4 => Const::Str(self.str().into_boxed_str()),
            _ => Const::Char(char::from_u32(self.u32()).unwrap_or_default()),
        }
    }

    fn inst(&mut self) -> Inst {
        match self.byte() {
            0 => Inst::Const {
                dest: self.value(),
                value: self.konst(),
            },
            1 => Inst::Unary {
                dest: self.value(),
                op: UN_OPS[usize::from(self.byte())],
                prim: SCALARS[usize::from(self.byte())],
                arg: self.value(),
                site: self.site(),
            },
            2 => Inst::Binary {
                dest: self.value(),
                op: BIN_OPS[usize::from(self.byte())],
                prim: self.prim(),
                lhs: self.value(),
                rhs: self.value(),
                site: self.site(),
            },
            3 => Inst::MakeStruct {
                dest: self.value(),
                ty: self.rec(),
                fields: self.values(),
            },
            4 => Inst::MakeEnum {
                dest: self.value(),
                ty: self.enum_ty(),
                variant: self.variant(),
                fields: self.values(),
            },
            5 => Inst::MakeArray {
                dest: self.value(),
                ty: self.list(),
                elems: self.values(),
            },
            6 => Inst::MakeClosure {
                dest: self.value(),
                func: self.func_ref(),
                env: self.flag().then(|| Env {
                    value: self.value(),
                    ty: self.rec(),
                }),
            },
            7 => Inst::GetField {
                dest: self.value(),
                agg: self.value(),
                ty: self.rec(),
                field: self.field(),
            },
            8 => Inst::GetPayload {
                dest: self.value(),
                agg: self.value(),
                ty: self.enum_ty(),
                variant: self.variant(),
                field: self.field(),
            },
            9 => Inst::GetTag {
                dest: self.value(),
                agg: self.value(),
                ty: self.enum_ty(),
            },
            10 => Inst::ArrayLen {
                dest: self.value(),
                array: self.value(),
            },
            11 => Inst::ArrayGet {
                dest: self.value(),
                array: self.value(),
                ty: self.list(),
                index: self.value(),
            },
            12 => Inst::ArraySlice {
                dest: self.value(),
                array: self.value(),
                ty: self.list(),
                from: self.value(),
                owned: self.flag(),
            },
            13 => Inst::ArrayAlloc {
                dest: self.value(),
                ty: self.list(),
                len: self.value(),
                partial: self.flag(),
            },
            14 => Inst::ArraySet {
                array: self.value(),
                ty: self.list(),
                index: self.value(),
                value: self.value(),
            },
            15 => Inst::ArrayPrefix {
                dest: self.value(),
                array: self.value(),
                ty: self.list(),
                len: self.value(),
            },
            16 => Inst::Call {
                dest: self.value(),
                func: self.func_ref(),
                args: self.values(),
            },
            17 => Inst::CallIndirect {
                dest: self.value(),
                callee: self.value(),
                args: self.values(),
            },
            18 => Inst::CallIntrinsic {
                dest: self.value(),
                key: IntrinsicId(self.u32()),
                answer: self.answer(),
                args: self.values().into_boxed_slice(),
            },
            19 => {
                let dest = self.value();
                let tasks = Tasks::ALL[usize::from(self.byte())];
                let [sched, ctx, items, step] = {
                    let vs = self.values();
                    [vs[0], vs[1], vs[2], vs[3]]
                };
                Inst::Parallel(Box::new(Parallel {
                    dest,
                    tasks,
                    sched,
                    ctx,
                    items,
                    step,
                    params: self.tys(),
                    ret: self.ty(),
                    answer: self.answer(),
                }))
            }
            20 => {
                let dest = self.value();
                let args = self.values().into_boxed_slice();
                let closure = self.value();
                let ty = self.ty();
                let ret = self.ty();
                let kept = match self.byte() {
                    0 => Kept::Compute(COMPUTE_ROWS[usize::from(self.byte())], self.tys()),
                    1 => Kept::Walk(WALK_ROWS[usize::from(self.byte())], self.tys()),
                    _ => Kept::Press(PRESS_ROWS[usize::from(self.byte())], self.tys()),
                };
                Inst::Handover(Box::new(Handover {
                    dest,
                    args,
                    closure,
                    ty,
                    ret,
                    kept,
                    answer: self.answer(),
                }))
            }
            21 => Inst::ShowPrim {
                dest: self.value(),
                prim: self.prim(),
                value: self.value(),
                slot: self.n().checked_sub(1).map(|s| s as u8),
            },
            22 => Inst::IncRef {
                value: self.value(),
            },
            23 => Inst::DecRef {
                value: self.value(),
            },
            25 => Inst::Unbox {
                dest: self.value(),
                agg: self.value(),
                ty: self.enum_ty(),
                variant: self.variant(),
                field: self.field(),
            },
            _ => Inst::Abort {
                message: self.str(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_take_handles_valid_and_truncated_spans_without_panicking() {
        let mut r = Reader {
            buf: &[3, b'a', b'b', b'c'],
            at: 0,
            tys: &[],
            heads: &[],
            aggs: Vec::new(),
            records: Vec::new(),
            enums: Vec::new(),
            lists: Vec::new(),
            callees: Vec::new(),
        };
        assert_eq!(r.str(), "abc");
        assert_eq!(r.at, 4);
        // Truncated reads return empty / zero safely without panicking.
        assert_eq!(r.byte(), 0);
        assert_eq!(r.take(8), &[] as &[u8]);
        assert_eq!(r.at, 4);
    }
}
