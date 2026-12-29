//! Verified pure core of Buri's match exhaustiveness and usefulness checker.
//!
//! All data structures are flat (arena-indexed by [`PatternId`]) so pattern
//! handles are `Copy` and extract cleanly through Hax/Aeneas to Lean 4 without
//! nested-inductive types or deep cloning.

/// Deterministic literal key for pattern constructors.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum LiteralKey {
    /// 128-bit unsigned magnitude split into `(low, high)` plus sign flag.
    IntVal { low: u64, high: u64, negative: bool },
    /// Canonical IEEE-754 bits (`+0.0` and `-0.0` normalized to `+0.0`).
    FloatVal(u64),
    /// Deterministic per-match string literal identifier.
    StrVal(u32),
    /// Unicode scalar value (`char as u32`).
    CharVal(u32),
}

/// Pattern head constructor in Maranget's usefulness algorithm.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum Constructor {
    Variant { type_id: u32, variant_id: u32 },
    Single,
    Boolean(bool),
    Array(usize),
    ArrayRest(usize),
    Literal(LiteralKey),
}

/// Handle to a pattern stored inside a [`PatternPool`].
///
/// Index `0` is always [`PatternNode::Wildcard`].
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub struct PatternId(pub usize);

impl PatternId {
    /// Canonical wildcard pattern handle present in every [`PatternPool`].
    pub const WILDCARD: Self = Self(0);
}

/// One node in a flat pattern arena.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum PatternNode {
    Wildcard,
    Constructor {
        constructor: Constructor,
        subpatterns: Vec<PatternId>,
    },
    Or(Vec<PatternId>),
}

const WILDCARD_NODE: PatternNode = PatternNode::Wildcard;

/// Arena owning all pattern nodes for a single match check.
///
/// Node `0` is always [`PatternNode::Wildcard`]. Nodes are appended bottom-up,
/// so every child [`PatternId`] has index strictly smaller than its parent.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct PatternPool {
    pub nodes: Vec<PatternNode>,
}

impl PatternPool {
    /// Creates a pool pre-populated with [`PatternId::WILDCARD`] at index `0`.
    #[inline]
    pub fn new() -> Self {
        Self {
            nodes: vec![PatternNode::Wildcard],
        }
    }

    /// Appends `node` and returns its [`PatternId`].
    #[inline]
    pub fn push(&mut self, node: PatternNode) -> PatternId {
        let index = self.nodes.len();
        self.nodes.push(node);
        PatternId(index)
    }

    /// Appends a constructor node and returns its [`PatternId`].
    #[inline]
    pub fn push_constructor(
        &mut self,
        constructor: Constructor,
        subpatterns: Vec<PatternId>,
    ) -> PatternId {
        self.push(PatternNode::Constructor {
            constructor,
            subpatterns,
        })
    }

    /// Appends an alternation node and returns its [`PatternId`].
    #[inline]
    pub fn push_or(&mut self, alternatives: Vec<PatternId>) -> PatternId {
        self.push(PatternNode::Or(alternatives))
    }

    /// Looks up `id`, falling back to [`PatternNode::Wildcard`] if out of range.
    #[inline]
    pub fn node(&self, id: PatternId) -> &PatternNode {
        self.nodes.get(id.0).unwrap_or(&WILDCARD_NODE)
    }
}

impl Default for PatternPool {
    fn default() -> Self {
        Self::new()
    }
}

/// One non-empty row of a pattern matrix: first column plus remaining columns.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct PatternRow {
    pub head: PatternId,
    pub tail: Vec<PatternId>,
}

/// Pattern matrix used by the pure Maranget usefulness kernel.
///
/// Non-empty rows live in `rows`; zero-column rows are counted in `bare_rows`.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct PatternMatrix {
    pub rows: Vec<PatternRow>,
    pub bare_rows: usize,
}

