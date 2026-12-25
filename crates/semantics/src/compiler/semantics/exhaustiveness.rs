//! Exhaustiveness and reachability.
//!
//! Every `match` must cover its scrutinee's type, and no arm may be
//! unreachable — both are errors, not warnings (SPEC 6.5, 7.3). The checker
//! reasons about enum variants, `Bool`, tuples, structs, and array lengths. It
//! does not attempt exhaustiveness over integer or string ranges; those need a
//! `_` arm.
//!
//! This is the usefulness algorithm: a pattern vector is *useful* against a
//! matrix when it matches some value the matrix does not. An arm is
//! unreachable when it is not useful against the arms before it, and a match
//! is non-exhaustive when a wildcard row is still useful against all of them.
//! It is Maranget's, from *Warnings for pattern matching* (JFP 2007), linked
//! from `reference/README.md`.
//!
//! The question is asked of each **alternative** of an or-pattern rather than
//! of the arm as a whole, which is the refinement §4.2 of that paper calls for.
//! `A | B` is two rows, and asking only whether *either* is useful lets a dead
//! `A` ride in on a live `B`:
//!
//! ```text
//! match (h) {
//!   Hello.Now(_) => "one",
//!   Hello.Now(_) | Hello.World => "two",   // `Hello.Now(_)` can never run
//! }
//! ```
//!
//! So each alternative is checked against everything before it — the arms
//! above, *and* the alternatives to its left in its own arm, which is what
//! catches `A | A`. An arm all of whose alternatives are dead is still one
//! `unreachable-arm`: the finer code is for the case the coarser one cannot
//! see, and the two never fire on the same arm.

use crate::compiler::semantics::inference::Infer;
use crate::compiler::semantics::name::Name;
use crate::compiler::semantics::typed::{self, PatKind, Pattern};
use crate::compiler::semantics::types::{Prim, StructForm, Ty, TyConId, TyDef, TyKind, VariantId};
use crate::diagnostics::{Diagnostic, Span};
use crate::hash::{Map as HashMap, Set as HashSet};
use buri_kernel::exhaustiveness::{
    self as kernel, Constructor as Ctor, LiteralKey as LitValue, PatternId, PatternNode,
    PatternPool,
};

/// Deterministic table mapping string literal spellings in one `match` to `u32` keys,
/// plus flags recording whether lowering encountered any array or open-rest array pattern.
#[derive(Default)]
struct StrIds {
    names: Vec<Name>,
    has_array: bool,
    has_array_rest: bool,
}

impl StrIds {
    fn intern(&mut self, name: Name) -> u32 {
        if let Some(pos) = self.names.iter().position(|&existing| existing == name) {
            return pos as u32;
        }
        let id = self.names.len() as u32;
        self.names.push(name);
        id
    }
}

#[inline]
fn ctor_arity(ctor: Ctor, tables: &crate::compiler::semantics::types::Tables, ty: &Ty) -> usize {
    match ctor {
        Ctor::Variant { variant_id, .. } => match ty.kind() {
            TyKind::Con(con, _) => tables
                .tycon(*con)
                .variant(VariantId::declared(variant_id as usize))
                .fields
                .len(),
            _ => 0,
        },
        Ctor::Single => match ty.kind() {
            TyKind::Tuple(ts) => ts.len(),
            TyKind::Con(con, _) => tables.tycon(*con).fields().len(),
            _ => 0,
        },
        Ctor::Boolean(_) | Ctor::Literal(_) => 0,
        Ctor::Array(n) | Ctor::ArrayRest(n) => n,
    }
}

#[inline]
fn ctor_field_types_into(
    ctor: Ctor,
    tables: &crate::compiler::semantics::types::Tables,
    ty: &Ty,
    out: &mut Vec<Ty>,
) {
    use crate::compiler::semantics::types::substitute;
    match ctor {
        Ctor::Variant { variant_id, .. } =>
        {
            #[expect(
                clippy::single_match,
                reason = "match avoids an unreachable if-let branch counter on Ctor::Variant"
            )]
            match ty.kind() {
                TyKind::Con(con, args) => {
                    let variant = tables
                        .tycon(*con)
                        .variant(VariantId::declared(variant_id as usize));
                    out.extend(variant.fields.iter().map(|f| substitute(&f.ty, args, None)));
                }
                _ => {}
            }
        }
        Ctor::Single => match ty.kind() {
            TyKind::Tuple(ts) => out.extend_from_slice(ts),
            TyKind::Con(con, args) => out.extend(
                tables
                    .tycon(*con)
                    .fields()
                    .iter()
                    .map(|f| substitute(&f.ty, args, None)),
            ),
            _ => {}
        },
        Ctor::Array(n) | Ctor::ArrayRest(n) => {
            let elem = match ty.kind() {
                TyKind::Array(e) => *e,
                _ => Ty::ERROR,
            };
            out.resize(out.len().saturating_add(n), elem);
        }
        _ => {}
    }
}

struct SemanticsModel<'a>(&'a crate::compiler::semantics::types::Tables);

impl kernel::TypeModel for SemanticsModel<'_> {
    type Ty = Ty;

    fn all_constructors(&self, ty: Ty, limit: usize) -> Option<Vec<Ctor>> {
        all_ctors_for(self.0, &ty, limit)
    }

    fn constructor_arity(&self, constructor: Ctor, ty: Ty) -> usize {
        ctor_arity(constructor, self.0, &ty)
    }

    fn field_types(&self, constructor: Ctor, ty: Ty) -> Vec<Ty> {
        let mut out = Vec::new();
        ctor_field_types_into(constructor, self.0, &ty, &mut out);
        out
    }

    fn fallback_type(&self) -> Ty {
        Ty::ERROR
    }
}

