//! One walk down a derived implementation's components, which asks each type
//! once.
//!
//! Whether a type satisfies a derived trait is a question about its
//! components, and about theirs in turn. A type reaches another along many
//! paths: `struct S3 { a: S2, b: Option<S1>, c: [S0] }` reaches `S0` through
//! `a`, `b` and `c`, and a chain of such types reaches its first one along a
//! number of paths that grows exponentially with the chain. A type the walk
//! has already found to pass is not walked again.
//!
//! A constructor already on the stack answers yes, because a recursive type's
//! answer depends on itself (see `Infer::satisfies`). So a pass may lean on
//! constructors above the type it was found for. It is kept with those
//! constructors, and taken again only where each of them is on the stack:
//! there, walking the type again would meet at least the same ones, and pass
//! again. A failure is never asked again, since every walk this serves stops
//! at its first one.

use crate::compiler::semantics::types::TyConId;
use crate::hash::Map;
use std::hash::Hash;

/// The state of one walk: the constructors on its stack, and the types `K`
/// (with whatever else decides the answer, such as the trait) found to pass.
/// Most walks enter no type, or no type within another, so what they keep
/// beyond the stack is made only once something needs it.
pub(crate) struct DerivedWalk<K> {
    stack: Vec<TyConId>,
    kept: Option<Box<Kept<K>>>,
    /// Types entered, counted for the profile.
    entered: usize,
}

struct Kept<K> {
    /// Each type found to pass, with the constructors above it that each pass
    /// leaned on.
    passed: Map<K, Vec<Vec<TyConId>>>,
    /// The constructors leaned on since the types on the stack were entered.
    leaned: Vec<TyConId>,
}

impl<K: Hash + Eq> DerivedWalk<K> {
    pub(crate) fn new() -> Self {
        DerivedWalk {
            stack: Vec::new(),
            kept: None,
            entered: 0,
        }
    }

    fn kept(&mut self) -> &mut Kept<K> {
        self.kept.get_or_insert_with(|| {
            Box::new(Kept {
                passed: Map::default(),
                leaned: Vec::new(),
            })
        })
    }

    /// Whether the type `key`, built with `con`, passes, where `components`
    /// says whether its components do, walking further through `self`.
    pub(crate) fn enter(
        &mut self,
        key: K,
        con: TyConId,
        components: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        self.entered = self.entered.saturating_add(1);
        if let Some(Kept { passed, leaned }) = self.kept.as_deref_mut() {
            let stack = &self.stack;
            if let Some(found) = passed
                .get(&key)
                .and_then(|passes| passes.iter().find(|l| l.iter().all(|c| stack.contains(c))))
            {
                leaned.extend_from_slice(found);
                return true;
            }
        }
        if self.stack.contains(&con) {
            self.kept().leaned.push(con);
            return true;
        }
        let mark = self.kept.as_ref().map_or(0, |k| k.leaned.len());
        let entered = self.entered;
        self.stack.push(con);
        let ok = components(self);
        self.stack.pop();
        // Components that entered nothing leaned on nothing, and a type that
        // passed with them costs no more to walk again than to keep. The
        // outermost type is never asked again in this walk.
        if self.entered == entered || self.stack.is_empty() {
            if let Some(k) = self.kept.as_deref_mut() {
                k.leaned.truncate(mark);
            }
            return ok;
        }
        let stack = std::mem::take(&mut self.stack);
        let kept = self.kept();
        // What this type leaned on from above it is what its walkers lean on.
        let mut above: Vec<TyConId> = kept
            .leaned
            .drain(mark..)
            .filter(|c| stack.contains(c))
            .collect();
        above.sort_unstable();
        above.dedup();
        kept.leaned.extend_from_slice(&above);
        if ok {
            kept.passed.entry(key).or_default().push(above);
        }
        self.stack = stack;
        ok
    }

    /// Ends the walk, counting the types it entered for the profile.
    pub(crate) fn finish(self) {
        if self.entered == 0 {
            // Most walks: nothing was entered, so nothing was allocated, and
            // the out-of-line drop is skipped.
            std::mem::forget(self);
            return;
        }
        crate::profile::work(crate::profile::Work::DerivedTypesWalked, self.entered);
    }
}
