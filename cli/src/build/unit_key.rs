//! A unit's IR as the bytes its `codegen` key hashes.
//!
//! The key used to hash each function's text, rendered for a reader, and
//! rendering was most of what keying a unit cost: decimal numbers a digit
//! at a time, and every callee's symbol and every type's name spelled out at
//! each use. [`Keyer`] writes the same IR as a binary encoding instead, so the
//! key is read off the IR's structure and not off text made for a reader.
//!
//! # What it covers
//!
//! Everything an `ir::Func` holds but its span, which no backend reads:
//!
//! - its debug name, its unit's name and its symbol;
//! - its signature, its `Facts` and whether it takes an environment;
//! - a runtime body's key and answer;
//! - each block's parameters, instructions and terminator;
//! - the type of every value, not only of block parameters, so a constant's
//!   width is in the key;
//! - the places its aborts print.
//!
//! Each instruction and terminator is taken apart with every field named and
//! no `..`, so a field added to the IR fails to compile here until it's keyed.
//!
//! # How it stays a function of the content
//!
//! Nothing program-global is written. A callee is named by its symbol, an
//! aggregate type by its name, an intrinsic or runtime row by its key, and a
//! semantic type by `types::show`, as the text did. A `FuncIdx` or `TypeId`
//! moves when an unrelated declaration is added, so writing one would move the
//! key of every unit for no reason.
//!
//! A symbol or a type name is written in full the first time a unit names it,
//! and as its number in order of first use after that. That stays injective:
//! a reader of the bytes rebuilds the table as it goes. It depends only on the
//! unit's own content, so two programs that lower a unit alike write it alike.
//!
//! Every variable-length part is prefixed by its length, and every choice by a
//! tag, so no two different units write the same bytes.

use crate::compiler::middle::ir;
use crate::compiler::semantics::types::{self, FuncIdx, Tables, Ty};

/// What one worker keeps between units: the buffer, and the numbering of the
/// symbols and type names the current unit has written.
pub(super) struct Keyer<'p> {
    program: &'p ir::Program,
    tables: &'p Tables,
    pub(super) bytes: Vec<u8>,
    /// Which unit is being written, so a stale row in `funcs` or `types` reads
    /// as unnumbered without clearing either table between units.
    round: u32,
    /// By `FuncIdx`: the round a symbol was last numbered in, and its number.
    funcs: Vec<(u32, u32)>,
    /// The same, by `TypeId`.
    types: Vec<(u32, u32)>,
    next: u32,
    /// Every aggregate type the unit's functions name, once each, for the
    /// layout term.
    pub(super) named: Vec<ir::TypeId>,
    /// Every function and type written since it was last emptied, at each
    /// use, when it's kept: what a function's own bytes name, in full or by
    /// number ([`super::test_prints`]).
    pub(super) refs: Option<Vec<Ref>>,
}

/// A name the bytes hold, and where in `bytes` it's written.
#[derive(Clone, Copy)]
pub(super) struct Ref {
    pub(super) name: Name,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// A function's name or a type's.
#[derive(Clone, Copy)]
pub(super) enum Name {
    Func(FuncIdx),
    Type(ir::TypeId),
}

/// The tag before a name: written in full, or a number already given.
const FIRST: u8 = 0;
const AGAIN: u8 = 1;

impl<'p> Keyer<'p> {
    pub(super) fn new(program: &'p ir::Program, tables: &'p Tables) -> Self {
        Keyer {
            program,
            tables,
            bytes: Vec::new(),
            round: 0,
            funcs: Vec::new(),
            types: Vec::new(),
            next: 0,
            named: Vec::new(),
            refs: None,
        }
    }

    /// Starts a unit: an empty buffer, and nothing numbered.
    pub(super) fn begin(&mut self) {
        self.bytes.clear();
        self.named.clear();
        self.round = self.round.wrapping_add(1);
        self.next = 0;
    }

    pub(super) fn tag(&mut self, b: u8) {
        self.bytes.push(b);
    }

    /// `n` in seven-bit groups, low first, each but the last with its top
    /// bit set: one byte for most value numbers and lengths, and still a
    /// prefix code.
    fn number_of(&mut self, mut n: u64) {
        while n >= 0x80 {
            self.bytes.push((n as u8) | 0x80);
            n >>= 7;
        }
        self.bytes.push(n as u8);
    }

    fn u32(&mut self, n: u32) {
        self.number_of(u64::from(n));
    }

    pub(super) fn len(&mut self, n: usize) {
        self.number_of(n as u64);
    }

