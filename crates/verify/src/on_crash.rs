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
    /// File paths written atomically on this path that have not yet been proved synced.
    dirty: Vec<Term>,
    /// Parent directory paths mutated by directory-entry operations (`rename`, `remove`,
    /// `makeDir`, `removeDir`) that require a parent-directory `fs.sync(dir)`:
    /// `(dir_path, originating_op_result)`. Only the most recent uncommitted operation
    /// retains `Some(op_res)` so a second failing op in the same directory can never
    /// discharge an earlier committed mutation.
    dirty_dirs: Vec<(Term, Option<Term>)>,
    /// Sync operations attempted on this path: `(result_term, synced_path)`.
    /// Discharged from `dirty` / `dirty_dirs` only once `result_term` is proved `.Ok(_)`.
    pending_syncs: Vec<(Term, Term)>,
    /// Set if a non-atomic in-place write (`writeText`/`writeBytes`/`append`/`copyFile`)
    /// occurred: a mid-execution crash leaves a torn file even if `fs.sync` runs later.
    non_atomic_write: bool,
    /// Set if an unknown write, opaque/indirect call, or unsynced helper occurred.
    unknown_dirty: bool,
}

impl DurabilityState {
    pub fn is_dirty(&self) -> bool {
        match (self.unknown_dirty, self.non_atomic_write) {
            (true, _) | (_, true) => true,
            (false, false) => match self.dirty.is_empty() {
                false => true,
                true => !self.dirty_dirs.is_empty(),
            },
        }
    }

    pub fn mark_dirty(&mut self, path: Term) {
        // Any write may alias an earlier synced path, so invalidate prior pending syncs
        // and commit any prior directory mutations.
        self.pending_syncs.clear();
        for (_, op_res) in &mut self.dirty_dirs {
            *op_res = None;
        }
        self.dirty.push(path);
    }

    pub fn mark_non_atomic_write(&mut self, path: Term) {
        self.pending_syncs.clear();
        for (_, op_res) in &mut self.dirty_dirs {
            *op_res = None;
        }
        self.non_atomic_write = true;
        self.dirty.push(path);
    }

    pub fn mark_dirty_dir(&mut self, dir: Term, op_result: Option<Term>) {
        self.mark_dirty_dirs(&[dir], op_result);
    }

    pub fn mark_dirty_dirs(&mut self, dirs: &[Term], op_result: Option<Term>) {
        self.pending_syncs.clear();
        for (_, prev_res) in &mut self.dirty_dirs {
            *prev_res = None;
        }
        for dir in dirs {
            self.dirty_dirs.push((dir.clone(), op_result.clone()));
        }
    }

    pub fn mark_unknown_dirty(&mut self) {
        self.unknown_dirty = true;
    }

    pub fn record_pending_sync(&mut self, result: Term, path: Term) {
        self.pending_syncs.push((result, path));
    }

    /// Discharge any dirty file or directory paths whose pending sync has `result == ok_result`.
    pub fn discharge_sync_ok(&mut self, ok_result: &Term, solver: &State) {
        let mut synced_paths: Vec<Term> = Vec::new();
        for (res, path) in &self.pending_syncs {
            match solver.prove(&Fact::Eq(res.clone(), ok_result.clone())) {
                Some(_) => synced_paths.push(path.clone()),
                None => {}
            }
        }
        match synced_paths.is_empty() {
            true => return,
            false => {}
        }
        self.dirty.retain(|dirty_path| {
            !synced_paths.iter().any(|synced| {
                solver
                    .prove(&Fact::Eq(dirty_path.clone(), synced.clone()))
                    .is_some()
            })
        });
        self.dirty_dirs.retain(|(dirty_dir, _)| {
            !synced_paths.iter().any(|synced| {
                solver
                    .prove(&Fact::Eq(dirty_dir.clone(), synced.clone()))
                    .is_some()
            })
        });
    }

    /// True iff every dirty file and directory path has a pending sync whose result
    /// is proved equal to `result_term` (so the error return is actually propagating
    /// the sync failure rather than ignoring a failed sync).
    fn all_dirty_propagated_by_result(&self, result_term: &Term, solver: &State) -> bool {
        let files_ok = self.dirty.iter().all(|dirty_path| {
            self.pending_syncs.iter().any(|(res, synced)| {
                match solver.prove(&Fact::Eq(res.clone(), result_term.clone())) {
                    Some(_) => solver
                        .prove(&Fact::Eq(dirty_path.clone(), synced.clone()))
                        .is_some(),
                    None => false,
                }
            })
        });
        let dirs_ok = self.dirty_dirs.iter().all(|(dirty_dir, op_res)| {
            let via_sync = self.pending_syncs.iter().any(|(res, synced)| {
                match solver.prove(&Fact::Eq(res.clone(), result_term.clone())) {
                    Some(_) => solver
                        .prove(&Fact::Eq(dirty_dir.clone(), synced.clone()))
                        .is_some(),
                    None => false,
                }
            });
            match (via_sync, op_res) {
                (true, _) => true,
                (false, Some(res)) => solver
                    .prove(&Fact::Eq(res.clone(), result_term.clone()))
                    .is_some(),
                (false, None) => false,
            }
        });
        match (files_ok, dirs_ok) {
            (true, true) => true,
            _ => false,
        }
    }

