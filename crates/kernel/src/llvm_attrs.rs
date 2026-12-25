//! Pure LLVM function-attribute inference kernel extracted to Lean 4 via Hax
//! and called directly by `crates/llvm/src/compiler/backend/llvm/attrs.rs`.
//!
//! Formally verifies that `memory(...)`, `willreturn`, `mustprogress`, and
//! `speculatable` are emitted only when strictly justified by `ir::Facts` and
//! observed emitted instructions.

/// Middle-end purity lattice (mirrors `middle::ir::Purity`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum Purity {
    Pure,
    Allocating,
    Effectful,
}

/// One memory location in LLVM 21's `MemoryEffects` bitmask (2 bits each).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum Location {
    ArgMem,
    InaccessibleMem,
    ErrnoMem,
    Other,
}

/// LLVM `ModRefInfo` for a single memory location.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum ModRef {
    None,
    Ref,
    Mod,
    RefMod,
}

impl Location {
    #[inline]
    pub fn shift(self) -> u32 {
        match self {
            Location::ArgMem => 0,
            Location::InaccessibleMem => 2,
            Location::ErrnoMem => 4,
            Location::Other => 6,
        }
    }
}

impl ModRef {
    #[inline]
    pub fn code(self) -> u64 {
        match self {
            ModRef::None => 0,
            ModRef::Ref => 1,
            ModRef::Mod => 2,
            ModRef::RefMod => 3,
        }
    }
}

/// LLVM 21 `memory(...)` bitmask (ArgMem = bits 0..2, InaccessibleMem = 2..4,
/// ErrnoMem = 4..6, Other = 6..8).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct MemoryEffects(pub u64);

impl MemoryEffects {
    #[inline]
    pub fn none() -> MemoryEffects {
        MemoryEffects(0)
    }

    #[inline]
    pub fn everything() -> MemoryEffects {
        MemoryEffects(0xFF)
    }

    #[inline]
    pub fn arg_read() -> MemoryEffects {
        MemoryEffects::none().with(Location::ArgMem, ModRef::Ref)
    }

    #[inline]
    pub fn arg_readwrite() -> MemoryEffects {
        MemoryEffects::none().with(Location::ArgMem, ModRef::RefMod)
    }

    #[inline]
    pub fn with(self, loc: Location, mr: ModRef) -> MemoryEffects {
        let mask = mr.code() << loc.shift();
        MemoryEffects(self.0 | mask)
    }

    #[inline]
    pub fn without(self, loc: Location) -> MemoryEffects {
        let mask = 3u64 << loc.shift();
        MemoryEffects(self.0 & !mask)
    }

    #[inline]
    pub fn and_may_abort(self) -> MemoryEffects {
        self.with(Location::InaccessibleMem, ModRef::Mod)
    }

    #[inline]
    pub fn and_allocates(self) -> MemoryEffects {
        self.with(Location::InaccessibleMem, ModRef::RefMod)
            .with(Location::ErrnoMem, ModRef::RefMod)
            .with(Location::Other, ModRef::Mod)
    }

    #[inline]
    pub fn and_far(self, read: bool, write: bool) -> MemoryEffects {
        let mut out = self;
        if read {
            out = out.with(Location::Other, ModRef::Ref);
        }
        if write {
            out = out.with(Location::Other, ModRef::Mod);
        }
        out
    }

    #[inline]
    pub fn is_everything(self) -> bool {
        self.0 == 0xFF
    }

    #[inline]
    pub fn bits(self) -> u64 {
        self.0
    }
}

/// Observed effects from emitted LLVM IR instructions (mirrors `attrs::Observed`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct Observed {
    pub allocates: bool,
    pub aborts: bool,
    pub opaque: bool,
    pub writes_args: bool,
    pub reads_far: bool,
    pub writes_far: bool,
    pub may_diverge: bool,
    pub recurses: bool,
}

impl Observed {
    pub fn clean() -> Observed {
        Observed {
            allocates: false,
            aborts: false,
            opaque: false,
            writes_args: false,
            reads_far: false,
            writes_far: false,
            may_diverge: false,
            recurses: false,
        }
    }

    pub fn opaque() -> Observed {
        Observed {
            allocates: true,
            aborts: true,
            opaque: true,
            writes_args: true,
            reads_far: true,
            writes_far: true,
            may_diverge: true,
            recurses: false,
        }
    }

