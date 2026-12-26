//! Pattern checking.
//!
//! A bare identifier is always a binding. `None` as a pattern binds a variable
//! named `None`; it does not match the `None` variant. That is a real
//! ergonomic cost, and it is what removes name resolution from the parser —
//! `Foo` versus `Foo(x)` versus `Foo { .. }` is decided by the token after
//! `Foo`, never by what `Foo` means (SPEC 7.2).

use crate::compiler::semantics::expressions::field_export_fix;
use crate::compiler::semantics::inference::{Infer, LitCheck, OrScope};
use crate::compiler::semantics::resolve::Sym;
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::*;
use crate::diagnostics::{counted, Span};
use crate::parsing::flat::{Location, PatId, PatPayloadData, PatView as P};

impl<'a, 'b> Infer<'a, 'b> {
    pub(crate) fn check_pattern(&mut self, p: PatId, ty: &Ty) -> typed::Pattern {
        let ty = self.resolve(ty);
        let t = self.tree();
        let span = t.pspan(p);
        let kind = match t.pat(p) {
            P::Wild { .. } => typed::PatKind::Wild,

            // A region that did not parse. `Ty::Error` unifies with anything
            // and `PatKind::Error` covers anything, so the mistake stays the
            // syntax error it was.
            P::Error { .. } => typed::PatKind::Error,

            P::Bind {
                name,
                name_span,
                sub,
                ..
            } => {
                // Each name a pattern binds is bound once. `(a, a)` is a
                // mistake, not a shorthand for "equal".
                if self.or_scope.is_none() && self.bound_already(name) {
                    let bound = name.to_string();
                    self.templated("duplicate-pattern-binding", name_span)
                        .bind("name", bound);
                }
                self.pattern_names.push(name);
                let local = self.shared_local(name, &ty, name_span);
                self.bind(name, local);
                self.note_capture_risk(local, &ty);
                let sub = sub.map(|s| Box::new(self.check_pattern(s, &ty)));
                typed::PatKind::Bind { local, sub }
            }

            P::LitInt {
                value,
                negative,
                raw,
                ..
            } => {
                let lit = LitCheck {
                    value,
                    negative,
                    raw,
                    span,
                };
                let lit = self.subst.fresh_int(lit, span);
                self.unify_at(span, &lit, &ty, "the scrutinee is");
                typed::PatKind::Int(typed::Magnitude::new(value), negative)
            }
            P::LitFloat {
                value, negative, ..
            } => {
                let lit = self.subst.fresh_float(span);
                self.unify_at(span, &lit, &ty, "the scrutinee is");
                typed::PatKind::Float(if negative { -value } else { value })
            }
            P::LitStr { value, .. } => {
                let s = self.prim(Prim::Str);
                self.unify_at(span, &s, &ty, "the scrutinee is");
                typed::PatKind::Str(value.into())
            }
            P::LitChar { value, .. } => {
                let c = self.prim(Prim::Char);
                self.unify_at(span, &c, &ty, "the scrutinee is");
                typed::PatKind::Char(value)
            }
            P::LitBool { value, .. } => {
                let b = self.prim(Prim::Bool);
                self.unify_at(span, &b, &ty, "the scrutinee is");
                typed::PatKind::Bool(value)
            }

            P::Unit { .. } => {
                self.unify_at(span, &Ty::UNIT, &ty, "the scrutinee is");
                typed::PatKind::Unit
            }

            P::Tuple { elems, .. } => {
                let elem_types = match ty.kind() {
                    TyKind::Tuple(ts) if ts.len() == elems.len() => ts.to_vec(),
                    TyKind::Error => vec![Ty::ERROR; elems.len()],
                    _ => {
                        let shown = self.show_ty(&ty);
                        let n = elems.len();
                        self.templated("pattern-not-tuple", span)
                            .bind("type", shown.clone())
                            .bind("arity", n.to_string())
                            .fix(format!("match the shape of `{shown}`, not a {n}-tuple"));
                        vec![Ty::ERROR; elems.len()]
                    }
                };
                typed::PatKind::Tuple(
                    elems
                        .iter()
                        .zip(&elem_types)
                        .map(|(e, t)| self.check_pattern(*e, t))
                        .collect(),
                )
            }

            P::Array { elems, rest, .. } => {
                let elem_ty = match ty.kind() {
                    TyKind::Array(e) => *e,
                    TyKind::Error => Ty::ERROR,
                    _ => {
                        let shown = self.show_ty(&ty);
                        self.templated("pattern-not-array", span)
                            .bind("type", shown.clone())
                            .fix(format!("an array pattern matches `[T]`, not `{shown}`"));
                        Ty::ERROR
                    }
                };
                let checked: Vec<typed::Pattern> = elems
                    .iter()
                    .map(|e| self.check_pattern(*e, &elem_ty))
                    .collect();
                let rest_local = match rest {
                    None => typed::ArrayRest::None,
                    Some(None) => typed::ArrayRest::Ignored,
                    Some(Some(n)) => {
                        let dup = t.text(n);
                        let dup_span = t.span_of(n);
                        if self.or_scope.is_none() && self.bound_already(dup) {
                            let bound = dup.to_string();
                            self.templated("duplicate-pattern-binding", dup_span)
                                .bind("name", bound);
                        }
                        self.pattern_names.push(dup);
                        let arr = Ty::array(elem_ty);
                        let l = self.shared_local(dup, &arr, dup_span);
                        self.bind(dup, l);
                        typed::ArrayRest::Bound(l)
                    }
                };
                typed::PatKind::Array {
                    elem: elem_ty,
                    elems: checked,
                    rest: rest_local,
                }
            }

            P::Or { alts, .. } => {
                let mut out = Vec::new();
                // Entered and left as one value, so a nested or-pattern
                // restores everything the outer one had. It starts from the
                // outer alternative's bindings, so a name both bind is one
                // local.
                let saved = self.or_scope.take();
                // What each alternative starts from: the outer alternative's
                // bindings, then the first alternative's.
                let mut first = saved
                    .as_ref()
                    .map(|s| s.current.clone())
                    .unwrap_or_default();
                let mut names: Option<Vec<String>> = None;
                // Every name some alternative binds, for the enclosing
                // or-pattern: one mistake in here isn't another out there.
                let mut joined: Vec<(String, LocalId)> = Vec::new();
                for alt in alts {
                    // Each alternative starts from the same set, so a name
                    // bound by the first is reused rather than redeclared.
                    self.or_scope = Some(OrScope {
                        current: first.clone(),
                        named: Vec::new(),
                    });
                    let checked = self.check_pattern(*alt, &ty);
                    let OrScope {
                        current: bound,
                        named: mut bindings,
                    } = self.or_scope.take().unwrap_or_default();
                    bindings.sort_by(|a, b| a.0.cmp(&b.0));
                    bindings.dedup_by(|a, b| a.0 == b.0);
                    for (name, local) in &bindings {
                        if !joined.iter().any(|(n, _)| n == name) {
                            joined.push((name.clone(), *local));
                        }
                    }
                    let these: Vec<String> = bindings.into_iter().map(|(n, _)| n).collect();
                    match &names {
                        None => {
                            names = Some(these);
                            first = bound;
                        }
                        Some(want) if want != &these => {
                            let missing: Vec<&String> =
                                want.iter().filter(|n| !these.contains(n)).collect();
                            let extra: Vec<&String> =
                                these.iter().filter(|n| !want.contains(*n)).collect();
                            let mut note = String::new();
                            if !missing.is_empty() {
                                let missing: Vec<String> =
                                    missing.iter().map(|s| s.to_string()).collect();
                                note.push_str(&format!(
                                    "this alternative does not bind {}",
                                    crate::diagnostics::names(&missing)
                                ));
                            }
                            if !extra.is_empty() {
                                if !note.is_empty() {
                                    note.push_str("; ");
                                }
                                let extra: Vec<String> =
                                    extra.iter().map(|s| s.to_string()).collect();
                                note.push_str(&format!(
                                    "it binds {}, which the others do not",
                                    crate::diagnostics::names(&extra)
                                ));
                            }
                            let at = t.pspan(*alt);
                            self.templated("or-pattern-bindings", at).notes.push(note);
                            names = Some(these);
                        }
                        _ => {}
                    }
                    out.push(checked);
                }
                self.or_scope = saved;
                // What the alternatives bind, the enclosing or-pattern's
                // alternative binds.
                for (name, local) in joined {
                    self.record_or_binding(&name, local);
                    self.name_or_binding(&name, local);
                }
                typed::PatKind::Or(out)
            }

            P::Path {
                path,
                head,
                rest,
                dotted,
                payload,
                ..
            } => self.check_path_pattern((path, head, rest), dotted, payload, &ty, span),
        };
        typed::Pattern { kind, ty, span }
    }

