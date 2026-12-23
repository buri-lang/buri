//! Which functions a unit other than their own names.
//!
//! The LLVM backend drops a unit's function once nothing in the unit uses it
//! and no other unit names it. So the answer here is an input to a unit's
//! object, and `build::actions::unit_hashes` folds it into the unit's key: a
//! cached object that dropped a function must not serve a program in which
//! another unit calls it.

use crate::compiler::middle::ir::{Body, Code, Const, Func, Inst, Program, Term, Type};
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::FuncIdx;

/// One flag per function: whether a function in another unit calls
/// it, makes a closure of it, or drops a count through it, or whether the
/// runtime compares a cell's values with it.
///
/// The program's roots aren't here. A backend keeps those itself.
pub fn named_elsewhere(program: &Program) -> Dense<FuncIdx, bool> {
    named_from(program, false)
}

/// [`named_elsewhere`], counting a function's own unit too. A function no
/// one names, `middle::inline` having inlined it at every call, needs no
/// code at all.
pub fn named_anywhere(program: &Program) -> Dense<FuncIdx, bool> {
    named_from(program, true)
}

fn named_from(program: &Program, own_unit: bool) -> Dense<FuncIdx, bool> {
    let mut named = program.funcs.map(|_| false);
    for f in program.funcs.iter() {
        let Body::Code(code) = &f.body else { continue };
        for inst in code.blocks().iter().flat_map(|b| &b.insts) {
            let callee = match inst {
                Inst::Call { func, .. } | Inst::MakeClosure { func, .. } => *func,
                _ => continue,
            };
            if own_unit || program.funcs.get(callee).unit != f.unit {
                *named.get_mut(callee) = true;
            }
        }
    }
    // The comparison thunk a signal's write needs is built in whichever unit
    // writes it.
    for func in program.cell_equal.values() {
        *named.get_mut(*func) = true;
    }
    named
}

/// The most instructions a function may hold for [`copyable`] to take it.
pub const COPIED: usize = 24;

/// The most instructions a `core/*` stdlib leaf helper may hold for
/// [`copyable`] to take it (Release/LLVM only: `reads_linkage()` is false on
/// Stencil/dev).
const CORE_COPIED: usize = 64;

/// The body the LLVM backend copies into each other unit that calls `func`,
/// `available_externally`, so the inliner can see through a call such as
/// `number.min` or `Queue.push`/`Queue.pop` across units; `None` where it
/// copies nothing. At `-O0` the copies are dropped unread.
///
/// A copy may only name what every object can reach, so the body is a leaf: no
/// call of a non-runtime Buri function and no closure. User functions stay
/// within [`COPIED`] instructions of scalar/read-only leaves; small `core/*`
/// stdlib helpers (excluding `core/testing/*`) may run up to [`CORE_COPIED`]
/// instructions and construct structs/enums or adjust reference counts, since
/// every runtime symbol and shared glue lives in `libburi_rt` or `buri.glue`.
///
/// A body that never returns is no use to the inliner, and it's what a
/// function another program lowered is stubbed with (`lower::Make::Stub`), so
/// it isn't taken: its real body is in its own unit's object.
///
/// The copy is read from the IR, not from the callee's own object, so the
/// caller's codegen key carries the body (`build::actions::unit_hashes`). The
/// key and the emitter both ask [`copied_into`], so they read one list.
pub fn copyable<'p>(program: &Program, func: &'p Func) -> Option<&'p Code> {
    let Body::Code(code) = &func.body else {
        return None;
    };
    let returns = code
        .blocks()
        .iter()
        .any(|b| matches!(b.term, Term::Return(_)));
    let is_core = program
        .units
        .get(func.unit as usize)
        .is_some_and(|u| u.name.starts_with("core_") && !u.name.starts_with("core_testing_"));
    let limit = if is_core { CORE_COPIED } else { COPIED };
    let mut insts = code.blocks().iter().flat_map(|b| &b.insts);
    let small = insts.clone().nth(limit).is_none();
    let leaf = insts.all(|inst| match inst {
        Inst::Const { value, .. } => is_core || !matches!(value, Const::Str(_)),
        Inst::Unary { .. }
        | Inst::Binary { .. }
        | Inst::GetField { .. }
        | Inst::GetTag { .. }
        | Inst::ArrayLen { .. }
        | Inst::ArrayGet { .. }
        | Inst::CallIntrinsic { .. }
        | Inst::Abort { .. } => true,
        // An enum of scalars, such as the `Option<U64>` a list's `get`
        // answers, is built in registers and counts nothing. `core/*` helpers
        // may also build structs, non-scalar enums, arrays, and adjust counts.
        Inst::MakeEnum { fields, .. } => is_core || fields.iter().all(|f| scalar(code.ty_of(*f))),
        Inst::GetPayload { dest, .. } => is_core || scalar(code.ty_of(*dest)),
        Inst::MakeStruct { .. }
        | Inst::Unbox { .. }
        | Inst::MakeArray { .. }
        | Inst::IncRef { .. }
        | Inst::DecRef { .. } => is_core,
        Inst::Call { func, .. } => program.funcs.get(*func).runtime().is_some(),
        _ => false,
    });
    [returns, small, leaf].iter().all(|ok| *ok).then_some(code)
}