impl PatternMatrix {
    #[inline]
    pub fn empty() -> Self {
        Self {
            rows: Vec::new(),
            bare_rows: 0,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() & (self.bare_rows == 0)
    }

    fn push_patterns(&mut self, patterns: Vec<PatternId>) {
        match patterns.first() {
            None => self.bare_rows = self.bare_rows.saturating_add(1),
            Some(&head) => {
                let tail_slice = patterns.get(1..).unwrap_or(&[]);
                let mut tail_vec: Vec<PatternId> = Vec::with_capacity(tail_slice.len());
                tail_vec.extend_from_slice(tail_slice);
                self.rows.push(PatternRow {
                    head,
                    tail: tail_vec,
                });
            }
        }
    }
}

/// Fast-path coverage check for finite single-constructor matches (enums and `Bool`).
///
/// `variant_count` is the total number of variants (`2` for `Bool`).
/// Each entry in `arms` is `Some(variant_index)` for a plain variant/bool arm
/// (binding only names, unguarded) or `None` for an unguarded wildcard arm.
///
/// Returns `true` iff every arm is reachable (no duplicates, nothing after a
/// wildcard, and a wildcard only if at least one variant was not yet covered)
/// and the arms collectively cover all `0..variant_count` variants.
#[inline]
pub fn plainly_covered_finite(variant_count: usize, arms: &[Option<usize>]) -> bool {
    let mut seen: Vec<bool> = Vec::with_capacity(variant_count);
    let mut init_index: usize = 0;
    while init_index < variant_count {
        seen.push(false);
        init_index = init_index.saturating_add(1);
    }

    let mut seen_count: usize = 0;
    let mut caught = false;
    let mut valid = true;
    let mut arm_index: usize = 0;

    while valid {
        let Some(&arm) = arms.get(arm_index) else {
            break;
        };
        if caught {
            valid = false;
        } else {
            match arm {
                None => {
                    if seen_count >= variant_count {
                        valid = false;
                    } else {
                        caught = true;
                    }
                }
                Some(variant_index) => match seen.get(variant_index) {
                    Some(false) => {
                        #[expect(
                            clippy::single_match,
                            reason = "match avoids an unreachable if-let branch counter after the bounds check above"
                        )]
                        match seen.get_mut(variant_index) {
                            Some(slot) => *slot = true,
                            None => {}
                        }
                        seen_count = seen_count.saturating_add(1);
                    }
                    _ => {
                        valid = false;
                    }
                },
            }
        }
        arm_index = arm_index.saturating_add(1);
    }

    valid && (caught || seen_count == variant_count)
}

/// Largest array length mentioned anywhere in `pattern`.
#[inline]
pub fn length_limit(pool: &PatternPool, pattern: PatternId) -> usize {
    match pool.node(pattern) {
        PatternNode::Wildcard => 0,
        PatternNode::Constructor {
            constructor,
            subpatterns,
        } => {
            let base = match *constructor {
                Constructor::Array(len) | Constructor::ArrayRest(len) => len,
                Constructor::Variant { .. }
                | Constructor::Single
                | Constructor::Boolean(_)
                | Constructor::Literal(_) => 0,
            };
            length_limit_slice(pool, subpatterns, 0, base)
        }
        PatternNode::Or(alternatives) => length_limit_slice(pool, alternatives, 0, 0),
    }
}

fn length_limit_slice(
    pool: &PatternPool,
    patterns: &[PatternId],
    index: usize,
    current_max: usize,
) -> usize {
    match patterns.get(index) {
        None => current_max,
        Some(&pattern) => {
            let item_limit = length_limit(pool, pattern);
            let next_max = if item_limit > current_max {
                item_limit
            } else {
                current_max
            };
            length_limit_slice(pool, patterns, index.saturating_add(1), next_max)
        }
    }
}