    /// Whether the pattern being checked has already bound this name.
    fn bound_already(&self, name: &str) -> bool {
        self.pattern_names.contains(&name)
    }

    fn or_alternative_local(&self, name: &str) -> Option<LocalId> {
        self.or_scope.as_ref()?.current.get(name).copied()
    }

    fn record_or_binding(&mut self, name: &str, local: LocalId) {
        if let Some(scope) = self.or_scope.as_mut() {
            scope.current.insert(name.to_string(), local);
        }
    }

    fn name_or_binding(&mut self, name: &str, local: LocalId) {
        if let Some(scope) = self.or_scope.as_mut() {
            scope.named.push((name.to_string(), local));
        }
    }

    /// The local this name binds to, shared across an or-pattern's
    /// alternatives.
    ///
    /// Or-alternatives bind the same names at the same types, so the later
    /// ones reuse the first's local instead of minting one of their own: the
    /// arm body reads a single slot, and lowering has one place to join them.
    /// Every binding form goes through here — a sub-pattern, a field
    /// shorthand, an array rest — because a form that mints its own local
    /// silently miscompiles rather than failing to compile.
    fn shared_local(&mut self, name: &str, ty: &Ty, span: Span) -> LocalId {
        let local = match self.or_alternative_local(name) {
            Some(existing) => {
                let existing_ty = self.local_ty(existing);
                self.unify_at(span, ty, &existing_ty, "the other alternative is");
                existing
            }
            None => {
                let local = self.new_local(name, *ty, span);
                self.record_or_binding(name, local);
                local
            }
        };
        self.name_or_binding(name, local);
        local
    }

