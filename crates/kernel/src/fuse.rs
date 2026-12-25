//! Pure shortcut-fusion combinator classification and admissibility kernel
//! extracted to Lean 4 via Hax and called directly by
//! `crates/middle/src/compiler/middle/fuse.rs`.

/// Context-free `core/list` combinators participating in shortcut fusion.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum Combinator {
    Map,
    Filter,
    Fold,
    Count,
    Any,
    All,
}

/// Argument position of the step lambda in each combinator's call signature.
///
/// - `map(self, ctx, f)` and `filter(self, ctx, keep)` take the step at index 2.
/// - `fold(self, f, init)`, `count(self, pred)`, `any(self, pred)`, and
///   `all(self, pred)` take the step at index 1.
pub fn step_arg_index(combinator: Combinator) -> usize {
    match combinator {
        Combinator::Map | Combinator::Filter => 2,
        Combinator::Fold | Combinator::Count | Combinator::Any | Combinator::All => 1,
    }
}

/// Whether `combinator` produces an intermediate list that can be fused into an
/// enclosing consumer (`Map` or `Filter` only — never `Fold`, `Count`, `Any`,
/// or `All`).
pub fn is_list_producer(combinator: Combinator) -> bool {
    matches!(combinator, Combinator::Map | Combinator::Filter)
}

/// Whether `consumer(producer(xs, ..), ..)` is a valid shortcut fusion.
///
/// Only `Map` and `Filter` are list producers, and `(Filter, Map)` and
/// `(Map, Filter)` do not fuse (the first would return source elements instead
/// of mapped elements; the second changes output length).
pub fn can_fuse_pair(consumer: Combinator, producer: Combinator) -> bool {
    if !is_list_producer(producer) {
        return false;
    }
    !matches!(
        (consumer, producer),
        (Combinator::Filter, Combinator::Map) | (Combinator::Map, Combinator::Filter)
    )
}

/// Whether `consumer` is a scalar-reducing combinator (`Fold`, `Count`, `Any`,
/// or `All`) that consumes a list without allocating one of the same length.
pub fn is_reducing_consumer(combinator: Combinator) -> bool {
    matches!(
        combinator,
        Combinator::Fold | Combinator::Count | Combinator::Any | Combinator::All
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fusion_admissibility_rejects_non_producers_and_cross_map_filter() {
        assert!(can_fuse_pair(Combinator::Map, Combinator::Map));
        assert!(can_fuse_pair(Combinator::Filter, Combinator::Filter));
        assert!(can_fuse_pair(Combinator::Fold, Combinator::Map));
        assert!(can_fuse_pair(Combinator::Fold, Combinator::Filter));
        assert!(can_fuse_pair(Combinator::Count, Combinator::Map));
        assert!(can_fuse_pair(Combinator::Count, Combinator::Filter));
        assert!(can_fuse_pair(Combinator::Any, Combinator::Map));
        assert!(can_fuse_pair(Combinator::All, Combinator::Filter));

        assert!(!can_fuse_pair(Combinator::Filter, Combinator::Map));
        assert!(!can_fuse_pair(Combinator::Map, Combinator::Filter));
        assert!(!can_fuse_pair(Combinator::Map, Combinator::Fold));
        assert!(!can_fuse_pair(Combinator::Count, Combinator::Fold));
        assert!(!is_list_producer(Combinator::Fold));
    }
}
