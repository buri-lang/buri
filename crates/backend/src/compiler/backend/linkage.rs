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

/// The body the LLVM backend copies into each other unit that calls `func`,
/// `available_externally`, so the inliner can see through a call such as
/// `number.min` across units; `None` where it copies nothing. At `-O0` the
/// copies are dropped unread.
///
/// A copy may only name what every object can reach, so the body is a leaf of
/// at most [`COPIED`] instructions: no call of a Buri function, no closure, no
/// count touched, nothing built but an enum of scalars, and no string literal.
/// What's left is arithmetic, comparisons, reads, aborts, the `Option` a list's
/// `get` answers, and the runtime's own operations, such as an `Int`'s
/// `compare`, which each object reaches by itself.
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
    let mut insts = code.blocks().iter().flat_map(|b| &b.insts);
    let small = insts.clone().nth(COPIED).is_none();
    let leaf = insts.all(|inst| match inst {
        Inst::Const { value, .. } => !matches!(value, Const::Str(_)),
        Inst::Unary { .. }
        | Inst::Binary { .. }
        | Inst::GetField { .. }
        | Inst::GetTag { .. }
        | Inst::ArrayLen { .. }
        | Inst::ArrayGet { .. }
        | Inst::CallIntrinsic { .. }
        | Inst::Abort { .. } => true,
        // An enum of scalars, such as the `Option<U64>` a list's `get`
        // answers, is built in registers and counts nothing.
        Inst::MakeEnum { fields, .. } => fields.iter().all(|f| scalar(code.ty_of(*f))),
        Inst::GetPayload { dest, .. } => scalar(code.ty_of(*dest)),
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
}