#[inline]
fn all_ctors_for(
    tables: &crate::compiler::semantics::types::Tables,
    ty: &Ty,
    limit: usize,
) -> Option<Vec<Ctor>> {
    match ty.kind() {
        TyKind::Con(con, _) => match &tables.tycon(*con).def {
            TyDef::Enum { variants } => Some(
                variants
                    .ids()
                    .map(|i| Ctor::Variant {
                        type_id: con.index() as u32,
                        variant_id: i.index() as u32,
                    })
                    .collect(),
            ),
            TyDef::Struct { .. } => Some(vec![Ctor::Single]),
            TyDef::Prim(Prim::Bool) => Some(vec![Ctor::Boolean(false), Ctor::Boolean(true)]),
            TyDef::Prim(_) => None,
        },
        TyKind::Tuple(_) | TyKind::Unit => Some(vec![Ctor::Single]),
        TyKind::Array(_) => Some((0..=limit).map(Ctor::Array).collect()),
        _ => None,
    }
}

/// The type a column has when the caller supplied none.
static UNTYPED: Ty = Ty::ERROR;

/// One row of the matrix: the pattern handles it holds.
type Row = Vec<PatternId>;

/// A matrix's rows.
///
/// Every row of a matrix has the same width, so the rows' heads are one list,
/// the rest of each row is a slice of `tails`, and building a matrix is two
/// allocations rather than one per row. Every operation below reads a row by
/// its head, so a row is handed out split there. A matrix with no column left
/// has rows with no head, and only how many there are matters.
#[derive(Default, Clone)]
struct Rows {
    heads: Vec<PatternId>,
    tails: Vec<PatternId>,
    /// How many rows have no head.
    bare: usize,
}

impl Rows {
    fn len(&self) -> usize {
        self.heads.len().saturating_add(self.bare)
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many patterns follow each head: every row is as wide as the next.
    fn tail_width(&self) -> usize {
        self.tails.len().checked_div(self.heads.len()).unwrap_or(0)
    }

    /// Each row with a head, as its head and the patterns after it.
    fn iter(&self) -> impl Iterator<Item = (PatternId, &[PatternId])> {
        // With nothing after the heads, `tails` is empty and every row's tail
        // is the empty slice the chain supplies.
        let tails = self
            .tails
            .chunks(self.tail_width().max(1))
            .chain(std::iter::repeat(&[][..]));
        self.heads.iter().copied().zip(tails)
    }

    /// Appends the row `head` starts and `tail` finishes.
    fn push(&mut self, head: PatternId, tail: impl IntoIterator<Item = PatternId>) {
        self.heads.push(head);
        self.tails.extend(tail);
    }

    /// Appends the row of `cells`, which has no head when the matrix has no
    /// column left.
    fn push_cells(&mut self, cells: impl IntoIterator<Item = PatternId>) {
        let mut cells = cells.into_iter();
        match cells.next() {
            Some(head) => self.push(head, cells),
            None => self.bare = self.bare.saturating_add(1),
        }
    }

    /// The first `k` rows, as rows of their own.
    fn prefix(&self, k: usize) -> Rows {
        Rows {
            heads: self.heads.iter().take(k).copied().collect(),
            tails: self
                .tails
                .iter()
                .take(k.saturating_mul(self.tail_width()))
                .copied()
                .collect(),
            bare: k.min(self.bare),
        }
    }
}

fn lower(p: &Pattern, pool: &mut PatternPool, strs: &mut StrIds) -> PatternId {
    lower_picking(p, &[], pool, strs)
}

/// An alternation nested in a pattern, and which of its alternatives to take.
type Pick<'a> = (&'a Pattern, usize);

