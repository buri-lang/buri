//! A derived `Show`, `Equal`, `Ordered` or `Hash` whose shape reaches a
//! hand-written one.
//!
//! A derive is a structural intrinsic over a type descriptor, and a descriptor
//! knows shapes, not `impl`s. So a field whose type has its own `impl Show` was
//! printed field by field, and a secret type's `"***"` never ran (#258).
//!
//! Where a derive reaches a hand-written `impl` of the same trait, this
//! generates the derive as an ordinary function instead, one level of the type
//! at a time. Each component is a trait call: a hand-written one calls the
//! `impl`, and anything else goes back through `structural_call`, so the parts
//! of the shape that are derived all the way down keep their intrinsic. Every
//! backend compiles the result as it compiles any other function.
//!
//! Two places read a value whose `T` carries no bound at all: the test report,
//! which prints it, and a signal's write, which compares it. Each goes through
//! the same generated functions, walking a type with no `impl` as well, so a
//! secret inside a struct with no `Show` still prints `***` in a failure.
//!
//! The renderings and orders are the intrinsic's: `Name { f: .. }`, variants in
//! declaration order, `None` before `Some`. A hash only has to agree with
//! itself, so it hashes a tuple of the components with each hand-written one
//! replaced by its own hash.

use super::{Func, Key, Monomorphizer};
use crate::compiler::middle::derives::{EXPECTED_SHOWN, REPORT_SHOWN};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::typed::{
    self, ArrayRest, ExprKind, FieldPat, PatKind, Pattern, TemplatePart,
};
use crate::compiler::semantics::types::*;
use crate::diagnostics::{Invariant as _, Span};
use crate::hash::Map as HashMap;

type Expr = typed::Expr;

/// What `Show` renders a value with no shape as, where a report walks a value
/// holding one: a function or a context. Never the function's code or the
/// context's bindings, which may hold a secret.
fn shapeless_shown(ty: &Ty) -> Option<&'static str> {
    match ty.kind() {
        TyKind::Fn(..) => Some("<function>"),
        TyKind::Ctx(..) => Some("<context>"),
        _ => None,
    }
}

/// The four traits this covers. `ToJson` and `FromJson` cannot be written by
/// hand, and the operator traits derive only on a primitive.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Op {
    Show,
    Equal,
    Compare,
    Hash,
}

impl Op {
    fn of(name: &str) -> Option<Op> {
        [Op::Show, Op::Equal, Op::Compare, Op::Hash]
            .into_iter()
            .find(|op| op.name() == name)
    }

    /// The trait's name in `core/order`.
    fn name(self) -> &'static str {
        match self {
            Op::Show => "Show",
            Op::Equal => "Equal",
            Op::Compare => "Ordered",
            Op::Hash => "Hash",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Op::Show => "show",
            Op::Equal => "equal",
            Op::Compare => "compare",
            Op::Hash => "hash",
        }
    }

    fn binary(self) -> bool {
        matches!(self, Op::Equal | Op::Compare)
    }
}

/// A trait this module generates, with the operation it is. Only
/// [`Monomorphizer::derivable`] makes one, so a generated function's trait
/// always has an [`Op`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Derivable {
    trait_id: TraitId,
    op: Op,
}

/// `Order`'s variants, in its declaration order.
const LESS: VariantId = VariantId::declared(0);
const EQUAL: VariantId = VariantId::declared(1);
const GREATER: VariantId = VariantId::declared(2);

/// One generated function being built.
struct Deriving {
    trait_id: TraitId,
    op: Op,
    /// What the function returns, which is always a type with no arguments.
    ret_con: TyConId,
    ret: Ty,
    /// `Show`'s context, which every component's `show` is handed.
    ctx: Option<(LocalId, Ty)>,
    /// Walks a component with no `impl` of the trait to the hand-written ones
    /// inside it, for a `T` with no bound: the test report's `Show` and a
    /// signal's `Equal`. A derive's components all have an `impl`.
    unbounded: bool,
}

impl Deriving {
    fn derivable(&self) -> Derivable {
        Derivable {
            trait_id: self.trait_id,
            op: self.op,
        }
    }
}

/// One component of a struct, tuple or variant.
struct Part {
    name: String,
    ty: Ty,
}

/// What a worker is handed besides the value: for `Show`, the string so far
/// and the closing text still owed after the value, innermost last
/// ([`Monomorphizer::rendered`]); for `Hash`, the hash so far
/// ([`Monomorphizer::hashed`]).
#[derive(Clone)]
struct Sink {
    acc: Expr,
    close: Option<Expr>,
}

/// One piece of a `Show`'s rendering ([`Monomorphizer::rendered`]).
enum Piece {
    Text(String),
    /// A component's rendering, already a string.
    Shown(Expr),
    /// A component that can hold itself, which its own worker appends
    /// (`Key::DerivedInto`).
    Into(Ty, Expr),
}

/// A tuple's components, as a record's unnamed fields.
fn tuple_parts(es: &[Ty]) -> Vec<Part> {
    es.iter()
        .map(|t| Part {
            name: String::new(),
            ty: *t,
        })
        .collect()
}

fn local(id: LocalId, ty: Ty) -> Expr {
    Expr::new(ExprKind::Local(id), ty, Span::NONE)
}

fn bind(id: LocalId, ty: Ty) -> Pattern {
    Pattern {
        kind: PatKind::Bind {
            local: id,
            sub: None,
        },
        ty,
        span: Span::NONE,
    }
}

fn wild(ty: Ty) -> Pattern {
    Pattern {
        kind: PatKind::Wild,
        ty,
        span: Span::NONE,
    }
}

fn arm(pattern: Pattern, body: Expr) -> typed::Arm {
    typed::Arm {
        pattern,
        guard: None,
        body,
        span: Span::NONE,
    }
}

fn match_(scrutinee: Expr, arms: Vec<typed::Arm>, ty: Ty) -> Expr {
    Expr::new(
        ExprKind::Match {
            scrutinee: Box::new(scrutinee),
            arms,
        },
        ty,
        Span::NONE,
    )
}

fn call(slot: FuncIdx, args: Vec<Expr>, ret: Ty) -> Expr {
    Expr::new(ExprKind::CallFunc { func: slot, args }, ret, Span::NONE)
}

fn project(base: Expr, index: FieldId, tuple: bool, ty: Ty) -> Expr {
    let kind = if tuple {
        ExprKind::TupleIndex {
            base: Box::new(base),
            index,
        }
    } else {
        ExprKind::Field {
            base: Box::new(base),
            index,
        }
    };
    Expr::new(kind, ty, Span::NONE)
}

fn array_pattern(elem: Ty, elems: Vec<Pattern>, rest: ArrayRest) -> Pattern {
    Pattern {
        kind: PatKind::Array { elem, elems, rest },
        ty: Ty::array(elem),
        span: Span::NONE,
    }
}

