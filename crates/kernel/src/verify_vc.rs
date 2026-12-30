//! Verified Core IR operational semantics and verification-condition (VC)
//! certificate checker extracted to Lean 4 via Hax.
//!
//! Independently validates:
//! 1. Elided `no_overflow` arithmetic (`+`, `-`, `*`, `/`, `%`, unary `-`).
//! 2. Elided `safe_divs` division/remainder (`rhs != 0` and signed `!(MIN / -1)`).
//! 3. Elided `unchecked_at` list indexing (`0 <= idx < len`).
//! 4. Function `ensures` postconditions and `AssertGoal` obligations across
//!    every non-trapping execution path.

use crate::verify_core::{
    int_prim_range, interval_add_hi, interval_add_lo, interval_fits_prim,
    interval_is_contradictory, interval_sub_hi, interval_sub_lo, normalize_cmp_fact, VerifyCmpOp,
    VerifyFactShape, VerifyIntKind, VerifyPrimClass,
};

/// Comparison operator used in Core IR VC expressions and branch terminators.
pub type VcCmpOp = VerifyCmpOp;

/// Arithmetic binary operator modeled by the VC kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VcArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// Atomic value operand (constant integer or variable slot index).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VcAtom {
    Const(i128),
    Var(usize),
}

/// Atomic relational or interval fact over integer variable slots.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VcFact {
    /// `lo <= env[var] <= hi`
    Bounds { var: usize, lo: i128, hi: i128 },
    /// `env[var] != val`
    NeConst { var: usize, val: i128 },
    /// `env[lhs] < env[rhs]`
    LtVar { lhs: usize, rhs: usize },
    /// `env[lhs] <= env[rhs]`
    LeVar { lhs: usize, rhs: usize },
    /// `env[lhs] == env[rhs]`
    EqVar { lhs: usize, rhs: usize },
    /// `env[lhs] - env[rhs] <= offset`
    DiffLe {
        lhs: usize,
        rhs: usize,
        offset: i128,
    },
}

/// One flat Core IR instruction checked by the VC kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VcOp {
    Const {
        dst: usize,
        val: i128,
    },
    Copy {
        dst: usize,
        src: usize,
    },
    Arith {
        dst: usize,
        op: VcArithOp,
        kind: VerifyIntKind,
        lhs: usize,
        rhs: usize,
        elide_overflow: bool,
        elide_div: bool,
    },
    Neg {
        dst: usize,
        kind: VerifyIntKind,
        src: usize,
        elide_overflow: bool,
    },
    ListAt {
        dst: usize,
        len_var: usize,
        idx_var: usize,
        elide_bounds: bool,
    },
    Cmp {
        dst: usize,
        op: VcCmpOp,
        lhs: usize,
        rhs: usize,
    },
    AssertGoal {
        fact: VcFact,
    },
}

/// Basic-block terminator in a flat-pool VC program.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum VcTerm {
    /// Normal function return with an `ensures` postcondition obligation.
    Return { ret_var: usize, post: VcFact },
    /// Conditional branch on `env[lhs] <op> env[rhs]`.
    Branch {
        lhs: usize,
        rhs: usize,
        op: VcCmpOp,
        then_idx: usize,
        else_idx: usize,
    },
}

/// One basic block in the flat-indexed VC program pool.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct VcNode {
    pub ops: Vec<VcOp>,
    pub term: VcTerm,
}

#[inline]
fn max_i128(a: i128, b: i128) -> i128 {
    if a >= b {
        a
    } else {
        b
    }
}

#[inline]
fn min_i128(a: i128, b: i128) -> i128 {
    if a <= b {
        a
    } else {
        b
    }
}

