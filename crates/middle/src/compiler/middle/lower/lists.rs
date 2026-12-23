//! `core/list`'s closure operations, `get`, `zip`, `flatten` and the
//! `deriveArray*` derives, lowered to loops in the IR.
//!
//! `cli/runtime/list.rs`'s header says why the archive has no
//! `buri_rt_list_map`: a closure's `code` takes the *flattened* parameters of
//! its element type, so a C function calling one would have to build a
//! parameter list that depends on `T`. The loop has to be generated where `T`
//! is known. It used to be generated twice, once by each native backend, out
//! of that backend's own instructions. It is generated once here instead, out
//! of ordinary blocks, and both backends compile it as they compile any loop.
//!
//! # Where the loop goes
//!
//! At the call site, whichever way the key arrives: an `ExprKind::Intrinsic`, or
//! a call to the `FuncKind::Intrinsic` function a method resolves to. There the
//! step is usually a lambda written at the call, which `middle::closures` left
//! as an `ExprKind::FuncRef` to the lifted function, or as an
//! `ExprKind::Closure` over it where it captures, so the step is a **direct**
//! call rather than one through the closure's thunk. A closure's function is
//! handed the environment record the closure was built from, and retains it
//! where it owns it, as the thunk does. Only a record of one word is handed
//! over this way: LLVM doesn't inline the step, so it would keep a wider record
//! in registers across the loop and move each word in for every call, where
//! the thunk loads them from the closure in pairs. The intrinsic function
//! gets the same loop as its own body, for the one caller that cannot see a
//! step: a function value, called through its thunk. Once every function is
//! lowered, `middle::steps` writes a step of a few short blocks out in
//! the loop in place of the call.
//!
//! # The counts
//!
//! `middle::rc` plans the caller as it plans any intrinsic call, and two of its
//! sentences decide every count here:
//!
//!  * *"A runtime intrinsic borrows its arguments and returns a fresh count."*
//!    The list, the closure and the context arrive borrowed and nothing here
//!    releases them. A fold's seed is the exception (`rc::is_fold`): it arrives
//!    owned, and the first step takes that count.
//!  * *"A call through a function value owns its arguments."* So a borrowed
//!    value handed to a step through its thunk is retained first.
//!
//! A **direct** call follows the callee's own `Facts::params` instead, which is
//! what the thunk does on the far side of an indirect one: a borrowed value
//! handed to an owning parameter is retained, and an owned one handed to a
//! borrowing parameter is released after the call. So a step that only reads
//! its element costs no count at all.
//!
//! Whether a value carries a count is `middle::rc`'s classifier's answer
//! ([`Counts`]), never the layout table's, because a retain rc does not count
//! is one half of a pair nothing completes.
//!
//! # The blocks a loop builds
//!
//! `map`, `filter`, `zip`, `flatten`, `sortBy` and `deriveArrayShow` build
//! into a fresh block: [`Inst::ArrayAlloc`], then one [`Inst::ArraySet`] per
//! element, which moves the element's counts in. `filter` ends with
//! [`Inst::ArrayPrefix`], because it fills only the elements it keeps. A loop
//! stores only into a block it allocated, which nothing else holds yet, so no
//! other list can see the writes. `sortBy` also stores into the block
//! `sort.claim` answers, which holds the only count of it too.

use std::sync::{Mutex, OnceLock};

use super::FnLower;
use crate::compiler::backend::intrinsic_keys::{self, Handoff, Step, Tasks};
use crate::compiler::backend::runtime_table;
use crate::compiler::middle::ir::{
    BinOp, BlockId, Code, Const, EnumTy, Handover, Inst, Kept, Ownership, Parallel, Site, Target,
    Term, Type, UnOp, ValueId,
};
use crate::compiler::middle::monomorphize::{FuncKind, Program};
use crate::compiler::middle::read_first::{self, ReadFirst};
use crate::compiler::middle::{fuse, pairs, rc};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::typed::{self, Expr, ExprKind};
use crate::compiler::semantics::types::{
    FieldId, FuncIdx, IntPrim, LocalId, Prim, Scalar, Ty, TyConId, TyKind, VariantId,
};
use crate::diagnostics::Invariant as _;

/// Whether `key` is lowered here: as a loop, or as the [`Inst::Parallel`] or
/// [`Inst::Handover`] a runtime-driven key is.
pub(super) fn handles(key: &str) -> bool {
    matches!(
        key,
        "list.at"
            | "list.get"
            | "list.zip"
            | "list.flatten"
            | "deriveArrayEq"
            | "deriveArrayCompare"
            | "deriveArrayShow"
            | "deriveArrayHash"
    ) || derive_map(key).is_some()
        || intrinsic_keys::list_call(key).is_some()
        || Tasks::of(key).is_some()
        || Handoff::of(key).is_some()
}

/// `deriveArrayJson(xs, step)`, which is a `map` with no context: each element
/// through the step, into a block of the results.
fn derive_map(key: &str) -> Option<intrinsic_keys::ListCall> {
    (key == "deriveArrayJson").then_some(intrinsic_keys::ListCall {
        kind: Step::Map,
        ctx: None,
        func: 1,
        init: None,
    })
}

/// Where `key`'s step is among its operands. `middle::derives` builds the
/// `deriveArray*` calls as `(xs, ys, step)`, `(h, xs, step)` and `(xs, step)`.
pub(crate) fn step_at(key: &str) -> Option<usize> {
    match key {
        "deriveArrayEq" | "deriveArrayCompare" | "deriveArrayHash" => Some(2),
        "deriveArrayShow" => Some(1),
        _ => derive_map(key)
            .or_else(|| intrinsic_keys::list_call(key))
            .map(|c| c.func),
    }
}

/// `middle::rc`'s classifier, built the first time a loop asks.
///
/// Shared by every function `lower` builds across the cores, so it sits behind
/// a lock; a loop asks it a handful of times.
pub(super) struct Counts<'p> {
    program: &'p Program,
    classifier: OnceLock<Mutex<rc::Syntactic>>,
}

impl<'p> Counts<'p> {
    pub(super) fn new(program: &'p Program) -> Counts<'p> {
        Counts {
            program,
            classifier: OnceLock::new(),
        }
    }

    fn counted(&self, ty: &Ty) -> bool {
        let classifier = self
            .classifier
            .get_or_init(|| Mutex::new(rc::Syntactic::new(self.program)));
        let mut c = classifier
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        matches!(rc::Counted::counted(&mut *c, ty), rc::Answer::Yes)
    }
}

/// The function a call site names as the step, and what it takes before the
/// step's own arguments.
#[derive(Clone)]
pub(super) struct Named {
    func: FuncIdx,
    env: Env,
}

/// What a step takes before its own arguments.
#[derive(Clone)]
enum Env {
    /// Nothing: a function named by reference.
    None,
    /// The captured values of a lambda `middle::known_calls` unpacked, each
    /// with its type. This loop holds a count of each that counts.
    Captures(Vec<(ValueId, Ty)>),
}

/// The step, resolved once before the loop.
enum Via {
    /// A lifted lambda, a closure or a named function the call site names: a
    /// direct call.
    Direct {
        func: FuncIdx,
        /// What the callee takes first: a lambda's captures, or the empty
        /// record a lambda that captured nothing still takes. Each is the loop's, so the callee's own convention says
        /// whether a call retains it.
        lead: Vec<(ValueId, Ty)>,
        /// The callee's ownership of each value parameter, its leading ones
        /// included.
        own: Vec<Ownership>,
    },
    /// Anything else: a call through the closure's thunk, which owns every
    /// argument.
    Thunk(ValueId),
}

/// How many elements `sortBy` sorts by insertion before it merges: a power of
/// two, so a run starts where an index's low bits are zero.
const SORT_RUN: usize = 4;

/// The longest `list.range` a loop that builds a list from it counts:
/// 2^47 elements. Its own block would take 2^50 bytes, which no allocator
/// gives, and a list of 2^47 elements of up to 2^16 bytes each still has a
/// size an `Int` holds.
const LONGEST_RANGE: usize = 1 << 47;

/// A `sortBy`'s comparator, and the tag of the `Greater` it answers.
struct Order<'a> {
    callee: &'a Via,
    elem: Ty,
    order_t: Type,
    order: EnumTy,
    greater: ValueId,
    /// Where the comparator is `compare` at an integer of its two arguments,
    /// that integer, and whether it compares the second with the first:
    /// [`FnLower::int_comparator`].
    ints: Option<(Prim, bool)>,
}

/// One argument to a step: the value, its source type, and whether this loop
/// owns the count it holds.
struct Arg {
    value: ValueId,
    ty: Ty,
    owned: bool,
}

/// One counted loop under construction.
struct Walk {
    header: BlockId,
    body: BlockId,
    /// The index, the header's first parameter.
    i: ValueId,
    /// The values carried across iterations, the header's other parameters.
    vars: Vec<ValueId>,
    /// `i >= n`, computed in the header.
    ended: ValueId,
}

/// The element type of a list the checker typed as one.
fn elem_of(list: &Ty) -> Option<Ty> {
    match list.kind() {
        TyKind::Array(elem) => Some(*elem),
        _ => None,
    }
}

