//! Calls that never come back, shown to code generation as calls that do.
//!
//! A function whose checked arithmetic can abort has a block per check that
//! calls the runtime's abort and ends in `unreachable`. Code generation then
//! sees one exit per abort besides the `ret`. Shrink-wrapping (moving the
//! saves of callee-saved registers off the paths that never need them) puts
//! the restore at a block that every path from the save reaches, and no block
//! is reached from both a `ret` and an abort. So a function such as
//!
//! ```text
//! fn sum(t: Tree): Int {
//!     match t {
//!         .Leaf => 0,
//!         .Node(l, v, r) => sum(l) + v + sum(r),
//!     }
//! }
//! ```
//!
//! saves and restores its registers on every leaf too, which is most calls.
//!
//! After the optimizer is done, each such block branches to the function's
//! `ret` block instead, with `poison` for the value it never returns, and the
//! calls lose `noreturn`. Paths that never reach any check get a `ret` of
//! their own, so the save can sit after them. Only a function without a loop
//! that has such a path is changed. The runtime still never comes
//! back from those calls; only code generation's picture of them changes.
//!
//! It runs after the optimizer because the optimizer's passes are the ones that
//! use `noreturn`: they keep the abort paths out of the loops and the hot code.

#![allow(
    clippy::indexing_slicing,
    reason = "every index is a block's position in the one list of a function's \
              blocks that `Cfg::of` sized each table by"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the two sums count a block's instructions and a block's successors, \
              both far below `usize::MAX`"
)]

use inkwell::attributes::AttributeLoc;
use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::ContextRef;
use inkwell::module::Module;
use inkwell::values::{
    BasicValue, BasicValueEnum, CallSiteValue, FunctionValue, InstructionOpcode, PhiValue,
};

use super::build;
use crate::diagnostics::Invariant as _;
use crate::hash::Map as HashMap;

/// Reroutes every call that never comes back in `module`, as the module doc
/// says.
pub fn route(module: &Module<'_>) {
    let noreturn = inkwell::attributes::Attribute::get_named_enum_kind_id("noreturn");
    let ctx = module.get_context();
    let builder = ctx.create_builder();
    let mut callees = Vec::new();
    for f in module.get_functions() {
        if f.get_first_basic_block().is_some() {
            route_function(f, &ctx, &builder, noreturn, &mut callees);
        }
    }
    for f in callees {
        f.remove_enum_attribute(AttributeLoc::Function, noreturn);
    }
}

/// The call that ends `block`, and what it calls, when `block` ends in a call
/// to a declared function and then `unreachable`. Such a call never comes
/// back: `unreachable` after it says so whether or not it carries `noreturn`.
fn exit_call<'ctx>(block: BasicBlock<'ctx>) -> Option<Exit<'ctx>> {
    let term = block.get_terminator()?;
    if term.get_opcode() != InstructionOpcode::Unreachable {
        return None;
    }
    let call = CallSiteValue::try_from(term.get_previous_instruction()?).ok()?;
    let callee = call.get_called_fn_value()?;
    callee
        .get_first_basic_block()
        .is_none()
        .then_some((block, call, callee))
}

/// A block that ends in a call that never comes back, the call, and its callee.
type Exit<'ctx> = (BasicBlock<'ctx>, CallSiteValue<'ctx>, FunctionValue<'ctx>);

