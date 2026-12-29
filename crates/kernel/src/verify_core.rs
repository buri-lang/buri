//! Pure verification TCB scalar, interval, comparison, and cycle-checking
//! kernels extracted to Lean 4 via Hax and called directly by
//! `crates/verify/src/{cycles,domain,extract,refinement}.rs`.

/// Integer primitive types whose full mathematical range fits in `(i128, i128)`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VerifyIntKind {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
}

/// Comparison operator lowered into a verifier fact.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VerifyCmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Primitive classification relevant to comparison fact soundness.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VerifyPrimClass {
    Integer,
    Float,
    Other,
}

/// Normalized comparison fact shape emitted by `cmp_fact`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VerifyFactShape {
    /// `lhs == rhs`
    Eq,
    /// `lhs != rhs`
    Ne,
    /// `lhs < rhs`
    Lt,
    /// `lhs <= rhs`
    Le,
    /// `rhs < lhs` (operands swapped from `lhs > rhs`)
    GtSwapped,
    /// `rhs <= lhs` (operands swapped from `lhs >= rhs`)
    GeSwapped,
}

/// Exact `(min, max)` mathematical range for every `VerifyIntKind`.
#[inline]
pub fn int_prim_range(kind: VerifyIntKind) -> (i128, i128) {
    match kind {
        VerifyIntKind::I8 => (-128, 127),
        VerifyIntKind::I16 => (-32_768, 32_767),
        VerifyIntKind::I32 => (-2_147_483_648, 2_147_483_647),
        VerifyIntKind::I64 => (-9_223_372_036_854_775_808, 9_223_372_036_854_775_807),
        VerifyIntKind::I128 => (i128::MIN, i128::MAX),
        VerifyIntKind::U8 => (0, 255),
        VerifyIntKind::U16 => (0, 65_535),
        VerifyIntKind::U32 => (0, 4_294_967_295),
        VerifyIntKind::U64 => (0, 18_446_744_073_709_551_615),
    }
}

/// Whether `value` lies within the exact representable range of `kind`.
#[inline]
pub fn int_fits_prim(value: i128, kind: VerifyIntKind) -> bool {
    let (lo, hi) = int_prim_range(kind);
    (value >= lo) & (value <= hi)
}

/// Whether a non-empty closed interval `[lo, hi]` lies completely inside `kind`.
#[inline]
pub fn interval_fits_prim(lo: i128, hi: i128, kind: VerifyIntKind) -> bool {
    let (min_v, max_v) = int_prim_range(kind);
    (lo <= hi) & (lo >= min_v) & (hi <= max_v)
}

/// Normalizes a primitive comparison `(op, prim, truth)` into a sound verifier
/// fact shape, rejecting floating-point comparisons (NaN breaks reflexivity and
/// totality) and non-integer orderings.
#[inline]
pub fn normalize_cmp_fact(
    op: VerifyCmpOp,
    prim: VerifyPrimClass,
    truth: bool,
) -> Option<VerifyFactShape> {
    match prim {
        VerifyPrimClass::Float => None,
        VerifyPrimClass::Other => match (op, truth) {
            (VerifyCmpOp::Eq, true) | (VerifyCmpOp::Ne, false) => Some(VerifyFactShape::Eq),
            (VerifyCmpOp::Ne, true) | (VerifyCmpOp::Eq, false) => Some(VerifyFactShape::Ne),
            _ => None,
        },
        VerifyPrimClass::Integer => match (op, truth) {
            (VerifyCmpOp::Eq, true) | (VerifyCmpOp::Ne, false) => Some(VerifyFactShape::Eq),
            (VerifyCmpOp::Ne, true) | (VerifyCmpOp::Eq, false) => Some(VerifyFactShape::Ne),
            (VerifyCmpOp::Lt, true) | (VerifyCmpOp::Ge, false) => Some(VerifyFactShape::Lt),
            (VerifyCmpOp::Le, true) | (VerifyCmpOp::Gt, false) => Some(VerifyFactShape::Le),
            (VerifyCmpOp::Gt, true) | (VerifyCmpOp::Le, false) => Some(VerifyFactShape::GtSwapped),
            (VerifyCmpOp::Ge, true) | (VerifyCmpOp::Lt, false) => Some(VerifyFactShape::GeSwapped),
        },
    }
}

