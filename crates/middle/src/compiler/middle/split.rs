//! A record or tuple a function reads more than one path of, taken apart
//! where it is bound.
//!
//! ```text
//! fn step(ctx: C, s: S, i: Int): S {
//!     let items = s.inner.items.replaceAt(ctx, i, i);
//!     S { inner: Inner { items, other: s.inner.other }, count: s.count + 1 }
//! }
//! ```
//!
//! `middle::rc` moves a field out of a record only where the read is the
//! record's last use and the path is one field long (`Scan::moved_from_dying`),
//! or where a functional update replaces it (`Scan::update_dying`). Here
//! `s.inner.items` is two fields deep and `s` is read again after it, so the
//! read took a count of its own and `replaceAt` found the list shared and
//! copied it, once per step.
//!
//! So `s` is taken apart where it is bound, down to the paths the body reads:
//!
//! ```text
//!     let S { inner: Inner { items: a, other: b }, count: c } = s;
//!     let items = a.replaceAt(ctx, i, i);
//!     S { inner: Inner { items, other: b }, count: c + 1 }
//! ```
//!
//! Each path is a local of its own, so its last read takes the count the
//! record held for it, and `rc`'s rules for a local do the rest. A read of a
//! taken-apart record whole puts it back together from its pieces, and a
//! functional update over one becomes a construction.
//!
//! **Why it is correct.** Values are immutable and a local is bound once, so
//! `s.inner.items` is the same value wherever `s` is in scope. A struct and a
//! tuple are words of the value that holds them, never a block of their own,
//! so taking one apart and putting it back changes no count. A struct with a
//! field `middle::layout` boxes is the exception, since putting it back would
//! allocate, so it is never taken apart.
//!
//! **When it runs.** Only where a counted path is read where something may
//! keep it, and either that path is more than one field long or the record is
//! read anywhere else. A path read for its length, or a record read once, is
//! left alone: `rc` already answers both. So is a record read whole, which
//! would be put back together there, and one whose type the body never
//! builds, so nothing is written back. On the kvstore bench, taking those
//! apart too cost 7% more instructions.
//!
//! **The native branch only**, after `vacate` and before `rc`, which is what
//! the rewrite is for.

use crate::compiler::middle::monomorphize::{ConShape, FuncKind, Program, Shapes};
use crate::compiler::middle::rc::{self, Answer, Counted};
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{
    self, Expr, ExprKind, FieldPat, Local, Locals, PatKind, Pattern, Stmt,
};
use crate::compiler::semantics::types::{self, FieldId, LocalId, Ty, TyConId, TyKind};
use crate::diagnostics::Span;
use crate::hash::Map;
use std::ops::Range;

pub fn run(program: &mut Program, counted: &mut dyn Counted) {
    let shapes = &program.shapes;
    // For each intrinsic, the arguments it keeps natively, as bits.
    let kept: Vec<Option<u64>> = program
        .funcs
        .iter()
        .map(|f| match &f.kind {
            FuncKind::Intrinsic(key) => Some(
                (0..f.params.len())
                    .filter(|&k| rc::takes_argument(key, k))
                    .fold(0, |bits, k| bits | bit(k)),
            ),
            _ => None,
        })
        .collect();
    // One buffer for every body's reads.
    let mut seen: Vec<Option<Vec<Read>>> = Vec::new();
    // One buffer for the paths of those reads.
    let mut paths: Vec<FieldId> = Vec::new();
    // Whether a value of each type could be worth taking apart, asked once
    // a type for the whole program.
    let mut worth: Map<Ty, bool> = Map::default();
    for f in program.funcs.iter_mut() {
        let FuncKind::Body(body) = &mut f.kind else {
            continue;
        };
        seen.clear();
        paths.clear();
        seen.extend(f.locals.iter().map(|l| {
            let candidate = match l.ty.kind() {
                TyKind::Tuple(_) => true,
                TyKind::Con(id, _) => {
                    matches!(shapes.cons.get(id.index()), Some(ConShape::Struct(_)))
                }
                _ => false,
            };
            let splittable = candidate
                && *worth.entry(l.ty).or_insert_with(|| {
                    fields(shapes, &mut *counted, &l.ty).is_some()
                        && counted.counted(&l.ty) == Answer::Yes
                });
            splittable.then(Vec::new)
        }));
        // Most bodies hold no such local, and asking their locals costs less
        // than walking them.
        if seen.iter().all(Option::is_none) {
            continue;
        }
        let params: Vec<LocalId> = f.params.iter().skip(usize::from(f.env)).copied().collect();
        let mut cx = Split {
            shapes,
            counted: &mut *counted,
            kept: &kept,
            locals: &mut f.locals,
            seen: &mut seen,
            paths: &mut paths,
            lets: Vec::new(),
            built: Vec::new(),
        };
        cx.split_body(body, &params);
    }
}

