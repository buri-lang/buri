//! Expression checking.
//!
//! Bidirectional: an expected type flows in wherever there is one, which is
//! what makes the inferred-type dot form (`.Some(x)`), a lambda's parameter
//! types, and a numeric literal's width all decidable in one left-to-right
//! pass without a fixpoint.

use crate::build::buildfile::nearest;
use crate::compiler::modules::Role;
use crate::compiler::semantics::inference::{Infer, LitCheck};
use crate::compiler::semantics::resolve::{Checker, Sym};
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::*;
use crate::compiler::standard_library;
use crate::diagnostics::{self, counted, were_given, Diagnostic, Span};
use crate::parsing::flat::{
    self, ArmData, BlockId, CtxBodyId, ExprId, ExprView as V, InitData, LambdaParamData, PartData,
    PartView, TypeId,
};
use crate::parsing::tree;

/// What a callee names, when it names something statically.
enum Static {
    Fn(FnId),
    Variant(TyConId, VariantId),
    Context(ContextDeclId),
    Const(ConstId),
    /// A tuple struct's name, which constructs one: `Meters(9.8)`.
    TupleStruct(TyConId, TupleDecl),
    /// `Enum.Name` for a variant the enum does not declare, which
    /// `report_no_variant` reports.
    NoVariant(TyConId),
}

/// A call that supplied the wrong number of things, and what it was measured
/// against: a function's parameters, a function type's, or a constructor's
/// values.
///
/// `fill` and `types` are what the arguments fill, so a method's receiver and
/// the parameter it fills are not among them: the first as the declaration
/// wrote them, the second as they stand at this call. A slot with no name of
/// its own — a function type's parameter, a tuple's field — carries the empty
/// one, and the fix that reports it says the position instead.
struct Miscounted<'x> {
    fill: &'x [ParamInfo],
    types: &'x [Ty],
    args: &'x [ExprId],
    checked: &'x [typed::Expr],
}

/// Records an obligation for every bound a generic list puts on the type
/// arguments it was instantiated with.
///
/// A free function over the obligation list rather than a method, so a caller
/// can read the generics out of the checker's tables while it records them.
fn require_bounds(
    obligations: &mut Vec<(Ty, TraitId, Span)>,
    generics: &[GenericInfo],
    targs: &[Ty],
    span: Span,
) {
    for (g, t) in generics.iter().zip(targs) {
        for b in &g.bounds {
            obligations.push((*t, *b, span));
        }
    }
}

/// A slot in a shape that names none: a function type's parameter, or one of a
/// tuple constructor's values.
fn unnamed_slot(ty: &Ty, span: Span) -> ParamInfo {
    ParamInfo {
        name: String::new(),
        ty: *ty,
        role: ParamRole::Normal,
        span,
    }
}

/// `2` as "second". A fix names a position in prose where the thing at that
/// position has no name to give.
fn ordinal(n: usize) -> String {
    const WORDS: [&str; 10] = [
        "first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth", "ninth",
        "tenth",
    ];
    match WORDS.get(n.saturating_sub(1)) {
        Some(word) => (*word).to_string(),
        None => format!("{n}th"),
    }
}

/// Where a method call dispatches.
enum MethodTarget {
    /// A concrete function: one type, one module, one lookup.
    Direct(FnId),
    /// Declared by a bound, so the receiver's type is not concrete yet.
    Bound(TraitId, MethodId),
    /// An effect method called directly; already diagnosed, stop cascading.
    Reported,
}

impl<'a, 'b> Infer<'a, 'b> {
    // -----------------------------------------------------------------------
    // Blocks
    // -----------------------------------------------------------------------

    pub(crate) fn check_block(&mut self, b: BlockId, expected: Option<&Ty>) -> typed::Expr {
        let t = self.tree();
        let block = t.block(b);
        // A block whose `}` was never written is read like any other — a file
        // being typed is where an editor most needs the names in it, so its
        // `let`s bind and hover, completion and go-to-definition see their
        // types. What it does not do is *tell* the reader anything: where such
        // a block ends is the parser's guess, so
        // `Infer::retract_from_broken_blocks` takes back whatever was reported
        // from inside it.
        if block.broken {
            self.broken.push(t.span_of(block.span));
        }
        let in_test_body = std::mem::take(&mut self.in_test_body);
        let scope = self.push_scope();
        let mut stmts = Vec::with_capacity(block.stmts_len as usize);
        for s in t.stmts_at(block.stmts_start, block.stmts_len) {
            let span = t.span_of(s.span);
            match s.kind {
                flat::StmtKind::Let => {
                    let stmt = self.check_let(
                        flat::PatId(s.pattern),
                        t.opt_type(s.ty),
                        ExprId(s.value),
                        s.is_ctx,
                        span,
                    );
                    stmts.push(stmt);
                }
                flat::StmtKind::Expr => {
                    // An expression statement is legal only in a test source,
                    // and only when its type is `()`.
                    //
                    // The diagnostic takes its place here, ahead of whatever
                    // the expression itself reports, but it's written after
                    // the expression is checked: its *fix* depends on a type
                    // nothing has inferred yet. The page's `let () = ...;`
                    // is the wrong edit for a `Result` or any other non-`()`
                    // type, and a fix that provokes the next diagnostic is
                    // worse than none. Outside a test this is the one error.
                    let at = self.c.diags.items.len();
                    let e = self.check_expr(ExprId(s.value), None);
                    let ty = self.resolve(&e.ty);
                    let dropped_result =
                        self.is_known_result(&ty).then(result_discard_fix).flatten();
                    let outside_test = self.role != Role::TestSource;
                    if outside_test {
                        let mut d = Diagnostic::templated("statement-outside-test", span);
                        // The fix depends on the type: `let () = ...;` binds
                        // only a `()`, and a `Result` must be consumed first.
                        let unit = dropped_result.is_none()
                            && (matches!(ty.kind(), TyKind::Unit | TyKind::Error)
                                || self.is_unsolved(&ty));
                        if dropped_result.is_some() {
                            d.fix(
                                "consume it: `let value = ...?;` to propagate the error, or \
                                 `match` to handle both cases",
                            );
                        } else if !unit {
                            d.fix(
                                "bind it: `let value = ...;`, or make it the block's result \
                                 expression",
                            );
                        }
                        // A brace-ended statement missing its `;` is the same
                        // mistake: a `;` alone leaves a statement this source
                        // may not hold, so this one says the whole edit.
                        // One the parser could only guess at writes nothing,
                        // and its block reports nothing else, so it stays.
                        let end = Span::point(span.file, span.end as usize);
                        let is_it = |x: &Diagnostic| {
                            x.is_syntax()
                                && x.code.as_deref() == Some("missing-semicolon")
                                && x.span == end
                                && !x.edits.is_empty()
                        };
                        // The parser's diagnostics sit below everything
                        // the checker reports, this body's included, so
                        // dropping one moves both `at` and where this body's
                        // own diagnostics start.
                        let mut at = at;
                        if let Some(i) = self.c.diags.items.iter().position(is_it) {
                            self.c.diags.retract_from(i, is_it);
                            at = at.saturating_sub(1);
                            self.mark = self.mark.saturating_sub(1);
                            if unit {
                                d.edit(Span::point(span.file, span.start as usize), "let () = ");
                                d.edit(end, ";");
                            }
                        }
                        let at = at.min(self.c.diags.items.len());
                        self.c.diags.items.insert(at, d);
                    }
                    // A type nothing has pinned yet is pinned here, to `()`.
                    if self.is_unsolved(&ty) {
                        self.unify_at(span, &ty, &Ty::UNIT, "a statement is");
                    } else if !outside_test && !matches!(ty.kind(), TyKind::Unit | TyKind::Error) {
                        let shown = self.show_ty(&ty);
                        let d = self
                            .templated("statement-not-unit", span)
                            .bind("type", shown);
                        if let Some(fix) = dropped_result {
                            d.fix(fix);
                        }
                    }
                    stmts.push(typed::Stmt::Expr(e));
                }
            }
        }
        let (tail, ty) = match t.opt(block.tail) {
            Some(e) => {
                let checked = self.check_expr(e, expected);
                let ty = checked.ty;
                (Some(Box::new(checked)), ty)
            }
            // A block whose last item is a `let` has no result. Its type is
            // left unknown, so a use of it reports nothing more.
            None => match stmts.last() {
                Some(typed::Stmt::Let { pattern, span, .. }) if !in_test_body && !block.broken => {
                    let fix = match &pattern.kind {
                        typed::PatKind::Bind { local, sub: None } => format!(
                            "end the block with the value it answers, such as `{}`",
                            self.local(*local).name
                        ),
                        _ => "end the block with the value it answers".to_string(),
                    };
                    let span = *span;
                    self.templated("block-without-result", span).fix(fix);
                    (None, Ty::ERROR)
                }
                _ => (None, Ty::UNIT),
            },
        };
        self.pop_scope(scope);
        // What a broken block's last statement came to says nothing about what
        // the writer meant it to answer, and `Ty::Error` unifies with
        // everything, so the declared return type above reports nothing.
        let ty = if block.broken { Ty::ERROR } else { ty };
        typed::Expr::new(
            typed::ExprKind::Block { stmts, tail },
            ty,
            t.span_of(block.span),
        )
    }

    fn check_let(
        &mut self,
        pattern: flat::PatId,
        ann: Option<TypeId>,
        value: ExprId,
        is_ctx: bool,
        span: Span,
    ) -> typed::Stmt {
        // Binding a value to `ctx` builds nothing, so it is not an error here —
        // `misplaced-context` guards the construction itself. The name is
        // still a convention, and `ctx-rebinding` reports it from `buri lint`.
        if is_ctx && !self.may_build_context() {
            self.c.ctx_rebindings.push(span);
        }
        let expected = ann.map(|id| self.c.elaborate(self.module, &self.generics, id));
        let value_span = self.tree().span(value);
        let value_hir = self.check_expr(value, expected.as_ref());
        if let Some(exp) = &expected {
            self.unify_at(value_span, &value_hir.ty, exp, "the annotation is");
        }
        let ty = expected.unwrap_or(value_hir.ty);

        self.pattern_names.clear();
        let pat = self.check_pattern(pattern, &ty);

        // A value of type `Result<T, E>` may not be discarded by a `_`
        // pattern (SPEC 5.7.1). The question is asked of the whole pattern
        // rather than of its head, because a wildcard one level down drops a
        // `Result` exactly as thoroughly as one at the top:
        //
        //   let (count, _) = (1, mayFail());
        //   let Job { name, outcome: _ } = job;
        //
        // Reading the *checked* pattern is what makes that affordable — every
        // node carries the type it matches, so the walk is a walk rather than
        // a second, parallel elaboration of the syntax against `ty`.
        //
        // It runs after `check_pattern` for the same reason: before it, only
        // the head's type is known. A wildcard at the top still reports at the
        // statement's span, because the edit a reader has to make is the
        // statement; a nested one reports at itself, because the statement is
        // otherwise fine and the `_` is the whole of what is wrong.
        self.report_discarded_results(&pat, span);
        // The pattern in a `let` must be irrefutable. Use `match` for anything
        // else.
        if !pat.is_irrefutable(&self.c.tables) {
            let pspan = self.tree().pspan(pattern);
            self.templated("refutable-pattern", pspan);
        }
        if is_ctx {
            pat.each_bind(&mut |l| {
                self.effect_locals.insert(l);
            });
        } else {
            // A binding of an effect-carrying value is itself effect-carrying,
            // so the capture rule follows it.
            // Asked of the value once, not once per name: a type walk per name
            // was `n²` for a tuple of `n` taken apart.
            let risk = self.capture_risk(&ty);
            pat.each_bind(&mut |l| self.mark_capture_risk(l, risk));
        }
        typed::Stmt::Let {
            pattern: pat,
            value: value_hir,
            span,
        }
    }

    pub(crate) fn may_build_context(&self) -> bool {
        // Never inside a lambda, even where both are otherwise legal: without
        // that, a closure could mint authority (SPEC 11.3). And in a program,
        // only inside `main`'s body — not merely anywhere in the module that
        // exports it.
        if self.lambda_depth > 0 {
            return false;
        }
        match self.role {
            Role::Entry => self.in_main,
            other => other.may_build_context(),
        }
    }

    /// Every `_` in a `let`'s pattern that throws a `Result` away, reported.
    ///
    /// `at` is where a wildcard standing as the whole pattern reports — the
    /// statement, because that is the line to edit. Everything nested reports
    /// at its own span.
    fn report_discarded_results(&mut self, pat: &typed::Pattern, at: Span) {
        let mut wildcards = Vec::new();
        wildcard_types(pat, at, &mut wildcards);
        for (span, ty) in wildcards {
            if self.is_known_result(&ty) {
                self.templated("result-discarded", span);
            }
        }
    }

    /// Whether `ty` is the `Result` the prelude registered under that name.
    ///
    /// Nominal, not structural: [`TyConId::RESULT`] is the prelude's, so a
    /// user type spelled `Result` in another module is not this one. The same-named [`Tables::is_option`]
    /// answers the *shape* question instead — a deliberately different
    /// question, which is why these four say `known`.
    fn is_known_result(&self, ty: &Ty) -> bool {
        matches!(self.resolve(ty).kind(), TyKind::Con(id, _) if *id == TyConId::RESULT)
    }

    /// Whether a lambda body of type `body` may stand where `want` is the
    /// expected return type without answering it — the whole of the leniency
    /// [`Infer::check_lambda`] grants, in the order the cases have to be read.
    ///
    /// A dropped `Result` is refused first, because the `()` case would
    /// otherwise swallow it and a `Result` is the one value the language
    /// promises was consumed.
    fn lenient_lambda_return(&self, body: &Ty, want: &Ty) -> bool {
        if self.is_known_result(body) && !self.is_known_result(want) {
            return false;
        }
        // A value where `()` is wanted: the reactive callbacks in `ui/`, whose
        // value is discarded.
        if matches!(self.resolve(want).kind(), TyKind::Unit) {
            return true;
        }
        // A `Template` where a `Str` is wanted: SPEC §3.3, there is no
        // `Template` at run time.
        self.as_prim(want) == Some(Prim::Str) && self.as_prim(body) == Some(Prim::Template)
    }

    /// Whether `ty` is the `Option` the prelude registered under that name —
    /// nominal, for the reason [`Infer::is_known_result`] gives.
    fn is_known_option(&self, ty: &Ty) -> bool {
        matches!(self.resolve(ty).kind(), TyKind::Con(id, _) if *id == TyConId::OPTION)
    }