/// Whether a value of type `ty` is held in a register, with no count or block
/// behind it.
fn scalar(ty: Type) -> bool {
    !matches!(ty, Type::Agg(_) | Type::Ptr)
}

/// Appends to `out` each function `func` calls in another unit that
/// [`copyable`] copies in, with its body, once each, in order of first call.
pub fn copied_into<'p>(program: &'p Program, func: &Func, out: &mut Vec<(FuncIdx, &'p Code)>) {
    let Body::Code(code) = &func.body else { return };
    for inst in code.blocks().iter().flat_map(|b| &b.insts) {
        let Inst::Call { func: callee, .. } = inst else {
            continue;
        };
        let target = program.funcs.get(*callee);
        if target.unit == func.unit || out.iter().any(|(f, _)| f == callee) {
            continue;
        }
        if let Some(body) = copyable(program, target) {
            out.push((*callee, body));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compiler::middle::ir::{
        BlockId, Code, Facts, Func, Purity, Signature, Term, Type, TypeList, Unit,
    };
    use crate::diagnostics::Span;

    /// The id the table mints for its function at `i`.
    fn id(i: u32) -> FuncIdx {
        let table: Dense<FuncIdx, ()> = std::iter::repeat_n((), i as usize + 1).collect();
        table
            .ids()
            .last()
            .expect("the table holds `i + 1` functions")
    }

    /// A function in `unit` that calls each of `calls`.
    fn func(unit: u32, calls: &[u32]) -> Func {
        let mut code = Code::new(&[]);
        let entry = BlockId::ENTRY;
        for c in calls {
            let dest = code.value(Type::I64);
            code.get_mut(entry).insts.push(Inst::Call {
                dest,
                func: id(*c),
                args: Vec::new(),
            });
        }
        let nothing = code.value(Type::Unit);
        code.get_mut(entry).term = Term::Return(nothing);
        Func {
            symbol: String::new(),
            debug_name: String::new(),
            sig: Signature {
                params: Vec::new(),
                ret: Type::Unit,
            },
            facts: Facts {
                params: Vec::new(),
                purity: Purity::Pure,
                can_abort: false,
                lends: false,
            },
            env: false,
            unit,
            body: Body::Code(code),
            span: Span::NONE,
        }
    }

    /// A call from another unit names its callee elsewhere. A call from the
    /// callee's own unit names it only anywhere.
    #[test]
    fn only_a_call_across_units_names_a_function() {
        let program = Program {
            funcs: [func(0, &[1, 2]), func(0, &[]), func(1, &[]), func(1, &[0])]
                .into_iter()
                .collect(),
            units: ["a", "b"]
                .map(|name| Unit {
                    name: name.into(),
                    funcs: Vec::new(),
                })
                .into(),
            types: TypeList::default(),
            crosses_tasks: false,
            cell_equal: Default::default(),
            intrinsics: Default::default(),
            runtimes: Default::default(),
            roots: crate::compiler::middle::ir::Roots::Tests(Vec::new()),
        };
        assert_eq!(
            named_elsewhere(&program).as_slice(),
            [true, false, true, false]
        );
        assert_eq!(
            named_anywhere(&program).as_slice(),
            [true, true, true, false]
        );
    }

    #[test]
    fn core_leaf_helpers_may_use_rc_and_structs_while_user_units_stay_scalar() {
        let mut core_code = Code::new(&[Type::Ptr]);
        let p = core_code.entry().params[0];
        let s = core_code.value(Type::Ptr);
        let b = core_code.get_mut(BlockId::ENTRY);
        b.insts.push(Inst::IncRef { value: p });
        b.insts.push(Inst::Const {
            dest: s,
            value: Const::Str("ok".into()),
        });
        b.term = Term::Return(p);

        let user_code = core_code.clone();
        let make_fn = |unit: u32, code: Code| Func {
            symbol: String::new(),
            debug_name: String::new(),
            sig: Signature {
                params: vec![Type::Ptr],
                ret: Type::Ptr,
            },
            facts: Facts {
                params: Vec::new(),
                purity: Purity::Pure,
                can_abort: false,
                lends: false,
            },
            env: false,
            unit,
            body: Body::Code(code),
            span: Span::NONE,
        };
        let program = Program {
            funcs: [make_fn(0, core_code), make_fn(1, user_code)]
                .into_iter()
                .collect(),
            units: ["core_queue", "app_main"]
                .map(|name| Unit {
                    name: name.into(),
                    funcs: Vec::new(),
                })
                .into(),
            types: TypeList::default(),
            crosses_tasks: false,
            cell_equal: Default::default(),
            intrinsics: Default::default(),
            runtimes: Default::default(),
            roots: crate::compiler::middle::ir::Roots::Tests(Vec::new()),
        };
        assert!(copyable(&program, program.funcs.get(id(0))).is_some());
        assert!(copyable(&program, program.funcs.get(id(1))).is_none());
    }
}
