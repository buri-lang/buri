//! Pure graph, dominator, reachability, and Horn-clause inhabitation kernels
//! extracted to Lean 4 via Hax and called directly by `middle::ir`,
//! `middle::dce`, and `semantics::resolve::constructible`.

/// Preorder/postorder DFS interval dominance check (`a` dominates `b` iff both
/// are reachable and `[pre_b, post_b]` lies inside `[pre_a, post_a]`).
#[inline]
pub fn dom_interval_contains(
    a_reachable: bool,
    b_reachable: bool,
    pre_a: usize,
    post_a: usize,
    pre_b: usize,
    post_b: usize,
) -> bool {
    a_reachable & b_reachable & (pre_a <= pre_b) & (post_b <= post_a)
}

/// Cooper-Harvey-Kennedy immediate-dominator intersection step.
///
/// Walks `finger1` and `finger2` up the `idom` array toward the root while
/// their postorder numbers differ, returning their lowest common dominator
/// within `fuel` steps (or `None` if an index is out of bounds or fuel runs out).
#[inline(never)]
pub fn chk_intersect(
    po: &[usize],
    idom: &[usize],
    mut finger1: usize,
    mut finger2: usize,
    mut fuel: usize,
) -> Option<usize> {
    while finger1 != finger2 {
        match fuel {
            0 => return None,
            _ => {
                fuel = fuel.saturating_sub(1);
                let po1 = *po.get(finger1)?;
                let po2 = *po.get(finger2)?;
                match (po1 < po2, po2 < po1) {
                    (true, _) => finger1 = *idom.get(finger1)?,
                    (false, true) => finger2 = *idom.get(finger2)?,
                    (false, false) => return None,
                }
            }
        }
    }
    Some(finger1)
}

/// Helper reading a `usize` slice entry with a fallback value.
fn slice_get_usize_or(slice: &[usize], idx: usize, fallback: usize) -> usize {
    match slice.get(idx) {
        Some(&val) => val,
        None => fallback,
    }
}

/// Marks `slice[idx] = true` if in bounds and currently `false`, returning
/// whether the slot changed from `false` to `true`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on bounds checks"
)]
pub fn mark_bool_slot(slice: &mut [bool], idx: usize) -> bool {
    match slice.get_mut(idx) {
        Some(slot) => match *slot {
            false => {
                *slot = true;
                true
            }
            true => false,
        },
        None => false,
    }
}

/// Marks every target in `adj_targets[start..end]` inside `next`, returning
/// whether any slot changed from `false` to `true`.
pub fn mark_edge_range(next: &mut [bool], adj_targets: &[usize], start: usize, end: usize) -> bool {
    let sentinel = next.len();
    let mut changed = false;
    let mut edge_idx = start;
    while edge_idx < end {
        let target = slice_get_usize_or(adj_targets, edge_idx, sentinel);
        changed |= mark_bool_slot(next, target);
        edge_idx = edge_idx.saturating_add(1);
    }
    changed
}

/// One expansion step of flat CSR reachability: given the current `reached`
/// bitset, marks every outgoing neighbor of every currently reached node,
/// returning `(next_reached, changed)`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters in CSR reachability"
)]
pub fn reach_step(
    reached: &[bool],
    adj_offsets: &[usize],
    adj_targets: &[usize],
) -> (Vec<bool>, bool) {
    let mut next: Vec<bool> = reached.to_vec();
    let targets_len = adj_targets.len();
    let mut changed = false;
    let mut node: usize = 0;
    while let Some(&is_reached) = reached.get(node) {
        match is_reached {
            true => {
                let start = slice_get_usize_or(adj_offsets, node, targets_len);
                let end = slice_get_usize_or(adj_offsets, node.saturating_add(1), targets_len);
                changed |= mark_edge_range(&mut next, adj_targets, start, end);
            }
            false => {}
        }
        node = node.saturating_add(1);
    }
    (next, changed)
}

/// Computes all nodes reachable from `roots` in a finite directed graph encoded
/// as compressed sparse rows (`adj_offsets` of length `num_nodes + 1`,
/// `adj_targets` holding outgoing edge targets).
#[inline(never)]
pub fn reach_from(
    num_nodes: usize,
    adj_offsets: &[usize],
    adj_targets: &[usize],
    roots: &[usize],
) -> Vec<bool> {
    let mut reached: Vec<bool> = Vec::with_capacity(num_nodes);
    let mut fill_idx: usize = 0;
    while fill_idx < num_nodes {
        reached.push(false);
        fill_idx = fill_idx.saturating_add(1);
    }
    let mut root_idx: usize = 0;
    while let Some(&root) = roots.get(root_idx) {
        let _ = mark_bool_slot(&mut reached, root);
        root_idx = root_idx.saturating_add(1);
    }
    reach_fixpoint_loop(reached, adj_offsets, adj_targets, num_nodes)
}

fn reach_fixpoint_loop(
    reached: Vec<bool>,
    adj_offsets: &[usize],
    adj_targets: &[usize],
    remaining: usize,
) -> Vec<bool> {
    match remaining == 0 {
        true => reached,
        false => {
            let (next, changed) = reach_step(&reached, adj_offsets, adj_targets);
            match changed {
                false => next,
                true => {
                    reach_fixpoint_loop(next, adj_offsets, adj_targets, remaining.saturating_sub(1))
                }
            }
        }
    }
}