/// Lower bound for `a + b` given `la <= a` and `lb <= b`.
#[inline]
pub fn interval_add_lo(la: i128, lb: i128) -> Option<i128> {
    la.checked_add(lb)
}

/// Upper bound for `a + b` given `a <= ha` and `b <= hb`.
#[inline]
pub fn interval_add_hi(ha: i128, hb: i128) -> Option<i128> {
    ha.checked_add(hb)
}

/// Lower bound for `a - b` given `la <= a` and `b <= hb`.
#[inline]
pub fn interval_sub_lo(la: i128, hb: i128) -> Option<i128> {
    la.checked_sub(hb)
}

/// Upper bound for `a - b` given `a <= ha` and `lb <= b`.
#[inline]
pub fn interval_sub_hi(ha: i128, lb: i128) -> Option<i128> {
    ha.checked_sub(lb)
}

/// Scales an interval endpoint by a non-negative constant `k >= 0`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on sign guard"
)]
#[inline]
pub fn interval_mul_nonneg_const(k: i128, bound: i128) -> Option<i128> {
    match k >= 0 {
        true => k.checked_mul(bound),
        false => None,
    }
}

/// Whether `a * b >= 0` follows from lower bounds `la <= a` and `lb <= b`.
#[inline]
pub fn interval_mul_nonneg_lo_zero(la: i128, lb: i128) -> bool {
    (la >= 0) & (lb >= 0)
}

/// Upper bound for `a * b` when `0 <= la <= a <= ha` and `0 <= lb <= b <= hb`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on non-negativity guard"
)]
#[inline]
pub fn interval_mul_nonneg_hi(la: i128, ha: i128, lb: i128, hb: i128) -> Option<i128> {
    match (la >= 0) & (lb >= 0) {
        true => ha.checked_mul(hb),
        false => None,
    }
}

/// Whether truncated division `a / b >= 0` follows from `la <= a` and `lb <= b`.
#[inline]
pub fn interval_tdiv_nonneg_lo_zero(la: i128, lb: i128) -> bool {
    (la >= 0) & (lb >= 1)
}

/// Whether an interval `[lo, hi]` is empty / contradictory (`lo > hi`).
#[inline]
pub fn interval_is_contradictory(lo: i128, hi: i128) -> bool {
    lo > hi
}

/// Whether an SCC of size `scc_size` contains a directed cycle.
#[inline]
pub fn is_cyclic_scc(scc_size: usize, has_self_loop: bool) -> bool {
    (scc_size > 1) | ((scc_size == 1) & has_self_loop)
}

/// Whether an SCC of size `scc_size` is a mutual-recursion cycle (`>= 2` members).
#[inline]
pub fn is_mutual_cycle_scc(scc_size: usize) -> bool {
    scc_size > 1
}

/// Whether an SCC must be tracked for lemma / contract / termination cycle checking.
///
/// Any cyclic SCC (self-recursive or mutually recursive) containing at least one
/// `lemma`, at least one function with `ensures`, or at least one function declaring
/// `recurses`/`decreases`/`terminates` requires termination tracking so circular
/// reasoning cannot prove `ensures (false)` and declared termination measures are
/// enforced across mutual cycles.
#[inline]
pub fn scc_requires_tracking(
    scc_size: usize,
    has_self_loop: bool,
    has_lemma: bool,
    has_ensures: bool,
    has_recurses: bool,
) -> bool {
    is_cyclic_scc(scc_size, has_self_loop) & (has_lemma | has_ensures | has_recurses)
}

