//! Verified linear / Perceus-style SSA IR ownership & reference-count verifier.
//!
//! Extracted to Lean 4 via Hax (`BuriKernel/Verification/RcIrProofs.lean`) to
//! prove memory safety (no use-after-free, no double-free, no freeing borrowed
//! values) and zero-leak soundness on normal returns.

/// Abstract ownership state of one SSA value slot along an execution path.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub struct SlotState {
    /// Number of owned reference counts held on this SSA value by the current
    /// function frame (`0` means no owned count is held).
    pub owned: u32,
    /// Whether this SSA value is validly borrowed from the caller or an
    /// enclosing live aggregate (readable without holding an owned count, and
    /// MUST NOT be decremented or consumed without an `IncRef`).
    pub borrowed: bool,
}

impl SlotState {
    pub const DEAD: SlotState = SlotState {
        owned: 0,
        borrowed: false,
    };

    pub const OWNED_ONE: SlotState = SlotState {
        owned: 1,
        borrowed: false,
    };

    pub const BORROWED: SlotState = SlotState {
        owned: 0,
        borrowed: true,
    };

    /// Whether the SSA value may be safely read (either owned or borrowed).
    #[inline]
    pub fn is_live(self) -> bool {
        (self.owned > 0) | self.borrowed
    }
}

/// One abstract RC-relevant SSA instruction.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum RcOp {
    /// Defines `dest` as a freshly allocated / newly owned heap value (`owned = 1`).
    Alloc { dest: usize },
    /// Defines `dest` as a non-counted scalar value (`owned = 0, borrowed = false`).
    DefScalar { dest: usize },
    /// Borrows `dest` from `source` (`source` must be live; `dest` becomes borrowed).
    BorrowFrom { dest: usize, source: usize },
    /// Reads `value` without changing ownership (`value` must be live).
    Read { value: usize },
    /// Increments the owned count of a live value (`value` must be live).
    IncRef { value: usize },
    /// Decrements the owned count of `value` (`owned >= 1`; forbids double-free
    /// and forbids decrementing borrowed-only values).
    DecRef { value: usize },
    /// Transfers one owned count of `value` to a callee or aggregate constructor
    /// (`owned >= 1`).
    Consume { value: usize },
    /// Unboxes a boxed payload: consumes 1 owned count of `source` and defines
    /// `dest` with `owned = 1`.
    Unbox { dest: usize, source: usize },
}

/// Block terminator for ownership / leak checking.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(Debug))]
pub enum RcTerm {
    /// Returns an owned counted value: consumes 1 count of `value`, then all
    /// remaining slots must have `owned == 0`.
    ReturnOwned { value: usize },
    /// Returns a lent value borrowed from a parameter: `value` must be live,
    /// and all slots must have `owned == 0`.
    ReturnLent { value: usize },
    /// Returns a scalar / unit value: all slots must have `owned == 0`.
    ReturnScalar,
    /// Aborts the program (`buri_abort` / unreachable): no leak obligation.
    Abort,
}

/// Applies one [`RcOp`] to `state`, returning `true` iff every ownership
/// precondition (liveness, non-zero owned count, no u32 overflow, valid slot
/// indices) holds.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on invariant checks"
)]
pub fn step_rc_op(state: &mut [SlotState], op: RcOp) -> bool {
    match op {
        RcOp::Alloc { dest } => match state.get_mut(dest) {
            None => false,
            Some(slot) => match slot.owned {
                0 => {
                    *slot = SlotState::OWNED_ONE;
                    true
                }
                _ => false,
            },
        },
        RcOp::DefScalar { dest } => match state.get_mut(dest) {
            None => false,
            Some(slot) => match slot.owned {
                0 => {
                    *slot = SlotState::DEAD;
                    true
                }
                _ => false,
            },
        },
        RcOp::BorrowFrom { dest, source } => match state.get(source) {
            None => false,
            Some(&src) => match src.is_live() {
                false => false,
                true => match state.get_mut(dest) {
                    None => false,
                    Some(slot) => match slot.owned {
                        0 => {
                            *slot = SlotState::BORROWED;
                            true
                        }
                        _ => false,
                    },
                },
            },
        },
        RcOp::Read { value } => match state.get(value) {
            None => false,
            Some(&slot) => slot.is_live(),
        },
        RcOp::IncRef { value } => match state.get_mut(value) {
            None => false,
            Some(slot) => match slot.is_live() {
                false => false,
                true => match slot.owned.checked_add(1) {
                    None => false,
                    Some(next) => {
                        slot.owned = next;
                        true
                    }
                },
            },
        },
        RcOp::DecRef { value } | RcOp::Consume { value } => match state.get_mut(value) {
            None => false,
            Some(slot) => match slot.owned {
                0 => false,
                _ => {
                    slot.owned = slot.owned.saturating_sub(1);
                    true
                }
            },
        },
        RcOp::Unbox { dest, source } => match dest == source {
            true => false,
            false => match state.get_mut(source) {
                None => false,
                Some(src) => match src.owned {
                    0 => false,
                    _ => {
                        src.owned = src.owned.saturating_sub(1);
                        match state.get_mut(dest) {
                            None => false,
                            Some(dst) => match dst.owned {
                                0 => {
                                    *dst = SlotState::OWNED_ONE;
                                    true
                                }
                                _ => false,
                            },
                        }
                    }
                },
            },
        },
    }
}

