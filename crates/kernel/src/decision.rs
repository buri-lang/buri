//! Verified pure core of pattern-matching decision-tree grouping (`middle::decision`).
//!
//! Extracted to Lean 4 via Hax (`BuriKernel/Verification/DecisionProofs.lean`)
//! to prove first-match-wins equivalence: grouping arms by constructor head and
//! collapsing multi-arm groups preserves the exact first matching arm for every
//! scrutinee value.

/// Abstract head discriminator of a match arm's pattern.
///
/// Two arms with equal non-`Any` heads can match the same scrutinee value;
/// two arms with distinct non-`Any` heads are mutually exclusive.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum DecisionHead {
    /// Enum variant identifier (interned `(TyConId, VariantId)`).
    Tag(u32),
    /// Integer literal `(low64, high64, negative)`.
    Int(u64, u64, bool),
    /// Character literal (Unicode scalar value).
    Char(u32),
    /// Boolean literal (named `Boolean` so Lean extraction does not shadow `_root_.Bool`).
    Boolean(bool),
    /// Interned string or opaque constant identifier.
    Opaque(u32),
    /// Irrefutable head (`_` or plain binder `x`).
    Any,
}

impl DecisionHead {
    #[inline]
    pub fn is_any(self) -> bool {
        matches!(self, DecisionHead::Any)
    }
}

/// One grouped set of arm indices sharing the same non-`Any` head, in their
/// original source order.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct DecisionGroup {
    pub head: DecisionHead,
    pub rows: Vec<usize>,
}

/// Result of planning a decision-tree rewrite over a list of match arms.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct DecisionPlan {
    /// Groups in first-appearance order; each has a distinct non-`Any` head,
    /// non-empty `rows` in strictly increasing index order, and a total last row.
    pub groups: Vec<DecisionGroup>,
    /// Whether the final arm is an irrefutable `Any` default.
    pub has_default: bool,
}

/// Checks whether `heads` has at least two arms and no `Any` head appears
/// before the last arm. Returns `Some(has_default)` if valid, or `None` if the
/// rewrite must be declined.
pub fn validate_heads(heads: &[DecisionHead]) -> Option<bool> {
    let count = heads.len();
    match count {
        0 | 1 => None,
        _ => {
            let last_idx = count.saturating_sub(1);
            #[expect(
                clippy::match_bool,
                clippy::manual_map,
                reason = "explicit match avoids branch-coverage counters and Option::map in Hax extraction"
            )]
            match has_any_before(heads, 0, last_idx) {
                true => None,
                false => match heads.get(last_idx) {
                    None => None,
                    Some(&last) => Some(last.is_any()),
                },
            }
        }
    }
}

fn has_any_before(heads: &[DecisionHead], index: usize, limit: usize) -> bool {
    match limit.saturating_sub(index) {
        0 => false,
        _ => match heads.get(index) {
            None => false,
            Some(&head) => match head {
                DecisionHead::Any => true,
                DecisionHead::Tag(_)
                | DecisionHead::Int(..)
                | DecisionHead::Char(_)
                | DecisionHead::Boolean(_)
                | DecisionHead::Opaque(_) => has_any_before(heads, index.saturating_add(1), limit),
            },
        },
    }
}

/// Returns the index of the existing group whose head equals `target`, if any.
pub fn find_group(groups: &[DecisionGroup], target: DecisionHead) -> Option<usize> {
    find_group_from(groups, target, 0)
}

fn find_group_from(groups: &[DecisionGroup], target: DecisionHead, index: usize) -> Option<usize> {
    match groups.get(index) {
        None => None,
        Some(group) => match group.head == target {
            true => Some(index),
            false => find_group_from(groups, target, index.saturating_add(1)),
        },
    }
}

/// Checks that every group's last row is `total` (cannot fail once its head
/// matches), which guarantees no value entering a group ever needs to fall
/// through to another group or the default arm.
pub fn all_groups_total(groups: &[DecisionGroup], totals: &[bool]) -> bool {
    all_groups_total_from(groups, totals, 0)
}