fn route_function<'ctx>(
    f: FunctionValue<'ctx>,
    ctx: &ContextRef<'ctx>,
    builder: &Builder<'ctx>,
    noreturn: u32,
    callees: &mut Vec<FunctionValue<'ctx>>,
) {
    let blocks = f.get_basic_blocks();
    let exits: Vec<Exit<'ctx>> = blocks.iter().filter_map(|&b| exit_call(b)).collect();
    if exits.is_empty() {
        return;
    }
    // One `ret`, in a block of nothing but its phis.
    let mut rets = blocks.iter().filter(|b| {
        b.get_terminator()
            .is_some_and(|t| t.get_opcode() == InstructionOpcode::Return)
    });
    let (Some(&ret_block), None) = (rets.next(), rets.next()) else {
        return;
    };
    let ret = ret_block
        .get_terminator()
        .or_ice("filtered on its terminator");
    let phis: Vec<PhiValue<'ctx>> = ret_block
        .get_instructions()
        .filter_map(|i| PhiValue::try_from(i).ok())
        .collect();
    if ret_block.get_instructions().count() != phis.len() + 1 {
        return;
    }
    let cfg = Cfg::of(&blocks);
    // The nearest block that dominates every branch to an exit: a path from
    // the entry to the `ret` that does not pass through it reaches no check.
    // With no branch to one, the entry, which leaves no such path.
    let checks = exits
        .iter()
        .flat_map(|(e, _, _)| cfg.preds[cfg.index[e]].iter().copied())
        .reduce(|a, b| cfg.common_dominator(a, b))
        .unwrap_or(0);
    // Only a function with such a path gains anything, and only one without
    // a loop: a loop's registers are saved once for all its iterations, and
    // moving its exits moves the loop's own code around.
    //
    // And only one with a path that does reach the `ret` through `checks`. If
    // every path bypasses it, the `ret` would be left to the exits, with
    // nothing to gain, and a value it reads from a block below `checks` would
    // not reach it along theirs. With such a path, whatever block the value is
    // made in dominates that path and `checks`, and so the exits as well.
    let preds = &cfg.preds[cfg.index[&ret_block]];
    let early: Vec<BasicBlock<'ctx>> = preds
        .iter()
        .filter(|&&p| !cfg.dominates(checks, p))
        .map(|&p| blocks[p])
        .collect();
    if early.is_empty() || early.len() == preds.len() || cfg.loops {
        return;
    }
    let ret_value = ret.get_operand(0).and_then(|o| o.value());
    for &pred in &early {
        // What the `ret` would have answered had it come from `pred`.
        let answer = ret_value.map(|v| incoming_from(&phis, v, pred));
        let term = pred
            .get_terminator()
            .or_ice("a predecessor ends in a branch");
        for (i, s) in build::successors(term).into_iter().enumerate() {
            if s != ret_block {
                continue;
            }
            let own = ctx.insert_basic_block_after(pred, "ret.early");
            builder.position_at_end(own);
            builder
                .build_return(answer.as_ref().map(|a| a as &dyn BasicValue<'ctx>))
                .or_ice("the builder is positioned");
            build::set_successor(term, u32::try_from(i).or_ice("few successors"), own);
        }
    }
    for &(block, call, callee) in &exits {
        call.remove_enum_attribute(AttributeLoc::Function, noreturn);
        if !callees.contains(&callee) {
            callees.push(callee);
        }
        block
            .get_terminator()
            .or_ice("an exit ends in `unreachable`")
            .erase_from_basic_block();
        builder.position_at_end(block);
        builder
            .build_unconditional_branch(ret_block)
            .or_ice("the builder is positioned");
    }
    // Phis cannot lose an incoming edge in place, so each is rebuilt without
    // the predecessors that now return on their own, and with `poison` from
    // every exit.
    for phi in phis {
        let old = phi.as_instruction();
        builder.position_before(&old);
        let ty = phi.as_basic_value().get_type();
        let new = builder
            .build_phi(ty, "")
            .or_ice("the builder is positioned");
        let poison = build::poison(ty);
        for (v, from) in (0..phi.count_incoming()).filter_map(|i| phi.get_incoming(i)) {
            if !early.contains(&from) {
                new.add_incoming(&[(&v, from)]);
            }
        }
        for &(block, _, _) in &exits {
            new.add_incoming(&[(&poison, block)]);
        }
        old.replace_all_uses_with(&new.as_instruction());
        old.erase_from_basic_block();
    }
}

/// `v` as the `ret` sees it on the edge from `from`: the incoming value when
/// `v` is one of the `ret` block's phis.
fn incoming_from<'ctx>(
    phis: &[PhiValue<'ctx>],
    v: BasicValueEnum<'ctx>,
    from: BasicBlock<'ctx>,
) -> BasicValueEnum<'ctx> {
    let Some(phi) = phis.iter().find(|p| p.as_basic_value() == v) else {
        return v;
    };
    (0..phi.count_incoming())
        .filter_map(|i| phi.get_incoming(i))
        .find(|&(_, b)| b == from)
        .map_or(v, |(v, _)| v)
}

/// A function's blocks, edges and dominators, by block index.
struct Cfg<'ctx> {
    index: HashMap<BasicBlock<'ctx>, usize>,
    preds: Vec<Vec<usize>>,
    /// Each reachable block's immediate dominator; the entry's is itself, and
    /// an unreachable block's is `usize::MAX`.
    idom: Vec<usize>,
    /// Each block's place in reverse postorder.
    order: Vec<usize>,
    /// Whether some edge goes back to a block at or before its source in
    /// reverse postorder: a loop.
    loops: bool,
}

