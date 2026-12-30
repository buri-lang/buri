//! Lowering bridge from Buri's typed IR + `extract.rs` candidate elision spans
//! into the Lean-4-proved Core IR verification-condition checker
//! ([`buri_kernel::verify_vc`]).

use std::collections::HashMap;

use buri_kernel::verify_core::{int_prim_range, VerifyIntKind};
use buri_kernel::verify_vc::{vc_check_program, VcArithOp, VcCmpOp, VcFact, VcNode, VcOp, VcTerm};
use buri_semantics::compiler::semantics::name::Name;
use buri_semantics::compiler::semantics::resolve::Checked;
use buri_semantics::compiler::semantics::typed::{
    self, Expr, ExprKind, PatKind, PrimOp, Stmt, UnaryOp,
};
use buri_semantics::compiler::semantics::types::{FnId, LocalId, ModuleId, Prim, Tables};

use crate::sym_eval;
use crate::VerifiedFn;

/// Maximum branching depth fuel passed to [`vc_check_program`].
pub const DEFAULT_VC_FUEL: usize = 16;

/// A lowered Core IR VC program ready for [`vc_check_program`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredVcProgram {
    pub nodes: Vec<VcNode>,
    pub root: usize,
    pub init_facts: Vec<VcFact>,
    pub fuel: usize,
}

#[derive(Clone, Copy)]
enum ContractAtom {
    Var(usize),
    Const(i128),
}

fn prim_to_int_kind(p: Prim) -> Option<VerifyIntKind> {
    match p {
        Prim::I8 => Some(VerifyIntKind::I8),
        Prim::I16 => Some(VerifyIntKind::I16),
        Prim::I32 => Some(VerifyIntKind::I32),
        Prim::I64 => Some(VerifyIntKind::I64),
        Prim::I128 => Some(VerifyIntKind::I128),
        Prim::U8 => Some(VerifyIntKind::U8),
        Prim::U16 => Some(VerifyIntKind::U16),
        Prim::U32 => Some(VerifyIntKind::U32),
        Prim::U64 => Some(VerifyIntKind::U64),
        Prim::Bool
        | Prim::U128
        | Prim::F32
        | Prim::F64
        | Prim::Char
        | Prim::Str
        | Prim::Template => None,
    }
}

fn prim_op_to_vc_cmp(op: PrimOp) -> Option<VcCmpOp> {
    match op {
        PrimOp::Eq => Some(VcCmpOp::Eq),
        PrimOp::Ne => Some(VcCmpOp::Ne),
        PrimOp::Lt => Some(VcCmpOp::Lt),
        PrimOp::Le => Some(VcCmpOp::Le),
        PrimOp::Gt => Some(VcCmpOp::Gt),
        PrimOp::Ge => Some(VcCmpOp::Ge),
        PrimOp::Add
        | PrimOp::Sub
        | PrimOp::Mul
        | PrimOp::Div
        | PrimOp::Rem
        | PrimOp::BitAnd
        | PrimOp::BitOr
        | PrimOp::BitXor => None,
    }
}

fn prim_op_to_vc_arith(op: PrimOp) -> Option<VcArithOp> {
    match op {
        PrimOp::Add => Some(VcArithOp::Add),
        PrimOp::Sub => Some(VcArithOp::Sub),
        PrimOp::Mul => Some(VcArithOp::Mul),
        PrimOp::Div => Some(VcArithOp::Div),
        PrimOp::Rem => Some(VcArithOp::Rem),
        PrimOp::BitAnd
        | PrimOp::BitOr
        | PrimOp::BitXor
        | PrimOp::Eq
        | PrimOp::Ne
        | PrimOp::Lt
        | PrimOp::Le
        | PrimOp::Gt
        | PrimOp::Ge => None,
    }
}

fn flip_cmp(op: VcCmpOp) -> VcCmpOp {
    match op {
        VcCmpOp::Eq => VcCmpOp::Eq,
        VcCmpOp::Ne => VcCmpOp::Ne,
        VcCmpOp::Lt => VcCmpOp::Gt,
        VcCmpOp::Le => VcCmpOp::Ge,
        VcCmpOp::Gt => VcCmpOp::Lt,
        VcCmpOp::Ge => VcCmpOp::Le,
    }
}

fn fact_var_const(var: usize, op: VcCmpOp, c: i128) -> Option<VcFact> {
    match op {
        VcCmpOp::Eq => Some(VcFact::Bounds { var, lo: c, hi: c }),
        VcCmpOp::Ne => Some(VcFact::NeConst { var, val: c }),
        VcCmpOp::Lt => c.checked_sub(1).map(|hi| VcFact::Bounds {
            var,
            lo: i128::MIN,
            hi,
        }),
        VcCmpOp::Le => Some(VcFact::Bounds {
            var,
            lo: i128::MIN,
            hi: c,
        }),
        VcCmpOp::Gt => c.checked_add(1).map(|lo| VcFact::Bounds {
            var,
            lo,
            hi: i128::MAX,
        }),
        VcCmpOp::Ge => Some(VcFact::Bounds {
            var,
            lo: c,
            hi: i128::MAX,
        }),
    }
}