fn all_groups_total_from(groups: &[DecisionGroup], totals: &[bool], index: usize) -> bool {
    match groups.get(index) {
        None => true,
        Some(group) => match group.rows.last() {
            None => false,
            Some(&last_row) => match totals.get(last_row) {
                None => false,
                Some(&is_total) => match is_total {
                    false => false,
                    true => all_groups_total_from(groups, totals, index.saturating_add(1)),
                },
            },
        },
    }
}

/// Plans a first-match-wins preserving grouping of `heads` given per-arm
/// totality flags `totals`.
///
/// Returns `None` when:
/// - `heads.len() != totals.len()` or fewer than 2 arms;
/// - an `Any` arm appears before the final arm;
/// - fewer than 2 distinct non-`Any` groups exist;
/// - any group's last arm is not total (could fall through to the default).
pub fn plan_groups(heads: &[DecisionHead], totals: &[bool]) -> Option<DecisionPlan> {
    match heads.len() == totals.len() {
        false => None,
        true => match validate_heads(heads) {
            None => None,
            Some(has_default) => {
                let tested = match has_default {
                    true => heads.len().saturating_sub(1),
                    false => heads.len(),
                };
                let groups = build_groups_from(heads, tested, 0, Vec::new());
                match groups.len() < 2 {
                    true => None,
                    false => match all_groups_total(&groups, totals) {
                        false => None,
                        true => Some(DecisionPlan {
                            groups,
                            has_default,
                        }),
                    },
                }
            }
        },
    }
}

fn build_groups_from(
    heads: &[DecisionHead],
    limit: usize,
    index: usize,
    mut groups: Vec<DecisionGroup>,
) -> Vec<DecisionGroup> {
    match index >= limit {
        true => groups,
        false => match heads.get(index) {
            None => groups,
            Some(&head) => {
                match find_group(&groups, head) {
                    Some(slot) =>
                    {
                        #[expect(
                            clippy::single_match,
                            reason = "match avoids an unreachable if-let branch counter after find_group"
                        )]
                        match groups.get_mut(slot) {
                            Some(group) => group.rows.push(index),
                            None => {}
                        }
                    }
                    None => {
                        groups.push(DecisionGroup {
                            head,
                            rows: vec![index],
                        });
                    }
                }
                build_groups_from(heads, limit, index.saturating_add(1), groups)
            }
        },
    }
}

/// Verifies a candidate grouping plan against `(heads, totals)` without
/// allocating — used when a caller builds groups via an O(1) hash map for
/// large matches (`wide-match/20k`).
///
/// Returns `true` iff:
/// 1. `heads.len() == totals.len()` and `validate_heads(heads) == Some(has_default)`;
/// 2. `groups.len() >= 2`;
/// 3. every group has a distinct non-`Any` head, non-empty strictly-increasing
///    rows `< tested` whose heads equal the group's head, and a total last row;
/// 4. total rows across all groups equals `tested` (so every tested arm appears
///    in exactly its own head's group, preserving first-match-wins).
pub fn verify_group_plan(
    heads: &[DecisionHead],
    totals: &[bool],
    groups: &[DecisionGroup],
    has_default: bool,
) -> bool {
    let tested = match has_default {
        true => heads.len().saturating_sub(1),
        false => heads.len(),
    };
    (heads.len() == totals.len())
        & (validate_heads(heads) == Some(has_default))
        & (groups.len() >= 2)
        & verify_groups_from(heads, totals, groups, tested, 0, 0)
}

fn group_last_is_total(rows: &[usize], totals: &[bool]) -> bool {
    match rows.last() {
        None => false,
        Some(&last_row) => match totals.get(last_row) {
            None => false,
            Some(&is_total) => is_total,
        },
    }
}

fn row_matches_head(heads: &[DecisionHead], row: usize, expected_head: DecisionHead) -> bool {
    match heads.get(row) {
        None => false,
        Some(&actual_head) => actual_head == expected_head,
    }
}

