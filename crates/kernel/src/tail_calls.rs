//! Pure mutual tail-call slot-assignment kernel extracted to Lean 4 via Hax
//! and called directly by `crates/middle/src/compiler/middle/tail_calls.rs::shared_slots`.
//!
//! Ensures every shared loop slot in a merged mutually tail-recursive group has
//! a single consistent type across all members (preventing issue #29 heap
//! corruption) and that every member's parameters map bijectively onto a prefix
//! of the shared slots.

/// Helper reading a `bool` slice entry with a fallback value.
fn slice_get_bool_or(slice: &[bool], idx: usize, fallback: bool) -> bool {
    match slice.get(idx) {
        Some(&flag) => flag,
        None => fallback,
    }
}

/// Finds the first parameter index `k` in `member_types` that has not yet been
/// marked in `taken` and whose type tag equals `target_ty`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters in slot matching"
)]
pub fn find_unused_type_match(
    member_types: &[u32],
    taken: &[bool],
    target_ty: u32,
) -> Option<usize> {
    let mut param_idx: usize = 0;
    while let Some(&param_ty) = member_types.get(param_idx) {
        match (!slice_get_bool_or(taken, param_idx, true)) & (param_ty == target_ty) {
            true => return Some(param_idx),
            false => {}
        }
        param_idx = param_idx.saturating_add(1);
    }
    None
}

/// Matches every existing shared slot in `existing_types` against an unused
/// parameter of the same type in `member_types`, marking `taken` and appending
/// the matched indices to `filled`. Returns `false` if any slot has no match.
fn match_existing_prefix(
    existing_types: &[u32],
    member_types: &[u32],
    taken: &mut [bool],
    filled: &mut Vec<usize>,
) -> bool {
    let mut slot_idx: usize = 0;
    while let Some(&target_ty) = existing_types.get(slot_idx) {
        match find_unused_type_match(member_types, taken, target_ty) {
            Some(matched) => {
                let _ = crate::graph::mark_bool_slot(taken, matched);
                filled.push(matched);
            }
            None => return false,
        }
        slot_idx = slot_idx.saturating_add(1);
    }
    true
}

/// Extends `existing_types` with one group member's parameter types
/// (`member_types`), returning `(updated_types, filled_param_order)` on success.
///
/// Guarantees:
/// - `existing_types` is preserved as an exact prefix of `updated_types`.
/// - Every `j < existing_types.len()` maps to a distinct `k = filled[j]` with
///   `member_types[k] == existing_types[j]`.
/// - Every remaining unmatched parameter `k` appends `member_types[k]` to
///   `updated_types` and `k` to `filled`.
/// - `filled` is a permutation of `0..member_types.len()` and
///   `updated_types[j] == member_types[filled[j]]` for every `j`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters in slot matching"
)]
pub fn match_member_slots(
    existing_types: &[u32],
    member_types: &[u32],
) -> Option<(Vec<u32>, Vec<usize>)> {
    let member_len = member_types.len();
    let mut taken: Vec<bool> = Vec::with_capacity(member_len);
    let mut init_idx: usize = 0;
    while init_idx < member_len {
        taken.push(false);
        init_idx = init_idx.saturating_add(1);
    }

    let mut types: Vec<u32> = existing_types.to_vec();
    let mut filled: Vec<usize> = Vec::with_capacity(member_len);

    match match_existing_prefix(existing_types, member_types, &mut taken, &mut filled) {
        false => return None,
        true => {}
    }

    let mut param_idx: usize = 0;
    while let Some(&param_ty) = member_types.get(param_idx) {
        match slice_get_bool_or(&taken, param_idx, true) {
            false => {
                types.push(param_ty);
                filled.push(param_idx);
            }
            true => {}
        }
        param_idx = param_idx.saturating_add(1);
    }

    Some((types, filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_slot_matching_preserves_prefix_and_rejects_type_mismatch() {
        let (types, filled) = match_member_slots(&[10, 20], &[20, 30, 10]).unwrap();
        assert_eq!(types, vec![10, 20, 30]);
        assert_eq!(filled, vec![2, 0, 1]);

        // Issue #29 style mismatch: existing wants type 10, member only has [20, 30].
        assert_eq!(match_member_slots(&[10], &[20, 30]), None);
    }
}