/// Returns `true` iff every slot in `state` has `owned == 0` (zero leaked
/// owned reference counts).
pub fn all_owned_released(state: &[SlotState]) -> bool {
    all_owned_released_from(state, 0)
}

fn all_owned_released_from(state: &[SlotState], index: usize) -> bool {
    match state.get(index) {
        None => true,
        Some(&slot) => (slot.owned == 0) & all_owned_released_from(state, index.saturating_add(1)),
    }
}

/// Checks a block terminator against the post-instruction ownership `state`.
pub fn check_rc_term(state: &mut [SlotState], term: RcTerm) -> bool {
    match term {
        RcTerm::ReturnOwned { value } => match step_rc_op(state, RcOp::Consume { value }) {
            false => false,
            true => all_owned_released(state),
        },
        RcTerm::ReturnLent { value } => match state.get(value) {
            None => false,
            Some(&slot) => match slot.is_live() {
                false => false,
                true => all_owned_released(state),
            },
        },
        RcTerm::ReturnScalar => all_owned_released(state),
        RcTerm::Abort => true,
    }
}

/// Verifies a sequence of [`RcOp`] instructions in order.
pub fn verify_rc_ops(state: &mut [SlotState], ops: &[RcOp]) -> bool {
    verify_rc_ops_from(state, ops, 0)
}

fn verify_rc_ops_from(state: &mut [SlotState], ops: &[RcOp], index: usize) -> bool {
    match ops.get(index) {
        None => true,
        Some(&op) => match step_rc_op(state, op) {
            false => false,
            true => verify_rc_ops_from(state, ops, index.saturating_add(1)),
        },
    }
}

/// Verifies an entire basic block's instruction list followed by its terminator.
pub fn verify_rc_block(state: &mut [SlotState], ops: &[RcOp], term: RcTerm) -> bool {
    match verify_rc_ops(state, ops) {
        false => false,
        true => check_rc_term(state, term),
    }
}

/// Checks that two ownership state vectors are element-for-element identical
/// (used at CFG join edges so all predecessors agree on block-entry ownership).
pub fn states_equal(left: &[SlotState], right: &[SlotState]) -> bool {
    (left.len() == right.len()) & states_equal_from(left, right, 0)
}

fn states_equal_from(left: &[SlotState], right: &[SlotState], index: usize) -> bool {
    match (left.get(index), right.get(index)) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(&l), Some(&r)) => (l == r) & states_equal_from(left, right, index.saturating_add(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc_verifier_accepts_balanced_and_rejects_uaf_double_free_and_leaks() {
        // Balanced: borrow param 0, incref it, return owned.
        let mut s = [SlotState::BORROWED, SlotState::DEAD];
        assert!(verify_rc_block(
            &mut s,
            &[RcOp::IncRef { value: 0 }],
            RcTerm::ReturnOwned { value: 0 },
        ));

        // Reject returning borrowed param without IncRef.
        let mut s = [SlotState::BORROWED];
        assert!(!verify_rc_block(
            &mut s,
            &[],
            RcTerm::ReturnOwned { value: 0 }
        ));

        // Reject double-free (two DecRefs on an OWNED_ONE value).
        let mut s = [SlotState::OWNED_ONE];
        assert!(!verify_rc_block(
            &mut s,
            &[RcOp::DecRef { value: 0 }, RcOp::DecRef { value: 0 }],
            RcTerm::ReturnScalar,
        ));

        // Reject use-after-free (Read after DecRef).
        let mut s = [SlotState::OWNED_ONE];
        assert!(!verify_rc_block(
            &mut s,
            &[RcOp::DecRef { value: 0 }, RcOp::Read { value: 0 }],
            RcTerm::ReturnScalar,
        ));

        // Reject leak (Alloc without DecRef or ReturnOwned).
        let mut s = [SlotState::DEAD];
        assert!(!verify_rc_block(
            &mut s,
            &[RcOp::Alloc { dest: 0 }],
            RcTerm::ReturnScalar,
        ));

        // Abort path does not complain about unreleased locals.
        let mut s = [SlotState::OWNED_ONE];
        assert!(verify_rc_block(&mut s, &[], RcTerm::Abort));
    }
}