fn verify_groups_from(
    heads: &[DecisionHead],
    totals: &[bool],
    groups: &[DecisionGroup],
    tested: usize,
    index: usize,
    seen_count: usize,
) -> bool {
    match groups.get(index) {
        None => seen_count == tested,
        Some(group) => {
            let last_total = group_last_is_total(&group.rows, totals);
            let group_ok = (!group.head.is_any())
                & (!group.rows.is_empty())
                & (!has_duplicate_head(groups, group.head, index.saturating_add(1)))
                & verify_group_rows(heads, group.head, &group.rows, tested, 0, None)
                & last_total;
            group_ok
                & verify_groups_from(
                    heads,
                    totals,
                    groups,
                    tested,
                    index.saturating_add(1),
                    seen_count.saturating_add(group.rows.len()),
                )
        }
    }
}

fn has_duplicate_head(groups: &[DecisionGroup], target: DecisionHead, index: usize) -> bool {
    match groups.get(index) {
        None => false,
        Some(group) => {
            (group.head == target) | has_duplicate_head(groups, target, index.saturating_add(1))
        }
    }
}

fn verify_group_rows(
    heads: &[DecisionHead],
    expected_head: DecisionHead,
    rows: &[usize],
    tested: usize,
    index: usize,
    prev: Option<usize>,
) -> bool {
    match rows.get(index) {
        None => true,
        Some(&row) => {
            let order_ok = match prev {
                None => true,
                Some(p) => row > p,
            };
            let head_ok = row_matches_head(heads, row, expected_head);
            (row < tested)
                & order_ok
                & head_ok
                & verify_group_rows(
                    heads,
                    expected_head,
                    rows,
                    tested,
                    index.saturating_add(1),
                    Some(row),
                )
        }
    }
}

/// Checks whether collapsing a multi-arm group on `chosen_col` is valid:
/// every refutable field pattern across all rows lies in `chosen_col`, and no
/// row binds a variable in any field other than `chosen_col`.
///
/// `refutable_cols` and `binding_cols` are flat lists of field indices tested
/// refutably / bound across all rows in the group.
pub fn check_collapse_column(
    chosen_col: usize,
    refutable_cols: &[usize],
    binding_cols: &[usize],
) -> bool {
    all_equal_to(refutable_cols, chosen_col, 0) & all_equal_to(binding_cols, chosen_col, 0)
}

fn all_equal_to(cols: &[usize], expected: usize, index: usize) -> bool {
    match cols.get(index) {
        None => true,
        Some(&col) => (col == expected) & all_equal_to(cols, expected, index.saturating_add(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_groups_preserves_order_and_rejects_non_total_or_early_any() {
        let heads = [
            DecisionHead::Tag(0),
            DecisionHead::Tag(1),
            DecisionHead::Tag(0),
            DecisionHead::Any,
        ];
        let totals = [false, true, true, true];
        let plan = plan_groups(&heads, &totals).expect("valid grouping");
        assert!(plan.has_default);
        assert_eq!(plan.groups.len(), 2);
        assert_eq!(plan.groups[0].head, DecisionHead::Tag(0));
        assert_eq!(plan.groups[0].rows, vec![0, 2]);
        assert_eq!(plan.groups[1].head, DecisionHead::Tag(1));
        assert_eq!(plan.groups[1].rows, vec![1]);
        assert!(verify_group_plan(
            &heads,
            &totals,
            &plan.groups,
            plan.has_default
        ));

        // Non-total last arm of group 0 must be declined.
        let non_total = [false, true, false, true];
        assert!(plan_groups(&heads, &non_total).is_none());

        // Early Any must be declined.
        let early_any = [
            DecisionHead::Tag(0),
            DecisionHead::Any,
            DecisionHead::Tag(1),
        ];
        assert!(plan_groups(&early_any, &[true, true, true]).is_none());

        // Column collapse check.
        assert!(check_collapse_column(2, &[2, 2], &[2]));
        assert!(!check_collapse_column(2, &[2, 1], &[2]));
        assert!(!check_collapse_column(2, &[2], &[2, 0]));
    }
}