/// Whether a function satisfies the cycle termination-measure obligation.
///
/// - Functions outside tracked cycles are trivially satisfied.
/// - Functions in a mutual cycle (`is_mutual = true`) MUST declare `decreases`.
/// - Self-recursive lemmas (`is_mutual = false`) may declare `decreases` or a
///   `recurses` clause paired with `terminates`.
#[inline]
pub fn measure_required_satisfied(
    in_cycle: bool,
    is_mutual: bool,
    has_decreases: bool,
    has_recurses_with_terminates: bool,
) -> bool {
    (!in_cycle) | has_decreases | ((!is_mutual) & has_recurses_with_terminates)
}

/// Validates that every outgoing edge `(u, v)` in `targets[start..end]` satisfies
/// `v < scc_of.len()` and `scc_of[u] >= scc_of[v]`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on CSR edge validation"
)]
#[inline(never)]
pub fn verify_scc_edge_range(
    targets: &[u32],
    scc_of: &[u32],
    src_scc: u32,
    start: usize,
    end: usize,
) -> bool {
    let mut idx = start;
    loop {
        match idx < end {
            false => break,
            true => {
                match targets.get(idx) {
                    Some(&target) => {
                        let target_idx = target as usize;
                        match scc_of.get(target_idx) {
                            Some(&dst_scc) => match src_scc >= dst_scc {
                                true => {}
                                false => return false,
                            },
                            None => return false,
                        }
                    }
                    None => return false,
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    true
}

/// Validates a CSR call graph `(starts, targets)` against a Tarjan
/// reverse-topological SCC assignment `scc_of`:
/// - `starts.len() == scc_of.len() + 1`
/// - For every node `u < scc_of.len()`, `starts[u] <= starts[u + 1] <= targets.len()`
/// - For every edge `u -> v`, `v < scc_of.len()` and `scc_of[u] >= scc_of[v]`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on CSR SCC validation"
)]
#[inline(never)]
pub fn verify_scc_topological_order(starts: &[u32], targets: &[u32], scc_of: &[u32]) -> bool {
    let targets_len = targets.len();
    let mut node: usize = 0;
    #[expect(
        clippy::while_let_loop,
        reason = "loop + match avoids branch-coverage counters on CSR SCC validation"
    )]
    loop {
        let src_scc = match scc_of.get(node) {
            Some(&s) => s,
            None => break,
        };
        let (start, end) = match (starts.get(node), starts.get(node.saturating_add(1))) {
            (Some(&s), Some(&e)) => (s as usize, e as usize),
            _ => return false,
        };
        match (start <= end) & (end <= targets_len) {
            true => {}
            false => return false,
        }
        match verify_scc_edge_range(targets, scc_of, src_scc, start, end) {
            true => {}
            false => return false,
        }
        node = node.saturating_add(1);
    }
    starts.len() == node.saturating_add(1)
}

/// Return-outcome classification for `onCrash` durability checking.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum CrashReturnKind {
    /// Function does not return `Result<_, _>`.
    NonResult,
    /// Return value is statically known to be `Result::Err(_)`.
    ResultErr,
    /// Return value is `Result::Ok(_)` or an unknown `Result<_, _>` that may be `.Ok(_)`.
    ResultOkOrUnknown,
}

/// Whether a crash state has no remaining unsynced writes (neither tracked nor unknown).
#[inline]
pub fn crash_state_is_clean(known_dirty_count: usize, unknown_dirty: bool) -> bool {
    (known_dirty_count == 0) & (!unknown_dirty)
}

/// Sound lattice join for the unknown-dirty flag across two reachable control-flow paths.
#[inline]
pub fn crash_join_unknown_dirty(a: bool, b: bool) -> bool {
    a | b
}

/// Sound short-circuit join for `lhs && rhs` / `lhs || rhs`:
/// preserves unknown dirty writes from whichever of the short-circuit (`lhs` only)
/// and fallthrough (`lhs` then `rhs`) paths is reachable.
#[inline]
pub fn crash_short_circuit_unknown_dirty(
    short_reachable: bool,
    short_unknown: bool,
    rhs_reachable: bool,
    rhs_unknown: bool,
) -> bool {
    (short_reachable & short_unknown) | (rhs_reachable & rhs_unknown)
}