/// `p` lowered with each alternation `picks` names narrowed to the one
/// alternative it names, so that alternative can be asked about on its own.
fn lower_picking(
    p: &Pattern,
    picks: &[Pick<'_>],
    pool: &mut PatternPool,
    strs: &mut StrIds,
) -> PatternId {
    match &p.kind {
        PatKind::Wild | PatKind::Error => PatternId::WILDCARD,
        // A binding matches everything its sub-pattern does.
        PatKind::Bind { sub, .. } => match sub {
            Some(s) => lower_picking(s, picks, pool, strs),
            None => PatternId::WILDCARD,
        },
        PatKind::Unit => pool.push_constructor(Ctor::Single, Vec::new()),
        PatKind::Bool(b) => pool.push_constructor(Ctor::Boolean(*b), Vec::new()),
        PatKind::Int(v, neg)
        | PatKind::Number {
            value: typed::NumberLit::Int(v, neg),
            ..
        } => {
            let value = v.get();
            pool.push_constructor(
                Ctor::Literal(LitValue::IntVal {
                    low: value as u64,
                    high: (value >> 64) as u64,
                    negative: *neg,
                }),
                Vec::new(),
            )
        }
        // `+0.0 == -0.0`, so they are one constructor rather than two.
        PatKind::Float(v)
        | PatKind::Number {
            value: typed::NumberLit::Float(v),
            ..
        } => pool.push_constructor(
            Ctor::Literal(LitValue::FloatVal((v + 0.0).to_bits())),
            Vec::new(),
        ),
        PatKind::Str(v) => {
            pool.push_constructor(Ctor::Literal(LitValue::StrVal(strs.intern(*v))), Vec::new())
        }
        PatKind::Char(v) => {
            pool.push_constructor(Ctor::Literal(LitValue::CharVal(*v as u32)), Vec::new())
        }
        PatKind::Tuple(ps) => {
            let subs = ps
                .iter()
                .map(|sub| lower_picking(sub, picks, pool, strs))
                .collect();
            pool.push_constructor(Ctor::Single, subs)
        }
        PatKind::Struct { con, fields } => {
            let n = fields
                .iter()
                .map(|f| f.index.index().saturating_add(1))
                .max()
                .unwrap_or(0);
            let _ = con;
            let subs = by_index(fields, n.max(fields.len()), picks, pool, strs);
            pool.push_constructor(Ctor::Single, subs)
        }
        PatKind::Variant {
            con,
            variant,
            fields,
        } => {
            let total = fields
                .iter()
                .map(|f| f.index.index().saturating_add(1))
                .max()
                .unwrap_or(0);
            let subs = by_index(fields, total, picks, pool, strs);
            pool.push_constructor(
                Ctor::Variant {
                    type_id: con.index() as u32,
                    variant_id: variant.index() as u32,
                },
                subs,
            )
        }
        PatKind::Array { elems, rest, .. } => {
            strs.has_array = true;
            let subs: Vec<PatternId> = elems
                .iter()
                .map(|sub| lower_picking(sub, picks, pool, strs))
                .collect();
            let ctor = if rest.is_open() {
                strs.has_array_rest = true;
                Ctor::ArrayRest(subs.len())
            } else {
                Ctor::Array(subs.len())
            };
            pool.push_constructor(ctor, subs)
        }
        PatKind::Or(alts) => match picks
            .iter()
            .find(|(at, _)| std::ptr::eq(*at, p))
            .and_then(|&(_, i)| alts.get(i))
        {
            Some(alt) => lower_picking(alt, picks, pool, strs),
            None => {
                let lowered = alts
                    .iter()
                    .map(|alt| lower_picking(alt, picks, pool, strs))
                    .collect();
                pool.push_or(lowered)
            }
        },
    }
}

/// The first `total` fields in declaration order, each the pattern written
/// for it — the last one, where a field is written twice — or a wildcard.
fn by_index(
    fields: &[typed::FieldPat],
    total: usize,
    picks: &[Pick<'_>],
    pool: &mut PatternPool,
    strs: &mut StrIds,
) -> Vec<PatternId> {
    (0..total)
        .map(|i| {
            fields
                .iter()
                .rfind(|f| f.index.index() == i)
                .map_or(PatternId::WILDCARD, |f| {
                    lower_picking(&f.pattern, picks, pool, strs)
                })
        })
        .collect()
}

/// The constructors a row's head can start with. An or-pattern contributes
/// every constructor any of its alternatives does, so that a column covered by
/// `true | false` counts as complete.
fn collect_head_ctors(pool: &PatternPool, p: PatternId, out: &mut HashSet<Ctor>) {
    match pool.node(p) {
        PatternNode::Wildcard => {}
        PatternNode::Constructor { constructor, .. } => {
            if !out.contains(constructor) {
                out.insert(*constructor);
            }
        }
        PatternNode::Or(alts) => {
            for &a in alts {
                collect_head_ctors(pool, a, out);
            }
        }
    }
}

/// Past this many rows a matrix carries a head-constructor index. Below it the
/// scan the index replaces is faster than building one, and almost every
/// `match` in real source is a handful of arms.
const INDEX_THRESHOLD: usize = 16;

/// The pattern matrix the usefulness algorithm works over.
#[derive(Default)]
struct Matrix {
    rows: Rows,
    index: Option<Index>,
    memo: Option<Box<Memo>>,
}

/// [`Matrix::memo`]: each constructor's rows seen and specialization.
type Memo = std::cell::RefCell<HashMap<Ctor, (usize, Matrix)>>;

#[derive(Default)]
struct Index {
    /// Rows headed by each constructor.
    by_ctor: HashMap<Ctor, Bucket>,
    /// Rows headed by a wildcard or an or-pattern. Every specialization
    /// visits these, and they are the whole default matrix.
    open: Bucket,
    /// Every constructor any row's head can start with.
    heads: HashSet<Ctor>,
}

/// Some of a matrix's rows, copied, each with its number there, ascending.
#[derive(Default)]
struct Bucket {
    numbers: Vec<usize>,
    rows: Rows,
}

impl Bucket {
    /// The rows numbered `from` on.
    fn from(&self, from: usize) -> impl Iterator<Item = (usize, (PatternId, &[PatternId]))> {
        let skip = self.numbers.partition_point(|&r| r < from);
        self.numbers
            .iter()
            .copied()
            .zip(self.rows.iter())
            .skip(skip)
    }
}

impl Index {
    /// Files row `at` under its head.
    fn add(&mut self, pool: &PatternPool, at: usize, head: PatternId, tail: &[PatternId]) {
        let bucket = match pool.node(head) {
            PatternNode::Wildcard | PatternNode::Or(_) => &mut self.open,
            PatternNode::Constructor { constructor, .. } => {
                self.by_ctor.entry(*constructor).or_default()
            }
        };
        bucket.numbers.push(at);
        bucket.rows.push(head, tail.iter().copied());
        collect_head_ctors(pool, head, &mut self.heads);
    }

    /// The rows from `from` on that `specialize` must visit for `ctor`,
    /// ascending. Two sorted lists merged rather than concatenated and sorted,
    /// so this allocates nothing.
    fn rows_for_from<'i>(
        &'i self,
        ctor: &Ctor,
        from: usize,
    ) -> impl Iterator<Item = (PatternId, &'i [PatternId])> {
        let mut a = self
            .by_ctor
            .get(ctor)
            .into_iter()
            .flat_map(move |b| b.from(from))
            .peekable();
        let mut b = self.open.from(from).peekable();
        std::iter::from_fn(move || {
            let first = match (a.peek(), b.peek()) {
                (Some(x), Some(y)) => x.0 <= y.0,
                (x, _) => x.is_some(),
            };
            let next = if first { a.next() } else { b.next() };
            next.map(|(_, row)| row)
        })
    }
}

impl Matrix {
    fn new(pool: &PatternPool, rows: Rows) -> Self {
        let mut m = Matrix {
            rows,
            index: None,
            memo: None,
        };
        if m.rows.len() >= INDEX_THRESHOLD {
            m.build_index(pool);
        }
        m
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Appends a row, keeping the index in step. The reachability loop grows
    /// one matrix arm by arm, so rebuilding the index per arm would put the
    /// square back.
    fn push(&mut self, pool: &PatternPool, head: PatternId, tail: &[PatternId]) {
        let at = self.rows.len();
        self.rows.push(head, tail.iter().copied());
        if let Some(ix) = self.index.as_mut() {
            ix.add(pool, at, head, tail);
        } else if self.rows.len() >= INDEX_THRESHOLD {
            self.build_index(pool);
        }
    }

    /// Appends `rows`, keeping the index in step.
    fn extend(&mut self, pool: &PatternPool, rows: &Rows) {
        for (head, tail) in rows.iter() {
            self.push(pool, head, tail);
        }
        self.rows.bare = self.rows.bare.saturating_add(rows.bare);
    }

    fn build_index(&mut self, pool: &PatternPool) {
        let mut ix = Index::default();
        for (at, (head, tail)) in self.rows.iter().enumerate() {
            ix.add(pool, at, head, tail);
        }
        self.index = Some(ix);
    }

    /// Whether the first column mentions `c`. Below the index threshold a scan
    /// of the heads beats building the set the index holds.
    fn mentions(&self, pool: &PatternPool, c: &Ctor) -> bool {
        match self.index.as_ref() {
            Some(ix) => ix.heads.contains(c),
            None => self
                .rows
                .heads
                .iter()
                .any(|&head| kernel::head_mentions(pool, head, *c)),
        }
    }
}

/// A specialization: built for the asking, or kept by the matrix it came from.
enum Specialized<'m> {
    Owned(Matrix),
    Kept(std::cell::RefMut<'m, Matrix>),
}

impl std::ops::Deref for Specialized<'_> {
    type Target = Matrix;

    fn deref(&self) -> &Matrix {
        match self {
            Specialized::Owned(m) => m,
            Specialized::Kept(m) => m,
        }
    }
}

struct Ctx<'a> {
    tables: &'a crate::compiler::semantics::types::Tables,
    pool: &'a PatternPool,
    /// The largest array length the match distinguishes.
    limit: usize,
    /// Whether `useful` builds the witness it answers with. Only the
    /// exhaustiveness question names one; reachability asks only whether
    /// there is one, and building it cost a copy of a type per constructor on
    /// the way back up from every live arm.
    witnesses: bool,
}