    fn check_path_pattern(
        &mut self,
        (path, head, rest): (&[Location], Location, &[Location]),
        dotted: bool,
        payload: Option<PatPayloadData>,
        ty: &Ty,
        span: Span,
    ) -> typed::PatKind {
        let t = self.tree();
        let head = t.text(head);
        // `.Variant` — the scrutinee's type supplies the enum.
        if dotted {
            let enum_head = match ty.kind() {
                TyKind::Con(con, args)
                    if matches!(self.c.tables.tycon(*con).def, TyDef::Enum { .. }) =>
                {
                    Some((con, args))
                }
                _ => None,
            };
            let Some((con, args)) = enum_head else {
                if ty.is_error() {
                    // Already reported.
                } else if self.is_unsolved(ty) {
                    self.report_untyped_variant(Some(ty), head, span);
                } else {
                    let shown = self.show_ty(ty);
                    self.report_dot_form_against(&shown, head, span);
                }
                // What the payload binds is still in scope for the arm, so a
                // name it binds isn't a second error.
                self.poisoned_payload(payload);
                return typed::PatKind::Error;
            };
            let Some(index) = self.c.tables.variant_index(*con, head) else {
                self.report_no_variant(*con, head, span);
                self.poisoned_payload(payload);
                return typed::PatKind::Error;
            };
            return self.variant_pattern(*con, index, args, payload, span);
        }

        // `Enum.Variant`, `mod.Enum.Variant`, `Struct { .. }`, `Tuple(x)`.
        //
        // A namespace in front spends one more segment on the type's name, so
        // `rest` is trimmed with it: what remains is the variant, and
        // `mod.Enum` on its own is an enum named without one rather than an
        // enum whose variant is called `Enum`.
        let module = self.module;
        let namespaced = match rest.split_first() {
            Some((second, tail)) => self
                .c
                .scope(module)
                .namespaces
                .get(head)
                .copied()
                .map(|ns| (ns, t.text(*second), tail)),
            None => None,
        };
        let (resolved, rest) = match namespaced {
            Some((ns, second, tail)) => {
                let found = self.c.lookup_export(ns, second);
                if found.is_none() {
                    self.c.report_no_such_member(ns, second, span, Sym::is_type);
                    self.poisoned_payload(payload);
                    return typed::PatKind::Error;
                }
                (found, tail)
            }
            None => (self.c.scope(module).name(head).cloned(), rest),
        };

        match resolved {
            Some(Sym::Ty(con)) => {
                let variant_name = rest.last().map(|last| t.text(*last));
                let is_enum = matches!(self.c.tables.tycon(con).def, TyDef::Enum { .. });
                let args = match ty.kind() {
                    TyKind::Con(c, a) if *c == con => a.to_vec(),
                    TyKind::Error => vec![Ty::ERROR; self.c.tables.tycon(con).arity()],
                    _ => {
                        let want = self.c.tables.tycon(con).name.clone();
                        let shown = self.show_ty(ty);
                        self.templated("pattern-type-mismatch", span)
                            .bind("expected", shown.clone())
                            .bind("found", want.clone())
                            .mismatch(format!("`{shown}`"), format!("a `{want}` pattern"))
                            .fix(format!("match the shape of `{shown}`"));
                        vec![Ty::ERROR; self.c.tables.tycon(con).arity()]
                    }
                };
                if is_enum {
                    let Some(vname) = variant_name else {
                        let n = self.c.tables.tycon(con).name.clone();
                        self.templated("enum-not-value", span)
                            .bind("type", n.clone())
                            .fix(format!("write `{n}.Variant` or `.Variant`"));
                        return typed::PatKind::Error;
                    };
                    let Some(index) = self.c.tables.variant_index(con, vname) else {
                        self.report_no_variant(con, vname, span);
                        self.poisoned_payload(payload);
                        return typed::PatKind::Error;
                    };
                    self.variant_pattern(con, index, &args, payload, span)
                } else if self.c.tables.tycon(con).cut_short {
                    self.poisoned_payload(payload);
                    typed::PatKind::Error
                } else {
                    let fields = self.struct_field_patterns(con, &args, payload, span);
                    typed::PatKind::Struct { con, fields }
                }
            }
            _ if self.c.scope(module).import_failed(head) => {
                self.poisoned_payload(payload);
                typed::PatKind::Error
            }
            _ => {
                let shown = path
                    .iter()
                    .map(|i| t.text(*i))
                    .collect::<Vec<_>>()
                    .join(".");
                self.templated("unknown-type", span)
                    .bind("name", shown)
                    .note(
                        "a bare identifier in a pattern is always a binding; a variant is \
                         written `.Variant` or `Enum.Variant`",
                    )
                    .fix("write `.Variant` for a variant, or a lowerCamelCase name to bind the value");
                self.poisoned_payload(payload);
                typed::PatKind::Error
            }
        }
    }

