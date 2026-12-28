//! Pure LLVM argument-based pointer provenance (`noalias` / `argmem`) and
//! unique owned-list mutation guard kernels extracted to Lean 4 via Hax and
//! called directly by `crates/llvm/src/compiler/backend/llvm/{emit.rs, attrs.rs, owned.rs}`.

/// Classification of an IR instruction for LLVM LangRef argument-based
/// pointer provenance (`emit::argument_based`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum ArgProvenanceKind {
    /// Allocates fresh memory, loads from memory, unboxes a boxed member,
    /// boxes an enum payload, or calls out: result is never argument-based.
    FreshOrLoad,
    /// Assembles or projects registers without loading from memory: result
    /// is argument-based iff every operand is argument-based.
    PropagateAll,
}

/// Instruction-level transfer function for `argument_based`:
/// returns `true` iff the instruction's destination remains based on a
/// function parameter under LLVM LangRef Pointer Aliasing Rules.
#[inline]
pub fn arg_based_transfer(kind: ArgProvenanceKind, all_operands_based: bool) -> bool {
    match kind {
        ArgProvenanceKind::FreshOrLoad => false,
        ArgProvenanceKind::PropagateAll => all_operands_based,
    }
}

/// Monotone greatest-fixpoint descent step (`true -> false` only) for
/// `argument_based`: returns `(next_based, changed)`.
#[inline]
pub fn arg_based_meet(current: bool, incoming: bool) -> (bool, bool) {
    let next = current & incoming;
    let changed = current & !incoming;
    (next, changed)
}

/// Verifies whether a value may be treated as argument-based under LLVM
/// LangRef Pointer Aliasing Rules: either it is an entry parameter, or it is
/// produced by a provenance-preserving operation whose operands and incoming
/// block-parameter arguments are all argument-based.
#[inline]
pub fn verify_argument_based_noalias(
    is_entry_param: bool,
    kind: ArgProvenanceKind,
    all_operands_based: bool,
    all_incoming_based: bool,
) -> bool {
    is_entry_param | (arg_based_transfer(kind, all_operands_based) & all_incoming_based)
}

/// Memory-effect classification for a single memory access in `emit::local`:
/// given whether the accessed pointer is `argument_based` and whether the
/// access writes (`IncRef` / `DecRef`) or only reads (`ArrayGet` / unboxed
/// projection), returns `(writes_args, reads_far, writes_far)`.
#[inline]
pub fn arg_based_mem_access(value_is_arg_based: bool, is_write: bool) -> (bool, bool, bool) {
    let writes_args = is_write & value_is_arg_based;
    let reads_far = !value_is_arg_based;
    let writes_far = is_write & !value_is_arg_based;
    (writes_args, reads_far, writes_far)
}

/// Whether a function's return value may receive LLVM `noalias`:
/// requires a single pointer return and `!facts.lends`.
#[inline]
pub fn return_noalias_allowed(ret_count: usize, ret_is_pointer: bool, lends: bool) -> bool {
    (ret_count == 1) & ret_is_pointer & !lends
}

/// Whether a function's sole pointer parameter may receive LLVM `noalias`:
/// requires exactly one pointer parameter and no `sret` parameter.
#[inline]
pub fn single_pointer_param_noalias_allowed(pointer_param_count: usize, has_sret: bool) -> bool {
    (pointer_param_count == 1) & !has_sret
}

/// Ownership status of a list-producing operation (`Splice` or `Call`)
/// given its `fresh` and `keeps` flags (`owned::find`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum ListResultOwnership {
    /// Result is guaranteed freshly held once (`rc == 1`).
    Fresh,
    /// Result inherits unique ownership whenever its input list is uniquely held.
    FollowsInput,
    /// Result ownership is not tracked as uniquely held.
    Untracked,
}

/// Classifies the ownership of a list-producing operation's result.
#[inline]
pub fn classify_list_result(is_fresh: bool, keeps: bool) -> ListResultOwnership {
    match (is_fresh, keeps) {
        (true, _) => ListResultOwnership::Fresh,
        (false, true) => ListResultOwnership::FollowsInput,
        (false, false) => ListResultOwnership::Untracked,
    }
}

/// Whether a list value becomes potentially shared due to any aliasing or
/// control-flow disqualification: an extra operand use, duplicate argument on
/// one CFG edge, a non-jump terminator reaching the parameter, or a second
/// splice reachable without redefining the list.
#[inline]
pub fn list_becomes_shared(
    extra_operand_use: bool,
    duplicate_edge_arg: bool,
    non_jump_param: bool,
    splice_conflict: bool,
) -> bool {
    extra_operand_use | duplicate_edge_arg | non_jump_param | splice_conflict
}

/// Whether two splices of the same list conflict (same block, or either block
/// reaches the other without passing through the list's definition).
#[inline]
pub fn is_splice_conflict(same_block: bool, fwd_reaches: bool, bwd_reaches: bool) -> bool {
    same_block | fwd_reaches | bwd_reaches
}

/// Verifies whether a list value is uniquely owned (safe for in-place mutation
/// without a runtime refcount check): it must be freshly allocated or entered
/// as a uniquely-owned parameter and never marked shared.
#[inline]
pub fn verify_unique_list_use(is_fresh_or_entered: bool, is_shared: bool) -> bool {
    is_fresh_or_entered & !is_shared
}