/// Whether a `fs.sync` call discharges a pending dirty write on a path:
/// requires BOTH that the sync is established to have succeeded (`.Ok(_)`)
/// AND that no subsequent write to the same path occurred after the sync.
#[inline]
pub fn crash_sync_discharges_path(sync_succeeded: bool, written_after_sync: bool) -> bool {
    sync_succeeded & (!written_after_sync)
}

/// Whether an `onCrash` durability check passes at a return point:
/// - Any return (including `Result::Err(_)` after an unattempted dirty write)
///   requires zero remaining unexcused dirty paths and no unknown dirty writes.
///   For `Result::Ok(_)` / non-`Result`, `known_dirty_after_ret_ok` is the
///   count of dirty paths remaining after discharging any sync tied to `.Ok(_)`.
///   For `Result::Err(_)`, `known_dirty_after_ret_ok` is the count of dirty
///   paths for which no sync was attempted.
#[inline]
pub fn crash_return_durable_ok(
    ret_kind: CrashReturnKind,
    known_dirty_after_ret_ok: usize,
    unknown_dirty: bool,
) -> bool {
    match ret_kind {
        CrashReturnKind::ResultErr
        | CrashReturnKind::NonResult
        | CrashReturnKind::ResultOkOrUnknown => {
            crash_state_is_clean(known_dirty_after_ret_ok, unknown_dirty)
        }
    }
}

/// Sound interprocedural unknown-dirty propagation for a callee:
/// either the callee's summary reports an unknown dirty path, or the callee is
/// an opaque/recursive `FileSystemWrite`-capable function.
#[inline]
pub fn crash_summary_may_dirty_unknown(
    callee_may_dirty_unknown: bool,
    callee_is_opaque_fs_write: bool,
) -> bool {
    callee_may_dirty_unknown | callee_is_opaque_fs_write
}

/// Whether pushing an element onto a bounded symbolic-path buffer of length `len`
/// and capacity `cap` overflows the budget and must mark the exploration truncated.
#[inline]
pub fn bounded_paths_push_truncates(len: usize, cap: usize) -> bool {
    len >= cap
}

/// Sound monotone join for symbolic-path truncation flags across merged branches.
#[inline]
pub fn bounded_paths_merge_truncated(a: bool, b: bool) -> bool {
    a | b
}

/// Whether symbolic-path exploration is complete (not truncated).
#[inline]
pub fn bounded_paths_is_complete(truncated: bool) -> bool {
    !truncated
}

/// Whether a concrete counterexample model is valid:
/// the negated goal is non-empty, every negated-goal fact holds under the model,
/// and no environment assumption is violated.
#[inline]
pub fn counterexample_is_valid(
    negated_goal_nonempty: bool,
    all_negated_goal_true: bool,
    any_env_violated: bool,
) -> bool {
    negated_goal_nonempty & all_negated_goal_true & (!any_env_violated)
}

/// Whether `==` on a type coincides with structural identity (permitting EUF
/// field congruence): the type is not floating-point, does not have a custom
/// (non-derived) `Equal` impl, and all of its fields have structural equality.
#[inline]
pub fn equal_allows_field_congruence(
    is_float: bool,
    is_custom_impl: bool,
    all_fields_structural: bool,
) -> bool {
    (!is_float) & (!is_custom_impl) & all_fields_structural
}