    /// Checks a payload against the error type, so that the names it binds
    /// are in scope and the error already reported is the only one.
    fn poisoned_payload(&mut self, payload: Option<PatPayloadData>) {
        let Some(p) = payload else { return };
        let t = self.tree();
        if !p.record {
            for q in t.pkids_at(p.start, p.len) {
                self.check_pattern(*q, &Ty::ERROR);
            }
            return;
        }
        for f in t.fpats_at(p.start, p.len) {
            match t.opt_pat(f.pattern) {
                Some(q) => {
                    self.check_pattern(q, &Ty::ERROR);
                }
                // Field shorthand: `.User { id }` binds `id`.
                None => {
                    let name = t.text(f.name);
                    self.pattern_names.push(name);
                    let local = self.shared_local(name, &Ty::ERROR, t.span_of(f.name));
                    self.bind(name, local);
                }
            }
        }
    }

    pub(super) fn report_no_variant(&mut self, con: TyConId, name: &str, span: Span) {
        // Which variants an enum cut short has is the parser's guess: see
        // `TyCon::cut_short`.
        if self.c.tables.tycon(con).cut_short {
            return;
        }
        let ty = self.c.tables.tycon(con).name.clone();
        let (note, fix) = no_variant_advice(&self.c.tables, con, name);
        let d = self
            .templated("unknown-variant", span)
            .bind("type", ty)
            .bind("variant", name.to_string());
        d.notes.extend(note);
        // After the binds: every `bind` re-renders the page's own fix over it.
        if let Some(fix) = fix {
            d.fix(fix);
        }
    }

    fn variant_pattern(
        &mut self,
        con: TyConId,
        index: VariantId,
        args: &[Ty],
        payload: Option<PatPayloadData>,
        span: Span,
    ) -> typed::PatKind {
        // Which fields its variants have is the parser's guess too, so a
        // pattern of one is checked as if it were broken, and binds its names.
        if self.c.tables.tycon(con).cut_short {
            self.poisoned_payload(payload);
            return typed::PatKind::Error;
        }
        let variant = self.c.tables.tycon(con).variant(index);
        // A variant is exported exactly when its enum is, so this fires only
        // where a private enum reached another module through a signature.
        let owner = self.c.tables.tycon(con).module;
        if owner != self.module && !variant.exported {
            let t = self.c.tables.tycon(con).name.clone();
            let v = variant.name.clone();
            let fix = self.private_fix(
                owner,
                format!(
                    "add `export` to `{t}`, or match through a function `{t}`'s module provides"
                ),
            );
            self.templated("private-to-module", span)
                .bind("declaration", format!("variant `{v}` of `{t}`"))
                .fix(fix);
        }
        let fields = self.payload_patterns(Fields::Variant(con, index), args, payload, span);
        typed::PatKind::Variant {
            con,
            variant: index,
            fields,
        }
    }