impl<'ctx> Cfg<'ctx> {
    fn of(blocks: &[BasicBlock<'ctx>]) -> Cfg<'ctx> {
        let index: HashMap<_, _> = blocks.iter().enumerate().map(|(i, &b)| (b, i)).collect();
        let succs: Vec<Vec<usize>> = blocks
            .iter()
            .map(|b| {
                b.get_terminator()
                    .map(build::successors)
                    .unwrap_or_default()
                    .iter()
                    .map(|s| index[s])
                    .collect()
            })
            .collect();
        // Reverse postorder from the entry, iteratively.
        let mut post = Vec::with_capacity(blocks.len());
        let mut seen = vec![false; blocks.len()];
        let mut stack = vec![(0usize, 0usize)];
        seen[0] = true;
        while let Some(&mut (b, ref mut next)) = stack.last_mut() {
            if let Some(&s) = succs[b].get(*next) {
                *next += 1;
                if !seen[s] {
                    seen[s] = true;
                    stack.push((s, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
        let mut order = vec![usize::MAX; blocks.len()];
        for (i, &b) in post.iter().rev().enumerate() {
            order[b] = i;
        }
        // Edges from the blocks the entry reaches, so every block a table
        // names has a dominator.
        let mut preds = vec![Vec::new(); blocks.len()];
        for &b in &post {
            for &s in &succs[b] {
                if !preds[s].contains(&b) {
                    preds[s].push(b);
                }
            }
        }
        let loops = post
            .iter()
            .any(|&b| succs[b].iter().any(|&s| order[s] <= order[b]));
        // Cooper, Harvey and Kennedy's iteration.
        let mut cfg = Cfg {
            index,
            preds,
            idom: vec![usize::MAX; blocks.len()],
            order,
            loops,
        };
        cfg.idom[0] = 0;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in post.iter().rev().skip(1) {
                let new = cfg.preds[b]
                    .iter()
                    .copied()
                    .filter(|&p| cfg.idom[p] != usize::MAX)
                    .reduce(|a, p| cfg.common_dominator(a, p))
                    .or_ice("a reachable block has a reachable predecessor");
                if cfg.idom[b] != new {
                    cfg.idom[b] = new;
                    changed = true;
                }
            }
        }
        cfg
    }

    /// The nearest block that dominates both `a` and `b`, two blocks the entry
    /// reaches whose dominators are known.
    fn common_dominator(&self, mut a: usize, mut b: usize) -> usize {
        while a != b {
            while self.order[a] > self.order[b] {
                a = self.idom[a];
            }
            while self.order[b] > self.order[a] {
                b = self.idom[b];
            }
        }
        a
    }

    /// Whether `a` dominates `b`, a block the entry reaches.
    fn dominates(&self, a: usize, mut b: usize) -> bool {
        while b != a && b != 0 {
            b = self.idom[b];
        }
        b == a
    }
}