/// Whether a span optimization elision (`safe_divs`, `no_overflow`, `unchecked_at`)
/// is sound across path splits: proved on at least one reachable path AND never
/// unproved on any reachable path.
#[inline]
pub fn span_elision_safe(proved_on_some_path: bool, unproved_on_some_path: bool) -> bool {
    proved_on_some_path & (!unproved_on_some_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_prim_range_and_fits_cover_all_kinds() {
        let cases = [
            (VerifyIntKind::I8, i8::MIN as i128, i8::MAX as i128),
            (VerifyIntKind::I16, i16::MIN as i128, i16::MAX as i128),
            (VerifyIntKind::I32, i32::MIN as i128, i32::MAX as i128),
            (VerifyIntKind::I64, i64::MIN as i128, i64::MAX as i128),
            (VerifyIntKind::I128, i128::MIN, i128::MAX),
            (VerifyIntKind::U8, 0, u8::MAX as i128),
            (VerifyIntKind::U16, 0, u16::MAX as i128),
            (VerifyIntKind::U32, 0, u32::MAX as i128),
            (VerifyIntKind::U64, 0, u64::MAX as i128),
        ];
        for (kind, lo, hi) in cases {
            assert_eq!(int_prim_range(kind), (lo, hi));
            assert!(int_fits_prim(lo, kind));
            assert!(int_fits_prim(hi, kind));
            assert!(interval_fits_prim(lo, hi, kind));
            assert!(!interval_fits_prim(hi, lo, kind));
            if let Some(below) = lo.checked_sub(1) {
                assert!(!int_fits_prim(below, kind));
                assert!(!interval_fits_prim(below, hi, kind));
            }
            if let Some(above) = hi.checked_add(1) {
                assert!(!int_fits_prim(above, kind));
                assert!(!interval_fits_prim(lo, above, kind));
            }
        }
    }

    #[test]
    fn normalize_cmp_fact_all_combinations() {
        let ops = [
            VerifyCmpOp::Eq,
            VerifyCmpOp::Ne,
            VerifyCmpOp::Lt,
            VerifyCmpOp::Le,
            VerifyCmpOp::Gt,
            VerifyCmpOp::Ge,
        ];
        for op in ops {
            assert_eq!(normalize_cmp_fact(op, VerifyPrimClass::Float, true), None);
            assert_eq!(normalize_cmp_fact(op, VerifyPrimClass::Float, false), None);
        }
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Eq, VerifyPrimClass::Other, true),
            Some(VerifyFactShape::Eq)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Eq, VerifyPrimClass::Other, false),
            Some(VerifyFactShape::Ne)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ne, VerifyPrimClass::Other, true),
            Some(VerifyFactShape::Ne)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ne, VerifyPrimClass::Other, false),
            Some(VerifyFactShape::Eq)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Lt, VerifyPrimClass::Other, true),
            None
        );

        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Eq, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::Eq)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ne, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::Eq)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ne, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::Ne)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Eq, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::Ne)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Lt, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::Lt)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ge, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::Lt)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Le, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::Le)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Gt, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::Le)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Gt, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::GtSwapped)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Le, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::GtSwapped)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Ge, VerifyPrimClass::Integer, true),
            Some(VerifyFactShape::GeSwapped)
        );
        assert_eq!(
            normalize_cmp_fact(VerifyCmpOp::Lt, VerifyPrimClass::Integer, false),
            Some(VerifyFactShape::GeSwapped)
        );
    }

    #[test]
    fn interval_helpers_sound_and_overflow_safe() {
        assert_eq!(interval_add_lo(1, 2), Some(3));
        assert_eq!(interval_add_lo(i128::MAX, 1), None);
        assert_eq!(interval_add_hi(1, 2), Some(3));
        assert_eq!(interval_add_hi(i128::MIN, -1), None);
        assert_eq!(interval_sub_lo(5, 3), Some(2));
        assert_eq!(interval_sub_lo(i128::MIN, 1), None);
        assert_eq!(interval_sub_hi(5, 3), Some(2));
        assert_eq!(interval_sub_hi(i128::MAX, -1), None);

        assert_eq!(interval_mul_nonneg_const(3, 4), Some(12));
        assert_eq!(interval_mul_nonneg_const(-1, 4), None);
        assert_eq!(interval_mul_nonneg_const(2, i128::MAX), None);

        assert!(interval_mul_nonneg_lo_zero(0, 0));
        assert!(!interval_mul_nonneg_lo_zero(-1, 0));
        assert!(!interval_mul_nonneg_lo_zero(0, -1));

        assert_eq!(interval_mul_nonneg_hi(0, 5, 0, 6), Some(30));
        assert_eq!(interval_mul_nonneg_hi(-1, 5, 0, 6), None);
        assert_eq!(interval_mul_nonneg_hi(0, i128::MAX, 0, 2), None);

        assert!(interval_tdiv_nonneg_lo_zero(0, 1));
        assert!(!interval_tdiv_nonneg_lo_zero(-1, 1));
        assert!(!interval_tdiv_nonneg_lo_zero(0, 0));

        assert!(interval_is_contradictory(5, 4));
        assert!(!interval_is_contradictory(4, 4));
    }

    #[test]
    fn cycle_and_measure_predicates() {
        assert!(!is_cyclic_scc(0, false));
        assert!(!is_cyclic_scc(0, true));
        assert!(!is_cyclic_scc(1, false));
        assert!(is_cyclic_scc(1, true));
        assert!(is_cyclic_scc(2, false));

        assert!(!is_mutual_cycle_scc(1));
        assert!(is_mutual_cycle_scc(2));

        assert!(!scc_requires_tracking(1, false, true, true, true));
        assert!(scc_requires_tracking(1, true, true, false, false));
        assert!(scc_requires_tracking(1, true, false, true, false));
        assert!(scc_requires_tracking(1, true, false, false, true));
        assert!(!scc_requires_tracking(1, true, false, false, false));
        assert!(scc_requires_tracking(2, false, false, true, false));
        assert!(scc_requires_tracking(2, false, true, false, false));
        assert!(scc_requires_tracking(2, false, false, false, true));
        assert!(!scc_requires_tracking(2, false, false, false, false));

        assert!(measure_required_satisfied(false, false, false, false));
        assert!(measure_required_satisfied(true, true, true, false));
        assert!(!measure_required_satisfied(true, true, false, true));
        assert!(measure_required_satisfied(true, false, false, true));
        assert!(!measure_required_satisfied(true, false, false, false));
    }

    #[test]
    fn verify_scc_topological_order_all_branches() {
        // Empty graph: starts=[0], targets=[], scc_of=[]
        assert!(verify_scc_topological_order(&[0], &[], &[]));
        // Wrong starts length on empty graph
        assert!(!verify_scc_topological_order(&[], &[], &[]));
        assert!(!verify_scc_topological_order(&[0, 0], &[], &[]));

        // Valid 3-node graph: 0 -> 1, 1 -> 0 (SCC 0), 2 -> 0 (SCC 1)
        assert!(verify_scc_topological_order(
            &[0, 1, 2, 3],
            &[1, 0, 0],
            &[0, 0, 1]
        ));

        // Invalid: edge 0 -> 2 crosses from SCC 0 to SCC 1 (0 < 1)
        assert!(!verify_scc_topological_order(
            &[0, 1, 1, 1],
            &[2],
            &[0, 0, 1]
        ));

        // Invalid: starts too short
        assert!(!verify_scc_topological_order(&[0], &[], &[0]));
        assert!(!verify_scc_topological_order(&[], &[], &[0]));

        // Invalid: starts non-monotone (start > end)
        assert!(!verify_scc_topological_order(&[2, 1], &[0, 0], &[0]));

        // Invalid: end > targets.len()
        assert!(!verify_scc_topological_order(&[0, 2], &[0], &[0]));

        // Invalid: target out of bounds
        assert!(!verify_scc_topological_order(&[0, 1], &[5], &[0]));

        // Direct test of verify_scc_edge_range out-of-bounds target slice
        assert!(!verify_scc_edge_range(&[], &[0], 0, 0, 1));
    }

    #[test]
    fn on_crash_lattice_and_discharge_soundness() {
        // Cleanliness requires both 0 known dirty paths and no unknown dirty writes.
        assert!(crash_state_is_clean(0, false));
        assert!(!crash_state_is_clean(1, false));
        assert!(!crash_state_is_clean(0, true));
        assert!(!crash_state_is_clean(2, true));

        // Join is monotone (OR on unknown_dirty).
        assert!(!crash_join_unknown_dirty(false, false));
        assert!(crash_join_unknown_dirty(true, false));
        assert!(crash_join_unknown_dirty(false, true));
        assert!(crash_join_unknown_dirty(true, true));

        // Short-circuit preserves RHS unknown dirty write whenever RHS is reachable.
        assert!(crash_short_circuit_unknown_dirty(true, false, true, true));
        assert!(crash_short_circuit_unknown_dirty(true, true, true, false));
        assert!(!crash_short_circuit_unknown_dirty(true, false, false, true));
        assert!(!crash_short_circuit_unknown_dirty(false, true, true, false));
        assert!(crash_short_circuit_unknown_dirty(false, false, true, true));

        // Sync discharges only when sync succeeded AND no subsequent write occurred.
        assert!(crash_sync_discharges_path(true, false));
        assert!(!crash_sync_discharges_path(false, false));
        assert!(!crash_sync_discharges_path(true, true));
        assert!(!crash_sync_discharges_path(false, true));

        // Return durability check: all return kinds (including Err after torn writes)
        // require 0 unexcused dirty paths and no unknown dirty writes.
        assert!(crash_return_durable_ok(
            CrashReturnKind::ResultErr,
            0,
            false
        ));
        assert!(!crash_return_durable_ok(
            CrashReturnKind::ResultErr,
            1,
            false
        ));
        assert!(!crash_return_durable_ok(
            CrashReturnKind::ResultErr,
            0,
            true
        ));
        assert!(crash_return_durable_ok(
            CrashReturnKind::ResultOkOrUnknown,
            0,
            false
        ));
        assert!(!crash_return_durable_ok(
            CrashReturnKind::ResultOkOrUnknown,
            1,
            false
        ));
        assert!(!crash_return_durable_ok(
            CrashReturnKind::ResultOkOrUnknown,
            0,
            true
        ));
        assert!(crash_return_durable_ok(
            CrashReturnKind::NonResult,
            0,
            false
        ));
        assert!(!crash_return_durable_ok(
            CrashReturnKind::NonResult,
            1,
            false
        ));

        // Interprocedural unknown dirty propagation.
        assert!(!crash_summary_may_dirty_unknown(false, false));
        assert!(crash_summary_may_dirty_unknown(true, false));
        assert!(crash_summary_may_dirty_unknown(false, true));
        assert!(crash_summary_may_dirty_unknown(true, true));
    }

    #[test]
    fn bounded_paths_counterexample_and_equal_congruence_soundness() {
        // Bounded path budget truncation, monotone merge, and completeness.
        assert!(!bounded_paths_push_truncates(0, 64));
        assert!(!bounded_paths_push_truncates(63, 64));
        assert!(bounded_paths_push_truncates(64, 64));
        assert!(bounded_paths_push_truncates(65, 64));

        assert!(!bounded_paths_merge_truncated(false, false));
        assert!(bounded_paths_merge_truncated(true, false));
        assert!(bounded_paths_merge_truncated(false, true));
        assert!(bounded_paths_merge_truncated(true, true));

        assert!(bounded_paths_is_complete(false));
        assert!(!bounded_paths_is_complete(true));

        // Counterexample validity requires non-empty negated goal, all negated facts true,
        // and no environment fact violated.
        for &nonempty in &[false, true] {
            for &all_true in &[false, true] {
                for &env_violated in &[false, true] {
                    assert_eq!(
                        counterexample_is_valid(nonempty, all_true, env_violated),
                        nonempty && all_true && !env_violated
                    );
                }
            }
        }

        // Field congruence on `==` requires non-float, derived (non-custom) Equal,
        // and all fields structurally comparable.
        for &is_float in &[false, true] {
            for &is_custom in &[false, true] {
                for &all_struct in &[false, true] {
                    assert_eq!(
                        equal_allows_field_congruence(is_float, is_custom, all_struct),
                        !is_float && !is_custom && all_struct
                    );
                }
            }
        }

        // Span elision requires proved on some path AND never unproved on any path.
        for &proved in &[false, true] {
            for &unproved in &[false, true] {
                assert_eq!(span_elision_safe(proved, unproved), proved && !unproved);
            }
        }
    }
}
