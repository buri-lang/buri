//! Pure lock-free signal/PID handoff state machine extracted to Lean 4 via Hax
//! and called directly by `cli/src/commands/run.rs::stopping`.
//!
//! State encoding in the single atomic `i32` word:
//! - `0`: no child spawned yet, no signal arrived yet;
//! - `< 0`: no child spawned yet, pending signal `-state` recorded;
//! - `> 0`: child process with pid `state` has been spawned.

/// State transition when a signal `sig` arrives while the shared atomic word
/// holds `state`.
///
/// Returns `(new_state, pid_to_signal)`. Never returns `Some(0)`: a positive
/// `state` is forwarded unchanged as `Some(state)`, and any non-positive
/// `state` records a positive `sig` negated without signaling any process.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on signal state transition"
)]
pub fn on_signal_in_state(state: i32, sig: i32) -> (i32, Option<i32>) {
    match state > 0 {
        true => (state, Some(state)),
        false => match sig > 0 {
            true => (0_i32.saturating_sub(sig), None),
            false => (state, None),
        },
    }
}

/// State transition when the child process spawns with process id `pid` while
/// the shared atomic word holds `state`.
///
/// Returns `(new_state, sig_to_deliver_immediately)`:
/// - If `pid <= 0`, refuses to publish an invalid pid (`new_state = 0`, `None`).
/// - If `pid > 0` and `state < 0`, publishes `pid` and returns the pending
///   signal `Some(state.saturating_neg())` for immediate delivery.
/// - If `pid > 0` and `state >= 0`, publishes `pid` with `None`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on spawn state transition"
)]
pub fn on_spawn_in_state(state: i32, pid: i32) -> (i32, Option<i32>) {
    match pid > 0 {
        false => (0, None),
        true => match state < 0 {
            true => (pid, Some(0_i32.saturating_sub(state))),
            false => (pid, None),
        },
    }
}

/// Maps a child's wait status (`exited`, `signaled`) to the shell exit code:
/// the program's exit code if it exited normally, or `128 + sig` if ended by a
/// signal.
#[inline]
pub fn wait_exit_code(exited: Option<i32>, signaled: Option<i32>) -> i32 {
    match exited {
        Some(code) => code,
        None => match signaled {
            Some(sig) => 128_i32.saturating_add(sig),
            None => 128,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_handoff_both_interleavings_and_guards() {
        // Interleaving 1: signal before spawn.
        let (s1, p1) = on_signal_in_state(0, 15);
        assert_eq!(s1, -15);
        assert_eq!(p1, None);
        let (s2, sig2) = on_spawn_in_state(s1, 4242);
        assert_eq!(s2, 4242);
        assert_eq!(sig2, Some(15));

        // Interleaving 2: spawn before signal.
        let (s3, sig3) = on_spawn_in_state(0, 4242);
        assert_eq!(s3, 4242);
        assert_eq!(sig3, None);
        let (s4, p4) = on_signal_in_state(s3, 15);
        assert_eq!(s4, 4242);
        assert_eq!(p4, Some(4242));

        // Double signal before spawn: second updates pending signal, still no pid.
        let (sd1, pd1) = on_signal_in_state(0, 2);
        assert_eq!((sd1, pd1), (-2, None));
        let (sd2, pd2) = on_signal_in_state(sd1, 15);
        assert_eq!((sd2, pd2), (-15, None));
        let (sd3, sig_d3) = on_spawn_in_state(sd2, 4242);
        assert_eq!((sd3, sig_d3), (4242, Some(15)));

        // Non-positive signal ignored when no child exists.
        assert_eq!(on_signal_in_state(0, 0), (0, None));
        assert_eq!(on_signal_in_state(-15, -1), (-15, None));

        // pid <= 0 guard: never publishes 0 or negative pid, never delivers signal.
        assert_eq!(on_spawn_in_state(-15, 0), (0, None));
        assert_eq!(on_spawn_in_state(-15, -5), (0, None));

        // Exit code mapping.
        assert_eq!(wait_exit_code(Some(0), None), 0);
        assert_eq!(wait_exit_code(Some(42), Some(15)), 42);
        assert_eq!(wait_exit_code(None, Some(15)), 143);
        assert_eq!(wait_exit_code(None, Some(2)), 130);
        assert_eq!(wait_exit_code(None, None), 128);
    }
}