    fn struct_field_patterns(
        &mut self,
        con: TyConId,
        args: &[Ty],
        payload: Option<PatPayloadData>,
        span: Span,
    ) -> Vec<typed::FieldPat> {
        // Check visibility once for the pattern as a whole: a struct with any
        // private field cannot be destructured outside its module.
        let owner = self.c.tables.tycon(con).module;
        if owner != self.module {
            let tycon = self.c.tables.tycon(con);
            if let Some(f) = tycon.fields().iter().find(|f| !f.exported) {
                let (fname, name) = (f.name.clone(), tycon.name.clone());
                let fix = self.private_fix(owner, field_export_fix(&fname, &name));
                self.templated("private-to-module", span)
                    .bind("declaration", format!("field `{fname}` of `{name}`"))
                    .fix(fix);
            }
        }
        let fields = self.payload_patterns(Fields::Struct(con), args, payload, span);
        if !self.in_contract && !self.in_ghost {
            let decl_fields = self.c.tables.tycon(con).fields().clone();
            for fp in &fields {
                let f = decl_fields.get(fp.index);
                if f.ghost && !matches!(fp.pattern.kind, typed::PatKind::Wild) {
                    self.templated("ghost-in-executable", fp.pattern.span)
                        .bind("field", f.name.clone());
                }
            }
        }
        fields
    }

    /// The declared fields a payload pattern is checked against.
    ///
    /// Read from the tables at each step rather than copied out first: the
    /// pattern under each field is checked with the checker borrowed
    /// mutably, and the copy was a name and a field list per pattern.
    fn field_decls(&self, of: Fields) -> &FieldList {
        match of {
            Fields::Variant(con, index) => &self.c.tables.tycon(con).variant(index).fields,
            Fields::Struct(con) => self.c.tables.tycon(con).fields(),
        }
    }

    /// The declared field type at `index`, with the type's arguments put in.
    fn field_ty(&self, of: Fields, index: FieldId, args: &[Ty]) -> Ty {
        substitute(&self.field_decls(of).get(index).ty, args, None)
    }

    /// What a diagnostic about the payload calls the type or the variant.
    fn fields_owner(&self, of: Fields) -> String {
        match of {
            Fields::Variant(con, index) => self.c.tables.tycon(con).variant(index).name.clone(),
            Fields::Struct(con) => self.c.tables.tycon(con).name.clone(),
        }
    }