fn is_list_fn(tables: &Tables, list_module: Option<ModuleId>, fid: FnId, name: &str) -> bool {
    let info = tables.fn_info(fid);
    list_module == Some(info.module) && info.name == name
}

fn is_length_fn(
    tables: &Tables,
    list_module: Option<ModuleId>,
    str_module: Option<ModuleId>,
    fid: FnId,
) -> bool {
    let info = tables.fn_info(fid);
    (list_module == Some(info.module) || str_module == Some(info.module)) && info.name == "length"
}

struct VcLowerer<'a> {
    tables: &'a Tables,
    list_module: Option<ModuleId>,
    str_module: Option<ModuleId>,
    body: &'a typed::Body,
    verified: &'a VerifiedFn,
    contracts: Option<&'a typed::FnContracts>,
    next_slot: usize,
    list_len_slots: HashMap<usize, usize>,
    contract_param_slots: HashMap<LocalId, usize>,
    nodes: Vec<VcNode>,
}

impl<'a> VcLowerer<'a> {
    fn alloc_slot(&mut self) -> usize {
        let s = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        s
    }

    fn lower_contract_atom(
        &self,
        expr: &Expr,
        slots: &HashMap<LocalId, usize>,
    ) -> Option<ContractAtom> {
        match &expr.kind {
            ExprKind::Local(l) => slots.get(l).copied().map(ContractAtom::Var),
            ExprKind::Int(m, neg) => sym_eval::int_lit_i128(m.get(), *neg).map(ContractAtom::Const),
            ExprKind::Unary {
                op: UnaryOp::Neg,
                arg,
                ..
            } => match &arg.kind {
                ExprKind::Int(m, neg) => sym_eval::int_lit_i128(m.get(), *neg)
                    .and_then(i128::checked_neg)
                    .map(ContractAtom::Const),
                ExprKind::Float(_)
                | ExprKind::Str(_)
                | ExprKind::Char(_)
                | ExprKind::Bool(_)
                | ExprKind::Unit
                | ExprKind::Local(_)
                | ExprKind::Const(_)
                | ExprKind::FnRef(_)
                | ExprKind::FuncRef(_)
                | ExprKind::CallValue { .. }
                | ExprKind::CallFn { .. }
                | ExprKind::CallFunc { .. }
                | ExprKind::CallTrait { .. }
                | ExprKind::StructLit { .. }
                | ExprKind::StructUpdate { .. }
                | ExprKind::EnumLit { .. }
                | ExprKind::Tuple(_)
                | ExprKind::Array { .. }
                | ExprKind::Field { .. }
                | ExprKind::TupleIndex { .. }
                | ExprKind::Index { .. }
                | ExprKind::Block { .. }
                | ExprKind::If { .. }
                | ExprKind::Match { .. }
                | ExprKind::Lambda { .. }
                | ExprKind::And { .. }
                | ExprKind::Or { .. }
                | ExprKind::Try { .. }
                | ExprKind::Forall(_)
                | ExprKind::Old(_)
                | ExprKind::Loop { .. }
                | ExprKind::Continue { .. }
                | ExprKind::Closure { .. }
                | ExprKind::Prim { .. }
                | ExprKind::Unary { .. }
                | ExprKind::Template { .. }
                | ExprKind::CtxLit { .. }
                | ExprKind::CtxGet { .. }
                | ExprKind::CtxCall { .. }
                | ExprKind::Intrinsic { .. }
                | ExprKind::Error => None,
            },
            ExprKind::CallFn { func, args }
                if is_length_fn(self.tables, self.list_module, self.str_module, func.id) =>
            {
                match args.as_slice() {
                    [arg] => match &arg.kind {
                        ExprKind::Local(l) => {
                            let base_slot = slots.get(l).copied()?;
                            self.list_len_slots
                                .get(&base_slot)
                                .copied()
                                .map(ContractAtom::Var)
                        }
                        ExprKind::Int(..)
                        | ExprKind::Float(_)
                        | ExprKind::Str(_)
                        | ExprKind::Char(_)
                        | ExprKind::Bool(_)
                        | ExprKind::Unit
                        | ExprKind::Const(_)
                        | ExprKind::FnRef(_)
                        | ExprKind::FuncRef(_)
                        | ExprKind::CallValue { .. }
                        | ExprKind::CallFn { .. }
                        | ExprKind::CallFunc { .. }
                        | ExprKind::CallTrait { .. }
                        | ExprKind::StructLit { .. }
                        | ExprKind::StructUpdate { .. }
                        | ExprKind::EnumLit { .. }
                        | ExprKind::Tuple(_)
                        | ExprKind::Array { .. }
                        | ExprKind::Field { .. }
                        | ExprKind::TupleIndex { .. }
                        | ExprKind::Index { .. }
                        | ExprKind::Block { .. }
                        | ExprKind::If { .. }
                        | ExprKind::Match { .. }
                        | ExprKind::Lambda { .. }
                        | ExprKind::And { .. }
                        | ExprKind::Or { .. }
                        | ExprKind::Try { .. }
                        | ExprKind::Forall(_)
                        | ExprKind::Old(_)
                        | ExprKind::Loop { .. }
                        | ExprKind::Continue { .. }
                        | ExprKind::Closure { .. }
                        | ExprKind::Prim { .. }
                        | ExprKind::Unary { .. }
                        | ExprKind::Template { .. }
                        | ExprKind::CtxLit { .. }
                        | ExprKind::CtxGet { .. }
                        | ExprKind::CtxCall { .. }
                        | ExprKind::Intrinsic { .. }
                        | ExprKind::Error => None,
                    },
                    _ => None,
                }
            }
            ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Bool(_)
            | ExprKind::Unit
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFn { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => None,
        }
    }

    fn lower_diff_fact(
        &self,
        lhs: &Expr,
        rhs: &Expr,
        op: VcCmpOp,
        slots: &HashMap<LocalId, usize>,
    ) -> Option<VcFact> {
        let ExprKind::Prim {
            op: PrimOp::Sub,
            prim,
            args,
        } = &lhs.kind
        else {
            return None;
        };
        prim_to_int_kind(*prim)?;
        let [arg0, arg1] = args.as_ref();
        let ContractAtom::Var(a) = self.lower_contract_atom(arg0, slots)? else {
            return None;
        };
        let ContractAtom::Var(b) = self.lower_contract_atom(arg1, slots)? else {
            return None;
        };
        let ContractAtom::Const(c) = self.lower_contract_atom(rhs, slots)? else {
            return None;
        };
        match op {
            VcCmpOp::Le => Some(VcFact::DiffLe {
                lhs: a,
                rhs: b,
                offset: c,
            }),
            VcCmpOp::Lt => c.checked_sub(1).map(|offset| VcFact::DiffLe {
                lhs: a,
                rhs: b,
                offset,
            }),
            VcCmpOp::Ge => c.checked_neg().map(|offset| VcFact::DiffLe {
                lhs: b,
                rhs: a,
                offset,
            }),
            VcCmpOp::Gt => {
                c.checked_add(1)
                    .and_then(i128::checked_neg)
                    .map(|offset| VcFact::DiffLe {
                        lhs: b,
                        rhs: a,
                        offset,
                    })
            }
            VcCmpOp::Eq | VcCmpOp::Ne => None,
        }
    }

    fn lower_contract_cmp(&self, expr: &Expr, slots: &HashMap<LocalId, usize>) -> Option<VcFact> {
        let ExprKind::Prim { op, prim, args } = &expr.kind else {
            return None;
        };
        prim_to_int_kind(*prim)?;
        let cmp = prim_op_to_vc_cmp(*op)?;
        let [arg0, arg1] = args.as_ref();
        if let Some(diff) = self.lower_diff_fact(arg0, arg1, cmp, slots) {
            return Some(diff);
        }
        let l = self.lower_contract_atom(arg0, slots)?;
        let r = self.lower_contract_atom(arg1, slots)?;
        match (l, r) {
            (ContractAtom::Var(v), ContractAtom::Const(c)) => fact_var_const(v, cmp, c),
            (ContractAtom::Const(c), ContractAtom::Var(v)) => fact_var_const(v, flip_cmp(cmp), c),
            (ContractAtom::Var(a), ContractAtom::Var(b)) => match cmp {
                VcCmpOp::Eq => Some(VcFact::EqVar { lhs: a, rhs: b }),
                VcCmpOp::Lt => Some(VcFact::LtVar { lhs: a, rhs: b }),
                VcCmpOp::Le => Some(VcFact::LeVar { lhs: a, rhs: b }),
                VcCmpOp::Gt => Some(VcFact::LtVar { lhs: b, rhs: a }),
                VcCmpOp::Ge => Some(VcFact::LeVar { lhs: b, rhs: a }),
                VcCmpOp::Ne => None,
            },
            (ContractAtom::Const(_), ContractAtom::Const(_)) => None,
        }
    }

    fn collect_contract_facts(
        &self,
        expr: &Expr,
        slots: &HashMap<LocalId, usize>,
        out: &mut Vec<VcFact>,
        require_all: bool,
    ) -> bool {
        if let ExprKind::And { lhs, rhs } = &expr.kind {
            let l_ok = self.collect_contract_facts(lhs, slots, out, require_all);
            let r_ok = self.collect_contract_facts(rhs, slots, out, require_all);
            return l_ok && r_ok;
        }
        match self.lower_contract_cmp(expr, slots) {
            Some(f) => {
                out.push(f);
                true
            }
            None => !require_all,
        }
    }

    fn lower_straight_expr(
        &mut self,
        expr: &Expr,
        dst_hint: Option<usize>,
        ops: &mut Vec<VcOp>,
        local_slots: &HashMap<LocalId, usize>,
    ) -> Option<usize> {
        match &expr.kind {
            ExprKind::Int(m, neg) => {
                let val = sym_eval::int_lit_i128(m.get(), *neg)?;
                let dst = dst_hint.unwrap_or_else(|| self.alloc_slot());
                self.list_len_slots.remove(&dst);
                ops.push(VcOp::Const { dst, val });
                Some(dst)
            }
            ExprKind::Bool(b) => {
                let dst = dst_hint.unwrap_or_else(|| self.alloc_slot());
                self.list_len_slots.remove(&dst);
                ops.push(VcOp::Const {
                    dst,
                    val: i128::from(*b),
                });
                Some(dst)
            }
            ExprKind::Local(l) => {
                let src = local_slots.get(l).copied()?;
                match dst_hint {
                    Some(dst) => {
                        ops.push(VcOp::Copy { dst, src });
                        match self.list_len_slots.get(&src).copied() {
                            Some(len_s) => {
                                self.list_len_slots.insert(dst, len_s);
                            }
                            None => {
                                self.list_len_slots.remove(&dst);
                            }
                        }
                        Some(dst)
                    }
                    None => Some(src),
                }
            }
            ExprKind::Prim { op, prim, args } => {
                let kind = prim_to_int_kind(*prim)?;
                let [arg0, arg1] = args.as_ref();
                let lhs = self.lower_straight_expr(arg0, None, ops, local_slots)?;
                let rhs = self.lower_straight_expr(arg1, None, ops, local_slots)?;
                let dst = dst_hint.unwrap_or_else(|| self.alloc_slot());
                if let Some(arith_op) = prim_op_to_vc_arith(*op) {
                    let elide_overflow = self.verified.no_overflow.contains(&expr.span);
                    let elide_div = matches!(arith_op, VcArithOp::Div | VcArithOp::Rem)
                        && self.verified.safe_divs.contains(&expr.span);
                    self.list_len_slots.remove(&dst);
                    ops.push(VcOp::Arith {
                        dst,
                        op: arith_op,
                        kind,
                        lhs,
                        rhs,
                        elide_overflow,
                        elide_div,
                    });
                    Some(dst)
                } else if let Some(cmp_op) = prim_op_to_vc_cmp(*op) {
                    self.list_len_slots.remove(&dst);
                    ops.push(VcOp::Cmp {
                        dst,
                        op: cmp_op,
                        lhs,
                        rhs,
                    });
                    Some(dst)
                } else {
                    None
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Neg,
                prim,
                arg,
            } => {
                let kind = prim_to_int_kind(prim.prim())?;
                let src = self.lower_straight_expr(arg, None, ops, local_slots)?;
                let dst = dst_hint.unwrap_or_else(|| self.alloc_slot());
                let elide_overflow = self.verified.no_overflow.contains(&expr.span);
                self.list_len_slots.remove(&dst);
                ops.push(VcOp::Neg {
                    dst,
                    kind,
                    src,
                    elide_overflow,
                });
                Some(dst)
            }
            ExprKind::CallFn { func, args } => {
                if is_length_fn(self.tables, self.list_module, self.str_module, func.id) {
                    let arg = match args.as_slice() {
                        [arg] => arg,
                        _ => return None,
                    };
                    let ExprKind::Local(l) = &arg.kind else {
                        return None;
                    };
                    let base_slot = local_slots.get(l).copied()?;
                    let len_slot = self.list_len_slots.get(&base_slot).copied()?;
                    match dst_hint {
                        Some(dst) => {
                            self.list_len_slots.remove(&dst);
                            ops.push(VcOp::Copy { dst, src: len_slot });
                            Some(dst)
                        }
                        None => Some(len_slot),
                    }
                } else if is_list_fn(self.tables, self.list_module, func.id, "at") {
                    let (arr_expr, idx_expr) = match args.as_slice() {
                        [arr_expr, idx_expr] => (arr_expr, idx_expr),
                        _ => return None,
                    };
                    let ExprKind::Local(l) = &arr_expr.kind else {
                        return None;
                    };
                    let base_slot = local_slots.get(l).copied()?;
                    let len_var = self.list_len_slots.get(&base_slot).copied()?;
                    let idx_var = self.lower_straight_expr(idx_expr, None, ops, local_slots)?;
                    let dst = dst_hint.unwrap_or_else(|| self.alloc_slot());
                    let elide_bounds = self.verified.unchecked_at.contains(&expr.span);
                    self.list_len_slots.remove(&dst);
                    ops.push(VcOp::ListAt {
                        dst,
                        len_var,
                        idx_var,
                        elide_bounds,
                    });
                    Some(dst)
                } else {
                    None
                }
            }
            ExprKind::Block { stmts, tail } => {
                let mut inner_slots = local_slots.clone();
                self.lower_stmts(stmts, ops, &mut inner_slots)?;
                let tail_expr = tail.as_deref()?;
                self.lower_straight_expr(tail_expr, dst_hint, ops, &inner_slots)
            }
            ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Unary { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => None,
        }
    }

    fn lower_stmts(
        &mut self,
        stmts: &[Stmt],
        ops: &mut Vec<VcOp>,
        local_slots: &mut HashMap<LocalId, usize>,
    ) -> Option<()> {
        let mut block_name_slots: HashMap<Name, usize> = HashMap::new();
        for stmt in stmts {
            let Stmt::Let { pattern, value, .. } = stmt else {
                return None;
            };
            match &pattern.kind {
                PatKind::Wild => {
                    let _ = self.lower_straight_expr(value, None, ops, local_slots)?;
                }
                PatKind::Bind { local, sub: None } => {
                    let name = self.body.locals.get(*local).name;
                    let dst = if let Some(&prev) = block_name_slots.get(&name) {
                        prev
                    } else {
                        let s = self.alloc_slot();
                        block_name_slots.insert(name, s);
                        s
                    };
                    let _ = self.lower_straight_expr(value, Some(dst), ops, local_slots)?;
                    local_slots.insert(*local, dst);
                }
                PatKind::Bind { sub: Some(_), .. }
                | PatKind::Unit
                | PatKind::Int(..)
                | PatKind::Float(_)
                | PatKind::Number { .. }
                | PatKind::Str(_)
                | PatKind::Char(_)
                | PatKind::Bool(_)
                | PatKind::Tuple(_)
                | PatKind::Struct { .. }
                | PatKind::Variant { .. }
                | PatKind::Array { .. }
                | PatKind::Or(_)
                | PatKind::Error => return None,
            }
        }
        Some(())
    }

    fn lower_branch_cond(
        &mut self,
        cond: &Expr,
        ops: &mut Vec<VcOp>,
        local_slots: &HashMap<LocalId, usize>,
    ) -> Option<(usize, usize, VcCmpOp)> {
        let ExprKind::Prim { op, prim, args } = &cond.kind else {
            return None;
        };
        prim_to_int_kind(*prim)?;
        let cmp = prim_op_to_vc_cmp(*op)?;
        let [arg0, arg1] = args.as_ref();
        let lhs = self.lower_straight_expr(arg0, None, ops, local_slots)?;
        let rhs = self.lower_straight_expr(arg1, None, ops, local_slots)?;
        Some((lhs, rhs, cmp))
    }

    fn lower_return_post(&self, ret_var: usize, ops: &mut Vec<VcOp>) -> Option<VcFact> {
        let Some(fc) = self.contracts else {
            return Some(VcFact::LeVar {
                lhs: ret_var,
                rhs: ret_var,
            });
        };
        if fc.ensures.is_empty() {
            return Some(VcFact::LeVar {
                lhs: ret_var,
                rhs: ret_var,
            });
        }
        let mut slots = self.contract_param_slots.clone();
        slots.extend(fc.ret_local.map(|rl| (rl, ret_var)));
        let mut facts = Vec::new();
        for ens in &fc.ensures {
            if !self.collect_contract_facts(&ens.expr, &slots, &mut facts, true) {
                return None;
            }
        }
        let post = facts.pop()?;
        for fact in facts {
            ops.push(VcOp::AssertGoal { fact });
        }
        Some(post)
    }

    fn lower_tail_expr(
        &mut self,
        expr: &Expr,
        mut ops: Vec<VcOp>,
        mut local_slots: HashMap<LocalId, usize>,
    ) -> Option<usize> {
        match &expr.kind {
            ExprKind::Block { stmts, tail } => {
                self.lower_stmts(stmts, &mut ops, &mut local_slots)?;
                let tail_expr = tail.as_deref()?;
                self.lower_tail_expr(tail_expr, ops, local_slots)
            }
            ExprKind::If { cond, then, else_ } => {
                let (lhs, rhs, op) = self.lower_branch_cond(cond, &mut ops, &local_slots)?;
                let then_idx = self.lower_tail_expr(then, Vec::new(), local_slots.clone())?;
                let else_idx = self.lower_tail_expr(else_, Vec::new(), local_slots)?;
                let idx = self.nodes.len();
                self.nodes.push(VcNode {
                    ops,
                    term: VcTerm::Branch {
                        lhs,
                        rhs,
                        op,
                        then_idx,
                        else_idx,
                    },
                });
                Some(idx)
            }
            ExprKind::Int(..)
            | ExprKind::Bool(_)
            | ExprKind::Local(_)
            | ExprKind::Prim { .. }
            | ExprKind::Unary { .. }
            | ExprKind::CallFn { .. } => {
                let ret_var = self.lower_straight_expr(expr, None, &mut ops, &local_slots)?;
                let post = self.lower_return_post(ret_var, &mut ops)?;
                let idx = self.nodes.len();
                self.nodes.push(VcNode {
                    ops,
                    term: VcTerm::Return { ret_var, post },
                });
                Some(idx)
            }
            ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_)
            | ExprKind::Unit
            | ExprKind::Const(_)
            | ExprKind::FnRef(_)
            | ExprKind::FuncRef(_)
            | ExprKind::CallValue { .. }
            | ExprKind::CallFunc { .. }
            | ExprKind::CallTrait { .. }
            | ExprKind::StructLit { .. }
            | ExprKind::StructUpdate { .. }
            | ExprKind::EnumLit { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array { .. }
            | ExprKind::Field { .. }
            | ExprKind::TupleIndex { .. }
            | ExprKind::Index { .. }
            | ExprKind::Match { .. }
            | ExprKind::Lambda { .. }
            | ExprKind::And { .. }
            | ExprKind::Or { .. }
            | ExprKind::Try { .. }
            | ExprKind::Forall(_)
            | ExprKind::Old(_)
            | ExprKind::Loop { .. }
            | ExprKind::Continue { .. }
            | ExprKind::Closure { .. }
            | ExprKind::Template { .. }
            | ExprKind::CtxLit { .. }
            | ExprKind::CtxGet { .. }
            | ExprKind::CtxCall { .. }
            | ExprKind::Intrinsic { .. }
            | ExprKind::Error => None,
        }
    }
}

/// Lowers a pure function + its candidate elision spans into the Core IR VC
/// representation checked by [`vc_check_program`]. Returns `None` when the
/// function uses constructs outside the Core IR subset.
pub fn lower_fn_to_vc(
    checked: &Checked,
    fid: FnId,
    body: &typed::Body,
    verified: &VerifiedFn,
) -> Option<LoweredVcProgram> {
    if !sym_eval::is_pure_or_alloc_only(checked, fid) {
        return None;
    }
    let contracts = checked.fn_contracts.get(&fid).map(|fc| fc.as_ref());
    if let Some(fc) = contracts {
        if !fc.on_crash.is_empty() {
            return None;
        }
    }

    let mut lowerer = VcLowerer {
        tables: &checked.tables,
        list_module: checked.list_module,
        str_module: checked.str_module,
        body,
        verified,
        contracts,
        next_slot: 0,
        list_len_slots: HashMap::new(),
        contract_param_slots: HashMap::new(),
        nodes: Vec::new(),
    };

    let mut init_facts = Vec::new();
    let mut local_slots = HashMap::new();
    let mut param_slot_list = Vec::with_capacity(body.params.len());

    for &p in &body.params {
        let slot = lowerer.alloc_slot();
        local_slots.insert(p, slot);
        param_slot_list.push(slot);
        let pty = body.locals.get(p).ty;
        if let Some(kind) = sym_eval::int_prim_of(checked, &pty).and_then(prim_to_int_kind) {
            let (lo, hi) = int_prim_range(kind);
            init_facts.push(VcFact::Bounds { var: slot, lo, hi });
        } else if sym_eval::is_list_or_str(checked, &pty) {
            let len_slot = lowerer.alloc_slot();
            lowerer.list_len_slots.insert(slot, len_slot);
            init_facts.push(VcFact::Bounds {
                var: len_slot,
                lo: 0,
                hi: i64::MAX as i128,
            });
        }
    }

    if let Some(fc) = contracts {
        for (&cl, &slot) in fc.params.iter().zip(param_slot_list.iter()) {
            lowerer.contract_param_slots.insert(cl, slot);
        }
        for req in &fc.requires {
            let _ = lowerer.collect_contract_facts(
                &req.expr,
                &lowerer.contract_param_slots,
                &mut init_facts,
                false,
            );
        }
    }

    let root = lowerer.lower_tail_expr(&body.expr, Vec::new(), local_slots)?;
    Some(LoweredVcProgram {
        nodes: lowerer.nodes,
        root,
        init_facts,
        fuel: DEFAULT_VC_FUEL,
    })
}

/// Independently certifies a verified function and its elision spans through
/// the Lean-4-proved [`vc_check_program`] kernel.
pub fn certify_fn(checked: &Checked, fid: FnId, body: &typed::Body, verified: &VerifiedFn) -> bool {
    match lower_fn_to_vc(checked, fid, body, verified) {
        Some(prog) => vc_check_program(&prog.nodes, prog.root, &prog.init_facts, prog.fuel),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tampered_elide_overflow_add_rejected() {
        let mut prog = LoweredVcProgram {
            nodes: vec![VcNode {
                ops: vec![VcOp::Arith {
                    dst: 2,
                    op: VcArithOp::Add,
                    kind: VerifyIntKind::I8,
                    lhs: 0,
                    rhs: 1,
                    elide_overflow: false,
                    elide_div: false,
                }],
                term: VcTerm::Return {
                    ret_var: 2,
                    post: VcFact::LeVar { lhs: 2, rhs: 2 },
                },
            }],
            root: 0,
            init_facts: vec![
                VcFact::Bounds {
                    var: 0,
                    lo: -128,
                    hi: 127,
                },
                VcFact::Bounds {
                    var: 1,
                    lo: -128,
                    hi: 127,
                },
            ],
            fuel: DEFAULT_VC_FUEL,
        };
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Forge `elide_overflow = true` on an unchecked add: MUST reject.
        if let VcOp::Arith { elide_overflow, .. } = &mut prog.nodes[0].ops[0] {
            *elide_overflow = true;
        }
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));
    }

    #[test]
    fn tampered_elide_div_zero_and_signed_min_neg_one_rejected() {
        // 1. Unguarded division by possibly-zero divisor.
        let mut prog = LoweredVcProgram {
            nodes: vec![VcNode {
                ops: vec![VcOp::Arith {
                    dst: 2,
                    op: VcArithOp::Div,
                    kind: VerifyIntKind::I8,
                    lhs: 0,
                    rhs: 1,
                    elide_overflow: false,
                    elide_div: false,
                }],
                term: VcTerm::Return {
                    ret_var: 2,
                    post: VcFact::LeVar { lhs: 2, rhs: 2 },
                },
            }],
            root: 0,
            init_facts: vec![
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
            ],
            fuel: DEFAULT_VC_FUEL,
        };
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Forge `elide_div = true` without rhs != 0: MUST reject.
        if let VcOp::Arith { elide_div, .. } = &mut prog.nodes[0].ops[0] {
            *elide_div = true;
        }
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Even with rhs != 0, signed MIN / -1 is still possible: MUST reject.
        prog.init_facts.push(VcFact::NeConst { var: 1, val: 0 });
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Adding rhs != -1 makes it genuinely safe: MUST accept.
        prog.init_facts.push(VcFact::NeConst { var: 1, val: -1 });
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));
    }