/// One read of a local: the fields and tuple positions it goes through, what
/// it reads, and whether the read may be kept.
struct Read {
    /// Where its path is in [`Split::paths`].
    path: Range<usize>,
    ty: Ty,
    taking: bool,
    /// Whether this is the base of a functional update, which taking the
    /// local apart turns into a construction rather than a rebuild.
    update: bool,
}

/// Whether `r`, one of a local's `n` reads in pieces, might be worth taking
/// the local apart for.
fn may_pay(r: &Read, n: usize) -> bool {
    r.taking && (r.path.len() >= 2 || (r.path.len() == 1 && n > 1))
}

/// What [`Split::plan`] makes of a local.
enum Plan {
    /// Taken apart where it is bound.
    Whole(Node),
    /// Read whole somewhere too, so taken apart only where it is read in
    /// pieces, if [`placeable`] finds a place: these are those reads.
    Scoped(Vec<Read>),
}

/// How a local is taken apart: a piece of it a local holds, or a struct or a
/// tuple taken apart further.
struct Node {
    ty: Ty,
    /// The local holding this piece, where something reads it.
    local: Option<LocalId>,
    /// Whether a read puts this piece back together, so every field of it
    /// needs a name.
    whole: bool,
    /// The struct this is, with its type arguments; `None` for a tuple.
    con: Option<(TyConId, Vec<Ty>)>,
    /// Its fields, once a read goes inside it.
    kids: Vec<Node>,
}

struct Split<'a> {
    shapes: &'a Shapes,
    counted: &'a mut dyn Counted,
    /// For each intrinsic, the arguments it keeps natively, as bits.
    kept: &'a [Option<u64>],
    locals: &'a mut Locals,
    /// The reads of each local this pass may take apart, a struct or a tuple
    /// holding something counted; `None` for every other local.
    seen: &'a mut Vec<Option<Vec<Read>>>,
    /// The paths of those reads, one after another.
    paths: &'a mut Vec<FieldId>,
    /// The locals a `let` binds by name, in the order they were reached.
    lets: Vec<LocalId>,
    /// The struct and tuple types the body builds.
    built: Vec<Ty>,
}