    /// `T`, when `ty` is the registered `Option<T>`. Asking the question and
    /// reading the payload are one step, so the arity cannot be checked in one
    /// place and relied on in another.
    fn known_option_payload(&self, ty: &Ty) -> Option<&'static Ty> {
        match ty.kind() {
            TyKind::Con(id, [inner]) if *id == TyConId::OPTION => Some(inner),
            _ => None,
        }
    }

    /// `(T, E)`, when `ty` is the registered `Result<T, E>`.
    fn known_result_payload(&self, ty: &Ty) -> Option<(&'static Ty, &'static Ty)> {
        match ty.kind() {
            TyKind::Con(id, [ok, err]) if *id == TyConId::RESULT => Some((ok, err)),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // Expressions
    // -----------------------------------------------------------------------

    pub(crate) fn check_expr(&mut self, e: ExprId, expected: Option<&Ty>) -> typed::Expr {
        let out = self.check_expr_inner(e, expected);
        self.coerce(out, expected)
    }

    /// `Str` is implicitly widened to `Template` in argument position. This is
    /// the only implicit conversion in the language, and it exists so that
    /// `io.println(ctx, "hi")` and `io.println(ctx, "hi ${name}")` are both
    /// well-typed (SPEC 3.6).
    fn coerce(&mut self, e: typed::Expr, expected: Option<&Ty>) -> typed::Expr {
        let Some(exp) = expected else { return e };
        let want = self.as_prim(exp);
        let got = self.as_prim(&e.ty);
        if want == Some(Prim::Template) && got == Some(Prim::Str) {
            return self.widened(e);
        }
        e
    }

    /// The `Str` `e` as a `Template` of one hole. Out of line, because
    /// [`Infer::coerce`] runs for every expression and rarely gets here.
    #[inline(never)]
    fn widened(&self, e: typed::Expr) -> typed::Expr {
        let span = e.span;
        typed::Expr::new(
            typed::ExprKind::Template {
                parts: vec![typed::TemplatePart::Hole(e)],
            },
            self.prim(Prim::Template),
            span,
        )
    }

    /// Whether a value of type `got` joining others of type `slot` makes them
    /// all `Template`s: SPEC 3.6 widens a `Str` where a `Template` is wanted,
    /// so a match, an `if` or an array literal is a `Template` whether its
    /// first template comes before or after its plain strings.
    ///
    /// Asked only once `got` has failed to unify with `slot`, so the joins
    /// pay nothing for it when their parts agree.
    fn widens_to_template(&self, slot: &Ty, got: &Ty) -> bool {
        self.as_prim(slot) == Some(Prim::Str) && self.as_prim(got) == Some(Prim::Template)
    }

    fn check_expr_inner(&mut self, e: ExprId, expected: Option<&Ty>) -> typed::Expr {
        match self.tree().expr(e) {
            V::Int { value, raw, span } => {
                // A numeric literal gets a fresh type variable constrained to
                // the integer types; ordinary unification then decides.
                let lit = LitCheck {
                    value,
                    negative: false,
                    raw,
                    span,
                };
                let ty = self.subst.fresh_int(lit, span);
                if let Some(exp) = expected {
                    let _ = self.subst.unify(&self.c.tables, &ty, exp);
                }
                typed::Expr::new(
                    typed::ExprKind::Int(typed::Magnitude::new(value), false),
                    ty,
                    span,
                )
            }
            V::Float { value, span, .. } => {
                let ty = self.subst.fresh_float(span);
                if let Some(exp) = expected {
                    let _ = self.subst.unify(&self.c.tables, &ty, exp);
                }
                typed::Expr::new(typed::ExprKind::Float(value), ty, span)
            }
            V::Str { value, span } => {
                let ty = self.prim(Prim::Str);
                typed::Expr::new(typed::ExprKind::Str(value.into()), ty, span)
            }
            V::Char { value, span } => {
                let ty = self.prim(Prim::Char);
                typed::Expr::new(typed::ExprKind::Char(value), ty, span)
            }
            V::Bool { value, span } => {
                let ty = self.prim(Prim::Bool);
                typed::Expr::new(typed::ExprKind::Bool(value), ty, span)
            }
            V::Unit { span } => typed::Expr::new(typed::ExprKind::Unit, Ty::UNIT, span),
            // The parser already reported why. `Ty::Error` unifies with
            // everything, so nothing downstream reports a second time.
            V::Error { span } => self.error_expr(span),
            V::Template { parts, span } => self.check_template(parts, span),
            V::Ident { name, span } => self.check_ident(name, span, expected),
            V::SelfValue { span } => match self.lookup_local("self") {
                Some(l) => typed::Expr::new(typed::ExprKind::Local(l), self.local_ty(l), span),
                None => {
                    self.templated("self-outside-method", span);
                    self.error_expr(span)
                }
            },
            V::ReturnValue { span } => self.check_return_value(span),
            V::Forall {
                name,
                ty,
                cond,
                body,
                span,
            } => self.check_forall(name, ty, cond, body, span),
            V::Ctx { span } => {
                if self.in_contract || self.in_ghost {
                    return self.report_effect_in_contract(span);
                }
                match self.lookup_local("ctx") {
                    Some(l) => typed::Expr::new(typed::ExprKind::Local(l), self.local_ty(l), span),
                    None => {
                        // A name nothing in scope declares, reported as one. `ctx`
                        // is a keyword, so a parameter is the only thing that ever
                        // puts it in scope, and that is what the fix says.
                        self.templated("unknown-name", span)
                            .bind("name", "ctx")
                            .fix("declare `ctx` as a parameter of this function");
                        self.error_expr(span)
                    }
                }
            }
            V::DotVariant { name, span, .. } => self.check_dot_variant(name, &[], span, expected),
            V::Array { elems, span } => self.check_array(elems, span, expected),
            V::Tuple { elems, span } => {
                let want: Vec<Option<Ty>> = match expected.map(|t| self.resolve(t).kind()) {
                    Some(TyKind::Tuple(ts)) if ts.len() == elems.len() => {
                        ts.iter().copied().map(Some).collect()
                    }
                    _ => vec![None; elems.len()],
                };
                let checked: Vec<typed::Expr> = elems
                    .iter()
                    .zip(want)
                    .map(|(x, w)| self.check_expr(*x, w.as_ref()))
                    .collect();
                let ty = Ty::tuple(checked.iter().map(|c| c.ty));
                typed::Expr::new(typed::ExprKind::Tuple(checked), ty, span)
            }
            V::Block { block, .. } => self.check_block(block, expected),
            V::If {
                cond,
                then,
                else_,
                span,
            } => {
                let bool_ty = self.prim(Prim::Bool);
                let c = self.check_expr(cond, Some(&bool_ty));
                // The condition must have type `Bool`. There is no truthiness.
                let cond_span = self.tree().span(cond);
                self.unify_at(cond_span, &c.ty, &bool_ty, "an `if` condition is");
                let mut t = self.check_block(then, expected);
                let mut f = self.check_expr(else_, expected.or(Some(&t.ty.clone())));
                // Both branches must have the same type, except that a
                // template branch beside a plain one makes the `if` a
                // `Template`, and what it stands in judges that once. A plain
                // `then` is widened only without an expected type: with one,
                // the `else` was checked against it, and is where a mismatch
                // belongs.
                if !self.unifies(&f.ty, &t.ty) {
                    if expected.is_none() && self.widens_to_template(&t.ty, &f.ty) {
                        t = self.widened(t);
                    } else if self.widens_to_template(&f.ty, &t.ty) {
                        f = self.widened(f);
                    } else {
                        let else_span = self.tree().span(else_);
                        self.unify_at(else_span, &f.ty, &t.ty, "the other branch is");
                    }
                }
                let ty = t.ty;
                typed::Expr::new(
                    typed::ExprKind::If {
                        cond: Box::new(c),
                        then: Box::new(t),
                        else_: Box::new(f),
                    },
                    ty,
                    span,
                )
            }
            V::Match {
                scrutinee,
                arms,
                span,
            } => self.check_match(scrutinee, arms, span, expected),
            V::ContextExpr { body, span } => {
                if self.in_contract || self.in_ghost {
                    return self.report_effect_in_contract(span);
                }
                // A `context` declaration's placement is resolution's to
                // report, so only the literal is checked here.
                if !self.may_build_context() {
                    self.templated("misplaced-context", span);
                }
                self.check_context_body(body, span).0
            }
            V::Lambda {
                params,
                ret,
                body,
                span,
            } => self.check_lambda(params, ret, body, span, expected),
            V::Unary { op, operand, span } => self.check_unary(op, operand, span, expected),
            V::Binary {
                op,
                lhs,
                rhs,
                op_span,
                span,
            } => self.check_binary(op, lhs, rhs, op_span, span, expected),
            V::Field {
                base,
                name,
                name_span,
                span,
            } => self.check_field(base, name, name_span, span, expected),
            V::TupleIndex {
                base,
                index,
                index_span,
                span,
            } => {
                let b = self.check_expr(base, None);
                let bty = self.resolve(&b.ty);
                match bty.kind() {
                    TyKind::Tuple(elems) => match tuple_fields(elems).entries().nth(index as usize)
                    {
                        Some((field, t)) => typed::Expr::new(
                            typed::ExprKind::TupleIndex {
                                base: Box::new(b),
                                index: field,
                            },
                            *t,
                            span,
                        ),
                        None => {
                            let n = elems.len();
                            self.templated("unknown-tuple-element", index_span)
                                .bind("arity", n.to_string())
                                .bind("index", index.to_string())
                                .bind("last", n.saturating_sub(1).to_string());
                            self.error_expr(span)
                        }
                    },
                    // A tuple struct's fields are `.0`, `.1`, ...
                    TyKind::Con(con, args) => {
                        let fields = self.c.tables.tycon(*con).fields().clone();
                        let nth = fields.entries().nth(index as usize);
                        match nth {
                            Some((field, f)) => {
                                self.check_field_visible(*con, f, index_span);
                                if f.ghost && !self.in_contract && !self.in_ghost {
                                    self.report_ghost_in_executable(&f.name, index_span);
                                }
                                let ty = substitute(&f.ty, args, None);
                                typed::Expr::new(
                                    typed::ExprKind::Field {
                                        base: Box::new(b),
                                        index: field,
                                    },
                                    ty,
                                    span,
                                )
                            }
                            None => {
                                let n = self.c.tables.tycon(*con).name.clone();
                                self.templated("unknown-positional-field", index_span)
                                    .bind("type", n)
                                    .bind("index", index.to_string())
                                    .bind("count", counted(fields.len(), "field"));
                                self.error_expr(span)
                            }
                        }
                    }
                    _ => {
                        if self.is_unsolved(&bty) {
                            self.report_untyped_receiver(&bty, &index.to_string(), index_span);
                        } else if !bty.is_error() {
                            let shown = self.show_ty(&bty);
                            self.templated("not-tuple", span).bind("type", shown);
                        }
                        self.error_expr(span)
                    }
                }
            }
            V::Call { callee, args, span } => self.check_call(callee, args, span, expected),
            V::Index { base, index, span } => {
                let b = self.check_expr(base, None);
                let int_ty = self.prim(Prim::I64);
                let i = self.check_expr(index, Some(&int_ty));
                let index_span = self.tree().span(index);
                self.unify_at(index_span, &i.ty, &int_ty, "an index is");
                let bty = self.resolve(&b.ty);
                let elem = match bty.kind() {
                    TyKind::Array(e) => *e,
                    TyKind::Error => Ty::ERROR,
                    _ => {
                        let shown = self.show_ty(&bty);
                        self.templated("not-indexable", span).bind("type", shown);
                        Ty::ERROR
                    }
                };
                // Indexing yields `Option<T>`. There is no way to index out of
                // bounds and no way to panic by indexing.
                let ty = self.option_of(elem);
                typed::Expr::new(
                    typed::ExprKind::Index {
                        base: Box::new(b),
                        index: Box::new(i),
                        elem,
                    },
                    ty,
                    span,
                )
            }
            V::Try { base, span } => self.check_try(base, span),
            V::Generic { base, args, span } => {
                // Type arguments only ever qualify a callee; on their own
                // they are a function reference.
                let targs = self.elaborate_all(args);
                match self.static_ref(base) {
                    Some(Static::Fn(f)) => self.fn_ref(f, Some(targs), span),
                    _ => {
                        let function = self.written_name(base);
                        self.templated("type-arguments-on-value", span)
                            .bind("function", function);
                        self.error_expr(span)
                    }
                }
            }
            V::StructLit {
                head,
                spread,
                fields,
                span,
            } => self.check_struct_lit(head, spread, fields, span, expected),
        }
    }

    fn elaborate_all(&mut self, args: &'b [TypeId]) -> Vec<Ty> {
        args.iter()
            .map(|a| self.c.elaborate(self.module, &self.generics, *a))
            .collect()
    }

    fn option_of(&self, t: Ty) -> Ty {
        Ty::con(TyConId::OPTION, [t])
    }

    // -----------------------------------------------------------------------
    // Names
    // -----------------------------------------------------------------------

    fn check_ident(&mut self, name: &str, span: Span, expected: Option<&Ty>) -> typed::Expr {
        if let Some(local) = self.lookup_local(name) {
            return typed::Expr::new(typed::ExprKind::Local(local), self.local_ty(local), span);
        }
        let sym = self.c.scope(self.module).name(name).cloned();
        match sym {
            Some(Sym::Fn(f)) => self.fn_ref(f, None, span),
            Some(Sym::Const(cid)) => {
                let ty = self.c.tables.const_(cid).ty;
                typed::Expr::new(typed::ExprKind::Const(cid), ty, span)
            }
            Some(Sym::Context(cid)) => {
                self.templated("context-not-called", span)
                    .bind("name", name);
                let _ = cid;
                self.error_expr(span)
            }
            Some(Sym::Method(owner)) => {
                self.report_method_not_value(name, name, &owner, span);
                self.error_expr(span)
            }
            Some(Sym::Ty(_)) | Some(Sym::Trait(_)) | Some(Sym::Alias(..)) => {
                self.templated("type-not-value", span).bind("name", name);
                self.error_expr(span)
            }
            None if self.c.scope(self.module).import_failed(name) => self.error_expr(span),
            None => {
                if let Some(&ns) = self.c.scope(self.module).namespaces.get(name) {
                    return self.namespace_not_value(name, ns, span);
                }
                let _ = expected;
                let note;
                let fix;
                if let Some(near) = self.nearest_value(name) {
                    note = Some(format!("did you mean `{near}`?"));
                    fix = crate::diagnostics::candidate_fix(
                        &near,
                        crate::diagnostics::NAMES_IN_SCOPE,
                    );
                } else {
                    note = None;
                    fix = format!(
                        "declare `{name}`, or import it — a name is in scope only from this \
                         module's own declarations and its imports"
                    );
                }
                let d = self.templated("unknown-name", span).bind("name", name);
                d.fix(fix);
                if let Some(n) = note {
                    d.notes.push(n);
                }
                self.error_expr(span)
            }
        }
    }

    /// A namespace written where a value goes: what it names is its members.
    fn namespace_not_value(&mut self, name: &str, ns: ModuleId, span: Span) -> typed::Expr {
        let mut members: Vec<&str> = self
            .c
            .scope(ns)
            .exports
            .iter()
            .filter(|(_, s)| matches!(s, Sym::Fn(_) | Sym::Const(_)))
            .map(|(k, _)| k.as_str())
            .collect();
        members.sort_unstable();
        let fix = match members.first() {
            Some(m) => format!("name one of its members, as in `{name}.{m}`"),
            None => "name one of its members".to_string(),
        };
        self.templated("namespace-not-value", span)
            .bind("name", name)
            .fix(fix);
        self.error_expr(span)
    }

    fn nearest_value(&self, name: &str) -> Option<String> {
        let mut refs: Vec<&str> = self
            .scopes
            .iter()
            .map(|(_, id)| self.local(*id).name.as_str())
            .collect();
        refs.extend(
            self.c
                .scope(self.module)
                .visible()
                .filter(|(_, s)| s.is_value())
                .map(|(k, _)| k),
        );
        nearest(name, &refs).map(|s| s.to_string())
    }

    /// Refuses a use of a function a repository platform's `platform.buri`
    /// declares with no body, such as an entry: nothing implements it.
    fn refuse_platform_declaration(&mut self, f: FnId, span: Span) {
        let info = self.c.tables.fn_info(f);
        if !info.intrinsic || info.self_ty.is_some() || !self.c.is_platform_surface(info.module) {
            return;
        }
        let name = info.name.clone();
        let platform = self
            .c
            .module(info.module)
            .path
            .trim_end_matches("/platform.buri")
            .to_string();
        self.templated("platform-declaration-called", span)
            .bind("name", name)
            .bind("platform", platform);
    }

    fn fn_ref(&mut self, f: FnId, explicit: Option<Vec<Ty>>, span: Span) -> typed::Expr {
        self.refuse_platform_declaration(f, span);
        let targs = self.instantiate_fn(f, explicit, span);
        let info = self.c.tables.fn_info(f);
        let has_requires = info.has_requires;
        let is_lemma = info.is_lemma;
        let params: Vec<Ty> = info
            .params
            .iter()
            .map(|p| substitute(&p.ty, &targs, None))
            .collect();
        let ret = substitute(&info.ret, &targs, None);
        self.needs_verify |= has_requires || is_lemma;
        let ty = Ty::func(params, ret);
        typed::Expr::new(
            typed::ExprKind::FnRef(typed::Callee { id: f, targs }),
            ty,
            span,
        )
    }

    /// Fresh variables for a generic item's parameters, with each bound
    /// recorded as an obligation to discharge once inference has settled.
    fn instantiate(
        &mut self,
        generics: &[GenericInfo],
        explicit: Option<Vec<Ty>>,
        span: Span,
    ) -> Vec<Ty> {
        let targs = self.type_args(generics.len(), explicit, span);
        require_bounds(&mut self.obligations, generics, &targs, span);
        targs
    }

    /// [`Infer::instantiate`] for a function declaration, read where it is
    /// rather than copied out first: a call site is the commonest place a
    /// generic list is asked about, and the copy was a `String` and a bound
    /// list per generic, per call.
    fn instantiate_fn(&mut self, f: FnId, explicit: Option<Vec<Ty>>, span: Span) -> Vec<Ty> {
        let targs = self.type_args(self.c.tables.fn_info(f).generics.len(), explicit, span);
        let generics = &self.c.tables.fn_info(f).generics;
        require_bounds(&mut self.obligations, generics, &targs, span);
        targs
    }

    /// A struct's type arguments: the written ones, else the expected type's,
    /// else fresh variables. A written list of the wrong length is reported.
    fn struct_type_args(
        &mut self,
        con: TyConId,
        explicit: Option<Vec<Ty>>,
        expected: Option<&Ty>,
        head_span: Span,
        span: Span,
    ) -> Vec<Ty> {
        let arity = self.c.tables.tycon(con).arity();
        match explicit {
            Some(ts) if ts.len() == arity => return ts,
            Some(ts) => {
                let name = self.c.tables.tycon(con).name.clone();
                self.templated("type-argument-count", head_span)
                    .bind("subject", format!("`{name}`"))
                    .bind("expected", counted(arity, "type argument"))
                    .bind("given", were_given(ts.len()));
            }
            None => {}
        }
        match expected.map(|t| self.resolve(t).kind()) {
            Some(TyKind::Con(c, ts)) if *c == con => ts.to_vec(),
            _ => (0..arity).map(|_| self.fresh(span)).collect(),
        }
    }

    /// The written type arguments when there are `want` of them, and fresh
    /// variables otherwise.
    fn type_args(&mut self, want: usize, explicit: Option<Vec<Ty>>, span: Span) -> Vec<Ty> {
        match explicit {
            Some(ts) if ts.len() == want => ts,
            Some(ts) => {
                let got = ts.len();
                self.templated("type-argument-count", span)
                    .bind("subject", "this function")
                    .bind("expected", counted(want, "type argument"))
                    .bind("given", were_given(got))
                    .mismatch(want.to_string(), got.to_string());
                (0..want).map(|_| self.fresh(span)).collect()
            }
            None => (0..want).map(|_| self.fresh(span)).collect(),
        }
    }

    /// Resolves a callee that names something statically: a function, an enum
    /// variant, a named context, or a constant.
    fn static_ref(&mut self, e: ExprId) -> Option<Static> {
        match self.tree().expr(e) {
            V::Ident { name, .. } => {
                if self.lookup_local(name).is_some() {
                    return None;
                }
                match self.c.scope(self.module).name(name).cloned()? {
                    Sym::Fn(f) => Some(Static::Fn(f)),
                    Sym::Context(c) => Some(Static::Context(c)),
                    Sym::Const(c) => Some(Static::Const(c)),
                    Sym::Ty(con) => self.tuple_struct(con),
                    _ => None,
                }
            }
            V::Field { base, name, .. } => self.static_ref_field(base, name),
            V::Generic { base, .. } => self.static_ref(base),
            _ => None,
        }
    }

    /// The name the source wrote for an expression, for a diagnostic that shows
    /// the reader their own code back. `f` where there is no name to quote —
    /// the type arguments were attached to a literal or a call result.
    fn written_name(&self, e: ExprId) -> String {
        match self.tree().expr(e) {
            V::Ident { name, .. } | V::Field { name, .. } => name.to_string(),
            _ => "f".to_string(),
        }
    }

    /// The `Field` case on its own, so that `check_field` can ask the question
    /// without building the field node it would otherwise have to hand
    /// `static_ref` — its first act is to require the base to be an identifier
    /// or a namespaced type name, and give up otherwise.
    fn static_ref_field(&mut self, base: ExprId, name: &str) -> Option<Static> {
        // `shapes.Shape.Circle` — a variant qualified through a namespace
        // import. The base is a path of its own rather than an identifier, so
        // it is asked for the type it names before the one-identifier cases
        // below. A namespace qualifies an enum the way it qualifies anything
        // else, so the variants of that enum are reached the same way.
        if let Some(con) = self.namespaced_tycon(base) {
            return self.variant_named(con, name);
        }
        let V::Ident { name: head, .. } = self.tree().expr(base) else {
            return None;
        };
        if self.lookup_local(head).is_some() {
            return None;
        }
        // `list.map` — a member of a namespace import.
        if let Some(ns) = self.c.scope(self.module).namespaces.get(head).copied() {
            return match self.c.lookup_export(ns, name)? {
                Sym::Fn(f) => Some(Static::Fn(f)),
                Sym::Context(c) => Some(Static::Context(c)),
                Sym::Const(c) => Some(Static::Const(c)),
                Sym::Ty(con) => self.tuple_struct(con),
                _ => None,
            };
        }
        // `Shape.Circle` — a qualified variant.
        if let Some(Sym::Ty(con)) = self.c.scope(self.module).name(head).cloned() {
            return self.variant_named(con, name);
        }
        None
    }

    /// What `Type.name` names when `Type` is `con`: its variant `name`, or,
    /// for an enum or a type cut short that declares none, `NoVariant`.
    fn variant_named(&self, con: TyConId, name: &str) -> Option<Static> {
        if let Some(index) = self.c.tables.variant_index(con, name) {
            return Some(Static::Variant(con, index));
        }
        let t = self.c.tables.tycon(con);
        (t.cut_short || matches!(t.def, TyDef::Enum { .. })).then_some(Static::NoVariant(con))
    }

    /// The type `ns.Name` names, where `ns` is a namespace import. `None` for
    /// anything else, including a `ns` that a local shadows and a member the
    /// module does not export — the caller carries on to whatever the
    /// expression is instead, and `namespace_member_missing` reports the
    /// member.
    fn namespaced_tycon(&mut self, e: ExprId) -> Option<TyConId> {
        let V::Field { base, name, .. } = self.tree().expr(e) else {
            return None;
        };
        let V::Ident { name: head, .. } = self.tree().expr(base) else {
            return None;
        };
        if self.lookup_local(head).is_some() {
            return None;
        }
        let ns = self.c.scope(self.module).namespaces.get(head).copied()?;
        match self.c.lookup_export(ns, name)? {
            Sym::Ty(con) => Some(con),
            _ => None,
        }
    }

    /// A tuple struct's name is also its constructor, and `struct Meters(F64)`
    /// is the newtype pattern the operator traits exist for.
    fn tuple_struct(&self, con: TyConId) -> Option<Static> {
        match &self.c.tables.tycon(con).def {
            TyDef::Struct {
                form: StructForm::Tuple(decl),
                ..
            } => Some(Static::TupleStruct(con, *decl)),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn construct_tuple_struct(
        &mut self,
        con: TyConId,
        decl: TupleDecl,
        explicit: Option<Vec<Ty>>,
        args: &[ExprId],
        span: Span,
        expected: Option<&Ty>,
        head_span: Span,
    ) -> typed::Expr {
        let fields = self.c.tables.tycon(con).fields().as_slice().to_vec();
        let targs = self.struct_type_args(con, explicit, expected, head_span, span);
        // A struct with any private field cannot be constructed from scratch
        // outside its module.
        for f in &fields {
            self.check_field_visible(con, f, span);
        }
        let param_types: Vec<Ty> = fields
            .iter()
            .map(|f| substitute(&f.ty, &targs, None))
            .collect();
        let checked = if args.len() == param_types.len() {
            self.check_args(args, &param_types)
        } else {
            let name = self.c.tables.tycon(con).name.clone();
            let shape = shape_of_struct(self.c, con, decl);
            // A tuple struct's fields are numbered, not named, so there is
            // nothing here for a fix to quote.
            let fill: Vec<ParamInfo> = param_types.iter().map(|t| unnamed_slot(t, span)).collect();
            let checked = self.check_unpaired(args);
            let call = Miscounted {
                fill: &fill,
                types: &param_types,
                args,
                checked: &checked,
            };
            self.report_wrong_value_count(span, &name, &shape, &call);
            checked
        };
        let ty = Ty::con(con, targs.clone());
        typed::Expr::new(
            typed::ExprKind::StructLit {
                con,
                targs,
                fields: checked,
            },
            ty,
            span,
        )
    }

    // -----------------------------------------------------------------------
    // Calls
    // -----------------------------------------------------------------------

    fn check_call(
        &mut self,
        callee: ExprId,
        args: &'b [ExprId],
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // `old(expr)` in `ensures` evaluates `expr` in entry state.
        if self.in_ensures {
            if let V::Ident { name: "old", .. } = self.tree().expr(callee) {
                return self.check_old_expr(args, span, expected);
            }
        }

        // `.Some(x)` — the inferred-type dot form as a constructor.
        if let V::DotVariant {
            name, span: dspan, ..
        } = self.tree().expr(callee)
        {
            return self.check_dot_variant_call(name, args, dspan, span, expected);
        }

        let explicit = match self.tree().expr(callee) {
            V::Generic { args: targs, .. } => Some(self.elaborate_all(targs)),
            _ => None,
        };

        // A method call has no production of its own: it is a `Field` whose
        // base is a value.
        // Once: `static_ref` walks the callee and hashes a name or two, and a
        // namespaced call asked it the same question twice.
        let statically = self.static_ref(callee);
        if statically.is_none() {
            let bare = self.tree().strip_type_args(callee);
            if let V::Field {
                base,
                name,
                name_span,
                ..
            } = self.tree().expr(bare)
            {
                return self
                    .check_method_call(base, name, name_span, args, explicit, span, expected);
            }
        }

        match statically {
            Some(Static::Fn(f)) => self.call_fn(f, explicit, args, span, None, expected),
            Some(Static::Variant(con, index)) => {
                let head_span = self.tree().span(callee);
                self.construct_variant(con, index, args, span, expected, head_span)
            }
            Some(Static::NoVariant(con)) => {
                let name = self.written_name(callee);
                self.report_no_variant(con, &name, self.tree().span(callee));
                self.error_expr(span)
            }
            Some(Static::TupleStruct(con, decl)) => {
                let head_span = self.tree().span(callee);
                self.construct_tuple_struct(con, decl, explicit, args, span, expected, head_span)
            }
            Some(Static::Context(cid)) => {
                if !args.is_empty() {
                    self.templated("context-parameters", span);
                }
                if self.in_contract || self.in_ghost {
                    return self.report_effect_in_contract(span);
                }
                if !self.may_build_context() {
                    self.templated("misplaced-context", span);
                }
                // `None` is a use that closes a cycle, already reported.
                match super::inference::context_checked(self.c, cid, span) {
                    Some(c) => typed::Expr::new(
                        typed::ExprKind::CtxCall {
                            decl: cid,
                            ctor: c.ctor,
                        },
                        Ty::ctx(c.ty),
                        span,
                    ),
                    None => typed::Expr::new(typed::ExprKind::Error, Ty::ERROR, span),
                }
            }
            _ => {
                if let V::Ident { name: "old", .. } = self.tree().expr(callee) {
                    if self.lookup_local("old").is_none() {
                        return self.report_old_outside_ensures(args, span);
                    }
                }
                // A call through a value of function type.
                let c = self.check_expr(callee, None);
                let cty = self.resolve(&c.ty);
                match cty.kind() {
                    TyKind::Fn(params, ret) => {
                        let checked = self.check_value_args(params, ret, args, span);
                        typed::Expr::new(
                            typed::ExprKind::CallValue {
                                callee: Box::new(c),
                                args: checked,
                            },
                            *ret,
                            span,
                        )
                    }
                    TyKind::Error => self.error_expr(span),
                    _ => {
                        let shown = self.show_ty(&cty);
                        let callee_span = self.tree().span(callee);
                        self.templated("not-callable", callee_span)
                            .bind("type", shown);
                        self.error_expr(span)
                    }
                }
            }
        }
    }

    /// Arguments are evaluated left to right before the call, and each is
    /// checked against its parameter's type so that a literal is pinned by it.
    /// The arguments of a call through a value of type `fn(params) => ret`,
    /// with a wrong count reported against the type.
    fn check_value_args(
        &mut self,
        params: &[Ty],
        ret: &Ty,
        args: &[ExprId],
        span: Span,
    ) -> Vec<typed::Expr> {
        if params.len() == args.len() {
            return self.check_args(args, params);
        }
        let shown = self.show_ty(&Ty::func(params.iter().copied(), *ret));
        let fill: Vec<ParamInfo> = params.iter().map(|t| unnamed_slot(t, span)).collect();
        let checked = self.check_unpaired(args);
        let call = Miscounted {
            fill: &fill,
            types: params,
            args,
            checked: &checked,
        };
        self.report_argument_count_mismatch(span, &shown, &call);
        checked
    }

    fn check_args(&mut self, args: &[ExprId], params: &[Ty]) -> Vec<typed::Expr> {
        let mut out = Vec::with_capacity(args.len());
        self.check_args_into(args, params, &mut out);
        out
    }

    /// [`Infer::check_args`], appending to a list that may already hold the
    /// receiver. Every caller has counted as many arguments as parameters.
    fn check_args_into(&mut self, args: &[ExprId], params: &[Ty], out: &mut Vec<typed::Expr>) {
        for (a, want) in args.iter().zip(params) {
            let checked = self.check_expr(*a, Some(want));
            let aspan = self.tree().span(*a);
            self.unify_at(aspan, &checked.ty, want, "the parameter type is");
            out.push(checked);
        }
    }

    fn call_fn(
        &mut self,
        f: FnId,
        explicit: Option<Vec<Ty>>,
        args: &[ExprId],
        span: Span,
        receiver: Option<typed::Expr>,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // The declaration is read, not owned: copying `FnInfo` here copied the
        // name, every parameter's name, and every parameter's type tree, once
        // per call site in the program. Only a bodyless declaration can be a
        // platform's or `lazy.load`, so the flag is read once for both.
        let intrinsic = self.c.tables.fn_info(f).intrinsic;
        if intrinsic {
            self.refuse_platform_declaration(f, span);
        }
        let ghost_ctx_idx = if self.in_ghost || self.in_contract {
            self.ghost_omitted_alloc_ctx_index(f, receiver.is_some(), args.len())
        } else {
            None
        };
        let targs = if ghost_ctx_idx.is_some() {
            self.instantiate_fn_ghost_alloc(f, explicit, span)
        } else {
            self.instantiate_fn(f, explicit, span)
        };
        // A bodyless declaration is the runtime's, and its key carries no type
        // arguments: what is written here is the only record of what the value
        // it answers holds. `Infer::check_erased_calls` is where that is held
        // to, and why; the gate is the whole of what this costs at a call the
        // question cannot be about.
        if !targs.is_empty() {
            let info = self.c.tables.fn_info(f);
            let watched = info.intrinsic && super::inference::answers_its_own_type(info);
            if watched {
                self.erased_calls.push((f, targs.clone(), span));
            }
        }
        let self_ty = receiver.as_ref().map(|r| self.resolve(&r.ty));
        // The parameter types live only as long as this call is checked, so
        // the list is borrowed from the body's spares and given back below.
        let mut params = self.ty_lists.pop().unwrap_or_default();
        let (ret, has_requires, is_lemma) = {
            let info = self.c.tables.fn_info(f);
            params.extend(
                info.params
                    .iter()
                    .map(|p| substitute(&p.ty, &targs, self_ty.as_ref())),
            );
            (
                substitute(&info.ret, &targs, self_ty.as_ref()),
                info.has_requires,
                info.is_lemma,
            )
        };

        // Type information flows outside-in: unifying the return type with
        // what the call site wants *before* visiting the arguments is what
        // lets `xs.fold(f, .None)` know which enum `.None` names, and what
        // pins a numeric literal argument to the width the callee declared.
        if let Some(exp) = expected {
            let _ = self.subst.unify(&self.c.tables, &ret, exp);
        }

        // A method's receiver takes the first parameter. A trait may declare
        // a method with no `self` at all, and an `impl` of it is still reached
        // through the method table, so the subtraction is saturating rather
        // than a claim about the declaration.
        let expected_args = if receiver.is_some() {
            params.len().saturating_sub(1)
        } else {
            params.len()
        };

        let mut hir_args = Vec::with_capacity(args.len().saturating_add(1));
        // The receiver takes the first slot and the arguments are checked
        // against what is left, which is a subslice rather than a copy of the
        // list with its head removed.
        let mut param_types: &[Ty] = &params;
        if let Some(r) = receiver {
            let Some((want, rest)) = params.split_first() else {
                // A trait may declare a function with no `self`, and an
                // `impl` of it still lands in the method table.
                let name = self.c.tables.fn_info(f).name.clone();
                self.ty_lists.push(params);
                return self.refuse_selfless_call(name, args, span);
            };
            self.unify_at(r.span, &r.ty, want, "the receiver is");
            param_types = rest;
            hir_args.push(r);
        }
        if let Some(ctx_rel) = ghost_ctx_idx {
            self.check_ghost_args_into(args, param_types, ctx_rel, span, &mut hir_args);
        } else if args.len() == expected_args {
            self.check_args_into(args, param_types, &mut hir_args);
        } else {
            let (name, declared) = {
                let info = self.c.tables.fn_info(f);
                (info.name.clone(), info.params.clone())
            };
            let signature = signature_of_fn(self.c, f);
            // The receiver fills the first parameter, so neither it nor that
            // parameter takes part in what the arguments are lined up against.
            let taken = declared.len().saturating_sub(param_types.len());
            let fill: Vec<ParamInfo> = declared.into_iter().skip(taken).collect();
            let types = param_types.to_vec();
            let checked = self.check_unpaired(args);
            let call = Miscounted {
                fill: &fill,
                types: &types,
                args,
                checked: &checked,
            };
            self.report_wrong_argument_count(span, &name, &signature, &call);
            hir_args.extend(checked);
        }
        params.clear();
        self.ty_lists.push(params);
        if intrinsic {
            self.check_lazy_load(f, &hir_args, args, span);
        }
        if let [_, typed::Expr {
            kind: typed::ExprKind::Int(m, negative),
            span: at,
            ..
        }] = hir_args.as_slice()
        {
            self.check_literal_operand(f, m.get(), *negative, *at);
        }
        if (self.in_contract || self.in_ghost) && ghost_ctx_idx.is_none() {
            self.check_contract_call_purity(f, span);
        }
        self.needs_verify |= has_requires || is_lemma;
        typed::Expr::new(
            typed::ExprKind::CallFn {
                func: typed::Callee { id: f, targs },
                args: hir_args,
            },
            ret,
            span,
        )
    }

    // -----------------------------------------------------------------------
    // A call that does not pass what the declaration takes
    // -----------------------------------------------------------------------

    #[cold]
    #[inline(never)]
    fn check_return_value(&mut self, span: Span) -> typed::Expr {
        if self.in_old {
            self.templated("return-outside-ensures", span)
                .note("`old(...)` evaluates in entry state, before `return` exists");
            return self.error_expr(span);
        }
        match self.lookup_local("return") {
            Some(l) => typed::Expr::new(typed::ExprKind::Local(l), self.local_ty(l), span),
            None => {
                self.templated("return-outside-ensures", span);
                self.error_expr(span)
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn check_old_expr(
        &mut self,
        args: &'b [ExprId],
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        let [arg_id] = args else {
            let _ = self.check_unpaired(args);
            self.templated("old-outside-ensures", span)
                .note("`old(...)` expects exactly one argument");
            return self.error_expr(span);
        };
        let prev_old = self.in_old;
        self.in_old = true;
        let inner = self.check_expr(*arg_id, expected);
        self.in_old = prev_old;
        let ty = inner.ty;
        typed::Expr::new(typed::ExprKind::Old(Box::new(inner)), ty, span)
    }

    #[cold]
    #[inline(never)]
    fn report_old_outside_ensures(&mut self, args: &'b [ExprId], span: Span) -> typed::Expr {
        let _ = self.check_unpaired(args);
        self.templated("old-outside-ensures", span);
        self.error_expr(span)
    }

    #[cold]
    #[inline(never)]
    fn report_ghost_in_executable(&mut self, name: &str, name_span: Span) {
        self.templated("ghost-in-executable", name_span)
            .bind("field", name.to_string());
    }

    #[cold]
    #[inline(never)]
    fn check_ghost_args_into(
        &mut self,
        args: &[ExprId],
        param_types: &[Ty],
        ctx_rel: usize,
        span: Span,
        hir_args: &mut Vec<typed::Expr>,
    ) {
        for (&a, want) in args.iter().zip(param_types.iter().take(ctx_rel)) {
            let checked = self.check_expr(a, Some(want));
            let aspan = self.tree().span(a);
            self.unify_at(aspan, &checked.ty, want, "the argument is");
            hir_args.push(checked);
        }
        for want in param_types.iter().skip(ctx_rel).take(1) {
            let unit = typed::Expr::new(typed::ExprKind::Unit, Ty::UNIT, span);
            let _ = self.subst.unify(&self.c.tables, want, &Ty::UNIT);
            hir_args.push(unit);
        }
        for (&a, want) in args
            .iter()
            .skip(ctx_rel)
            .zip(param_types.iter().skip(ctx_rel.saturating_add(1)))
        {
            let checked = self.check_expr(a, Some(want));
            let aspan = self.tree().span(a);
            self.unify_at(aspan, &checked.ty, want, "the argument is");
            hir_args.push(checked);
        }
    }

    /// In ghost or contract context, returns the relative index (in non-receiver
    /// params) of an omitted `Allocator`-only `ctx` parameter so pure proof
    /// code can update ghost `Set`/`Map` values without runtime allocation.
    #[cold]
    #[inline(never)]
    fn ghost_omitted_alloc_ctx_index(
        &self,
        f: FnId,
        has_receiver: bool,
        arg_count: usize,
    ) -> Option<usize> {
        let info = self.c.tables.fn_info(f);
        let tables = &self.c.tables;
        let expected_args = if has_receiver {
            info.params.len().saturating_sub(1)
        } else {
            info.params.len()
        };
        if arg_count.saturating_add(1) != expected_args {
            return None;
        }
        let only_alloc_effects = info.generics.iter().all(|g| {
            g.bounds
                .iter()
                .all(|t| *t == TraitId::ALLOCATOR || !tables.trait_(*t).is_effect)
        });
        if !only_alloc_effects {
            return None;
        }
        let skip = usize::from(has_receiver);
        info.params
            .iter()
            .skip(skip)
            .position(|p| p.role == ParamRole::Ctx)
    }

    #[cold]
    #[inline(never)]
    fn instantiate_fn_ghost_alloc(
        &mut self,
        f: FnId,
        explicit: Option<Vec<Ty>>,
        span: Span,
    ) -> Vec<Ty> {
        let targs = self.type_args(self.c.tables.fn_info(f).generics.len(), explicit, span);
        let generics = &self.c.tables.fn_info(f).generics;
        for (g, &ty) in generics.iter().zip(targs.iter()) {
            for &tr in &g.bounds {
                if tr != TraitId::ALLOCATOR {
                    self.obligations.push((ty, tr, span));
                }
            }
        }
        targs
    }

    #[cold]
    #[inline(never)]
    fn check_forall(
        &mut self,
        name_loc: crate::parsing::flat::Location,
        ty: TypeId,
        cond: Option<ExprId>,
        body: ExprId,
        span: Span,
    ) -> typed::Expr {
        if !self.in_contract {
            self.templated("forall-outside-contract", span);
        }
        let name = self.tree().text(name_loc);
        let name_span = self.tree().span_of(name_loc);
        let bound_ty = self.c.elaborate(self.module, &self.generics, ty);
        let bool_ty = self.prim(Prim::Bool);
        let scope = self.push_scope();
        let var = self.new_local(name, bound_ty, name_span);
        self.bind(name, var);
        self.note_capture_risk(var, &bound_ty);
        let checked_cond = cond.map(|c| {
            let ce = self.check_expr(c, Some(&bool_ty));
            let cs = ce.span;
            self.unify_at(cs, &ce.ty, &bool_ty, "`forall` condition expects");
            ce
        });
        let checked_body = self.check_expr(body, Some(&bool_ty));
        let bs = checked_body.span;
        self.unify_at(bs, &checked_body.ty, &bool_ty, "`forall` body expects");
        self.pop_scope(scope);
        typed::Expr::new(
            typed::ExprKind::Forall(Box::new(typed::ForallExpr {
                var,
                var_ty: bound_ty,
                cond: checked_cond,
                body: checked_body,
            })),
            bool_ty,
            span,
        )
    }

    #[cold]
    #[inline(never)]
    fn report_effect_in_contract(&mut self, span: Span) -> typed::Expr {
        self.templated("effect-in-contract", span);
        self.error_expr(span)
    }

    #[cold]
    #[inline(never)]
    fn check_contract_trait_purity(&mut self, tid: TraitId, span: Span) {
        if self.c.tables.trait_(tid).is_effect {
            self.templated("effect-in-contract", span);
        }
    }

    #[cold]
    #[inline(never)]
    fn check_contract_call_purity(&mut self, f: FnId, span: Span) {
        let info = self.c.tables.fn_info(f);
        let tables = &self.c.tables;
        let impure =
            info.params.iter().any(|p| {
                p.role == ParamRole::Ctx || tables.is_effect_carrying(&p.ty, &info.generics)
            }) || info
                .generics
                .iter()
                .any(|g| g.bounds.iter().any(|t| tables.trait_(*t).is_effect));
        if impure {
            self.templated("effect-in-contract", span);
        }
    }

    /// The arguments of a call whose count is already wrong, each checked on
    /// its own.
    ///
    /// Pairing them with the parameters left to right would be a guess — the
    /// call is short somewhere, or long — and a guess that lands wrong is a
    /// type error about an argument that is fine, printed under a diagnostic
    /// that has already said what the mistake was.
    fn check_unpaired(&mut self, args: &[ExprId]) -> Vec<typed::Expr> {
        args.iter().map(|a| self.check_expr(*a, None)).collect()
    }

    /// Reports the count, and prints what the declaration takes.
    fn report_wrong_argument_count(
        &mut self,
        span: Span,
        name: &str,
        signature: &str,
        call: &Miscounted<'_>,
    ) {
        let mut d = Diagnostic::templated("argument-count", span)
            .with_bind("callee", format!("`{name}`"))
            .with_bind("expected", counted(call.types.len(), "argument"))
            .with_bind("given", were_given(call.checked.len()))
            .with_bind("signature", signature.to_string())
            .with_mismatch(call.types.len().to_string(), call.checked.len().to_string());
        if let Some(at) = self.missing_slot(call) {
            let missing = call.fill.get(at).map_or(String::new(), |p| p.name.clone());
            d = d.with_fix(format!(
                "`{name}` requires a `{missing}` parameter: {signature}"
            ));
        }
        self.c.diags.push(d);
    }

    /// The same for a call through a value, whose type has parameters and no
    /// names for them: what is missing is named by its position.
    fn report_argument_count_mismatch(&mut self, span: Span, shown: &str, call: &Miscounted<'_>) {
        let mut d = Diagnostic::templated("argument-count", span)
            .with_bind("callee", "this function")
            .with_bind("expected", counted(call.types.len(), "argument"))
            .with_bind("given", were_given(call.checked.len()))
            .with_bind("signature", shown.to_string())
            .with_mismatch(call.types.len().to_string(), call.checked.len().to_string());
        if let Some(at) = self.missing_slot(call) {
            let which = ordinal(at.saturating_add(1));
            d = d.with_fix(format!("the {which} argument is missing: {shown}"));
        }
        self.c.diags.push(d);
    }

    /// And for a constructor. Its values are positional however the
    /// declaration writes them, so the position is what a fix can name.
    fn report_wrong_value_count(
        &mut self,
        span: Span,
        name: &str,
        shape: &str,
        call: &Miscounted<'_>,
    ) {
        let mut d = Diagnostic::templated("payload-count", span)
            .with_bind("name", name.to_string())
            .with_bind("expected", counted(call.types.len(), "value"))
            .with_bind("given", were_given(call.checked.len()))
            .with_bind("shape", shape.to_string())
            .with_mismatch(call.types.len().to_string(), call.checked.len().to_string());
        if let Some(at) = self.missing_slot(call) {
            let which = ordinal(at.saturating_add(1));
            d = d.with_fix(format!("`{name}` is missing its {which} value: {shape}"));
        }
        self.c.diags.push(d);
    }

    /// The position the call left out, where the arguments say which.
    ///
    /// Only when exactly one is missing, and only when exactly one position
    /// answers: a call whose arguments line up two ways has not said which one
    /// it forgot, and a guess would send the reader to the wrong end of the
    /// line. Then the fix prints the shape and names nothing.
    fn missing_slot(&self, call: &Miscounted<'_>) -> Option<usize> {
        let Miscounted {
            fill,
            types,
            args,
            checked,
            ..
        } = *call;
        if checked.len().saturating_add(1) != types.len() {
            return None;
        }
        let mut found: Option<usize> = None;
        for skip in 0..types.len() {
            // One copy per reading: an alignment is a sequence of unifications,
            // and the ones a losing reading made must not be left behind.
            let mut probe = self.subst.clone();
            let lines_up = checked.iter().zip(args).enumerate().all(|(i, (arg, id))| {
                let at = if i < skip { i } else { i.saturating_add(1) };
                match (fill.get(at), types.get(at)) {
                    (Some(p), Some(want)) => self.argument_fits(*id, &arg.ty, p, want, &mut probe),
                    _ => false,
                }
            });
            if !lines_up {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some(skip);
        }
        found
    }

    /// Whether this argument could be the one that parameter takes.
    ///
    /// A dot form has no type of its own — it takes one from where it is
    /// passed — and still says what kind of parameter it could fill: an enum
    /// with that variant, and nothing else. A `ctx` parameter takes a context,
    /// and a value that carries no effect is not one, which is what makes a
    /// forgotten context nameable rather than a guess between two positions.
    fn argument_fits(
        &self,
        arg: ExprId,
        ty: &Ty,
        param: &ParamInfo,
        want: &Ty,
        probe: &mut Subst<LitCheck<'b>>,
    ) -> bool {
        if let Some(variant) = self.dot_form(arg) {
            let TyKind::Con(con, _) = probe.shallow(want).kind() else {
                return false;
            };
            return self.c.tables.variant_index(*con, &variant).is_some();
        }
        let resolved = probe.shallow(ty);
        if !resolved.is_error()
            && self.c.tables.is_effect_carrying(&resolved, &self.generics)
                != (param.role == ParamRole::Ctx)
        {
            return false;
        }
        probe.unify(&self.c.tables, ty, want).is_ok()
    }

    /// The variant a `.Some(x)` or a bare `.None` names.
    fn dot_form(&self, e: ExprId) -> Option<String> {
        let t = self.tree();
        let head = match t.expr(e) {
            V::Call { callee, .. } => t.strip_type_args(callee),
            _ => e,
        };
        match t.expr(head) {
            V::DotVariant { name, .. } => Some(name.to_string()),
            _ => None,
        }
    }

    /// `core/lazy`'s `load` takes the **name of a function**, and nothing else.
    ///
    /// `load<F>(f: F): F` is generic in what it is handed, because what it
    /// answers is what it was given. So the type says nothing, and the one
    /// thing the whole feature needs — a body to move into a chunk — is a
    /// property of the *expression*: a name resolving to a function has one, a
    /// lambda written at the call has nowhere to be moved from, and an `Int`
    /// is not a function at all.
    ///
    /// Checked here rather than in `middle::chunks` because here is where the
    /// span is. That pass answers a `load` it cannot split by splitting
    /// nothing, which is the right answer for a program this has already
    /// refused.
    fn check_lazy_load(&mut self, f: FnId, checked: &[typed::Expr], args: &[ExprId], span: Span) {
        {
            let info = self.c.tables.fn_info(f);
            // Only a bodyless declaration reaches here (`call_fn`).
            if info.name != "load" {
                return;
            }
            if self.c.module(info.module).path != "core/lazy" {
                return;
            }
        }
        let Some(arg) = checked.first() else { return };
        if matches!(arg.kind, typed::ExprKind::FnRef(_) | typed::ExprKind::Error) {
            return;
        }
        let at = args.first().map(|a| self.tree().span(*a)).unwrap_or(span);
        // Named through the solver, never around it: the argument is checked
        // before anything settles it, so rendering the bare `Ty` told a reader
        // their `lazy.load(3)` "is _1". A literal answers with the type it
        // defaults to, and a variable nothing constrains says so in words.
        let resolved = self.resolve(&arg.ty);
        let described = match resolved.kind() {
            TyKind::Fn(..) => String::from("a function value"),
            _ => {
                let spelled =
                    show_in_diagnostic(&self.c.tables, &self.subst, &self.generics, &resolved);
                match spelled {
                    Spelling::Unconstrained => spelled.quoted(),
                    _ => spelled.name().to_string(),
                }
            }
        };
        self.c
            .diags
            .push(Diagnostic::templated("load-not-function", at).with_bind("got", described));
    }

    // -----------------------------------------------------------------------
    // Method calls
    // -----------------------------------------------------------------------

    /// `field` is the `x.f` node, not the receiver: a method call has no
    /// production of its own, and taking the one id rather than the receiver
    /// and the name separately keeps the receiver, the name and the name's
    /// span from being able to disagree.
    #[allow(
        clippy::too_many_arguments,
        reason = "the receiver's field access, taken apart by the caller"
    )]
    fn check_method_call(
        &mut self,
        base: ExprId,
        name: &'b str,
        name_span: Span,
        args: &'b [ExprId],
        explicit: Option<Vec<Ty>>,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // `fs.appendBytes(...)` — the base is a namespace, so what is missing
        // is the member. Asked before the receiver, which has no value to check.
        if self.namespace_member_missing(base, name, name_span) {
            return self.error_expr(span);
        }
        let recv = self.check_expr(base, None);
        // A literal that reaches a method call with nothing else constraining
        // it takes its default — `Int` for an integer literal, `Float` for a
        // float — so `5.abs()` resolves in `core/number` (SPEC 5.1.1).
        let recv_ty = self.default_numeric_receiver(&recv.ty);

        // A field of function type is called as `(x.f)(...)`.
        if let TyKind::Con(con, targs) = recv_ty.kind() {
            let found = self
                .c
                .tables
                .field_index(*con, name)
                .map(|i| (i, self.c.tables.tycon(*con).fields().get(i).clone()));
            if let Some((i, f)) = found {
                self.check_field_visible(*con, &f, name_span);
                if f.ghost && !self.in_contract && !self.in_ghost {
                    self.report_ghost_in_executable(&f.name, name_span);
                }
                let decl_ty = f.ty;
                let fty = substitute(&decl_ty, targs, None);
                let base_hir = typed::Expr::new(
                    typed::ExprKind::Field {
                        base: Box::new(recv),
                        index: i,
                    },
                    fty,
                    span,
                );
                return match self.resolve(&fty).kind() {
                    TyKind::Fn(params, ret) => {
                        let checked = self.check_value_args(params, ret, args, span);
                        typed::Expr::new(
                            typed::ExprKind::CallValue {
                                callee: Box::new(base_hir),
                                args: checked,
                            },
                            *ret,
                            span,
                        )
                    }
                    _ => {
                        let shown = self.show_ty(&self.resolve(&fty));
                        self.templated("field-not-callable", span)
                            .bind("field", name.to_string())
                            .bind("type", shown);
                        self.error_expr(span)
                    }
                };
            }
        }

        self.call = (base, args);
        match self.resolve_method(&recv_ty, name, name_span) {
            Some(MethodTarget::Direct(f)) => {
                self.call_fn(f, explicit, args, span, Some(recv), expected)
            }
            Some(MethodTarget::Bound(tid, index)) => {
                self.call_trait_method((tid, index), recv, args, explicit, span, expected)
            }
            Some(MethodTarget::Reported) => {
                let _ = self.check_unpaired(args);
                self.error_expr(span)
            }
            None => {
                self.report_no_method(&recv_ty, name, name_span);
                self.error_expr(span)
            }
        }
    }

    /// Resolving `x.f()` needs the receiver's head type constructor. An
    /// unpinned numeric literal has none yet, so this is where its default
    /// applies.
    fn default_numeric_receiver(&mut self, ty: &Ty) -> Ty {
        let resolved = self.resolve(ty);
        let TyKind::Var(id) = resolved.kind() else {
            return resolved;
        };
        let Some(class) = self.subst.class_of(*id) else {
            return resolved;
        };
        let default = match class {
            NumClass::Int => self.prim(Prim::I64),
            NumClass::Float => self.prim(Prim::F64),
        };
        let _ = self.subst.unify(&self.c.tables, &Ty::var(*id), &default);
        self.resolve(ty)
    }

    /// Three steps, each a lookup rather than a search (SPEC 6.7.3).
    fn resolve_method(&mut self, recv: &Ty, name: &str, span: Span) -> Option<MethodTarget> {
        match recv.kind() {
            // If the receiver's type is concrete, the method is in that type's
            // defining module.
            TyKind::Con(con, _) => {
                if let Some(f) = self.c.tables.method(*con, name) {
                    self.check_method_visible(f, span);
                    // A method an `impl` supplied lands in the type's ordinary
                    // namespace, so `host.stdout.println(...)` — the effect's
                    // implementation, named outright — is a `Direct` hit and
                    // never reaches `find_in_bounds`. It is the same call
                    // written the third way, and it is refused for the same
                    // reason.
                    if let Some((tid, _)) = self.c.tables.fn_info(f).impl_of {
                        if self.report_effect_method(tid, name, span) {
                            return Some(MethodTarget::Reported);
                        }
                    }
                    return Some(MethodTarget::Direct(f));
                }
                // Methods supplied by an `impl` land in the type's ordinary
                // method namespace — including the ones `derive` generates,
                // which have no function of their own to point at.
                let traits = self.c.tables.traits_of_con(*con).to_vec();
                self.find_in_bounds(&traits, name, span)
            }
            // The defining module of `[T]` is `core/list`.
            TyKind::Array(_) => self
                .c
                .tables
                .array_methods
                .get(name)
                .copied()
                .map(MethodTarget::Direct),
            // If the receiver is a type parameter, the method must be declared
            // by one of its bounds. A bare parameter with no bounds has no
            // methods.
            TyKind::Param(i) => {
                let bounds = self.generics.get(*i as usize)?.bounds.clone();
                let found = self.find_in_bounds(&bounds, name, span);
                if let Some(MethodTarget::Bound(tid, _)) = found {
                    self.note_bound_used(*i, tid);
                }
                found
            }
            // A context value satisfies exactly the effects it binds.
            TyKind::Ctx(id, _) => {
                let bounds: Vec<TraitId> = self
                    .c
                    .tables
                    .ctx_type(*id)
                    .bindings
                    .iter()
                    .map(|(t, _)| *t)
                    .collect();
                self.find_in_bounds(&bounds, name, span)
            }
            TyKind::SelfTy => {
                let con = self.self_con?;
                self.resolve_method(&Ty::con(con, []), name, span)
            }
            _ => None,
        }
    }

    fn find_in_bounds(
        &mut self,
        bounds: &[TraitId],
        name: &str,
        span: Span,
    ) -> Option<MethodTarget> {
        let mut found: Option<(TraitId, MethodId)> = None;
        for b in bounds {
            if let Some(i) = self.c.tables.trait_(*b).method_index(name) {
                // Where two bounds declare the same method name, the call is
                // ambiguous and must be disambiguated by calling the trait
                // method as a function.
                if let Some((prev, prev_index)) = found {
                    let a = self.c.tables.trait_(prev).name.clone();
                    let c = self.c.tables.trait_(*b).name.clone();
                    let (recv, args) = self.call;
                    let t = self.tree();
                    let call = std::iter::once(recv)
                        .chain(args.iter().copied())
                        .map(|e| t.text(flat::Location::of(t.span(e))))
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.templated("ambiguous-trait-method", span)
                        .bind("method", name.to_string())
                        .bind("first_trait", a.clone())
                        .bind("second_trait", c)
                        .fix(format!(
                            "call it as a function to say which: `{a}.{name}({call})`"
                        ));
                    return Some(MethodTarget::Bound(prev, prev_index));
                }
                found = Some((*b, i));
            }
        }
        let (tid, index) = found?;
        if self.report_effect_method(tid, name, span) {
            return Some(MethodTarget::Reported);
        }
        Some(MethodTarget::Bound(tid, index))
    }

    /// An effect's methods are called through the module that wraps the
    /// effect, never on the value that carries it (SPEC 10.2).
    ///
    /// `ctx.println(t)` is `io.println(ctx, t)`, and this is what says so for
    /// all three shapes a reader can write. Two of them — a `context` value
    /// and a `ctx: C` bounded by an effect — reach a method through a *bound*,
    /// which is [`Self::find_in_bounds`]. The third is `host.stdout.println(t)`
    /// in `main`: an `impl`-supplied method lands in the type's ordinary
    /// namespace, so that one is a `Direct` hit in [`Self::resolve_method`]'s
    /// `Ty::Con` arm and is reported from there. Two call sites, one rule, one
    /// message.
    ///
    /// **Two layers are below the line and keep the method form.** The
    /// standard library is where the wrappers are, so its bodies are the only
    /// thing that reaches an effect at all; and the body of an `impl` that
    /// *supplies* an effect is where the operation is implemented, which is
    /// what keeps SPEC 10.8's attenuation wrapper writable —
    /// `impl<C: Fs> Fs for ReadOnly<C> { fn readFile(self, p) { self.0.readFile(p) } }`
    /// cannot be `fs.readText(self.0, p)`, because that wrapper is bounded
    /// `Allocator + Fs` and the impl carries only `C: Fs`. The carve-out grants no
    /// new authority: an implementor can only reach an inner context somebody
    /// already handed it.
    ///
    /// The target is still returned by the caller, so the rest of the body
    /// checks against the type the method really has and one wrong call does
    /// not cascade — the shape `ambiguous-trait-method` above already uses.
    fn report_effect_method(&mut self, tid: TraitId, name: &str, span: Span) -> bool {
        if !self.c.tables.trait_(tid).is_effect || self.may_call_effect_method() {
            return false;
        }
        let effect = self.c.tables.trait_(tid).name.clone();
        let door = standard_library::wrapper(&effect, name);
        let d = self
            .templated("effect-method-call", span)
            .bind("effect", effect.clone())
            .bind("method", name.to_string());
        match door {
            Some(row) => {
                d.fix(row.fix());
                if let Some(import) = row.import() {
                    d.notes.push(import);
                }
            }
            // Unreachable for a declared effect —
            // `every_effect_method_has_a_door` is what makes it so — and the
            // sentence is here for the day somebody adds a method and runs the
            // compiler before running that test.
            None => d.notes.push(format!(
                "`{effect}` is an effect, and an effect is performed by handing the context to a \
                 function rather than by calling a method on it"
            )),
        }
        true
    }

    /// Whether the body being checked is one of the two layers that may call an
    /// effect method directly.
    ///
    /// A repository's effect package is the first layer's counterpart: its
    /// wrapper functions are what every caller hands a context to.
    fn may_call_effect_method(&self) -> bool {
        matches!(self.role, Role::Std | Role::Platform)
            || self.in_effect_impl
            || crate::compiler::semantics::resolve::is_effect_package_module(
                self.c.ws,
                self.c.loaded.module(self.module),
            )
    }

    /// The type arguments `x.f<A, B>(…)` supplies, as a whole trait-method
    /// list.
    ///
    /// `TraitMethod.generics` is the trait's own generics followed by the
    /// method's, flattened into one list (`resolve.rs`), because that is the
    /// order `substitute` reads `Ty::Param` indices in. A call can only write
    /// the method's tail — the trait's are settled by the receiver — so the
    /// written list fills the tail and the prefix stays inferred, and a count
    /// that disagrees is counted against the tail rather than against the
    /// flattened list, which is the only number the reader could have written.
    ///
    /// `None` back means "infer everything", which is both the no-arguments
    /// case and how a rejected list recovers.
    fn trait_method_targs(
        &mut self,
        tid: TraitId,
        generics: &[GenericInfo],
        explicit: Option<Vec<Ty>>,
        span: Span,
    ) -> Option<Vec<Ty>> {
        let explicit = explicit?;
        let owner = self.c.tables.trait_(tid).generics.len();
        let want = generics.len().saturating_sub(owner);
        if explicit.len() != want {
            self.templated("type-argument-count", span)
                .bind("subject", "this method")
                .bind("expected", counted(want, "type argument"))
                .bind("given", were_given(explicit.len()))
                .mismatch(want.to_string(), explicit.len().to_string());
            return None;
        }
        let mut targs: Vec<Ty> = (0..owner).map(|_| self.fresh(span)).collect();
        targs.extend(explicit);
        Some(targs)
    }

    /// What `Self` stands for in a call to one of `tid`'s methods on `recv`.
    ///
    /// `Self` is the **implementing** type — the one whose `impl` supplies the
    /// body — and for every receiver but one that is the receiver itself. The
    /// exception is a `context` value: a context satisfies an effect without
    /// implementing it, by naming a value that does, and `CtxType.bindings`
    /// records which. Monomorphization already reads that row to dispatch
    /// (`resolve_trait_call`, `middle/monomorphize.rs`, which rewrites the
    /// receiver into a `CtxGet` of exactly this type), so substituting the
    /// receiver here left a method whose signature names `Self` — `Listen`'s
    /// `onRequest: fn(Self, Request) => Response` — handing the caller's
    /// handler the **context's** layout while the `impl` body hands it the
    /// implementation's. Two different types, and nothing between here and the
    /// machine to notice: the front end had agreed with itself, so it
    /// typechecked, and the native backends read the wrong bytes and crashed
    /// with no output at all.
    ///
    /// The rule is one-directional and that is the point: `Self` is the
    /// implementation *everywhere*, and an effect whose callback is meant to
    /// receive the caller's context takes that context as a `ctx` parameter and
    /// names it, the way `Tasks.parallel` does (SPEC 10.6). Nothing here ever
    /// answers "the receiver", so there is no second reading to get wrong.
    ///
    /// This is the same answer A1 gives a written `Self` in an `impl`
    /// signature (the head's type) and A3 gives an impl head matched against a
    /// receiver — one rule, read at three points.
    ///
    /// A bounded type parameter is the half this cannot settle: a generic body
    /// is checked once for every instantiation at once
    /// (guides/compile-speed.md), so `Self` there is the parameter, which is
    /// right until the parameter turns out to be a context.
    /// `rewrite_call_args` in `middle/monomorphize.rs` is that correction,
    /// made where the instantiation is known.
    ///
    /// A row's value is a value, never itself a context, so one lookup
    /// settles it. An unbound effect is diagnosed at monomorphization, where
    /// the whole context is known; until then the receiver is the answer.
    fn implementing_ty(&self, recv: &Ty, tid: TraitId) -> Ty {
        match recv.kind() {
            TyKind::Ctx(id, _) => self
                .c
                .tables
                .ctx_type(*id)
                .get(tid)
                .copied()
                .unwrap_or(*recv),
            _ => *recv,
        }
    }

    /// `bound` is the trait and the position in its method list — one argument
    /// because `resolve_method` answers with the pair, and neither half means
    /// anything without the other.
    fn call_trait_method(
        &mut self,
        bound: (TraitId, MethodId),
        recv: typed::Expr,
        args: &[ExprId],
        explicit: Option<Vec<Ty>>,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        let (tid, index) = bound;
        let method = self.c.tables.trait_(tid).methods.get(index).clone();
        let recv_ty = self.resolve(&recv.ty);
        // A trait method's own generics come after the trait's; the
        // *implementing* type supplies `Self`, which is the receiver everywhere
        // except through a context.
        let self_ty = self.implementing_ty(&recv_ty, tid);
        // A method call needs the trait as much as an operator does: a derived
        // `impl` holds only where its components satisfy it (#270).
        if !self.c.tables.trait_(tid).is_effect {
            self.obligations.push((self_ty, tid, span));
        }
        let explicit = self.trait_method_targs(tid, &method.generics, explicit, span);
        let targs = self.instantiate(&method.generics, explicit, span);
        let params: Vec<Ty> = method
            .params
            .iter()
            .map(|p| substitute(&p.ty, &targs, Some(&self_ty)))
            .collect();
        let ret = substitute(&method.ret, &targs, Some(&self_ty));
        if let Some(exp) = expected {
            let _ = self.subst.unify(&self.c.tables, &ret, exp);
        }

        // The receiver takes the first parameter, so the arguments are checked
        // against what is left.
        let Some((_, rest)) = params.split_first() else {
            return self.refuse_selfless_call(method.name, args, span);
        };
        let mut hir_args = Vec::with_capacity(args.len().saturating_add(1));
        hir_args.push(recv);
        if args.len() == rest.len() {
            self.check_args_into(args, rest, &mut hir_args);
        } else {
            let name = method.name.clone();
            let signature = signature_of_trait_method(self.c, tid, index);
            let fill: Vec<ParamInfo> = method.params.iter().skip(1).cloned().collect();
            let types = rest.to_vec();
            let checked = self.check_unpaired(args);
            let call = Miscounted {
                fill: &fill,
                types: &types,
                args,
                checked: &checked,
            };
            self.report_wrong_argument_count(span, &name, &signature, &call);
            hir_args.extend(checked);
        }
        if self.in_contract || self.in_ghost {
            self.check_contract_trait_purity(tid, span);
        }
        typed::Expr::new(
            typed::ExprKind::CallTrait {
                trait_id: tid,
                method: index,
                recv: recv_ty,
                targs: targs.into(),
                args: hir_args,
            },
            ret,
            span,
        )
    }

    /// `x.f()` where `f` has no `self` to hand `x` to.
    fn refuse_selfless_call(&mut self, name: String, args: &[ExprId], span: Span) -> typed::Expr {
        self.templated("method-without-self", span)
            .bind("name", name);
        let _ = self.check_unpaired(args);
        self.error_expr(span)
    }

    /// A name is on a library's surface if its `lib.buri` exports it — or, for
    /// a method declared under `testing/`, its `testing/lib.buri` — and a
    /// method call from outside the library resolves only to names on the
    /// surface. Resolution itself does not change — one type, one module, one
    /// lookup — with a visibility filter applied after it.
    fn check_method_visible(&mut self, f: FnId, span: Span) {
        // Four scalars, on the path every method call takes. Copying the whole
        // `FnInfo` to read them copied the parameter list and its types too.
        let (module, exported, from_impl) = {
            let info = self.c.tables.fn_info(f);
            (info.module, info.exported, info.impl_of.is_some())
        };
        if module == self.module {
            return;
        }
        // A method supplied by an `impl` is visible wherever the type is:
        // conformance is a property of the type.
        if from_impl {
            return;
        }
        if !exported {
            let name = self.c.tables.fn_info(f).name.clone();
            let fix = self.private_fix(
                module,
                format!(
                    "add `export` to `{name}`'s declaration, if it is meant to be part of the API"
                ),
            );
            self.templated("private-to-module", span)
                .bind("declaration", format!("`{name}`"))
                .fix(fix);
            return;
        }
        let (Some(ws), Some(here), Some(there)) = (
            self.c.ws,
            self.c.module(self.module).pkg,
            self.c.module(module).pkg,
        ) else {
            return;
        };
        if here == there {
            return;
        }
        let package = ws.package(there);
        // A package has two surfaces, and a method answers to the one in front
        // of the directory it is declared in: `testing/lib.buri` for a method
        // under `testing/`, `lib.buri` for every other. Which surfaces the
        // caller imported does not enter into it.
        let testing = self
            .c
            .module(module)
            .path
            .starts_with(&package.module_path("testing/"));
        let (surfaces, label, file) = match testing {
            true => (
                &self.c.testing_surfaces,
                package.module_path("testing"),
                "testing/lib.buri",
            ),
            false => (&self.c.surfaces, package.label(), "lib.buri"),
        };
        if let Some(surface) = surfaces.get(&there) {
            if !surface.contains(&self.c.tables.fn_info(f).name) {
                let name = self.c.tables.fn_info(f).name.clone();
                self.templated("not-on-surface", span)
                    .bind("name", name.clone())
                    .bind("owner", label)
                    .fix(format!(
                        "re-export `{name}` from that library's {file}, if it is part of the API"
                    ));
            }
        }
    }

    /// The field is named by its position rather than handed over, so that a
    /// caller on the field-access path need not own a copy of it — the check
    /// reads two fields of it and only on the error path.
    fn check_field_visible(&mut self, con: TyConId, f: &FieldInfo, span: Span) {
        let owner = self.c.tables.tycon(con).module;
        if owner == self.module || f.exported {
            return;
        }
        let name = f.name.clone();
        let ty = self.c.tables.tycon(con).name.clone();
        let fix = self.private_fix(owner, field_export_fix(&name, &ty));
        self.templated("private-to-module", span)
            .bind("declaration", format!("field `{name}` of `{ty}`"))
            .fix(fix)
            .notes
            .push(
                "a struct with any private field cannot be constructed or destructured \
                 elsewhere, though functional update still works because it never names the \
                 hidden fields"
                    .into(),
            );
    }

    fn report_no_method(&mut self, recv: &Ty, name: &str, span: Span) {
        if recv.is_error() || self.methods_guessed(recv) {
            return;
        }
        if self.is_unsolved(recv) {
            return self.report_untyped_receiver(recv, name, span);
        }
        let shown = self.show_ty(recv);
        let mut notes = Vec::new();
        let home = self.method_home(recv);
        let mut near = None;
        let mut derivable = None;
        match recv.kind() {
            _ if self.has_no_module(recv) => {
                notes.push(
                    "tuples, function types, and `Template` have no defining module, so they \
                     have no methods"
                        .into(),
                );
            }
            TyKind::Param(i) => {
                let g = self.generics.get(*i as usize).cloned();
                match g {
                    Some(g) if g.bounds.is_empty() => notes.push(format!(
                        "`{shown}` carries no bounds, and a bare type parameter has no methods; \
                         add a bound that declares `{name}`"
                    )),
                    Some(g) => {
                        let names: Vec<String> = g
                            .bounds
                            .iter()
                            .map(|b| self.c.tables.trait_(*b).name.clone())
                            .collect();
                        notes.push(format!(
                            "`{shown}` is bounded by {}, and none of them declares `{name}`",
                            names.join(" + ")
                        ));
                    }
                    None => {}
                }
            }
            TyKind::Con(con, _) => {
                let refs: Vec<&str> = self
                    .c
                    .tables
                    .methods_of(*con)
                    .map(|(name, _)| name)
                    .collect();
                near = nearest(name, &refs).map(str::to_string);
                if let Some(n) = &near {
                    notes.push(format!("did you mean `{n}`?"));
                }
                // A method that is missing because the type did not derive the
                // trait it comes from is a different mistake from one nobody
                // wrote, and the fix for it is a line rather than a body.
                if let Some(t) = self.derivable_trait_declaring(name) {
                    notes.push(format!(
                        "`{name}` comes from `{t}`, which `{shown}` does not implement; \
                         `derive {t} for {shown};` generates it"
                    ));
                    derivable = Some(t);
                }
            }
            _ => {}
        }
        let fix = match (&near, derivable) {
            (Some(n), _) => crate::diagnostics::candidate_fix(
                n,
                &Self::where_the_methods_are(home.as_ref(), &shown),
            ),
            (None, Some(t)) => format!("add `derive {t} for {shown};`"),
            (None, None) => self.no_method_fix(recv, &shown, name),
        };
        let d = self
            .templated("unknown-method", span)
            .bind("type", shown)
            .bind("method", name.to_string());
        d.notes.extend(notes);
        // After the binds: every `bind` re-renders the page's own fix over it.
        d.fix(fix);
    }

    /// Whether which methods `recv` has is the parser's guess: see
    /// [`TyCon::methods_cut_short`] and [`TraitInfo::cut_short`].
    fn methods_guessed(&self, recv: &Ty) -> bool {
        let tables = &self.c.tables;
        match recv.kind() {
            TyKind::Con(con, _) => tables.tycon(*con).methods_cut_short,
            TyKind::Param(i) => self
                .generics
                .get(*i as usize)
                .is_some_and(|g| g.bounds.iter().any(|b| tables.trait_(*b).cut_short)),
            _ => false,
        }
    }

    /// Whether a type has no module to declare a method in (SPEC 6.7.3).
    fn has_no_module(&self, ty: &Ty) -> bool {
        matches!(ty.kind(), TyKind::Unit | TyKind::Tuple(_) | TyKind::Fn(..))
            || self.as_prim(ty) == Some(Prim::Template)
    }

    /// Where a receiver's methods live: its defining module, that module's
    /// role, and the `impl` header a caller could add one to when the module is
    /// theirs to edit (SPEC 6.7.3).
    ///
    /// A primitive's table entry lives in a synthetic module, so its methods'
    /// module is the one SPEC names rather than the one the entry points at.
    fn method_home(&self, recv: &Ty) -> Option<(String, Role, Option<String>)> {
        let con = match recv.kind() {
            TyKind::Con(con, _) => con,
            // Only `core/list` may declare a method on `[T]`.
            TyKind::Array(_) => return Some(("core/list".to_string(), Role::Std, None)),
            _ => return None,
        };
        let info = self.c.tables.tycon(*con);
        match &info.def {
            TyDef::Prim(p) => Some((
                standard_library::defining_module(*p).to_string(),
                Role::Std,
                None,
            )),
            _ => {
                let module = self.c.module(info.module);
                let params: Vec<&str> = info.generics.iter().map(|g| g.name.as_str()).collect();
                let header = if params.is_empty() {
                    format!("impl {}", info.name)
                } else {
                    format!("impl<{0}> {1}<{0}>", params.join(", "), info.name)
                };
                Some((module.path.clone(), module.role, Some(header)))
            }
        }
    }

    /// Where to look when the candidate is not the one: a page for a type the
    /// toolchain ships, the `impl` block for a type of your own.
    fn where_the_methods_are(home: Option<&(String, Role, Option<String>)>, shown: &str) -> String {
        match home {
            Some((path, Role::Std | Role::Platform, _)) | Some((path, _, None)) => {
                format!("`buri docs {path}` lists every method `{shown}` has")
            }
            Some((path, _, Some(header))) => {
                format!("`{shown}`'s methods are declared in `{header} {{ ... }}` in `{path}`")
            }
            None => format!("`{shown}` has no defining module, so it has no methods of its own"),
        }
    }

    /// What to do about a missing method, which depends on who owns the
    /// receiver's type. The page's fix — "declare it in an `impl` block in
    /// that type's own module" — is an instruction only the owner can follow,
    /// and a `Result` or an `I64` is owned by the toolchain.
    fn no_method_fix(&self, recv: &Ty, shown: &str, name: &str) -> String {
        match recv.kind() {
            TyKind::Param(_) => format!(
                "add a bound to `{shown}` that declares `{name}`, or call one the bounds it \
                 already carries declare"
            ),
            _ if self.has_no_module(recv) => format!(
                "there is no module to declare `{name}` in, so write a free function taking \
                 the value, or wrap it in a struct of yours and give that the method"
            ),
            _ => match self.method_home(recv) {
                Some((path, role, Some(header))) if !matches!(role, Role::Std | Role::Platform) => {
                    format!(
                        "check the spelling, or declare it in `{header} {{ ... }}` in \
                     `{path}`, where the type is declared"
                    )
                }
                home => format!(
                    "check the spelling — {}",
                    Self::where_the_methods_are(home.as_ref(), shown)
                ),
            },
        }
    }

    // -----------------------------------------------------------------------
    // Fields, variants, literals
    // -----------------------------------------------------------------------

    fn check_field(
        &mut self,
        base: ExprId,
        name: &str,
        name_span: Span,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // A namespace member, a qualified variant, or a constant.
        if let Some(s) = self.static_ref_field(base, name) {
            return match s {
                Static::Fn(f) => self.fn_ref(f, None, span),
                Static::Const(c) => {
                    let ty = self.c.tables.const_(c).ty;
                    typed::Expr::new(typed::ExprKind::Const(c), ty, span)
                }
                Static::Variant(con, index) => {
                    self.construct_variant(con, index, &[], span, expected, span)
                }
                Static::Context(_) => {
                    self.templated("context-not-called", span)
                        .bind("name", name);
                    self.error_expr(span)
                }
                Static::TupleStruct(..) => {
                    self.templated("tuple-struct-not-called", span);
                    self.error_expr(span)
                }
                Static::NoVariant(con) => {
                    self.report_no_variant(con, name, span);
                    self.error_expr(span)
                }
            };
        }

        // `fs.appendBytes`, or `host.ui` where this output's platform grants
        // no `Ui`. Asked here, between "is it a namespace member" and "is it a
        // field", because by here the name is known not to be a member and the
        // base is still a namespace rather than a value — which is the one
        // moment both halves of the answer are in hand.
        if self.namespace_member_missing(base, name, name_span) {
            return self.error_expr(span);
        }

        let b = self.check_expr(base, None);
        let bty = self.resolve(&b.ty);
        match bty.kind() {
            TyKind::Con(con, targs) => {
                let found = self
                    .c
                    .tables
                    .field_index(*con, name)
                    .map(|i| (i, self.c.tables.tycon(*con).fields().get(i).clone()));
                if let Some((i, f)) = found {
                    self.check_field_visible(*con, &f, name_span);
                    if f.ghost && !self.in_contract && !self.in_ghost {
                        self.report_ghost_in_executable(&f.name, name_span);
                    }
                    let decl_ty = f.ty;
                    let ty = substitute(&decl_ty, targs, None);
                    return typed::Expr::new(
                        typed::ExprKind::Field {
                            base: Box::new(b),
                            index: i,
                        },
                        ty,
                        span,
                    );
                }
                // A method is not a value: `x.f` must be immediately called.
                if self.c.tables.method(*con, name).is_some() {
                    let n = name.to_string();
                    self.templated("method-not-value", span).bind("name", n);
                    return self.error_expr(span);
                }
                self.report_no_field(&bty, name, name_span);
                self.error_expr(span)
            }
            TyKind::Error => self.error_expr(span),
            _ => {
                self.report_no_field(&bty, name, name_span);
                self.error_expr(span)
            }
        }
    }

    /// Reports naming a member the namespace's module does not export,
    /// answering whether it did.
    ///
    /// Asked before the receiver is checked, because a namespace is not a
    /// value: checking it reports the base as an unresolved name and never
    /// says which member was missing, which is the whole of the question.
    fn namespace_member_missing(&mut self, base: ExprId, name: &str, name_span: Span) -> bool {
        let V::Ident { name: head, .. } = self.tree().expr(base) else {
            return false;
        };
        if self.lookup_local(head).is_some() {
            return false;
        }
        let Some(ns) = self.c.scope(self.module).namespaces.get(head).copied() else {
            return false;
        };
        match self.c.lookup_export(ns, name) {
            None => self
                .c
                .report_no_such_member(ns, name, name_span, |s| s.is_value() || s.is_type()),
            // `json.Json` as a value is refused the way `Json` is; going on
            // would check `json` as a value and call it unknown.
            Some(Sym::Ty(_) | Sym::Trait(_) | Sym::Alias(..)) => {
                let written = format!("{head}.{name}");
                self.templated("type-not-value", name_span)
                    .bind("name", written);
            }
            // `str.trim`: the module exports `trim` only as a method of `Str`,
            // which a receiver reaches, not the namespace.
            Some(Sym::Method(owner)) => {
                let written = format!("{head}.{name}");
                self.report_method_not_value(&written, name, &owner, name_span);
            }
            Some(_) => return false,
        }
        true
    }

    /// Reports naming a method, written as `written`, where a value or a
    /// function belongs.
    fn report_method_not_value(&mut self, written: &str, name: &str, owner: &str, span: Span) {
        self.templated("method-not-value", span)
            .bind("name", written)
            .fix(format!(
                "call it on a receiver: `x.{name}(...)`, where `x` is a `{owner}`; to \
             pass it on, wrap it in a lambda"
            ));
    }

    /// The derivable trait that declares `name`, or `None` when no such trait
    /// does. Only asked about a method the receiver's type lacks, so the type
    /// doesn't implement the trait: a method from an `impl` would have
    /// resolved.
    fn derivable_trait_declaring(&self, name: &str) -> Option<String> {
        crate::compiler::semantics::resolve::DERIVABLE
            .iter()
            .find_map(|t| {
                let info = self.c.tables.traits.iter().find(|info| info.name == **t)?;
                info.method_index(name)?;
                Some(info.name.clone())
            })
    }

    fn report_no_field(&mut self, ty: &Ty, name: &str, span: Span) {
        if self.is_unsolved(ty) {
            return self.report_untyped_receiver(ty, name, span);
        }
        let shown = self.show_ty(ty);
        let mut near = None;
        if let TyKind::Con(con, _) = ty.kind() {
            // See `build_struct_lit`: the struct's `}` is the one error.
            if self.c.tables.tycon(*con).cut_short {
                return;
            }
            let names: Vec<String> = self
                .c
                .tables
                .tycon(*con)
                .fields()
                .iter()
                .map(|f| f.name.clone())
                .collect();
            let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
            near = nearest(name, &refs).map(str::to_string);
        }
        let elsewhere = self.host_field_elsewhere(ty, name);
        let d = self
            .templated("unknown-field", span)
            .bind("type", shown.clone())
            .bind("field", name.to_string());
        // After the binds: every `bind` re-renders the page's own fix over it.
        if let Some((note, fix)) = elsewhere {
            d.notes.push(note);
            d.fix(fix);
        } else if let Some(n) = near {
            d.notes.push(format!("did you mean `{n}`?"));
            d.fix(crate::diagnostics::candidate_fix(
                &n,
                &format!("`{shown}`'s declaration lists its fields"),
            ));
        }
    }

    /// The note and fix for a field a bundled platform's host lacks and
    /// another's has: `web` does not offer `FileSystemRead`, and `native` and
    /// `node` do.
    ///
    /// A host type is the platform's list of effects, so a missing field is
    /// a platform that does not offer the effect — and the reader is owed which
    /// platforms do, since "check the spelling" sends them hunting for a typo
    /// in a name that is spelled right.
    fn host_field_elsewhere(&self, ty: &Ty, name: &str) -> Option<(String, String)> {
        use crate::build::buildfile::PlatformName;
        use crate::compiler::standard_library as stdlib;
        let TyKind::Con(con, _) = ty.kind() else {
            return None;
        };
        let tycon = self.c.tables.tycon(*con);
        // A built-in type has no module, and is no host.
        let module = self.c.loaded.modules.owner(tycon.module)?.path.as_str();
        let (platform, _) = stdlib::host_type_of(module).filter(|(_, h)| *h == tycon.name)?;
        let offered: Vec<(&str, &str)> = PlatformName::BUNDLED
            .iter()
            .filter_map(|p| stdlib::host_field(p.name(), name).map(|t| (p.name(), t)))
            .collect();
        let (_, field_ty) = offered.first()?;
        let effects: Vec<String> = stdlib::effects_of_host_struct(field_ty)
            .iter()
            .map(|e| format!("`{e}`"))
            .collect();
        let effects = effects.join(" or ");
        let names: Vec<&str> = offered.iter().map(|(p, _)| *p).collect();
        let (does, either) = match names.split_last() {
            Some((last, [])) => (format!("{last} does"), (*last).to_string()),
            Some((last, rest)) => (
                format!("{} and {last} do", rest.join(", ")),
                format!("{} or {last}", rest.join(", ")),
            ),
            None => return None,
        };
        Some((
            format!("{platform} does not offer {effects}; {does}"),
            format!(
                "build this output for {either}, or drop {effects} from the context — a \
                 program for two platforms gives each output an entry of its own"
            ),
        ))
    }

    fn check_dot_variant(
        &mut self,
        name: &str,
        args: &[ExprId],
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        self.check_dot_variant_call(name, args, span, span, expected)
    }

    /// The dot form requires that the expected type is known from context.
    fn check_dot_variant_call(
        &mut self,
        name: &str,
        args: &[ExprId],
        dot_span: Span,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // An expected type nothing has solved yet, such as a closure's answer,
        // names no enum either.
        let exp = expected.map(|t| self.resolve(t));
        let Some(exp) = exp.filter(|t| !self.is_unsolved(t)) else {
            self.report_untyped_variant(exp.as_ref(), name, dot_span);
            return self.error_expr(span);
        };
        // Only an enum has variants; any other position gets the mismatch
        // that explains the dot form.
        let con = match exp.kind() {
            TyKind::Con(con, _) if matches!(self.c.tables.tycon(*con).def, TyDef::Enum { .. }) => {
                Some(*con)
            }
            _ => None,
        };
        let Some(con) = con.as_ref() else {
            if !exp.is_error() {
                let shown = self.show_ty(&exp);
                self.report_dot_form_against(&shown, name, dot_span);
            }
            return self.error_expr(span);
        };
        let Some(index) = self.c.tables.variant_index(*con, name) else {
            self.report_no_variant(*con, name, dot_span);
            return self.error_expr(span);
        };
        self.construct_variant(*con, index, args, span, Some(&exp), dot_span)
    }

    /// The module, arity and one variant of an enum, for building a value of it.
    /// The variant is cloned alone: copying the `TyCon` would copy every variant
    /// of the enum and every field of each of them.
    /// Building a variant of an enum private to `owner`.
    fn report_private_variant(
        &mut self,
        con: TyConId,
        variant: &VariantInfo,
        owner: ModuleId,
        span: Span,
    ) {
        let t = self.c.tables.tycon(con).name.clone();
        let fix = self.private_fix(
            owner,
            format!(
                "add `export` to `{t}`, or build the value through a function `{t}`'s module provides"
            ),
        );
        self.templated("private-to-module", span)
            .bind(
                "declaration",
                format!("variant `{}` of `{t}`", variant.name),
            )
            .fix(fix);
    }

    /// The fix for reaching past what `owner` exports: `local` for the
    /// reader's own module, and the module's surface for a standard-library
    /// one, which isn't theirs to change.
    pub(crate) fn private_fix(&self, owner: ModuleId, local: String) -> String {
        let path = self.c.import_path(owner);
        match standard_library::is_std_path(&path) {
            true => format!("use what \"{path}\" exports instead; `buri docs {path}` lists it"),
            false => local,
        }
    }

    fn variant_to_build(&self, con: TyConId, index: VariantId) -> (ModuleId, usize, VariantInfo) {
        let tycon = self.c.tables.tycon(con);
        (tycon.module, tycon.arity(), tycon.variant(index).clone())
    }

    fn construct_variant(
        &mut self,
        con: TyConId,
        index: VariantId,
        args: &[ExprId],
        span: Span,
        expected: Option<&Ty>,
        head_span: Span,
    ) -> typed::Expr {
        // One variant, not the type: copying the `TyCon` copied every variant
        // of the enum and every field of each of them, to write one of them
        // down.
        let (owner, arity, variant) = self.variant_to_build(con, index);

        // A variant is exported exactly when its enum is, so this fires only
        // where a private enum reached another module through a signature.
        if owner != self.module && !variant.exported {
            self.report_private_variant(con, &variant, owner, head_span);
        }

        // Type arguments come from the expected type where there is one, and
        // from the payload otherwise.
        let targs: Vec<Ty> = match expected.map(|t| self.resolve(t).kind()) {
            Some(TyKind::Con(c, ts)) if *c == con => ts.to_vec(),
            _ => (0..arity).map(|_| self.fresh(span)).collect(),
        };

        let param_types: Vec<Ty> = variant
            .fields
            .iter()
            .map(|f| substitute(&f.ty, &targs, None))
            .collect();
        let checked = if args.len() == param_types.len() {
            self.check_args(args, &param_types)
        } else {
            let name = variant.name.clone();
            let shape = shape_of_variant(self.c, con, index);
            let fill: Vec<ParamInfo> = variant
                .fields
                .iter()
                .map(|f| ParamInfo {
                    name: if variant.record {
                        f.name.clone()
                    } else {
                        String::new()
                    },
                    ty: f.ty,
                    role: ParamRole::Normal,
                    span: f.span,
                })
                .collect();
            let checked = self.check_unpaired(args);
            let call = Miscounted {
                fill: &fill,
                types: &param_types,
                args,
                checked: &checked,
            };
            // See `build_struct_lit`: which values a variant of an enum cut
            // short holds is the parser's guess.
            if !self.c.tables.tycon(con).cut_short {
                self.report_wrong_value_count(head_span, &name, &shape, &call);
            }
            checked
        };
        let ty = Ty::con(con, targs.clone());
        typed::Expr::new(
            typed::ExprKind::EnumLit {
                con,
                targs,
                variant: index,
                args: checked,
            },
            ty,
            span,
        )
    }

    fn check_array(&mut self, elems: &[ExprId], span: Span, expected: Option<&Ty>) -> typed::Expr {
        // Literals take their type from context, so `let c: [F32] = [1.5]`
        // makes every element an F32.
        let (mut elem_ty, from_context) = match expected.map(|t| self.resolve(t).kind()) {
            Some(TyKind::Array(e)) => (*e, true),
            _ => (self.fresh(span), false),
        };
        let mut checked: Vec<typed::Expr> = Vec::with_capacity(elems.len());
        for e in elems {
            let c = self.check_expr(*e, Some(&elem_ty));
            if !self.unifies(&c.ty, &elem_ty) {
                if !from_context && self.widens_to_template(&elem_ty, &c.ty) {
                    elem_ty = self.prim(Prim::Template);
                    checked = checked.into_iter().map(|x| self.widened(x)).collect();
                } else {
                    let espan = self.tree().span(*e);
                    self.unify_at(espan, &c.ty, &elem_ty, "the element type is");
                }
            }
            checked.push(c);
        }
        // An array literal has a statically known length and is not, by
        // itself, an allocation the programmer must account for.
        typed::Expr::new(
            typed::ExprKind::Array {
                elem: elem_ty,
                elems: checked,
            },
            Ty::array(elem_ty),
            span,
        )
    }

    fn check_struct_lit(
        &mut self,
        head: Option<ExprId>,
        spread: Option<ExprId>,
        fields: &[InitData],
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // `{ hi: "hi" }` with no head at all. The type is whatever the literal
        // is checked against, read top-down and never solved for.
        let Some(head) = head else {
            let Some((con, targs)) = self.anonymous_struct_type(span, expected) else {
                return self.error_expr(span);
            };
            return self.build_struct_lit(con, targs, spread, fields, span);
        };
        let head_span = self.tree().span(head);
        // The head must be a type path, optionally with type arguments, or the
        // dot form.
        if !self.tree().is_type_path(head) {
            self.templated("struct-literal-head", head_span);
            return self.error_expr(span);
        }

        // A record-like enum variant: `.Rect { width, height }`.
        match self.struct_lit_variant(head, expected) {
            Some(Some((con, index))) => {
                return self.build_record_variant(con, index, fields, span, expected, head_span);
            }
            Some(None) => return self.error_expr(span),
            None => {}
        }

        let explicit = match self.tree().expr(head) {
            V::Generic { args, .. } => Some(self.elaborate_all(args)),
            _ => None,
        };
        let con = match self.struct_lit_head(head) {
            Ok(con) => con,
            Err(answered) => {
                if !answered && !self.head_import_failed(head) {
                    self.templated("struct-literal-head", head_span);
                }
                return self.error_expr(span);
            }
        };
        // The fields are what this needs; copying the `TyCon` for them copied
        // its name and its generics too, per literal.
        if !matches!(self.c.tables.tycon(con).def, TyDef::Struct { .. }) {
            let n = self.c.tables.tycon(con).name.clone();
            self.templated("enum-not-value", head_span)
                .bind("type", n.clone())
                .fix(format!("write `{n}.Variant {{ ... }}`"));
            return self.error_expr(span);
        }

        let targs = self.struct_type_args(con, explicit, expected, head_span, span);
        self.build_struct_lit(con, targs, spread, fields, span)
    }

    /// The fields, once the struct and its type arguments are settled.
    ///
    /// Shared by the two ways a literal names its type — a head that is a type
    /// path, and an anonymous `{ ... }` that reads it from its surroundings —
    /// so elision, shorthand, visibility and the spread behave identically
    /// under both.
    fn build_struct_lit(
        &mut self,
        con: TyConId,
        targs: Vec<Ty>,
        spread: Option<ExprId>,
        fields: &[InitData],
        span: Span,
    ) -> typed::Expr {
        // Which fields a body cut short declares is the parser's guess, so a
        // field named here is neither unknown nor missing: the `}` is the one
        // error.
        let tc = self.c.tables.tycon(con);
        self.needs_verify |= tc.has_invariant;
        if tc.cut_short {
            return self.error_expr(span);
        }
        let ty = Ty::con(con, targs.clone());
        let decl_fields = self.c.tables.tycon(con).fields().clone();

        let values = self.check_inits(&decl_fields, Some(con), "", &targs, fields);

        match spread {
            Some(base) => {
                // Functional update never names the hidden fields, so it works
                // anywhere the type is visible.
                let b = self.check_expr(base, Some(&ty));
                let base_span = self.tree().span(base);
                self.unify_at(base_span, &b.ty, &ty, "the base of the update is");
                let updates: Vec<(FieldId, typed::Expr)> = decl_fields
                    .ids()
                    .zip(values)
                    .filter_map(|(i, v)| v.map(|e| (i, e)))
                    .collect();
                typed::Expr::new(
                    typed::ExprKind::StructUpdate {
                        con,
                        base: Box::new(b),
                        updates,
                    },
                    ty,
                    span,
                )
            }
            None => {
                let mut missing: Vec<String> = Vec::new();
                let mut filled: Vec<typed::Expr> = Vec::with_capacity(decl_fields.len());
                for (f, v) in decl_fields.iter().zip(values) {
                    let e = match v {
                        Some(e) => e,
                        None => {
                            let want = substitute(&f.ty, &targs, None);
                            match self.elided_none(&f.ty, &want, span) {
                                Some(none) => none,
                                None => {
                                    missing.push(f.name.clone());
                                    typed::Expr::new(typed::ExprKind::Error, want, span)
                                }
                            }
                        }
                    };
                    filled.push(e);
                }
                if !missing.is_empty() {
                    let t = self.c.tables.tycon(con).name.clone();
                    let missing = diagnostics::names(&missing);
                    self.templated("missing-field-value", span)
                        .bind("name", t.clone())
                        .bind("fields", missing.clone())
                        .fix(format!(
                            "give {missing} a value — only an `Option` field may be left out — \
                             or start from an existing one with `{t} {{ ..base, field: value }}`"
                        ));
                }
                typed::Expr::new(
                    typed::ExprKind::StructLit {
                        con,
                        targs,
                        fields: filled,
                    },
                    ty,
                    span,
                )
            }
        }
    }

    /// The values a literal's `field: value` initialisers give `decl`, in
    /// declaration order: the fields of the struct `con`, or else of the
    /// record variant named `variant`.
    fn check_inits(
        &mut self,
        decl: &FieldList,
        con: Option<TyConId>,
        variant: &str,
        targs: &[Ty],
        fields: &[InitData],
    ) -> Vec<Option<typed::Expr>> {
        let mut values: Vec<Option<typed::Expr>> = vec![None; decl.len()];
        let mut seen: Vec<&str> = Vec::new();
        for init in fields {
            let t = self.tree();
            let iname = t.text(init.name);
            let ispan = t.span_of(init.name);
            let found = decl
                .iter()
                .zip(values.iter_mut())
                .find(|(f, _)| f.name == iname);
            let Some((field, slot)) = found else {
                let owner = match con {
                    Some(con) => self.c.tables.tycon(con).name.clone(),
                    None => variant.to_string(),
                };
                self.templated("unknown-field", ispan)
                    .bind("type", owner)
                    .bind("field", iname.to_string());
                continue;
            };
            if seen.contains(&iname) {
                self.templated("duplicate-field-value", ispan)
                    .bind("field", iname.to_string());
            }
            seen.push(iname);
            if let Some(con) = con {
                self.check_field_visible(con, field, ispan);
            }
            let want = substitute(&field.ty, targs, None);
            let prev_ghost = self.in_ghost;
            if field.ghost {
                self.in_ghost = true;
            }
            let value = match t.opt(init.value) {
                Some(v) => {
                    let c = self.check_expr(v, Some(&want));
                    let vspan = t.span(v);
                    self.unify_at(vspan, &c.ty, &want, "the field type is");
                    c
                }
                // Field shorthand: `Point { x, y }` binds `x: x`.
                None => {
                    let c = self.check_ident(iname, ispan, Some(&want));
                    self.unify_at(ispan, &c.ty, &want, "the field type is");
                    c
                }
            };
            self.in_ghost = prev_ghost;
            *slot = Some(value);
        }
        values
    }

    /// The `.None` a left-out `Option` field stands for (SPEC 5.6). Judged on
    /// the declared type, never the substituted one, so which fields a literal
    /// may leave out is a property of the struct rather than of one
    /// instantiation of it.
    fn elided_none(&self, declared: &Ty, want: &Ty, span: Span) -> Option<typed::Expr> {
        let con = match declared.kind() {
            TyKind::Con(id, _) if *id == TyConId::OPTION => *id,
            _ => return None,
        };
        let variant = VariantId::NONE;
        let targs = match want.kind() {
            TyKind::Con(_, args) => args.to_vec(),
            _ => return None,
        };
        Some(typed::Expr::new(
            typed::ExprKind::EnumLit {
                con,
                targs,
                variant,
                args: Vec::new(),
            },
            *want,
            span,
        ))
    }

    /// The struct an anonymous `{ ... }` builds, and its type arguments.
    ///
    /// Strictly top-down. The expected type is *read*, never solved for: the
    /// claim the syntax makes is that the type is trivially inferable, and the
    /// only thing that can make it trivial is that something above the literal
    /// already said it. So a literal is refused rather than inferred wherever
    /// the answer would have had to come from the fields — which is what keeps
    /// this one lookup instead of a search, and keeps the type independent of
    /// the order the checker visits an expression in.
    ///
    /// A generic struct is accepted only where every argument is already
    /// settled. `Holder<Int>` is a type a reader can see; `Holder<?>` is one
    /// the fields would have to decide, and deciding it here is the inference
    /// this feature is not.
    fn anonymous_struct_type(
        &mut self,
        span: Span,
        expected: Option<&Ty>,
    ) -> Option<(TyConId, Vec<Ty>)> {
        let refuse = |me: &mut Self, fix: String| {
            me.templated("untyped-struct-literal", span).fix(fix);
            None
        };
        let name_it = "write the type before the `{`, as in `World { hi: \"hi\" }`".to_string();
        let Some(want) = expected else {
            return refuse(self, name_it);
        };
        let resolved = self.resolve(want);
        // Poison. One type error should not produce two.
        if matches!(resolved.kind(), TyKind::Error) {
            return None;
        }
        let &TyKind::Con(con, targs) = resolved.kind() else {
            let fix = if matches!(self.resolve(want).kind(), TyKind::Var(_)) {
                "write the type before the `{` — nothing here has settled it yet".to_string()
            } else {
                name_it
            };
            return refuse(self, fix);
        };
        match self.c.tables.tycon(con).def {
            TyDef::Struct { .. } => {}
            // A type alone does not say which variant a literal builds, so the
            // dot form is the answer here rather than the type name.
            TyDef::Enum { .. } => {
                let n = self.c.tables.tycon(con).name.clone();
                return refuse(self, format!("write `{n}.Variant {{ ... }}`"));
            }
            // A primitive. Naming it in the fix would be advice that cannot be
            // taken, and the spelling stored for it is the underlying one
            // (`I64` for `Int`), so the fix stays about the literal.
            TyDef::Prim(_) => return refuse(self, name_it),
        }
        if !targs.iter().all(|t| self.is_settled(t)) {
            let shown = self.show_ty(&Ty::con(con, targs.iter().copied()));
            return refuse(
                self,
                format!(
                    "write the type before the `{{` — `{shown}` still has a type argument \
                     nothing has settled"
                ),
            );
        }
        Some((con, targs.to_vec()))
    }

    /// Whether the name a type path starts with is what a failed import
    /// would have bound, which that import already reported.
    fn head_import_failed(&self, e: ExprId) -> bool {
        match self.tree().expr(e) {
            V::Ident { name, .. } => {
                self.lookup_local(name).is_none() && self.c.scope(self.module).import_failed(name)
            }
            V::Generic { base, .. } | V::Field { base, .. } => self.head_import_failed(base),
            _ => false,
        }
    }

    /// The struct a literal's head names. `Err(true)` when it names nothing
    /// and that is already answered: `ns.Name`, with `ns` a namespace import
    /// whose module exports no `Name`, is reported as the missing member it
    /// is, or not at all when what the module would re-export failed to load.
    fn struct_lit_head(&mut self, head: ExprId) -> Result<TyConId, bool> {
        match self.tree().expr(head) {
            V::Ident { name, .. } => match self.c.scope(self.module).name(name) {
                Some(Sym::Ty(c)) => Ok(*c),
                _ => Err(false),
            },
            V::Generic { base, .. } => self.struct_lit_head(base),
            V::Field {
                base,
                name,
                name_span,
                ..
            } => {
                let V::Ident { name: head, .. } = self.tree().expr(base) else {
                    return Err(false);
                };
                let Some(ns) = self.c.scope(self.module).namespaces.get(head).copied() else {
                    return Err(false);
                };
                match self.c.lookup_export(ns, name) {
                    Some(Sym::Ty(c)) => Ok(c),
                    Some(_) => Err(false),
                    None => {
                        self.c
                            .report_no_such_member(ns, name, name_span, Sym::is_type);
                        Err(true)
                    }
                }
            }
            _ => Err(false),
        }
    }

    /// The variant a struct literal's head names, or `Some(None)` for one
    /// its enum does not declare, which this reports: see
    /// `Static::NoVariant`.
    fn struct_lit_variant(
        &mut self,
        head: ExprId,
        expected: Option<&Ty>,
    ) -> Option<Option<(TyConId, VariantId)>> {
        let (found, name) = match self.tree().expr(head) {
            V::DotVariant { name, .. } => {
                let TyKind::Con(con, _) = self.resolve(expected?).kind() else {
                    return None;
                };
                (self.variant_named(*con, name), name)
            }
            V::Field { base, name, .. } => (self.static_ref_field(base, name), name),
            _ => return None,
        };
        match found? {
            Static::Variant(con, index) => Some(Some((con, index))),
            Static::NoVariant(con) => {
                self.report_no_variant(con, name, self.tree().span(head));
                Some(None)
            }
            _ => None,
        }
    }

    fn build_record_variant(
        &mut self,
        con: TyConId,
        index: VariantId,
        fields: &[InitData],
        span: Span,
        expected: Option<&Ty>,
        head_span: Span,
    ) -> typed::Expr {
        // See `build_struct_lit`.
        if self.c.tables.tycon(con).cut_short {
            return self.error_expr(span);
        }
        // The one variant, for the reason `construct_variant` gives.
        let (owner, arity, variant) = self.variant_to_build(con, index);
        if owner != self.module && !variant.exported {
            self.report_private_variant(con, &variant, owner, head_span);
        }
        let targs: Vec<Ty> = match expected.map(|t| self.resolve(t).kind()) {
            Some(TyKind::Con(c, ts)) if *c == con => ts.to_vec(),
            _ => (0..arity).map(|_| self.fresh(span)).collect(),
        };
        let values = self.check_inits(&variant.fields, None, &variant.name, &targs, fields);
        let missing: Vec<String> = variant
            .fields
            .iter()
            .zip(&values)
            .filter(|(_, v)| v.is_none())
            .map(|(f, _)| f.name.clone())
            .collect();
        if !missing.is_empty() {
            let v = variant.name.clone();
            let missing = diagnostics::names(&missing);
            self.templated("missing-field-value", span)
                .bind("name", v)
                .bind("fields", missing.clone())
                .fix(format!("give {missing} a value"));
        }
        let filled: Vec<typed::Expr> = values
            .into_iter()
            .zip(&variant.fields)
            .map(|(v, f)| {
                v.unwrap_or_else(|| {
                    typed::Expr::new(
                        typed::ExprKind::Error,
                        substitute(&f.ty, &targs, None),
                        span,
                    )
                })
            })
            .collect();
        let ty = Ty::con(con, targs.clone());
        typed::Expr::new(
            typed::ExprKind::EnumLit {
                con,
                targs,
                variant: index,
                args: filled,
            },
            ty,
            span,
        )
    }

    // -----------------------------------------------------------------------
    // Operators
    // -----------------------------------------------------------------------

    fn check_unary(
        &mut self,
        op: tree::UnOp,
        operand: ExprId,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        match op {
            tree::UnOp::Not => self.check_not(operand, span),
            tree::UnOp::Neg => self.check_negation(operand, span, expected),
            tree::UnOp::BitNot => self.check_bit_not(operand, span, expected),
        }
    }

    fn check_not(&mut self, operand: ExprId, span: Span) -> typed::Expr {
        let b = self.prim(Prim::Bool);
        let e = self.check_expr(operand, Some(&b));
        let ospan = self.tree().span(operand);
        self.unify_at(ospan, &e.ty, &b, "`!` takes");
        typed::Expr::new(
            typed::ExprKind::Unary {
                op: typed::UnaryOp::Not,
                prim: Scalar::Bool,
                arg: Box::new(e),
            },
            b,
            span,
        )
    }

    fn check_negation(
        &mut self,
        operand: ExprId,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // `-128` is one literal, not a negation of `128`: SPEC 5.1.1 gives
        // `let y: I8 = -129;` as the error, which makes `-128` legal, and it
        // is not if the magnitude is range-checked on its own.
        if let V::Int { value, raw, .. } = self.tree().expr(operand) {
            let lit = LitCheck {
                value,
                negative: true,
                raw,
                span,
            };
            let ty = self.subst.fresh_int(lit, span);
            if let Some(exp) = expected {
                let _ = self.subst.unify(&self.c.tables, &ty, exp);
            }
            return typed::Expr::new(
                typed::ExprKind::Int(typed::Magnitude::new(value), true),
                ty,
                span,
            );
        }
        if let V::Float {
            value, span: fspan, ..
        } = self.tree().expr(operand)
        {
            let ty = self.subst.fresh_float(fspan);
            if let Some(exp) = expected {
                let _ = self.subst.unify(&self.c.tables, &ty, exp);
            }
            return typed::Expr::new(typed::ExprKind::Float(-value), ty, span);
        }
        let e = self.check_expr(operand, expected);
        let ty = self.resolve(&e.ty);
        if let Some(p) = self
            .as_prim(&ty)
            .and_then(Prim::scalar)
            .filter(|p| p.is_signed() || p.is_float())
        {
            typed::Expr::new(
                typed::ExprKind::Unary {
                    op: typed::UnaryOp::Neg,
                    prim: p,
                    arg: Box::new(e),
                },
                ty,
                span,
            )
        } else {
            self.operator_trait_call(TraitId::NEGATE, e, None, span)
        }
    }

    fn check_bit_not(&mut self, operand: ExprId, span: Span, expected: Option<&Ty>) -> typed::Expr {
        let e = self.check_expr(operand, expected);
        let ty = self.resolve(&e.ty);
        if let Some(p) = self
            .as_prim(&ty)
            .and_then(Prim::scalar)
            .filter(|p| p.prim().is_integer())
        {
            typed::Expr::new(
                typed::ExprKind::Unary {
                    op: typed::UnaryOp::BitNot,
                    prim: p,
                    arg: Box::new(e),
                },
                ty,
                span,
            )
        } else {
            let shown = self.show_ty(&ty);
            if !ty.is_error() {
                self.templated("bitwise-non-integer", span)
                    .bind("operator", "~")
                    .bind("type", shown)
                    .fix("use `!` for a `Bool`");
            }
            self.error_expr(span)
        }
    }

    fn check_binary(
        &mut self,
        op: tree::BinOp,
        lhs: ExprId,
        rhs: ExprId,
        op_span: Span,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        match BinaryShape::of(op) {
            BinaryShape::Logical { and } => self.check_logical(and, lhs, rhs, span),
            BinaryShape::Valued(shape) => {
                self.check_valued(op, shape, lhs, rhs, op_span, span, expected)
            }
        }
    }

    fn check_logical(&mut self, and: bool, lhs: ExprId, rhs: ExprId, span: Span) -> typed::Expr {
        let b = self.prim(Prim::Bool);
        let l = self.check_expr(lhs, Some(&b));
        let lspan = self.tree().span(lhs);
        self.unify_at(lspan, &l.ty, &b, "a logical operand is");
        let r = self.check_expr(rhs, Some(&b));
        let rspan = self.tree().span(rhs);
        self.unify_at(rspan, &r.ty, &b, "a logical operand is");
        let kind = if and {
            typed::ExprKind::And {
                lhs: Box::new(l),
                rhs: Box::new(r),
            }
        } else {
            typed::ExprKind::Or {
                lhs: Box::new(l),
                rhs: Box::new(r),
            }
        };
        typed::Expr::new(kind, b, span)
    }

    /// An operator whose operands are values of one type: arithmetic, bitwise
    /// or a comparison.
    #[expect(
        clippy::too_many_arguments,
        reason = "the operator, its operands and spans, and what the position expects"
    )]
    fn check_valued(
        &mut self,
        op: tree::BinOp,
        shape: Valued,
        lhs: ExprId,
        rhs: ExprId,
        op_span: Span,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        let l = self.check_expr(lhs, None);
        let lty = self.resolve(&l.ty);
        // On the built-in numeric types the operators are defined on two
        // operands of the *same* type; passing the left type as the right's
        // expectation is what pins a literal on either side.
        let r = self.check_expr(rhs, Some(&lty));
        let rspan = self.tree().span(rhs);
        // An arithmetic result whose position pins a number: where only the
        // left operand disagrees with it, that operand is the mistake.
        // Operands of one type agree with each other, so neither is to blame,
        // and most arithmetic is that: asked first, as the cheap question.
        let wanted = expected
            .filter(|_| matches!(shape, Valued::Arith { .. }))
            .filter(|_| self.resolve(&r.ty) != lty)
            .and_then(|w| {
                self.numeric_kind(w)
                    .filter(|k| k.1.is_some())
                    .map(|k| (*w, k))
            });
        let blame_left = wanted.is_some_and(|(_, w)| {
            match (self.numeric_kind(&l.ty), self.numeric_kind(&r.ty)) {
                (Some(a), Some(b)) => {
                    !numerics_agree(a, b) && !numerics_agree(a, w) && numerics_agree(b, w)
                }
                _ => false,
            }
        });
        let agreed = match wanted {
            Some((w, _)) if blame_left => {
                let lspan = self.tree().span(lhs);
                self.unify_at(lspan, &l.ty, &w, "the expected result is");
                false
            }
            _ => self.unify_at(rspan, &r.ty, &lty, "the left operand's type is"),
        };
        // The operands' mismatch is the one mistake; the result's type is
        // unknown rather than the left operand's, which nothing else should
        // be held to. The operands stay, for what reads names off the tree.
        if !agreed {
            let stmts = vec![typed::Stmt::Expr(l), typed::Stmt::Expr(r)];
            let kind = typed::ExprKind::Block { stmts, tail: None };
            return typed::Expr::new(kind, Ty::ERROR, span);
        }
        let ty = self.resolve(&l.ty);
        let prim = self.as_prim(&ty);

        // `Equal` is not defined for function types, `Template`, or opaque
        // types, so comparing those is a compile error rather than a
        // representation accident.
        if matches!(prim, Some(Prim::Template))
            && matches!(shape, Valued::Equality { .. } | Valued::Ordering(_))
        {
            self.templated("missing-impl", op_span)
                .bind("type", "Template")
                .bind("trait", "Equal")
                .fix("render both sides first: `str.format(ctx, a) == str.format(ctx, b)`")
                .note("a Template is a fixed-size view of literal fragments and evaluated holes, not the text it would produce");
            return self.error_expr(span);
        }

        let bool_ty = self.prim(Prim::Bool);
        match shape {
            Valued::Arith { prim: prim_op, tr } => {
                // Only the bitwise operators have no trait behind them.
                let bitwise = tr.is_none();
                let usable = prim
                    .filter(|p| (p.is_integer() || p.is_float()) && (!bitwise || p.is_integer()));
                if let Some(p) = usable {
                    if matches!(prim_op, typed::PrimOp::Div | typed::PrimOp::Rem)
                        && p.is_integer()
                        && is_zero(&r)
                    {
                        self.report_zero_divisor(r.span);
                    }
                    return typed::Expr::new(
                        typed::ExprKind::Prim {
                            op: prim_op,
                            prim: p,
                            args: Box::new([l, r]),
                        },
                        ty,
                        span,
                    );
                }
                let Some(tr) = tr else {
                    if !ty.is_error() {
                        let shown = self.show_ty(&ty);
                        self.templated("bitwise-non-integer", op_span)
                            .bind("operator", op.text())
                            .bind("type", shown)
                            .fix("use `&&` and `||` for a `Bool`");
                    }
                    return self.error_expr(span);
                };
                self.operator_trait_call(tr, l, Some(r), span)
            }
            Valued::Equality { eq } => {
                if let Some(pr) = prim {
                    let p = if eq {
                        typed::PrimOp::Eq
                    } else {
                        typed::PrimOp::Ne
                    };
                    return typed::Expr::new(
                        typed::ExprKind::Prim {
                            op: p,
                            prim: pr,
                            args: Box::new([l, r]),
                        },
                        bool_ty,
                        span,
                    );
                }
                let call = self.operator_trait_call(TraitId::EQUAL, l, Some(r), span);
                if eq {
                    call
                } else {
                    typed::Expr::new(
                        typed::ExprKind::Unary {
                            op: typed::UnaryOp::Not,
                            prim: Scalar::Bool,
                            arg: Box::new(call),
                        },
                        bool_ty,
                        span,
                    )
                }
            }
            Valued::Ordering(cmp) => {
                if let Some(pr) = prim {
                    return typed::Expr::new(
                        typed::ExprKind::Prim {
                            op: cmp.prim,
                            prim: pr,
                            args: Box::new([l, r]),
                        },
                        bool_ty,
                        span,
                    );
                }
                // `a < b` is `a.compare(b)` tested against an `Order`.
                let call = self.operator_trait_call(TraitId::ORDERED, l, Some(r), span);
                self.order_test(call, cmp, span)
            }
        }
    }

    /// Operators are trait methods, which is what makes newtypes usable. An
    /// operator's trait has the one method, so it is the first.
    fn operator_trait_call(
        &mut self,
        tid: TraitId,
        lhs: typed::Expr,
        rhs: Option<typed::Expr>,
        span: Span,
    ) -> typed::Expr {
        let trait_name = self.c.tables.trait_(tid).name.as_str();
        let ty = self.resolve(&lhs.ty);
        if ty.is_error() {
            return self.error_expr(span);
        }
        if !self.satisfies(&ty, tid) {
            let shown = self.show_ty(&ty);
            let mut d = Diagnostic::templated("missing-impl", span)
                .with_bind("type", shown.clone())
                .with_bind("trait", trait_name);
            let derived = ty.head().is_some_and(|con| {
                self.c
                    .tables
                    .impls
                    .get(&(tid, con))
                    .is_some_and(|i| i.is_derived())
            });
            if derived {
                let (note, fix) = self.derived_shortfall(&ty, tid);
                d = d.with_note(note).with_fix(fix);
            } else if let Some(home) = self.c.toolchain_home(&ty, tid) {
                d = d.with_fix(toolchain_conformance_fix(trait_name, &shown, &home));
            } else if ty.head().is_some() {
                d = d
                    .with_note("conformance is nominal: a type satisfies a trait only where a declaration says so")
                    .with_fix(format!(
                        "add `derive {trait_name} for {shown};` in that type's own module, or \
                         write `impl {trait_name} for {shown} {{ ... }}` there"
                    ));
            } else {
                let (note, fix) = self.unnamed_type_fix(&ty, tid, &shown);
                if let Some(note) = note {
                    d = d.with_note(note);
                }
                d = d.with_fix(fix);
            }
            self.c.diags.push(d);
            return self.error_expr(span);
        }
        // A literal in `ty` settles later, and may settle outside the `impl`'s head.
        self.obligations.push((ty, tid, span));
        let index = MethodId::FIRST;
        let sig = self.c.tables.trait_(tid).methods.get(index).clone();
        let ret = substitute(&sig.ret, &[], Some(&ty));
        if tid == TraitId::DIVIDE || tid == TraitId::REMAINDER {
            // An integer literal divisor type-checks only at an integer type.
            if let Some(r) = rhs.as_ref().filter(|r| is_zero(r)) {
                self.report_zero_divisor(r.span);
            }
        }
        let mut args = vec![lhs];
        if let Some(r) = rhs {
            args.push(r);
        }
        typed::Expr::new(
            typed::ExprKind::CallTrait {
                trait_id: tid,
                method: index,
                recv: ty,
                targs: Box::default(),
                args,
            },
            ret,
            span,
        )
    }

    /// Lowers `a < b` and friends to a test on the `Order` a comparison
    /// produced.
    ///
    /// The match, both arms and the call all carry the operator's span:
    /// `monomorphize`'s `float_operator` reads that to turn the test back into
    /// IEEE's operator where `T` is a float.
    fn order_test(&mut self, cmp: typed::Expr, test: Comparison, span: Span) -> typed::Expr {
        let order = TyConId::ORDER;
        let bool_ty = self.prim(Prim::Bool);
        let (index, when_match) = (test.variant, test.when);
        let order_ty = Ty::con(order, []);
        let arms = vec![
            typed::Arm {
                pattern: typed::Pattern {
                    kind: typed::PatKind::Variant {
                        con: order,
                        variant: index,
                        fields: Vec::new(),
                    },
                    ty: order_ty,
                    span,
                },
                guard: None,
                body: typed::Expr::new(typed::ExprKind::Bool(when_match), bool_ty, span),
                span,
            },
            typed::Arm {
                pattern: typed::Pattern {
                    kind: typed::PatKind::Wild,
                    ty: order_ty,
                    span,
                },
                guard: None,
                body: typed::Expr::new(typed::ExprKind::Bool(!when_match), bool_ty, span),
                span,
            },
        ];
        typed::Expr::new(
            typed::ExprKind::Match {
                scrutinee: Box::new(cmp),
                arms,
            },
            bool_ty,
            span,
        )
    }

    // -----------------------------------------------------------------------
    // `?`, templates, lambdas, contexts
    // -----------------------------------------------------------------------

    /// `?` is the only early exit in the language. There is no `return`.
    fn check_try(&mut self, base: ExprId, span: Span) -> typed::Expr {
        if self.in_contract || self.in_ghost {
            let _ = self.check_expr(base, None);
            return self.report_effect_in_contract(span);
        }
        let b = self.check_expr(base, None);
        let bty = self.resolve(&b.ty);
        let ret = self.resolve(&self.ret.clone());
        let result = self.known_result_payload(&bty).map(|(ok, err)| (*ok, *err));
        let option = self.known_option_payload(&bty).cloned();
        let (inner, kind) = match (result, option) {
            (Some((ok_ty, err_ty)), _) => {
                // The enclosing function must return `Result<_, E>`. There is
                // no automatic error conversion; map the error explicitly.
                match self.known_result_payload(&ret).map(|(_, err)| *err) {
                    Some(ret_err) => {
                        if self.subst.unify(&self.c.tables, &err_ty, &ret_err).is_err() {
                            let from = self.show_ty(&err_ty);
                            let to = self.show_ty(&ret_err);
                            self.templated("try-error-mismatch", span)
                                .bind("from", from)
                                .bind("to", to);
                        }
                    }
                    None => {
                        let shown = self.show_ty(&ret);
                        self.templated("try-return-mismatch", span)
                            .bind("container", "a `Result`")
                            .bind("type", shown)
                            .fix("return a `Result` from this function, or handle the error here with `match` or `withDefault`");
                    }
                }
                (ok_ty, typed::OptionOrResult::Result)
            }
            (None, Some(inner)) => {
                if !self.is_known_option(&ret) {
                    let shown = self.show_ty(&ret);
                    self.templated("try-return-mismatch", span)
                        .bind("container", "an `Option`")
                        .bind("type", shown)
                        .fix("return an `Option` from this function, or turn absence into an error with `.okOr(e)?`");
                }
                (inner, typed::OptionOrResult::Option)
            }
            _ if bty.is_error() => return self.error_expr(span),
            _ => {
                let shown = self.show_ty(&bty);
                self.templated("try-operand", span).bind("type", shown);
                return self.error_expr(span);
            }
        };
        typed::Expr::new(
            typed::ExprKind::Try {
                base: Box::new(b),
                kind,
            },
            inner,
            span,
        )
    }

    /// Hole expressions must have type `Int` (any width), `Float` (any width),
    /// `Bool`, `Char`, or `Str`. There is no user-extensible display mechanism
    /// in v0.3; convert explicitly.
    fn check_template(&mut self, parts: &[PartData], span: Span) -> typed::Expr {
        let mut out = Vec::new();
        for p in parts {
            match self.tree().part(*p) {
                PartView::Text(t) => out.push(typed::TemplatePart::Text(t.into())),
                PartView::Hole(e) => {
                    let checked = self.check_expr(e, None);
                    // Deferred: a hole holding `1 + 1` has an unresolved
                    // literal type until defaulting has run.
                    let espan = self.tree().span(e);
                    self.hole_checks.push((checked.ty, espan));
                    out.push(typed::TemplatePart::Hole(checked));
                }
            }
        }
        // Constructing a `Template` allocates nothing, which is why
        // `io.println(ctx, "hi ${name}")` needs only `Stdout`.
        let ty = self.prim(Prim::Template);
        typed::Expr::new(typed::ExprKind::Template { parts: out }, ty, span)
    }

    fn check_lambda(
        &mut self,
        params: &[LambdaParamData],
        ret: Option<TypeId>,
        body: ExprId,
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        // A lambda's parameter types come from the expected type at its call
        // site, which is known before the body is visited
        // (guides/compile-speed.md).
        let (want_params, want_ret) = match expected.map(|t| self.resolve(t).kind()) {
            Some(TyKind::Fn(ps, r)) if ps.len() == params.len() => (ps.to_vec(), Some(*r)),
            _ => (vec![Ty::ERROR; params.len()], None),
        };

        let scope = self.push_scope();
        self.lambda_depth = self.lambda_depth.saturating_add(1);
        // Locals are numbered in the order they are bound, so everything this
        // lambda introduces — its parameters, its `let`s, the names its match
        // arms bind — is at or past this mark, and everything a capture could
        // name is before it.
        let outer_locals = self.locals.len();
        let mut locals = Vec::new();
        let mut ptypes = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = self.tree();
            let pname = t.text(p.name);
            let pspan = t.span_of(p.span);
            let ty = match t.opt_type(p.ty) {
                Some(id) => self.c.elaborate(self.module, &self.generics, id),
                None => match want_params.get(i) {
                    Some(t) if !t.is_error() => *t,
                    _ => self.fresh(pspan),
                },
            };
            let local = self.new_local(pname, ty, pspan);
            self.bind(pname, local);
            // A lambda's parameter is a binding like any other, so a lambda
            // *inside* it may not close over one that carries authority. This
            // is the `fn(c, p) => { let g = fn() => fs.exists(c, p); g() }`
            // route: `c` is the context a `*Ctx` combinator passed in, and
            // without this the capture rule would stop at one level.
            self.note_capture_risk(local, &ty);
            locals.push(local);
            ptypes.push(ty);
        }
        let declared_ret = ret.map(|id| self.c.elaborate(self.module, &self.generics, id));
        let expect_ret = declared_ret.or(want_ret);
        // `?` is the only early exit, and it returns from the *enclosing
        // function* — a lambda is one, so its return type is what `?` is
        // checked against while its body is being visited.
        let lambda_placeholder = match expect_ret {
            Some(t) => t,
            None => self.fresh(span),
        };
        let outer_ret = std::mem::replace(&mut self.ret, lambda_placeholder);
        let mut body_hir = self.check_expr(body, expect_ret.as_ref());
        let lambda_ret = std::mem::replace(&mut self.ret, outer_ret);
        if let Some(r) = &declared_ret {
            let body_span = self.tree().span(body);
            self.unify_at(body_span, &body_hir.ty, r, "the declared return type is");
        }
        // An unannotated lambda's body is checked against the return type the
        // position wants, exactly as an annotated one is checked against the
        // type it declares. Without this `ret_ty` below takes the *expected*
        // type and throws the body's away, so the lambda claims a type its
        // body never had and nothing downstream can see through the claim:
        // the argument check compares the lie against `fn(A) => B` and agrees.
        //
        // Two shapes found it. `xs.map(ctx, fn(n) => n.toU8())` claimed
        // `fn(I64) => U8` over a body that built a `Result<U8, RangeError>`,
        // and the program then read a byte out of a value that was never one —
        // every `.toU8()` silently a zero. `let f: fn(Int) => Str = fn(_x) => 5`
        // claimed `fn(Int) => Str` over an `Int`, and `f(1).len()` called a
        // `Str` method on it. A hook record's field is the same expectation one
        // layer in, which is where it hurt: `onDone: fn(Int) => Str` took a
        // lambda answering `5` and linked clean.
        //
        // Two mismatches stay allowed, and only these two, in
        // [`Infer::lenient_lambda_return`]: a body may answer a `Template`
        // where a `Str` is wanted (§3.3 — there is no `Template` at run time)
        // and a value where `()` is wanted (the reactive callbacks in `ui/`,
        // whose value is discarded). They cost nothing at run time, and neither
        // is a value the language promises was consumed. Dropping a `Result`
        // is, so a `Result` is refused even where a `()` is wanted.
        //
        // An expectation that is not one yet takes the same unification for a
        // different reason. `map.of(ctx, xs.map(ctx, fn(i) => (i, i)))` gives
        // `list.map`'s result element the type `(K, V)` out of `map.of`'s
        // signature before the lambda is visited, so `want_ret` is `(K, V)`
        // with **both variables still unbound** — the hole this body is here to
        // fill. Taking it as the answer threw the body's `(Int, Int)` away,
        // nothing else in the program mentioned `K` or `V`, and
        // `Subst::default_unconstrained` made both `()`: every key then hashed
        // alike and `map.of` answered a map of one entry. So an unsettled
        // `want_ret` is unified whatever it looks like, with no leniency to
        // read, because there is nothing there to be lenient about.
        if declared_ret.is_none() {
            if let Some(r) = want_ret {
                if !self.is_settled(&r) || !self.lenient_lambda_return(&body_hir.ty, &r) {
                    let body_span = self.tree().span(body);
                    self.unify_at(
                        body_span,
                        &body_hir.ty.clone(),
                        &r,
                        "the expected return type is",
                    );
                }
            }
        }
        // A lambda with no annotation gets its type from its body, but if `?`
        // pinned the placeholder, that is what it is.
        let ret_ty = declared_ret.unwrap_or_else(|| {
            let resolved = self.resolve(&lambda_ret);
            if matches!(resolved.kind(), TyKind::Var(_)) {
                body_hir.ty
            } else {
                resolved
            }
        });
        // Keep `body_hir.ty` aligned with `ret_ty` when `lenient_lambda_return`
        // accepted a `Template -> Str` or `T -> ()` mismatch. Without this,
        // closure conversion (`closures.rs`) lifts the lambda with `body.ty` as
        // its return type instead of `ret_ty`, causing ABI/RC mismatches when a
        // callback discards a non-unit value or returns a `Template` for `Str`.
        match declared_ret.is_none() & (body_hir.ty != ret_ty) {
            false => {}
            true => {
                let resolved_body = self.resolve(&body_hir.ty);
                let resolved_ret = self.resolve(&ret_ty);
                match (resolved_body != resolved_ret) & !resolved_body.is_error() {
                    false => {}
                    true => match (
                        matches!(resolved_ret.kind(), TyKind::Unit)
                            & !self.is_known_result(&resolved_body),
                        (self.as_prim(&resolved_ret) == Some(Prim::Str))
                            & (self.as_prim(&resolved_body) == Some(Prim::Template)),
                    ) {
                        (true, _) => {
                            let body_span = body_hir.span;
                            let discarded_ty = body_hir.ty;
                            body_hir = typed::Expr::new(
                                typed::ExprKind::Block {
                                    stmts: vec![typed::Stmt::Let {
                                        pattern: typed::Pattern {
                                            kind: typed::PatKind::Wild,
                                            ty: discarded_ty,
                                            span: body_span,
                                        },
                                        value: body_hir,
                                        span: body_span,
                                    }],
                                    tail: None,
                                },
                                Ty::UNIT,
                                body_span,
                            );
                        }
                        (false, true) => match body_hir.kind {
                            typed::ExprKind::Template { .. } => {
                                body_hir.ty = ret_ty;
                            }
                            _ => {
                                let body_span = body_hir.span;
                                body_hir = typed::Expr::new(
                                    typed::ExprKind::Template {
                                        parts: vec![typed::TemplatePart::Hole(body_hir)],
                                    },
                                    ret_ty,
                                    body_span,
                                );
                            }
                        },
                        (false, false) => {}
                    },
                }
            }
        }
        self.lambda_depth = self.lambda_depth.saturating_sub(1);
        self.pop_scope(scope);

        // Lambdas capture by value, and a lambda may not capture an
        // effect-carrying value: without this rule, a value of type
        // `fn(Str) => Str` could smuggle a file handle past a signature with
        // no `ctx` parameter, and the purity theorem would be false.
        let mut captures = Vec::new();
        collect_locals(&body_hir, &mut captures);
        // A name the body itself binds is not a capture. Filtering only the
        // lambda's parameters left `match (best) { .Some(b) => ... }` counting
        // `b` as one, which is harmless for a `[Int]` but not for a `[T]`.
        captures.retain(|l| l.index() < outer_locals);
        captures.sort();
        captures.dedup();
        for c in &captures {
            if self.effect_locals.contains(c) {
                let name = self.local(*c).name.to_string();
                self.templated("lambda-captures-effect", span)
                    .bind("name", name);
                break;
            }
            if self.poly_locals.contains(c) {
                let name = self.local(*c).name.to_string();
                let shown = self.show_ty(&self.local(*c).ty.clone());
                self.templated("lambda-captures-generic", span)
                    .bind("name", name)
                    .bind("type", shown);
                break;
            }
        }

        let ty = Ty::func(ptypes, ret_ty);
        typed::Expr::new(
            typed::ExprKind::Lambda {
                params: locals,
                body: Box::new(body_hir),
                captures,
            },
            ty,
            span,
        )
    }

    /// A `context { ... }` body, and the context type it builds.
    pub(crate) fn check_context_body(
        &mut self,
        body: CtxBodyId,
        span: Span,
    ) -> (typed::Expr, CtxTypeId) {
        let mut bindings: Vec<(TraitId, typed::Expr)> = Vec::new();
        // The effects bound explicitly here, as opposed to inherited from a
        // spread.
        let mut explicit: Vec<TraitId> = Vec::new();

        let t = self.tree();
        let ctx = t.ctx_body(body);

        // Either form may begin with a spread, which takes every binding from
        // another context and lets the ones that follow replace them.
        if let Some(base) = t.opt(ctx.spread) {
            let base_span = t.span(base);
            let b = self.check_expr(base, None);
            match self.resolve(&b.ty).kind() {
                TyKind::Ctx(id, _) => {
                    // The inherited binding keeps the *implementing type* the
                    // base recorded. Without it monomorphization has nothing
                    // to dispatch on, and every effect a spread supplies is
                    // unusable — the failure is `undetermined-type` at
                    // the *use*, "`Clock` could not be resolved to a concrete
                    // type", far from the context that lost it. What pins that
                    // is the section "An effect INHERITED through a spread" in
                    // `cli/tests/conformance/lib/semantics/test/effects.buri`:
                    // every block there is a build-time claim as much as a
                    // runtime one, and both backends run them.
                    let base_bindings = self.c.tables.ctx_type(*id).bindings.clone();
                    for (field, &(tr, impl_ty)) in base_bindings.entries() {
                        let e = typed::Expr::new(
                            typed::ExprKind::CtxGet {
                                base: Box::new(b.clone()),
                                trait_id: tr,
                                field,
                            },
                            impl_ty,
                            base_span,
                        );
                        bindings.push((tr, e));
                    }
                }
                TyKind::Error => {}
                _ => {
                    let shown = self.show_ty(&self.resolve(&b.ty));
                    self.templated("context-spread-operand", base_span)
                        .bind("type", shown);
                }
            }
        }

        for binding in t.bindings_at(ctx.bind_start, ctx.bind_len) {
            let effect_id = TypeId(binding.effect);
            let effect = t.ty(effect_id);
            let effect_span = effect.span();
            let binding_span = t.span_of(binding.span);
            let value_span = t.span(ExprId(binding.value));
            let path = match effect {
                flat::TypeView::Named { path, .. } => path,
                // `Self`, the one other type an effect's place reads, names
                // no effect.
                _ => {
                    self.templated("unknown-effect", effect_span)
                        .bind("name", crate::formatting::type_text(t, effect_id));
                    continue;
                }
            };
            let resolved = self.c.resolve_path(self.module, path);
            let tid = match resolved {
                Some(Sym::Trait(tid)) => tid,
                _ => {
                    if self.c.path_answered(self.module, path, effect_span) {
                        continue;
                    }
                    let shown = t.type_head(effect_id).unwrap_or("?").to_string();
                    // A bare name that resolves to nothing here, and that an
                    // effect a loaded module exports is called: what is
                    // missing is the import, not the effect
                    // (buri-lang/buri#250). The binding is then checked as the
                    // effect it plainly means, so a use of the context that
                    // needs the effect is not reported as well, as "`a
                    // context` does not implement" it, far from here.
                    let declared = (resolved.is_none() && t.path_text(path) == shown)
                        .then(|| self.exported_effect(&shown))
                        .flatten();
                    let Some((tid, module)) = declared else {
                        match self.private_effect(&shown) {
                            Some(module) => self.c.report_private(&shown, &module, effect_span),
                            None => {
                                self.templated("unknown-effect", effect_span)
                                    .bind("name", shown);
                            }
                        }
                        continue;
                    };
                    let line = format!("from \"{module}\" import {{ {shown} }};");
                    self.templated("effect-not-imported", effect_span)
                        .bind("name", shown)
                        .bind("import", line);
                    tid
                }
            };
            if !self.c.tables.trait_(tid).is_effect {
                let shown = self.c.tables.trait_(tid).name.clone();
                self.templated("context-binding-not-effect", effect_span)
                    .bind("binding", format!("the trait `{shown}`"));
                continue;
            }
            let value = self.check_expr(ExprId(binding.value), None);
            let vty = self.resolve(&value.ty);
            // Every binding's right side is a value whose type implements that
            // effect — ordinary nominal conformance. A type with an `impl` of
            // the effect is held to it after defaulting, bounds and all, so
            // `Out { t: 1 }` meets `impl Stdout for Out<Str>` as an `Out<I64>`
            // and `Guarded<StaticFs>` meets `impl<C: FileSystemWrite>` with
            // `StaticFs` in hand.
            let has_impl = vty
                .head()
                .is_some_and(|con| self.c.tables.impls.contains_key(&(tid, con)));
            if !has_impl && !self.satisfies(&vty, tid) {
                let shown = self.show_ty(&vty);
                let eff = self.c.tables.trait_(tid).name.clone();
                self.templated("missing-impl", value_span)
                    .bind("type", shown)
                    .bind("trait", eff.clone())
                    .fix(format!(
                        "bind a value whose type has `impl {eff} for ...`; an effect is an \
                         ordinary interface, so a test double is a struct with those methods"
                    ));
            } else {
                self.obligations.push((vty, tid, value_span));
            }
            // An explicit binding replaces a spread's rather than duplicating
            // it; two explicit bindings of one effect is an error.
            if explicit.contains(&tid) {
                let eff = self.c.tables.trait_(tid).name.clone();
                self.templated("duplicate-context-binding", binding_span)
                    .bind("effect", eff);
            }
            explicit.push(tid);
            if let Some(slot) = bindings.iter_mut().find(|(t, _)| *t == tid) {
                *slot = (tid, value);
            } else {
                bindings.push((tid, value));
            }
        }

        // The constructed value satisfies exactly the effects bound and
        // nothing else. Its slots go in one order whatever order the bindings
        // were written in, as a struct literal's fields go in the order they
        // are declared, so the order written doesn't make another type.
        bindings.sort_by_key(|(t, _)| *t);
        let ctx_ty = CtxType {
            bindings: bindings
                .iter()
                .map(|(t, e)| (*t, self.subst.resolve(&e.ty)))
                .collect(),
        };
        // A binding of a type parameter's value is read at the instantiation's
        // type, so the context carries the parameters for it to substitute.
        let generic = ctx_ty.bindings.iter().any(|(_, ty)| ty.has_params());
        let id = self.c.tables.intern_ctx_type(ctx_ty);
        let args = (0..self.generics.len()).filter(|_| generic);
        (
            typed::Expr::new(
                typed::ExprKind::CtxLit { bindings, ctx: id },
                Ty::ctx_at(id, args.map(|i| Ty::param(i as u32))),
                span,
            ),
            id,
        )
    }

    /// The effect a loaded module exports under `name`, and the path a file
    /// imports it from — the first one declared, so the answer is the same on
    /// every run. A module's `lib.buri` is imported by its directory.
    fn exported_effect(&self, name: &str) -> Option<(TraitId, String)> {
        let (id, info) = self
            .c
            .tables
            .traits
            .entries()
            .find(|(_, tr)| tr.is_effect && tr.exported && tr.name == name)?;
        Some((id, self.c.import_path(info.module)))
    }

    /// The path of a module other than this one that declares an effect named
    /// `name` without `export`.
    fn private_effect(&self, name: &str) -> Option<String> {
        let info = self.c.tables.traits.iter().find(|tr| {
            tr.is_effect && !tr.exported && tr.name == name && tr.module != self.module
        })?;
        Some(self.c.import_path(info.module))
    }

    fn check_match(
        &mut self,
        scrutinee: ExprId,
        arms: &[ArmData],
        span: Span,
        expected: Option<&Ty>,
    ) -> typed::Expr {
        let t = self.tree();
        let s = self.check_expr(scrutinee, None);
        let sty = self.resolve(&s.ty);
        let mut result = match expected {
            Some(ty) => *ty,
            None => self.fresh(span),
        };
        let from_context =
            expected.is_some_and(|t| !matches!(self.resolve(t).kind(), TyKind::Var(_)));
        let bool_ty = self.prim(Prim::Bool);
        let mut checked: Vec<typed::Arm> = Vec::new();
        for (i, arm) in arms.iter().enumerate() {
            let scope = self.push_scope();
            self.pattern_names.clear();
            let pat = self.check_pattern(flat::PatId(arm.pattern), &sty);
            let guard = t.opt(arm.guard).map(|g| {
                let e = self.check_expr(g, Some(&bool_ty));
                let gspan = t.span(g);
                self.unify_at(gspan, &e.ty, &bool_ty, "a guard is");
                e
            });
            let body = self.check_expr(ExprId(arm.body), Some(&result));
            if !self.unifies(&body.ty, &result) {
                if expected.is_none() && self.widens_to_template(&result, &body.ty) {
                    result = self.prim(Prim::Template);
                    checked = checked
                        .into_iter()
                        .map(|mut a| {
                            a.body = self.widened(a.body);
                            a
                        })
                        .collect();
                } else {
                    let what = match i {
                        _ if from_context || i == 0 => "the expected type is",
                        1 => "the arm above is",
                        _ => "each arm above is",
                    };
                    let body_span = t.span(ExprId(arm.body));
                    self.unify_at(body_span, &body.ty, &result, what);
                }
            }
            self.pop_scope(scope);
            checked.push(typed::Arm {
                pattern: pat,
                guard,
                body,
                span: t.span_of(arm.span),
            });
        }
        // The match must be exhaustive, and no arm may be unreachable. The
        // algorithm reads the scrutinee's type all the way down — a tuple
        // under `.Some` is one constructor only once it is known to be a
        // tuple — so it gets the type with every variable solved so far, not
        // just its head: a lambda's answer or a pattern may have settled a
        // payload after `sty` was read.
        let whole = self.subst.resolve(&sty);
        crate::compiler::semantics::exhaustiveness::check(self, &whole, &checked, span);
        typed::Expr::new(
            typed::ExprKind::Match {
                scrutinee: Box::new(s),
                arms: checked,
            },
            result,
            span,
        )
    }
}

/// Whether `e` is the literal `0`.
fn is_zero(e: &typed::Expr) -> bool {
    matches!(e.kind, typed::ExprKind::Int(m, _) if m.get() == 0)
}

/// What a binary operator does with its operands.
enum BinaryShape {
    /// `&&` or `||`, on two `Bool`s.
    Logical { and: bool },
    /// Every other operator, on two values of one type.
    Valued(Valued),
}

enum Valued {
    /// The built-in operation on numbers, and the trait the operator calls
    /// where its operands aren't numbers. The bitwise operators have none.
    Arith {
        prim: typed::PrimOp,
        tr: Option<TraitId>,
    },
    /// `==`, or `!=` when `eq` is false.
    Equality {
        eq: bool,
    },
    Ordering(Comparison),
}

/// An ordering operator: the built-in operation on primitives, and elsewhere
/// the `Order` variant `compare` returns and whether that variant answers
/// `true`.
#[derive(Clone, Copy)]
struct Comparison {
    prim: typed::PrimOp,
    variant: VariantId,
    when: bool,
}

impl BinaryShape {
    fn of(op: tree::BinOp) -> BinaryShape {
        use tree::BinOp as B;
        use typed::PrimOp as P;
        let arith = |prim, tr| BinaryShape::Valued(Valued::Arith { prim, tr });
        let ordering = |prim, variant, when| {
            BinaryShape::Valued(Valued::Ordering(Comparison {
                prim,
                variant,
                when,
            }))
        };
        match op {
            B::And => BinaryShape::Logical { and: true },
            B::Or => BinaryShape::Logical { and: false },
            B::Add => arith(P::Add, Some(TraitId::ADD)),
            B::Sub => arith(P::Sub, Some(TraitId::SUBTRACT)),
            B::Mul => arith(P::Mul, Some(TraitId::MULTIPLY)),
            B::Div => arith(P::Div, Some(TraitId::DIVIDE)),
            B::Rem => arith(P::Rem, Some(TraitId::REMAINDER)),
            B::BitAnd => arith(P::BitAnd, None),
            B::BitOr => arith(P::BitOr, None),
            B::BitXor => arith(P::BitXor, None),
            B::Eq => BinaryShape::Valued(Valued::Equality { eq: true }),
            B::Ne => BinaryShape::Valued(Valued::Equality { eq: false }),
            B::Lt => ordering(P::Lt, VariantId::LESS, true),
            B::Ge => ordering(P::Ge, VariantId::LESS, false),
            B::Gt => ordering(P::Gt, VariantId::GREATER, true),
            B::Le => ordering(P::Le, VariantId::GREATER, false),
        }
    }
}

/// What a function takes, as a caller has to write it.
///
/// The declaration's own syntax where there is some, through the printer
/// `buri docs` and the language server's hover already use, so a diagnostic
/// spells a parameter the way the source does — `Int` rather than the `I64` the
/// table holds. A declaration nobody wrote — a primitive's method — is rendered
/// from the table instead.
fn signature_of_fn(c: &Checker, id: FnId) -> String {
    let info = c.tables.fn_info(id);
    let written = info.ast.item().and_then(|(module, item)| {
        let t = c.tree(module);
        let d = match (info.ast, c.module(module).ast.items.get(item as usize)?) {
            (AstRef::Item { .. }, tree::Item::Fn(d)) => d,
            (AstRef::Method { sub, .. }, tree::Item::Impl(tree::ImplDecl { methods, .. }))
            | (AstRef::Method { sub, .. }, tree::Item::Trait(tree::TraitDecl { methods, .. })) => {
                t.list(*methods).get(sub as usize)?
            }
            _ => return None,
        };
        Some(crate::formatting::call_signature(t, d))
    });
    written.unwrap_or_else(|| call_signature(&c.tables, &info.name, &info.generics, &info.params))
}

/// What a tuple struct's constructor takes, as a caller has to write it.
///
/// The declaration's own syntax, through the printer `buri docs` and the
/// language server's hover already use.
fn shape_of_struct(c: &Checker, con: TyConId, decl: TupleDecl) -> String {
    let info = c.tables.tycon(con);
    crate::formatting::constructor(c.tree(info.module), &info.name, decl.generics, decl.fields)
}

/// The same for one variant of an enum, whose declaration is the enum's.
fn shape_of_variant(c: &Checker, con: TyConId, index: VariantId) -> String {
    let info = c.tables.tycon(con);
    crate::formatting::variant(c.tree(info.module), &info.variant(index).decl)
}

/// The same for a method reached through a bound, whose declaration is the
/// trait's — including one nobody wrote, which `derive` supplies.
fn signature_of_trait_method(c: &Checker, tid: TraitId, index: MethodId) -> String {
    let info = c.tables.trait_(tid);
    let declared = c
        .module(info.module)
        .ast
        .items
        .iter()
        .find_map(|item| match item {
            tree::Item::Trait(d) if d.name.span == info.span => {
                c.tree(info.module).list(d.methods).get(index.index())
            }
            _ => None,
        });
    match declared {
        Some(d) => crate::formatting::call_signature(c.tree(info.module), d),
        None => {
            let m = info.methods.get(index);
            call_signature(&c.tables, &m.name, &m.generics, &m.params)
        }
    }
}

fn collect_locals(e: &typed::Expr, out: &mut Vec<LocalId>) {
    typed::walk(e, &mut |x| {
        if let typed::ExprKind::Local(l) = &x.kind {
            out.push(*l);
        }
    });
}

/// Every `_` in `pat`, paired with the type it matches and the span to report
/// it at. The root is given `at`; everything below it reports at itself.
///
/// A `Bind` with no sub-pattern is a name, not a discard — `let _x = mayFail()`
/// is legal, and `unused-variable` is the rule that has an opinion about it.
fn wildcard_types(pat: &typed::Pattern, at: Span, out: &mut Vec<(Span, Ty)>) {
    match &pat.kind {
        typed::PatKind::Wild => out.push((at, pat.ty)),
        typed::PatKind::Bind { sub: Some(sub), .. } => wildcard_types(sub, sub.span, out),
        typed::PatKind::Tuple(ps) | typed::PatKind::Or(ps) => {
            for p in ps {
                wildcard_types(p, p.span, out);
            }
        }
        typed::PatKind::Struct { fields, .. } | typed::PatKind::Variant { fields, .. } => {
            for f in fields {
                wildcard_types(&f.pattern, f.pattern.span, out);
            }
        }
        // The elements only. A `..` drops a *slice*, which is a list rather
        // than a `Result`, and no wildcard is written for it.
        typed::PatKind::Array { elems, .. } => {
            for p in elems {
                wildcard_types(p, p.span, out);
            }
        }
        _ => {}
    }
}

/// The fix the `result-discarded` page prints.
///
/// Borrowed rather than repeated, because a `Result` left in statement
/// position is the same mistake as one bound to `_`, and the two diagnostics
/// that shape earns — `statement-outside-test` and `statement-not-unit` — would
/// otherwise offer an edit that is the error the reader hits next. One rule,
/// one sentence, and it lives on the page that explains it.
fn result_discard_fix() -> Option<&'static str> {
    crate::documentation::errors::page("result-discarded").and_then(|p| p.front.fix.as_deref())
}

/// Two numeric operands the checker could give one type: literals of the same
/// kind as each other or as a pinned side, or one pinned type.
fn numerics_agree(a: (NumClass, Option<Prim>), b: (NumClass, Option<Prim>)) -> bool {
    match (a.1, b.1) {
        (Some(x), Some(y)) => x == y,
        _ => a.0 == b.0,
    }
}

/// The fix for a private field `field` of `ty` in the reader's own module.
pub(crate) fn field_export_fix(field: &str, ty: &str) -> String {
    format!("add `export` to field `{field}` of `{ty}`, or go through a method `{ty}` provides")
}