/// Rewrites every `ArrayRest(k)` constructor into an alternation of fixed
/// `Array(len)` constructors for `len` in `k..=limit`, padding missing
/// element positions with wildcards.
pub fn expand_lengths(pool: &mut PatternPool, pattern: PatternId, limit: usize) -> PatternId {
    let cloned = pool.node(pattern).clone();
    match cloned {
        PatternNode::Wildcard => PatternId::WILDCARD,
        PatternNode::Or(alternatives) => {
            let mut expanded: Vec<PatternId> = Vec::with_capacity(alternatives.len());
            expand_lengths_slice(pool, &alternatives, 0, limit, &mut expanded);
            pool.push_or(expanded)
        }
        PatternNode::Constructor {
            constructor,
            subpatterns,
        } => {
            let mut expanded_subs: Vec<PatternId> = Vec::with_capacity(subpatterns.len());
            expand_lengths_slice(pool, &subpatterns, 0, limit, &mut expanded_subs);
            match constructor {
                Constructor::ArrayRest(prefix_len) => {
                    let count = limit.saturating_sub(prefix_len).saturating_add(1);
                    let mut alternatives: Vec<PatternId> = Vec::with_capacity(count);
                    let mut step: usize = 0;
                    while step < count {
                        let len = prefix_len.saturating_add(step);
                        let mut padded: Vec<PatternId> = Vec::with_capacity(len);
                        padded.extend_from_slice(&expanded_subs);
                        let missing = len.saturating_sub(padded.len());
                        push_wildcards(&mut padded, missing);
                        alternatives.push(pool.push_constructor(Constructor::Array(len), padded));
                        step = step.saturating_add(1);
                    }
                    pool.push_or(alternatives)
                }
                Constructor::Variant { .. }
                | Constructor::Single
                | Constructor::Boolean(_)
                | Constructor::Array(_)
                | Constructor::Literal(_) => pool.push_constructor(constructor, expanded_subs),
            }
        }
    }
}

fn expand_lengths_slice(
    pool: &mut PatternPool,
    patterns: &[PatternId],
    index: usize,
    limit: usize,
    output: &mut Vec<PatternId>,
) {
    if let Some(&pattern) = patterns.get(index) {
        let expanded = expand_lengths(pool, pattern, limit);
        output.push(expanded);
        expand_lengths_slice(pool, patterns, index.saturating_add(1), limit, output);
    }
}

/// Flattens top-level `PatternNode::Or` alternations into `out`.
#[inline]
pub fn expand_top_disjuncts(pool: &PatternPool, pattern: PatternId, out: &mut Vec<PatternId>) {
    match pool.node(pattern) {
        PatternNode::Or(alternatives) => expand_top_disjuncts_slice(pool, alternatives, 0, out),
        PatternNode::Wildcard | PatternNode::Constructor { .. } => out.push(pattern),
    }
}

fn expand_top_disjuncts_slice(
    pool: &PatternPool,
    alternatives: &[PatternId],
    index: usize,
    out: &mut Vec<PatternId>,
) {
    if let Some(&alternative) = alternatives.get(index) {
        expand_top_disjuncts(pool, alternative, out);
        expand_top_disjuncts_slice(pool, alternatives, index.saturating_add(1), out);
    }
}

/// Reports whether `pattern` mentions `target` at its top level (recursing into `Or`).
#[inline]
pub fn head_mentions(pool: &PatternPool, pattern: PatternId, target: Constructor) -> bool {
    match pool.node(pattern) {
        PatternNode::Wildcard => false,
        PatternNode::Constructor { constructor, .. } => *constructor == target,
        PatternNode::Or(alternatives) => head_mentions_slice(pool, alternatives, 0, target),
    }
}

fn head_mentions_slice(
    pool: &PatternPool,
    alternatives: &[PatternId],
    index: usize,
    target: Constructor,
) -> bool {
    match alternatives.get(index) {
        None => false,
        Some(&alternative) => {
            if head_mentions(pool, alternative, target) {
                true
            } else {
                head_mentions_slice(pool, alternatives, index.saturating_add(1), target)
            }
        }
    }
}

fn push_wildcards(out: &mut Vec<PatternId>, count: usize) {
    let mut index: usize = 0;
    while index < count {
        out.push(PatternId::WILDCARD);
        index = index.saturating_add(1);
    }
}

fn pattern_at_or_wildcard(subpatterns: &[PatternId], index: usize) -> PatternId {
    if let Some(pattern) = subpatterns.get(index) {
        return *pattern;
    }
    PatternId::WILDCARD
}

fn push_padded_subpatterns(out: &mut Vec<PatternId>, subpatterns: &[PatternId], arity: usize) {
    let mut field_index: usize = 0;
    while field_index < arity {
        out.push(pattern_at_or_wildcard(subpatterns, field_index));
        field_index = field_index.saturating_add(1);
    }
}