impl Split<'_> {
    fn split_body(&mut self, body: &mut Expr, params: &[LocalId]) {
        self.collect(body, true);
        let mut plans: Plans = Vec::new();
        let mut scoped = Vec::new();
        for l in params.iter().copied().chain(std::mem::take(&mut self.lets)) {
            match self.plan(l) {
                Some(Plan::Whole(node)) => plans.push((l, node)),
                Some(Plan::Scoped(reads)) => scoped.push((l, reads)),
                None => {}
            }
        }
        for (l, reads) in scoped {
            // One walk tells whether there is a place, before anything is
            // built for the local: most such locals have none.
            let (known, placed) = placeable(body, l, &mut *self.counted);
            if !placed {
                continue;
            }
            let Some((mut node, paths)) = self.tree(l, reads) else {
                continue;
            };
            self.name_all(&mut node, &paths);
            let span = self.locals.get(l).span;
            let stmt = Stmt::Let {
                pattern: self.pattern(&node, span),
                value: Expr::new(ExprKind::Local(l), node.ty, span),
                span,
            };
            let plans = vec![(l, node)];
            let mut cx = Placing {
                apply: (&plans, stmt),
                counted: &mut *self.counted,
            };
            place(body, l, &mut cx, known);
        }
        if plans.is_empty() {
            return;
        }
        // A loop is a whole body and its entries are where its parameters
        // are bound, so each entry that reads one takes it apart there. Asked
        // before the reads are rewritten.
        let entries: Vec<Vec<LocalId>> = match &body.kind {
            ExprKind::Loop { entries } => entries
                .iter()
                .map(|entry| {
                    let mut read = Vec::new();
                    typed::walk(entry, &mut |x| match x.kind {
                        ExprKind::Local(l)
                            if params.contains(&l) && planned(&plans, l).is_some() =>
                        {
                            read.push(l)
                        }
                        _ => {}
                    });
                    read
                })
                .collect(),
            _ => Vec::new(),
        };
        rewrite(body, &plans);
        // The `let`s that take each local apart, after every read is
        // rewritten, so their own reads of the local stay whole.
        let mut lets: Map<LocalId, Stmt> = Map::default();
        for (l, node) in plans {
            let span = self.locals.get(l).span;
            let pattern = self.pattern(&node, span);
            let value = Expr::new(ExprKind::Local(l), node.ty, span);
            lets.insert(
                l,
                Stmt::Let {
                    pattern,
                    value,
                    span,
                },
            );
        }
        let firsts: Vec<(LocalId, Stmt)> = params
            .iter()
            .filter_map(|p| Some((*p, lets.remove(p)?)))
            .collect();
        if !lets.is_empty() {
            insert_lets(body, &mut lets);
        }
        if firsts.is_empty() {
            return;
        }
        match &mut body.kind {
            ExprKind::Loop { entries: bodies } => {
                // An entry that reads none of them gets a block of no
                // statements, which is the entry itself.
                for (entry, read) in bodies.iter_mut().zip(entries) {
                    let stmts: Vec<Stmt> = firsts
                        .iter()
                        .filter(|(p, _)| read.contains(p))
                        .map(|(_, s)| s.clone())
                        .collect();
                    prepend(entry, stmts);
                }
            }
            _ => prepend(body, firsts.into_iter().map(|(_, s)| s).collect()),
        }
    }

    /// Records every read of a struct or tuple local under `e`.
    fn collect(&mut self, e: &Expr, taking: bool) {
        if self.read(e, taking, false) {
            return;
        }
        match &e.kind {
            ExprKind::Prim { args, .. } => args.iter().for_each(|a| self.collect(a, false)),
            ExprKind::Unary { arg, .. } => self.collect(arg, false),
            ExprKind::Index { base, index, .. } => {
                self.collect(base, false);
                self.collect(index, false);
            }
            ExprKind::If { cond, then, else_ } => {
                self.collect(cond, false);
                self.collect(then, true);
                self.collect(else_, true);
            }
            ExprKind::And { lhs, rhs } | ExprKind::Or { lhs, rhs } => {
                self.collect(lhs, false);
                self.collect(rhs, false);
            }
            ExprKind::Template { .. } | ExprKind::CtxGet { .. } => {
                typed::children(e, &mut |c| self.collect(c, false));
            }
            ExprKind::CallFunc { func, args } => {
                let kept = self.kept.get(func.index()).copied().flatten();
                for (k, a) in args.iter().enumerate() {
                    let taking = kept.is_none_or(|bits| bits & bit(k) != 0);
                    self.collect(a, taking);
                }
            }
            ExprKind::StructLit { .. } | ExprKind::Tuple(_) => {
                self.built.push(e.ty);
                typed::children(e, &mut |c| self.collect(c, true));
            }
            ExprKind::StructUpdate { base, updates, .. } => {
                self.built.push(e.ty);
                if !self.read(base, true, true) {
                    self.collect(base, true);
                }
                updates.iter().for_each(|(_, u)| self.collect(u, true));
            }
            ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let Stmt::Let { pattern, .. } = s {
                        if let PatKind::Bind { local, sub: None } = pattern.kind {
                            if matches!(self.seen.get(local.index()), Some(Some(_))) {
                                self.lets.push(local);
                            }
                        }
                    }
                }
                typed::children(e, &mut |c| self.collect(c, true));
            }
            _ => typed::children(e, &mut |c| self.collect(c, true)),
        }
    }

    /// Records `e` as a read of the local it starts at, if it is a chain of
    /// field reads off one, and answers whether it is.
    fn read(&mut self, e: &Expr, taking: bool, update: bool) -> bool {
        let Some(root) = root(e) else {
            return false;
        };
        if let Some(Some(reads)) = self.seen.get_mut(root.index()) {
            let room = self.paths.capacity();
            let path = path(e, self.paths);
            crate::profile::work(
                crate::profile::Work::SplitPathsGrown,
                usize::from(self.paths.capacity() > room),
            );
            reads.push(Read {
                path,
                ty: e.ty,
                taking,
                update,
            });
        }
        true
    }

    fn root_ty(&self, l: LocalId) -> Ty {
        self.locals.get(l).ty
    }

    /// How `l` is taken apart, if it pays to. A local taken apart only where
    /// it is read in pieces ([`place`]) comes with its reads in pieces, and
    /// [`Split::tree`] builds how once there is a place for it.
    fn plan(&mut self, l: LocalId) -> Option<Plan> {
        let mut reads = self
            .seen
            .get_mut(l.index())
            .and_then(Option::take)
            .unwrap_or_default();
        // A local read whole somewhere is taken apart only where it is read
        // in pieces, if a part of the body holds every such read and no whole
        // one runs after them there ([`place`]). The whole reads stay as they
        // are.
        let scoped = reads.iter().any(|r| r.path.is_empty() && !r.update);
        reads.retain(|r| !r.path.is_empty() || r.update);
        // Taking the local apart only shortens a path, so a local no read
        // pays for as written is left before anything is built for it. A
        // local read whole is put back together there, and one whose type
        // the body never builds is never written back: both cost more counts
        // than they save.
        if !reads.iter().any(|r| may_pay(r, reads.len())) || !self.built.contains(&self.root_ty(l))
        {
            return None;
        }
        if scoped {
            return Some(Plan::Scoped(reads));
        }
        let (mut root, paths) = self.tree(l, reads)?;
        self.name_all(&mut root, &paths);
        Some(Plan::Whole(root))
    }

    /// How `l` is taken apart down to the pieces `reads` read, if one of them
    /// pays for it, with the path of each read, still to be named.
    fn tree(&mut self, l: LocalId, mut reads: Vec<Read>) -> Option<(Node, Vec<Range<usize>>)> {
        let n = reads.len();
        let mut root = Node::leaf(self.root_ty(l));
        let paths = std::mem::take(self.paths);
        for read in &mut reads {
            let depth = self.insert(&mut root, at(&paths, &read.path));
            read.path.end = read.path.start.saturating_add(depth);
            read.ty = root.reach(at(&paths, &read.path)).0.ty;
        }
        *self.paths = paths;
        let pays = reads
            .iter()
            .any(|r| may_pay(r, n) && self.counted.counted(&r.ty) == Answer::Yes);
        pays.then(|| (root, reads.into_iter().map(|r| r.path).collect()))
    }

    /// Takes `node` apart along `path` as far as a struct or a tuple goes,
    /// and answers how far that is.
    fn insert(&mut self, node: &mut Node, path: &[FieldId]) -> usize {
        let Some((&first, rest)) = path.split_first() else {
            return 0;
        };
        if node.kids.is_empty() {
            let Some((con, fields)) = fields(self.shapes, &mut *self.counted, &node.ty) else {
                return 0;
            };
            node.con = con;
            node.kids = fields.into_iter().map(Node::leaf).collect();
        }
        match node.kids.get_mut(first.index()) {
            Some(kid) => self.insert(kid, rest).saturating_add(1),
            None => 0,
        }
    }

    /// Names the pieces the reads at `paths` reach.
    fn name_all(&mut self, node: &mut Node, paths: &[Range<usize>]) {
        let buffer = std::mem::take(self.paths);
        for path in paths {
            self.name(node, at(&buffer, path));
        }
        *self.paths = buffer;
    }

    /// Names the piece `path` reaches, and every piece under it where a read
    /// puts it back together.
    fn name(&mut self, node: &mut Node, path: &[FieldId]) {
        match path.split_first() {
            Some((first, rest)) => {
                let kid = node.kids.get_mut(first.index());
                kid.into_iter().for_each(|kid| self.name(kid, rest));
            }
            None if node.kids.is_empty() => {
                if node.local.is_none() {
                    node.local = Some(self.locals.push(Local {
                        name: Name::new("piece"),
                        ty: node.ty,
                        span: Span::default(),
                    }));
                }
            }
            None => {
                node.whole = true;
                for kid in &mut node.kids {
                    self.name(kid, &[]);
                }
            }
        }
    }

    /// The pattern that takes `node` apart.
    fn pattern(&self, node: &Node, span: Span) -> Pattern {
        let kind = match (&node.local, node.kids.is_empty()) {
            (Some(local), _) => PatKind::Bind {
                local: *local,
                sub: None,
            },
            (None, true) => PatKind::Wild,
            (None, false) => {
                let parts = node.kids.iter().map(|k| self.pattern(k, span));
                match &node.con {
                    Some((con, _)) => PatKind::Struct {
                        con: *con,
                        fields: parts
                            .enumerate()
                            .map(|(k, pattern)| FieldPat {
                                index: FieldId::declared(k),
                                pattern,
                            })
                            .collect(),
                    },
                    None => PatKind::Tuple(parts.collect()),
                }
            }
        };
        Pattern {
            kind,
            ty: node.ty,
            span,
        }
    }
}

