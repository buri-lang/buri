//! Pure inlining local-id shifting and RC reference-counting lattice kernel
//! extracted to Lean 4 via Hax and called directly by
//! `crates/semantics/src/compiler/semantics/layered.rs` (`Shift::of`) and
//! `crates/middle/src/compiler/middle/rc.rs` (`join`).

/// Capture-avoiding local-id shift used when splicing a callee's local table
/// after a caller's `base` locals (`Shift::of`).
///
/// Returns `None` on `usize` overflow rather than silently wrapping or
/// colliding at `usize::MAX`.
pub fn shift_local_id(base: usize, local_id: usize) -> Option<usize> {
    base.checked_add(local_id)
}

/// Three-valued lattice for whether a type carries reference-counted heap
/// pointers (`No < Unknown < Yes`), matching `middle::rc::Answer`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum CountedAnswer {
    No,
    Unknown,
    Yes,
}

/// Binary join in the three-valued RC lattice `No < Unknown < Yes`.
pub fn join_counted_pair(lhs: CountedAnswer, rhs: CountedAnswer) -> CountedAnswer {
    match (lhs, rhs) {
        (CountedAnswer::Yes, _) | (_, CountedAnswer::Yes) => CountedAnswer::Yes,
        (CountedAnswer::Unknown, _) | (_, CountedAnswer::Unknown) => CountedAnswer::Unknown,
        (CountedAnswer::No, CountedAnswer::No) => CountedAnswer::No,
    }
}

/// Joins a slice of component RC answers: `Yes` if any component is `Yes`,
/// `Unknown` if none is `Yes` and some component is `Unknown`, and `No` only
/// when every component is `No`.
pub fn join_counted(parts: &[CountedAnswer]) -> CountedAnswer {
    let mut acc = CountedAnswer::No;
    let mut idx: usize = 0;
    while let Some(&part) = parts.get(idx) {
        acc = join_counted_pair(acc, part);
        if acc == CountedAnswer::Yes {
            return CountedAnswer::Yes;
        }
        idx = idx.saturating_add(1);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_and_rc_lattice_behave_cleanly() {
        assert_eq!(shift_local_id(10, 0), Some(10));
        assert_eq!(shift_local_id(10, 5), Some(15));
        assert_eq!(shift_local_id(usize::MAX, 1), None);

        assert_eq!(join_counted(&[]), CountedAnswer::No);
        assert_eq!(
            join_counted(&[CountedAnswer::No, CountedAnswer::Unknown]),
            CountedAnswer::Unknown
        );
        assert_eq!(
            join_counted(&[
                CountedAnswer::Unknown,
                CountedAnswer::Yes,
                CountedAnswer::No
            ]),
            CountedAnswer::Yes
        );
    }
}
