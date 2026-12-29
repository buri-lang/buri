//! Verified pure core of Buri's type-certificate, purity, and post-monomorphization
//! checkers.
//!
//! All data structures use flat arena indices (`Copy` handles) so Hax/Aeneas
//! extracts every function directly to Lean 4 without nested-inductive types.

/// Buri's ten fixed-width integer primitive types.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum IntKind {
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
}

/// Primitive types modeled by the certificate kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum PrimType {
    Boolean,
    Int(IntKind),
    F32,
    F64,
    Char,
    Str,
    Template,
}

/// Binary primitive operations.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum PrimBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// Unary primitive operations.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum PrimUnOp {
    Neg,
    BitNot,
    Not,
}

/// Returns whether `(low, high, negative)` — representing `+(high * 2^64 + low)`
/// when `!negative` and `-(high * 2^64 + low)` when `negative` — fits in `kind`.
pub fn int_fits_kind(low: u64, high: u64, negative: bool, kind: IntKind) -> bool {
    let is_zero = (low == 0) & (high == 0);
    match negative & !is_zero {
        true => match kind {
            IntKind::I8 => (high == 0) & (low <= 128),
            IntKind::I16 => (high == 0) & (low <= 32_768),
            IntKind::I32 => (high == 0) & (low <= 2_147_483_648),
            IntKind::I64 => (high == 0) & (low <= 9_223_372_036_854_775_808),
            IntKind::I128 => {
                (high < 9_223_372_036_854_775_808)
                    | ((high == 9_223_372_036_854_775_808) & (low == 0))
            }
            IntKind::U8 | IntKind::U16 | IntKind::U32 | IntKind::U64 | IntKind::U128 => false,
        },
        false => match kind {
            IntKind::I8 => (high == 0) & (low <= 127),
            IntKind::I16 => (high == 0) & (low <= 32_767),
            IntKind::I32 => (high == 0) & (low <= 2_147_483_647),
            IntKind::I64 => (high == 0) & (low <= 9_223_372_036_854_775_807),
            IntKind::I128 => high <= 9_223_372_036_854_775_807,
            IntKind::U8 => (high == 0) & (low <= 255),
            IntKind::U16 => (high == 0) & (low <= 65_535),
            IntKind::U32 => (high == 0) & (low <= 4_294_967_295),
            IntKind::U64 => high == 0,
            IntKind::U128 => true,
        },
    }
}

/// Returns whether `prim` is an integer primitive.
pub fn prim_is_integer(prim: PrimType) -> bool {
    matches!(prim, PrimType::Int(_))
}

/// Returns whether `prim` is a signed integer primitive.
pub fn prim_is_signed_int(prim: PrimType) -> bool {
    matches!(
        prim,
        PrimType::Int(IntKind::I8 | IntKind::I16 | IntKind::I32 | IntKind::I64 | IntKind::I128)
    )
}

/// Returns whether `prim` is a floating-point primitive.
pub fn prim_is_float(prim: PrimType) -> bool {
    matches!(prim, PrimType::F32 | PrimType::F64)
}

/// Returns whether `prim` is numeric (integer or float).
pub fn prim_is_numeric(prim: PrimType) -> bool {
    prim_is_integer(prim) | prim_is_float(prim)
}

/// Result primitive type of a binary primitive operation on two operands of type `operand`.
pub fn prim_binop_result(op: PrimBinOp, operand: PrimType) -> Option<PrimType> {
    match op {
        PrimBinOp::Add | PrimBinOp::Sub | PrimBinOp::Mul | PrimBinOp::Div | PrimBinOp::Rem => {
            match prim_is_numeric(operand) {
                true => Some(operand),
                false => None,
            }
        }
        PrimBinOp::BitAnd | PrimBinOp::BitOr | PrimBinOp::BitXor => {
            match prim_is_integer(operand) {
                true => Some(operand),
                false => None,
            }
        }
        PrimBinOp::Eq | PrimBinOp::Ne => Some(PrimType::Boolean),
        PrimBinOp::Lt | PrimBinOp::Le | PrimBinOp::Gt | PrimBinOp::Ge => match operand {
            PrimType::Template => None,
            PrimType::Boolean
            | PrimType::Int(_)
            | PrimType::F32
            | PrimType::F64
            | PrimType::Char
            | PrimType::Str => Some(PrimType::Boolean),
        },
    }
}

