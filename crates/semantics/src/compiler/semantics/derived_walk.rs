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
//! A type already on the stack answers yes, because a recursive type's answer
//! depends on itself (see `Infer::satisfies`). It is the type that counts, not
//! its constructor: `Option<Option<fn() => Int>>` holds an `Option<fn() =>
//! Int>`, which is another question with another answer. A constructor that
//! comes back holding a larger type, as `Nest<T>` holding a `Nest<[T]>`, would
//! never come back to the same one, so that answers yes too.
//!
//! So a pass may lean on types above the one it was found for. It is kept with
//! those types, and taken again only where each of them is on the stack: there,
//! walking the type again would meet at least the same ones, and pass again. A
//! failure is never asked again, since every walk this serves stops at its
//! first one.

use crate::compiler::semantics::types::{Ty, TyConId, TyKind};
use crate::hash::Map;
use std::hash::Hash;

/// The state of one walk: the types on its stack, and the types `K` (with
/// whatever else decides the answer, such as the trait) found to pass. Most
/// walks enter no type, or no type within another, so what they keep beyond
/// the stack is made only once something needs it.
pub(crate) struct DerivedWalk<K> {
    /// Each type entered and not yet left, with its key and constructor.
    stack: Vec<(K, Ty, TyConId)>,
    kept: Option<Box<Kept<K>>>,
    /// Types entered, counted for the profile.
    entered: usize,
}

struct Kept<K> {
    /// Each type found to pass, with the keys above it that each pass leaned
    /// on.
    passed: Map<K, Vec<Vec<K>>>,
    /// The keys leaned on since the types on the stack were entered.
    leaned: Vec<K>,
}

impl<K: Hash + Eq + Copy> DerivedWalk<K> {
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

    /// Whether `ty`, asked as `key` and built with `con`, passes, where
    /// `components` says whether its components do, walking further through
    /// `self`.
    pub(crate) fn enter(
        &mut self,
        key: K,
        ty: Ty,
        con: TyConId,
        components: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        self.entered = self.entered.saturating_add(1);
        if let Some(Kept { passed, leaned }) = self.kept.as_deref_mut() {
            let stack = &self.stack;
            if let Some(found) = passed.get(&key).and_then(|passes| {
                passes
                    .iter()
                    .find(|l| l.iter().all(|k| stack.iter().any(|e| e.0 == *k)))
            }) {
                leaned.extend_from_slice(found);
                return true;
            }
        }
        if let Some(above) = self.assumed(key, ty, con) {
            self.kept().leaned.push(above);
            return true;
        }
        let mark = self.kept.as_ref().map_or(0, |k| k.leaned.len());
        let entered = self.entered;
        self.stack.push((key, ty, con));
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
        let mut above: Vec<K> = Vec::new();
        for k in kept.leaned.drain(mark..) {
            if !above.contains(&k) && stack.iter().any(|e| e.0 == k) {
                above.push(k);
            }
        }
        kept.leaned.extend_from_slice(&above);
        if ok {
            kept.passed.entry(key).or_default().push(above);
        }
        self.stack = stack;
        ok
    }

    /// The key on the stack whose answer `ty`'s depends on: `ty` itself, or
    /// the nearest type of `con` when `ty` is larger than it.
    fn assumed(&self, key: K, ty: Ty, con: TyConId) -> Option<K> {
        if self.stack.iter().any(|e| e.0 == key) {
            return Some(key);
        }
        let (above, outer, _) = self.stack.iter().rev().find(|e| e.2 == con)?;
        (size(ty) > size(*outer)).then_some(*above)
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

/// How many types `ty` is built of, itself included.
pub(crate) fn size(ty: Ty) -> usize {
    let sum = |parts: &mut dyn Iterator<Item = &Ty>| {
        parts.fold(1usize, |n, p| n.saturating_add(size(*p)))
    };
    match ty.kind() {
        TyKind::Con(_, args) | TyKind::Tuple(args) | TyKind::Ctx(_, args) => sum(&mut args.iter()),
        TyKind::Array(e) => sum(&mut std::iter::once(e)),
        TyKind::Fn(params, ret) => sum(&mut params.iter().chain(std::iter::once(ret))),
        _ => 1,
    }
}