impl<'a> Ctx<'a> {
    /// The complete set of constructors for a type, or `None` when the type
    /// has too many to enumerate.
    fn all_ctors(&self, ty: &Ty) -> Option<Vec<Ctor>> {
        all_ctors_for(self.tables, ty, self.limit)
    }

    /// Rows of the matrix whose first pattern is `ctor`, with that pattern's
    /// sub-patterns spliced in.
    fn specialize<'m>(&self, matrix: &'m Matrix, ctor: &Ctor, arity: usize) -> Specialized<'m> {
        let Some(memo) = &matrix.memo else {
            let mut out = Rows::default();
            self.specialize_from(matrix, ctor, arity, 0, &mut out);
            return Specialized::Owned(Matrix::new(self.pool, out));
        };
        Specialized::Kept(std::cell::RefMut::map(memo.borrow_mut(), |memo| {
            let (seen, known) = memo.entry(*ctor).or_default();
            if *seen < matrix.rows.len() {
                let mut out = Rows::default();
                self.specialize_from(matrix, ctor, arity, *seen, &mut out);
                known.extend(self.pool, &out);
                *seen = matrix.rows.len();
            }
            known
        }))
    }

    /// [`Ctx::specialize`]'s rows from row `from` of `matrix` on, into `out`.
    fn specialize_from(
        &self,
        matrix: &Matrix,
        ctor: &Ctor,
        arity: usize,
        from: usize,
        out: &mut Rows,
    ) {
        match matrix.index.as_ref() {
            Some(ix) => {
                for (head, tail) in ix.rows_for_from(ctor, from) {
                    self.specialize_row(head, tail, ctor, arity, out);
                }
            }
            None => {
                for (head, tail) in matrix.rows.iter().skip(from) {
                    self.specialize_row(head, tail, ctor, arity, out);
                }
            }
        }
    }

    fn specialize_row(
        &self,
        head: PatternId,
        rest: &[PatternId],
        ctor: &Ctor,
        arity: usize,
        out: &mut Rows,
    ) {
        crate::profile::work(crate::profile::Work::ExhaustivenessRowsSpecialized, 1);
        match self.pool.node(head) {
            PatternNode::Wildcard => out.push_cells(
                std::iter::repeat_n(PatternId::WILDCARD, arity).chain(rest.iter().copied()),
            ),
            PatternNode::Constructor {
                constructor,
                subpatterns,
            } if constructor == ctor => out.push_cells(
                subpatterns
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(PatternId::WILDCARD))
                    .take(arity)
                    .chain(rest.iter().copied()),
            ),
            PatternNode::Or(alts) => {
                for &alt in alts {
                    self.specialize_row(alt, rest, ctor, arity, out);
                }
            }
            PatternNode::Constructor { .. } => {}
        }
    }

    /// Rows whose first pattern is a wildcard, with that column dropped.
    fn default_matrix(&self, matrix: &Matrix) -> Matrix {
        let mut out = Rows::default();
        match matrix.index.as_ref() {
            Some(ix) => {
                for (head, tail) in ix.open.rows.iter() {
                    self.default_row(head, tail, &mut out);
                }
            }
            None => {
                for (head, tail) in matrix.rows.iter() {
                    self.default_row(head, tail, &mut out);
                }
            }
        }
        Matrix::new(self.pool, out)
    }

    fn default_row(&self, head: PatternId, rest: &[PatternId], out: &mut Rows) {
        match self.pool.node(head) {
            PatternNode::Wildcard => out.push_cells(rest.iter().copied()),
            PatternNode::Or(alts) => {
                for &alt in alts {
                    self.default_row(alt, rest, out);
                }
            }
            PatternNode::Constructor { .. } => {}
        }
    }

    /// Whether `v` matches a value the matrix does not. Returns a witness when
    /// it does, so a diagnostic can name the missing case — when `witnesses`
    /// is on; otherwise the answer is only whether there is one.
    fn useful(&self, matrix: &Matrix, v: &[PatternId], types: &[Ty]) -> Option<Vec<Witness>> {
        let Some((&head, tail)) = v.split_first() else {
            return matrix.is_empty().then(Vec::new);
        };
        let (head_ty, rest_types): (&Ty, &[Ty]) = match types.split_first() {
            Some((t, rest)) => (t, rest),
            None => (&UNTYPED, &[]),
        };

        match self.pool.node(head) {
            PatternNode::Or(alts) => alts.iter().find_map(|&alt| {
                let mut next = Vec::with_capacity(v.len());
                next.push(alt);
                next.extend_from_slice(tail);
                self.useful(matrix, &next, types)
            }),
            PatternNode::Constructor {
                constructor,
                subpatterns,
            } => {
                let arity = ctor_arity(*constructor, self.tables, head_ty);
                let specialized = self.specialize(matrix, constructor, arity);
                let mut next: Row = subpatterns
                    .iter()
                    .copied()
                    .chain(std::iter::repeat(PatternId::WILDCARD))
                    .take(arity)
                    .collect();
                next.extend_from_slice(tail);
                let next_types = self.column_types(*constructor, head_ty, rest_types);
                self.useful(&specialized, &next, &next_types)
                    .map(|w| self.wrap(*constructor, head_ty, arity, w))
            }
            PatternNode::Wildcard => match self.all_ctors(head_ty) {
                Some(all) if all.iter().all(|c| matrix.mentions(self.pool, c)) => {
                    for c in all {
                        let arity = ctor_arity(c, self.tables, head_ty);
                        let specialized = self.specialize(matrix, &c, arity);
                        let mut next: Row = vec![PatternId::WILDCARD; arity];
                        next.extend_from_slice(tail);
                        let next_types = self.column_types(c, head_ty, rest_types);
                        if let Some(w) = self.useful(&specialized, &next, &next_types) {
                            return Some(self.wrap(c, head_ty, arity, w));
                        }
                    }
                    None
                }
                all_ctors => {
                    let default = self.default_matrix(matrix);
                    self.useful(&default, tail, rest_types).map(|w| {
                        if !self.witnesses {
                            return w;
                        }
                        let missing = all_ctors
                            .and_then(|all| {
                                all.into_iter().find(|c| !matrix.mentions(self.pool, c))
                            })
                            .map(|c| {
                                let arity = ctor_arity(c, self.tables, head_ty);
                                Witness::Ctor(c, *head_ty, vec![Witness::Wild; arity])
                            })
                            .unwrap_or(Witness::Wild);
                        let mut out = vec![missing];
                        out.extend(w);
                        out
                    })
                }
            },
        }
    }

    /// The column types after `c` is peeled off a column of type `head_ty`:
    /// its fields' types, then the rest of the columns' as they were.
    fn column_types(&self, c: Ctor, head_ty: &Ty, rest_types: &[Ty]) -> Vec<Ty> {
        let arity = ctor_arity(c, self.tables, head_ty);
        let mut out = Vec::with_capacity(arity.saturating_add(rest_types.len()));
        ctor_field_types_into(c, self.tables, head_ty, &mut out);
        out.extend_from_slice(rest_types);
        out
    }

    /// A witness for the specialized matrix, put back under the constructor
    /// it was specialized by: the first `arity` values are that constructor's
    /// fields, and the rest are the columns after it.
    fn wrap(&self, c: Ctor, head_ty: &Ty, arity: usize, mut w: Vec<Witness>) -> Vec<Witness> {
        if !self.witnesses {
            return w;
        }
        let rest = w.split_off(arity.min(w.len()));
        let mut out = Vec::with_capacity(rest.len().saturating_add(1));
        out.push(Witness::Ctor(c, *head_ty, w));
        out.extend(rest);
        out
    }

    /// Which row of `covering` first made `alt` useless — the last row of the
    /// shortest prefix that already covers it — with the span of the
    /// alternative that put it there. `None` while `alt` is still useful.
    ///
    /// Coverage only grows as rows are added, so "is this still useful against
    /// the first *k* rows" is monotone in `k` and the boundary is found by
    /// bisection: `log₂(k)` usefulness runs rather than `k`. It is on the
    /// error path either way, and it is what lets the diagnostic point at the
    /// pattern that subsumes this one instead of waving at everything above.
    fn covered_by(
        &self,
        covering: &Covering,
        alt: &[PatternId],
        types: &[Ty],
    ) -> Option<(usize, Span)> {
        // Nothing above it, so nothing covers it.
        let (&last, earlier) = covering.origin.split_last()?;
        let is_live = |matrix: &Matrix, pat: PatternId| -> bool {
            self.useful(matrix, &[pat], types).is_some()
        };
        if alt.iter().any(|&r| is_live(&covering.matrix, r)) {
            return None;
        }
        let live = |k: usize| {
            let prefix = Matrix::new(self.pool, covering.matrix.rows.prefix(k));
            alt.iter().any(|&r| is_live(&prefix, r))
        };
        // Every row but the last, which covers it if none of these does.
        let earlier: Vec<(usize, Span)> = earlier.iter().copied().enumerate().collect();
        let p = earlier.partition_point(|&(row, _)| live(row.saturating_add(1)));
        Some(earlier.get(p).copied().unwrap_or((earlier.len(), last)))
    }

    /// Each alternative of an alternation nested in `top`, at any depth, that
    /// no value reaches, with what covers it: the rows of `cover`, or an
    /// earlier alternative of the same alternation. The question is `top` with
    /// the alternation narrowed to one alternative, so in
    /// `[_, ..] => a, [1 | 2] | [] => b` the `[1 | 2]` is dead. Only a live
    /// alternative is looked inside: one mistake is one error.
    fn nested_dead<'t>(
        tables: &crate::compiler::semantics::types::Tables,
        limit: usize,
        cover: &Covering,
        top: &'t Pattern,
        node: &'t Pattern,
        types: &[Ty],
        scan: &mut DeadScan<'t, '_>,
    ) {
        let PatKind::Or(alts) = &node.kind else {
            match &node.kind {
                PatKind::Bind { sub: Some(s), .. } => {
                    Self::nested_dead(tables, limit, cover, top, s, types, scan);
                }
                PatKind::Tuple(ps) | PatKind::Array { elems: ps, .. } => {
                    for sub in ps {
                        Self::nested_dead(tables, limit, cover, top, sub, types, scan);
                    }
                }
                PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
                    for f in fields {
                        Self::nested_dead(tables, limit, cover, top, &f.pattern, types, scan);
                    }
                }
                _ => {}
            }
            return;
        };
        let rows: Vec<Vec<PatternId>> = (0..alts.len())
            .map(|i| {
                scan.picks.push((node, i));
                let lowered = lower_picking(top, &scan.picks, scan.pool, scan.strs);
                let expanded = match scan.strs.has_array_rest {
                    true => kernel::expand_lengths(scan.pool, lowered, limit),
                    false => lowered,
                };
                let mut out = Vec::with_capacity(1);
                kernel::expand_top_disjuncts(scan.pool, expanded, &mut out);
                scan.picks.pop();
                out
            })
            .collect();
        let mut sib = cover.copy(scan.pool);
        for (i, (alt, owned)) in alts.iter().zip(&rows).enumerate() {
            let ctx = Ctx {
                tables,
                pool: scan.pool,
                limit,
                witnesses: false,
            };
            match ctx.covered_by(&sib, owned, types) {
                Some(culprit) => scan.dead.push((alt.span, culprit)),
                None => {
                    scan.picks.push((node, i));
                    Self::nested_dead(tables, limit, &sib, top, alt, types, scan);
                    scan.picks.pop();
                }
            }
            for &r in owned {
                sib.push(scan.pool, r, alt.span);
            }
        }
    }
}

