//! `core/orderedmap`'s `seek` at `Int` keys and at `Str` keys, which a native
//! build answers from the runtime rather than from `seek`'s body.
//!
//! A lookup, an insert, a remove and a range all scan a node's keys with
//! `seek`. Compiled from its body, a debug build runs that scan a step at a
//! time through the frame, and a node's scan is most of what a lookup costs.
//! The runtime's `orderedmap.seekInt` and `orderedmap.seekStr` run the same
//! scan as one native loop. A release build inlines the body at `Int` keys,
//! so only its `Str` scan is the runtime's, and every other key type keeps
//! the body (`middle::use_runtime_seeks`).
//!
//! **Why it is correct.** Each runtime scan answers what `seek`'s body does at
//! its key type: from `at`, the first place whose key the sought one doesn't
//! compare above with the type's own `compare`, and whether it compared equal
//! there.

use super::Monomorphizer;
use crate::compiler::semantics::resolve::{Checked, Sym};
use crate::compiler::semantics::types::*;

/// `seek`, where this compilation loaded `core/orderedmap`.
pub(super) struct Seeks {
    seek: Option<FnId>,
}

impl Seeks {
    pub(super) fn find(checked: &Checked, module_paths: &[String]) -> Seeks {
        let seek = checked
            .scopes
            .entries()
            .find(|(id, _)| {
                module_paths
                    .get(id.index())
                    .is_some_and(|p| p == "core/orderedmap")
            })
            .and_then(|(_, scope)| match scope.own.get("seek") {
                Some(Sym::Fn(f)) => Some(*f),
                _ => None,
            });
        Seeks { seek }
    }
}

impl Monomorphizer<'_> {
    /// The runtime key of the scan that answers `id` at `targs`, where `id` is
    /// `seek` at `Int` or `Str` keys.
    pub(super) fn runtime_seek(&self, id: FnId, targs: &[Ty]) -> Option<&'static str> {
        if self.seeks.seek != Some(id) {
            return None;
        }
        let tables = &self.checked.tables;
        match targs {
            [k] if *k == tables.prim(Prim::I64) => Some("orderedmap.seekInt"),
            [k] if *k == tables.prim(Prim::Str) => Some("orderedmap.seekStr"),
            _ => None,
        }
    }
}