    pub fn join_with(self, other: Observed) -> Observed {
        Observed {
            allocates: self.allocates | other.allocates,
            aborts: self.aborts | other.aborts,
            opaque: self.opaque | other.opaque,
            writes_args: self.writes_args | other.writes_args,
            reads_far: self.reads_far | other.reads_far,
            writes_far: self.writes_far | other.writes_far,
            may_diverge: self.may_diverge | other.may_diverge,
            recurses: self.recurses | other.recurses,
        }
    }

    pub fn join(&mut self, other: Observed) {
        *self = self.join_with(other);
    }
}

/// Derived LLVM function attributes.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct FuncAttrs {
    pub memory: MemoryEffects,
    pub willreturn: bool,
    pub mustprogress: bool,
    pub speculatable: bool,
}

/// Computes raw `MemoryEffects` before parameter-based narrowing.
pub fn compute_raw_memory_effects(
    purity: Purity,
    can_abort: bool,
    observed: Observed,
    rc_counts: bool,
) -> MemoryEffects {
    if observed.opaque | rc_counts {
        return MemoryEffects::everything();
    }
    let aborts = can_abort | observed.aborts;
    let allocates = observed.allocates | matches!(purity, Purity::Allocating);
    let base = match purity {
        Purity::Effectful => return MemoryEffects::everything(),
        Purity::Pure | Purity::Allocating => {
            if observed.writes_args {
                MemoryEffects::arg_readwrite()
            } else {
                MemoryEffects::arg_read()
            }
        }
    };
    let with_alloc = if allocates {
        base.and_allocates()
    } else {
        base
    };
    let with_far = with_alloc.and_far(observed.reads_far, observed.writes_far);
    if aborts {
        with_far.and_may_abort()
    } else {
        with_far
    }
}

/// Narrows `ArgMem` away when no parameter (and no `sret`) can reach memory.
pub fn narrow_memory_effects(
    effects: MemoryEffects,
    reaches_arg_memory: bool,
    has_sret: bool,
) -> MemoryEffects {
    if effects.is_everything() | reaches_arg_memory | has_sret {
        effects
    } else {
        effects.without(Location::ArgMem)
    }
}

/// Computes the complete sound LLVM attribute bundle for a function.
pub fn compute_func_attrs(
    purity: Purity,
    can_abort: bool,
    observed: Observed,
    has_indirect_param: bool,
    reaches_arg_memory: bool,
    has_sret: bool,
    rc_counts: bool,
) -> FuncAttrs {
    let adjusted = Observed {
        allocates: observed.allocates,
        aborts: observed.aborts,
        opaque: observed.opaque,
        writes_args: observed.writes_args | has_sret,
        reads_far: observed.reads_far | has_indirect_param,
        writes_far: observed.writes_far | (has_indirect_param & observed.writes_args),
        may_diverge: observed.may_diverge,
        recurses: observed.recurses,
    };
    let raw = compute_raw_memory_effects(purity, can_abort, adjusted, rc_counts);
    let memory = narrow_memory_effects(raw, reaches_arg_memory, has_sret);
    let terminates = matches!(purity, Purity::Pure)
        & !can_abort
        & !adjusted.aborts
        & !adjusted.opaque
        & !adjusted.may_diverge;
    let speculatable = terminates & (memory.bits() == 0);
    FuncAttrs {
        memory,
        willreturn: terminates,
        mustprogress: terminates,
        speculatable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_non_aborting_scalar_fn_is_speculatable() {
        let attrs = compute_func_attrs(
            Purity::Pure,
            false,
            Observed::clean(),
            false,
            false,
            false,
            false,
        );
        assert_eq!(attrs.memory, MemoryEffects::none());
        assert!(attrs.willreturn);
        assert!(attrs.speculatable);
    }

    #[test]
    fn diverging_or_aborting_fn_is_never_speculatable_or_willreturn() {
        let mut obs = Observed::clean();
        obs.may_diverge = true;
        let attrs = compute_func_attrs(Purity::Pure, false, obs, false, false, false, false);
        assert!(!attrs.willreturn);
        assert!(!attrs.speculatable);
    }
}