    /// Check whether this exit path satisfies `onCrash` durability.
    pub fn is_durable_at_exit(
        &self,
        ret_kind: CrashReturnKind,
        result_term: &Term,
        solver: &State,
    ) -> bool {
        match (self.unknown_dirty, self.non_atomic_write) {
            (true, _) | (_, true) => return false,
            (false, false) => {}
        }
        match ret_kind {
            CrashReturnKind::ResultErr => self.all_dirty_propagated_by_result(result_term, solver),
            CrashReturnKind::NonResult => match (self.dirty.is_empty(), self.dirty_dirs.is_empty())
            {
                (true, true) => true,
                _ => false,
            },
            CrashReturnKind::ResultOkOrUnknown => {
                let mut exit_state = self.clone();
                exit_state.discharge_sync_ok(result_term, solver);
                match (
                    exit_state.dirty.is_empty(),
                    exit_state.dirty_dirs.is_empty(),
                ) {
                    (true, true) => true,
                    _ => false,
                }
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

        // Seed: conservatively mark any function that has no body or directly performs
        // writes / opaque / trait calls. Never exempt unverified `onCrash` callees before
        // their durability has been proved.
        let _ = result_con;
        for (&fid, func) in &program.functions {
            let directly_dirty = match &func.body {
                None => true,
                Some(body) => expr_directly_dirty(body),
            };
            match directly_dirty {
                true => {
                    may_leave_dirty.insert(fid);
                }
                false => {}
            }
        }

        // Fixed-point propagation through direct callees.
        loop {
            let mut changed = false;
            for (&fid, func) in &program.functions {
                match may_leave_dirty.contains(&fid) {
                    true => continue,
                    false => {}
                }
                match &func.body {
                    Some(body) => match expr_calls_any(body, &may_leave_dirty) {
                        true => {
                            may_leave_dirty.insert(fid);
                            changed = true;
                        }
                        false => {}
                    },
                    None => {}
                }
            }
            match changed {
                true => {}
                false => break,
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
                        | FileSystemOperation::DirMutateArgument(_)
                        | FileSystemOperation::RenameArguments(_, _)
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
        // Returning a different unchecked result fails on BOTH ResultOkOrUnknown and ResultErr
        // (ignoring a failed sync on an error return must fail closed!).
        let other = Term::Var(4);
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultOkOrUnknown, &other, &solver));
        assert!(!st.is_durable_at_exit(CrashReturnKind::ResultErr, &other, &solver));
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
        // Non-atomic in-place write + sync must FAIL mid-write crash safety.
        let (non_atomic_bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn saveInPlace<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    let _ = fs.writeText(ctx, file, "hi").ignore();
    fs.sync(ctx, file)
}
"#,
        );
        assert!(
            non_atomic_bad.has_errors(),
            "non-atomic in-place write + sync must fail mid-write crash safety"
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

        // Directory mutation (`remove`) + syncing only the file (NOT parent dir) must FAIL.
        let (dir_sync_bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn removeBadSync<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    match (file.parent()) {
        .Some(_) => {
            let () = fs.remove(ctx, file)?;
            fs.sync(ctx, file)
        },
        .None => .Err(.Other("no parent")),
    }
}
"#,
        );
        assert!(
            dir_sync_bad.has_errors(),
            "syncing only the file after `remove` must fail parent-directory durability"
        );

        // Directory mutation (`remove`) + syncing the parent directory PASSES.
        let (dir_sync_good, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn removeGoodSync<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    match (file.parent()) {
        .Some(dir) => {
            let () = fs.remove(ctx, file)?;
            fs.sync(ctx, dir)
        },
        .None => .Err(.Other("no parent")),
    }
}
"#,
        );
        assert!(
            !dir_sync_good.has_errors(),
            "syncing parent directory after `remove` must pass: {:?}",
            dir_sync_good.items
        );

        // Ignoring a failed sync on an error return must FAIL.
        let (ignored_sync_err_bad, _) = crate::verifier::verify_source_for_tests(
            r#"from "core/fs" import * as fs;
from "core/fs" import { FileSystemWrite };
from "core/io" import { IoError };
from "core/path" import { Path };
from "platform/effect" import { Allocator };

export fn ignoreSyncOnErr<C: Allocator + FileSystemWrite>(ctx: C, file: Path): Result<(), IoError>
    onCrash (true)
{
    match (file.parent()) {
        .Some(dir) => {
            let () = fs.remove(ctx, file)?;
            let _ = fs.sync(ctx, dir).ignore();
            .Err(.Other("masked"))
        },
        .None => .Err(.Other("no parent")),
    }
}
"#,
        );
        assert!(
            ignored_sync_err_bad.has_errors(),
            "ignoring a failed sync and returning a different Err must fail"
        );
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