/// Result primitive type of a unary primitive operation on an operand of type `operand`.
pub fn prim_unop_result(op: PrimUnOp, operand: PrimType) -> Option<PrimType> {
    match op {
        PrimUnOp::Neg => match prim_is_signed_int(operand) | prim_is_float(operand) {
            true => Some(operand),
            false => None,
        },
        PrimUnOp::BitNot => match prim_is_integer(operand) {
            true => Some(operand),
            false => None,
        },
        PrimUnOp::Not => match operand {
            PrimType::Boolean => Some(PrimType::Boolean),
            PrimType::Int(_)
            | PrimType::F32
            | PrimType::F64
            | PrimType::Char
            | PrimType::Str
            | PrimType::Template => None,
        },
    }
}

/// Handle to a type stored in a [`CoreTyPool`].
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub struct CoreTyId(pub usize);

/// One node in the flat core type arena.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub enum CoreTyNode {
    Unit,
    Prim(PrimType),
    Array(CoreTyId),
    Tuple(Vec<CoreTyId>),
    FnTy {
        params: Vec<CoreTyId>,
        ret: CoreTyId,
    },
    Nominal(u32),
    Ctx(u32),
    Param(u32),
}

/// Flat arena of core types (nodes added bottom-up so child indices are strictly smaller).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct CoreTyPool {
    pub nodes: Vec<CoreTyNode>,
}

impl CoreTyPool {
    pub fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    pub fn push(&mut self, node: CoreTyNode) -> CoreTyId {
        let index = self.nodes.len();
        self.nodes.push(node);
        CoreTyId(index)
    }

    pub fn get(&self, id: CoreTyId) -> Option<&CoreTyNode> {
        self.nodes.get(id.0)
    }
}

impl Default for CoreTyPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Returns whether `ty` is in bounds and contains no generic `Param` nodes.
pub fn is_concrete_ty(pool: &CoreTyPool, ty: CoreTyId) -> bool {
    match pool.get(ty) {
        None => false,
        Some(node) => match node {
            CoreTyNode::Unit
            | CoreTyNode::Prim(_)
            | CoreTyNode::Nominal(_)
            | CoreTyNode::Ctx(_) => true,
            CoreTyNode::Param(_) => false,
            CoreTyNode::Array(elem) => is_concrete_ty(pool, *elem),
            CoreTyNode::Tuple(elems) => all_concrete_tys(pool, elems, 0),
            CoreTyNode::FnTy { params, ret } => match all_concrete_tys(pool, params, 0) {
                false => false,
                true => is_concrete_ty(pool, *ret),
            },
        },
    }
}

fn all_concrete_tys(pool: &CoreTyPool, tys: &[CoreTyId], index: usize) -> bool {
    match tys.get(index) {
        None => true,
        Some(&ty) => match is_concrete_ty(pool, ty) {
            true => all_concrete_tys(pool, tys, index.saturating_add(1)),
            false => false,
        },
    }
}

/// Returns whether a value of type `ty` may carry an effect (conservatively
/// treating `Ctx` and opaque `Param` as effect-carrying, matching Buri's
/// lambda-capture purity rule).
pub fn ty_may_carry_effect(pool: &CoreTyPool, ty: CoreTyId) -> bool {
    match pool.get(ty) {
        None => true,
        Some(node) => match node {
            CoreTyNode::Unit | CoreTyNode::Prim(_) | CoreTyNode::Nominal(_) => false,
            CoreTyNode::Ctx(_) | CoreTyNode::Param(_) => true,
            CoreTyNode::Array(elem) => ty_may_carry_effect(pool, *elem),
            CoreTyNode::Tuple(elems) => any_may_carry_effect(pool, elems, 0),
            CoreTyNode::FnTy { ret, .. } => ty_may_carry_effect(pool, *ret),
        },
    }
}

fn any_may_carry_effect(pool: &CoreTyPool, tys: &[CoreTyId], index: usize) -> bool {
    match tys.get(index) {
        None => false,
        Some(&ty) => match ty_may_carry_effect(pool, ty) {
            true => true,
            false => any_may_carry_effect(pool, tys, index.saturating_add(1)),
        },
    }
}