/// Specializes a single row `(head, tail)` against `target` with `arity` fields.
pub fn specialize_row(
    pool: &PatternPool,
    head: PatternId,
    tail: &[PatternId],
    target: Constructor,
    arity: usize,
    output: &mut PatternMatrix,
) {
    match pool.node(head) {
        PatternNode::Wildcard => {
            let mut row: Vec<PatternId> = Vec::with_capacity(arity.saturating_add(tail.len()));
            push_wildcards(&mut row, arity);
            row.extend_from_slice(tail);
            output.push_patterns(row);
        }
        PatternNode::Constructor {
            constructor,
            subpatterns,
        } => {
            if *constructor == target {
                let mut row: Vec<PatternId> = Vec::with_capacity(arity.saturating_add(tail.len()));
                push_padded_subpatterns(&mut row, subpatterns, arity);
                row.extend_from_slice(tail);
                output.push_patterns(row);
            }
        }
        PatternNode::Or(alternatives) => {
            specialize_row_slice(pool, alternatives, 0, tail, target, arity, output);
        }
    }
}

fn specialize_row_slice(
    pool: &PatternPool,
    alternatives: &[PatternId],
    index: usize,
    tail: &[PatternId],
    target: Constructor,
    arity: usize,
    output: &mut PatternMatrix,
) {
    if let Some(&alternative) = alternatives.get(index) {
        specialize_row(pool, alternative, tail, target, arity, output);
        specialize_row_slice(
            pool,
            alternatives,
            index.saturating_add(1),
            tail,
            target,
            arity,
            output,
        );
    }
}

/// Keeps a row `(head, tail)` in the default matrix when `head` is a wildcard.
pub fn default_row(
    pool: &PatternPool,
    head: PatternId,
    tail: &[PatternId],
    output: &mut PatternMatrix,
) {
    match pool.node(head) {
        PatternNode::Wildcard => {
            let mut row: Vec<PatternId> = Vec::with_capacity(tail.len());
            row.extend_from_slice(tail);
            output.push_patterns(row);
        }
        PatternNode::Or(alternatives) => {
            default_row_slice(pool, alternatives, 0, tail, output);
        }
        PatternNode::Constructor { .. } => {}
    }
}

fn default_row_slice(
    pool: &PatternPool,
    alternatives: &[PatternId],
    index: usize,
    tail: &[PatternId],
    output: &mut PatternMatrix,
) {
    if let Some(&alternative) = alternatives.get(index) {
        default_row(pool, alternative, tail, output);
        default_row_slice(pool, alternatives, index.saturating_add(1), tail, output);
    }
}

/// Builds the specialized matrix for constructor `target` with `arity` fields.
pub fn specialize_matrix(
    pool: &PatternPool,
    matrix: &PatternMatrix,
    target: Constructor,
    arity: usize,
) -> PatternMatrix {
    let mut output = PatternMatrix::empty();
    let mut row_index: usize = 0;
    while let Some(row) = matrix.rows.get(row_index) {
        specialize_row(pool, row.head, &row.tail, target, arity, &mut output);
        row_index = row_index.saturating_add(1);
    }
    output
}

/// Builds the default matrix (rows whose head is a wildcard, column dropped).
pub fn default_matrix(pool: &PatternPool, matrix: &PatternMatrix) -> PatternMatrix {
    let mut output = PatternMatrix::empty();
    let mut row_index: usize = 0;
    while let Some(row) = matrix.rows.get(row_index) {
        default_row(pool, row.head, &row.tail, &mut output);
        row_index = row_index.saturating_add(1);
    }
    output
}

/// Reports whether any row of `matrix` mentions `target` in its first column.
pub fn matrix_mentions(pool: &PatternPool, matrix: &PatternMatrix, target: Constructor) -> bool {
    let mut found = false;
    let mut row_index: usize = 0;
    while !found {
        let Some(row) = matrix.rows.as_slice().get(row_index) else {
            break;
        };
        found = head_mentions(pool, row.head, target);
        row_index = row_index.saturating_add(1);
    }
    found
}

/// Type-signature interface consumed by the pure usefulness algorithm.
pub trait TypeModel {
    type Ty: Copy;