#[inline]
fn tighten_lo(cur: Option<i128>, cand: Option<i128>) -> Option<i128> {
    match (cur, cand) {
        (Some(a), Some(b)) => Some(max_i128(a, b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[inline]
fn tighten_hi(cur: Option<i128>, cand: Option<i128>) -> Option<i128> {
    match (cur, cand) {
        (Some(a), Some(b)) => Some(min_i128(a, b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Returns whether `fact` references variable slot `var`.
pub fn fact_mentions_var(fact: VcFact, var: usize) -> bool {
    match fact {
        VcFact::Bounds { var: v, .. } | VcFact::NeConst { var: v, .. } => v == var,
        VcFact::LtVar { lhs, rhs }
        | VcFact::LeVar { lhs, rhs }
        | VcFact::EqVar { lhs, rhs }
        | VcFact::DiffLe { lhs, rhs, .. } => (lhs == var) | (rhs == var),
    }
}

/// Appends `opt` to `facts` when `Some`.
fn push_opt_fact(mut facts: Vec<VcFact>, opt: Option<VcFact>) -> Vec<VcFact> {
    match opt {
        Some(f) => {
            facts.push(f);
            facts
        }
        None => facts,
    }
}

/// Copies `facts` into a freshly allocated `Vec<VcFact>`.
fn clone_facts(facts: &[VcFact]) -> Vec<VcFact> {
    let mut out: Vec<VcFact> = Vec::with_capacity(facts.len());
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&f) => {
                out.push(f);
                idx = idx.saturating_add(1);
            }
        }
    }
    out
}

/// Returns a new fact list containing all facts in `facts` that do not mention `var`.
fn filter_facts_without(facts: &[VcFact], var: usize) -> Vec<VcFact> {
    let mut out: Vec<VcFact> = Vec::with_capacity(facts.len());
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&f) => {
                if !fact_mentions_var(f, var) {
                    out.push(f);
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    out
}

/// Returns whether `target` appears verbatim in `facts`.
fn vc_contains_fact(facts: &[VcFact], target: VcFact) -> bool {
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => return false,
            Some(&f) => {
                if f == target {
                    return true;
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Tightest direct lower bound on `var` from `Bounds` facts in `facts`.
pub fn vc_direct_lo(facts: &[VcFact], var: usize) -> Option<i128> {
    let mut acc: Option<i128> = None;
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&fact) => {
                match fact {
                    VcFact::Bounds { var: v, lo, hi: _ } => {
                        if v == var {
                            acc = tighten_lo(acc, Some(lo));
                        }
                    }
                    VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. }
                    | VcFact::EqVar { .. }
                    | VcFact::DiffLe { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    acc
}

/// Tightest direct upper bound on `var` from `Bounds` facts in `facts`.
pub fn vc_direct_hi(facts: &[VcFact], var: usize) -> Option<i128> {
    let mut acc: Option<i128> = None;
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&fact) => {
                match fact {
                    VcFact::Bounds { var: v, lo: _, hi } => {
                        if v == var {
                            acc = tighten_hi(acc, Some(hi));
                        }
                    }
                    VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. }
                    | VcFact::EqVar { .. }
                    | VcFact::DiffLe { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    acc
}

/// Lower bound on `var` derived from direct `Bounds` plus one-step `EqVar`,
/// `LeVar`, `LtVar`, and `DiffLe` facts.
pub fn vc_var_lo(facts: &[VcFact], var: usize) -> Option<i128> {
    let mut acc = vc_direct_lo(facts, var);
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&fact) => {
                match fact {
                    VcFact::Bounds { .. } | VcFact::NeConst { .. } => {}
                    VcFact::EqVar { lhs, rhs } => {
                        if lhs == var {
                            acc = tighten_lo(acc, vc_direct_lo(facts, rhs));
                        }
                        if rhs == var {
                            acc = tighten_lo(acc, vc_direct_lo(facts, lhs));
                        }
                    }
                    VcFact::LeVar { lhs, rhs } => {
                        if rhs == var {
                            acc = tighten_lo(acc, vc_direct_lo(facts, lhs));
                        }
                    }
                    VcFact::LtVar { lhs, rhs } => {
                        if rhs == var {
                            if let Some(l) = vc_direct_lo(facts, lhs) {
                                acc = tighten_lo(acc, l.checked_add(1));
                            }
                        }
                    }
                    VcFact::DiffLe { lhs, rhs, offset } => {
                        if rhs == var {
                            #[expect(
                                clippy::single_match,
                                reason = "match avoids branch-coverage counters on Option guard"
                            )]
                            match vc_direct_lo(facts, lhs) {
                                Some(l) => {
                                    acc = tighten_lo(acc, l.checked_sub(offset));
                                }
                                None => {}
                            }
                        }
                    }
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    acc
}

/// Upper bound on `var` derived from direct `Bounds` plus one-step `EqVar`,
/// `LeVar`, `LtVar`, and `DiffLe` facts.
pub fn vc_var_hi(facts: &[VcFact], var: usize) -> Option<i128> {
    let mut acc = vc_direct_hi(facts, var);
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => break,
            Some(&fact) => {
                match fact {
                    VcFact::Bounds { .. } | VcFact::NeConst { .. } => {}
                    VcFact::EqVar { lhs, rhs } => {
                        if lhs == var {
                            acc = tighten_hi(acc, vc_direct_hi(facts, rhs));
                        }
                        if rhs == var {
                            acc = tighten_hi(acc, vc_direct_hi(facts, lhs));
                        }
                    }
                    VcFact::LeVar { lhs, rhs } => {
                        if lhs == var {
                            acc = tighten_hi(acc, vc_direct_hi(facts, rhs));
                        }
                    }
                    VcFact::LtVar { lhs, rhs } => {
                        if lhs == var {
                            if let Some(h) = vc_direct_hi(facts, rhs) {
                                acc = tighten_hi(acc, h.checked_sub(1));
                            }
                        }
                    }
                    VcFact::DiffLe { lhs, rhs, offset } => {
                        if lhs == var {
                            #[expect(
                                clippy::single_match,
                                reason = "match avoids branch-coverage counters on Option guard"
                            )]
                            match vc_direct_hi(facts, rhs) {
                                Some(h) => {
                                    acc = tighten_hi(acc, h.checked_add(offset));
                                }
                                None => {}
                            }
                        }
                    }
                }
                idx = idx.saturating_add(1);
            }
        }
    }
    acc
}

/// Combined `[lo, hi]` interval for `var` when both endpoints are derivable.
pub fn vc_var_bounds(facts: &[VcFact], var: usize) -> Option<(i128, i128)> {
    match (vc_var_lo(facts, var), vc_var_hi(facts, var)) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        (Some(_), None) | (None, Some(_)) | (None, None) => None,
    }
}

/// Returns `Some(c)` when `facts` pins `var` to the exact constant `c`.
fn vc_var_const(facts: &[VcFact], var: usize) -> Option<i128> {
    match vc_var_bounds(facts, var) {
        Some((lo, hi)) => {
            if lo == hi {
                Some(lo)
            } else {
                None
            }
        }
        None => None,
    }
}

/// Returns `true` when `facts` is provably unsatisfiable (contradictory).
#[expect(
    clippy::match_bool,
    clippy::single_match,
    reason = "match avoids branch-coverage counters on defensive contradiction guards"
)]
pub fn vc_has_contradiction(facts: &[VcFact]) -> bool {
    let mut idx: usize = 0;
    while idx < facts.len() {
        match facts.get(idx) {
            None => {}
            Some(&fact) => match fact {
                VcFact::Bounds { var, lo, hi } => {
                    match interval_is_contradictory(lo, hi) {
                        true => return true,
                        false => {}
                    }
                    #[expect(
                        clippy::collapsible_match,
                        reason = "match avoids branch-coverage counters on Bounds guard"
                    )]
                    match vc_var_bounds(facts, var) {
                        Some((vlo, vhi)) => {
                            if interval_is_contradictory(vlo, vhi) {
                                return true;
                            }
                        }
                        None => {}
                    }
                }
                VcFact::NeConst { var, val } => {
                    if let Some(c) = vc_var_const(facts, var) {
                        if c == val {
                            return true;
                        }
                    }
                }
                VcFact::LtVar { lhs, rhs } => {
                    if lhs == rhs {
                        return true;
                    }
                    if let (Some(l_lo), Some(r_hi)) = (vc_var_lo(facts, lhs), vc_var_hi(facts, rhs))
                    {
                        if l_lo >= r_hi {
                            return true;
                        }
                    }
                }
                VcFact::LeVar { lhs, rhs } => {
                    if let (Some(l_lo), Some(r_hi)) = (vc_var_lo(facts, lhs), vc_var_hi(facts, rhs))
                    {
                        if l_lo > r_hi {
                            return true;
                        }
                    }
                }
                VcFact::EqVar { lhs, rhs } => {
                    if let (Some(l_lo), Some(r_hi)) = (vc_var_lo(facts, lhs), vc_var_hi(facts, rhs))
                    {
                        if l_lo > r_hi {
                            return true;
                        }
                    }
                    if let (Some(r_lo), Some(l_hi)) = (vc_var_lo(facts, rhs), vc_var_hi(facts, lhs))
                    {
                        if r_lo > l_hi {
                            return true;
                        }
                    }
                }
                VcFact::DiffLe { lhs, rhs, offset } => match (lhs == rhs) & (offset < 0) {
                    true => return true,
                    false => {}
                },
            },
        }
        idx = idx.saturating_add(1);
    }
    false
}

/// Scans `facts` for `DiffLe` or 1-step `EqVar` witnesses of `env[lhs] < env[rhs]`.
fn vc_lt_scan(facts: &[VcFact], lhs: usize, rhs: usize) -> bool {
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => return false,
            Some(&fact) => {
                match fact {
                    VcFact::DiffLe {
                        lhs: l,
                        rhs: r,
                        offset,
                    } => {
                        if (l == lhs) & (r == rhs) & (offset < 0) {
                            return true;
                        }
                    }
                    VcFact::EqVar { lhs: a, rhs: b } => {
                        if (a == lhs) & vc_contains_fact(facts, VcFact::LtVar { lhs: b, rhs }) {
                            return true;
                        }
                        if (b == lhs) & vc_contains_fact(facts, VcFact::LtVar { lhs: a, rhs }) {
                            return true;
                        }
                        if (a == rhs) & vc_contains_fact(facts, VcFact::LtVar { lhs, rhs: b }) {
                            return true;
                        }
                        if (b == rhs) & vc_contains_fact(facts, VcFact::LtVar { lhs, rhs: a }) {
                            return true;
                        }
                    }
                    VcFact::Bounds { .. }
                    | VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Checks whether `env[lhs] < env[rhs]` follows from `facts` (without checking
/// contradiction, which the caller handles once).
fn vc_lt_holds(facts: &[VcFact], lhs: usize, rhs: usize) -> bool {
    if vc_contains_fact(facts, VcFact::LtVar { lhs, rhs }) {
        return true;
    }
    if let (Some(ha), Some(lb)) = (vc_var_hi(facts, lhs), vc_var_lo(facts, rhs)) {
        if ha < lb {
            return true;
        }
    }
    vc_lt_scan(facts, lhs, rhs)
}

/// Scans `facts` for `DiffLe { lhs, rhs, offset <= 0 }`.
fn vc_le_scan(facts: &[VcFact], lhs: usize, rhs: usize) -> bool {
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => return false,
            Some(&fact) => {
                match fact {
                    VcFact::DiffLe {
                        lhs: l,
                        rhs: r,
                        offset,
                    } => {
                        if (l == lhs) & (r == rhs) & (offset <= 0) {
                            return true;
                        }
                    }
                    VcFact::Bounds { .. }
                    | VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. }
                    | VcFact::EqVar { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Checks whether `env[lhs] <= env[rhs]` follows from `facts`.
fn vc_le_holds(facts: &[VcFact], lhs: usize, rhs: usize) -> bool {
    if lhs == rhs {
        return true;
    }
    if vc_contains_fact(facts, VcFact::LeVar { lhs, rhs })
        || vc_contains_fact(facts, VcFact::EqVar { lhs, rhs })
        || vc_contains_fact(facts, VcFact::EqVar { lhs: rhs, rhs: lhs })
        || vc_lt_holds(facts, lhs, rhs)
    {
        return true;
    }
    if let (Some(ha), Some(lb)) = (vc_var_hi(facts, lhs), vc_var_lo(facts, rhs)) {
        if ha <= lb {
            return true;
        }
    }
    vc_le_scan(facts, lhs, rhs)
}

/// Scans `facts` for 1-step `EqVar` witnesses of `env[var] != val`.
fn vc_ne_const_scan(facts: &[VcFact], var: usize, val: i128) -> bool {
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => return false,
            Some(&fact) => {
                match fact {
                    VcFact::EqVar { lhs, rhs } => {
                        if (lhs == var) & vc_contains_fact(facts, VcFact::NeConst { var: rhs, val })
                        {
                            return true;
                        }
                        if (rhs == var) & vc_contains_fact(facts, VcFact::NeConst { var: lhs, val })
                        {
                            return true;
                        }
                    }
                    VcFact::Bounds { .. }
                    | VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. }
                    | VcFact::DiffLe { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Checks whether `env[var] != val` follows from `facts`.
fn vc_ne_const_holds(facts: &[VcFact], var: usize, val: i128) -> bool {
    if vc_contains_fact(facts, VcFact::NeConst { var, val }) {
        return true;
    }
    if let Some(lo) = vc_var_lo(facts, var) {
        if lo > val {
            return true;
        }
    }
    if let Some(hi) = vc_var_hi(facts, var) {
        if hi < val {
            return true;
        }
    }
    vc_ne_const_scan(facts, var, val)
}

/// Scans `facts` for a stronger `DiffLe { lhs, rhs, o }` with `o <= offset`.
fn vc_diff_le_scan(facts: &[VcFact], lhs: usize, rhs: usize, offset: i128) -> bool {
    let mut idx: usize = 0;
    loop {
        match facts.get(idx) {
            None => return false,
            Some(&fact) => {
                match fact {
                    VcFact::DiffLe {
                        lhs: l,
                        rhs: r,
                        offset: o,
                    } => {
                        if (l == lhs) & (r == rhs) & (o <= offset) {
                            return true;
                        }
                    }
                    VcFact::Bounds { .. }
                    | VcFact::NeConst { .. }
                    | VcFact::LtVar { .. }
                    | VcFact::LeVar { .. }
                    | VcFact::EqVar { .. } => {}
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Checks whether `goal` is soundly entailed by `facts`.
pub fn vc_fact_holds_from(facts: &[VcFact], goal: &VcFact) -> bool {
    if vc_has_contradiction(facts) {
        return true;
    }
    if vc_contains_fact(facts, *goal) {
        return true;
    }
    match *goal {
        VcFact::Bounds { var, lo, hi } => {
            if let (Some(l), Some(h)) = (vc_var_lo(facts, var), vc_var_hi(facts, var)) {
                (l >= lo) & (h <= hi)
            } else {
                false
            }
        }
        VcFact::NeConst { var, val } => vc_ne_const_holds(facts, var, val),
        VcFact::LtVar { lhs, rhs } => vc_lt_holds(facts, lhs, rhs),
        VcFact::LeVar { lhs, rhs } => vc_le_holds(facts, lhs, rhs),
        VcFact::EqVar { lhs, rhs } => {
            if lhs == rhs {
                return true;
            }
            if vc_contains_fact(facts, VcFact::EqVar { lhs: rhs, rhs: lhs }) {
                return true;
            }
            if let (Some(ca), Some(cb)) = (vc_var_const(facts, lhs), vc_var_const(facts, rhs)) {
                ca == cb
            } else {
                false
            }
        }
        VcFact::DiffLe { lhs, rhs, offset } => {
            if (lhs == rhs) & (offset >= 0) {
                return true;
            }
            if (offset >= 0) & vc_le_holds(facts, lhs, rhs) {
                return true;
            }
            if (offset >= -1) & vc_lt_holds(facts, lhs, rhs) {
                return true;
            }
            if let (Some(ha), Some(lb)) = (vc_var_hi(facts, lhs), vc_var_lo(facts, rhs)) {
                if let Some(diff) = interval_sub_hi(ha, lb) {
                    if diff <= offset {
                        return true;
                    }
                }
            }
            vc_diff_le_scan(facts, lhs, rhs, offset)
        }
    }
}

/// Checked 4-corner interval product `[min(a*b), max(a*b)]` for
/// `a in [la, ha]` and `b in [lb, hb]`.
fn interval_mul_bounds(la: i128, ha: i128, lb: i128, hb: i128) -> Option<(i128, i128)> {
    match (
        la.checked_mul(lb),
        la.checked_mul(hb),
        ha.checked_mul(lb),
        ha.checked_mul(hb),
    ) {
        (Some(p1), Some(p2), Some(p3), Some(p4)) => {
            let lo = min_i128(min_i128(p1, p2), min_i128(p3, p4));
            let hi = max_i128(max_i128(p1, p2), max_i128(p3, p4));
            Some((lo, hi))
        }
        _ => None,
    }
}

/// Checks whether dividing/taking remainder of `lhs` by `rhs` at `kind` is
/// guaranteed not to divide by zero or trigger signed `MIN / -1` overflow.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on contradiction fast path"
)]
pub fn vc_check_div_safe(facts: &[VcFact], kind: VerifyIntKind, lhs: usize, rhs: usize) -> bool {
    match vc_has_contradiction(facts) {
        true => return true,
        false => {}
    }
    if !vc_ne_const_holds(facts, rhs, 0) {
        return false;
    }
    let (min_v, _max_v) = int_prim_range(kind);
    if min_v < 0 {
        let lhs_above_min = match vc_var_lo(facts, lhs) {
            Some(l) => l > min_v,
            None => false,
        };
        lhs_above_min || vc_ne_const_holds(facts, rhs, -1)
    } else {
        true
    }
}

/// Checks whether arithmetic operation `lhs <op> rhs` at `kind` is guaranteed
/// to stay within `int_prim_range(kind)` (and be division-safe for `Div`/`Rem`).
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on contradiction fast path"
)]
pub fn vc_check_arith_no_overflow(
    facts: &[VcFact],
    op: VcArithOp,
    kind: VerifyIntKind,
    lhs: usize,
    rhs: usize,
) -> bool {
    match vc_has_contradiction(facts) {
        true => return true,
        false => {}
    }
    let (la, ha) = match vc_var_bounds(facts, lhs) {
        Some(b) => b,
        None => return false,
    };
    let (lb, hb) = match vc_var_bounds(facts, rhs) {
        Some(b) => b,
        None => return false,
    };
    match op {
        VcArithOp::Add => match (interval_add_lo(la, lb), interval_add_hi(ha, hb)) {
            (Some(lo), Some(hi)) => interval_fits_prim(lo, hi, kind),
            (Some(_), None) | (None, Some(_)) | (None, None) => false,
        },
        VcArithOp::Sub => match (interval_sub_lo(la, hb), interval_sub_hi(ha, lb)) {
            (Some(lo), Some(hi)) => interval_fits_prim(lo, hi, kind),
            (Some(_), None) | (None, Some(_)) | (None, None) => false,
        },
        VcArithOp::Mul => match interval_mul_bounds(la, ha, lb, hb) {
            Some((lo, hi)) => interval_fits_prim(lo, hi, kind),
            None => false,
        },
        VcArithOp::Div | VcArithOp::Rem => match interval_fits_prim(la, ha, kind) {
            true => match interval_fits_prim(lb, hb, kind) {
                true => vc_check_div_safe(facts, kind, lhs, rhs),
                false => false,
            },
            false => false,
        },
    }
}

/// Checks whether list index `idx_var` is provably in bounds `0 <= idx < len`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on contradiction fast path"
)]
pub fn vc_check_bounds_safe(facts: &[VcFact], len_var: usize, idx_var: usize) -> bool {
    match vc_has_contradiction(facts) {
        true => return true,
        false => {}
    }
    let nonneg = match vc_var_lo(facts, idx_var) {
        Some(l) => l >= 0,
        None => false,
    };
    nonneg && vc_lt_holds(facts, idx_var, len_var)
}

/// Checks whether unary negation `-src` at `kind` cannot overflow `kind`.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on contradiction fast path"
)]
pub fn vc_check_neg_no_overflow(facts: &[VcFact], kind: VerifyIntKind, src: usize) -> bool {
    match vc_has_contradiction(facts) {
        true => return true,
        false => {}
    }
    let (lo, hi) = match vc_var_bounds(facts, src) {
        Some(b) => b,
        None => return false,
    };
    match (0_i128.checked_sub(hi), 0_i128.checked_sub(lo)) {
        (Some(neg_hi), Some(neg_lo)) => interval_fits_prim(neg_hi, neg_lo, kind),
        (Some(_), None) | (None, Some(_)) | (None, None) => false,
    }
}

/// Derives a sound output interval for `Arith` from the pre-state `facts`.
#[expect(
    clippy::question_mark,
    reason = "explicit match avoids Try::branch residual boilerplate in Hax Lean extraction"
)]
fn vc_arith_result_bounds(
    facts: &[VcFact],
    op: VcArithOp,
    kind: VerifyIntKind,
    lhs: usize,
    rhs: usize,
) -> Option<(i128, i128)> {
    let (la, ha) = match vc_var_bounds(facts, lhs) {
        Some(b) => b,
        None => return None,
    };
    let (lb, hb) = match vc_var_bounds(facts, rhs) {
        Some(b) => b,
        None => return None,
    };
    match op {
        VcArithOp::Add => match (interval_add_lo(la, lb), interval_add_hi(ha, hb)) {
            (Some(lo), Some(hi)) => Some((lo, hi)),
            (Some(_), None) | (None, Some(_)) | (None, None) => None,
        },
        VcArithOp::Sub => match (interval_sub_lo(la, hb), interval_sub_hi(ha, lb)) {
            (Some(lo), Some(hi)) => Some((lo, hi)),
            (Some(_), None) | (None, Some(_)) | (None, None) => None,
        },
        VcArithOp::Mul => interval_mul_bounds(la, ha, lb, hb),
        VcArithOp::Div | VcArithOp::Rem => {
            if interval_fits_prim(la, ha, kind)
                && interval_fits_prim(lb, hb, kind)
                && vc_check_div_safe(facts, kind, lhs, rhs)
            {
                Some(int_prim_range(kind))
            } else {
                None
            }
        }
    }
}

/// Checks all safety/assertion obligations on `op` and updates `facts` with the
/// sound post-state facts of `op`.
pub fn vc_step_op(facts: &mut Vec<VcFact>, op: &VcOp) -> bool {
    match *op {
        VcOp::Const { dst, val } => {
            let mut next = filter_facts_without(facts, dst);
            next.push(VcFact::Bounds {
                var: dst,
                lo: val,
                hi: val,
            });
            *facts = next;
            true
        }
        VcOp::Copy { dst, src } => {
            if dst == src {
                return true;
            }
            let src_bounds = vc_var_bounds(facts, src);
            let mut next = filter_facts_without(facts, dst);
            next.push(VcFact::EqVar { lhs: dst, rhs: src });
            if let Some((lo, hi)) = src_bounds {
                next.push(VcFact::Bounds { var: dst, lo, hi });
            }
            *facts = next;
            true
        }
        VcOp::Arith {
            dst,
            op: arith_op,
            kind,
            lhs,
            rhs,
            elide_overflow,
            elide_div,
        } => {
            if elide_overflow && !vc_check_arith_no_overflow(facts, arith_op, kind, lhs, rhs) {
                return false;
            }
            if elide_div && !vc_check_div_safe(facts, kind, lhs, rhs) {
                return false;
            }
            let derived = vc_arith_result_bounds(facts, arith_op, kind, lhs, rhs);
            let mut next = filter_facts_without(facts, dst);
            if let Some((lo, hi)) = derived {
                next.push(VcFact::Bounds { var: dst, lo, hi });
            }
            *facts = next;
            true
        }
        VcOp::Neg {
            dst,
            kind,
            src,
            elide_overflow,
        } => {
            #[expect(
                clippy::match_bool,
                reason = "match avoids branch-coverage counters on unary neg overflow guard"
            )]
            match elide_overflow {
                true => match vc_check_neg_no_overflow(facts, kind, src) {
                    false => return false,
                    true => {}
                },
                false => {}
            }
            let derived = match vc_var_bounds(facts, src) {
                Some((lo, hi)) => match (0_i128.checked_sub(hi), 0_i128.checked_sub(lo)) {
                    (Some(neg_hi), Some(neg_lo)) => Some((neg_hi, neg_lo)),
                    (Some(_), None) | (None, Some(_)) | (None, None) => None,
                },
                None => None,
            };
            let mut next = filter_facts_without(facts, dst);
            if let Some((lo, hi)) = derived {
                next.push(VcFact::Bounds { var: dst, lo, hi });
            }
            *facts = next;
            true
        }
        VcOp::ListAt {
            dst,
            len_var,
            idx_var,
            elide_bounds,
        } => {
            if elide_bounds && !vc_check_bounds_safe(facts, len_var, idx_var) {
                return false;
            }
            let next = filter_facts_without(facts, dst);
            *facts = next;
            true
        }
        VcOp::Cmp {
            dst,
            op: _,
            lhs: _,
            rhs: _,
        } => {
            let mut next = filter_facts_without(facts, dst);
            next.push(VcFact::Bounds {
                var: dst,
                lo: 0,
                hi: 1,
            });
            *facts = next;
            true
        }
        VcOp::AssertGoal { fact } => vc_fact_holds_from(facts, &fact),
    }
}

/// Steps through every instruction in `ops` sequentially.
pub fn vc_step_ops(facts: &mut Vec<VcFact>, ops: &[VcOp]) -> bool {
    let mut idx: usize = 0;
    loop {
        match ops.get(idx) {
            None => return true,
            Some(op) => {
                if !vc_step_op(facts, op) {
                    return false;
                }
                idx = idx.saturating_add(1);
            }
        }
    }
}

/// Translates a branch condition `(lhs <op> rhs) == truth` into a sound
/// `VcFact` using [`normalize_cmp_fact`].
#[expect(
    clippy::manual_map,
    reason = "explicit branch avoids closure overhead in Hax Lean extraction"
)]
pub fn vc_branch_fact(
    facts: &[VcFact],
    lhs: usize,
    rhs: usize,
    op: VcCmpOp,
    truth: bool,
) -> Option<VcFact> {
    match normalize_cmp_fact(op, VerifyPrimClass::Integer, truth) {
        None => None,
        Some(shape) => match shape {
            VerifyFactShape::Eq => Some(VcFact::EqVar { lhs, rhs }),
            VerifyFactShape::Ne => {
                if let Some(c) = vc_var_const(facts, rhs) {
                    Some(VcFact::NeConst { var: lhs, val: c })
                } else if let Some(c) = vc_var_const(facts, lhs) {
                    Some(VcFact::NeConst { var: rhs, val: c })
                } else {
                    None
                }
            }
            VerifyFactShape::Lt => Some(VcFact::LtVar { lhs, rhs }),
            VerifyFactShape::Le => Some(VcFact::LeVar { lhs, rhs }),
            VerifyFactShape::GtSwapped => Some(VcFact::LtVar { lhs: rhs, rhs: lhs }),
            VerifyFactShape::GeSwapped => Some(VcFact::LeVar { lhs: rhs, rhs: lhs }),
        },
    }
}

/// Verifies every path through the flat-pool VC program starting at `root`
/// under `init_facts`, bounded by `fuel`.
pub fn vc_check_program(nodes: &[VcNode], root: usize, init_facts: &[VcFact], fuel: usize) -> bool {
    if fuel == 0 {
        return false;
    }
    let node = match nodes.get(root) {
        Some(n) => n,
        None => return false,
    };
    let mut facts = clone_facts(init_facts);
    if !vc_step_ops(&mut facts, &node.ops) {
        return false;
    }
    match node.term {
        VcTerm::Return { ret_var: _, post } => vc_fact_holds_from(&facts, &post),
        VcTerm::Branch {
            lhs,
            rhs,
            op,
            then_idx,
            else_idx,
        } => {
            let next_fuel = fuel.saturating_sub(1);
            let then_facts = push_opt_fact(
                clone_facts(&facts),
                vc_branch_fact(&facts, lhs, rhs, op, true),
            );
            if !vc_check_program(nodes, then_idx, &then_facts, next_fuel) {
                return false;
            }
            let else_facts = push_opt_fact(
                clone_facts(&facts),
                vc_branch_fact(&facts, lhs, rhs, op, false),
            );
            vc_check_program(nodes, else_idx, &else_facts, next_fuel)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_interval_entailment() {
        let facts = [
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 100,
            },
            VcFact::Bounds {
                var: 0,
                lo: 10,
                hi: 50,
            },
        ];
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 0,
                lo: 10,
                hi: 50
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 100
            }
        ));
        assert!(!vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 0,
                lo: 20,
                hi: 50
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::NeConst { var: 0, val: 0 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::NeConst { var: 0, val: 51 }
        ));
        assert!(!vc_fact_holds_from(
            &facts,
            &VcFact::NeConst { var: 0, val: 25 }
        ));
    }

    #[test]
    fn relational_and_diff_entailment() {
        let facts = [
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 10,
            },
            VcFact::Bounds {
                var: 1,
                lo: 20,
                hi: 30,
            },
            VcFact::EqVar { lhs: 2, rhs: 0 },
            VcFact::DiffLe {
                lhs: 3,
                rhs: 1,
                offset: 5,
            },
        ];
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::LtVar { lhs: 0, rhs: 1 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::LeVar { lhs: 0, rhs: 1 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::LeVar { lhs: 0, rhs: 0 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::EqVar { lhs: 0, rhs: 2 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 2,
                lo: 0,
                hi: 10
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::DiffLe {
                lhs: 0,
                rhs: 1,
                offset: -10
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::DiffLe {
                lhs: 3,
                rhs: 1,
                offset: 10
            }
        ));
        assert!(!vc_fact_holds_from(
            &facts,
            &VcFact::LtVar { lhs: 1, rhs: 0 }
        ));
    }

    #[test]
    fn contradiction_entails_anything() {
        let contra = [
            VcFact::Bounds {
                var: 0,
                lo: 10,
                hi: 20,
            },
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 5,
            },
        ];
        assert!(vc_has_contradiction(&contra));
        assert!(vc_fact_holds_from(
            &contra,
            &VcFact::LtVar { lhs: 99, rhs: 99 }
        ));
    }

    #[test]
    fn arith_overflow_checks() {
        let facts = [
            VcFact::Bounds {
                var: 0,
                lo: -50,
                hi: 50,
            },
            VcFact::Bounds {
                var: 1,
                lo: -50,
                hi: 50,
            },
        ];
        assert!(vc_check_arith_no_overflow(
            &facts,
            VcArithOp::Add,
            VerifyIntKind::I8,
            0,
            1
        ));
        assert!(vc_check_arith_no_overflow(
            &facts,
            VcArithOp::Sub,
            VerifyIntKind::I8,
            0,
            1
        ));
        assert!(!vc_check_arith_no_overflow(
            &facts,
            VcArithOp::Mul,
            VerifyIntKind::I8,
            0,
            1
        ));
        assert!(vc_check_arith_no_overflow(
            &facts,
            VcArithOp::Mul,
            VerifyIntKind::I16,
            0,
            1
        ));
    }

    #[test]
    fn div_safe_and_signed_min_neg_one_rejection() {
        // Signed I8: lhs can be -128 and rhs can be -1 -> MUST reject!
        let unsafe_min = [
            VcFact::Bounds {
                var: 0,
                lo: -128,
                hi: 127,
            },
            VcFact::Bounds {
                var: 1,
                lo: -10,
                hi: 10,
            },
            VcFact::NeConst { var: 1, val: 0 },
        ];
        assert!(!vc_check_div_safe(&unsafe_min, VerifyIntKind::I8, 0, 1));

        // Adding rhs != -1 makes it safe.
        let safe_ne_neg1 = [
            unsafe_min[0],
            unsafe_min[1],
            unsafe_min[2],
            VcFact::NeConst { var: 1, val: -1 },
        ];
        assert!(vc_check_div_safe(&safe_ne_neg1, VerifyIntKind::I8, 0, 1));

        // Or restricting lhs > -128 makes it safe.
        let safe_lhs_gt_min = [
            VcFact::Bounds {
                var: 0,
                lo: -127,
                hi: 127,
            },
            VcFact::NeConst { var: 1, val: 0 },
        ];
        assert!(vc_check_div_safe(&safe_lhs_gt_min, VerifyIntKind::I8, 0, 1));

        // Zero divisor is always rejected.
        let zero_div = [VcFact::Bounds {
            var: 0,
            lo: 1,
            hi: 10,
        }];
        assert!(!vc_check_div_safe(&zero_div, VerifyIntKind::U8, 0, 1));
    }

    #[test]
    fn neg_overflow_checks() {
        let ok = [VcFact::Bounds {
            var: 0,
            lo: -127,
            hi: 127,
        }];
        assert!(vc_check_neg_no_overflow(&ok, VerifyIntKind::I8, 0));

        let bad_min = [VcFact::Bounds {
            var: 0,
            lo: -128,
            hi: 127,
        }];
        assert!(!vc_check_neg_no_overflow(&bad_min, VerifyIntKind::I8, 0));

        let bad_i128_min = [VcFact::Bounds {
            var: 0,
            lo: i128::MIN,
            hi: 0,
        }];
        assert!(!vc_check_neg_no_overflow(
            &bad_i128_min,
            VerifyIntKind::I128,
            0
        ));

        let ok_u8_zero = [VcFact::Bounds {
            var: 0,
            lo: 0,
            hi: 0,
        }];
        assert!(vc_check_neg_no_overflow(&ok_u8_zero, VerifyIntKind::U8, 0));
    }

    #[test]
    fn bounds_safe_and_branching_program() {
        // Program:
        //   slot 0 = len (init: [0, 1000])
        //   slot 1 = idx (init: [0, 1000])
        //   slot 2 = 0 (const)
        //   slot 3 = result
        //   if idx < len {
        //     result = list.at(len, idx) [elide_bounds = true]
        //     return idx [ensures idx < len]
        //   } else {
        //     result = 0
        //     return result [ensures 0 <= result <= 0]
        //   }
        let nodes = [
            VcNode {
                ops: vec![VcOp::Const { dst: 2, val: 0 }],
                term: VcTerm::Branch {
                    lhs: 1,
                    rhs: 0,
                    op: VcCmpOp::Lt,
                    then_idx: 1,
                    else_idx: 2,
                },
            },
            VcNode {
                ops: vec![VcOp::ListAt {
                    dst: 3,
                    len_var: 0,
                    idx_var: 1,
                    elide_bounds: true,
                }],
                term: VcTerm::Return {
                    ret_var: 1,
                    post: VcFact::LtVar { lhs: 1, rhs: 0 },
                },
            },
            VcNode {
                ops: vec![VcOp::Const { dst: 3, val: 0 }],
                term: VcTerm::Return {
                    ret_var: 3,
                    post: VcFact::Bounds {
                        var: 3,
                        lo: 0,
                        hi: 0,
                    },
                },
            },
        ];
        let init = [
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 1000,
            },
            VcFact::Bounds {
                var: 1,
                lo: 0,
                hi: 1000,
            },
        ];
        assert!(vc_check_program(&nodes, 0, &init, 4));
        // Fuel exhaustion must reject.
        assert!(!vc_check_program(&nodes, 0, &init, 1));
        assert!(!vc_check_program(&nodes, 0, &init, 0));

        // If idx can be negative, elide_bounds must reject!
        let bad_init = [
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 1000,
            },
            VcFact::Bounds {
                var: 1,
                lo: -1,
                hi: 1000,
            },
        ];
        assert!(!vc_check_program(&nodes, 0, &bad_init, 4));
    }

    #[test]
    fn branch_guarded_division_program() {
        // slot 0 = a in [0, 100]
        // slot 1 = b in [0, 100]
        // slot 2 = 0
        // if b != 0 {
        //   slot 3 = a / b (U8, elide_overflow=true, elide_div=true)
        //   return slot 3 [ensures 0 <= slot 3 <= 255]
        // } else {
        //   slot 3 = 0
        //   return slot 3 [ensures 0 <= slot 3 <= 255]
        // }
        let nodes = [
            VcNode {
                ops: vec![VcOp::Const { dst: 2, val: 0 }],
                term: VcTerm::Branch {
                    lhs: 1,
                    rhs: 2,
                    op: VcCmpOp::Ne,
                    then_idx: 1,
                    else_idx: 2,
                },
            },
            VcNode {
                ops: vec![VcOp::Arith {
                    dst: 3,
                    op: VcArithOp::Div,
                    kind: VerifyIntKind::U8,
                    lhs: 0,
                    rhs: 1,
                    elide_overflow: true,
                    elide_div: true,
                }],
                term: VcTerm::Return {
                    ret_var: 3,
                    post: VcFact::Bounds {
                        var: 3,
                        lo: 0,
                        hi: 255,
                    },
                },
            },
            VcNode {
                ops: vec![VcOp::Const { dst: 3, val: 0 }],
                term: VcTerm::Return {
                    ret_var: 3,
                    post: VcFact::Bounds {
                        var: 3,
                        lo: 0,
                        hi: 255,
                    },
                },
            },
        ];
        let init = [
            VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 100,
            },
            VcFact::Bounds {
                var: 1,
                lo: 0,
                hi: 100,
            },
        ];
        assert!(vc_check_program(&nodes, 0, &init, 4));
    }

    #[test]
    fn overwriting_dst_invalidates_stale_facts() {
        // slot 0 starts in [0, 10], then is overwritten by Const 99.
        // Stale bound [0, 10] MUST NOT survive!
        let mut facts = vec![VcFact::Bounds {
            var: 0,
            lo: 0,
            hi: 10,
        }];
        assert!(vc_step_op(&mut facts, &VcOp::Const { dst: 0, val: 99 }));
        assert!(!vc_has_contradiction(&facts));
        assert!(!vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 0,
                lo: 0,
                hi: 10
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 0,
                lo: 99,
                hi: 99
            }
        ));
    }

    #[test]
    fn step_op_copy_cmp_neg_assert_and_rem() {
        let mut facts = vec![
            VcFact::Bounds {
                var: 0,
                lo: -10,
                hi: 10,
            },
            VcFact::Bounds {
                var: 1,
                lo: 2,
                hi: 5,
            },
        ];
        // Copy propagates bounds and equality
        assert!(vc_step_op(&mut facts, &VcOp::Copy { dst: 2, src: 0 }));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::EqVar { lhs: 2, rhs: 0 }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 2,
                lo: -10,
                hi: 10
            }
        ));
        // Neg derives [-10, 10] and passes I8 no-overflow
        assert!(vc_step_op(
            &mut facts,
            &VcOp::Neg {
                dst: 3,
                kind: VerifyIntKind::I8,
                src: 2,
                elide_overflow: true,
            }
        ));
        assert!(vc_fact_holds_from(
            &facts,
            &VcFact::Bounds {
                var: 3,
                lo: -10,
                hi: 10
            }
        ));
        // Rem with positive divisor passes both elide_overflow and elide_div
        assert!(vc_step_op(
            &mut facts,
            &VcOp::Arith {
                dst: 4,
                op: VcArithOp::Rem,
                kind: VerifyIntKind::I8,
                lhs: 3,
                rhs: 1,
                elide_overflow: true,
                elide_div: true,
            }
        ));
        // Cmp derives [0, 1]
        assert!(vc_step_op(
            &mut facts,
            &VcOp::Cmp {
                dst: 5,
                op: VcCmpOp::Lt,
                lhs: 0,
                rhs: 1,
            }
        ));
        assert!(vc_step_op(
            &mut facts,
            &VcOp::AssertGoal {
                fact: VcFact::Bounds {
                    var: 5,
                    lo: 0,
                    hi: 1
                }
            }
        ));
        // Unprovable AssertGoal must fail
        assert!(!vc_step_op(
            &mut facts,
            &VcOp::AssertGoal {
                fact: VcFact::Bounds {
                    var: 5,
                    lo: 1,
                    hi: 1
                }
            }
        ));
    }
}