/// Verifies that every captured local index is in bounds and cannot carry an effect.
pub fn check_lambda_captures(pool: &CoreTyPool, locals: &[CoreTyId], captures: &[usize]) -> bool {
    check_lambda_captures_from(pool, locals, captures, 0)
}

fn check_lambda_captures_from(
    pool: &CoreTyPool,
    locals: &[CoreTyId],
    captures: &[usize],
    index: usize,
) -> bool {
    match captures.get(index) {
        None => true,
        Some(&local_idx) => match locals.get(local_idx) {
            None => false,
            Some(&local_ty) => match ty_may_carry_effect(pool, local_ty) {
                true => false,
                false => {
                    check_lambda_captures_from(pool, locals, captures, index.saturating_add(1))
                }
            },
        },
    }
}

/// Verifies that `arg_tys` matches `param_tys` element-for-element and `ret_ty == expected_ret`.
pub fn check_call_signature(
    param_tys: &[CoreTyId],
    ret_ty: CoreTyId,
    arg_tys: &[CoreTyId],
    expected_ret: CoreTyId,
) -> bool {
    match (ret_ty == expected_ret) & (param_tys.len() == arg_tys.len()) {
        false => false,
        true => tys_equal_slice(param_tys, arg_tys),
    }
}

/// Verifies a `tail_calls` `Continue` jump: target entry is in bounds and
/// rebound argument types match the target loop's parameter types.
pub fn check_loop_continue(
    entry_count: usize,
    target_entry: usize,
    param_tys: &[CoreTyId],
    arg_tys: &[CoreTyId],
) -> bool {
    match (target_entry < entry_count) & (param_tys.len() == arg_tys.len()) {
        false => false,
        true => tys_equal_slice(param_tys, arg_tys),
    }
}

fn tys_equal_slice(left: &[CoreTyId], right: &[CoreTyId]) -> bool {
    match left.len() == right.len() {
        false => false,
        true => tys_equal_slice_from(left, right, 0),
    }
}

fn tys_equal_slice_from(left: &[CoreTyId], right: &[CoreTyId], index: usize) -> bool {
    match left.get(index) {
        None => true,
        Some(&l) => match right.get(index) {
            None => false,
            Some(&r) => match l == r {
                true => tys_equal_slice_from(left, right, index.saturating_add(1)),
                false => false,
            },
        },
    }
}

/// Handle to a core expression stored in a [`CoreExprPool`].
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Hash, Debug))]
pub struct CoreExprId(pub usize);

/// Function signature entry for direct-call & loop-continue checking.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct CoreFuncSig {
    pub params: Vec<CoreTyId>,
    pub ret: CoreTyId,
    pub loop_entries: usize,
}

/// One node in the flat core expression arena.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub enum CoreExprNode {
    Unit,
    BoolLit(bool),
    IntLit {
        low: u64,
        high: u64,
        negative: bool,
        kind: IntKind,
    },
    Local(usize),
    Tuple(Vec<CoreExprId>),
    TupleIndex {
        base: CoreExprId,
        index: usize,
    },
    If {
        cond: CoreExprId,
        then_branch: CoreExprId,
        else_branch: CoreExprId,
    },
    Let {
        value: CoreExprId,
        body: CoreExprId,
    },
    PrimBin {
        op: PrimBinOp,
        prim: PrimType,
        lhs: CoreExprId,
        rhs: CoreExprId,
    },
    PrimUn {
        op: PrimUnOp,
        prim: PrimType,
        arg: CoreExprId,
    },
    Lambda {
        param_ty: CoreTyId,
        ret_ty: CoreTyId,
        captures: Vec<usize>,
        body: CoreExprId,
    },
    CallValue {
        callee: CoreExprId,
        arg: CoreExprId,
    },
    CallFunc {
        func_idx: usize,
        args: Vec<CoreExprId>,
    },
    Loop {
        entries: Vec<CoreExprId>,
    },
    Continue {
        target_func: Option<usize>,
        entry: usize,
        args: Vec<CoreExprId>,
    },
}

/// Annotated core expression: node + claimed result type.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct CoreExprEntry {
    pub node: CoreExprNode,
    pub ty: CoreTyId,
}