    fn all_constructors(&self, ty: Self::Ty, limit: usize) -> Option<Vec<Constructor>>;
    fn constructor_arity(&self, constructor: Constructor, ty: Self::Ty) -> usize;
    fn field_types(&self, constructor: Constructor, ty: Self::Ty) -> Vec<Self::Ty>;
    fn fallback_type(&self) -> Self::Ty;
}

fn first_type_or_fallback<M: TypeModel>(model: &M, column_types: &[M::Ty]) -> M::Ty {
    match column_types.first() {
        Some(ty) => *ty,
        None => model.fallback_type(),
    }
}

/// Maranget usefulness: reports whether `vector` matches some value not covered by `matrix`.
pub fn is_useful<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    matrix: &PatternMatrix,
    vector: &[PatternId],
    column_types: &[M::Ty],
) -> bool {
    let Some(&head) = vector.first() else {
        return matrix.is_empty();
    };
    let tail = vector.get(1..).unwrap_or(&[]);
    let head_type = first_type_or_fallback(model, column_types);
    let rest_types = column_types.get(1..).unwrap_or(&[]);
    match pool.node(head) {
        PatternNode::Or(alternatives) => is_useful_or(
            model,
            pool,
            limit,
            matrix,
            alternatives,
            0,
            tail,
            column_types,
        ),
        PatternNode::Constructor {
            constructor,
            subpatterns,
        } => is_useful_constructor(
            model,
            pool,
            limit,
            matrix,
            *constructor,
            subpatterns,
            head_type,
            tail,
            rest_types,
        ),
        PatternNode::Wildcard => {
            is_useful_wildcard(model, pool, limit, matrix, head_type, tail, rest_types)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn is_useful_or<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    matrix: &PatternMatrix,
    alternatives: &[PatternId],
    index: usize,
    tail: &[PatternId],
    column_types: &[M::Ty],
) -> bool {
    match alternatives.get(index) {
        None => false,
        Some(&alternative) => {
            let mut next_vector: Vec<PatternId> = Vec::with_capacity(tail.len().saturating_add(1));
            next_vector.push(alternative);
            next_vector.extend_from_slice(tail);
            match is_useful(model, pool, limit, matrix, &next_vector, column_types) {
                true => true,
                false => is_useful_or(
                    model,
                    pool,
                    limit,
                    matrix,
                    alternatives,
                    index.saturating_add(1),
                    tail,
                    column_types,
                ),
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn is_useful_constructor<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    matrix: &PatternMatrix,
    constructor: Constructor,
    subpatterns: &[PatternId],
    head_type: M::Ty,
    tail: &[PatternId],
    rest_types: &[M::Ty],
) -> bool {
    let arity = model.constructor_arity(constructor, head_type);
    let specialized = specialize_matrix(pool, matrix, constructor, arity);
    let mut next_vector: Vec<PatternId> = Vec::with_capacity(arity.saturating_add(tail.len()));
    push_padded_subpatterns(&mut next_vector, subpatterns, arity);
    next_vector.extend_from_slice(tail);
    let mut next_types = model.field_types(constructor, head_type);
    next_types.extend_from_slice(rest_types);
    is_useful(model, pool, limit, &specialized, &next_vector, &next_types)
}

fn is_useful_wildcard<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    matrix: &PatternMatrix,
    head_type: M::Ty,
    tail: &[PatternId],
    rest_types: &[M::Ty],
) -> bool {
    match model.all_constructors(head_type, limit) {
        Some(all_ctors) if all_mentioned(pool, matrix, &all_ctors) => is_useful_all_constructors(
            model, pool, limit, matrix, head_type, tail, rest_types, &all_ctors, 0,
        ),
        _ => {
            let default = default_matrix(pool, matrix);
            is_useful(model, pool, limit, &default, tail, rest_types)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn is_useful_all_constructors<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    matrix: &PatternMatrix,
    head_type: M::Ty,
    tail: &[PatternId],
    rest_types: &[M::Ty],
    all_ctors: &[Constructor],
    ctor_index: usize,
) -> bool {
    match all_ctors.get(ctor_index) {
        None => false,
        Some(&ctor) => {
            let arity = model.constructor_arity(ctor, head_type);
            let specialized = specialize_matrix(pool, matrix, ctor, arity);
            let mut next_vector: Vec<PatternId> =
                Vec::with_capacity(arity.saturating_add(tail.len()));
            push_wildcards(&mut next_vector, arity);
            next_vector.extend_from_slice(tail);
            let mut next_types = model.field_types(ctor, head_type);
            next_types.extend_from_slice(rest_types);
            if is_useful(model, pool, limit, &specialized, &next_vector, &next_types) {
                true
            } else {
                is_useful_all_constructors(
                    model,
                    pool,
                    limit,
                    matrix,
                    head_type,
                    tail,
                    rest_types,
                    all_ctors,
                    ctor_index.saturating_add(1),
                )
            }
        }
    }
}

fn all_mentioned(pool: &PatternPool, matrix: &PatternMatrix, constructors: &[Constructor]) -> bool {
    let mut all_present = true;
    let mut index: usize = 0;
    while all_present {
        let Some(&ctor) = constructors.get(index) else {
            break;
        };
        all_present = matrix_mentions(pool, matrix, ctor);
        index = index.saturating_add(1);
    }
    all_present
}

/// Builds a single-column [`PatternMatrix`] from `arms`.
pub fn single_column_matrix(arms: &[PatternId]) -> PatternMatrix {
    let mut rows: Vec<PatternRow> = Vec::with_capacity(arms.len());
    let mut index: usize = 0;
    while let Some(&arm) = arms.get(index) {
        rows.push(PatternRow {
            head: arm,
            tail: Vec::new(),
        });
        index = index.saturating_add(1);
    }
    PatternMatrix { rows, bare_rows: 0 }
}

/// Reports whether single-column `arms` exhaustively cover `scrutinee_type`.
pub fn is_exhaustive<M: TypeModel>(
    model: &M,
    pool: &PatternPool,
    limit: usize,
    scrutinee_type: M::Ty,
    arms: &[PatternId],
) -> bool {
    let matrix = single_column_matrix(arms);
    !is_useful(
        model,
        pool,
        limit,
        &matrix,
        &[PatternId::WILDCARD],
        &[scrutinee_type],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum TestTy {
        Unit,
        Bool,
        Int,
        Enum3,
        PairBool,
        ListBool,
    }

    struct TestModel;

    impl TypeModel for TestModel {
        type Ty = TestTy;

        fn fallback_type(&self) -> Self::Ty {
            TestTy::Unit
        }

        fn all_constructors(&self, ty: Self::Ty, limit: usize) -> Option<Vec<Constructor>> {
            match ty {
                TestTy::Unit | TestTy::PairBool => Some(vec![Constructor::Single]),
                TestTy::Bool => Some(vec![
                    Constructor::Boolean(true),
                    Constructor::Boolean(false),
                ]),
                TestTy::Int => None,
                TestTy::Enum3 => Some(vec![
                    Constructor::Variant {
                        type_id: 1,
                        variant_id: 0,
                    },
                    Constructor::Variant {
                        type_id: 1,
                        variant_id: 1,
                    },
                    Constructor::Variant {
                        type_id: 1,
                        variant_id: 2,
                    },
                ]),
                TestTy::ListBool => {
                    let mut out = Vec::with_capacity(limit.saturating_add(1));
                    let mut len = 0;
                    while len <= limit {
                        out.push(Constructor::Array(len));
                        len = len.saturating_add(1);
                    }
                    Some(out)
                }
            }
        }

        fn constructor_arity(&self, ctor: Constructor, ty: Self::Ty) -> usize {
            match (ctor, ty) {
                (Constructor::Single, TestTy::PairBool) => 2,
                (Constructor::Array(n) | Constructor::ArrayRest(n), _) => n,
                (Constructor::Variant { variant_id: 2, .. }, _) => 1,
                _ => 0,
            }
        }

        fn field_types(&self, ctor: Constructor, ty: Self::Ty) -> Vec<Self::Ty> {
            match (ctor, ty) {
                (Constructor::Single, TestTy::PairBool) => vec![TestTy::Bool, TestTy::Bool],
                (Constructor::Array(n) | Constructor::ArrayRest(n), TestTy::ListBool) => {
                    vec![TestTy::Bool; n]
                }
                (Constructor::Variant { variant_id: 2, .. }, TestTy::Enum3) => vec![TestTy::Bool],
                _ => Vec::new(),
            }
        }
    }

    #[test]
    fn pool_and_matrix_basics() {
        let mut pool = PatternPool::default();
        assert_eq!(pool.node(PatternId::WILDCARD), &PatternNode::Wildcard);
        assert_eq!(pool.node(PatternId(999)), &PatternNode::Wildcard);

        let true_pat = pool.push_constructor(Constructor::Boolean(true), Vec::new());
        let false_pat = pool.push_constructor(Constructor::Boolean(false), Vec::new());
        let or_pat = pool.push_or(vec![true_pat, false_pat]);
        assert!(matches!(pool.node(or_pat), PatternNode::Or(_)));

        let mut empty_cols = PatternMatrix::empty();
        assert!(empty_cols.is_empty());
        empty_cols.push_patterns(Vec::new());
        assert!(!empty_cols.is_empty());

        let mut one_col = PatternMatrix::empty();
        assert!(one_col.is_empty());
        one_col.push_patterns(vec![true_pat]);
        assert!(!one_col.is_empty());
    }

    #[test]
    fn finite_fast_path_accepts_and_rejects_correctly() {
        assert!(plainly_covered_finite(2, &[Some(0), Some(1)]));
        assert!(plainly_covered_finite(3, &[Some(0), None]));
        assert!(!plainly_covered_finite(3, &[Some(0), Some(1)]));
        assert!(!plainly_covered_finite(2, &[Some(0), Some(0), Some(1)]));
        assert!(!plainly_covered_finite(2, &[Some(0), Some(1), None]));
        assert!(!plainly_covered_finite(2, &[None, Some(0)]));
        assert!(!plainly_covered_finite(2, &[Some(5), None]));
    }

    #[test]
    fn list_length_limit_and_expansion() {
        let mut pool = PatternPool::new();
        let w = PatternId::WILDCARD;
        let t = pool.push_constructor(Constructor::Boolean(true), Vec::new());
        let f = pool.push_constructor(Constructor::Boolean(false), Vec::new());
        let exact_0 = pool.push_constructor(Constructor::Array(0), Vec::new());
        let exact_1 = pool.push_constructor(Constructor::Array(1), vec![t]);
        let at_least_1 = pool.push_constructor(Constructor::ArrayRest(1), vec![f]);
        let tuple_nested = pool.push_constructor(Constructor::Single, vec![exact_1, at_least_1]);
        let or_pat = pool.push_or(vec![w, exact_0, tuple_nested]);

        assert_eq!(length_limit(&pool, w), 0);
        assert_eq!(length_limit(&pool, or_pat), 1);

        let expanded_at_least = expand_lengths(&mut pool, at_least_1, 2);
        assert!(matches!(pool.node(expanded_at_least), PatternNode::Or(_)));
        let expanded_exact = expand_lengths(&mut pool, exact_1, 2);
        assert!(matches!(
            pool.node(expanded_exact),
            PatternNode::Constructor { .. }
        ));
        let expanded_or = expand_lengths(&mut pool, or_pat, 2);
        assert!(matches!(pool.node(expanded_or), PatternNode::Or(_)));
        let expanded_w = expand_lengths(&mut pool, w, 2);
        assert_eq!(expanded_w, w);

        // Exhaustive list match via length expansion: `[]`, `[true, ..]`, `[false, ..]`.
        let list_limit = 2;
        let at_least_t = pool.push_constructor(Constructor::ArrayRest(1), vec![t]);
        let exp_empty = expand_lengths(&mut pool, exact_0, list_limit);
        let exp_t = expand_lengths(&mut pool, at_least_t, list_limit);
        let exp_f = expand_lengths(&mut pool, at_least_1, list_limit);
        assert!(is_exhaustive(
            &TestModel,
            &pool,
            list_limit,
            TestTy::ListBool,
            &[exp_empty, exp_t, exp_f]
        ));
        assert!(!is_exhaustive(
            &TestModel,
            &pool,
            list_limit,
            TestTy::ListBool,
            &[exp_empty, exp_t]
        ));
    }

    #[test]
    fn exhaustiveness_usefulness_and_disjuncts() {
        let mut pool = PatternPool::new();
        let w = PatternId::WILDCARD;
        let t = pool.push_constructor(Constructor::Boolean(true), Vec::new());
        let f = pool.push_constructor(Constructor::Boolean(false), Vec::new());
        let both = pool.push_or(vec![t, f]);
        let nested_or = pool.push_or(vec![both, w]);

        let mut flat = Vec::new();
        expand_top_disjuncts(&pool, nested_or, &mut flat);
        assert_eq!(flat, vec![t, f, w]);

        assert!(is_exhaustive(&TestModel, &pool, 0, TestTy::Bool, &[t, f]));
        assert!(!is_exhaustive(&TestModel, &pool, 0, TestTy::Bool, &[t]));
        assert!(is_exhaustive(&TestModel, &pool, 0, TestTy::Bool, &[both]));
        let int_one = pool.push_constructor(
            Constructor::Literal(LiteralKey::IntVal {
                low: 1,
                high: 0,
                negative: false,
            }),
            Vec::new(),
        );
        assert!(!is_exhaustive(
            &TestModel,
            &pool,
            0,
            TestTy::Int,
            &[int_one]
        ));
        assert!(is_exhaustive(&TestModel, &pool, 0, TestTy::Int, &[w]));

        let v0 = pool.push_constructor(
            Constructor::Variant {
                type_id: 1,
                variant_id: 0,
            },
            Vec::new(),
        );
        let v1 = pool.push_constructor(
            Constructor::Variant {
                type_id: 1,
                variant_id: 1,
            },
            Vec::new(),
        );
        let v2_short = pool.push_constructor(
            Constructor::Variant {
                type_id: 1,
                variant_id: 2,
            },
            Vec::new(),
        );
        let v2_t = pool.push_constructor(
            Constructor::Variant {
                type_id: 1,
                variant_id: 2,
            },
            vec![t],
        );
        let v2_f = pool.push_constructor(
            Constructor::Variant {
                type_id: 1,
                variant_id: 2,
            },
            vec![f],
        );
        assert!(is_exhaustive(
            &TestModel,
            &pool,
            0,
            TestTy::Enum3,
            &[v0, v1, v2_t, v2_f]
        ));
        assert!(!is_exhaustive(
            &TestModel,
            &pool,
            0,
            TestTy::Enum3,
            &[v0, v1, v2_t]
        ));
        assert!(is_exhaustive(
            &TestModel,
            &pool,
            0,
            TestTy::Enum3,
            &[v0, v1, v2_short]
        ));

        let matrix = single_column_matrix(&[v0, v1, v2_t, w]);
        assert!(!is_useful(
            &TestModel,
            &pool,
            0,
            &matrix,
            &[v2_f],
            &[TestTy::Enum3]
        ));
        assert!(!is_useful(
            &TestModel,
            &pool,
            0,
            &matrix,
            &[both],
            &[TestTy::Bool]
        ));

        // Empty column types falls back via TypeModel::fallback_type.
        let unit = pool.push_constructor(Constructor::Single, Vec::new());
        let unit_matrix = single_column_matrix(&[unit]);
        assert!(!is_useful(&TestModel, &pool, 0, &unit_matrix, &[w], &[]));
        assert!(!is_useful(&TestModel, &pool, 0, &unit_matrix, &[unit], &[]));

        // `is_useful_or` hits both the early-true branch and the all-false branch.
        let partial = single_column_matrix(&[t]);
        assert!(is_useful(
            &TestModel,
            &pool,
            0,
            &partial,
            &[both],
            &[TestTy::Bool]
        ));
        let pair_tf = pool.push_constructor(Constructor::Single, vec![t, f]);
        let pair_w = pool.push_constructor(Constructor::Single, vec![w, t]);
        let pair_mat = single_column_matrix(&[pair_tf, pair_w]);
        assert!(is_useful(
            &TestModel,
            &pool,
            0,
            &pair_mat,
            &[w],
            &[TestTy::PairBool]
        ));
    }
}