struct DeadScan<'t, 's> {
    picks: Vec<Pick<'t>>,
    pool: &'s mut PatternPool,
    strs: &'s mut StrIds,
    dead: Vec<(Span, (usize, Span))>,
}

/// The rows the reachability loop has seen, each with the span of the
/// alternative that put it there, so that a dead alternative can be shown the
/// pattern that subsumes it rather than told to go and find it.
struct Covering {
    matrix: Matrix,
    origin: Vec<Span>,
}

impl Covering {
    /// Appends the one-column row `p`.
    fn push(&mut self, pool: &PatternPool, p: PatternId, at: Span) {
        self.matrix.push(pool, p, &[]);
        self.origin.push(at);
    }

    /// The same rows, for an arm whose own rows must not outlast it.
    fn copy(&self, pool: &PatternPool) -> Covering {
        Covering {
            matrix: Matrix::new(pool, self.matrix.rows.clone()),
            origin: self.origin.clone(),
        }
    }
}

/// The alternatives of an arm's pattern, left to right, each with the span the
/// diagnostic points at.
///
/// A pattern with no `|` at its top is one alternative — and its span is its
/// own rather than the arm's, because the caller only reaches for it when some
/// *other* alternative of the same arm is alive. A wholly dead arm is reported
/// against `Arm::span`, as it always was.
///
/// The recursion is through `Or` alone, and it is a recursion because
/// parentheses can nest one: the parser reads a run of `|` as a single node, so
/// the only way to get an `Or` inside an `Or` is to write `a | (b | c)`, and
/// that is three alternatives rather than two.
///
/// An alternation *inside a constructor* — `.Some(a | b)` — is not an
/// alternative of the arm. It stays where it is, counting toward coverage
/// where `specialize` distributes it, and [`Ctx::nested_dead`] asks about each
/// of its alternatives once the arm's own alternative is known to be live.
fn alternatives_of<'a>(p: &'a Pattern, out: &mut Vec<&'a Pattern>) {
    match &p.kind {
        PatKind::Or(alts) => {
            for a in alts {
                alternatives_of(a, out);
            }
        }
        _ => out.push(p),
    }
}