/// Flat arena of annotated core expressions (bottom-up so child indices are strictly smaller).
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct CoreExprPool {
    pub entries: Vec<CoreExprEntry>,
}

impl CoreExprPool {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub fn push(&mut self, node: CoreExprNode, ty: CoreTyId) -> CoreExprId {
        let index = self.entries.len();
        self.entries.push(CoreExprEntry { node, ty });
        CoreExprId(index)
    }

    pub fn get(&self, id: CoreExprId) -> Option<&CoreExprEntry> {
        self.entries.get(id.0)
    }
}

impl Default for CoreExprPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Enclosing loop metadata when checking a function body containing `Loop`/`Continue`.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug))]
pub struct LoopContext {
    pub entry_count: usize,
    pub param_count: usize,
}

/// Verifies that `expr_id` is well-typed at `expected_ty` under `locals` and `funcs`.
///
/// When `concrete_only` is `true`, every expression type must also satisfy
/// [`is_concrete_ty`] (no generic `Param` remaining).
fn concrete_check(ty_pool: &CoreTyPool, ty: CoreTyId, concrete_only: bool) -> bool {
    match concrete_only {
        true => is_concrete_ty(ty_pool, ty),
        false => true,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn check_core_expr(
    ty_pool: &CoreTyPool,
    expr_pool: &CoreExprPool,
    funcs: &[CoreFuncSig],
    locals: &[CoreTyId],
    loop_ctx: Option<LoopContext>,
    expr_id: CoreExprId,
    expected_ty: CoreTyId,
    concrete_only: bool,
) -> bool {
    match expr_pool.get(expr_id) {
        None => false,
        Some(entry) => match entry.ty == expected_ty {
            false => false,
            true => match ty_pool.get(entry.ty) {
                None => false,
                Some(ty_node) => match concrete_check(ty_pool, entry.ty, concrete_only) {
                    false => false,
                    true => match &entry.node {
                        CoreExprNode::Unit => matches!(ty_node, CoreTyNode::Unit),
                        CoreExprNode::BoolLit(_) => {
                            matches!(ty_node, CoreTyNode::Prim(PrimType::Boolean))
                        }
                        CoreExprNode::IntLit {
                            low,
                            high,
                            negative,
                            kind,
                        } => match ty_node {
                            CoreTyNode::Prim(PrimType::Int(ty_kind)) => match *ty_kind == *kind {
                                false => false,
                                true => int_fits_kind(*low, *high, *negative, *kind),
                            },
                            CoreTyNode::Unit
                            | CoreTyNode::Prim(_)
                            | CoreTyNode::Array(_)
                            | CoreTyNode::Tuple(_)
                            | CoreTyNode::FnTy { .. }
                            | CoreTyNode::Nominal(_)
                            | CoreTyNode::Ctx(_)
                            | CoreTyNode::Param(_) => false,
                        },
                        CoreExprNode::Local(local_idx) => match locals.get(*local_idx) {
                            Some(&local_ty) => local_ty == expected_ty,
                            None => false,
                        },
                        CoreExprNode::Tuple(elem_exprs) => match ty_node {
                            CoreTyNode::Tuple(elem_tys) => {
                                match elem_exprs.len() == elem_tys.len() {
                                    false => false,
                                    true => check_expr_list(
                                        ty_pool,
                                        expr_pool,
                                        funcs,
                                        locals,
                                        loop_ctx,
                                        elem_exprs,
                                        elem_tys,
                                        0,
                                        concrete_only,
                                    ),
                                }
                            }
                            CoreTyNode::Unit
                            | CoreTyNode::Prim(_)
                            | CoreTyNode::Array(_)
                            | CoreTyNode::FnTy { .. }
                            | CoreTyNode::Nominal(_)
                            | CoreTyNode::Ctx(_)
                            | CoreTyNode::Param(_) => false,
                        },
                        CoreExprNode::TupleIndex { base, index } => match expr_pool.get(*base) {
                            None => false,
                            Some(base_entry) => match ty_pool.get(base_entry.ty) {
                                Some(CoreTyNode::Tuple(elem_tys)) => match elem_tys.get(*index) {
                                    None => false,
                                    Some(&field_ty) => match field_ty == expected_ty {
                                        false => false,
                                        true => check_core_expr(
                                            ty_pool,
                                            expr_pool,
                                            funcs,
                                            locals,
                                            loop_ctx,
                                            *base,
                                            base_entry.ty,
                                            concrete_only,
                                        ),
                                    },
                                },
                                _ => false,
                            },
                        },
                        CoreExprNode::If {
                            cond,
                            then_branch,
                            else_branch,
                        } => match expr_pool.get(*cond) {
                            None => false,
                            Some(cond_entry) => match ty_pool.get(cond_entry.ty) {
                                Some(CoreTyNode::Prim(PrimType::Boolean)) => {
                                    match check_core_expr(
                                        ty_pool,
                                        expr_pool,
                                        funcs,
                                        locals,
                                        loop_ctx,
                                        *cond,
                                        cond_entry.ty,
                                        concrete_only,
                                    ) {
                                        false => false,
                                        true => match check_core_expr(
                                            ty_pool,
                                            expr_pool,
                                            funcs,
                                            locals,
                                            loop_ctx,
                                            *then_branch,
                                            expected_ty,
                                            concrete_only,
                                        ) {
                                            false => false,
                                            true => check_core_expr(
                                                ty_pool,
                                                expr_pool,
                                                funcs,
                                                locals,
                                                loop_ctx,
                                                *else_branch,
                                                expected_ty,
                                                concrete_only,
                                            ),
                                        },
                                    }
                                }
                                _ => false,
                            },
                        },
                        CoreExprNode::Let { value, body } => match expr_pool.get(*value) {
                            None => false,
                            Some(val_entry) => match check_core_expr(
                                ty_pool,
                                expr_pool,
                                funcs,
                                locals,
                                loop_ctx,
                                *value,
                                val_entry.ty,
                                concrete_only,
                            ) {
                                false => false,
                                true => {
                                    let mut extended_locals: Vec<CoreTyId> =
                                        Vec::with_capacity(locals.len().saturating_add(1));
                                    extended_locals.extend_from_slice(locals);
                                    extended_locals.push(val_entry.ty);
                                    check_core_expr(
                                        ty_pool,
                                        expr_pool,
                                        funcs,
                                        &extended_locals,
                                        loop_ctx,
                                        *body,
                                        expected_ty,
                                        concrete_only,
                                    )
                                }
                            },
                        },
                        CoreExprNode::PrimBin { op, prim, lhs, rhs } => {
                            match prim_binop_result(*op, *prim) {
                                None => false,
                                Some(result_prim) => match ty_node {
                                    CoreTyNode::Prim(expected_prim) => {
                                        match *expected_prim == result_prim {
                                            false => false,
                                            true => match expr_pool.get(*lhs) {
                                                None => false,
                                                Some(lhs_entry) => {
                                                    match ty_pool.get(lhs_entry.ty) {
                                                        Some(CoreTyNode::Prim(lhs_prim)) => {
                                                            match *lhs_prim == *prim {
                                                                false => false,
                                                                true => match check_core_expr(
                                                                    ty_pool,
                                                                    expr_pool,
                                                                    funcs,
                                                                    locals,
                                                                    loop_ctx,
                                                                    *lhs,
                                                                    lhs_entry.ty,
                                                                    concrete_only,
                                                                ) {
                                                                    false => false,
                                                                    true => check_core_expr(
                                                                        ty_pool,
                                                                        expr_pool,
                                                                        funcs,
                                                                        locals,
                                                                        loop_ctx,
                                                                        *rhs,
                                                                        lhs_entry.ty,
                                                                        concrete_only,
                                                                    ),
                                                                },
                                                            }
                                                        }
                                                        _ => false,
                                                    }
                                                }
                                            },
                                        }
                                    }
                                    CoreTyNode::Unit
                                    | CoreTyNode::Array(_)
                                    | CoreTyNode::Tuple(_)
                                    | CoreTyNode::FnTy { .. }
                                    | CoreTyNode::Nominal(_)
                                    | CoreTyNode::Ctx(_)
                                    | CoreTyNode::Param(_) => false,
                                },
                            }
                        }
                        CoreExprNode::PrimUn { op, prim, arg } => {
                            match prim_unop_result(*op, *prim) {
                                None => false,
                                Some(result_prim) => match ty_node {
                                    CoreTyNode::Prim(expected_prim) => {
                                        match *expected_prim == result_prim {
                                            false => false,
                                            true => match expr_pool.get(*arg) {
                                                None => false,
                                                Some(arg_entry) => {
                                                    match ty_pool.get(arg_entry.ty) {
                                                        Some(CoreTyNode::Prim(arg_prim)) => {
                                                            match *arg_prim == *prim {
                                                                false => false,
                                                                true => check_core_expr(
                                                                    ty_pool,
                                                                    expr_pool,
                                                                    funcs,
                                                                    locals,
                                                                    loop_ctx,
                                                                    *arg,
                                                                    arg_entry.ty,
                                                                    concrete_only,
                                                                ),
                                                            }
                                                        }
                                                        _ => false,
                                                    }
                                                }
                                            },
                                        }
                                    }
                                    CoreTyNode::Unit
                                    | CoreTyNode::Array(_)
                                    | CoreTyNode::Tuple(_)
                                    | CoreTyNode::FnTy { .. }
                                    | CoreTyNode::Nominal(_)
                                    | CoreTyNode::Ctx(_)
                                    | CoreTyNode::Param(_) => false,
                                },
                            }
                        }
                        CoreExprNode::Lambda {
                            param_ty,
                            ret_ty,
                            captures,
                            body,
                        } => match ty_node {
                            CoreTyNode::FnTy { params, ret } => {
                                match (params.len() == 1) & (*ret == *ret_ty) {
                                    false => false,
                                    true => match params.first() {
                                        None => false,
                                        Some(&first_param) => match first_param == *param_ty {
                                            false => false,
                                            true => match check_lambda_captures(
                                                ty_pool, locals, captures,
                                            ) {
                                                false => false,
                                                true => {
                                                    let mut body_locals: Vec<CoreTyId> =
                                                        Vec::with_capacity(
                                                            locals.len().saturating_add(1),
                                                        );
                                                    body_locals.extend_from_slice(locals);
                                                    body_locals.push(*param_ty);
                                                    check_core_expr(
                                                        ty_pool,
                                                        expr_pool,
                                                        funcs,
                                                        &body_locals,
                                                        None,
                                                        *body,
                                                        *ret_ty,
                                                        concrete_only,
                                                    )
                                                }
                                            },
                                        },
                                    },
                                }
                            }
                            CoreTyNode::Unit
                            | CoreTyNode::Prim(_)
                            | CoreTyNode::Array(_)
                            | CoreTyNode::Tuple(_)
                            | CoreTyNode::Nominal(_)
                            | CoreTyNode::Ctx(_)
                            | CoreTyNode::Param(_) => false,
                        },
                        CoreExprNode::CallValue { callee, arg } => match expr_pool.get(*callee) {
                            None => false,
                            Some(callee_entry) => match ty_pool.get(callee_entry.ty) {
                                Some(CoreTyNode::FnTy { params, ret }) => {
                                    match (params.len() == 1) & (*ret == expected_ty) {
                                        false => false,
                                        true => match params.first() {
                                            None => false,
                                            Some(&param_ty) => match check_core_expr(
                                                ty_pool,
                                                expr_pool,
                                                funcs,
                                                locals,
                                                loop_ctx,
                                                *callee,
                                                callee_entry.ty,
                                                concrete_only,
                                            ) {
                                                false => false,
                                                true => check_core_expr(
                                                    ty_pool,
                                                    expr_pool,
                                                    funcs,
                                                    locals,
                                                    loop_ctx,
                                                    *arg,
                                                    param_ty,
                                                    concrete_only,
                                                ),
                                            },
                                        },
                                    }
                                }
                                _ => false,
                            },
                        },
                        CoreExprNode::CallFunc { func_idx, args } => match funcs.get(*func_idx) {
                            None => false,
                            Some(sig) => {
                                match (sig.ret == expected_ty) & (sig.params.len() == args.len()) {
                                    false => false,
                                    true => check_expr_list(
                                        ty_pool,
                                        expr_pool,
                                        funcs,
                                        locals,
                                        loop_ctx,
                                        args,
                                        &sig.params,
                                        0,
                                        concrete_only,
                                    ),
                                }
                            }
                        },
                        CoreExprNode::Loop { entries } => match entries.is_empty() {
                            true => false,
                            false => {
                                let next_ctx = Some(LoopContext {
                                    entry_count: entries.len(),
                                    param_count: locals.len(),
                                });
                                check_same_ty_list(
                                    ty_pool,
                                    expr_pool,
                                    funcs,
                                    locals,
                                    next_ctx,
                                    entries,
                                    expected_ty,
                                    0,
                                    concrete_only,
                                )
                            }
                        },
                        CoreExprNode::Continue {
                            target_func,
                            entry: target_entry,
                            args,
                        } => match target_func {
                            None => match loop_ctx {
                                None => false,
                                Some(ctx) => match locals.get(0..ctx.param_count) {
                                    None => false,
                                    Some(param_slice) => {
                                        match (*target_entry < ctx.entry_count)
                                            & (param_slice.len() == args.len())
                                        {
                                            false => false,
                                            true => check_expr_list(
                                                ty_pool,
                                                expr_pool,
                                                funcs,
                                                locals,
                                                loop_ctx,
                                                args,
                                                param_slice,
                                                0,
                                                concrete_only,
                                            ),
                                        }
                                    }
                                },
                            },
                            Some(func_idx) => match funcs.get(*func_idx) {
                                None => false,
                                Some(sig) => match (sig.ret == expected_ty)
                                    & (*target_entry < sig.loop_entries)
                                    & (sig.params.len() == args.len())
                                {
                                    false => false,
                                    true => check_expr_list(
                                        ty_pool,
                                        expr_pool,
                                        funcs,
                                        locals,
                                        loop_ctx,
                                        args,
                                        &sig.params,
                                        0,
                                        concrete_only,
                                    ),
                                },
                            },
                        },
                    },
                },
            },
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn check_expr_list(
    ty_pool: &CoreTyPool,
    expr_pool: &CoreExprPool,
    funcs: &[CoreFuncSig],
    locals: &[CoreTyId],
    loop_ctx: Option<LoopContext>,
    exprs: &[CoreExprId],
    expected_tys: &[CoreTyId],
    index: usize,
    concrete_only: bool,
) -> bool {
    match exprs.get(index) {
        None => true,
        Some(&expr_id) => match expected_tys.get(index) {
            None => false,
            Some(&expected_ty) => match check_core_expr(
                ty_pool,
                expr_pool,
                funcs,
                locals,
                loop_ctx,
                expr_id,
                expected_ty,
                concrete_only,
            ) {
                true => check_expr_list(
                    ty_pool,
                    expr_pool,
                    funcs,
                    locals,
                    loop_ctx,
                    exprs,
                    expected_tys,
                    index.saturating_add(1),
                    concrete_only,
                ),
                false => false,
            },
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn check_same_ty_list(
    ty_pool: &CoreTyPool,
    expr_pool: &CoreExprPool,
    funcs: &[CoreFuncSig],
    locals: &[CoreTyId],
    loop_ctx: Option<LoopContext>,
    exprs: &[CoreExprId],
    expected_ty: CoreTyId,
    index: usize,
    concrete_only: bool,
) -> bool {
    match exprs.get(index) {
        None => true,
        Some(&expr_id) => match check_core_expr(
            ty_pool,
            expr_pool,
            funcs,
            locals,
            loop_ctx,
            expr_id,
            expected_ty,
            concrete_only,
        ) {
            true => check_same_ty_list(
                ty_pool,
                expr_pool,
                funcs,
                locals,
                loop_ctx,
                exprs,
                expected_ty,
                index.saturating_add(1),
                concrete_only,
            ),
            false => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn int_range_boundaries_match_widths() {
        assert!(int_fits_kind(127, 0, false, IntKind::I8));
        assert!(!int_fits_kind(128, 0, false, IntKind::I8));
        assert!(int_fits_kind(128, 0, true, IntKind::I8));
        assert!(!int_fits_kind(129, 0, true, IntKind::I8));
        assert!(int_fits_kind(0, 0, true, IntKind::U8));
        assert!(!int_fits_kind(1, 0, true, IntKind::U8));
        assert!(int_fits_kind(255, 0, false, IntKind::U8));
        assert!(!int_fits_kind(256, 0, false, IntKind::U8));
        assert!(int_fits_kind(0, 1 << 63, true, IntKind::I128));
        assert!(!int_fits_kind(1, 1 << 63, true, IntKind::I128));
        assert!(int_fits_kind(u64::MAX, (1 << 63) - 1, false, IntKind::I128));
        assert!(!int_fits_kind(0, 1 << 63, false, IntKind::I128));
        assert!(int_fits_kind(u64::MAX, u64::MAX, false, IntKind::U128));
        assert!(!int_fits_kind(1, 0, true, IntKind::U128));
    }

    #[test]
    fn prim_ops_and_purity_and_core_expr() {
        assert_eq!(
            prim_binop_result(PrimBinOp::Add, PrimType::Int(IntKind::I64)),
            Some(PrimType::Int(IntKind::I64))
        );
        assert_eq!(prim_binop_result(PrimBinOp::Add, PrimType::Boolean), None);
        assert_eq!(prim_binop_result(PrimBinOp::BitAnd, PrimType::F64), None);
        assert_eq!(
            prim_unop_result(PrimUnOp::Neg, PrimType::Int(IntKind::U64)),
            None
        );
        assert_eq!(
            prim_unop_result(PrimUnOp::Neg, PrimType::Int(IntKind::I64)),
            Some(PrimType::Int(IntKind::I64))
        );
        assert_eq!(
            prim_unop_result(PrimUnOp::Not, PrimType::Boolean),
            Some(PrimType::Boolean)
        );

        let mut ty_pool = CoreTyPool::new();
        let unit_ty = ty_pool.push(CoreTyNode::Unit);
        let bool_ty = ty_pool.push(CoreTyNode::Prim(PrimType::Boolean));
        let i64_ty = ty_pool.push(CoreTyNode::Prim(PrimType::Int(IntKind::I64)));
        let ctx_ty = ty_pool.push(CoreTyNode::Ctx(0));
        let param_ty = ty_pool.push(CoreTyNode::Param(0));
        let fn_i64_i64 = ty_pool.push(CoreTyNode::FnTy {
            params: vec![i64_ty],
            ret: i64_ty,
        });

        assert!(is_concrete_ty(&ty_pool, fn_i64_i64));
        assert!(!is_concrete_ty(&ty_pool, param_ty));
        assert!(!ty_may_carry_effect(&ty_pool, i64_ty));
        assert!(ty_may_carry_effect(&ty_pool, ctx_ty));
        assert!(ty_may_carry_effect(&ty_pool, param_ty));

        assert!(check_lambda_captures(&ty_pool, &[i64_ty, unit_ty], &[0, 1]));
        assert!(!check_lambda_captures(&ty_pool, &[i64_ty, ctx_ty], &[0, 1]));
        assert!(!check_lambda_captures(&ty_pool, &[i64_ty], &[5]));

        assert!(check_call_signature(&[i64_ty], bool_ty, &[i64_ty], bool_ty));
        assert!(!check_call_signature(
            &[i64_ty],
            bool_ty,
            &[bool_ty],
            bool_ty
        ));
        assert!(check_loop_continue(2, 1, &[i64_ty], &[i64_ty]));
        assert!(!check_loop_continue(2, 2, &[i64_ty], &[i64_ty]));

        let mut expr_pool = CoreExprPool::new();
        let one = expr_pool.push(
            CoreExprNode::IntLit {
                low: 1,
                high: 0,
                negative: false,
                kind: IntKind::I64,
            },
            i64_ty,
        );
        let local0 = expr_pool.push(CoreExprNode::Local(0), i64_ty);
        let add = expr_pool.push(
            CoreExprNode::PrimBin {
                op: PrimBinOp::Add,
                prim: PrimType::Int(IntKind::I64),
                lhs: local0,
                rhs: one,
            },
            i64_ty,
        );
        let lam = expr_pool.push(
            CoreExprNode::Lambda {
                param_ty: i64_ty,
                ret_ty: i64_ty,
                captures: Vec::new(),
                body: add,
            },
            fn_i64_i64,
        );
        let call = expr_pool.push(
            CoreExprNode::CallValue {
                callee: lam,
                arg: one,
            },
            i64_ty,
        );
        assert!(check_core_expr(
            &ty_pool,
            &expr_pool,
            &[],
            &[],
            None,
            call,
            i64_ty,
            true
        ));
    }
}
