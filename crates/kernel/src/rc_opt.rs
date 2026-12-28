//! Pure RC optimization and packed-IR cursor safety kernels extracted to
//! Lean 4 via Hax and called directly by
//! `crates/middle/src/compiler/middle/{pairs.rs, unboxes.rs, slices.rs, ir/packed.rs}`.

/// Returns `true` iff an `IncRef`/`DecRef` pair separated by `dist`
/// instructions may be safely cancelled within `max_window` without crossing a
/// task boundary, aliasing/reading a released value, or dropping the reference
/// count floor below 1.
#[inline]
pub fn can_cancel_rc_pair(
    dist: usize,
    max_window: usize,
    crosses_task: bool,
    aliases_or_reads: bool,
    rc_floor_gt_one: bool,
) -> bool {
    (dist <= max_window) & (!crosses_task) & (!aliases_or_reads) & rc_floor_gt_one
}

/// Advances the intra-block `IncRef`/`DecRef` pair-cancellation scanner across
/// one intervening instruction.
///
/// Returns `Some(next_given)` when cancelling the pair remains sound, or `None`
/// when the instruction may alias/read a value whose count was already given
/// away (`given`) or read it through two operands (`second_overlap`).
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on pair-cancellation scan"
)]
pub fn step_rc_pair_scan(
    dist: usize,
    max_window: usize,
    crosses_task: bool,
    already_given: bool,
    first_overlap: bool,
    second_overlap: bool,
    rc_floor_gt_one: bool,
) -> Option<bool> {
    let aliases_or_reads = first_overlap & (already_given | second_overlap);
    match can_cancel_rc_pair(
        dist,
        max_window,
        crosses_task,
        aliases_or_reads,
        rc_floor_gt_one,
    ) {
        true => Some(already_given | first_overlap),
        false => None,
    }
}

/// Returns `true` iff an `Unbox` instruction may be safely sunk past an
/// intervening instruction without modifying/reusing or releasing its source
/// box, reading its destination early, or crossing a task boundary.
#[inline]
pub fn can_sink_unbox_past(
    modifies_source: bool,
    releases_source: bool,
    uses_dest: bool,
    crosses_task: bool,
) -> bool {
    (!modifies_source) & (!releases_source) & (!uses_dest) & (!crosses_task)
}

/// Returns `true` iff a back-edge `ArraySlice` with `use_count` total reads
/// can be safely replaced by an in-place loop offset without aliasing any
/// other live read of the slice.
#[inline]
pub fn can_reuse_slice_back_edge(has_back_edge: bool, use_count: usize) -> bool {
    has_back_edge & (use_count == 1)
}

/// Advances a packed-IR byte cursor at `pos` by `len` bytes within a buffer of
/// `total` bytes, returning `Some((pos, pos + len))` iff `pos + len` does not
/// overflow `usize` and `pos + len <= total`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on packed-IR cursor bounds"
)]
pub fn packed_take_span(pos: usize, len: usize, total: usize) -> Option<(usize, usize)> {
    let next = pos.checked_add(len)?;
    match next <= total {
        true => Some((pos, next)),
        false => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_cancel_rc_pair_enforces_all_safety_guards() {
        assert!(can_cancel_rc_pair(1, 32, false, false, true));
        assert!(can_cancel_rc_pair(32, 32, false, false, true));
        assert!(!can_cancel_rc_pair(33, 32, false, false, true));
        assert!(!can_cancel_rc_pair(1, 32, true, false, true));
        assert!(!can_cancel_rc_pair(1, 32, false, true, true));
        assert!(!can_cancel_rc_pair(1, 32, false, false, false));
    }

    #[test]
    fn step_rc_pair_scan_tracks_given_and_rejects_second_or_post_give_use() {
        // Non-overlapping instruction keeps `given` unchanged.
        assert_eq!(
            step_rc_pair_scan(4, 32, false, false, false, false, true),
            Some(false)
        );
        assert_eq!(
            step_rc_pair_scan(4, 32, false, true, false, false, true),
            Some(true)
        );
        // First single overlap transitions `given` from false to true.
        assert_eq!(
            step_rc_pair_scan(4, 32, false, false, true, false, true),
            Some(true)
        );
        // Second overlap in the same instruction is rejected.
        assert_eq!(
            step_rc_pair_scan(4, 32, false, false, true, true, true),
            None
        );
        // Any overlap after `given == true` is rejected.
        assert_eq!(
            step_rc_pair_scan(4, 32, false, true, true, false, true),
            None
        );
        // Exceeding window or crossing task boundary is rejected.
        assert_eq!(
            step_rc_pair_scan(33, 32, false, false, false, false, true),
            None
        );
        assert_eq!(
            step_rc_pair_scan(4, 32, true, false, false, false, true),
            None
        );
    }

    #[test]
    fn can_sink_unbox_past_rejects_any_hazard() {
        assert!(can_sink_unbox_past(false, false, false, false));
        assert!(!can_sink_unbox_past(true, false, false, false));
        assert!(!can_sink_unbox_past(false, true, false, false));
        assert!(!can_sink_unbox_past(false, false, true, false));
        assert!(!can_sink_unbox_past(false, false, false, true));
    }

    #[test]
    fn can_reuse_slice_back_edge_requires_edge_and_unique_use() {
        assert!(can_reuse_slice_back_edge(true, 1));
        assert!(!can_reuse_slice_back_edge(false, 1));
        assert!(!can_reuse_slice_back_edge(true, 0));
        assert!(!can_reuse_slice_back_edge(true, 2));
    }

    #[test]
    fn packed_take_span_checks_overflow_and_bounds() {
        assert_eq!(packed_take_span(0, 1, 8), Some((0, 1)));
        assert_eq!(packed_take_span(0, 8, 8), Some((0, 8)));
        assert_eq!(packed_take_span(8, 0, 8), Some((8, 8)));
        assert_eq!(packed_take_span(5, 4, 8), None);
        assert_eq!(packed_take_span(usize::MAX, 1, usize::MAX), None);
    }
}