/// Makes each call of `list.get` the `xs[i]` it means, before `rc` runs.
///
/// Both answer an `Option` of the element. A call answers a value of its own,
/// so [`FnLower::list_get`] retains the element and the caller releases it,
/// even where the caller only reads a field of it. An index is a projection,
/// so `rc` lends it, and retains the element only where it outlives the list
/// or is stored. `list.get` passed as a function value keeps its lowering.
///
/// The same walk runs a call's later list reads before its earlier arguments
/// ([`ReadFirst`]), so that pass costs no walk of its own.
pub(crate) fn lend_gets(program: &mut Program, counted: &mut dyn rc::Counted) {
    /// Lends `e`'s gets and runs its reads first, bottom-up, and answers
    /// whether `e` reads a list.
    fn lend(e: &mut Expr, gets: &Dense<FuncIdx, bool>, first: &mut ReadFirst) -> bool {
        let ExprKind::CallFunc { func, args } = &mut e.kind else {
            let mut reads = matches!(e.kind, ExprKind::Index { .. });
            typed::children_mut(e, &mut |c| reads |= lend(c, gets, first));
            return reads;
        };
        let func = *func;
        let mut reading = 0u64;
        for (k, a) in args.iter_mut().enumerate() {
            if lend(a, gets, first) {
                reading |= 1 << k.min(63);
            }
        }
        crate::profile::work(crate::profile::Work::CalleesComparedForListReads, 1);
        if !*gets.get(func) {
            let stmts = first.at_call(args, reading);
            read_first::wrap(e, stmts);
            return reading != 0 || first.length_of(func);
        }
        let [base, index]: [Expr; 2] = std::mem::take(args)
            .try_into()
            .ok()
            .or_ice("`list.get` takes a list and an index");
        let elem = elem_of(&base.ty).or_ice("`list.get`'s first operand is a list");
        e.kind = ExprKind::Index {
            base: Box::new(base),
            index: Box::new(index),
            elem,
        };
        true
    }
    // Tables rather than lists: a program has a `list.get` for each element
    // type it reads, and every call in every body asks.
    let gets: Dense<FuncIdx, bool> = program
        .funcs
        .map(|f| matches!(&f.kind, FuncKind::Intrinsic(k) if k == "list.get"));
    let lengths: Dense<FuncIdx, bool> = program
        .funcs
        .map(|f| matches!(&f.kind, FuncKind::Intrinsic(k) if k == "list.length"));
    if !gets.iter().chain(lengths.iter()).any(|g| *g) {
        return;
    }
    for f in program.funcs.iter_mut() {
        let FuncKind::Body(body) = &mut f.kind else {
            continue;
        };
        let mut first = ReadFirst::new(&lengths, &mut *counted, &mut f.locals);
        lend(body, &gets, &mut first);
    }
}