    fn payload_patterns(
        &mut self,
        of: Fields,
        args: &[Ty],
        payload: Option<PatPayloadData>,
        span: Span,
    ) -> Vec<typed::FieldPat> {
        let declared = self.field_decls(of).len();
        match payload {
            None => {
                if declared != 0 {
                    let what = self.fields_owner(of);
                    // The grammar has `..` in a record payload and not in a
                    // tuple one, so a tuple payload is spelled out in `_`s.
                    let record = match of {
                        Fields::Variant(con, index) => {
                            self.c.tables.tycon(con).variant(index).record
                        }
                        Fields::Struct(_) => false,
                    };
                    let written = if record {
                        format!("{what} {{ .. }}")
                    } else {
                        format!("{what}({})", vec!["_"; declared].join(", "))
                    };
                    self.templated("missing-payload-pattern", span)
                        .bind("name", what.clone())
                        .fix(format!("write `.{written}`, or name each field"));
                }
                Vec::new()
            }
            Some(p) if !p.record => {
                let ps = self.tree().pkids_at(p.start, p.len);
                if ps.len() != declared {
                    let what = self.fields_owner(of);
                    let have = ps.len();
                    self.templated("payload-pattern-count", span)
                        .bind("name", what)
                        .bind("expected", counted(declared, "value"))
                        .bind("matched", counted(have, "value"))
                        .mismatch(declared.to_string(), have.to_string());
                }
                // A payload with more patterns than the declaration has
                // fields is already reported above; the extra ones have no
                // field to check against, so `take` stops at the shorter.
                self.field_decls(of)
                    .ids()
                    .zip(ps)
                    .map(|(i, p)| {
                        let ty = self.field_ty(of, i, args);
                        typed::FieldPat {
                            index: i,
                            pattern: self.check_pattern(*p, &ty),
                        }
                    })
                    .collect()
            }
            Some(p) => {
                let t = self.tree();
                let fields = t.fpats_at(p.start, p.len);
                let rest = p.rest;
                let mut out = Vec::with_capacity(declared);
                let mut seen = Vec::new();
                for f in fields {
                    let fname = t.text(f.name);
                    let fspan = t.span_of(f.name);
                    let Some(i) = self.field_decls(of).position(|d| d.name == fname) else {
                        let what = self.fields_owner(of);
                        self.templated("unknown-field", fspan)
                            .bind("type", what)
                            .bind("field", fname.to_string());
                        continue;
                    };
                    seen.push(i);
                    let ty = self.field_ty(of, i, args);
                    let pattern = match t.opt_pat(f.pattern) {
                        Some(p) => self.check_pattern(p, &ty),
                        // Field shorthand: `User { id, name }` binds both.
                        None => {
                            if self.or_scope.is_none() && self.bound_already(fname) {
                                let bound = fname.to_string();
                                self.templated("duplicate-pattern-binding", fspan)
                                    .bind("name", bound);
                            }
                            self.pattern_names.push(fname);
                            let local = self.shared_local(fname, &ty, fspan);
                            self.bind(fname, local);
                            typed::Pattern {
                                kind: typed::PatKind::Bind { local, sub: None },
                                ty,
                                span: fspan,
                            }
                        }
                    };
                    out.push(typed::FieldPat { index: i, pattern });
                }
                // Without a `..`, a struct pattern must mention every field.
                if !rest {
                    let missing: Vec<String> = self
                        .field_decls(of)
                        .entries()
                        .filter(|(i, _)| !seen.contains(i))
                        .map(|(_, d)| d.name.clone())
                        .collect();
                    if !missing.is_empty() {
                        let missing = crate::diagnostics::names(&missing);
                        self.templated("missing-field-pattern", span)
                            .bind("fields", missing);
                    }
                    return out;
                }
                // **A `..` is every field it stands for, written out.** The
                // fields it covers are positions of the value like any other,
                // and a pass that walks a pattern positionally can only see the
                // ones the tree carries: `middle::rc`'s `name_discards` gives
                // back every counted position a `let`'s pattern skips, and a
                // field elided here was skipped by a position that was not
                // there — so `let Nest { tag, .. }` leaked whatever `..` stood
                // for. A wildcard is exactly what `field: _` produces, so
                // nothing else reads them: no test, no binding, and no line of
                // JavaScript.
                for i in self.field_decls(of).ids() {
                    if seen.contains(&i) {
                        continue;
                    }
                    let ty = self.field_ty(of, i, args);
                    out.push(typed::FieldPat {
                        index: i,
                        pattern: typed::Pattern {
                            kind: typed::PatKind::Wild,
                            ty,
                            span,
                        },
                    });
                }
                out
            }
        }
    }
}

/// Whose declared fields a payload pattern is checked against.
#[derive(Clone, Copy)]
enum Fields {
    Variant(TyConId, VariantId),
    Struct(TyConId),
}

/// The words for `.Nmae` on an enum with no such variant: the note that either
/// suggests the near miss or lists what is there, and — where there is a near
/// miss — the fix that names it.
///
/// One function because a pattern and an expression are the same mistake and
/// deserve the same sentence. They had two spellings, and the two disagreed
/// about whether the variant names are quoted. The span stays the caller's,
/// because it is the only thing that genuinely differs.
fn no_variant_advice(
    tables: &Tables,
    con: TyConId,
    name: &str,
) -> (Option<String>, Option<String>) {
    let ty = tables.tycon(con).name.clone();
    let variants: Vec<String> = tables
        .tycon(con)
        .variants()
        .iter()
        .map(|v| v.name.clone())
        .collect();
    let refs: Vec<&str> = variants.iter().map(|s| s.as_str()).collect();
    match crate::build::buildfile::nearest(name, &refs) {
        Some(x) => (
            Some(format!("did you mean `.{x}`?")),
            Some(crate::diagnostics::candidate_fix(
                &format!(".{x}"),
                &format!("`{ty}`'s declaration lists its variants"),
            )),
        ),
        // An enum with no variant is never a pattern's or a value's type: a
        // signature that names it gets the error type instead.
        None => (
            Some(match variants.as_slice() {
                [only] => format!("its only variant is `{only}`"),
                _ => format!("its variants are {}", crate::diagnostics::names(&variants)),
            }),
            None,
        ),
    }
}
