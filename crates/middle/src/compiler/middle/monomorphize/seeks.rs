//! `core/orderedmap`'s `seek` at keys the runtime can compare, which a native
//! build answers from the runtime rather than from `seek`'s body.
//!
//! A lookup, an insert, a remove and a range all scan a node's keys with
//! `seek`. Compiled from its body, a debug build runs that scan a step at a
//! time through the frame, and a node's scan is most of what a lookup costs.
//! The runtime runs the same scan as one native loop at `Int` and `Str` keys,
//! and at a struct deriving `Ordered` whose fields come down to `Int`s alone
//! or `Str`s alone, such as `struct Id(Str)` or `struct At { time: Int, seq:
//! Int }`. A key of one word is passed as that word, which a struct of one
//! field is laid out as; a wider struct is read through its address. A
//! release build inlines the body where it compares `Int`s, so only its scans
//! of `Str`s are the runtime's, and every other key type keeps the body
//! (`middle::use_runtime_seeks`).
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
    /// `seek` at a key the runtime can compare ([`Self::compared_as`]).
    pub(super) fn runtime_seek(&self, id: FnId, targs: &[Ty]) -> Option<&'static str> {
        if self.seeks.seek != Some(id) {
            return None;
        }
        // `seek`'s one type argument is the key's.
        let mut words = Vec::new();
        targs
            .iter()
            .try_for_each(|k| self.compared_as(*k, &mut words))?;
        match words.as_slice() {
            [Word::Int] => Some("orderedmap.seekInt"),
            [Word::Str] => Some("orderedmap.seekStr"),
            [Word::Int, rest @ ..] if rest.iter().all(|w| *w == Word::Int) => {
                Some("orderedmap.seekInts")
            }
            [Word::Str, rest @ ..] if rest.iter().all(|w| *w == Word::Str) => {
                Some("orderedmap.seekStrs")
            }
            _ => None,
        }
    }

    /// The `Int`s and `Str`s `ty`'s `compare` compares, in order, pushed onto
    /// `words`: `ty` itself where it is one, and a struct's fields one after
    /// another where it derives `Ordered`, as a derived `compare` compares
    /// them. `None` where anything else is compared.
    ///
    /// Such a struct is those words in memory too: `middle::layout` lays a
    /// struct out in declaration order, and fields of eight and of
    /// twenty-four bytes leave no padding. So a list of them is the words, a
    /// key after a key, at the struct's stride.
    fn compared_as(&self, ty: Ty, words: &mut Vec<Word>) -> Option<()> {
        let tables = &self.checked.tables;
        if ty == tables.prim(Prim::I64) {
            words.push(Word::Int);
            return Some(());
        }
        if ty == tables.prim(Prim::Str) {
            words.push(Word::Str);
            return Some(());
        }
        let TyKind::Con(con, args) = ty.kind() else {
            return None;
        };
        let derived = tables
            .impls
            .get(&(TraitId::ORDERED, *con))
            .is_some_and(|i| i.is_derived());
        let TyDef::Struct { fields, .. } = &tables.tycon(*con).def else {
            return None;
        };
        if !derived || fields.is_empty() {
            return None;
        }
        fields
            .iter()
            .try_for_each(|f| self.compared_as(self.sub(&f.ty, args), words))
    }
}

/// One thing a key's `compare` compares ([`Monomorphizer::compared_as`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    Int,
    Str,
}