impl Node {
    fn leaf(ty: Ty) -> Node {
        Node {
            ty,
            local: None,
            whole: false,
            con: None,
            kids: Vec::new(),
        }
    }

    /// The piece this is, put back together from the locals holding its
    /// parts.
    fn rebuild(&self, span: Span) -> Expr {
        match self.local {
            Some(l) => Expr::new(ExprKind::Local(l), self.ty, span),
            None => self.with_fields(self.kids.iter().map(|k| k.rebuild(span)).collect(), span),
        }
    }

    /// A struct or tuple of this type, made of `fields`.
    fn with_fields(&self, fields: Vec<Expr>, span: Span) -> Expr {
        let kind = match &self.con {
            Some((con, targs)) => ExprKind::StructLit {
                con: *con,
                targs: targs.clone(),
                fields,
            },
            None => ExprKind::Tuple(fields),
        };
        Expr::new(kind, self.ty, span)
    }

    /// The piece `path` reaches, and how much of `path` that took.
    fn reach(&self, path: &[FieldId]) -> (&Node, usize) {
        let kid = |(first, rest): (&FieldId, _)| Some((self.kids.get(first.index())?, rest));
        match path.split_first().and_then(kid) {
            Some((kid, rest)) => {
                let (node, depth) = kid.reach(rest);
                (node, depth.saturating_add(1))
            }
            None => (self, 0),
        }
    }
}