impl Monomorphizer<'_> {
    /// The derive at `recv`, as a call to a generated function, where its shape
    /// reaches a hand-written `impl` of the trait. `None` where it does not, and
    /// the structural intrinsic is the whole answer.
    pub(super) fn hand_written_derive(
        &mut self,
        trait_id: TraitId,
        recv: &Ty,
        args: &[Expr],
    ) -> Option<ExprKind> {
        let derive = self.derivable(trait_id)?;
        if !self.reaches_hand_written(trait_id, recv, false) {
            return None;
        }
        let ctx = if derive.op == Op::Show {
            Some(args.get(1)?.ty)
        } else {
            None
        };
        let slot = self.request(Key::Derived {
            derive,
            ty: *recv,
            ctx,
            unbounded: false,
        });
        Some(ExprKind::CallFunc {
            func: slot,
            args: args.to_vec(),
        })
    }

    /// `trait_name`'s method at `ty`, for a `T` that carries no bound on it:
    /// the type's own `impl` where that is written by hand, and otherwise a walk
    /// of its shape that calls each hand-written one it reaches. `None` where
    /// it reaches none, and walking by shape is the whole answer.
    ///
    /// `ctx` is `Show`'s context type. The test report and a signal's write are
    /// the two callers: neither may require the trait, so a type with no `impl`
    /// is walked as it always was. Answers the generated function.
    fn unbounded_fn(&mut self, op: Op, ty: Ty, ctx: Option<Ty>) -> Option<FuncIdx> {
        let trait_id = self.order_trait(op)?;
        let opaque = self.opaque(trait_id, &ty);
        let walked =
            self.hand_written(trait_id, &ty) || self.reaches_hand_written(trait_id, &ty, true);
        // A function has no shape to walk. `Show` renders one as
        // [`shapeless_shown`] says, never as its code, so a value holding one is
        // walked here; a comparison keeps the one it had.
        let keep = if op == Op::Show {
            walked || opaque
        } else {
            walked && !opaque
        };
        if !keep {
            return None;
        }
        let slot = self.request(Key::Derived {
            derive: Derivable { trait_id, op },
            ty,
            ctx,
            unbounded: true,
        });
        Some(slot)
    }

    /// `core/order`'s trait that `op` is the method of.
    fn order_trait(&self, op: Op) -> Option<TraitId> {
        let module_paths = &self.module_paths;
        let (trait_id, _) = self.tables().traits.entries().find(|(_, t)| {
            t.name == op.name()
                && module_paths
                    .get(t.module.index())
                    .is_some_and(|m| m == "core/order")
        })?;
        Some(trait_id)
    }

    /// Gives `testing_assert.report` or `failExpected` at `slot` a body that
    /// renders its values through `Show`, where their type reaches a
    /// hand-written one. A secret's `"***"` is then what a failure prints.
    ///
    /// The body is the one `middle::derives` gives the intrinsic natively, so
    /// every backend lowers it the same way. `Show` is handed a `Scope`, the
    /// allocator that charges nothing, because the report has no context.
    pub(super) fn report_through_show(&mut self, f: &mut Func, key: &str) -> bool {
        // `report(passed, kind, actual, expected)` and `failExpected(kind, got)`.
        let (passed, kind, value, values, shown_key) = match (key, f.params.as_slice()) {
            ("testing_assert.report", &[passed, kind, actual, expected]) => (
                Some(passed),
                kind,
                actual,
                vec![actual, expected],
                REPORT_SHOWN,
            ),
            ("testing_assert.failExpected", &[kind, got]) => {
                (None, kind, got, vec![got], EXPECTED_SHOWN)
            }
            _ => return false,
        };
        let scope = TyConId::SCOPE;
        let str_ty = f.locals.get(kind).ty;
        // A reporter's values are of one type.
        let ty = f.locals.get(value).ty;
        let scope_ty = Ty::con(scope, []);
        let Some(show) = self.unbounded_fn(Op::Show, ty, Some(scope_ty)) else {
            return false;
        };
        let ctx = Expr::new(
            ExprKind::StructLit {
                con: scope,
                targs: Vec::new(),
                fields: vec![self.int_lit(0)],
            },
            scope_ty,
            Span::NONE,
        );
        let mut args = vec![local(kind, str_ty)];
        args.extend(
            values
                .iter()
                .map(|i| call(show, vec![local(*i, ty), ctx.clone()], str_ty)),
        );
        let ret = f.ret;
        let shown = Expr::new(
            ExprKind::Intrinsic {
                name: shown_key.into(),
                targs: Box::default(),
                args,
            },
            ret,
            Span::NONE,
        );
        // `report` renders only on the branch that fails.
        let body = if let Some(passed) = passed {
            Expr::new(
                ExprKind::If {
                    cond: Box::new(local(passed, self.tables().prim(Prim::Bool))),
                    then: Box::new(Expr::new(ExprKind::Unit, ret, Span::NONE)),
                    else_: Box::new(shown),
                },
                ret,
                Span::NONE,
            )
        } else {
            shown
        };
        f.set_body(body);
        true
    }

    /// Records the comparison a reactive cell of `ty` is written with, where
    /// `ty` reaches a hand-written `Equal` or has no `Equal` at all, which
    /// makes every write a change. A cell whose type's `Equal` is derived all
    /// the way down compares by shape, which is the same answer.
    ///
    /// Asked once per write key and type. A second key writing the same type
    /// asks again and gets the same function: `request` answers a key
    /// it has seen with the function it made then.
    pub(super) fn cell_through_equal(&mut self, ty: Ty) {
        let trait_id = TraitId::EQUAL;
        let f = match self.unbounded_fn(Op::Equal, ty, None) {
            None if !self.satisfies_once(trait_id, &ty) => Some(self.request(Key::Derived {
                derive: Derivable {
                    trait_id,
                    op: Op::Equal,
                },
                ty,
                ctx: None,
                unbounded: true,
            })),
            f => f,
        };
        if let Some(f) = f {
            self.cell_equal.insert(ty, f);
        }
    }

    /// Whether `ty`'s own `impl` of the trait is written by hand, and applies
    /// at `ty`. `impl<K: Hash + Equal, V: Equal> Equal for Map<K, V>` is no
    /// `Equal` for a map whose values have none, so a signal walks that map
    /// like a type with no `impl` at all (#269, #270).
    ///
    /// A `Show`'s own `Show` bounds are the exception. A map's `Show` still
    /// renders a map whose values have none, by its entries, and each value
    /// that has no `Show` is walked by its shape ([`Self::shown_by_shape`]). A
    /// collection is never rendered by the fields it is stored in.
    fn hand_written(&self, trait_id: TraitId, ty: &Ty) -> bool {
        let TyKind::Con(con, _) = ty.kind() else {
            return false;
        };
        let waived = (trait_id == TraitId::SHOW).then_some(trait_id);
        self.tables().as_prim(ty).is_none()
            && self.tables().impls.get(&(trait_id, *con)).is_some_and(|i| {
                !i.is_derived() && self.bounds_hold(i, ty, waived, &mut Walk::default())
            })
    }

    /// Whether a hand-written `impl`'s own bounds hold at `ty`, apart from
    /// any bound on `waived`.
    fn bounds_hold(
        &self,
        imp: &ImplInfo,
        ty: &Ty,
        waived: Option<TraitId>,
        seen: &mut SatisfiesWalk,
    ) -> bool {
        if imp.generics.iter().all(|g| g.bounds.is_empty()) {
            return true;
        }
        let mut bound = vec![None; imp.generics.len()];
        if !super::match_head(&imp.head, ty, &mut bound) {
            return false;
        }
        imp.generics.iter().zip(bound).all(|(g, arg)| {
            arg.is_none_or(|arg| {
                g.bounds
                    .iter()
                    .filter(|b| Some(**b) != waived)
                    .all(|b| self.satisfies(*b, &arg, seen))
            })
        })
    }

    /// `show` at a type that has no `Show`, where a hand-written one reached
    /// it with that bound waived ([`Self::hand_written`]): the walk a report
    /// makes of a type with no `impl`. `None` where the type has a `Show`, or
    /// where the descriptor's walk is the whole answer.
    ///
    /// A type with a `Show` never gets here: [`Self::hand_written_derive`]
    /// takes any that reaches a hand-written one, and a derived one reaches
    /// nothing else that the walk keeps a function for.
    pub(super) fn shown_by_shape(&mut self, recv: &Ty, args: &[Expr]) -> Option<ExprKind> {
        let ctx = args.get(1).map(|a| a.ty);
        let func = self.unbounded_fn(Op::Show, *recv, ctx)?;
        Some(ExprKind::CallFunc {
            func,
            args: args.to_vec(),
        })
    }

    /// Whether the concrete `ty` has the trait, as checking decides it: a
    /// derive where its components do, and a hand-written `impl` where its
    /// bounds hold. `seen` stops a recursive derive, as it does in checking,
    /// and keeps what it found so each type is walked once.
    fn satisfies(&self, trait_id: TraitId, ty: &Ty, seen: &mut SatisfiesWalk) -> bool {
        let structural = matches!(
            self.tables().trait_(trait_id).name.as_str(),
            "Equal" | "Ordered" | "Show" | "Hash" | "ToJson" | "FromJson"
        );
        match ty.kind() {
            TyKind::Unit => structural,
            TyKind::Array(e) => structural && self.satisfies(trait_id, e, seen),
            TyKind::Tuple(es) => structural && es.iter().all(|e| self.satisfies(trait_id, e, seen)),
            TyKind::Ctx(id, _) => self.tables().ctx_type(*id).has(trait_id),
            TyKind::Con(con, _) => match self.tables().impls.get(&(trait_id, *con)) {
                None => false,
                Some(imp) if !imp.is_derived() => self.bounds_hold(imp, ty, None, seen),
                // A derived `Index` asks nothing of its field, as in checking.
                Some(_) if self.tables().trait_(trait_id).name == "Index" => true,
                Some(_) => seen.enter(*con, (trait_id, *ty), true, |seen| {
                    let parts = self.parts_of(ty);
                    parts
                        .iter()
                        .flatten()
                        .all(|p| self.satisfies(trait_id, &p.ty, seen))
                }),
            },
            TyKind::Fn(..) => false,
            _ => true,
        }
    }

    /// `unbounded` walks through a type with no `impl` of the trait, as well as
    /// through a derived one.
    fn reaches_hand_written(&mut self, trait_id: TraitId, ty: &Ty, unbounded: bool) -> bool {
        let mut walk = std::mem::take(&mut self.walks.reaches);
        let answer = self.reaches_from(trait_id, ty, unbounded, &mut walk);
        self.walks.reaches = walk;
        answer
    }

    /// [`Self::meets_opaque`], in the walk every caller shares.
    fn opaque(&mut self, trait_id: TraitId, ty: &Ty) -> bool {
        let mut walk = std::mem::take(&mut self.walks.opaque);
        let answer = self.meets_opaque(trait_id, ty, &mut walk);
        self.walks.opaque = walk;
        answer
    }

    /// [`Self::satisfies`], in the walk every caller shares.
    fn satisfies_once(&mut self, trait_id: TraitId, ty: &Ty) -> bool {
        let mut walk = std::mem::take(&mut self.walks.satisfies);
        let answer = self.satisfies(trait_id, ty, &mut walk);
        self.walks.satisfies = walk;
        answer
    }

    /// `seen` stops a recursive type: a cycle reaches nothing the rest of the
    /// type does not.
    fn reaches_from(
        &self,
        trait_id: TraitId,
        ty: &Ty,
        unbounded: bool,
        seen: &mut ReachWalk,
    ) -> bool {
        match ty.kind() {
            TyKind::Array(e) => self.reaches_from(trait_id, e, unbounded, seen),
            TyKind::Tuple(es) => es
                .iter()
                .any(|e| self.reaches_from(trait_id, e, unbounded, seen)),
            TyKind::Con(con, _) => {
                if self.tables().as_prim(ty).is_some() {
                    return false;
                }
                match self.tables().impls.get(&(trait_id, *con)) {
                    // Only a walk with `unbounded` meets a hand-written `impl`
                    // whose bounds fail: a `Show`'s own bound is waived, and
                    // checking holds the others.
                    Some(imp) if !imp.is_derived() => {
                        self.hand_written(trait_id, ty)
                            || self.parts_reach(trait_id, ty, unbounded, seen)
                    }
                    Some(_) => self.parts_reach(trait_id, ty, unbounded, seen),
                    None if unbounded => self.parts_reach(trait_id, ty, unbounded, seen),
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// Whether walking `ty` meets a value with no shape, such as a function,
    /// before a hand-written `impl` of the trait answers for it.
    fn meets_opaque(&self, trait_id: TraitId, ty: &Ty, seen: &mut ReachWalk) -> bool {
        match ty.kind() {
            TyKind::Unit => false,
            TyKind::Array(e) => self.meets_opaque(trait_id, e, seen),
            TyKind::Tuple(es) => es.iter().any(|e| self.meets_opaque(trait_id, e, seen)),
            TyKind::Con(..) => {
                if self.tables().as_prim(ty).is_some() || self.hand_written(trait_id, ty) {
                    return false;
                }
                seen.enter(*ty, (trait_id, *ty, false), false, |seen| {
                    let parts = self.parts_of(ty);
                    parts
                        .iter()
                        .flatten()
                        .any(|p| self.meets_opaque(trait_id, &p.ty, seen))
                })
            }
            _ => true,
        }
    }

    fn parts_reach(
        &self,
        trait_id: TraitId,
        ty: &Ty,
        unbounded: bool,
        seen: &mut ReachWalk,
    ) -> bool {
        seen.enter(*ty, (trait_id, *ty, unbounded), false, |seen| {
            let parts = self.parts_of(ty);
            parts
                .iter()
                .flatten()
                .any(|p| self.reaches_from(trait_id, &p.ty, unbounded, seen))
        })
    }

    /// A struct's fields as one list, or an enum's variants' payloads as one
    /// list each, with the type's arguments substituted in.
    fn parts_of(&self, ty: &Ty) -> Vec<Vec<Part>> {
        let (con, args) = match ty.kind() {
            TyKind::Con(con, args) => Some((con, args)),
            _ => None,
        }
        .or_ice("only a struct or an enum has parts");
        let part = |name: &str, t: &Ty| Part {
            name: name.to_string(),
            ty: self.sub(t, args),
        };
        match &self.tables().tycon(*con).def {
            TyDef::Struct { fields, .. } => {
                vec![fields
                    .iter()
                    .filter(|f| !f.ghost)
                    .map(|f| part(&f.name, &f.ty))
                    .collect()]
            }
            TyDef::Enum { variants } => variants
                .iter()
                .map(|v| v.fields.iter().map(|f| part(&f.name, &f.ty)).collect())
                .collect(),
            TyDef::Prim(_) => Vec::new(),
        }
    }

    /// `trait_id` as a trait this module generates, where it is one.
    fn derivable(&self, trait_id: TraitId) -> Option<Derivable> {
        let op = Op::of(&self.tables().trait_(trait_id).name)?;
        Some(Derivable { trait_id, op })
    }

    fn deriving(&mut self, derive: Derivable, ctx: Option<Ty>, unbounded: bool) -> Deriving {
        let Derivable { trait_id, op } = derive;
        let ret_con = match op {
            Op::Show => Prim::Str.con(),
            Op::Equal => Prim::Bool.con(),
            Op::Hash => Prim::U64.con(),
            Op::Compare => TyConId::ORDER,
        };
        let ret = Ty::con(ret_con, []);
        let ctx = ctx.map(|c| (self.new_local("ctx", c, Span::NONE), c));
        Deriving {
            trait_id,
            op,
            ret_con,
            ret,
            ctx,
            unbounded,
        }
    }

    fn finish(&mut self, f: &mut Func, params: Vec<LocalId>, ret: Ty, body: Expr) {
        let locals = std::mem::take(&mut self.locals);
        f.params = params;
        f.locals = locals;
        f.ret = ret;
        f.set_body(body);
    }

    /// `Key::Derived`: the derive at `ty`, one level deep.
    pub(super) fn build_derived(
        &mut self,
        derive: Derivable,
        ty: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
        slot: FuncIdx,
        f: &mut Func,
    ) {
        self.locals = typed::Locals::new();
        let x = self.new_local("x", ty, Span::NONE);
        let d = self.deriving(derive, ctx, unbounded);
        let y = d.op.binary().then(|| self.new_local("y", ty, Span::NONE));
        let mut params = vec![x];
        params.extend(y);
        params.extend(d.ctx.map(|(c, _)| c));
        let (a, b) = (local(x, ty), y.map(|y| local(y, ty)));
        // A type that can hold itself is as deep as its data, so its `show`
        // appends to one string rather than copying each level's into the
        // level above's.
        let body = if self.shown_by_appending(&d, &ty) {
            let empty = self.str_lit("");
            let none = self.closers();
            self.appending_call(&d, ty, empty, a, none)
        } else if self.hashed_by_mixing(&d, &ty) {
            let seed = self.hash_of(&d, vec![self.int_lit(0)]);
            self.mixing_call(&d, ty, seed, a)
        } else {
            self.derived_body(&d, ty, a, b, None, slot)
        };
        let ret = d.ret;
        self.finish(f, params, ret, body);
    }

    /// `Key::DerivedInto`: `Show` at `ty`, one level deep, appended to `acc`,
    /// and then the closing text `close` owes; or `Hash` at `ty` mixed into
    /// `acc`.
    pub(super) fn build_derived_into(
        &mut self,
        derive: Derivable,
        ty: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
        slot: FuncIdx,
        f: &mut Func,
    ) {
        self.locals = typed::Locals::new();
        let d = self.deriving(derive, ctx, unbounded);
        let acc = self.new_local("acc", d.ret, Span::NONE);
        let x = self.new_local("x", ty, Span::NONE);
        let mut params = vec![acc, x];
        let close = (d.op == Op::Show).then(|| {
            let strs = Ty::array(d.ret);
            let close = self.new_local("close", strs, Span::NONE);
            params.push(close);
            local(close, strs)
        });
        params.extend(d.ctx.map(|(c, _)| c));
        let sink = Sink {
            acc: local(acc, d.ret),
            close,
        };
        let body = self.derived_body(&d, ty, local(x, ty), None, Some(sink), slot);
        let ret = d.ret;
        self.finish(f, params, ret, body);
    }

    /// The derive at `ty`, one level deep, over `a` and `b`; under `acc`, the
    /// `Show` appended to it.
    fn derived_body(
        &mut self,
        d: &Deriving,
        ty: Ty,
        a: Expr,
        b: Option<Expr>,
        acc: Option<Sink>,
        slot: FuncIdx,
    ) -> Expr {
        match ty.kind() {
            // A cell's type with no `Equal`: no write is the value already there.
            _ if d.unbounded && d.op == Op::Equal && !self.satisfies_once(d.trait_id, &ty) => {
                self.bool_lit(false)
            }
            // At a hand-written type the `impl` is the whole answer, wrapped so
            // a caller that needs a function, such as a signal, has one.
            _ if self.hand_written(d.trait_id, &ty) => {
                let mut args = vec![a];
                args.extend(b);
                let answer = self.component(d, ty, args);
                self.rendered(d, acc, vec![Piece::Shown(answer)])
            }
            _ if let Some(shown) = shapeless_shown(&ty).filter(|_| d.op == Op::Show) => {
                self.rendered(d, acc, vec![Piece::Text(shown.into())])
            }
            TyKind::Array(e) => self.list(d, *e, a, b, acc, slot),
            TyKind::Tuple(es) => {
                let parts = tuple_parts(es);
                self.record(d, "", false, true, &parts, a, b, acc)
            }
            _ => self.nominal(d, ty, a, b, acc),
        }
    }

    /// Whether `Show` at `ty` is a function generated here whose value can
    /// hold another of its own type, so a worker appends it
    /// (`Key::DerivedInto`) rather than answering a string of its own.
    fn shown_by_appending(&mut self, d: &Deriving, ty: &Ty) -> bool {
        d.op == Op::Show
            && shapeless_shown(ty).is_none()
            && !self.hand_written(d.trait_id, ty)
            && (self.reaches_hand_written(d.trait_id, ty, d.unbounded)
                || (d.unbounded && self.opaque(d.trait_id, ty)))
            && self.holds_itself(ty)
    }

    /// Whether a value of `ty` can hold another of `ty`, or of its type
    /// constructor at other arguments. Each constructor is walked once, so a
    /// type whose arguments grow as it nests still has an answer.
    fn holds_itself(&self, ty: &Ty) -> bool {
        let mut walked: Vec<TyConId> = Vec::new();
        let mut todo = vec![*ty];
        while let Some(t) = todo.pop() {
            match t.kind() {
                TyKind::Array(e) => todo.push(*e),
                TyKind::Tuple(es) => todo.extend(es.iter().copied()),
                TyKind::Con(con, _)
                    if self.tables().as_prim(&t).is_none() && !walked.contains(con) =>
                {
                    walked.push(*con);
                    todo.extend(self.parts_of(&t).into_iter().flatten().map(|p| p.ty));
                }
                _ => {}
            }
            if todo
                .iter()
                .any(|t| t == ty || (t.head().is_some() && t.head() == ty.head()))
            {
                return true;
            }
        }
        false
    }

    /// Whether `Hash` at `ty` is a function generated here whose value can
    /// hold another of its own type, so a worker mixes it into the hash it is
    /// handed (`Key::DerivedInto`), with the component that can be deep last,
    /// in tail position.
    /// A list is hashed by its own loop (`Key::DerivedItems`).
    fn hashed_by_mixing(&mut self, d: &Deriving, ty: &Ty) -> bool {
        d.op == Op::Hash
            && !matches!(ty.kind(), TyKind::Array(_))
            && !self.hand_written(d.trait_id, ty)
            && self.reaches_hand_written(d.trait_id, ty, false)
            && self.holds_itself(ty)
    }

    /// The worker for `Hash` at `ty` mixing `x` into `h`.
    fn mixing_call(&mut self, d: &Deriving, ty: Ty, h: Expr, x: Expr) -> Expr {
        let slot = self.request(Key::DerivedInto {
            derive: d.derivable(),
            ty,
            ctx: None,
            unbounded: d.unbounded,
        });
        call(slot, vec![h, x], d.ret)
    }

    /// The hash of `values` and then `parts`; under a worker, of the hash it
    /// was handed first, with the last part that can be deep mixed in last
    /// by its own worker.
    fn hashed(
        &mut self,
        d: &Deriving,
        sink: Option<Sink>,
        mut values: Vec<Expr>,
        parts: Vec<(Ty, Expr)>,
    ) -> Expr {
        let Some(Sink { acc: h, .. }) = sink else {
            for (ty, x) in parts {
                values.push(self.hash_proxy(d, ty, x));
            }
            return self.hash_of(d, values);
        };
        let tail = parts
            .iter()
            .rposition(|(ty, _)| self.hashed_by_mixing(d, ty));
        values.insert(0, h);
        let mut last = None;
        for (k, (ty, x)) in parts.into_iter().enumerate() {
            if Some(k) == tail {
                last = Some((ty, x));
            } else {
                values.push(self.hash_proxy(d, ty, x));
            }
        }
        let h = self.hash_of(d, values);
        match last {
            Some((ty, x)) => self.mixing_call(d, ty, h, x),
            None => h,
        }
    }

    /// The worker for `Show` at `ty` appending `x` to `acc`, then what `close`
    /// owes.
    fn appending_call(&mut self, d: &Deriving, ty: Ty, acc: Expr, x: Expr, close: Expr) -> Expr {
        let (c, ct) = d.ctx.or_ice("`Show` is handed a context");
        let slot = self.request(Key::DerivedInto {
            derive: d.derivable(),
            ty,
            ctx: Some(ct),
            unbounded: d.unbounded,
        });
        call(slot, vec![acc, x, close, local(c, ct)], d.ret)
    }

    /// The piece rendering the component `x` of type `ty`: under a worker, one
    /// that can hold itself is appended by its own worker, and anything else
    /// is a string its derive renders.
    fn piece(&mut self, d: &Deriving, ty: Ty, x: Expr, into: bool) -> Piece {
        if into && self.shown_by_appending(d, &ty) {
            return Piece::Into(ty, x);
        }
        Piece::Shown(self.component(d, ty, vec![x]))
    }

    /// `pieces` as a string of their own, or, under a sink, appended to its
    /// string in order, then its closing text: each run between two workers
    /// is joined first, so it is one append. What follows the last worker's
    /// piece is owed, so that worker's call is in tail position, which
    /// `middle::tail_calls` makes a loop where it is the worker's own.
    fn rendered(&mut self, d: &Deriving, sink: Option<Sink>, pieces: Vec<Piece>) -> Expr {
        let Some(Sink { mut acc, close }) = sink else {
            return self.one_string(pieces);
        };
        let close = close.or_ice("a worker's `Show` owes its closing text");
        // The pieces before the last worker's, that one, and the rest.
        let (mut last, mut run) = (None, Vec::new());
        for p in pieces {
            match p {
                Piece::Into(ty, x) => {
                    if let Some((ty, x)) = last.replace((ty, x)) {
                        let none = self.closers();
                        acc = self.appending_call(d, ty, acc, x, none);
                    }
                    acc = self.flush(d, acc, std::mem::take(&mut run));
                }
                p => run.push(p),
            }
        }
        let Some((ty, x)) = last else {
            let acc = self.flush(d, acc, run);
            return self.owed(d, acc, close);
        };
        let close = if run.is_empty() {
            close
        } else {
            let s = self.one_string(run);
            self.pushed(d, close, s)
        };
        // An `Option` or a tuple is rendered here, so a worker reaching its
        // own type through one calls itself, which is a loop.
        let sink = |acc, close| {
            Some(Sink {
                acc,
                close: Some(close),
            })
        };
        match ty.kind() {
            TyKind::Con(con, _) if self.tables().is_option(*con) => {
                self.nominal(d, ty, x, None, sink(acc, close))
            }
            TyKind::Tuple(es) => {
                let parts = tuple_parts(es);
                self.record(d, "", false, true, &parts, x, None, sink(acc, close))
            }
            _ => self.appending_call(d, ty, acc, x, close),
        }
    }

    /// An empty list of closing text.
    fn closers(&self) -> Expr {
        let elem = self.tables().prim(Prim::Str);
        Expr::new(
            ExprKind::Array {
                elem,
                elems: Vec::new(),
            },
            Ty::array(elem),
            Span::NONE,
        )
    }

    /// `[T]`'s method `name` at `Str`, with `Show`'s context.
    ///
    /// Note that `impl [Str] { fn join<C: Allocator>(...) }` has only one type
    /// parameter `[C]`, whereas `impl<T> [T]` methods like `push` and `reverse`
    /// have two `[T, C]`.
    fn closers_method(&mut self, d: &Deriving, name: &str) -> (FuncIdx, Expr) {
        let (c, ct) = d.ctx.or_ice("`Show` is handed a context");
        let f = self
            .tables()
            .array_methods
            .get(name)
            .copied()
            .or_ice("`[T]` has the method");
        let targs = if self.tables().fn_info(f).generics.len() == 1 {
            vec![ct]
        } else {
            vec![self.tables().prim(Prim::Str), ct]
        };
        (self.request(Key::Fn(f, targs)), local(c, ct))
    }

    /// `close.push(ctx, s)`: `s` owed, innermost.
    fn pushed(&mut self, d: &Deriving, close: Expr, s: Expr) -> Expr {
        let (push, ctx) = self.closers_method(d, "push");
        let ty = close.ty;
        call(push, vec![close, ctx, s], ty)
    }

    /// `acc` with what `close` owes appended, innermost first.
    fn owed(&mut self, d: &Deriving, acc: Expr, close: Expr) -> Expr {
        let (reverse, ctx) = self.closers_method(d, "reverse");
        let ty = close.ty;
        let reversed = call(reverse, vec![close, ctx.clone()], ty);
        let (join, _) = self.closers_method(d, "join");
        let empty = self.str_lit("");
        let s = call(join, vec![reversed, ctx, empty], d.ret);
        self.append(d, acc, s)
    }

    /// `acc` with a run of pieces appended, as one string. A run is never
    /// empty: a value's text opens with its name or a bracket, and a worker's
    /// piece always follows a separator.
    fn flush(&mut self, d: &Deriving, acc: Expr, run: Vec<Piece>) -> Expr {
        let s = self.one_string(run);
        self.append(d, acc, s)
    }

    /// Pieces as one string: a literal or a component where there is one, and
    /// their template otherwise. A worker's piece is never in one.
    fn one_string(&self, pieces: Vec<Piece>) -> Expr {
        let pieces = match <[Piece; 1]>::try_from(pieces) {
            Ok([Piece::Text(t)]) => return self.str_lit(&t),
            Ok([Piece::Shown(e) | Piece::Into(_, e)]) => return e,
            Err(pieces) => pieces,
        };
        let parts = pieces
            .into_iter()
            .map(|p| match p {
                Piece::Text(t) => TemplatePart::Text(t.as_str().into()),
                Piece::Shown(e) | Piece::Into(_, e) => TemplatePart::Hole(e),
            })
            .collect();
        self.joined(parts)
    }

    /// `acc.concat(ctx, s)`, which grows a unique `acc` in place.
    fn append(&mut self, d: &Deriving, acc: Expr, s: Expr) -> Expr {
        let (c, ct) = d.ctx.or_ice("`Show` is handed a context");
        let concat = self
            .tables()
            .method(Prim::Str.con(), "concat")
            .or_ice("`Str` has `concat`");
        let slot = self.request(Key::Fn(concat, vec![ct]));
        call(slot, vec![acc, local(c, ct), s], d.ret)
    }

    /// `Key::DerivedItems`: the rest of a list, after its first element, with
    /// what `Show` or `Hash` has made of the elements so far.
    pub(super) fn build_derived_items(
        &mut self,
        derive: Derivable,
        elem: Ty,
        ctx: Option<Ty>,
        unbounded: bool,
        slot: FuncIdx,
        f: &mut Func,
    ) {
        self.locals = typed::Locals::new();
        let list = Ty::array(elem);
        let xs = self.new_local("xs", list, Span::NONE);
        let d = self.deriving(derive, ctx, unbounded);
        let acc = self.new_local("acc", d.ret, Span::NONE);
        let mut params = vec![xs, acc];
        params.extend(d.ctx.map(|(c, _)| c));
        let h = self.new_local("h", elem, Span::NONE);
        let t = self.new_local("t", list, Span::NONE);
        let next = match d.op {
            // Appended, so a long list is written once rather than copied
            // at each element.
            Op::Show => {
                let shown = self.piece(&d, elem, local(h, elem), true);
                let pieces = vec![Piece::Text(", ".into()), shown];
                let sink = Sink {
                    acc: local(acc, d.ret),
                    close: Some(self.closers()),
                };
                self.rendered(&d, Some(sink), pieces)
            }
            _ => {
                let proxy = self.hash_proxy(&d, elem, local(h, elem));
                self.hash_of(&d, vec![local(acc, d.ret), proxy])
            }
        };
        let mut again = vec![local(t, list), next];
        again.extend(d.ctx.map(|(c, ct)| local(c, ct)));
        let ret = d.ret;
        let body = match_(
            local(xs, list),
            vec![
                arm(
                    array_pattern(elem, Vec::new(), ArrayRest::None),
                    local(acc, ret),
                ),
                arm(
                    array_pattern(elem, vec![bind(h, elem)], ArrayRest::Bound(t)),
                    call(slot, again, ret),
                ),
            ],
            ret,
        );
        self.finish(f, params, ret, body);
    }

    /// One component's derive: its own `impl` where that is written by hand,
    /// and the derive at its type otherwise.
    fn component(&mut self, d: &Deriving, ty: Ty, mut args: Vec<Expr>) -> Expr {
        let mut targs = Vec::new();
        if let Some((c, ct)) = d.ctx {
            args.push(local(c, ct));
            targs.push(ct);
        }
        if let Some(shown) = shapeless_shown(&ty).filter(|_| d.op == Op::Show) {
            return self.str_lit(shown);
        }
        let kind = if self.hand_written(d.trait_id, &ty) {
            self.resolve_trait_call(d.trait_id, MethodId::FIRST, ty, targs, args, Span::NONE)
        } else if d.unbounded
            && (self.reaches_hand_written(d.trait_id, &ty, true)
                || (d.op == Op::Show && self.opaque(d.trait_id, &ty)))
        {
            let ctx = d.ctx.map(|(_, ct)| ct);
            let slot = self.request(Key::Derived {
                derive: d.derivable(),
                ty,
                ctx,
                unbounded: true,
            });
            ExprKind::CallFunc { func: slot, args }
        } else {
            self.structural_call(d.trait_id, MethodId::FIRST, &ty, args, Span::NONE)
        };
        Expr::new(kind, d.ret, Span::NONE)
    }

    fn str_lit(&self, s: &str) -> Expr {
        Expr::new(
            ExprKind::Str(s.into()),
            self.tables().prim(Prim::Str),
            Span::NONE,
        )
    }

    fn bool_lit(&self, b: bool) -> Expr {
        Expr::new(
            ExprKind::Bool(b),
            self.tables().prim(Prim::Bool),
            Span::NONE,
        )
    }

    fn int_lit(&self, n: usize) -> Expr {
        Expr::new(
            ExprKind::Int(typed::Magnitude::new(n as u128), false),
            self.tables().prim(Prim::I64),
            Span::NONE,
        )
    }

    fn order_lit(&self, d: &Deriving, variant: VariantId) -> Expr {
        let con = d.ret_con;
        Expr::new(
            ExprKind::EnumLit {
                con,
                targs: Vec::new(),
                variant,
                args: Vec::new(),
            },
            d.ret,
            Span::NONE,
        )
    }

    /// Strings joined. Every hole is already a `Str`, so this is concatenation.
    fn joined(&self, parts: Vec<TemplatePart>) -> Expr {
        Expr::new(
            ExprKind::Template { parts },
            self.tables().prim(Prim::Str),
            Span::NONE,
        )
    }

    /// `[]` and `[h, ..t]`: `Equal` and `Ordered` recurse on the tails here,
    /// and `Show` and `Hash` hand the tail to `DerivedItems`.
    fn list(
        &mut self,
        d: &Deriving,
        elem: Ty,
        a: Expr,
        b: Option<Expr>,
        acc: Option<Sink>,
        slot: FuncIdx,
    ) -> Expr {
        let list = Ty::array(elem);
        let empty = || array_pattern(elem, Vec::new(), ArrayRest::None);
        let ret = d.ret;
        let h = self.new_local("h", elem, Span::NONE);
        let t = self.new_local("t", list, Span::NONE);
        let cons = |h, t| array_pattern(elem, vec![bind(h, elem)], ArrayRest::Bound(t));
        match (d.op, b) {
            (Op::Equal | Op::Compare, Some(b)) => {
                let k = self.new_local("k", elem, Span::NONE);
                let u = self.new_local("u", list, Span::NONE);
                let first = self.component(d, elem, vec![local(h, elem), local(k, elem)]);
                let rest = call(slot, vec![local(t, list), local(u, list)], ret);
                let (both_empty, only_a_empty, only_b_empty, step) = if d.op == Op::Equal {
                    let step = Expr::new(
                        ExprKind::If {
                            cond: Box::new(first),
                            then: Box::new(rest),
                            else_: Box::new(self.bool_lit(false)),
                        },
                        ret,
                        Span::NONE,
                    );
                    (
                        self.bool_lit(true),
                        self.bool_lit(false),
                        self.bool_lit(false),
                        step,
                    )
                } else {
                    let step = self.then(d, first, rest);
                    (
                        self.order_lit(d, EQUAL),
                        self.order_lit(d, LESS),
                        self.order_lit(d, GREATER),
                        step,
                    )
                };
                let on_empty = match_(
                    b.clone(),
                    vec![arm(empty(), both_empty), arm(wild(list), only_a_empty)],
                    ret,
                );
                let on_cons = match_(
                    b,
                    vec![arm(empty(), only_b_empty), arm(cons(k, u), step)],
                    ret,
                );
                match_(
                    a,
                    vec![arm(empty(), on_empty), arm(cons(h, t), on_cons)],
                    ret,
                )
            }
            (Op::Show, _) => {
                let items = self.request(Key::DerivedItems {
                    derive: d.derivable(),
                    elem,
                    ctx: d.ctx.map(|(_, ct)| ct),
                    unbounded: d.unbounded,
                });
                let ctx = d.ctx.map(|(c, ct)| local(c, ct));
                let rest = |started: Expr| {
                    let mut args = vec![local(t, list), started];
                    args.extend(ctx.clone());
                    call(items, args, ret)
                };
                // Under a worker, `[` and the first element are appended, then
                // the rest; otherwise the rest are appended to the first's
                // rendering, and `[` and `]` go around them.
                let body = match acc.clone() {
                    Some(Sink { acc, close }) => {
                        let first = self.piece(d, elem, local(h, elem), true);
                        let open = vec![Piece::Text("[".into()), first];
                        let none = Some(self.closers());
                        let started = self.rendered(d, Some(Sink { acc, close: none }), open);
                        let sink = Sink {
                            acc: rest(started),
                            close,
                        };
                        self.rendered(d, Some(sink), vec![Piece::Text("]".into())])
                    }
                    None => {
                        let first = self.component(d, elem, vec![local(h, elem)]);
                        self.joined(vec![
                            TemplatePart::Text("[".into()),
                            TemplatePart::Hole(rest(first)),
                            TemplatePart::Text("]".into()),
                        ])
                    }
                };
                let none = self.rendered(d, acc, vec![Piece::Text("[]".into())]);
                match_(a, vec![arm(empty(), none), arm(cons(h, t), body)], ret)
            }
            _ => {
                let items = self.request(Key::DerivedItems {
                    derive: d.derivable(),
                    elem,
                    ctx: None,
                    unbounded: d.unbounded,
                });
                let seed = self.hash_of(d, vec![self.int_lit(0)]);
                call(items, vec![a, seed], ret)
            }
        }
    }

    /// `match (c) { .Equal => rest, c => c }`: the first difference decides.
    fn then(&mut self, d: &Deriving, c: Expr, rest: Expr) -> Expr {
        let con = d.ret_con;
        let held = self.new_local("c", d.ret, Span::NONE);
        let equal = Pattern {
            kind: PatKind::Variant {
                con,
                variant: EQUAL,
                fields: Vec::new(),
            },
            ty: d.ret,
            span: Span::NONE,
        };
        match_(
            c,
            vec![arm(equal, rest), arm(bind(held, d.ret), local(held, d.ret))],
            d.ret,
        )
    }

    /// A struct's or a tuple's components, or one variant's payload already
    /// bound: `a` and `b` are the values, or `None` where `binds` holds them.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call per shape, each naming what it renders"
    )]
    fn record(
        &mut self,
        d: &Deriving,
        name: &str,
        record: bool,
        tuple: bool,
        parts: &[Part],
        a: Expr,
        b: Option<Expr>,
        acc: Option<Sink>,
    ) -> Expr {
        // A struct's parts are its fields and a tuple's its elements, in
        // order, so they take the field ids in order.
        let ids: Dense<FieldId, &Part> = parts.iter().collect();
        let a_parts: Vec<Expr> = ids
            .entries()
            .map(|(i, p)| project(a.clone(), i, tuple, p.ty))
            .collect();
        let b_parts: Option<Vec<Expr>> = b.map(|b| {
            ids.entries()
                .map(|(i, p)| project(b.clone(), i, tuple, p.ty))
                .collect()
        });
        self.combine(d, name, record, tuple, parts, a_parts, b_parts, acc)
    }

    /// The derive over components already in hand.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call per shape, each naming what it renders"
    )]
    fn combine(
        &mut self,
        d: &Deriving,
        name: &str,
        record: bool,
        tuple: bool,
        parts: &[Part],
        a: Vec<Expr>,
        b: Option<Vec<Expr>>,
        acc: Option<Sink>,
    ) -> Expr {
        match d.op {
            Op::Show => {
                let (open, close) = if tuple {
                    ("(".to_string(), ")")
                } else if record {
                    (format!("{name} {{ "), " }")
                } else {
                    (format!("{name}("), ")")
                };
                let into = acc.is_some();
                let mut out = vec![Piece::Text(open)];
                for (k, (p, x)) in parts.iter().zip(a).enumerate() {
                    if k > 0 {
                        out.push(Piece::Text(", ".into()));
                    }
                    // A tuple is never a record.
                    if record {
                        out.push(Piece::Text(format!("{}: ", p.name)));
                    }
                    out.push(self.piece(d, p.ty, x, into));
                }
                out.push(Piece::Text(close.into()));
                self.rendered(d, acc, out)
            }
            Op::Equal => {
                let b = b.unwrap_or_default();
                let mut each: Vec<Expr> = parts
                    .iter()
                    .zip(a.into_iter().zip(b))
                    .map(|(p, (x, y))| self.component(d, p.ty, vec![x, y]))
                    .collect();
                let Some(mut acc) = each.pop() else {
                    return self.bool_lit(true);
                };
                while let Some(x) = each.pop() {
                    acc = Expr::new(
                        ExprKind::And {
                            lhs: Box::new(x),
                            rhs: Box::new(acc),
                        },
                        d.ret,
                        Span::NONE,
                    );
                }
                acc
            }
            Op::Compare => {
                let b = b.unwrap_or_default();
                let mut each: Vec<Expr> = parts
                    .iter()
                    .zip(a.into_iter().zip(b))
                    .map(|(p, (x, y))| self.component(d, p.ty, vec![x, y]))
                    .collect();
                let Some(mut acc) = each.pop() else {
                    return self.order_lit(d, EQUAL);
                };
                while let Some(x) = each.pop() {
                    acc = self.then(d, x, acc);
                }
                acc
            }
            Op::Hash => {
                let parts = parts.iter().map(|p| p.ty).zip(a).collect();
                self.hashed(d, acc, Vec::new(), parts)
            }
        }
    }

    /// What stands for a component in a hash: the component itself where the
    /// intrinsic hashes it correctly, and its own hash where it does not.
    fn hash_proxy(&mut self, d: &Deriving, ty: Ty, x: Expr) -> Expr {
        if self.hand_written(d.trait_id, &ty) || self.reaches_hand_written(d.trait_id, &ty, false) {
            self.component(d, ty, vec![x])
        } else {
            x
        }
    }

    /// The structural hash of these values as one tuple, or of the one value.
    fn hash_of(&mut self, d: &Deriving, mut values: Vec<Expr>) -> Expr {
        let value = if values.len() == 1 {
            values.remove(0)
        } else {
            let ty = Ty::tuple(values.iter().map(|v| v.ty));
            Expr::new(ExprKind::Tuple(values), ty, Span::NONE)
        };
        let ty = value.ty;
        let kind = self.structural_call(d.trait_id, MethodId::FIRST, &ty, vec![value], Span::NONE);
        Expr::new(kind, d.ret, Span::NONE)
    }

    /// A struct or an enum that reaches a hand-written impl, so a struct here
    /// has a field to reach it through.
    fn nominal(
        &mut self,
        d: &Deriving,
        ty: Ty,
        a: Expr,
        b: Option<Expr>,
        acc: Option<Sink>,
    ) -> Expr {
        let con = ty
            .head()
            .or_ice("a type reaching a hand-written impl is a struct or an enum");
        let tycon = self.tables().tycon(con).clone();
        let parts = self.parts_of(&ty);
        match &tycon.def {
            TyDef::Struct { form, .. } => {
                let fields = parts.into_iter().next().unwrap_or_default();
                self.record(d, &tycon.name, form.is_record(), false, &fields, a, b, acc)
            }
            TyDef::Enum { variants } => {
                let option = self.tables().is_option(con);
                // `None` orders before `Some`, whatever the declaration says.
                let rank = |i: usize, name: &str| {
                    if option {
                        usize::from(name != "None")
                    } else {
                        i
                    }
                };
                let names = variants.map(|v| (v.name.clone(), v.record));
                let rb = match (&b, d.op) {
                    (Some(b), Op::Compare) => {
                        let rb = self.new_local("rank", self.tables().prim(Prim::I64), Span::NONE);
                        let arms = names
                            .entries()
                            .map(|(j, (n, _))| {
                                arm(
                                    self.tag_pattern(con, ty, j),
                                    self.int_lit(rank(j.index(), n)),
                                )
                            })
                            .collect();
                        let int = self.tables().prim(Prim::I64);
                        Some((rb, match_(b.clone(), arms, int)))
                    }
                    _ => None,
                };
                let mut arms = Vec::new();
                for (id, (vname, vrecord)) in names.entries() {
                    let i = id.index();
                    let payload = parts.get(i).map_or(&[][..], Vec::as_slice);
                    let a_binds: Vec<LocalId> = payload
                        .iter()
                        .map(|p| self.new_local("a", p.ty, Span::NONE))
                        .collect();
                    let a_pat = self.payload_pattern(con, ty, id, payload, &a_binds);
                    let a_vals: Vec<Expr> = a_binds
                        .iter()
                        .zip(payload)
                        .map(|(l, p)| local(*l, p.ty))
                        .collect();
                    let body = match &b {
                        None => match d.op {
                            Op::Show if payload.is_empty() => self.rendered(
                                d,
                                acc.clone(),
                                vec![Piece::Text(format!(".{vname}"))],
                            ),
                            Op::Show => {
                                let label = format!(".{vname}");
                                let acc = acc.clone();
                                self.combine(d, &label, *vrecord, false, payload, a_vals, None, acc)
                            }
                            _ => {
                                let parts = payload.iter().map(|p| p.ty).zip(a_vals).collect();
                                let tag = vec![self.int_lit(i)];
                                self.hashed(d, acc.clone(), tag, parts)
                            }
                        },
                        Some(b) => {
                            let b_binds: Vec<LocalId> = payload
                                .iter()
                                .map(|p| self.new_local("b", p.ty, Span::NONE))
                                .collect();
                            let b_pat = self.payload_pattern(con, ty, id, payload, &b_binds);
                            let b_vals: Vec<Expr> = b_binds
                                .iter()
                                .zip(payload)
                                .map(|(l, p)| local(*l, p.ty))
                                .collect();
                            let same = self.combine(
                                d,
                                vname,
                                *vrecord,
                                false,
                                payload,
                                a_vals,
                                Some(b_vals),
                                None,
                            );
                            let differ = match &rb {
                                Some((rb, _)) => {
                                    let int = self.tables().prim(Prim::I64);
                                    let bool_ty = self.tables().prim(Prim::Bool);
                                    let below = Expr::new(
                                        ExprKind::Prim {
                                            op: typed::PrimOp::Lt,
                                            prim: Prim::I64,
                                            args: Box::new([
                                                self.int_lit(rank(i, vname)),
                                                local(*rb, int),
                                            ]),
                                        },
                                        bool_ty,
                                        Span::NONE,
                                    );
                                    Expr::new(
                                        ExprKind::If {
                                            cond: Box::new(below),
                                            then: Box::new(self.order_lit(d, LESS)),
                                            else_: Box::new(self.order_lit(d, GREATER)),
                                        },
                                        d.ret,
                                        Span::NONE,
                                    )
                                }
                                None => self.bool_lit(false),
                            };
                            let mut inner = vec![arm(b_pat, same)];
                            if names.len() > 1 {
                                inner.push(arm(wild(ty), differ));
                            }
                            match_(b.clone(), inner, d.ret)
                        }
                    };
                    arms.push(arm(a_pat, body));
                }
                let body = match_(a, arms, d.ret);
                match rb {
                    None => body,
                    Some((rb, rank_of_b)) => Expr::new(
                        ExprKind::Block {
                            stmts: vec![typed::Stmt::Let {
                                pattern: bind(rb, rank_of_b.ty),
                                value: rank_of_b,
                                span: Span::NONE,
                            }],
                            tail: Some(Box::new(body)),
                        },
                        d.ret,
                        Span::NONE,
                    ),
                }
            }
            TyDef::Prim(_) => Expr::new(ExprKind::Error, d.ret, Span::NONE),
        }
    }

    fn tag_pattern(&self, con: TyConId, ty: Ty, variant: VariantId) -> Pattern {
        Pattern {
            kind: PatKind::Variant {
                con,
                variant,
                fields: Vec::new(),
            },
            ty,
            span: Span::NONE,
        }
    }

    fn payload_pattern(
        &self,
        con: TyConId,
        ty: Ty,
        variant: VariantId,
        payload: &[Part],
        binds: &[LocalId],
    ) -> Pattern {
        let declared = &self.tables().tycon(con).variant(variant).fields;
        let fields = declared
            .ids()
            .zip(payload.iter().zip(binds))
            .map(|(index, (p, l))| FieldPat {
                index,
                pattern: bind(*l, p.ty),
            })
            .collect();
        Pattern {
            kind: PatKind::Variant {
                con,
                variant,
                fields,
            },
            ty,
            span: Span::NONE,
        }
    }
}

