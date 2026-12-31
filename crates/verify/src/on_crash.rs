//! `onCrash` filesystem durability tracking over [`VerificationProgram`].
//!
//! Tracks dirty filesystem paths and pending `fs.sync` results per symbolic
//! execution path using solver-backed path equality, failing closed on unknown
//! writes, unchecked sync results, bare-filename `writeAtomic`, and unsynced
//! helper calls.

use std::collections::BTreeSet;

use buri_semantics::compiler::semantics::types::FnId;

use crate::cert::{Fact, Term};
use crate::domain::State;
use crate::ir::{
    FileSystemOperation, KnownOperation, VerificationCallee, VerificationExpression,
    VerificationExpressionKind, VerificationProgram,
};

/// Return classification for `onCrash` durability checks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CrashReturnKind {
    NonResult,
    ResultErr,
    ResultOkOrUnknown,
}

/// Per-path filesystem durability state.
#[derive(Clone, Debug, Default)]
pub struct DurabilityState {
    /// Paths written on this path that have not yet been proved synced.
    dirty: Vec<Term>,
    /// Sync operations attempted on this path: `(result_term, synced_path)`.
    /// Discharged from `dirty` only once `result_term` is proved `.Ok(_)`.
    pending_syncs: Vec<(Term, Term)>,
    /// Set if an unknown write, opaque/indirect call, or unsynced helper occurred.
    unknown_dirty: bool,
}

impl DurabilityState {
    pub fn is_dirty(&self) -> bool {
        match self.unknown_dirty {
            true => true,
            false => !self.dirty.is_empty(),
        }
    }

    pub fn mark_dirty(&mut self, path: Term) {
        // Any write may alias an earlier synced path, so invalidate prior pending syncs.
        self.pending_syncs.clear();
        self.dirty.push(path);
    }

    pub fn mark_unknown_dirty(&mut self) {
        self.unknown_dirty = true;
    }

    pub fn record_pending_sync(&mut self, result: Term, path: Term) {
        self.pending_syncs.push((result, path));
    }

    /// Discharge any dirty paths whose pending sync has `result == ok_result`.
    pub fn discharge_sync_ok(&mut self, ok_result: &Term, solver: &State) {
        let mut synced_paths: Vec<Term> = Vec::new();
        for (res, path) in &self.pending_syncs {
            if solver
                .prove(&Fact::Eq(res.clone(), ok_result.clone()))
                .is_some()
            {
                synced_paths.push(path.clone());
            }
        }
        if synced_paths.is_empty() {
            return;
        }
        self.dirty.retain(|dirty_path| {
            !synced_paths.iter().any(|synced| {
                solver
                    .prove(&Fact::Eq(dirty_path.clone(), synced.clone()))
                    .is_some()
            })
        });
    }

    /// Count dirty paths that have NO pending sync attempted on this path.
    fn unattempted_dirty_count(&self, solver: &State) -> usize {
        self.dirty
            .iter()
            .filter(|dirty_path| {
                !self.pending_syncs.iter().any(|(_, synced)| {
                    solver
                        .prove(&Fact::Eq((*dirty_path).clone(), synced.clone()))
                        .is_some()
                })
            })
            .count()
    }

    /// Check whether this exit path satisfies `onCrash` durability.
    pub fn is_durable_at_exit(
        &self,
        ret_kind: CrashReturnKind,
        result_term: &Term,
        solver: &State,
    ) -> bool {
        if self.unknown_dirty {
            return false;
        }
        match ret_kind {
            CrashReturnKind::ResultErr => self.unattempted_dirty_count(solver) == 0,
            CrashReturnKind::NonResult => self.dirty.is_empty(),
            CrashReturnKind::ResultOkOrUnknown => {
                let mut exit_state = self.clone();
                exit_state.discharge_sync_ok(result_term, solver);
                exit_state.dirty.is_empty()
            }
        }
    }
}

/// Whole-program conservative summary of which functions may leave unsynced
/// filesystem writes when called.
#[derive(Clone, Debug, Default)]
pub struct DurabilitySummary {
    may_leave_dirty: BTreeSet<FnId>,
}