/// A struct and its type arguments, `None` for a tuple, and its field types.
type Fields = (Option<(TyConId, Vec<Ty>)>, Vec<Ty>);

/// The fields of a struct or tuple type this pass may take apart, with the
/// struct and its type arguments; `None` for anything else.
fn fields(shapes: &Shapes, counted: &mut dyn Counted, ty: &Ty) -> Option<Fields> {
    let (con, fields) = match ty.kind() {
        TyKind::Tuple(elems) => (None, elems.to_vec()),
        TyKind::Con(id, args) => match shapes.cons.get(id.index())? {
            ConShape::Struct(declared) => (
                Some((*id, args.to_vec())),
                declared
                    .iter()
                    .map(|d| types::substitute(d, args, None))
                    .collect(),
            ),
            _ => return None,
        },
        _ => return None,
    };
    if fields.iter().any(|f| counted.boxes(ty, f)) {
        return None;
    }
    Some((con, fields))
}

/// Argument `k`'s bit in a set of arguments; none past the sixty-fourth.
fn bit(k: usize) -> u64 {
    1u64.checked_shl(u32::try_from(k).unwrap_or(u32::MAX))
        .unwrap_or(0)
}

/// Each local taken apart, with how.
type Plans = Vec<(LocalId, Node)>;

/// How `l` is taken apart, if it is. A body takes apart a local or two, so a
/// scan is cheaper than a hash.
fn planned(plans: &Plans, l: LocalId) -> Option<&Node> {
    plans.iter().find(|(p, _)| *p == l).map(|(_, node)| node)
}

/// The local a chain of field and tuple reads starts at.
fn root(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Local(l) => Some(*l),
        ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => root(base),
        _ => None,
    }
}

/// Adds the fields a chain of field and tuple reads goes through to `out`,
/// outermost last, and answers where they are.
fn path(mut e: &Expr, out: &mut Vec<FieldId>) -> Range<usize> {
    let start = out.len();
    while let ExprKind::Field { base, index } | ExprKind::TupleIndex { base, index } = &e.kind {
        out.push(*index);
        e = base;
    }
    out.get_mut(start..).unwrap_or_default().reverse();
    start..out.len()
}