impl super::Namer<'_> {
    pub(super) fn derived_name(
        &mut self,
        derive: Derivable,
        ty: Ty,
        ctx: Option<Ty>,
        suffix: &str,
        unbounded: bool,
    ) -> (String, String) {
        let tag = derive.op.tag();
        let base = format!(
            "$derived${tag}{suffix}{}",
            if unbounded { "$unbounded" } else { "" },
        );
        let mut targs = vec![ty];
        targs.extend(ctx);
        let symbol = self.instantiation(&base, &targs);
        let module =
            super::declaring_module(self.tables(), self.module_paths, &ty).unwrap_or("core");
        let owner = ty
            .head()
            .map_or("[]".to_string(), |c| self.tables().tycon(c).name.clone());
        (symbol, format!("{module}:{owner}.{tag}"))
    }
}

/// One walk down a type's components that walks each type once, though a type
/// reaches another along many paths.
///
/// A key `S` already on the stack answers `assumed`, which stops a recursive
/// type. An answer that leaned on such a stop above the type it is for holds
/// only beneath that stop, so it isn't kept; any other answer is kept by `M`.
/// The answer that isn't `assumed` never leans on one: an assumption can only
/// make the walk answer `assumed`.
pub(super) struct Walk<S, M> {
    stack: Vec<S>,
    known: HashMap<M, bool>,
    /// The shallowest stack position an answer since the last entry leaned on.
    leaned: usize,
}

