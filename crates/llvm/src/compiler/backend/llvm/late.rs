//! The functions a binary runs at most a few times, on its way out of `main`,
//! whose dying blocks the runtime may leave to the process's end.
//!
//! A C program leaves what it still holds at exit to the system, and so does a
//! release build: a block that dies in a **late** block goes to
//! `buri_rt_drop_late`, which keeps it on a list rather than walking it. The
//! list runs when the program waits, sweeps its cache or grows, and when a
//! probe asks what is live; a process that ends first never runs it.
//!
//! A block is late when its function is a **tail function** and it reaches no
//! cycle of its function's graph, so it runs at most once a call. A tail
//! function is `main`'s root, or one that only a late block of a tail function
//! calls, and that no closure names. So a late block runs a bounded number of
//! times in a whole run, and the list stays as short as the program text.
//! Recursion keeps a function out: its own call site would have to be late
//! first.

use super::emit::reaches_a_cycle_in;
use crate::compiler::middle::ir;
use crate::compiler::semantics::layered::Dense;
use crate::compiler::semantics::types::FuncIdx;

/// Whether each function of `program` is a tail function. None is in a test
/// binary, whose roots run once a test.
pub fn tails(program: &ir::Program) -> Dense<FuncIdx, bool> {
    let mut tail: Dense<FuncIdx, bool> = program.funcs.map(|_| false);
    let ir::Roots::Main(main) = &program.roots else {
        return tail;
    };
    // How many call sites of each function are not yet known late, and
    // whether one never will be or a closure names it.
    let mut waiting: Dense<FuncIdx, usize> = program.funcs.map(|_| 0);
    let mut barred: Dense<FuncIdx, bool> = program.funcs.map(|_| false);
    // The calls each block makes from a block that reaches no cycle.
    let mut calls: Dense<FuncIdx, Vec<FuncIdx>> = program.funcs.map(|_| Vec::new());
    for f in program.cell_equal.values() {
        *barred.get_mut(*f) = true;
    }
    for (f, func) in program.funcs.entries() {
        let Some(code) = func.code() else { continue };
        let cyclic = cyclic_blocks(code);
        for (block, cyclic) in code.blocks().iter().zip(cyclic) {
            for inst in &block.insts {
                match inst {
                    ir::Inst::Call { func: g, .. } if cyclic => *barred.get_mut(*g) = true,
                    ir::Inst::Call { func: g, .. } => {
                        *waiting.get_mut(*g) += 1;
                        calls.get_mut(f).push(*g);
                    }
                    ir::Inst::MakeClosure { func: g, .. } => *barred.get_mut(*g) = true,
                    _ => {}
                }
            }
        }
    }
    let root = main.root.func();
    if *barred.get(root) || *waiting.get(root) > 0 {
        return tail;
    }
    let mut work = vec![root];
    *tail.get_mut(root) = true;
    while let Some(f) = work.pop() {
        for g in std::mem::take(calls.get_mut(f)) {
            let left = waiting.get_mut(g);
            *left -= 1;
            if *left == 0 && !*barred.get(g) && !*tail.get(g) {
                *tail.get_mut(g) = true;
                work.push(g);
            }
        }
    }
    tail
}

/// Whether each block of `code`, in id order, reaches a cycle of its graph.
pub fn cyclic_blocks(code: &ir::Code) -> Vec<bool> {
    let successors: Vec<Vec<usize>> = code
        .blocks()
        .iter()
        .map(|b| b.term.targets().map(|t| t.block.index()).collect())
        .collect();
    reaches_a_cycle_in(&successors)
}