/// The path at `range` in `paths`.
fn at<'p>(paths: &'p [FieldId], range: &Range<usize>) -> &'p [FieldId] {
    paths.get(range.clone()).unwrap_or_default()
}

/// Replaces every read of a planned local under `e` with the pieces it reads.
/// A read past where the local is taken apart keeps its outer fields over the
/// piece it reaches.
fn rewrite(e: &mut Expr, plans: &Plans) {
    if let Some(root) = root(e) {
        if let Some(plan) = planned(plans, root) {
            let mut fields = Vec::new();
            path(e, &mut fields);
            let (node, depth) = plan.reach(&fields);
            if depth < fields.len() {
                typed::children_mut(e, &mut |c| rewrite(c, plans));
            } else {
                *e = node.rebuild(e.span);
            }
        }
        return;
    }
    if let ExprKind::StructUpdate { base, updates, .. } = &mut e.kind {
        if let Some(node) = updated(base, plans) {
            let updates = std::mem::take(updates);
            *e = construct(e.span, node, updates, plans);
            return;
        }
    }
    typed::children_mut(e, &mut |c| rewrite(c, plans));
}

/// The taken-apart struct a functional update over `base` is written over,
/// if it is one: a piece read whole has every field named, and one read
/// only as itself is a local.
fn updated<'p>(base: &Expr, plans: &'p Plans) -> Option<&'p Node> {
    let plan = planned(plans, root(base)?)?;
    let mut fields = Vec::new();
    path(base, &mut fields);
    let (node, _) = plan.reach(&fields);
    (!node.kids.is_empty()).then_some(node)
}

/// A functional update over the taken-apart struct `node`, made a
/// construction from its pieces. The checker lists the replacements in field
/// order, so they run in the order a construction runs its fields.
fn construct(span: Span, node: &Node, updates: Vec<(FieldId, Expr)>, plans: &Plans) -> Expr {
    let mut replaced: Map<usize, Expr> = updates
        .into_iter()
        .map(|(index, mut value)| {
            rewrite(&mut value, plans);
            (index.index(), value)
        })
        .collect();
    let fields = node
        .kids
        .iter()
        .enumerate()
        .map(|(k, kid)| replaced.remove(&k).unwrap_or_else(|| kid.rebuild(span)))
        .collect();
    node.with_fields(fields, span)
}

/// Puts each `let` in `lets` after the statement that binds its local.
fn insert_lets(e: &mut Expr, lets: &mut Map<LocalId, Stmt>) {
    if let ExprKind::Block { stmts, .. } = &mut e.kind {
        let bound = |s: &Stmt| match s {
            Stmt::Let {
                pattern:
                    Pattern {
                        kind: PatKind::Bind { local, sub: None },
                        ..
                    },
                ..
            } => Some(*local),
            _ => None,
        };
        if stmts
            .iter()
            .any(|s| bound(s).is_some_and(|l| lets.contains_key(&l)))
        {
            let mut out = Vec::with_capacity(stmts.len().saturating_add(1));
            for s in std::mem::take(stmts) {
                let after = bound(&s).and_then(|l| lets.remove(&l));
                out.push(s);
                out.extend(after);
            }
            *stmts = out;
        }
    }
    if lets.is_empty() {
        return;
    }
    typed::children_mut(e, &mut |c| insert_lets(c, lets));
}

/// `e`, with `stmts` run before it.
fn prepend(e: &mut Expr, stmts: Vec<Stmt>) {
    let inner = std::mem::replace(e, Expr::new(ExprKind::Unit, e.ty, e.span));
    let (ty, span) = (inner.ty, inner.span);
    *e = Expr::new(
        ExprKind::Block {
            stmts,
            tail: Some(Box::new(inner)),
        },
        ty,
        span,
    );
}

/// The reads of `l` under `e`: how many read a counted piece of it (a field
/// path, or the base of a functional update), and whether any reads it whole.
/// A piece with no count is a word of the local's own value, which `rc` reads
/// without keeping the local alive, so it doesn't count.
fn tally(e: &Expr, l: LocalId, counted: &mut dyn Counted) -> (u32, bool) {
    let mut out = (0u32, false);
    tally_into(e, l, counted, &mut out);
    out
}