impl<S, M> Default for Walk<S, M> {
    fn default() -> Self {
        Walk {
            stack: Vec::new(),
            known: HashMap::default(),
            leaned: usize::MAX,
        }
    }
}

/// A walk of whether a type reaches a hand-written `impl`, or a value with no
/// shape: by the trait, the type, and whether it walks types with no `impl`.
type ReachWalk = Walk<Ty, (TraitId, Ty, bool)>;

/// A walk of [`Monomorphizer::satisfies`], by the trait and the type.
type SatisfiesWalk = Walk<TyConId, (TraitId, Ty)>;

/// The walks every derive shares ([`Monomorphizer::walks`]). The stack of each
/// is empty between asks, and what each keeps leans on nothing above it.
#[derive(Default)]
pub(super) struct Walks {
    reaches: ReachWalk,
    opaque: ReachWalk,
    satisfies: SatisfiesWalk,
}

impl<S: PartialEq, M: std::hash::Hash + Eq> Walk<S, M> {
    fn enter(&mut self, s: S, m: M, assumed: bool, walk: impl FnOnce(&mut Self) -> bool) -> bool {
        if crate::profile::enabled() {
            crate::profile::work(crate::profile::Work::DerivedTypesWalked, 1);
        }
        if let Some(known) = self.known.get(&m) {
            return *known;
        }
        if let Some(at) = self.stack.iter().position(|x| *x == s) {
            self.leaned = self.leaned.min(at);
            return assumed;
        }
        let depth = self.stack.len();
        let outer = std::mem::replace(&mut self.leaned, usize::MAX);
        self.stack.push(s);
        let answer = walk(self);
        self.stack.pop();
        if answer != assumed || self.leaned >= depth {
            self.known.insert(m, answer);
        }
        self.leaned = self.leaned.min(outer);
        answer
    }
}