/// Whether a match is the common shape, and has nothing to report: arms of
/// distinct variants or literals that bind at most names, then at most one
/// catch-all, covering the scrutinee. Every arm of that shape is reachable, so
/// the matrix below would say nothing. Any other match, including every one it
/// would report on, goes the long way.
fn plainly_covered(
    tables: &crate::compiler::semantics::types::Tables,
    scrutinee: &Ty,
    arms: &[typed::Arm],
) -> bool {
    #[derive(PartialEq, Eq, Hash)]
    enum Key<'a> {
        Variant(VariantId),
        Bool(bool),
        Int(u128, bool),
        Float(u64),
        Str(&'a str),
        Char(char),
    }
    #[derive(Clone, Copy, PartialEq)]
    enum Of {
        Enum(TyConId),
        Bool,
        Literal,
    }
    fn names_only(p: &Pattern) -> bool {
        match &p.kind {
            PatKind::Wild | PatKind::Bind { sub: None, .. } => true,
            PatKind::Bind { sub: Some(s), .. } => names_only(s),
            _ => false,
        }
    }
    // `None` is a catch-all; anything that is neither is the long way.
    fn head(p: &Pattern, of: Of) -> Option<Option<Key<'_>>> {
        let key = match (&p.kind, of) {
            (PatKind::Wild | PatKind::Bind { sub: None, .. }, _) => return Some(None),
            (PatKind::Bind { sub: Some(s), .. }, _) => return head(s, of),
            (
                PatKind::Variant {
                    con,
                    variant,
                    fields,
                },
                Of::Enum(e),
            ) if *con == e && fields.iter().all(|f| names_only(&f.pattern)) => {
                Key::Variant(*variant)
            }
            (PatKind::Bool(b), Of::Bool) => Key::Bool(*b),
            (PatKind::Int(v, neg), Of::Literal) => Key::Int(v.get(), *neg),
            // As `lower` keys it: `+0.0 == -0.0`.
            (PatKind::Float(v), Of::Literal) => Key::Float((v + 0.0).to_bits()),
            (PatKind::Str(s), Of::Literal) => Key::Str(s),
            (PatKind::Char(c), Of::Literal) => Key::Char(*c),
            _ => return None,
        };
        Some(Some(key))
    }

    let TyKind::Con(con, _) = scrutinee.kind() else {
        return false;
    };
    let (of, finite) = match &tables.tycon(*con).def {
        TyDef::Enum { variants } => (Of::Enum(*con), Some(variants.len())),
        TyDef::Prim(Prim::Bool) => (Of::Bool, Some(2)),
        TyDef::Prim(_) => (Of::Literal, None),
        TyDef::Struct { .. } => return false,
    };
    if let Some(variant_count) = finite {
        const STACK_CAP: usize = 8;
        let mut stack = [None; STACK_CAP];
        let mut heap: Vec<Option<usize>> = Vec::new();
        let tags: &mut [Option<usize>] = match stack.get_mut(..arms.len()) {
            Some(slice) => slice,
            None => {
                heap.resize(arms.len(), None);
                &mut heap
            }
        };
        for (slot, arm) in tags.iter_mut().zip(arms) {
            if arm.guard.is_some() {
                return false;
            }
            match head(&arm.pattern, of) {
                None => return false,
                Some(None) => *slot = None,
                Some(Some(Key::Variant(v))) => *slot = Some(v.index()),
                Some(Some(Key::Bool(b))) => *slot = Some(usize::from(b)),
                Some(Some(_)) => return false,
            }
        }
        return kernel::plainly_covered_finite(variant_count, tags);
    }
    let mut seen: HashSet<Key<'_>> = HashSet::default();
    let mut caught = false;
    for arm in arms {
        if caught | arm.guard.is_some() {
            return false;
        }
        match head(&arm.pattern, of) {
            None => return false,
            Some(None) => caught = true,
            Some(Some(key)) => {
                if !seen.insert(key) {
                    return false;
                }
            }
        }
    }
    caught
}