fn tally_into(e: &Expr, l: LocalId, counted: &mut dyn Counted, out: &mut (u32, bool)) {
    crate::profile::work(crate::profile::Work::NodesTalliedForSplits, 1);
    if let Some(r) = root(e) {
        if r == l {
            if matches!(e.kind, ExprKind::Local(_)) {
                out.1 = true;
            } else if counted.counted(&e.ty) == Answer::Yes {
                out.0 = out.0.saturating_add(1);
            }
        }
        return;
    }
    if let ExprKind::StructUpdate { base, updates, .. } = &e.kind {
        if matches!(base.kind, ExprKind::Local(b) if b == l) {
            out.0 = out.0.saturating_add(1);
            updates
                .iter()
                .for_each(|(_, u)| tally_into(u, l, counted, out));
            return;
        }
    }
    typed::children(e, &mut |c| tally_into(c, l, counted, out));
}

/// Takes `l` apart where it is read in pieces, for a local also read whole:
/// `stmt` goes in front of the reads in pieces that run after every whole
/// read, and those reads are rewritten to the pieces. It goes as deep as one
/// branch of an `if` or a `match`, one entry of a loop, or one statement of a
/// block holds them all.
///
/// ```text
/// if (i == 0) { s } else { S { ..s, m: s.m.insert(ctx, i, i), n: s.n + 1 } }
/// // becomes
/// if (i == 0) { s } else { let S { m: a, n: b } = s; S { m: a.insert(ctx, i, i), n: b + 1 } }
/// ```
///
/// `s` dies where it is taken apart, so each piece's last read takes the
/// count `s` held for it. A read that runs before that, in pieces or whole,
/// and a whole read on another branch, are left as they are.
///
/// Called only where [`placeable`] found a place, with nothing after `e`
/// reading `l` whole, and keeps that true of every part it goes into.
fn place(e: &mut Expr, l: LocalId, cx: &mut Placing, (_, whole): (u32, bool)) {
    match &mut e.kind {
        ExprKind::Block { stmts, tail } => {
            let counts: Vec<(u32, bool)> = stmts
                .iter()
                .map(stmt_value)
                .chain(tail.as_deref())
                .map(|x| tally(x, l, cx.counted))
                .collect();
            let from = counts
                .iter()
                .rposition(|c| c.1)
                .map_or(0, |k| k.saturating_add(1));
            let after: u32 = counts.iter().skip(from).map(|c| c.0).sum();
            // With no read in pieces after the last whole read, only the
            // statement holding that read can have some after it.
            let first = counts.iter().skip(from).position(|c| c.0 > 0);
            let first = first.map_or(from.saturating_sub(1), |k| k.saturating_add(from));
            let here = counts.get(first).copied().unwrap_or_default();
            if after == 0 || here.0 == after {
                match stmts.get_mut(first) {
                    Some(s) => place(stmt_value_mut(s), l, cx, here),
                    None => tail.iter_mut().for_each(|t| place(t, l, cx, here)),
                }
                return;
            }
            let (plans, stmt) = &cx.apply;
            for s in stmts.iter_mut().skip(first) {
                rewrite(stmt_value_mut(s), plans);
            }
            if let Some(t) = tail {
                rewrite(t, plans);
            }
            stmts.insert(first, stmt.clone());
        }
        ExprKind::If { cond, then, else_ } => {
            let c = tally(cond, l, cx.counted).0;
            let t = tally(then, l, cx.counted);
            let f = tally(else_, l, cx.counted);
            match (c == 0 || whole, t.0 > 0, f.0 > 0) {
                (true, true, false) => place(then, l, cx, t),
                (true, false, true) => place(else_, l, cx, f),
                _ => wrap(e, cx),
            }
        }
        ExprKind::Match { arms, .. } => {
            let mut holding = arms
                .iter_mut()
                .map(|a| (tally(&a.body, l, cx.counted), &mut a.body))
                .filter(|(n, _)| n.0 > 0);
            match (holding.next(), holding.next()) {
                (Some((n, body)), None) => place(body, l, cx, n),
                _ => wrap(e, cx),
            }
        }
        ExprKind::Loop { entries } => {
            // [`placeable`] found the one entry that holds them.
            let held = entries
                .iter_mut()
                .map(|x| (tally(x, l, cx.counted), x))
                .find(|(n, _)| n.0 > 0);
            held.into_iter()
                .for_each(|(n, entry)| place(entry, l, cx, n));
        }
        _ => wrap(e, cx),
    }
}