impl DurabilitySummary {
    pub fn compute(
        program: &VerificationProgram,
        result_con: Option<buri_semantics::compiler::semantics::types::TyConId>,
    ) -> DurabilitySummary {
        let mut may_leave_dirty = BTreeSet::new();

        // Seed: functions without `onCrash`, OR `Result`-returning `onCrash`
        // functions (which may leave dirty data on `.Err` if a caller ignores the `Result`),
        // that directly perform writes or opaque/indirect/trait calls, or have no body.
        let is_result_ret = |func: &crate::ir::VerificationFunction| match func.return_type {
            crate::ir::VerificationType::Constructed { constructor, .. } => {
                result_con == Some(constructor)
            }
            crate::ir::VerificationType::Primitive(_)
            | crate::ir::VerificationType::Tuple(_)
            | crate::ir::VerificationType::Array(_)
            | crate::ir::VerificationType::Function { .. }
            | crate::ir::VerificationType::Context { .. }
            | crate::ir::VerificationType::Parameter(_)
            | crate::ir::VerificationType::Unit
            | crate::ir::VerificationType::SelfType
            | crate::ir::VerificationType::Unknown => false,
        };
        for (&fid, func) in &program.functions {
            match (!func.on_crash.is_empty(), is_result_ret(func)) {
                (true, false) => continue,
                _ => {}
            }
            let directly_dirty = match &func.body {
                None => true,
                Some(body) => expr_directly_dirty(body),
            };
            if directly_dirty {
                may_leave_dirty.insert(fid);
            }
        }

        // Fixed-point propagation through direct callees.
        loop {
            let mut changed = false;
            for (&fid, func) in &program.functions {
                match (
                    !func.on_crash.is_empty(),
                    is_result_ret(func),
                    may_leave_dirty.contains(&fid),
                ) {
                    (true, false, _) | (_, _, true) => continue,
                    _ => {}
                }
                match &func.body {
                    Some(body) => {
                        if expr_calls_any(body, &may_leave_dirty) {
                            may_leave_dirty.insert(fid);
                            changed = true;
                        }
                    }
                    None => {}
                }
            }
            if !changed {
                break;
            }
        }

        DurabilitySummary { may_leave_dirty }
    }

    /// Whether calling `callee` (outside a circular SCC) may leave unsynced writes.
    pub fn callee_may_leave_dirty(&self, callee: FnId) -> bool {
        self.may_leave_dirty.contains(&callee)
    }
}

fn expr_directly_dirty(expr: &VerificationExpression) -> bool {
    let mut dirty = false;
    walk_expr(expr, &mut |node| match &node.kind {
        VerificationExpressionKind::Call { callee, .. } => match callee {
            VerificationCallee::Known {
                operation:
                    KnownOperation::FileSystem(
                        FileSystemOperation::WriteArgument(_)
                        | FileSystemOperation::WriteAtomicArgument(_)
                        | FileSystemOperation::WriteUnknown,
                    ),
                ..
            }
            | VerificationCallee::Trait {
                structural_equality: false,
                ..
            }
            | VerificationCallee::Opaque { .. } => {
                dirty = true;
            }
            VerificationCallee::Direct { .. }
            | VerificationCallee::Known { .. }
            | VerificationCallee::Trait {
                structural_equality: true,
                ..
            }
            | VerificationCallee::RefinementProject => {}
        },
        VerificationExpressionKind::Unsupported { .. } => {
            dirty = true;
        }
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Lambda { .. }
        | VerificationExpressionKind::Old(_)
        | VerificationExpressionKind::And { .. }
        | VerificationExpressionKind::Or { .. }
        | VerificationExpressionKind::Unary { .. }
        | VerificationExpressionKind::Primitive { .. }
        | VerificationExpressionKind::If { .. }
        | VerificationExpressionKind::Let { .. }
        | VerificationExpressionKind::Match { .. }
        | VerificationExpressionKind::Tuple(_)
        | VerificationExpressionKind::Array { .. }
        | VerificationExpressionKind::Index { .. }
        | VerificationExpressionKind::Struct { .. }
        | VerificationExpressionKind::Enum { .. }
        | VerificationExpressionKind::Field { .. }
        | VerificationExpressionKind::TupleIndex { .. }
        | VerificationExpressionKind::Try { .. }
        | VerificationExpressionKind::Forall { .. } => {}
    });
    dirty
}

fn expr_calls_any(expr: &VerificationExpression, targets: &BTreeSet<FnId>) -> bool {
    let mut found = false;
    walk_expr(expr, &mut |node| {
        if let VerificationExpressionKind::Call {
            callee: VerificationCallee::Direct { function, .. },
            ..
        } = &node.kind
        {
            if targets.contains(function) {
                found = true;
            }
        }
    });
    found
}