    pub(super) fn str(&mut self, s: &str) {
        self.len(s.len());
        self.bytes.extend_from_slice(s.as_bytes());
    }

    fn value(&mut self, v: ir::ValueId) {
        self.len(v.index());
    }

    fn values(&mut self, vs: &[ir::ValueId]) {
        self.len(vs.len());
        for v in vs {
            self.value(*v);
        }
    }

    /// A name's number in this unit, or `None` the first time, when it gets
    /// the next one.
    fn number(round: u32, next: &mut u32, rows: &mut Vec<(u32, u32)>, at: usize) -> Option<u32> {
        if rows.len() <= at {
            rows.resize(at.saturating_add(1), (0, 0));
        }
        let row = rows.get_mut(at)?;
        if row.0 == round {
            return Some(row.1);
        }
        *row = (round, *next);
        *next = next.wrapping_add(1);
        None
    }

    /// A function, by its symbol.
    pub(super) fn func(&mut self, f: FuncIdx) {
        use crate::compiler::semantics::layered::DenseId as _;
        let start = self.bytes.len();
        match Self::number(self.round, &mut self.next, &mut self.funcs, f.to_index()) {
            Some(n) => {
                self.tag(AGAIN);
                self.u32(n);
            }
            None => {
                self.tag(FIRST);
                let program = self.program;
                self.str(&program.funcs.get(f).symbol);
            }
        }
        self.named_at(Name::Func(f), start);
    }

    /// Notes the name written from `start` on, where names are kept.
    fn named_at(&mut self, name: Name, start: usize) {
        let end = self.bytes.len();
        if let Some(refs) = &mut self.refs {
            refs.push(Ref { name, start, end });
        }
    }

    /// An aggregate type, by its name.
    fn type_id(&mut self, id: ir::TypeId) {
        let start = self.bytes.len();
        match Self::number(self.round, &mut self.next, &mut self.types, id.index()) {
            Some(n) => {
                self.tag(AGAIN);
                self.u32(n);
            }
            None => {
                self.tag(FIRST);
                self.named.push(id);
                let program = self.program;
                self.str(&program.type_info(id).name);
            }
        }
        self.named_at(Name::Type(id), start);
    }

    fn ty(&mut self, t: ir::Type) {
        let tag = match t {
            ir::Type::I1 => 0,
            ir::Type::I8 => 1,
            ir::Type::I16 => 2,
            ir::Type::I32 => 3,
            ir::Type::I64 => 4,
            ir::Type::I128 => 5,
            ir::Type::F32 => 6,
            ir::Type::F64 => 7,
            ir::Type::Ptr => 8,
            ir::Type::Unit => 9,
            ir::Type::Agg(agg) => {
                self.tag(match agg {
                    ir::Agg::Record(_) => 10,
                    ir::Agg::Enum(_) => 11,
                    ir::Agg::List(_) => 12,
                    ir::Agg::Fn(_) => 13,
                });
                self.type_id(agg.id());
                return;
            }
        };
        self.tag(tag);
    }

    fn semantic(&mut self, ty: &Ty) {
        let shown = types::show(self.tables, None, &[], ty);
        self.str(&shown);
    }

    fn answer(&mut self, a: ir::Answer) {
        use ir::Answer;
        match a {
            Answer::Void => self.tag(0),
            Answer::Scalar(s) => {
                self.tag(1);
                self.tag(s as u8);
            }
            Answer::NoReturn => self.tag(2),
            Answer::Bool => self.tag(3),
            Answer::Order(e) => {
                self.tag(4);
                self.type_id(e.id());
            }
            Answer::Out => self.tag(5),
            Answer::Sum(e) => {
                self.tag(6);
                self.type_id(e.id());
            }
            Answer::Res(r) => {
                self.tag(7);
                self.type_id(r.id());
            }
            Answer::ResMsg(r) => {
                self.tag(8);
                self.type_id(r.id());
            }
            Answer::Inline(None) => self.tag(9),
            Answer::Inline(Some(e)) => {
                self.tag(10);
                self.type_id(e.id());
            }
            Answer::InlineRes(r) => {
                self.tag(11);
                self.type_id(r.id());
            }
        }
    }