impl FnLower<'_> {
    /// The captures of a step lambda `middle::known_calls` unpacked, written
    /// where `closure` was: each is this loop's count, as it was the record's,
    /// and [`FnLower::list_call`] releases the ones that count after the loop.
    /// No record or closure is built, so a site `rc` placed against the
    /// closure's value finds none and is skipped.
    fn captures(&mut self, closure: &Expr, env: &[Expr]) -> Vec<(ValueId, Ty)> {
        let node = self.sites.id_of(closure);
        self.rc_at(node, rc::Position::Before);
        let captures = env.iter().map(|e| (self.expr(e), e.ty)).collect();
        self.rc_at(node, rc::Position::After);
        captures
    }

    /// A call of `key`, lowered as its loop.
    pub(super) fn list_call(
        &mut self,
        key: &str,
        args: &[Expr],
        ret: &Ty,
        span: crate::diagnostics::Span,
    ) -> ValueId {
        // The step a call site names: a lambda `middle::closures` lifted, a
        // function passed by name, or a closure, whose environment record is
        // the one its function is handed.
        let at = step_at(key);
        let mut step = None;
        let mut vals = Vec::with_capacity(args.len());
        let mut range = None;
        let mut held = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if i == 0 {
                if let Some([lo, hi]) = self.counted_range(key, a) {
                    let (lo, hi) = (self.expr(lo), self.expr(hi));
                    range = Some((lo, hi));
                    vals.push(lo);
                    continue;
                }
            }
            if Some(i) == at {
                // `middle::known_calls` unpacked every lambda a step slot
                // names, so this one takes its captures, not an env.
                if let ExprKind::Closure { func, env } = &a.kind {
                    held = self.captures(a, env);
                    // The loop calls the lambda directly, so nothing reads
                    // the closure's place; `middle::closures` makes a
                    // lambda that captured nothing a reference instead.
                    let first = held.first().or_ice("a closure captures something").0;
                    vals.push(first);
                    step = Some(Named {
                        func: *func,
                        env: Env::Captures(held.clone()),
                    });
                    continue;
                }
            }
            let v = self.expr(a);
            vals.push(v);
            if Some(i) != at {
                continue;
            }
            if let ExprKind::FuncRef(f) = &a.kind {
                step = Some(Named {
                    func: *f,
                    env: Env::None,
                });
            }
        }
        let tys: Vec<Ty> = args.iter().map(|a| a.ty).collect();
        let v = match self.list_loop(key, &vals, &tys, step, ret, range, span) {
            Some(v) => v,
            None => {
                return self
                    .abort("a `core/list` call whose operands are not the types it declares")
            }
        };
        for (value, ty) in held {
            if self.counts.counted(&ty) {
                self.push(Inst::DecRef { value });
            }
        }
        v
    }

    /// The intrinsic function's own body: the loop over its parameters.
    pub(super) fn list_body(mut self, key: &str, params: &[LocalId]) -> Code {
        let vals = self.code.entry().params.clone();
        let tys: Vec<Ty> = params.iter().map(|p| self.locals.get(*p).ty).collect();
        let ret = self.ret;
        let v = match self.list_loop(
            key,
            &vals,
            &tys,
            None,
            &ret,
            None,
            crate::diagnostics::Span::NONE,
        ) {
            Some(v) => v,
            None => {
                self.abort("a `core/list` function whose parameters are not the types it declares")
            }
        };
        self.set_term(Term::Return(v));
        self.code.retain_reachable();
        pairs::cancel(&mut self.code, &|f| self.plan.func(f).lent);
        self.code
    }

    /// `tasks.parallel(sched, ctx, items, step)`, whose loop is the runtime's.
    fn parallel(
        &mut self,
        tasks: Tasks,
        vals: &[ValueId],
        tys: &[Ty],
        ret: &Ty,
    ) -> Option<ValueId> {
        match (vals, tys) {
            (&[sched, ctx, items, step], [_, _, _, f]) => match f.kind() {
                TyKind::Fn([c, i, a], b) => {
                    let (params, ret_ty) = ([*c, *i, *a], *b);
                    let t = self.type_of(ret);
                    let shape = runtime_table::parallel(tasks).ret;
                    let answer = self.types.row_answer(self.tables, shape, ret);
                    Some(self.emit(t, |dest| {
                        Inst::Parallel(Box::new(Parallel {
                            dest,
                            tasks,
                            sched,
                            ctx,
                            items,
                            step,
                            params,
                            ret: ret_ty,
                            answer,
                        }))
                    }))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// A row that hands the runtime a closure, its last operand, in the shape
    /// the row takes.
    fn handover(
        &mut self,
        row: Handoff,
        vals: &[ValueId],
        tys: &[Ty],
        ret: &Ty,
    ) -> Option<ValueId> {
        let ((&closure, args), &ty) = (vals.split_last()?, tys.last()?);
        let (kept, ret_ty) = match (row, ty.kind()) {
            (Handoff::Compute(r), TyKind::Fn([s], b)) => (Kept::Compute(r, [*s]), *b),
            (Handoff::Walk(r), TyKind::Fn([c, w, n], b)) => (Kept::Walk(r, [*c, *w, *n]), *b),
            (Handoff::Press(r), TyKind::Fn([c, e], b)) => (Kept::Press(r, [*c, *e]), *b),
            _ => return None,
        };
        let t = self.type_of(ret);
        let shape = runtime_table::handoff(row).ret;
        let answer = self.types.row_answer(self.tables, shape, ret);
        Some(self.emit(t, |dest| {
            Inst::Handover(Box::new(Handover {
                dest,
                args: args.into(),
                closure,
                ty,
                ret: ret_ty,
                kept,
                answer,
            }))
        }))
    }

    /// The bounds of the `list.range(ctx, lo, hi)` call `source` is, where
    /// `key`'s loop can count from `lo` to `hi` in place of reading the list
    /// that call would build.
    ///
    /// A loop that builds a list of the range's length (`map`, `filter`,
    /// `filterMap`) takes the length first ([`FnLower::range_length`]); the
    /// rest count from `lo` while below `hi`, so a range whose length
    /// overflows an `Int` is read until they stop. The call is the loop's own
    /// operand, so nothing else reads the list, and `ctx` is a read, so leaving
    /// it unevaluated is invisible. The list's block is never made, so `rc`'s
    /// release of it is skipped with the node ([`FnLower::rc`]).
    fn counted_range<'e>(&self, key: &str, source: &'e Expr) -> Option<&'e [Expr; 2]> {
        let counts = intrinsic_keys::list_call(key).is_some_and(|c| {
            matches!(
                c.kind,
                Step::Fold
                    | Step::FoldResult
                    | Step::Any
                    | Step::All
                    | Step::Count
                    | Step::Find
                    | Step::FindIndex
                    | Step::Map
                    | Step::Filter
                    | Step::FilterMap
            )
        });
        let ExprKind::CallFunc { func, args } = &source.kind else {
            return None;
        };
        let ranged = self.program.funcs.get(*func).intrinsic_key() == Some("list.range");
        match args.as_slice() {
            [ctx, bounds @ ..] if counts && ranged && fuse::readonly(ctx) => bounds.try_into().ok(),
            _ => None,
        }
    }

    /// `key`'s loop over these operands, answering the result. `tys` are the
    /// operands' source types and `step` is the function the closure operand
    /// names where the call site shows one. With `range`, the list is
    /// `list.range(ctx, lo, hi)`, counted rather than read
    /// ([`FnLower::counted_range`]).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_loop(
        &mut self,
        key: &str,
        vals: &[ValueId],
        tys: &[Ty],
        step: Option<Named>,
        ret: &Ty,
        range: Option<(ValueId, ValueId)>,
        span: crate::diagnostics::Span,
    ) -> Option<ValueId> {
        match key {
            "list.at" => return self.list_at(vals, tys, ret, span),
            "list.get" => return self.list_get(vals, tys, ret),
            "list.zip" => return self.list_zip(vals, tys, ret),
            "list.flatten" => return self.list_flatten(vals, tys, ret),
            "deriveArrayEq" | "deriveArrayCompare" => {
                return self.derive_array(key == "deriveArrayEq", vals, tys, step, ret)
            }
            "deriveArrayShow" => return self.derive_show(vals, tys, step, ret),
            "deriveArrayHash" => return self.derive_hash(vals, tys, step, ret),
            _ => {}
        }
        if let Some(tasks) = Tasks::of(key) {
            return self.parallel(tasks, vals, tys, ret);
        }
        if let Some(row) = Handoff::of(key) {
            return self.handover(row, vals, tys, ret);
        }
        let call = derive_map(key).or_else(|| intrinsic_keys::list_call(key))?;
        let xs = *vals.first()?;
        let elem = match (tys.first()?).kind() {
            TyKind::Array(e) => *e,
            _ => return None,
        };
        let f = *vals.get(call.func)?;
        let step_ret = match (tys.get(call.func)?).kind() {
            TyKind::Fn(_, step_ret) => Some(*step_ret),
            _ => None,
        }?;
        let callee = self.callee(f, step);
        let ctx = match call.ctx {
            Some(c) => Some(Arg {
                value: *vals.get(c)?,
                ty: *tys.get(c)?,
                owned: false,
            }),
            None => None,
        };
        // A counted range's index is its element, from `lo` up to `hi`, and
        // its position is the index less `lo`. A loop that builds a list
        // counts positions instead, up to the range's length, and its element
        // is `lo` plus the position.
        let builds = matches!(call.kind, Step::Map | Step::Filter | Step::FilterMap);
        let (from, n, bound) = match range {
            Some((lo, hi)) if builds => (None, self.range_length(lo, hi), Prim::U64),
            Some((lo, hi)) => (Some(lo), hi, Prim::I64),
            None => {
                let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
                (None, n, Prim::U64)
            }
        };
        let elem_t = self.type_of(&elem);
        let step_t = self.type_of(&step_ret);
        let ret_t = self.type_of(ret);
        let xs_l = self.list_of(elem);
        let element = |l: &mut Self, i: ValueId| {
            let value = match (range, from) {
                (Some((lo, _)), None) => l.emit(Type::I64, |dest| Inst::Binary {
                    site: Site::NONE,
                    dest,
                    op: BinOp::Add,
                    prim: Prim::I64,
                    lhs: lo,
                    rhs: i,
                }),
                (Some(_), Some(_)) => i,
                (None, _) => l.emit(elem_t, |dest| Inst::ArrayGet {
                    dest,
                    ty: xs_l,
                    array: xs,
                    index: i,
                }),
            };
            Arg {
                value,
                ty: elem,
                owned: false,
            }
        };
        let walk = |l: &mut Self, carried: &[ValueId]| l.walk_over(from, n, bound, carried);
        let with_ctx = |ctx: &Option<Arg>, rest: Vec<Arg>| -> Vec<Arg> {
            let mut all: Vec<Arg> = ctx
                .iter()
                .map(|c| Arg {
                    value: c.value,
                    ty: c.ty,
                    owned: false,
                })
                .collect();
            all.extend(rest);
            all
        };

        Some(match call.kind {
            Step::Map => {
                let out_l = self.list_of(elem_of(ret)?);
                let out = self.emit(ret_t, |dest| Inst::ArrayAlloc {
                    dest,
                    ty: out_l,
                    len: n,
                    partial: false,
                });
                let w = self.walk(n, &[]);
                let e = element(self, w.i);
                let r = self.step(&callee, with_ctx(&ctx, vec![e]), step_t);
                self.push(Inst::ArraySet {
                    array: out,
                    ty: out_l,
                    index: w.i,
                    value: r,
                });
                self.again(&w, Vec::new());
                self.end(&w);
                out
            }
            Step::Filter => {
                let out_l = self.list_of(elem_of(ret)?);
                let out = self.emit(ret_t, |dest| Inst::ArrayAlloc {
                    dest,
                    ty: out_l,
                    len: n,
                    partial: true,
                });
                let zero = self.int(Type::I64, 0);
                let w = self.walk(n, &[zero]);
                let k = *w.vars.first()?;
                let e = element(self, w.i);
                let keep = self.step(&callee, with_ctx(&ctx, vec![e]), step_t);
                let (kept, skip) = self.fork(keep);
                // The element is read again rather than kept across the call,
                // so that the read the predicate is handed is used once and
                // can be made where the predicate takes it. The copy is a
                // second owner of what the element holds; the count the
                // predicate was handed was its own.
                self.cur = kept;
                let e = element(self, w.i);
                if self.counts.counted(&e.ty) {
                    self.push(Inst::IncRef { value: e.value });
                }
                self.push(Inst::ArraySet {
                    array: out,
                    ty: out_l,
                    index: k,
                    value: e.value,
                });
                let k1 = self.add_one(k);
                let latch = self.block(&[Type::I64]);
                self.set_term(Term::Jump(Target::new(latch, vec![k1])));
                self.cur = skip;
                self.set_term(Term::Jump(Target::new(latch, vec![k])));
                self.cur = latch;
                let k2 = *self.code.get(latch).params.first()?;
                self.again(&w, vec![k2]);
                self.end(&w);
                self.emit(ret_t, |dest| Inst::ArrayPrefix {
                    dest,
                    ty: out_l,
                    array: out,
                    len: k,
                })
            }
            // `map` and `filter` in one loop. The step's `Option` is this loop's,
            // so a `.Some` payload moves into the block with the count it already
            // holds, and a `.None` holds nothing to give back.
            Step::FilterMap => {
                let out_l = self.list_of(elem_of(ret)?);
                let some = VariantId::SOME;
                let some_tag = self.int(Type::I32, some.index());
                let b_t = self.type_of(&elem_of(ret)?);
                let out = self.emit(ret_t, |dest| Inst::ArrayAlloc {
                    dest,
                    ty: out_l,
                    len: n,
                    partial: true,
                });
                let zero = self.int(Type::I64, 0);
                let w = self.walk(n, &[zero]);
                let k = *w.vars.first()?;
                let e = element(self, w.i);
                let r = self.step(&callee, with_ctx(&ctx, vec![e]), step_t);
                let t = self.enum_of(&step_ret, TyConId::OPTION);
                let tag = self.emit(Type::I32, |dest| Inst::GetTag {
                    dest,
                    ty: t,
                    agg: r,
                });
                let held = self.emit(Type::I1, |dest| Inst::Binary {
                    site: Site::NONE,
                    dest,
                    op: BinOp::Eq,
                    prim: Prim::I32,
                    lhs: tag,
                    rhs: some_tag,
                });
                let (kept, skip) = self.fork(held);
                self.cur = kept;
                let t = self.enum_of(&step_ret, TyConId::OPTION);
                let x = self.emit(b_t, |dest| Inst::GetPayload {
                    dest,
                    ty: t,
                    agg: r,
                    variant: some,
                    field: FieldId::FIRST,
                });
                self.push(Inst::ArraySet {
                    array: out,
                    ty: out_l,
                    index: k,
                    value: x,
                });
                let k1 = self.add_one(k);
                let latch = self.block(&[Type::I64]);
                self.set_term(Term::Jump(Target::new(latch, vec![k1])));
                self.cur = skip;
                self.set_term(Term::Jump(Target::new(latch, vec![k])));
                self.cur = latch;
                let k2 = *self.code.get(latch).params.first()?;
                self.again(&w, vec![k2]);
                self.end(&w);
                self.emit(ret_t, |dest| Inst::ArrayPrefix {
                    dest,
                    ty: out_l,
                    array: out,
                    len: k,
                })
            }
            Step::Fold => {
                let init = *vals.get(call.init?)?;
                let init_ty = *tys.get(call.init?)?;
                let w = walk(self, &[init]);
                let acc = *w.vars.first()?;
                let e = element(self, w.i);
                let a = Arg {
                    value: acc,
                    ty: init_ty,
                    owned: true,
                };
                let next = self.step(&callee, with_ctx(&ctx, vec![a, e]), step_t);
                self.again(&w, vec![next]);
                self.end(&w);
                acc
            }
            // `any` and `all` leave at the first element that decides the
            // answer, which their declarations allow by taking no context: a
            // step that cannot have an effect cannot notice it was not run.
            Step::Any | Step::All => {
                let any = call.kind == Step::Any;
                let decided = self.constant(Type::I1, Const::Bool(any));
                let exhausted = self.constant(Type::I1, Const::Bool(!any));
                let w = walk(self, &[]);
                let e = element(self, w.i);
                let b = self.step(&callee, vec![e], step_t);
                // `all` leaves on a `false`, which is `b == false`: a
                // comparison the branch folds into itself.
                let cond = if any {
                    b
                } else {
                    self.emit(Type::I1, |dest| Inst::Binary {
                        site: Site::NONE,
                        dest,
                        op: BinOp::Eq,
                        prim: Prim::Bool,
                        lhs: b,
                        rhs: decided,
                    })
                };
                let exit = self.block(&[Type::I1]);
                let more = self.block(&[]);
                self.set_term(Term::Branch {
                    cond,
                    then: Target::new(exit, vec![decided]),
                    else_: Target::to(more),
                });
                self.cur = more;
                self.again(&w, Vec::new());
                self.end(&w);
                self.set_term(Term::Jump(Target::new(exit, vec![exhausted])));
                self.cur = exit;
                *self.code.get(exit).params.first()?
            }
            Step::Count => {
                let zero = self.int(Type::I64, 0);
                let w = walk(self, &[zero]);
                let c = *w.vars.first()?;
                let e = element(self, w.i);
                let b = self.step(&callee, vec![e], step_t);
                let one = self.emit(Type::I64, |dest| Inst::Unary {
                    site: Site::NONE,
                    dest,
                    op: UnOp::FromBool,
                    prim: Scalar::Bool,
                    arg: b,
                });
                let c1 = self.emit(Type::I64, |dest| Inst::Binary {
                    site: Site::NONE,
                    dest,
                    op: BinOp::Add,
                    prim: Prim::I64,
                    lhs: c,
                    rhs: one,
                });
                self.again(&w, vec![c1]);
                self.end(&w);
                c
            }
            // `find` and `findIndex` leave at the first element the predicate
            // keeps, for `any`'s reason. `find`'s answer is a second owner of
            // the element it carries.
            Step::Find | Step::FindIndex => {
                let some = VariantId::SOME;
                let none = VariantId::NONE;
                let w = walk(self, &[]);
                let e = element(self, w.i);
                let b = self.step(&callee, vec![e], step_t);
                let exit = self.block(&[ret_t]);
                let (hit, more) = self.fork(b);
                self.cur = hit;
                let payload = if call.kind == Step::Find {
                    let e = element(self, w.i);
                    if self.counts.counted(&e.ty) {
                        self.push(Inst::IncRef { value: e.value });
                    }
                    e.value
                } else {
                    match from {
                        Some(lo) => self.emit(Type::I64, |dest| Inst::Binary {
                            site: Site::NONE,
                            dest,
                            op: BinOp::Sub,
                            prim: Prim::I64,
                            lhs: w.i,
                            rhs: lo,
                        }),
                        None => w.i,
                    }
                };
                let t = self.enum_of(ret, TyConId::OPTION);
                let found = self.emit(ret_t, |dest| Inst::MakeEnum {
                    dest,
                    ty: t,
                    variant: some,
                    fields: vec![payload],
                });
                self.set_term(Term::Jump(Target::new(exit, vec![found])));
                self.cur = more;
                self.again(&w, Vec::new());
                self.end(&w);
                let t = self.enum_of(ret, TyConId::OPTION);
                let missing = self.emit(ret_t, |dest| Inst::MakeEnum {
                    dest,
                    ty: t,
                    variant: none,
                    fields: Vec::new(),
                });
                self.set_term(Term::Jump(Target::new(exit, vec![missing])));
                self.cur = exit;
                *self.code.get(exit).params.first()?
            }
            // A fold that stops at the first `.Err`, which it answers exactly as
            // the step did; an empty list answers `.Ok(init)`. Each step takes
            // the accumulator's count and answers another inside its `.Ok`, so
            // moving the payload out takes no count either.
            Step::FoldResult => {
                let init = *vals.get(call.init?)?;
                let init_ty = *tys.get(call.init?)?;
                let acc_t = self.type_of(&init_ty);
                let ok = VariantId::OK;
                let ok_tag = self.int(Type::I32, ok.index());
                let w = walk(self, &[init]);
                let acc = *w.vars.first()?;
                let e = element(self, w.i);
                let a = Arg {
                    value: acc,
                    ty: init_ty,
                    owned: true,
                };
                let r = self.step(&callee, with_ctx(&ctx, vec![a, e]), step_t);
                let t = self.enum_of(&step_ret, TyConId::RESULT);
                let tag = self.emit(Type::I32, |dest| Inst::GetTag {
                    dest,
                    ty: t,
                    agg: r,
                });
                let failed = self.emit(Type::I1, |dest| Inst::Binary {
                    site: Site::NONE,
                    dest,
                    op: BinOp::Ne,
                    prim: Prim::I32,
                    lhs: tag,
                    rhs: ok_tag,
                });
                let exit = self.block(&[ret_t]);
                let carry = self.block(&[]);
                self.set_term(Term::Branch {
                    cond: failed,
                    then: Target::new(exit, vec![r]),
                    else_: Target::to(carry),
                });
                self.cur = carry;
                let t = self.enum_of(&step_ret, TyConId::RESULT);
                let next = self.emit(acc_t, |dest| Inst::GetPayload {
                    dest,
                    ty: t,
                    agg: r,
                    variant: ok,
                    field: FieldId::FIRST,
                });
                self.again(&w, vec![next]);
                self.end(&w);
                let t = self.enum_of(ret, TyConId::RESULT);
                let done = self.emit(ret_t, |dest| Inst::MakeEnum {
                    dest,
                    ty: t,
                    variant: ok,
                    fields: vec![acc],
                });
                self.set_term(Term::Jump(Target::new(exit, vec![done])));
                self.cur = exit;
                *self.code.get(exit).params.first()?
            }
            Step::Sort => self.list_sort(xs, &elem, n, &callee, (ret_t, ret), &step_ret)?,
        })
    }

    /// `zip(xs, ctx, ys)`: one block of pairs, as long as the shorter list.
    /// Both halves of every pair are a second owner of what they hold.
    fn list_zip(&mut self, vals: &[ValueId], tys: &[Ty], ret: &Ty) -> Option<ValueId> {
        let (&xs, &ys) = (vals.first()?, vals.get(2)?);
        let (a, b) = (elem_of(tys.first()?)?, elem_of(tys.get(2)?)?);
        let pair = elem_of(ret)?;
        let (a_t, b_t, pair_t, ret_t) = (
            self.type_of(&a),
            self.type_of(&b),
            self.type_of(&pair),
            self.type_of(ret),
        );
        let la = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let lb = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: ys });
        let n = self.shorter(la, lb);
        let out_l = self.list_of(pair);
        let out = self.emit(ret_t, |dest| Inst::ArrayAlloc {
            dest,
            ty: out_l,
            len: n,
            partial: false,
        });
        let w = self.walk(n, &[]);
        let t = self.list_of(a);
        let x = self.emit(a_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: w.i,
        });
        let t = self.list_of(b);
        let y = self.emit(b_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: ys,
            index: w.i,
        });
        for (v, t) in [(x, &a), (y, &b)] {
            if self.counts.counted(t) {
                self.push(Inst::IncRef { value: v });
            }
        }
        let t = self.record_of(&pair);
        let p = self.emit(pair_t, |dest| Inst::MakeStruct {
            dest,
            ty: t,
            fields: vec![x, y],
        });
        self.push(Inst::ArraySet {
            array: out,
            ty: out_l,
            index: w.i,
            value: p,
        });
        self.again(&w, Vec::new());
        self.end(&w);
        Some(out)
    }

    /// `flatten(xs, ctx)`: one block holding every element of every inner
    /// list, sized by a first pass over the inner lengths. Each element copied
    /// out is a second owner; the inner lists themselves are only read.
    fn list_flatten(&mut self, vals: &[ValueId], tys: &[Ty], ret: &Ty) -> Option<ValueId> {
        let xs = *vals.first()?;
        let inner = elem_of(tys.first()?)?;
        let elem = elem_of(&inner)?;
        let (inner_t, elem_t, ret_t) =
            (self.type_of(&inner), self.type_of(&elem), self.type_of(ret));
        let counted = self.counts.counted(&elem);
        let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let zero = self.int(Type::I64, 0);
        let sizing = self.walk(n, &[zero]);
        let total = *sizing.vars.first()?;
        let t = self.list_of(inner);
        let ys = self.emit(inner_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: sizing.i,
        });
        let l = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: ys });
        let grown = self.add(total, l);
        self.again(&sizing, vec![grown]);
        self.end(&sizing);

        let out_l = self.list_of(elem);
        let out = self.emit(ret_t, |dest| Inst::ArrayAlloc {
            dest,
            ty: out_l,
            len: total,
            partial: false,
        });
        let zero = self.int(Type::I64, 0);
        let outer = self.walk(n, &[zero]);
        let k = *outer.vars.first()?;
        let t = self.list_of(inner);
        let ys = self.emit(inner_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: outer.i,
        });
        let l = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: ys });
        let one = self.walk(l, &[]);
        let t = self.list_of(elem);
        let e = self.emit(elem_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: ys,
            index: one.i,
        });
        if counted {
            self.push(Inst::IncRef { value: e });
        }
        let at = self.add(k, one.i);
        self.push(Inst::ArraySet {
            array: out,
            ty: out_l,
            index: at,
            value: e,
        });
        self.again(&one, Vec::new());
        self.end(&one);
        let after = self.add(k, l);
        self.again(&outer, vec![after]);
        self.end(&outer);
        Some(out)
    }

    /// `deriveArrayEq` and `deriveArrayCompare`: the derived `Equal` and
    /// `Ordered` of a `[T]` field, through the element's own generated
    /// function (`middle::derives`). Equality refuses two lengths first;
    /// order is lexicographic over the shorter length, and where every shared
    /// element is `Equal` the lengths decide.
    fn derive_array(
        &mut self,
        equal: bool,
        vals: &[ValueId],
        tys: &[Ty],
        step: Option<Named>,
        ret: &Ty,
    ) -> Option<ValueId> {
        let (&xs, &ys, &f) = (vals.first()?, vals.get(1)?, vals.get(2)?);
        let elem = elem_of(tys.first()?)?;
        let elem_t = self.type_of(&elem);
        let ret_t = self.type_of(ret);
        let xs_l = self.list_of(elem);
        let callee = self.callee(f, step);
        let la = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let lb = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: ys });
        let exit = self.block(&[ret_t]);
        let pair = |l: &mut Self, i: ValueId| {
            let x = l.emit(elem_t, |dest| Inst::ArrayGet {
                dest,
                ty: xs_l,
                array: xs,
                index: i,
            });
            let y = l.emit(elem_t, |dest| Inst::ArrayGet {
                dest,
                ty: xs_l,
                array: ys,
                index: i,
            });
            vec![
                Arg {
                    value: x,
                    ty: elem,
                    owned: false,
                },
                Arg {
                    value: y,
                    ty: elem,
                    owned: false,
                },
            ]
        };
        if equal {
            let no = self.constant(Type::I1, Const::Bool(false));
            let yes = self.constant(Type::I1, Const::Bool(true));
            let differ = self.emit(Type::I1, |dest| Inst::Binary {
                site: Site::NONE,
                dest,
                op: BinOp::Ne,
                prim: Prim::I64,
                lhs: la,
                rhs: lb,
            });
            let paired = self.block(&[]);
            self.set_term(Term::Branch {
                cond: differ,
                then: Target::new(exit, vec![no]),
                else_: Target::to(paired),
            });
            self.cur = paired;
            let w = self.walk(la, &[]);
            let args = pair(self, w.i);
            let same = self.step(&callee, args, Type::I1);
            let unequal = self.emit(Type::I1, |dest| Inst::Binary {
                site: Site::NONE,
                dest,
                op: BinOp::Eq,
                prim: Prim::Bool,
                lhs: same,
                rhs: no,
            });
            let more = self.block(&[]);
            self.set_term(Term::Branch {
                cond: unequal,
                then: Target::new(exit, vec![no]),
                else_: Target::to(more),
            });
            self.cur = more;
            self.again(&w, Vec::new());
            self.end(&w);
            self.set_term(Term::Jump(Target::new(exit, vec![yes])));
        } else {
            let less = VariantId::LESS;
            let same = VariantId::EQUAL;
            let greater = VariantId::GREATER;
            let same_tag = self.int(Type::I32, same.index());
            let n = self.shorter(la, lb);
            let w = self.walk(n, &[]);
            let args = pair(self, w.i);
            let order = self.step(&callee, args, ret_t);
            let t = self.enum_of(ret, TyConId::ORDER);
            let tag = self.emit(Type::I32, |dest| Inst::GetTag {
                dest,
                ty: t,
                agg: order,
            });
            let decided = self.emit(Type::I1, |dest| Inst::Binary {
                site: Site::NONE,
                dest,
                op: BinOp::Ne,
                prim: Prim::I32,
                lhs: tag,
                rhs: same_tag,
            });
            let more = self.block(&[]);
            self.set_term(Term::Branch {
                cond: decided,
                then: Target::new(exit, vec![order]),
                else_: Target::to(more),
            });
            self.cur = more;
            self.again(&w, Vec::new());
            self.end(&w);
            // Every shared element was `Equal`, so the shorter list is `Less`.
            for (op, v) in [(BinOp::Lt, less), (BinOp::Gt, greater)] {
                let c = self.emit(Type::I1, |dest| Inst::Binary {
                    site: Site::NONE,
                    dest,
                    op,
                    prim: Prim::I64,
                    lhs: la,
                    rhs: lb,
                });
                let (decides, next) = self.fork(c);
                self.cur = decides;
                let t = self.enum_of(ret, TyConId::ORDER);
                let o = self.emit(ret_t, |dest| Inst::MakeEnum {
                    dest,
                    ty: t,
                    variant: v,
                    fields: Vec::new(),
                });
                self.set_term(Term::Jump(Target::new(exit, vec![o])));
                self.cur = next;
            }
            let t = self.enum_of(ret, TyConId::ORDER);
            let o = self.emit(ret_t, |dest| Inst::MakeEnum {
                dest,
                ty: t,
                variant: same,
                fields: Vec::new(),
            });
            self.set_term(Term::Jump(Target::new(exit, vec![o])));
        }
        self.cur = exit;
        self.code.get(exit).params.first().copied()
    }

    /// `deriveArrayHash`: the length mixed into `h`, then each element through
    /// the element's own generated `hash`, which is how `$hashInto` walks an
    /// array (`backend/js/runtime.js`), so both backends answer one number.
    fn derive_hash(
        &mut self,
        vals: &[ValueId],
        tys: &[Ty],
        step: Option<Named>,
        ret: &Ty,
    ) -> Option<ValueId> {
        let (&h, &xs, &f) = (vals.first()?, vals.get(1)?, vals.get(2)?);
        let elem = elem_of(tys.get(1)?)?;
        let (elem_t, ret_t) = (self.type_of(&elem), self.type_of(ret));
        let callee = self.callee(f, step);
        let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let sized = self.call_intrinsic(ret_t, ret, "derivePrimHash.I64", Box::new([h, n]));
        let w = self.walk(n, &[sized]);
        let acc = *w.vars.first()?;
        let t = self.list_of(elem);
        let e = self.emit(elem_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: w.i,
        });
        let args = vec![
            Arg {
                value: acc,
                ty: *ret,
                owned: true,
            },
            Arg {
                value: e,
                ty: elem,
                owned: false,
            },
        ];
        let next = self.step(&callee, args, ret_t);
        self.again(&w, vec![next]);
        self.end(&w);
        Some(acc)
    }

    /// `deriveArrayShow`: `[a, b]`, from the element's own generated `show`.
    /// Each element is rendered into a `[Str]` built here, the runtime joins
    /// them (`buri_rt_show_list`), and the `[Str]` goes, every rendering with
    /// it.
    fn derive_show(
        &mut self,
        vals: &[ValueId],
        tys: &[Ty],
        step: Option<Named>,
        ret: &Ty,
    ) -> Option<ValueId> {
        let (&xs, &f) = (vals.first()?, vals.get(1)?);
        let elem = elem_of(tys.first()?)?;
        let shown = Ty::array(*ret);
        let (elem_t, ret_t, shown_t) =
            (self.type_of(&elem), self.type_of(ret), self.type_of(&shown));
        let callee = self.callee(f, step);
        let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let out_l = self.list_of(*ret);
        let strs = self.emit(shown_t, |dest| Inst::ArrayAlloc {
            dest,
            ty: out_l,
            len: n,
            partial: false,
        });
        let w = self.walk(n, &[]);
        let t = self.list_of(elem);
        let e = self.emit(elem_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: w.i,
        });
        let s = self.step(
            &callee,
            vec![Arg {
                value: e,
                ty: elem,
                owned: false,
            }],
            ret_t,
        );
        self.push(Inst::ArraySet {
            array: strs,
            ty: out_l,
            index: w.i,
            value: s,
        });
        self.again(&w, Vec::new());
        self.end(&w);
        let joined = self.call_intrinsic(ret_t, ret, "show.list", Box::new([strs]));
        self.push(Inst::DecRef { value: strs });
        Some(joined)
    }

    /// `sortBy`: a scan for a list already in order, then runs of [`SORT_RUN`]
    /// sorted by insertion, then a **stable bottom-up merge** over two blocks,
    /// which take turns being read and written. Every step keeps the left
    /// element unless the comparator answers `Greater`, which is what makes the
    /// sort stable.
    ///
    /// - A list in order is its copy, and a strictly descending one its copy
    ///   from the end, so the scan's comparisons are the whole cost.
    /// - Two runs in order are copied rather than merged, and two whose right
    ///   run sorts wholly before the left are copied swapped.
    ///
    /// The sort owns its list (`rc`'s `TAKEN_NATIVELY`), and sorts in the
    /// block `sort.claim` answers for it: the list itself where nothing else
    /// holds it, and otherwise a copy (`buri_rt_sort_claim`). That block is
    /// reversed already for a descending list, so a list in order or
    /// descending is answered with no other block.
    ///
    /// Otherwise the scratch block starts as a copy of the first, a second
    /// owner of every element. Insertion permutes the first in place, and a
    /// pass *moves* elements between them, so each holds every element
    /// exactly once after every pass, the block read last is the answer, and
    /// the other goes back with its own release of each. The copy is why the
    /// block that goes back is never one nothing wrote. An element with no
    /// counts needs neither the copy nor the release's walk.
    fn list_sort(
        &mut self,
        xs: ValueId,
        elem: &Ty,
        n: ValueId,
        callee: &Via,
        (list_t, ret): (Type, &Ty),
        order_ty: &Ty,
    ) -> Option<ValueId> {
        let elem_t = self.type_of(elem);
        let list = self.list_of(*elem);
        let order_t = self.type_of(order_ty);
        let greater = VariantId::GREATER;
        let greater = self.int(Type::I32, greater.index());
        let order = Order {
            callee,
            elem: *elem,
            order_t,
            order: self.enum_of(order_ty, TyConId::ORDER),
            greater,
            ints: self.int_comparator(callee),
        };
        let counted = self.counts.counted(elem);
        let zero = self.int(Type::I64, 0);
        let one = self.int(Type::I64, 1);
        let two = self.int(Type::I64, 2);
        let get = |l: &mut Self, array: ValueId, index: ValueId| {
            l.emit(elem_t, |dest| Inst::ArrayGet {
                dest,
                ty: list,
                array,
                index,
            })
        };

        // The scan answers `1` for a list in order, `2` for one strictly
        // descending, and `0` at the first pair that is neither. `up` goes on
        // while no pair falls and `down` while every pair does, and a first
        // pair that falls turns `up` into `down`.
        let scanned = self.block(&[Type::I64]);
        let up = self.block(&[Type::I64]);
        let down = self.block(&[Type::I64]);
        self.set_term(Term::Jump(Target::new(up, vec![one])));
        for (scan, done, keeps_on) in [(up, one, BinOp::Ne), (down, two, BinOp::Eq)] {
            self.cur = scan;
            let at = *self.code.get(scan).params.first()?;
            let going = self.bin(BinOp::Lt, Prim::U64, at, n);
            let next = self.block(&[]);
            self.set_term(Term::Branch {
                cond: going,
                then: Target::to(next),
                else_: Target::new(scanned, vec![done]),
            });
            self.cur = next;
            let before = self.bin(BinOp::Sub, Prim::I64, at, one);
            let x = get(self, xs, before);
            let y = get(self, xs, at);
            let more = self.order(&order, keeps_on, x, y);
            let again = self.block(&[]);
            let stopped = self.block(&[]);
            self.set_term(Term::Branch {
                cond: more,
                then: Target::to(again),
                else_: Target::to(stopped),
            });
            self.cur = again;
            let at1 = self.add_one(at);
            self.set_term(Term::Jump(Target::new(scan, vec![at1])));
            self.cur = stopped;
            let neither = Target::new(scanned, vec![zero]);
            if scan == up {
                let first = self.bin(BinOp::Eq, Prim::I64, at, one);
                let falls = Target::new(down, vec![two]);
                self.set_term(Term::Branch {
                    cond: first,
                    then: falls,
                    else_: neither,
                });
            } else {
                self.set_term(Term::Jump(neither));
            }
        }
        self.cur = scanned;
        let shape = *self.code.get(scanned).params.first()?;

        // The list's own block, or a copy, reversed where it descends: the
        // answer as it is unless the scan stopped short.
        let a0 = self.call_intrinsic(list_t, ret, "sort.claim", Box::new([xs, shape]));
        let (finished, [answer]) = self.code.block_of([list_t]);
        let unsorted = self.bin(BinOp::Eq, Prim::I64, shape, zero);
        let runs_start = self.block(&[]);
        self.set_term(Term::Branch {
            cond: unsorted,
            then: Target::to(runs_start),
            else_: Target::new(finished, vec![a0]),
        });
        self.cur = runs_start;
        let b0 = self.emit(list_t, |dest| Inst::ArrayAlloc {
            dest,
            ty: list,
            len: n,
            partial: false,
        });
        // The copy is only for the release at the end to walk, and a release
        // walks nothing in a block of uncounted elements.
        if counted {
            let copy = self.walk(n, &[]);
            let e = get(self, a0, copy.i);
            self.push(Inst::IncRef { value: e });
            self.push(Inst::ArraySet {
                array: b0,
                ty: list,
                index: copy.i,
                value: e,
            });
            self.again(&copy, Vec::new());
            self.end(&copy);
        }
        let (widths, widths_in) = self.code.block_of([Type::I64, list_t, list_t]);

        // Each run of `SORT_RUN` in `a0`, by insertion: `a0[i]` moves left
        // past every element of its run that is `Greater`.
        let run_mask = self.int(Type::I64, SORT_RUN - 1);
        let ins = self.walk(n, &[]);
        let i = ins.i;
        let into_run = self.bin(BinOp::BitAnd, Prim::I64, i, run_mask);
        let run_lo = self.bin(BinOp::Sub, Prim::I64, i, into_run);
        let first = self.bin(BinOp::Eq, Prim::I64, into_run, zero);
        let inserted = self.block(&[]);
        let insert = self.block(&[]);
        self.set_term(Term::Branch {
            cond: first,
            then: Target::to(inserted),
            else_: Target::to(insert),
        });
        self.cur = insert;
        let x = get(self, a0, i);
        let shift = self.block(&[Type::I64]);
        self.set_term(Term::Jump(Target::new(shift, vec![i])));
        self.cur = shift;
        let j = *self.code.get(shift).params.first()?;
        let at_lo = self.bin(BinOp::Ge, Prim::U64, run_lo, j);
        let place = self.block(&[Type::I64]);
        let look = self.block(&[]);
        self.set_term(Term::Branch {
            cond: at_lo,
            then: Target::new(place, vec![j]),
            else_: Target::to(look),
        });
        self.cur = look;
        let j1 = self.bin(BinOp::Sub, Prim::I64, j, one);
        let y = get(self, a0, j1);
        let stays = self.order(&order, BinOp::Ne, y, x);
        let moved = self.block(&[]);
        self.set_term(Term::Branch {
            cond: stays,
            then: Target::new(place, vec![j]),
            else_: Target::to(moved),
        });
        self.cur = moved;
        self.push(Inst::ArraySet {
            array: a0,
            ty: list,
            index: j,
            value: y,
        });
        self.set_term(Term::Jump(Target::new(shift, vec![j1])));
        self.cur = place;
        let k = *self.code.get(place).params.first()?;
        self.push(Inst::ArraySet {
            array: a0,
            ty: list,
            index: k,
            value: x,
        });
        self.set_term(Term::Jump(Target::to(inserted)));
        self.cur = inserted;
        self.again(&ins, Vec::new());
        self.end(&ins);

        // `w = SORT_RUN, 2 * SORT_RUN, ...`, reading `a` and writing `b`.
        let run_len = self.int(Type::I64, SORT_RUN);
        self.set_term(Term::Jump(Target::new(widths, vec![run_len, a0, b0])));
        self.cur = widths;
        let [w, a, b] = widths_in;
        let sorted = self.bin(BinOp::Ge, Prim::U64, w, n);
        let exit = self.block(&[]);
        let pass = self.block(&[]);
        self.set_term(Term::Branch {
            cond: sorted,
            then: Target::to(exit),
            else_: Target::to(pass),
        });
        self.cur = pass;
        let span = self.add(w, w);

        // One pass: `lo = 0, 2w, 4w, ...`.
        let runs = self.block(&[Type::I64]);
        self.set_term(Term::Jump(Target::new(runs, vec![zero])));
        self.cur = runs;
        let lo = *self.code.get(runs).params.first()?;
        let passed = self.bin(BinOp::Ge, Prim::U64, lo, n);
        let swap = self.block(&[]);
        let run = self.block(&[]);
        self.set_term(Term::Branch {
            cond: passed,
            then: Target::to(swap),
            else_: Target::to(run),
        });
        self.cur = swap;
        self.set_term(Term::Jump(Target::new(widths, vec![span, b, a])));
        self.cur = run;
        let lo_w = self.add(lo, w);
        let mid = self.shorter(lo_w, n);
        let lo_span = self.add(lo, span);
        let hi = self.shorter(lo_span, n);
        let next_run = self.block(&[]);
        let copied = self.block(&[]);
        let paired = self.block(&[]);
        let crossed = self.block(&[]);
        let swapped = self.block(&[]);
        let merging = self.block(&[]);
        // A run with no partner to its right, or two in order, is copied.
        let lone = self.bin(BinOp::Ge, Prim::U64, mid, hi);
        self.set_term(Term::Branch {
            cond: lone,
            then: Target::to(copied),
            else_: Target::to(paired),
        });
        self.cur = paired;
        let mid1 = self.bin(BinOp::Sub, Prim::I64, mid, one);
        let left_last = get(self, a, mid1);
        let right_first = get(self, a, mid);
        let in_order = self.order(&order, BinOp::Ne, left_last, right_first);
        self.set_term(Term::Branch {
            cond: in_order,
            then: Target::to(copied),
            else_: Target::to(crossed),
        });
        // The right run's last sorts before the left run's first, so every
        // right element sorts strictly before every left one.
        self.cur = crossed;
        let hi1 = self.bin(BinOp::Sub, Prim::I64, hi, one);
        let left_first = get(self, a, lo);
        let right_last = get(self, a, hi1);
        let reversed = self.order(&order, BinOp::Eq, left_first, right_last);
        self.set_term(Term::Branch {
            cond: reversed,
            then: Target::to(swapped),
            else_: Target::to(merging),
        });

        // One copy loop serves every run moved whole: `len` elements from
        // `a[from..]` to `b[to..]`, then `rest` more from `a[rest_from..]`.
        let (copy, copy_in) = self.code.block_of([Type::I64; 5]);
        self.cur = copied;
        let len = self.bin(BinOp::Sub, Prim::I64, hi, lo);
        self.set_term(Term::Jump(Target::new(copy, vec![lo, lo, len, zero, zero])));
        self.cur = swapped;
        let right_len = self.bin(BinOp::Sub, Prim::I64, hi, mid);
        let left_len = self.bin(BinOp::Sub, Prim::I64, mid, lo);
        self.set_term(Term::Jump(Target::new(
            copy,
            vec![mid, lo, right_len, left_len, lo],
        )));
        self.cur = copy;
        let [from, to, len, rest, rest_from] = copy_in;
        let moving = self.walk(len, &[]);
        let at = self.add(from, moving.i);
        let e = get(self, a, at);
        let dest_at = self.add(to, moving.i);
        self.push(Inst::ArraySet {
            array: b,
            ty: list,
            index: dest_at,
            value: e,
        });
        self.again(&moving, Vec::new());
        self.end(&moving);
        let after = self.add(to, len);
        let done = self.bin(BinOp::Eq, Prim::I64, rest, zero);
        self.set_term(Term::Branch {
            cond: done,
            then: Target::to(next_run),
            else_: Target::new(copy, vec![rest_from, after, rest, zero, zero]),
        });
        self.cur = next_run;
        self.set_term(Term::Jump(Target::new(runs, vec![lo_span])));
        self.cur = merging;

        // One merge: `a[lo..mid)` and `a[mid..hi)` into `b[lo..hi)`, both
        // non-empty. Once one side runs out, the copy loop moves the other.
        let (merge, merge_in) = self.code.block_of([Type::I64; 3]);
        self.set_term(Term::Jump(Target::new(merge, vec![lo, mid, lo])));
        self.cur = merge;
        let [li, ri, out] = merge_in;
        // Before the test, so that the branch follows the comparison it reads
        // and the two are one instruction.
        let out1 = self.add_one(out);
        let x = get(self, a, li);
        let y = get(self, a, ri);
        let right_first = self.order(&order, BinOp::Eq, x, y);
        let (take_right, take_left) = self.fork(right_first);
        for (side, from, end) in [(take_left, li, mid), (take_right, ri, hi)] {
            self.cur = side;
            // Read again rather than kept across the call: the copy-and-patch
            // backend runs about 5% faster on a shuffled list.
            let e = get(self, a, from);
            self.push(Inst::ArraySet {
                array: b,
                ty: list,
                index: out,
                value: e,
            });
            let from1 = self.add_one(from);
            let going = self.bin(BinOp::Lt, Prim::U64, from1, end);
            let more = if side == take_left {
                vec![from1, ri, out1]
            } else {
                vec![li, from1, out1]
            };
            // `out1` handed on both ways, the way back first: the
            // copy-and-patch backend gives it `out`'s slot, and the way out
            // copies it from there.
            let (tail, [placed]) = self.code.block_of([Type::I64]);
            self.set_term(Term::Branch {
                cond: going,
                then: Target::new(merge, more),
                else_: Target::new(tail, vec![out1]),
            });
            // The other side's rest, copied.
            self.cur = tail;
            let (other, other_end) = if side == take_left {
                (ri, hi)
            } else {
                (li, mid)
            };
            let rest = self.bin(BinOp::Sub, Prim::I64, other_end, other);
            self.set_term(Term::Jump(Target::new(
                copy,
                vec![other, placed, rest, zero, zero],
            )));
        }

        self.cur = exit;
        self.push(Inst::DecRef { value: b });
        self.set_term(Term::Jump(Target::new(finished, vec![a])));
        self.cur = finished;
        Some(answer)
    }

    /// `order(x, y)`'s tag `op` `Greater`: [`BinOp::Eq`] asks whether `y` sorts
    /// strictly before `x`, and [`BinOp::Ne`] whether it doesn't.
    fn order(&mut self, order: &Order<'_>, op: BinOp, x: ValueId, y: ValueId) -> ValueId {
        // `compare(x, y) == .Greater` is `x > y`, and `!=` is `x <= y`.
        if let Some((prim, swapped)) = order.ints {
            let (x, y) = if swapped { (y, x) } else { (x, y) };
            let op = if op == BinOp::Eq {
                BinOp::Gt
            } else {
                BinOp::Le
            };
            return self.bin(op, prim, x, y);
        }
        let args = vec![
            Arg {
                value: x,
                ty: order.elem,
                owned: false,
            },
            Arg {
                value: y,
                ty: order.elem,
                owned: false,
            },
        ];
        let o = self.step(order.callee, args, order.order_t);
        let tag = self.emit(Type::I32, |dest| Inst::GetTag {
            dest,
            ty: order.order,
            agg: o,
        });
        self.bin(op, Prim::I32, tag, order.greater)
    }

    /// The integer a comparator compares, where its whole body is `compare` at
    /// an integer of its two parameters, `a.compare(b)` or `b.compare(a)`, and
    /// whether it is the second. Then a sort's test of its answer is a test of
    /// the two integers, and its loops call nothing: `sort` on `[Int]` hands
    /// `sortBy` such a lambda. Only a comparator of this function's own unit,
    /// whose fingerprint covers the body read here; not 128-bit integers, which
    /// compare through the runtime.
    fn int_comparator(&self, callee: &Via) -> Option<(Prim, bool)> {
        let Via::Direct { func, .. } = callee else {
            return None;
        };
        if *self.unit_of.get(*func) != self.unit {
            return None;
        }
        let g = self.program.funcs.get(*func);
        let mut body: &Expr = g.body()?;
        while let ExprKind::Block {
            stmts,
            tail: Some(tail),
        } = &body.kind
        {
            if !stmts.is_empty() {
                return None;
            }
            body = &**tail;
        }
        let ExprKind::CallFunc { func: c, args } = &body.kind else {
            return None;
        };
        let FuncKind::Intrinsic(key) = &self.program.funcs.get(*c).kind else {
            return None;
        };
        let (intrinsic_keys::Num::Int(int), "compare") = intrinsic_keys::number_key(key)? else {
            return None;
        };
        if matches!(int, IntPrim::I128 | IntPrim::U128) {
            return None;
        }
        let local = |e: &Expr| match &e.kind {
            ExprKind::Local(l) => Some(*l),
            _ => None,
        };
        let (x, y) = (local(args.first()?)?, local(args.get(1)?)?);
        let (a, b) = (*g.params.iter().nth_back(1)?, *g.params.last()?);
        let swapped = match (x == a && y == b, x == b && y == a) {
            (true, _) => false,
            (_, true) => true,
            _ => return None,
        };
        Some((int.scalar().prim(), swapped))
    }

    /// `lhs op rhs`: a `Bool` for a comparison, and an `I64` otherwise.
    fn bin(&mut self, op: BinOp, prim: Prim, lhs: ValueId, rhs: ValueId) -> ValueId {
        let ty = if op.is_comparison() {
            Type::I1
        } else {
            Type::I64
        };
        self.emit(ty, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op,
            prim,
            lhs,
            rhs,
        })
    }

    /// The shorter of two lengths, as a join.
    fn shorter(&mut self, a: ValueId, b: ValueId) -> ValueId {
        let first = self.emit(Type::I1, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Lt,
            prim: Prim::I64,
            lhs: a,
            rhs: b,
        });
        let join = self.block(&[Type::I64]);
        let (left, right) = self.fork(first);
        self.cur = left;
        self.set_term(Term::Jump(Target::new(join, vec![a])));
        self.cur = right;
        self.set_term(Term::Jump(Target::new(join, vec![b])));
        self.cur = join;
        self.code.get(join).params.first().copied().unwrap_or(a)
    }

    fn add(&mut self, a: ValueId, b: ValueId) -> ValueId {
        self.emit(Type::I64, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Add,
            prim: Prim::I64,
            lhs: a,
            rhs: b,
        })
    }

    /// `list.at(xs, i)`: direct indexed element access.
    ///
    /// When `buri-verify` statically proved `0 <= i && i < xs.length()` at
    /// `span` (`--release`), this emits a bare `ArrayGet` with zero bounds
    /// check and zero `Option` wrapper. In dev builds (unverified), it checks
    /// bounds and aborts cleanly on out-of-bounds.
    fn list_at(
        &mut self,
        vals: &[ValueId],
        tys: &[Ty],
        _ret: &Ty,
        span: crate::diagnostics::Span,
    ) -> Option<ValueId> {
        let (&xs, &i) = (vals.first()?, vals.get(1)?);
        let elem = elem_of(tys.first()?)?;
        let elem_t = self.type_of(&elem);
        if self.program.verified.unchecked_at.contains(&span) {
            let t = self.list_of(elem);
            let e = self.emit(elem_t, |dest| Inst::ArrayGet {
                dest,
                ty: t,
                array: xs,
                index: i,
            });
            if self.counts.counted(&elem) {
                self.push(Inst::IncRef { value: e });
            }
            return Some(e);
        }
        let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let outside = self.emit(Type::I1, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Ge,
            prim: Prim::U64,
            lhs: i,
            rhs: n,
        });
        let (oob, found) = self.fork(outside);
        self.cur = oob;
        self.push(Inst::Abort {
            message: "index out of bounds".into(),
        });
        self.set_term(Term::Unreachable);
        self.cur = found;
        let t = self.list_of(elem);
        let e = self.emit(elem_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: i,
        });
        if self.counts.counted(&elem) {
            self.push(Inst::IncRef { value: e });
        }
        Some(e)
    }

    /// `list.get(xs, i)`: the bounds test and the load `xs[i]` lowers to, with
    /// the retain that makes the `Option` a second owner of the element.
    ///
    /// One unsigned comparison covers both bounds: a negative index is a very
    /// large unsigned one. The element is the `else` arm, for [`FnLower::walk`]'s
    /// reason.
    fn list_get(&mut self, vals: &[ValueId], tys: &[Ty], ret: &Ty) -> Option<ValueId> {
        let (&xs, &i) = (vals.first()?, vals.get(1)?);
        let elem = elem_of(tys.first()?)?;
        let (elem_t, ret_t) = (self.type_of(&elem), self.type_of(ret));
        let some = VariantId::SOME;
        let none = VariantId::NONE;
        let n = self.emit(Type::I64, |dest| Inst::ArrayLen { dest, array: xs });
        let outside = self.emit(Type::I1, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Ge,
            prim: Prim::U64,
            lhs: i,
            rhs: n,
        });
        let exit = self.block(&[ret_t]);
        let (missing, found) = self.fork(outside);
        self.cur = found;
        let t = self.list_of(elem);
        let e = self.emit(elem_t, |dest| Inst::ArrayGet {
            dest,
            ty: t,
            array: xs,
            index: i,
        });
        if self.counts.counted(&elem) {
            self.push(Inst::IncRef { value: e });
        }
        let t = self.enum_of(ret, TyConId::OPTION);
        let v = self.emit(ret_t, |dest| Inst::MakeEnum {
            dest,
            ty: t,
            variant: some,
            fields: vec![e],
        });
        self.set_term(Term::Jump(Target::new(exit, vec![v])));
        self.cur = missing;
        let t = self.enum_of(ret, TyConId::OPTION);
        let v = self.emit(ret_t, |dest| Inst::MakeEnum {
            dest,
            ty: t,
            variant: none,
            fields: Vec::new(),
        });
        self.set_term(Term::Jump(Target::new(exit, vec![v])));
        self.cur = exit;
        self.code.get(exit).params.first().copied()
    }

    /// How the loop calls its step: directly where the call site names a
    /// function this lowering can call, through the thunk otherwise.
    fn callee(&mut self, f: ValueId, step: Option<Named>) -> Via {
        let thunk = Via::Thunk(f);
        let Some(Named { func, env }) = step else {
            return thunk;
        };
        let g = self.program.funcs.get(func);
        // An intrinsic has no body to call. A step named by reference is never
        // a merged tail-call group, which only its members' forwarders call.
        // An unpacked lambda always has one.
        if !matches!(g.kind, FuncKind::Body(_)) {
            return thunk;
        }
        // A function passed by name takes the step's own parameters, and so
        // does a lambda that captured nothing: `middle::known_calls` dropped
        // the environment it took.
        let lead = match env {
            Env::Captures(captures) => captures,
            Env::None => Vec::new(),
        };
        // The column `lower::facts` copies onto the callee.
        let own = self.plan.func(func).params.clone();
        Via::Direct { func, lead, own }
    }

    /// One call of the step, with the counts its convention needs on each side.
    fn step(&mut self, callee: &Via, mut args: Vec<Arg>, ret: Type) -> ValueId {
        let (owns, lead): (&[Ownership], &[(ValueId, Ty)]) = match callee {
            Via::Direct { own, lead, .. } => (own, lead),
            Via::Thunk(_) => (&[], &[]),
        };
        let lead = lead.iter().map(|&(value, ty)| Arg {
            value,
            ty,
            owned: false,
        });
        args.splice(0..0, lead);
        let mut release = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if !self.counts.counted(&a.ty) {
                continue;
            }
            match (owns.get(i).copied().unwrap_or(Ownership::Own), a.owned) {
                (Ownership::Own, false) => self.push(Inst::IncRef { value: a.value }),
                (Ownership::Borrow, true) => release.push(a.value),
                _ => {}
            }
        }
        let values: Vec<ValueId> = args.iter().map(|a| a.value).collect();
        let r = match callee {
            Via::Direct { func, .. } => {
                let func = *func;
                let v = self.emit(ret, |dest| Inst::Call {
                    dest,
                    func,
                    args: values,
                });
                self.steps.push(v);
                v
            }
            Via::Thunk(f) => {
                let callee = *f;
                self.emit(ret, |dest| Inst::CallIndirect {
                    dest,
                    callee,
                    args: values,
                })
            }
        };
        for value in release {
            self.push(Inst::DecRef { value });
        }
        r
    }

    /// Opens `for i in 0..n`, carrying `carried`, and leaves the lowering in
    /// the body. The header's branch is set by [`FnLower::end`], once the
    /// block after the loop exists.
    ///
    /// Every branch a loop here makes puts the path that **continues** the
    /// loop in its `else` arm. The stencil backend lays blocks out in reverse
    /// postorder, `then` first, which puts the `else` arm right after the
    /// test, and a branch to the block laid out next costs nothing.
    fn walk(&mut self, n: ValueId, carried: &[ValueId]) -> Walk {
        self.walk_over(None, n, Prim::U64, carried)
    }

    /// [`FnLower::walk`] from `from` rather than 0, with `i >= n` compared
    /// as `prim`.
    fn walk_over(
        &mut self,
        from: Option<ValueId>,
        n: ValueId,
        prim: Prim,
        carried: &[ValueId],
    ) -> Walk {
        let zero = match from {
            Some(v) => v,
            None => self.int(Type::I64, 0),
        };
        let mut types = vec![Type::I64];
        types.extend(carried.iter().map(|v| self.code.ty_of(*v)));
        let header = self.block(&types);
        let mut first = vec![zero];
        first.extend_from_slice(carried);
        self.set_term(Term::Jump(Target::new(header, first)));
        self.cur = header;
        let params = self.code.get(header).params.clone();
        let (i, vars) = match params.split_first() {
            Some((i, vars)) => (*i, vars.to_vec()),
            None => (zero, Vec::new()),
        };
        // Unsigned, which is the same answer for an index and a length, and
        // is the comparison the stencil backend fuses with the increment.
        let ended = self.emit(Type::I1, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Ge,
            prim,
            lhs: i,
            rhs: n,
        });
        let body = self.block(&[]);
        self.cur = body;
        Walk {
            header,
            body,
            i,
            vars,
            ended,
        }
    }

    /// The back edge, from the current block, with the next iteration's
    /// carried values. Each arm of a body that forks takes its own, so that
    /// every carried value is a temporary the backend can give its parameter's
    /// slot.
    fn again(&mut self, w: &Walk, carried: Vec<ValueId>) {
        let i1 = self.add_one(w.i);
        let mut args = vec![i1];
        args.extend(carried);
        self.set_term(Term::Jump(Target::new(w.header, args)));
    }

    /// Closes the loop, and leaves the lowering in the block after it.
    fn end(&mut self, w: &Walk) {
        let done = self.block(&[]);
        self.code.get_mut(w.header).term = Term::Branch {
            cond: w.ended,
            then: Target::to(done),
            else_: Target::to(w.body),
        };
        self.cur = done;
    }

    /// Two arms on `cond`: `(then, else)`.
    fn fork(&mut self, cond: ValueId) -> (BlockId, BlockId) {
        let then = self.block(&[]);
        let else_ = self.block(&[]);
        self.set_term(Term::Branch {
            cond,
            then: Target::to(then),
            else_: Target::to(else_),
        });
        (then, else_)
    }

    /// How many elements `list.range(ctx, lo, hi)` has: `hi - lo`, or 0
    /// where `hi <= lo`. A length past [`LONGEST_RANGE`] stops the program
    /// as building the range's block would have: out of memory.
    fn range_length(&mut self, lo: ValueId, hi: ValueId) -> ValueId {
        let compare = |l: &mut Self, op: BinOp, prim: Prim, lhs: ValueId, rhs: ValueId| {
            l.emit(Type::I1, |dest| Inst::Binary {
                site: Site::NONE,
                dest,
                op,
                prim,
                lhs,
                rhs,
            })
        };
        let (join, n) = self.join(Type::I64);
        let more = compare(self, BinOp::Lt, Prim::I64, lo, hi);
        let (some, none) = self.fork(more);
        self.cur = none;
        let zero = self.int(Type::I64, 0);
        self.set_term(Term::Jump(Target::new(join, vec![zero])));
        self.cur = some;
        let d = self.emit(Type::I64, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Sub,
            prim: Prim::I64,
            lhs: hi,
            rhs: lo,
        });
        let longest = self.int(Type::I64, LONGEST_RANGE);
        let over = compare(self, BinOp::Gt, Prim::U64, d, longest);
        let (big, fits) = self.fork(over);
        self.cur = big;
        self.push(Inst::Abort {
            message: "out of memory: could not allocate a range that long".into(),
        });
        self.set_term(Term::Unreachable);
        self.cur = fits;
        self.set_term(Term::Jump(Target::new(join, vec![d])));
        self.cur = join;
        n
    }

    fn add_one(&mut self, v: ValueId) -> ValueId {
        let one = self.int(Type::I64, 1);
        self.emit(Type::I64, |dest| Inst::Binary {
            site: Site::NONE,
            dest,
            op: BinOp::Add,
            prim: Prim::I64,
            lhs: v,
            rhs: one,
        })
    }
}