/// Checks whether every dependency in `clause_deps[start..end]` is currently
/// marked `true` in `inhabited`.
pub fn all_deps_inhabited(
    inhabited: &[bool],
    clause_deps: &[usize],
    start: usize,
    end: usize,
) -> bool {
    all_deps_inhabited_from(inhabited, clause_deps, start, end)
}

fn all_deps_inhabited_from(
    inhabited: &[bool],
    clause_deps: &[usize],
    dep_idx: usize,
    end: usize,
) -> bool {
    match dep_idx < end {
        false => true,
        true => match clause_deps.get(dep_idx) {
            Some(&dep) => match inhabited.get(dep) {
                Some(&true) => {
                    all_deps_inhabited_from(inhabited, clause_deps, dep_idx.saturating_add(1), end)
                }
                _ => false,
            },
            None => false,
        },
    }
}

/// One monotone fixpoint step of Horn-clause type inhabitation (constructibility):
/// marks `head` inhabited whenever a constructor/variant clause has all of its
/// field dependencies already inhabited.
pub fn inhabitation_step(
    inhabited: &[bool],
    clause_heads: &[usize],
    clause_dep_offsets: &[usize],
    clause_deps: &[usize],
) -> (Vec<bool>, bool) {
    let next: Vec<bool> = inhabited.to_vec();
    let deps_len = clause_deps.len();
    inhabitation_step_from(
        inhabited,
        clause_heads,
        clause_dep_offsets,
        clause_deps,
        deps_len,
        0,
        next,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn inhabitation_step_from(
    inhabited: &[bool],
    clause_heads: &[usize],
    clause_dep_offsets: &[usize],
    clause_deps: &[usize],
    deps_len: usize,
    clause_idx: usize,
    mut next: Vec<bool>,
    changed: bool,
) -> (Vec<bool>, bool) {
    match clause_heads.get(clause_idx) {
        None => (next, changed),
        Some(&head) => {
            let start = slice_get_usize_or(clause_dep_offsets, clause_idx, deps_len);
            let next_idx = clause_idx.saturating_add(1);
            let end = slice_get_usize_or(clause_dep_offsets, next_idx, deps_len);
            let next_changed = match all_deps_inhabited(inhabited, clause_deps, start, end) {
                true => changed | mark_bool_slot(&mut next, head),
                false => changed,
            };
            inhabitation_step_from(
                inhabited,
                clause_heads,
                clause_dep_offsets,
                clause_deps,
                deps_len,
                next_idx,
                next,
                next_changed,
            )
        }
    }
}

/// Computes the least fixed point of Horn-clause type inhabitation in at most
/// `num_types` iterations.
#[inline(never)]
pub fn inhabitation_fixpoint(
    num_types: usize,
    clause_heads: &[usize],
    clause_dep_offsets: &[usize],
    clause_deps: &[usize],
) -> Vec<bool> {
    let inhabited = fill_false_vec(Vec::with_capacity(num_types), num_types);
    inhabitation_fixpoint_loop(
        inhabited,
        clause_heads,
        clause_dep_offsets,
        clause_deps,
        num_types,
    )
}

fn fill_false_vec(mut acc: Vec<bool>, remaining: usize) -> Vec<bool> {
    match remaining == 0 {
        true => acc,
        false => {
            acc.push(false);
            fill_false_vec(acc, remaining.saturating_sub(1))
        }
    }
}

fn inhabitation_fixpoint_loop(
    inhabited: Vec<bool>,
    clause_heads: &[usize],
    clause_dep_offsets: &[usize],
    clause_deps: &[usize],
    remaining: usize,
) -> Vec<bool> {
    match remaining == 0 {
        true => inhabited,
        false => {
            let (next, changed) =
                inhabitation_step(&inhabited, clause_heads, clause_dep_offsets, clause_deps);
            match changed {
                false => next,
                true => inhabitation_fixpoint_loop(
                    next,
                    clause_heads,
                    clause_dep_offsets,
                    clause_deps,
                    remaining.saturating_sub(1),
                ),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chk_intersect_finds_lca() {
        // Tree: 0 -> 1, 0 -> 2, 1 -> 3; postorder: 3:0, 1:1, 2:2, 0:3
        let po = [3, 1, 2, 0];
        let idom = [0, 0, 0, 1];
        assert_eq!(chk_intersect(&po, &idom, 3, 2, 8), Some(0));
        assert_eq!(chk_intersect(&po, &idom, 3, 1, 8), Some(1));
    }

    #[test]
    fn reach_and_inhabitation_work_on_cycles() {
        // 0 -> 1 -> 2, 3 isolated
        let offsets = [0, 1, 2, 2, 2];
        let targets = [1, 2];
        assert_eq!(
            reach_from(4, &offsets, &targets, &[0]),
            vec![true, true, true, false]
        );

        // Type 0: base () (0 deps), Type 1: needs Type 0, Type 2: needs Type 2 (uninhabited)
        let heads = [0, 1, 2];
        let dep_offsets = [0, 0, 1, 2];
        let deps = [0, 2];
        assert_eq!(
            inhabitation_fixpoint(3, &heads, &dep_offsets, &deps),
            vec![true, true, false]
        );
    }
}