    /// One function: everything it holds but its span.
    pub(super) fn function(&mut self, func: &ir::Func, at: FuncIdx) {
        let ir::Func {
            symbol: _,
            debug_name,
            sig,
            facts,
            env,
            unit,
            body,
            span: _,
        } = func;
        let program = self.program;
        self.str(debug_name);
        self.str(program.unit_name(*unit));
        self.func(at);
        self.len(sig.params.len());
        for t in &sig.params {
            self.ty(*t);
        }
        self.ty(sig.ret);
        let ir::Facts {
            params,
            purity,
            can_abort,
            lends,
        } = facts;
        self.len(params.len());
        for p in params {
            match p {
                ir::Passing::Own => self.tag(0),
                ir::Passing::Borrow(agg) => {
                    self.tag(1);
                    self.ty(ir::Type::Agg(*agg));
                }
            }
        }
        self.tag(*purity as u8);
        self.tag(u8::from(*can_abort));
        self.tag(u8::from(*lends));
        self.tag(u8::from(*env));
        let code = match body {
            ir::Body::Runtime(ir::Runtime { key, answer }) => {
                self.tag(0);
                self.str(program.runtime(*key));
                self.answer(*answer);
                return;
            }
            ir::Body::Code(code) => code,
        };
        self.tag(1);
        self.len(code.values());
        for v in code.value_ids() {
            self.ty(code.ty_of(v));
        }
        self.len(code.sites().len());
        for place in code.sites() {
            self.str(place);
        }
        self.len(code.blocks().len());
        for block in code.blocks() {
            let ir::Block {
                params,
                insts,
                term,
            } = block;
            self.values(params);
            self.len(insts.len());
            for inst in insts {
                self.inst(inst);
            }
            self.term(term);
        }
    }

    fn target(&mut self, t: &ir::Target) {
        let ir::Target { block, args } = t;
        self.len(block.index());
        self.values(args);
    }

    fn term(&mut self, t: &ir::Term) {
        match t {
            ir::Term::Jump(to) => {
                self.tag(0);
                self.target(to);
            }
            ir::Term::Branch { cond, then, else_ } => {
                self.tag(1);
                self.value(*cond);
                self.target(then);
                self.target(else_);
            }
            ir::Term::Switch { on, cases, default } => {
                self.tag(2);
                self.value(*on);
                self.len(cases.len());
                for (key, to) in cases {
                    self.number_of(*key);
                    self.target(to);
                }
                match default {
                    Some(to) => {
                        self.tag(1);
                        self.target(to);
                    }
                    None => self.tag(0),
                }
            }
            ir::Term::Return(v) => {
                self.tag(3);
                self.value(*v);
            }
            ir::Term::Unreachable => self.tag(4),
        }
    }

    fn constant(&mut self, c: &ir::Const) {
        use ir::Const;
        match c {
            Const::Unit => self.tag(0),
            Const::Bool(b) => {
                self.tag(1);
                self.tag(u8::from(*b));
            }
            Const::Int { bits, negative } => {
                self.tag(2);
                self.tag(u8::from(*negative));
                let bits = bits.get();
                self.number_of(bits as u64);
                self.number_of((bits >> 64) as u64);
            }
            Const::Float(v) => {
                self.tag(3);
                self.bytes.extend_from_slice(&v.to_bits().to_le_bytes());
            }
            Const::Str(s) => {
                self.tag(4);
                self.str(s);
            }
            Const::Char(c) => {
                self.tag(5);
                self.u32(u32::from(*c));
            }
            Const::Null => self.tag(6),
            Const::Undef => self.tag(7),
        }
    }

    fn site(&mut self, s: ir::Site) {
        self.u32(s.0);
    }