/// [`tally`] of `e`, and whether [`place`] finds a place in it, in one walk.
/// [`place`] asks the same of each part it goes into, so the answer for `e`
/// follows from its parts' tallies and answers.
fn placeable(e: &Expr, l: LocalId, counted: &mut dyn Counted) -> ((u32, bool), bool) {
    let parts = |c: &Expr, counted: &mut dyn Counted| placeable(c, l, counted);
    let (n, placed) = match &e.kind {
        _ if root(e).is_some() => (tally(e, l, counted), true),
        ExprKind::Block { stmts, tail } => {
            let mut n = (0u32, false);
            // The statement [`place`] goes into, with its tally and answer:
            // the first after the last whole read with a read in pieces, or
            // else the one holding that whole read.
            let mut chosen = None;
            let mut first = None;
            let mut after = 0u32;
            for x in stmts.iter().map(stmt_value).chain(tail.as_deref()) {
                let (c, p) = parts(x, counted);
                n = (n.0.saturating_add(c.0), n.1 || c.1);
                if c.1 {
                    (chosen, first, after) = (Some((c, p)), None, 0);
                } else {
                    after = after.saturating_add(c.0);
                    if first.is_none() && c.0 > 0 {
                        first = Some((c, p));
                    }
                }
            }
            let placed = match first.or(chosen) {
                Some((here, p)) if after == 0 || here.0 == after => p,
                Some(_) => true,
                None => false,
            };
            (n, placed)
        }
        ExprKind::If { cond, then, else_ } => {
            let c = tally(cond, l, counted);
            let (t, tp) = parts(then, counted);
            let (f, fp) = parts(else_, counted);
            let whole = c.1 || t.1 || f.1;
            let n = (c.0.saturating_add(t.0).saturating_add(f.0), whole);
            let placed = match (c.0 == 0 || whole, t.0 > 0, f.0 > 0) {
                (true, true, false) => tp,
                (true, false, true) => fp,
                _ => !whole,
            };
            (n, placed)
        }
        ExprKind::Match { scrutinee, arms } => {
            let mut n = tally(scrutinee, l, counted);
            let mut holding = (0u32, false);
            for a in arms {
                if let Some(g) = &a.guard {
                    let c = tally(g, l, counted);
                    n = (n.0.saturating_add(c.0), n.1 || c.1);
                }
                let (c, p) = parts(&a.body, counted);
                n = (n.0.saturating_add(c.0), n.1 || c.1);
                if c.0 > 0 {
                    holding = (holding.0.saturating_add(1), p);
                }
            }
            (n, if holding.0 == 1 { holding.1 } else { !n.1 })
        }
        ExprKind::Loop { entries } => {
            let mut n = (0u32, false);
            let mut holding = (0u32, false);
            for x in entries {
                let (c, p) = parts(x, counted);
                n = (n.0.saturating_add(c.0), n.1 || c.1);
                if c.0 > 0 {
                    holding = (holding.0.saturating_add(1), p);
                }
            }
            (n, holding.0 == 1 && holding.1)
        }
        _ => {
            let n = tally(e, l, counted);
            (n, !n.1)
        }
    };
    (n, n.0 > 0 && placed)
}

fn stmt_value(s: &Stmt) -> &Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}

fn stmt_value_mut(s: &mut Stmt) -> &mut Expr {
    match s {
        Stmt::Let { value, .. } | Stmt::Expr(value) => value,
    }
}

/// How [`place`] rewrites the reads in pieces, and what it puts in front of
/// them.
struct Placing<'a> {
    apply: (&'a Plans, Stmt),
    counted: &'a mut dyn Counted,
}

/// `e` with its reads rewritten to the pieces, after the `let` that takes
/// the local apart.
fn wrap(e: &mut Expr, cx: &mut Placing) {
    let (plans, stmt) = &cx.apply;
    rewrite(e, plans);
    prepend(e, vec![stmt.clone()]);
}