/// Whether any part of this pattern is one the checker could not build.
///
/// `PatKind::Error` lowers to a wildcard, and a wildcard covers everything
/// after it — so on a file that already has an error, every alternative to the
/// right of the broken one looks dead. That is the cascade `Ty::Error` exists
/// to prevent, and the answer here is the same one: ask the finer question only
/// of a `match` the checker understood.
fn has_error(p: &Pattern) -> bool {
    match &p.kind {
        PatKind::Error => true,
        PatKind::Bind { sub, .. } => sub.as_ref().is_some_and(|s| has_error(s)),
        PatKind::Tuple(ps) => ps.iter().any(has_error),
        PatKind::Struct { fields, .. } | PatKind::Variant { fields, .. } => {
            fields.iter().any(|f| has_error(&f.pattern))
        }
        PatKind::Array { elems, .. } => elems.iter().any(has_error),
        PatKind::Or(alts) => alts.iter().any(has_error),
        _ => false,
    }
}

/// A value the match does not cover, rendered into the diagnostic.
#[derive(Clone, Debug)]
enum Witness {
    Wild,
    Ctor(Ctor, Ty, Vec<Witness>),
}

/// Whether a missing case holds a field whose type has an error in it, as a
/// variant holding an enum refused for having no variants does. That error is
/// already reported, and the case may well be one nobody means to have.
fn holds_error(tables: &crate::compiler::semantics::types::Tables, w: &Witness) -> bool {
    let Witness::Ctor(c, ty, subs) = w else {
        return false;
    };
    let mut fields = Vec::new();
    ctor_field_types_into(*c, tables, ty, &mut fields);
    fields.iter().any(|f| f.has_error()) || subs.iter().any(|s| holds_error(tables, s))
}

fn render(tables: &crate::compiler::semantics::types::Tables, w: &Witness) -> String {
    match w {
        Witness::Wild => "_".into(),
        Witness::Ctor(c, ty, subs) => match *c {
            Ctor::Variant { variant_id, .. } => match ty.kind() {
                TyKind::Con(con, _) => {
                    let variant = tables
                        .tycon(*con)
                        .variant(VariantId::declared(variant_id as usize));
                    if subs.is_empty() {
                        format!(".{}", variant.name)
                    } else if variant.record {
                        let fields: Vec<String> = variant
                            .fields
                            .iter()
                            .zip(subs)
                            .map(|(f, s)| format!("{}: {}", f.name, render(tables, s)))
                            .collect();
                        format!(".{} {{ {} }}", variant.name, fields.join(", "))
                    } else {
                        let parts: Vec<String> = subs.iter().map(|s| render(tables, s)).collect();
                        format!(".{}({})", variant.name, parts.join(", "))
                    }
                }
                _ => "_".into(),
            },
            Ctor::Boolean(b) => b.to_string(),
            Ctor::Single => match ty.kind() {
                TyKind::Tuple(_) => {
                    let parts: Vec<String> = subs.iter().map(|s| render(tables, s)).collect();
                    format!("({})", parts.join(", "))
                }
                TyKind::Con(con, _) => {
                    let name = &tables.tycon(*con).name;
                    if subs.is_empty() {
                        name.clone()
                    } else {
                        let fields = tables.tycon(*con).fields();
                        let record = matches!(
                            tables.tycon(*con).def,
                            TyDef::Struct {
                                form: StructForm::Record,
                                ..
                            }
                        );
                        if record {
                            let parts: Vec<String> = fields
                                .iter()
                                .zip(subs)
                                .map(|(f, s)| format!("{}: {}", f.name, render(tables, s)))
                                .collect();
                            format!("{name} {{ {} }}", parts.join(", "))
                        } else {
                            let parts: Vec<String> =
                                subs.iter().map(|s| render(tables, s)).collect();
                            format!("{name}({})", parts.join(", "))
                        }
                    }
                }
                _ => "()".into(),
            },
            Ctor::Array(n) | Ctor::ArrayRest(n) => {
                let parts: Vec<String> = subs.iter().map(|s| render(tables, s)).collect();
                let _ = n;
                format!("[{}]", parts.join(", "))
            }
            Ctor::Literal(_) => "_".into(),
        },
    }
}