    fn inst(&mut self, inst: &ir::Inst) {
        use ir::Inst;
        match inst {
            Inst::Const { dest, value } => {
                self.tag(0);
                self.value(*dest);
                self.constant(value);
            }
            Inst::Unary {
                dest,
                op,
                prim,
                arg,
                site,
            } => {
                self.tag(1);
                self.value(*dest);
                self.tag(*op as u8);
                self.tag(*prim as u8);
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
                self.tag(2);
                self.value(*dest);
                self.tag(*op as u8);
                self.tag(*prim as u8);
                self.value(*lhs);
                self.value(*rhs);
                self.site(*site);
            }
            Inst::MakeStruct { dest, ty, fields } => {
                self.tag(3);
                self.value(*dest);
                self.type_id(ty.id());
                self.values(fields);
            }
            Inst::MakeEnum {
                dest,
                ty,
                variant,
                fields,
            } => {
                self.tag(4);
                self.value(*dest);
                self.type_id(ty.id());
                self.len(variant.index());
                self.values(fields);
            }
            Inst::MakeArray { dest, ty, elems } => {
                self.tag(5);
                self.value(*dest);
                self.type_id(ty.id());
                self.values(elems);
            }
            Inst::MakeClosure { dest, func, env } => {
                self.tag(6);
                self.value(*dest);
                self.func(*func);
                match env {
                    Some(ir::Env { value, ty }) => {
                        self.tag(1);
                        self.value(*value);
                        self.type_id(ty.id());
                    }
                    None => self.tag(0),
                }
            }
            Inst::GetField {
                dest,
                agg,
                ty,
                field,
            } => {
                self.tag(7);
                self.value(*dest);
                self.value(*agg);
                self.type_id(ty.id());
                self.len(field.index());
            }
            Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                self.tag(8);
                self.value(*dest);
                self.value(*agg);
                self.type_id(ty.id());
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
                self.tag(9);
                self.value(*dest);
                self.value(*agg);
                self.type_id(ty.id());
                self.len(variant.index());
                self.len(field.index());
            }
            Inst::GetTag { dest, agg, ty } => {
                self.tag(10);
                self.value(*dest);
                self.value(*agg);
                self.type_id(ty.id());
            }
            Inst::ArrayLen { dest, array } => {
                self.tag(11);
                self.value(*dest);
                self.value(*array);
            }
            Inst::ArrayGet {
                dest,
                array,
                ty,
                index,
            } => {
                self.tag(12);
                self.value(*dest);
                self.value(*array);
                self.type_id(ty.id());
                self.value(*index);
            }
            Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned,
            } => {
                self.tag(13);
                self.value(*dest);
                self.value(*array);
                self.type_id(ty.id());
                self.value(*from);
                self.tag(u8::from(*owned));
            }
            Inst::ArrayAlloc {
                dest,
                ty,
                len,
                partial,
            } => {
                self.tag(14);
                self.value(*dest);
                self.type_id(ty.id());
                self.value(*len);
                self.tag(u8::from(*partial));
            }
            Inst::ArraySet {
                array,
                ty,
                index,
                value,
            } => {
                self.tag(15);
                self.value(*array);
                self.type_id(ty.id());
                self.value(*index);
                self.value(*value);
            }
            Inst::ArrayPrefix {
                dest,
                array,
                ty,
                len,
            } => {
                self.tag(16);
                self.value(*dest);
                self.value(*array);
                self.type_id(ty.id());
                self.value(*len);
            }
            Inst::Call { dest, func, args } => {
                self.tag(17);
                self.value(*dest);
                self.func(*func);
                self.values(args);
            }
            Inst::CallIndirect { dest, callee, args } => {
                self.tag(18);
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
                self.tag(19);
                self.value(*dest);
                let program = self.program;
                self.str(program.intrinsic(*key));
                self.answer(*answer);
                self.values(args);
            }
            Inst::Parallel(p) => {
                let ir::Parallel {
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
                self.tag(20);
                self.value(*dest);
                self.str(tasks.key());
                self.values(&[*sched, *ctx, *items, *step]);
                for ty in params.iter().chain([ret]) {
                    self.semantic(ty);
                }
                self.answer(*answer);
            }
            Inst::Handover(h) => {
                let ir::Handover {
                    dest,
                    args,
                    closure,
                    ty,
                    ret,
                    kept,
                    answer,
                } = &**h;
                self.tag(21);
                self.value(*dest);
                self.values(args);
                self.value(*closure);
                self.semantic(ty);
                self.semantic(ret);
                let tys: &[Ty] = match kept {
                    ir::Kept::Compute(row, tys) => {
                        self.tag(0);
                        self.tag(*row as u8);
                        tys
                    }
                    ir::Kept::Walk(row, tys) => {
                        self.tag(1);
                        self.tag(*row as u8);
                        tys
                    }
                    ir::Kept::Press(row, tys) => {
                        self.tag(2);
                        self.tag(*row as u8);
                        tys
                    }
                };
                for ty in tys {
                    self.semantic(ty);
                }
                self.answer(*answer);
            }
            Inst::ShowPrim {
                dest,
                prim,
                value,
                slot,
            } => {
                self.tag(22);
                self.value(*dest);
                self.tag(*prim as u8);
                self.value(*value);
                match slot {
                    Some(k) => {
                        self.tag(1);
                        self.tag(*k);
                    }
                    None => self.tag(0),
                }
            }
            Inst::IncRef { value } => {
                self.tag(23);
                self.value(*value);
            }
            Inst::DecRef { value } => {
                self.tag(24);
                self.value(*value);
            }
            Inst::Abort { message } => {
                self.tag(25);
                self.str(message);
            }
        }
    }
}