    #[test]
    fn tampered_elide_bounds_oob_list_at_rejected() {
        let mut prog = LoweredVcProgram {
            nodes: vec![VcNode {
                ops: vec![VcOp::ListAt {
                    dst: 2,
                    len_var: 0,
                    idx_var: 1,
                    elide_bounds: false,
                }],
                term: VcTerm::Return {
                    ret_var: 2,
                    post: VcFact::LeVar { lhs: 2, rhs: 2 },
                },
            }],
            root: 0,
            init_facts: vec![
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
            ],
            fuel: DEFAULT_VC_FUEL,
        };
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Forge `elide_bounds = true` when idx <= len (not idx < len): MUST reject.
        if let VcOp::ListAt { elide_bounds, .. } = &mut prog.nodes[0].ops[0] {
            *elide_bounds = true;
        }
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // With idx < len, elide_bounds = true passes.
        prog.init_facts.push(VcFact::LtVar { lhs: 1, rhs: 0 });
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));
    }

    #[test]
    fn tampered_postcondition_and_assert_goal_rejected() {
        let mut prog = LoweredVcProgram {
            nodes: vec![VcNode {
                ops: vec![VcOp::Arith {
                    dst: 2,
                    op: VcArithOp::Add,
                    kind: VerifyIntKind::I8,
                    lhs: 0,
                    rhs: 1,
                    elide_overflow: true,
                    elide_div: false,
                }],
                term: VcTerm::Return {
                    ret_var: 2,
                    post: VcFact::Bounds {
                        var: 2,
                        lo: 0,
                        hi: 20,
                    },
                },
            }],
            root: 0,
            init_facts: vec![
                VcFact::Bounds {
                    var: 0,
                    lo: 0,
                    hi: 10,
                },
                VcFact::Bounds {
                    var: 1,
                    lo: 0,
                    hi: 10,
                },
            ],
            fuel: DEFAULT_VC_FUEL,
        };
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Strengthen `post` to a false fact (hi: 19): MUST reject.
        prog.nodes[0].term = VcTerm::Return {
            ret_var: 2,
            post: VcFact::Bounds {
                var: 2,
                lo: 0,
                hi: 19,
            },
        };
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Restore valid post, inject false AssertGoal: MUST reject.
        prog.nodes[0].term = VcTerm::Return {
            ret_var: 2,
            post: VcFact::Bounds {
                var: 2,
                lo: 0,
                hi: 20,
            },
        };
        prog.nodes[0].ops.push(VcOp::AssertGoal {
            fact: VcFact::Bounds {
                var: 2,
                lo: 1,
                hi: 20,
            },
        });
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));
    }

    #[test]
    fn tampered_neg_overflow_rejected() {
        let mut prog = LoweredVcProgram {
            nodes: vec![VcNode {
                ops: vec![VcOp::Neg {
                    dst: 1,
                    kind: VerifyIntKind::I8,
                    src: 0,
                    elide_overflow: false,
                }],
                term: VcTerm::Return {
                    ret_var: 1,
                    post: VcFact::LeVar { lhs: 1, rhs: 1 },
                },
            }],
            root: 0,
            init_facts: vec![VcFact::Bounds {
                var: 0,
                lo: -128,
                hi: 127,
            }],
            fuel: DEFAULT_VC_FUEL,
        };
        assert!(vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));

        // Forge `elide_overflow = true` on `-x` where `x` can be `-128`: MUST reject.
        if let VcOp::Neg { elide_overflow, .. } = &mut prog.nodes[0].ops[0] {
            *elide_overflow = true;
        }
        assert!(!vc_check_program(
            &prog.nodes,
            prog.root,
            &prog.init_facts,
            prog.fuel
        ));
    }

    #[test]
    fn shadowed_list_local_invalidates_list_len_slots() {
        use buri_diagnostics::diagnostics::{FileId, Span};
        use buri_semantics::compiler::semantics::typed::{
            Body, Callee, Expr, Local, Locals, Magnitude, Pattern, Stmt,
        };
        use buri_semantics::compiler::semantics::types::{
            AstRef, FnInfo, ParamInfo, ParamRole, Ty,
        };
        use std::sync::Arc;

        let mut tables = Tables::default();
        let dummy = Span::new(FileId(0), 0, 0);
        let list_mod = ModuleId::PRIMITIVES;

        let int_ty = tables.prim(Prim::I64);
        let list_int_ty = Ty::array(int_ty);
        let list_list_int_ty = Ty::array(list_int_ty);

        let at_fid = tables.add_fn(FnInfo {
            name: String::from("at"),
            module: list_mod,
            generics: Arc::from([]),
            params: vec![
                ParamInfo {
                    name: String::from("xs"),
                    ty: list_list_int_ty,
                    role: ParamRole::Normal,
                    span: dummy,
                },
                ParamInfo {
                    name: String::from("i"),
                    ty: int_ty,
                    role: ParamRole::Normal,
                    span: dummy,
                },
            ],
            ret: list_int_ty,
            exported: true,
            span: dummy,
            self_ty: None,
            head: None,
            impl_of: None,
            ast: AstRef::Builtin,
            intrinsic: true,
            has_contracts: false,
            has_requires: false,
            is_lemma: false,
        });

        let mut locals = Locals::default();
        let xs = locals.push(Local {
            name: Name::from("xs"),
            ty: list_list_int_ty,
            span: dummy,
        });
        let ys = locals.push(Local {
            name: Name::from("ys"),
            ty: list_int_ty,
            span: dummy,
        });
        let a1 = locals.push(Local {
            name: Name::from("a"),
            ty: list_int_ty,
            span: dummy,
        });
        let a2 = locals.push(Local {
            name: Name::from("a"),
            ty: list_int_ty,
            span: dummy,
        });

        let zero_expr = Expr {
            kind: ExprKind::Int(Magnitude::new(0), false),
            ty: int_ty,
            span: dummy,
        };
        let five_expr = Expr {
            kind: ExprKind::Int(Magnitude::new(5), false),
            ty: int_ty,
            span: dummy,
        };
        let xs_at_0 = Expr {
            kind: ExprKind::CallFn {
                func: Callee {
                    id: at_fid,
                    targs: Vec::new(),
                },
                args: vec![
                    Expr {
                        kind: ExprKind::Local(xs),
                        ty: list_list_int_ty,
                        span: dummy,
                    },
                    zero_expr,
                ],
            },
            ty: list_int_ty,
            span: dummy,
        };
        let a2_at_5_span = Span::new(FileId(0), 100, 108);
        let a2_at_5 = Expr {
            kind: ExprKind::CallFn {
                func: Callee {
                    id: at_fid,
                    targs: Vec::new(),
                },
                args: vec![
                    Expr {
                        kind: ExprKind::Local(a2),
                        ty: list_int_ty,
                        span: dummy,
                    },
                    five_expr,
                ],
            },
            ty: int_ty,
            span: a2_at_5_span,
        };

        // Body:
        //   let a = ys;
        //   let a = xs.at(0);
        //   a.at(5)
        let body = Body {
            locals,
            params: vec![xs, ys],
            expr: Expr {
                kind: ExprKind::Block {
                    stmts: vec![
                        Stmt::Let {
                            pattern: Pattern {
                                kind: PatKind::Bind {
                                    local: a1,
                                    sub: None,
                                },
                                ty: list_int_ty,
                                span: dummy,
                            },
                            value: Expr {
                                kind: ExprKind::Local(ys),
                                ty: list_int_ty,
                                span: dummy,
                            },
                            span: dummy,
                        },
                        Stmt::Let {
                            pattern: Pattern {
                                kind: PatKind::Bind {
                                    local: a2,
                                    sub: None,
                                },
                                ty: list_int_ty,
                                span: dummy,
                            },
                            value: xs_at_0,
                            span: dummy,
                        },
                    ],
                    tail: Some(Box::new(a2_at_5)),
                },
                ty: int_ty,
                span: dummy,
            },
            bounds_used: Vec::new(),
            bounds_written: Vec::new(),
            needs_verify: true,
        };

        let mut verified = VerifiedFn::default();
        verified.unchecked_at.insert(a2_at_5_span);

        let mut lowerer = VcLowerer {
            tables: &tables,
            list_module: Some(list_mod),
            str_module: None,
            body: &body,
            verified: &verified,
            contracts: None,
            next_slot: 0,
            list_len_slots: HashMap::new(),
            contract_param_slots: HashMap::new(),
            nodes: Vec::new(),
        };
        let xs_slot = lowerer.alloc_slot();
        let xs_len = lowerer.alloc_slot();
        lowerer.list_len_slots.insert(xs_slot, xs_len);
        let ys_slot = lowerer.alloc_slot();
        let ys_len = lowerer.alloc_slot();
        lowerer.list_len_slots.insert(ys_slot, ys_len);
        let mut local_slots = HashMap::new();
        local_slots.insert(xs, xs_slot);
        local_slots.insert(ys, ys_slot);

        // `let a = xs.at(0)` overwrote the slot reused from `let a = ys`, so
        // `list_len_slots` MUST be cleared and `a.at(5)` MUST NOT lower using
        // `ys`'s length slot!
        assert!(lowerer
            .lower_tail_expr(&body.expr, Vec::new(), local_slots)
            .is_none());
    }
}