/// Whether a block parameter is eligible to participate in unique-list
/// propagation (`owned::find`).
#[inline]
pub fn is_list_param_eligible(is_list: bool, is_shared: bool) -> bool {
    is_list & !is_shared
}

/// Whether a `follows` destination may be promoted into `known` during the
/// `owned::find` fixpoint: its input list is uniquely held at join points, and
/// the destination is neither shared nor already known.
#[inline]
pub fn can_promote_following_list(input_joined: bool, dest_shared: bool, dest_known: bool) -> bool {
    input_joined & !dest_shared & !dest_known
}

/// Whether a flagged loop-header list parameter is worth taking over on
/// non-unique entry edges (`owned::held_once`): it must reach a splice, and
/// either be passed to a callee that takes it over or not be a walk loop that
/// may exit early on an element read before splicing.
#[inline]
pub fn is_useful_loop_param(is_spliced: bool, is_called: bool, is_walk_loop: bool) -> bool {
    is_spliced & (is_called | !is_walk_loop)
}

/// Whether a function's `held` list parameter benefits from a caller-owned
/// specialization (`owned::Owned::takes`): the parameter must be both uniquely
/// safe and actually spliced.
#[inline]
pub fn is_held_param_taken(is_safe: bool, is_spliced: bool) -> bool {
    is_safe & is_spliced
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_based_transfer_and_meet_truth_table() {
        assert!(!arg_based_transfer(ArgProvenanceKind::FreshOrLoad, true));
        assert!(!arg_based_transfer(ArgProvenanceKind::FreshOrLoad, false));
        assert!(arg_based_transfer(ArgProvenanceKind::PropagateAll, true));
        assert!(!arg_based_transfer(ArgProvenanceKind::PropagateAll, false));

        assert_eq!(arg_based_meet(true, true), (true, false));
        assert_eq!(arg_based_meet(true, false), (false, true));
        assert_eq!(arg_based_meet(false, true), (false, false));
        assert_eq!(arg_based_meet(false, false), (false, false));

        assert!(verify_argument_based_noalias(
            true,
            ArgProvenanceKind::FreshOrLoad,
            false,
            false
        ));
        assert!(verify_argument_based_noalias(
            false,
            ArgProvenanceKind::PropagateAll,
            true,
            true
        ));
        assert!(!verify_argument_based_noalias(
            false,
            ArgProvenanceKind::FreshOrLoad,
            true,
            true
        ));
        assert!(!verify_argument_based_noalias(
            false,
            ArgProvenanceKind::PropagateAll,
            false,
            true
        ));
        assert!(!verify_argument_based_noalias(
            false,
            ArgProvenanceKind::PropagateAll,
            true,
            false
        ));
    }

    #[test]
    fn argument_based_mem_access_and_noalias_rules() {
        assert_eq!(arg_based_mem_access(true, true), (true, false, false));
        assert_eq!(arg_based_mem_access(false, true), (false, true, true));
        assert_eq!(arg_based_mem_access(true, false), (false, false, false));
        assert_eq!(arg_based_mem_access(false, false), (false, true, false));

        assert!(return_noalias_allowed(1, true, false));
        assert!(!return_noalias_allowed(0, true, false));
        assert!(!return_noalias_allowed(2, true, false));
        assert!(!return_noalias_allowed(1, false, false));
        assert!(!return_noalias_allowed(1, true, true));

        assert!(single_pointer_param_noalias_allowed(1, false));
        assert!(!single_pointer_param_noalias_allowed(0, false));
        assert!(!single_pointer_param_noalias_allowed(2, false));
        assert!(!single_pointer_param_noalias_allowed(1, true));
    }

    #[test]
    fn unique_owned_list_guards() {
        assert_eq!(classify_list_result(true, true), ListResultOwnership::Fresh);
        assert_eq!(
            classify_list_result(true, false),
            ListResultOwnership::Fresh
        );
        assert_eq!(
            classify_list_result(false, true),
            ListResultOwnership::FollowsInput
        );
        assert_eq!(
            classify_list_result(false, false),
            ListResultOwnership::Untracked
        );

        assert!(!list_becomes_shared(false, false, false, false));
        assert!(list_becomes_shared(true, false, false, false));
        assert!(list_becomes_shared(false, true, false, false));
        assert!(list_becomes_shared(false, false, true, false));
        assert!(list_becomes_shared(false, false, false, true));

        assert!(!is_splice_conflict(false, false, false));
        assert!(is_splice_conflict(true, false, false));
        assert!(is_splice_conflict(false, true, false));
        assert!(is_splice_conflict(false, false, true));

        assert!(verify_unique_list_use(true, false));
        assert!(!verify_unique_list_use(true, true));
        assert!(!verify_unique_list_use(false, false));

        assert!(is_list_param_eligible(true, false));
        assert!(!is_list_param_eligible(false, false));
        assert!(!is_list_param_eligible(true, true));

        assert!(can_promote_following_list(true, false, false));
        assert!(!can_promote_following_list(false, false, false));
        assert!(!can_promote_following_list(true, true, false));
        assert!(!can_promote_following_list(true, false, true));

        assert!(is_useful_loop_param(true, true, true));
        assert!(is_useful_loop_param(true, false, false));
        assert!(!is_useful_loop_param(true, false, true));
        assert!(!is_useful_loop_param(false, true, false));

        assert!(is_held_param_taken(true, true));
        assert!(!is_held_param_taken(true, false));
        assert!(!is_held_param_taken(false, true));
    }
}