pub fn check(inf: &mut Infer<'_, '_>, scrutinee: &Ty, arms: &[typed::Arm], span: Span) {
    // A type with an error in it already has its diagnostic, and what it
    // would be is anybody's guess.
    if scrutinee.has_error() || plainly_covered(&inf.c.tables, scrutinee, arms) {
        return;
    }
    let mut pool = PatternPool::new();
    pool.nodes.reserve(arms.len().saturating_mul(2));
    let mut strs = StrIds::default();
    let typed_alternatives: Vec<Vec<&Pattern>> = arms
        .iter()
        .map(|a| {
            let mut out = Vec::new();
            alternatives_of(&a.pattern, &mut out);
            out
        })
        .collect();
    let alternatives: Vec<Vec<(Span, PatternId)>> = typed_alternatives
        .iter()
        .map(|alts| {
            alts.iter()
                .map(|p| (p.span, lower(p, &mut pool, &mut strs)))
                .collect()
        })
        .collect();
    let limit = match strs.has_array {
        true => alternatives
            .iter()
            .flatten()
            .map(|&(_, p)| kernel::length_limit(&pool, p))
            .max()
            .unwrap_or(0)
            .saturating_add(1),
        false => 1,
    };
    let has_array_rest = strs.has_array_rest;
    let alternatives: Vec<Vec<(Span, Vec<PatternId>)>> = alternatives
        .into_iter()
        .map(|alts| {
            alts.into_iter()
                .map(|(at, low)| {
                    let expanded = match has_array_rest {
                        true => kernel::expand_lengths(&mut pool, low, limit),
                        false => low,
                    };
                    let mut rows = Vec::with_capacity(1);
                    kernel::expand_top_disjuncts(&pool, expanded, &mut rows);
                    (at, rows)
                })
                .collect()
        })
        .collect();
    let types = [*scrutinee];
    let recovered = arms.iter().any(|a| has_error(&a.pattern));

    // Arms are tried in order and the first matching arm wins, so an arm is
    // unreachable when the arms before it already cover it. A guarded arm
    // covers nothing, because its guard may fail.
    let mut covering = Covering {
        matrix: Matrix {
            memo: Some(Default::default()),
            ..Matrix::default()
        },
        origin: Vec::new(),
    };
    let mut reported = Vec::new();
    for ((arm, alts), typed_alts) in arms.iter().zip(&alternatives).zip(&typed_alternatives) {
        let base = covering.origin.len();
        let mut alive = false;
        let mut scan = DeadScan {
            picks: Vec::new(),
            pool: &mut pool,
            strs: &mut strs,
            dead: Vec::new(),
        };
        let hold = arm.guard.is_none() || alts.len() > 1;
        let mut held = (arm.guard.is_some() && hold).then(|| covering.copy(scan.pool));
        for ((at, owned), typed) in alts.iter().zip(typed_alts) {
            let cover = held.as_mut().unwrap_or(&mut covering);
            let ctx = Ctx {
                tables: &inf.c.tables,
                pool: scan.pool,
                limit,
                witnesses: false,
            };
            match ctx.covered_by(cover, owned, &types) {
                None => {
                    alive = true;
                    if !recovered {
                        Ctx::nested_dead(
                            &inf.c.tables,
                            limit,
                            cover,
                            typed,
                            typed,
                            &types,
                            &mut scan,
                        );
                    }
                }
                Some(culprit) => scan.dead.push((*at, culprit)),
            }
            // Even a dead alternative goes in — it adds no coverage, and
            // leaving it out would make the next one's "before" a lie.
            if hold {
                for &r in owned {
                    cover.push(scan.pool, r, *at);
                }
            }
        }
        let dead = scan.dead;
        // On a `match` that did not parse whole, every arm below the broken
        // one looks dead, because a pattern the checker could not build
        // covers everything after it. So reachability is asked only of a
        // `match` the checker understood.
        // Every alternative dead is the arm dead, reported once for the arm,
        // at the latest row it needed.
        let latest = dead
            .iter()
            .map(|&(_, culprit)| culprit)
            .max_by_key(|&(row, _)| row);
        if recovered {
            // Nothing to report: see above.
        } else if let (false, Some((_, span))) = (alive, latest) {
            reported.push(
                Diagnostic::templated("unreachable-arm", arm.span)
                    .with_secondary_span(span, "already covered here"),
            );
        } else {
            for (at, (culprit, span)) in dead {
                let why = if culprit >= base {
                    "an earlier alternative of this arm already covers everything it matches"
                } else {
                    "an arm above already covers everything it matches"
                };
                reported.push(
                    Diagnostic::templated("unreachable-alternative", at)
                        .with_bind("why", why)
                        .with_secondary_span(span, "already covered here"),
                );
            }
        }
    }
    for d in reported {
        inf.c.diags.push(d);
    }

    // Decide exhaustiveness through the Hax-verified kernel when the matrix is small.
    if covering.matrix.index.is_none() {
        match covering.matrix.rows.heads.contains(&PatternId::WILDCARD) {
            true => return,
            false => {
                let model = SemanticsModel(&inf.c.tables);
                if kernel::is_exhaustive(
                    &model,
                    &pool,
                    limit,
                    *scrutinee,
                    &covering.matrix.rows.heads,
                ) {
                    return;
                }
            }
        }
    }

    // A non-exhaustive match is a compile error that names a missing case.
    let ctx = Ctx {
        tables: &inf.c.tables,
        pool: &pool,
        limit,
        witnesses: true,
    };
    if let Some(witness) = ctx.useful(&covering.matrix, &[PatternId::WILDCARD], &types) {
        if witness.iter().any(|w| holds_error(&inf.c.tables, w)) {
            return;
        }
        let shown = witness
            .first()
            .map(|w| render(&inf.c.tables, w))
            .unwrap_or_else(|| "_".into());
        let mut d =
            Diagnostic::templated("match-not-exhaustive", span).with_bind("witness", shown.clone());
        if ctx.all_ctors(scrutinee).is_none() {
            d = d
                .with_note("exhaustiveness is not attempted over integer or string ranges")
                .with_fix("add a `_` arm");
        } else {
            d = d
                .with_note("every `match` must cover its scrutinee's type")
                .with_fix(format!(
                    "add an arm for `{shown}`, or a `_` arm for everything left"
                ));
        }
        inf.c.diags.push(d);
    }
}