fn walk_expr(expr: &VerificationExpression, visit: &mut impl FnMut(&VerificationExpression)) {
    visit(expr);
    match &expr.kind {
        VerificationExpressionKind::Literal(_)
        | VerificationExpressionKind::Variable(_)
        | VerificationExpressionKind::Constant(_)
        | VerificationExpressionKind::FunctionReference { .. }
        | VerificationExpressionKind::Unsupported { .. } => {}
        VerificationExpressionKind::Lambda { body, .. }
        | VerificationExpressionKind::Old(body)
        | VerificationExpressionKind::Unary { operand: body, .. }
        | VerificationExpressionKind::Field { base: body, .. }
        | VerificationExpressionKind::TupleIndex { base: body, .. }
        | VerificationExpressionKind::Try { base: body, .. } => {
            walk_expr(body, visit);
        }
        VerificationExpressionKind::And { left, right }
        | VerificationExpressionKind::Or { left, right } => {
            walk_expr(left, visit);
            walk_expr(right, visit);
        }
        VerificationExpressionKind::Index { base, index, .. } => {
            walk_expr(base, visit);
            walk_expr(index, visit);
        }
        VerificationExpressionKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            walk_expr(condition, visit);
            walk_expr(then_branch, visit);
            walk_expr(else_branch, visit);
        }
        VerificationExpressionKind::Let { value, body, .. } => {
            walk_expr(value, visit);
            walk_expr(body, visit);
        }
        VerificationExpressionKind::Match { scrutinee, arms } => {
            walk_expr(scrutinee, visit);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    walk_expr(guard, visit);
                }
                walk_expr(&arm.body, visit);
            }
        }
        VerificationExpressionKind::Tuple(items)
        | VerificationExpressionKind::Array {
            elements: items, ..
        }
        | VerificationExpressionKind::Primitive {
            arguments: items, ..
        }
        | VerificationExpressionKind::Struct { fields: items, .. }
        | VerificationExpressionKind::Enum { fields: items, .. }
        | VerificationExpressionKind::Call {
            arguments: items, ..
        } => {
            for item in items {
                walk_expr(item, visit);
            }
        }
        VerificationExpressionKind::Forall {
            condition, body, ..
        } => {
            match condition {
                Some(cond) => walk_expr(cond, visit),
                None => {}
            }
            walk_expr(body, visit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durability_state_respects_solver_equality_and_result_asymmetry() {
        let mut solver = State::new();
        let p1 = Term::Var(1);
        let p2 = Term::Var(2);
        let res = Term::Var(3);
        solver.assume(Fact::Eq(p1.clone(), p2.clone()));

        let mut st = DurabilityState::default();
        st.mark_dirty(p1);
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultOkOrUnknown, &res, &solver));
        // Unattempted dirty write is rejected even on ResultErr.
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultErr, &res, &solver));

        // Recording a pending sync on aliased path `p2` allows ResultErr and ResultOkOrUnknown returning `res`.
        st.record_pending_sync(res.clone(), p2);
        assert!(st.is_durable_at_exit(CrashReturnKind::ResultErr, &res, &solver));
        assert!(st.is_durable_at_exit(CrashReturnKind::ResultOkOrUnknown, &res, &solver));
        // Returning a different unchecked result still fails.
        let other = Term::Var(4);
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultOkOrUnknown, &other, &solver));
    }

    #[test]
    fn unknown_dirty_cannot_be_cleared_by_sync() {
        let solver = State::new();
        let p = Term::Var(1);
        let res = Term::Var(2);
        let mut st = DurabilityState::default();
        st.mark_unknown_dirty();
        st.record_pending_sync(res.clone(), p);
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultOkOrUnknown, &res, &solver));
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultErr, &res, &solver));
    }

    #[test]
    fn verify_fs_write_with_and_without_sync() {
        let (good, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn saveGood<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    let _ = fs.writeText(ctx, file, "hi").ignore();
    fs.sync(ctx, file)
}
"#,
        );
        assert!(
            !good.has_errors(),
            "expected synced write to pass: {:?}",
            good.items
        );

        let (bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn saveBad<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    fs.writeText(ctx, file, "hi")
}
"#,
        );
        assert!(bad.has_errors(), "expected unsynced write to fail");
    }

    #[test]
    fn verify_fs_unsynced_helper_and_write_atomic_parent() {
        let (helper_bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

fn put<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError> {
    fs.writeText(ctx, file, "hi")
}

export fn saveViaHelper<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    put(ctx, file)
}
"#,
        );
        assert!(
            helper_bad.has_errors(),
            "expected unsynced helper call to fail"
        );

        let (atomic_bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn atomicBare<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    fs.writeAtomic(ctx, file, [])
}
"#,
        );
        assert!(
            atomic_bad.has_errors(),
            "expected writeAtomic without proved parent directory to fail"
        );

        let (atomic_good, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn atomicWithParent<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    match (file.parent()) {
        .Some(_) => fs.writeAtomic(ctx, file, []),
        .None => .Err(.Other("no parent")),
    }
}
"#,
        );
        assert!(
            !atomic_good.has_errors(),
            "expected writeAtomic with proved Some parent to pass: {:?}",
            atomic_good.items
        );
    }
}
