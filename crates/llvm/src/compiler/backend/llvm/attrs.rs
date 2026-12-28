//! The attribute discipline.
//!
//! The effect system supplies most of it for free: a language where "does this
//! function touch the world?" is a syntactic property of its signature can
//! answer LLVM's memory-effect questions without an analysis.
//!
//! # What the middle end actually delivers, which is not what purity suggests
//!
//! It is tempting to read `ir::Purity::Pure` as already meaning
//! "`memory(none)` plus `willreturn`", with the theorem's two qualifiers folded
//! in. **It does not, and this is the load-bearing correction of this file.**
//!
//! `rc::infer_effects` runs one fixpoint with *two independent columns*
//! (`rc.rs:760-828`): `purity` joins over `worse(Pure < Allocating <
//! Effectful)`, and `aborts` is a separate boolean lattice. Nothing in the
//! transfer function lets `a` raise `p` — the division arm
//! (`rc.rs:806-810`) sets `a = true` and leaves `p` at `Pure`. So
//! `fn f(a: Int, b: Int): Int { a / b }` arrives here as
//! `Purity::Pure` **with** `can_abort: true`, and an abort writes to stderr and
//! `_exit`s, which is an observable effect.
//!
//! A backend that mapped `Purity::Pure -> memory(none)` on its own would
//! therefore miscompile every function that can divide. [`memory_effects`] ANDs
//! the two columns: a pure function that can abort gets `inaccessiblemem:
//! write`, and the `ir::Purity::Pure` doc comment (`ir.rs:565`, "cannot
//! abort") is the sentence that is wrong about the code rather than the code
//! being wrong about itself.
//!
//! Two further gaps in the landed fixpoint are compensated *here* rather than
//! reported as attributes we know to be lies:
//!
//!  * Only `Array` and `Template` raise `Allocating` (`rc.rs:811-813`). A
//!    struct or enum literal allocates and is left `Pure`. So a function whose
//!    body allocates would claim `memory(none)`.
//!  * An `ExprKind::Intrinsic` raises purity but never `aborts`
//!    (`rc.rs:800`), while a `CallFunc` to an intrinsic *function* raises both.
//!
//! [`Observed`] is where the backend's own conservatism lands: a function this
//! backend emitted an allocation or a runtime call into is demoted before its
//! attributes are written, so the attribute describes the code that was
//! emitted rather than the code the middle end predicted. It is computed for
//! the whole program at once (`emit::observe`) and not per unit, because a
//! declaration in one unit and a definition in another must carry the same
//! bits or LLVM optimizes a call against a promise the definition does not
//! keep.
//!
//! # The reference count is memory, and LLVM was told it was not
//!
//! The third gap, and the one that was a miscompile rather than a missing
//! optimization. `incref` and `decref` store the count at `p - 16`, and `p` is
//! routinely a parameter. LangRef's *Pointer Aliasing Rules* say a
//! `getelementptr` result **is** *based on* its pointer operand, and `argmem`
//! is "accesses that are based on pointer arguments to the function" — so that
//! store is a write to argument memory, full stop. Two attributes this file
//! used to emit said it was not:
//!
//!  * `readonly` on the parameter — "the function does not write through this
//!    pointer argument. If a function writes to a readonly pointer argument,
//!    the behavior is undefined."
//!  * `memory(argmem: read)` on the function — "The location is only read.
//!    Writing to the location is immediate undefined behavior. **This includes
//!    the case where the location is read from and then the same value is
//!    written back.**"
//!
//! That last sentence is the one that decides it. The older comment in
//! [`decorate_param`] argued that the write is *unobservable* — the count is
//! not part of the value, and the in-place append writes only
//! past the end of a block whose count it has just seen to be 1. Both
//! statements are true about Buri and neither is what LLVM's `read` means:
//! `read` is a promise about the *bytes*, and a store of the identical value
//! is still a store. `memory(...)`'s `write` kind has an observability
//! carve-out; `read` deliberately has none.
//!
//! Because a function's `memory(...)` describes its callees' effects too, the
//! same is true one level up: a caller of a function that increfs is a
//! function that increfs.
//!
//! So [`Observed`] carries three more bits — [`Observed::writes_args`],
//! [`Observed::reads_far`] and [`Observed::writes_far`] — and the rule this
//! file now implements is:
//!
//! | what the body does to a count | `readonly` on the parameter | `memory(...)` |
//! |---|---|---|
//! | nothing | yes | `argmem: read` |
//! | counts a value *based on* a parameter | **no** | `argmem: readwrite` |
//! | counts anything else | yes | the default location becomes `readwrite` |
//!
//! The third row keeps `readonly`, and that is not an oversight: a count
//! reached through a *load* — a `[T]`'s element — is a write through a pointer
//! that is not based on the parameter, so `readonly` on the parameter stays
//! true while the `memory(...)` claim does not. LangRef's "based on" relation
//! is `getelementptr`/`bitcast`/`inttoptr` closed transitively, and a load is
//! on none of those paths. `opt -passes=function-attrs` infers exactly this
//! split for both shapes, which is the check that the table is LLVM's and not
//! this file's opinion.
//!
//! `emit::argument_based` is the provenance analysis that decides which row a
//! count is in, and `emit::observe` propagates the answer over the call graph
//! beside the three bits that were already there — it has to, because a
//! function's `memory(...)` covers its callees.
//!
//! The same reading corrects two neighbours, both in [`MemoryEffects`]:
//! [`MemoryEffects::and_allocates`] (a function that initializes what it
//! allocated writes the *default* location, and `malloc` sets `errno`) and
//! [`narrow_for_params`] (a tagged enum's payload blob is an integer parameter
//! holding pointers, so it is argument memory).
//!
//! What survives is the whole of the purity theorem for functions that touch
//! no count: every all-scalar signature is still `memory(none)`, and every
//! counted signature whose reference-counting plan is empty — the common leaf
//! that reads a `Str` and returns part of it — still carries `readonly` and
//! `memory(argmem: read)`.
//!
//! # `willreturn` is a promise about *returning*, and purity is not one
//!
//! The fourth gap, and the second one that was a miscompile. `willreturn` and
//! `mustprogress` belong on a function `middle` proved terminates, and this
//! file used to read that as `Purity::Pure` with no abort. **`middle` proves no
//! such thing.** It has no termination analysis at all: `rc::infer_effects`'s
//! three columns are purity, abortability and parkability, and none of them is
//! about coming back. Purity is a statement about *effects* — SPEC 10.4's
//! theorem is explicit that it holds of evaluations "that **terminate** without
//! aborting", so termination is the theorem's hypothesis rather than its
//! conclusion.
//!
//! What that cost: `fn f(i: Int): Int { if (i <= 0) { 0 } else { 1 + f(i - 1) } }`
//! is pure, cannot abort, and recurses. It got `memory(none)`, `willreturn`
//! and therefore `speculatable`, which is exactly the licence to **hoist the
//! recursive call above the branch that guards it** — and `default<O2>` took
//! it. The emitted body became an unconditional call to itself with the base
//! case folded in afterwards, so the program recursed until the machine stack
//! ran out. `default<O0>` printed the right answer, which is what a false
//! attribute looks like from outside.
//!
//! `mustprogress` is the same promise from the other side and is just as
//! wrong: it lets LLVM delete a loop it cannot prove terminates, and SPEC
//! 10.4 says the opposite — *"an implementation may drop a pure call only
//! where it can also show the call returns"*. Divergence is observable, so
//! neither attribute may be claimed without a proof.
//!
//! ## What is emitted instead, and how conservative it is
//!
//! [`Observed::may_diverge`] is that proof, in the only form this backend can
//! check on the IR it is holding: **no cycle**. A function with no loop in its
//! control-flow graph, which can reach no cycle in the call graph, executes a
//! bounded number of instructions and returns. `emit::observe` computes it for
//! the whole program at once, for the same reason the memory bits are computed
//! there — a declaration and its definition must carry the same attributes.
//!
//! This is **weaker than the design's row** and deliberately so: a `for` loop
//! over a list terminates, and a recursion down a `[T]` terminates, and
//! neither is proven here. Proving them wants a decreasing-measure analysis in
//! `middle`, which does not exist; the day it does, the bit it computes
//! belongs in `ir::Facts` beside `can_abort`, and this file reads it instead
//! of counting cycles. Until then a loop costs `willreturn`, and the trade is
//! not close: the attribute buys hoisting and dead-call elimination, and a
//! wrong one buys an infinite recursion.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::context::Context;
use inkwell::types::{AnyType, BasicMetadataTypeEnum};
use inkwell::values::{CallSiteValue, FunctionValue};

use crate::compiler::middle::ir;

use super::build::known;
use super::repr::{Machine, Slot, SlotTy};
use crate::compiler::middle::layout::Scalar;

// ---------------------------------------------------------------------------
// The `memory(...)` encoding hazard
// ---------------------------------------------------------------------------

pub use buri_kernel::llvm_attrs::Observed;
/// One location in LLVM's `MemoryEffects` bitmask.
///
/// **The location list has changed twice in versions this project could
/// plausibly build against**, and the bitmask is two bits per location, so a
/// literal is a silent miscompilation of the attribute on an LLVM bump — the
/// worst kind, because the IR still verifies. The numbers below are read from
/// `llvm/Support/ModRef.h` of the pinned LLVM (21.1.8):
///
/// ```text
/// enum class IRMemLocation {
///   ArgMem = 0, InaccessibleMem = 1, ErrnoMem = 2, Other = 3,
/// };
/// ```
///
/// | | locations | `memory(none)` | `memory(readwrite)` |
/// |---|---|---|---|
/// | LLVM 18-20 | ArgMem, InaccessibleMem, Other | 0 | 0x3F |
/// | **LLVM 21** | + ErrnoMem *before* Other | 0 | 0xFF |
/// | LLVM 22 | + TargetMem0, TargetMem1 | 0 | 0xFFF |
///
/// `memory(none)` is 0 in every version and the argmem-only forms are stable,
/// because `ArgMem` has been location 0 throughout; everything naming the
/// *default* location is not. So [`MemoryEffects::everything`] is the one
/// function that has to move on a version bump, and nothing anywhere else in
/// this backend writes a literal.
use buri_kernel::llvm_attrs::{
    compute_func_attrs, compute_raw_memory_effects, narrow_memory_effects, Location, MemoryEffects,
    ModRef, Purity as KernelPurity,
};

fn kernel_purity(purity: ir::Purity) -> KernelPurity {
    match purity {
        ir::Purity::Pure => KernelPurity::Pure,
        ir::Purity::Allocating => KernelPurity::Allocating,
        ir::Purity::Effectful => KernelPurity::Effectful,
    }
}

// ---------------------------------------------------------------------------
// The calling conventions
// ---------------------------------------------------------------------------

/// `fastcc`, for Buri-to-Buri calls.
///
/// Costs nothing — both sides of every Buri call are generated here, there is
/// no ABI to be compatible with, and the aggregates were already flattened
/// so no convention has to classify one.
///
/// inkwell has no `CallConv` enum; the convention is a raw `u32` set on both
/// the function and every call site, and a mismatch between the two is a
/// miscompile LLVM will not diagnose. [`set_convention`] and
/// [`set_call_convention`] are the only two places either number appears.
pub const FAST: u32 = 8;

/// `ccc`, the platform C ABI, for the `buri_rt_*` runtime entries. This is the
/// single place in a Buri artifact where a platform ABI appears
/// (`cli/runtime/lib.rs` §2).
pub const C: u32 = 0;

/// `preserve_mostcc`, for the private helpers that hold a splice's rare path
/// ([`super::emit`]'s `buri.splice.N`). The helper saves the registers a C
/// call would clobber, on its own slow path, so a loop around the splice keeps
/// its values in them rather than moving each out and back on the way past.
pub const PRESERVE_MOST: u32 = 14;

pub fn set_convention(f: FunctionValue<'_>, conv: u32) {
    f.set_call_conventions(conv);
}

pub fn set_call_convention(call: CallSiteValue<'_>, conv: u32) {
    call.set_call_convention(conv);
}

/// How every function `module` defines describes its frame, for `triple`.
///
/// * `uwtable(async)` everywhere, so the object describes each frame at every
///   instruction, as the x86-64 psABI asks and as clang and rustc do by
///   default. `nounwind` alone drops the description, and a debugger, a
///   profiler or Valgrind then guesses at the frames. Valgrind's guess reads
///   the word at the stack pointer, and after a stack overflow that word is
///   unmapped, which kills Valgrind before the program's handler runs.
/// * `"frame-pointer"="non-leaf"` on arm64, so each frame keeps a frame
///   record and the description finds its caller through `x29`, as AAPCS64
///   asks and as clang does on every arm64 target. Described from the stack
///   pointer instead, a frame can't be unwound under Valgrind after a stack
///   overflow: Valgrind moves the stack pointer of `stp x29, x30, [sp, #-n]!`
///   before the store faults, so the caller's frame is found `n` bytes low,
///   on the unmapped page, and Valgrind dies reading it before the program's
///   handler runs.
pub fn frames(module: &inkwell::module::Module<'_>, triple: &str) {
    const ASYNC: u64 = 2;
    let ctx = module.get_context();
    let uwtable = ctx.create_enum_attribute(known().uwtable, ASYNC);
    let records = triple
        .starts_with("aarch64")
        .then(|| ctx.create_string_attribute("frame-pointer", "non-leaf"));
    let mut next = module.get_first_function();
    while let Some(f) = next {
        if f.count_basic_blocks() > 0 {
            f.add_attribute(AttributeLoc::Function, uwtable);
            if let Some(records) = records {
                f.add_attribute(AttributeLoc::Function, records);
            }
        }
        next = f.get_next_function();
    }
}

// ---------------------------------------------------------------------------
// Emission
// ---------------------------------------------------------------------------

/// The `memory(...)` bits for one function.
///
/// Directly delegates to the Hax-verified `buri_kernel::llvm_attrs` kernel.
#[cfg_attr(not(test), allow(dead_code))]
fn memory_effects(facts: &ir::Facts, observed: Observed) -> MemoryEffects {
    #[cfg(feature = "rc-counts")]
    let rc_counts = super::target::rc_counts();
    #[cfg(not(feature = "rc-counts"))]
    let rc_counts = false;
    compute_raw_memory_effects(
        kernel_purity(facts.purity),
        facts.can_abort,
        observed,
        rc_counts,
    )
}

/// Narrows `argmem` away where there is no argument memory to read: a function
/// whose parameters are all scalars cannot read the heap through one.
#[cfg_attr(not(test), allow(dead_code))]
fn narrow_for_params(effects: MemoryEffects, params: &[Slot]) -> MemoryEffects {
    let reaches_memory = params
        .iter()
        .any(|s| s.ty.is_pointer() || matches!(s.ty, SlotTy::Blob(_)));
    narrow_memory_effects(effects, reaches_memory, false)
}

/// Applies the whole discipline to one function.
pub fn decorate(
    ctx: &Context,
    f: FunctionValue<'_>,
    facts: &ir::Facts,
    observed: Observed,
    sig: &Machine,
    heap_align: u32,
) {
    let has_indirect = sig.indirect.iter().any(|i| *i);
    let has_sret = sig.sret.is_some();
    let reaches_arg_memory = sig
        .params
        .iter()
        .any(|s| s.ty.is_pointer() || matches!(s.ty, SlotTy::Blob(_)));
    #[cfg(feature = "rc-counts")]
    let rc_counts = super::target::rc_counts();
    #[cfg(not(feature = "rc-counts"))]
    let rc_counts = false;

    let mut adjusted = observed;
    if has_indirect {
        adjusted.reads_far = true;
        adjusted.writes_far |= adjusted.writes_args;
    }
    if has_sret {
        adjusted.writes_args = true;
    }

    let derived = compute_func_attrs(
        kernel_purity(facts.purity),
        facts.can_abort,
        observed,
        has_indirect,
        reaches_arg_memory,
        has_sret,
        rc_counts,
    );

    // `nounwind` on every function, on every backend.
    enum_attr(ctx, f, known().nounwind, 0);
    memory(ctx, f, derived.memory);

    if derived.willreturn {
        enum_attr(ctx, f, known().willreturn, 0);
    }
    if derived.mustprogress {
        enum_attr(ctx, f, known().mustprogress, 0);
    }
    if derived.speculatable {
        enum_attr(ctx, f, known().speculatable, 0);
    }

    // `nofree` is deliberately *not* set: `decref` frees.

    let first = sig.first();
    if let Some(bytes) = sig.sret {
        sret(ctx, f, bytes);
        enum_attr_at(ctx, f, AttributeLoc::Param(0), known().noalias, 0);
    }
    for (i, slot) in sig.params.iter().enumerate() {
        let loc = AttributeLoc::Param(first.saturating_add(i as u32));
        if sig.indirect.get(i).copied().unwrap_or(false) {
            enum_attr_at(ctx, f, loc, known().readonly, 0);
            continue;
        }
        decorate_param(ctx, f, loc, *slot, heap_align, adjusted);
    }
    // A pointer return is a freshly allocated block on every path that
    // produces one — every allocating runtime entry returns a block nothing
    // else has a reference to — so `noalias` on the return is what lets LLVM
    // keep a just-built aggregate's fields in registers across a call. A
    // function that lends its answer hands back part of its argument, which
    // the caller still reaches through the argument, so it gets neither.
    if let Some(one) = sig.rets.first() {
        if buri_kernel::llvm_alias::return_noalias_allowed(
            sig.rets.len(),
            one.ty.is_pointer(),
            facts.lends,
        ) {
            enum_attr_at(ctx, f, AttributeLoc::Return, known().noalias, 0);
            enum_attr_at(
                ctx,
                f,
                AttributeLoc::Return,
                known().align,
                u64::from(heap_align),
            );
        }
    }

    // `noalias` on a *parameter*, case 2: a function with exactly one
    // pointer parameter cannot alias any other, which is vacuous and free.
    // Case 1 is the return, above. Case 3 — a parameter `middle::rc` proved
    // uniquely owned — has no representation in the landed `ir::Facts`, so it
    // is not emitted. Emitting `noalias` where aliasing is possible is a miscompile
    // that shows up as a wrong answer months later.
    let pointers: Vec<usize> = sig
        .params
        .iter()
        .enumerate()
        .filter(|(_, s)| s.ty.is_pointer())
        .map(|(i, _)| i)
        .collect();
    if let Some(&only) = pointers.first() {
        if buri_kernel::llvm_alias::single_pointer_param_noalias_allowed(
            pointers.len(),
            sig.sret.is_some(),
        ) {
            enum_attr_at(ctx, f, AttributeLoc::Param(only as u32), known().noalias, 0);
        }
    }
}

/// `sret([bytes x i8])` on a function's first parameter: the result is written
/// through it rather than returned.
pub fn sret(ctx: &Context, f: FunctionValue<'_>, bytes: u32) {
    f.add_attribute(AttributeLoc::Param(0), sret_attribute(ctx, bytes));
}

/// The same on a call. The call site's attribute is what the call lowering
/// reads, so a callee with `sret` called without it is an ABI mismatch.
pub fn sret_call(ctx: &Context, call: CallSiteValue<'_>, bytes: u32) {
    call.add_attribute(AttributeLoc::Param(0), sret_attribute(ctx, bytes));
}

fn sret_attribute(ctx: &Context, bytes: u32) -> Attribute {
    let ty = ctx.i8_type().array_type(bytes.max(1)).as_any_type_enum();
    ctx.create_type_attribute(known().sret, ty)
}

/// The value model's half of the attributes.
fn decorate_param(
    ctx: &Context,
    f: FunctionValue<'_>,
    loc: AttributeLoc,
    slot: Slot,
    heap_align: u32,
    observed: Observed,
) {
    match slot.ty {
        SlotTy::Scalar(Scalar::Ptr) => {
            // `readonly` on a pointer parameter is true of the *value*
            // unconditionally — values are immutable and there is no interior
            // mutability — and it is **not** what `readonly` means. LangRef:
            // "the function does not write through this pointer argument", and
            // a `getelementptr` to `p - 16` is a pointer through `p`. So the
            // three writes this language does perform through a parameter all
            // count:
            //
            //  * `incref`'s store of the count at `p - 16`,
            //  * `decref`'s store of the count, and its `free` of the block,
            //  * the in-place growth — `emit::concat`'s `memmove`
            //    past the end of the left operand's block, and
            //    `cli/runtime/list.rs`'s `append_dest`.
            //
            // All three are unobservable to a *Buri* caller, which is the
            // argument this comment used to make and which is beside the
            // point: `readonly` is a promise about bytes, and none of the
            // three is a promise about bytes. `Observed::writes_args` is the
            // condition, computed over the whole call graph by
            // `emit::observe`, and the attribute is emitted exactly where it
            // is true — which is still every function whose reference-counting
            // plan is empty, the common case for a leaf that reads a `Str`.
            if !observed.writes_args {
                enum_attr_at(ctx, f, loc, known().readonly, 0);
            }
            // Every heap pointer is 16-byte aligned, because the header is
            // 16 bytes and sits immediately before the payload. `nonnull` is
            // *not* set: a `Str`'s `base`, a closure's `env` and a
            // niche-encoded `Option` are all legitimately null, and the slot
            // table does not carry which is which across a signature boundary.
            // Setting it where null is a value is a miscompile; omitting it
            // costs a null test LLVM would have removed.
            enum_attr_at(ctx, f, loc, known().align, u64::from(heap_align));
        }
        // A `Bool` is one byte with values 0 and 1 only, and a `Char` is a
        // scalar value. Neither gets a `range` yet: no measured loop needs
        // one. `non_negative` below shows how to build one, since inkwell
        // 0.10 has no constructor for a range's two constants.
        SlotTy::Scalar(_) | SlotTy::Blob(_) => {}
    }
}

/// `range(i64 0, i64::MIN)` on parameter `index` of `f`: the value is a
/// non-negative 64-bit integer, a list's count.
pub fn non_negative(ctx: &Context, f: FunctionValue<'_>, index: u32) {
    add_range(ctx, f, AttributeLoc::Param(index), 64, 0, 1u64 << 63);
}

/// Attaches a `range(i<bits> lo, hi)` attribute to `f` at `loc`.
fn add_range(ctx: &Context, f: FunctionValue<'_>, loc: AttributeLoc, bits: u32, lo: u64, hi: u64) {
    use inkwell::context::AsContextRef;
    let lower = [lo];
    let upper = [hi];
    // SAFETY: a range of at most 64 bits takes one word for each bound, and
    // both arrays are one word long and live across the call.
    let attr = unsafe {
        Attribute::new(inkwell::llvm_sys::core::LLVMCreateConstantRangeAttribute(
            ctx.as_ctx_ref(),
            known().range,
            bits,
            lower.as_ptr(),
            upper.as_ptr(),
        ))
    };
    f.add_attribute(loc, attr);
}

/// Annotates a `buri_rt_*` runtime declaration with conservative aliasing,
/// memory-effect, capture, termination, and return-range attributes.
///
/// Anything that can abort on user input, invoke drop glue, or store pointers
/// into runtime tables stays conservative.
pub fn decorate_rt(
    ctx: &Context,
    f: FunctionValue<'_>,
    symbol: &str,
    params: &[BasicMetadataTypeEnum<'_>],
    heap_align: u32,
) {
    let k = known();
    let ptr_readonly_nocap = |i: usize| {
        let loc = AttributeLoc::Param(i as u32);
        enum_attr_at(ctx, f, loc, k.readonly, 0);
        enum_attr_at(ctx, f, loc, k.captures, 0);
    };
    let ptr_out_nocap = |i: usize| {
        let loc = AttributeLoc::Param(i as u32);
        enum_attr_at(ctx, f, loc, k.captures, 0);
        enum_attr_at(ctx, f, loc, k.nonnull, 0);
        enum_attr_at(ctx, f, loc, k.noundef, 0);
    };

    match symbol {
        "buri_rt_alloc" | "buri_rt_alloc_copy" | "buri_rt_alloc_zeroed" => {
            // Do NOT attach `allockind("alloc")` or `allocsize`: `buri_rt_alloc`
            // returns an interior pointer (`raw + 16`) with a 16-byte RC/cap
            // header at `p - 16`, so claiming `[p, p + n)` as the full object
            // makes `gep inbounds p, -16` undefined behavior.
            //
            // Omit return `nonnull` as well: folding the null-guard before a
            // post-loop `decref` shifts live-range weights and causes x86_64
            // register allocation to insert register moves inside hot loops
            // (`run/lists`) and spill loop counters (`sort_std`).
            enum_attr(ctx, f, k.willreturn, 0);
            memory(
                ctx,
                f,
                MemoryEffects::none()
                    .with(Location::InaccessibleMem, ModRef::RefMod)
                    .with(Location::ErrnoMem, ModRef::RefMod),
            );
            enum_attr_at(ctx, f, AttributeLoc::Return, k.noalias, 0);
            enum_attr_at(ctx, f, AttributeLoc::Return, k.noundef, 0);
            enum_attr_at(ctx, f, AttributeLoc::Return, k.align, u64::from(heap_align));
        }
        "buri_rt_free" => {
            // Do NOT attach `captures(none)`: freeing a block returns its
            // address to the allocator where a subsequent allocation may reuse
            // it.
            enum_attr(ctx, f, k.willreturn, 0);
            memory(
                ctx,
                f,
                MemoryEffects::arg_readwrite()
                    .with(Location::InaccessibleMem, ModRef::RefMod)
                    .with(Location::ErrnoMem, ModRef::RefMod),
            );
        }
        "buri_rt_incref" => {
            enum_attr(ctx, f, k.willreturn, 0);
            memory(
                ctx,
                f,
                MemoryEffects::arg_readwrite().with(Location::InaccessibleMem, ModRef::RefMod),
            );
            let p0 = AttributeLoc::Param(0);
            enum_attr_at(ctx, f, p0, k.captures, 0);
            enum_attr_at(ctx, f, p0, k.nonnull, 0);
            enum_attr_at(ctx, f, p0, k.align, u64::from(heap_align));
        }
        "buri_rt_decref" => {
            // May invoke arbitrary drop glue and free blocks, so `memory(...)`
            // stays the default and `captures(none)` is omitted.
            enum_attr(ctx, f, k.willreturn, 0);
            let p0 = AttributeLoc::Param(0);
            enum_attr_at(ctx, f, p0, k.nonnull, 0);
            enum_attr_at(ctx, f, p0, k.align, u64::from(heap_align));
        }
        "buri_rt_str_written" => {
            enum_attr(ctx, f, k.willreturn, 0);
            memory(
                ctx,
                f,
                MemoryEffects::none().with(Location::InaccessibleMem, ModRef::RefMod),
            );
            enum_attr_at(ctx, f, AttributeLoc::Param(0), k.captures, 0);
        }
        "buri_rt_mix"
        | "buri_rt_hash_i64"
        | "buri_rt_hash_u64"
        | "buri_rt_hash_i128"
        | "buri_rt_hash_u128"
        | "buri_rt_hash_f64"
        | "buri_rt_hash_char"
        | "buri_rt_math_round"
        | "buri_rt_math_square_root"
        | "buri_rt_math_absolute_float"
        | "buri_rt_math_floor"
        | "buri_rt_math_ceiling"
        | "buri_rt_math_truncate"
        | "buri_rt_math_is_nan"
        | "buri_rt_math_is_infinite"
        | "buri_rt_math_is_finite"
        | "buri_rt_character_is_digit"
        | "buri_rt_character_is_alpha"
        | "buri_rt_character_is_space"
        | "buri_rt_character_is_upper"
        | "buri_rt_character_is_lower"
        | "buri_rt_character_to_upper"
        | "buri_rt_character_to_lower" => {
            memory(ctx, f, MemoryEffects::none());
            enum_attr(ctx, f, k.willreturn, 0);
            enum_attr(ctx, f, k.speculatable, 0);
            if matches!(
                symbol,
                "buri_rt_math_is_nan"
                    | "buri_rt_math_is_infinite"
                    | "buri_rt_math_is_finite"
                    | "buri_rt_character_is_digit"
                    | "buri_rt_character_is_alpha"
                    | "buri_rt_character_is_space"
                    | "buri_rt_character_is_upper"
                    | "buri_rt_character_is_lower"
            ) {
                add_range(ctx, f, AttributeLoc::Return, 8, 0, 2);
            } else if matches!(
                symbol,
                "buri_rt_character_to_upper" | "buri_rt_character_to_lower"
            ) {
                add_range(ctx, f, AttributeLoc::Return, 32, 0, 0x11_0000);
            }
        }
        "buri_rt_character_to_digit" => {
            memory(
                ctx,
                f,
                MemoryEffects::default().with(Location::ArgMem, ModRef::Mod),
            );
            enum_attr(ctx, f, k.willreturn, 0);
            for (i, p) in params.iter().enumerate() {
                if p.is_pointer_type() {
                    ptr_out_nocap(i);
                }
            }
        }
        "buri_rt_hash_str"
        | "buri_rt_str_hash"
        | "buri_rt_str_starts_with"
        | "buri_rt_str_ends_with"
        | "buri_rt_str_contains"
        | "buri_rt_str_equal"
        | "buri_rt_str_utf8_length"
        | "buri_rt_str_scalar_len" => {
            memory(ctx, f, MemoryEffects::arg_read());
            enum_attr(ctx, f, k.willreturn, 0);
            for (i, p) in params.iter().enumerate() {
                if p.is_pointer_type() {
                    ptr_readonly_nocap(i);
                }
            }
            if matches!(
                symbol,
                "buri_rt_str_starts_with"
                    | "buri_rt_str_ends_with"
                    | "buri_rt_str_contains"
                    | "buri_rt_str_equal"
            ) {
                add_range(ctx, f, AttributeLoc::Return, 8, 0, 2);
            }
        }
        "buri_rt_str_compare" => {
            // Keep `memory(...)` off `buri_rt_str_compare`: marking it
            // `argmem: read` lets GVN keep all 6 words of two `Str` operands
            // live across the call in callee-saved registers inside merge sort,
            // adding register moves and stack spills (+2.5% on `sort_std`).
            enum_attr(ctx, f, k.willreturn, 0);
            add_range(ctx, f, AttributeLoc::Return, 32, 0, 3);
        }
        "buri_rt_hash_crc32c" => {
            // Runtime CPU feature detection may initialize `std::detect`'s
            // internal cache on first call, which is inaccessible memory.
            memory(
                ctx,
                f,
                MemoryEffects::arg_read().with(Location::InaccessibleMem, ModRef::RefMod),
            );
            enum_attr(ctx, f, k.willreturn, 0);
            for (i, p) in params.iter().enumerate() {
                if p.is_pointer_type() {
                    ptr_readonly_nocap(i);
                }
            }
        }
        "buri_rt_str_to_int"
        | "buri_rt_str_to_float"
        | "buri_rt_json_whole_i64"
        | "buri_rt_json_whole_u64" => {
            memory(ctx, f, MemoryEffects::arg_readwrite());
            enum_attr(ctx, f, k.willreturn, 0);
            let out_idx = params.len().saturating_sub(1);
            for (i, p) in params.iter().enumerate() {
                if p.is_pointer_type() {
                    if i == out_idx {
                        ptr_out_nocap(i);
                    } else {
                        ptr_readonly_nocap(i);
                    }
                }
            }
        }
        "buri_rt_i128_divmod" => {
            // Aborts on division by zero, so no `willreturn`.
            memory(
                ctx,
                f,
                MemoryEffects::default()
                    .with(Location::ArgMem, ModRef::Mod)
                    .and_may_abort(),
            );
            for (i, p) in params.iter().enumerate() {
                if p.is_pointer_type() {
                    ptr_out_nocap(i);
                }
            }
        }
        _ => {}
    }
}

/// `cold` on a call: every abort path, every free path, every `.None` arm of a
/// `?`. This is the highest-value use of `cold`, because reference counting
/// puts a rarely-taken branch next to *every* value that dies.
pub fn cold_call(ctx: &Context, call: CallSiteValue<'_>) {
    call_attr(ctx, call, AttributeLoc::Function, known().cold, 0);
    call_attr(ctx, call, AttributeLoc::Function, known().nounwind, 0);
}

/// `noreturn` + `cold` on a call that does not come back: an abort, or
/// `buri_rt_host_process_exit_with`.
pub fn noreturn_call(ctx: &Context, call: CallSiteValue<'_>) {
    cold_call(ctx, call);
    call_attr(ctx, call, AttributeLoc::Function, known().noreturn, 0);
}

/// `notail` on a call to a function that recurses: see
/// [`Observed::recurses`].
pub fn no_tail(call: CallSiteValue<'_>) {
    call.set_tail_call_kind(inkwell::values::LLVMTailCallKind::LLVMTailCallKindNoTail);
}

/// `cold`, `noinline` and `nounwind` on a function that holds a rare path
/// out of line: see `emit::Unit::splice_slow`.
pub fn mark_out_of_line(ctx: &Context, f: FunctionValue<'_>) {
    enum_attr(ctx, f, known().cold, 0);
    enum_attr(ctx, f, known().noinline, 0);
    enum_attr(ctx, f, known().nounwind, 0);
}

/// `noinline` on a function that keeps its callers small enough to inline:
/// see `emit::Unit::own_list`.
pub fn mark_noinline(ctx: &Context, f: FunctionValue<'_>) {
    enum_attr(ctx, f, known().noinline, 0);
}

/// `inlinehint` on a function holding a versioned loop: see
/// [`versioned`](super::versioned).
pub fn hint_inline(ctx: &Context, f: FunctionValue<'_>) {
    enum_attr(ctx, f, known().inlinehint, 0);
}

pub fn mark_noreturn(ctx: &Context, f: FunctionValue<'_>) {
    enum_attr(ctx, f, known().noreturn, 0);
    enum_attr(ctx, f, known().cold, 0);
}

/// The `memory(...)` attribute itself. One call site in the whole backend, so
/// the encoding hazard has one place to go wrong.
fn memory(ctx: &Context, f: FunctionValue<'_>, effects: MemoryEffects) {
    if effects.is_everything() {
        // The default. Writing it out would be noise in every dump.
        return;
    }
    enum_attr(ctx, f, known().memory, effects.bits());
}

fn enum_attr(ctx: &Context, f: FunctionValue<'_>, kind: u32, value: u64) {
    enum_attr_at(ctx, f, AttributeLoc::Function, kind, value);
}

fn enum_attr_at(ctx: &Context, f: FunctionValue<'_>, loc: AttributeLoc, kind: u32, value: u64) {
    f.add_attribute(loc, ctx.create_enum_attribute(kind, value));
}

fn call_attr(ctx: &Context, call: CallSiteValue<'_>, loc: AttributeLoc, kind: u32, value: u64) {
    call.add_attribute(loc, ctx.create_enum_attribute(kind, value));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(purity: ir::Purity, can_abort: bool) -> ir::Facts {
        ir::Facts {
            params: Vec::new(),
            purity,
            can_abort,
            lends: false,
        }
    }

    /// The bits, against `llvm/Support/ModRef.h` of the pinned LLVM. These are
    /// the numbers that must never be written as literals at a call site,
    /// so they are written as literals *here*, once, where a version bump is
    /// supposed to break them.
    #[test]
    fn the_bitmask_matches_llvm_21s_location_list() {
        assert_eq!(MemoryEffects::none().bits(), 0);
        assert_eq!(MemoryEffects::arg_read().bits(), 0b01);
        assert_eq!(MemoryEffects::arg_read().and_may_abort().bits(), 0b1001);
        // `argmem: read` (0b01), `inaccessiblemem: readwrite` (0b11 << 2),
        // `errnomem: readwrite` (0b11 << 4) and the default location at `Mod`
        // (0b10 << 6) — the three the allocator touches beside its argument.
        assert_eq!(
            MemoryEffects::arg_read().and_allocates().bits(),
            0b1011_1101
        );
        // Four locations at two bits each, all `ModRef`.
        assert_eq!(MemoryEffects::everything().bits(), 0xFF);
    }

    /// The correction this file exists for: `Purity::Pure` with `can_abort`
    /// must not become `memory(none)`.
    #[test]
    fn a_pure_function_that_can_abort_is_not_memory_none() {
        let pure_clean = memory_effects(&facts(ir::Purity::Pure, false), Observed::clean());
        assert_eq!(pure_clean, MemoryEffects::arg_read());

        let pure_aborting = memory_effects(&facts(ir::Purity::Pure, true), Observed::clean());
        assert_ne!(pure_aborting, MemoryEffects::none());
        assert_eq!(pure_aborting, MemoryEffects::arg_read().and_may_abort());
    }

    /// A pure function with no pointer parameter has no argument memory to
    /// read, which is the only route to `memory(none)`.
    #[test]
    fn a_pure_scalar_function_is_memory_none() {
        let e = memory_effects(&facts(ir::Purity::Pure, false), Observed::clean());
        let scalar = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::I64),
        };
        assert_eq!(
            narrow_for_params(e, &[scalar, scalar]),
            MemoryEffects::none()
        );

        let pointer = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::Ptr),
        };
        assert_eq!(
            narrow_for_params(e, &[scalar, pointer]),
            MemoryEffects::arg_read()
        );
    }

    /// An effectful function keeps the default, and the default is never
    /// written out.
    #[test]
    fn an_effectful_function_gets_no_memory_attribute() {
        let e = memory_effects(&facts(ir::Purity::Effectful, true), Observed::clean());
        assert!(e.is_everything());
        let scalar = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::I64),
        };
        assert!(narrow_for_params(e, &[scalar]).is_everything());
    }

    /// The module header's rule, as three assertions: a count in a
    /// parameter's block is a *write* to argument memory, and the attribute
    /// has to say so.
    #[test]
    fn counting_a_parameter_makes_argmem_readwrite() {
        let clean = memory_effects(&facts(ir::Purity::Pure, false), Observed::clean());
        assert_eq!(clean, MemoryEffects::arg_read());

        let counting = Observed {
            writes_args: true,
            ..Observed::clean()
        };
        let e = memory_effects(&facts(ir::Purity::Pure, false), counting);
        assert_eq!(e, MemoryEffects::arg_readwrite());
        assert_ne!(e, MemoryEffects::arg_read());
        // Two bits, not one: `argmem: read` is `0b01` and the write is the
        // second, so a bump that reordered the locations breaks this too.
        assert_eq!(e.bits(), 0b11);
    }

    /// A count reached through a load is in neither `argmem` nor
    /// `inaccessiblemem`, and the only `memory(...)` that covers the default
    /// location is the one that is never written out.
    #[test]
    fn counting_anything_else_gives_up_the_memory_attribute() {
        let far = Observed {
            reads_far: true,
            writes_far: true,
            ..Observed::clean()
        };
        let e = memory_effects(&facts(ir::Purity::Pure, false), far);
        // The default location at `ModRef` is what `memory(readwrite)` means,
        // so nothing narrower than the default survives for the heap. What is
        // still true and still said is that the allocator and `errno` are
        // untouched, which is why this is not literally `everything`.
        assert_ne!(e, MemoryEffects::arg_read());
        assert_ne!(e, MemoryEffects::arg_readwrite());
        assert_eq!(e.bits() & 0b1100_0000, 0b1100_0000);
    }

    /// A tagged enum's payload blob is an integer parameter that holds
    /// pointers, so it is argument memory and must not narrow to
    /// `memory(none)`.
    #[test]
    fn a_payload_blob_parameter_is_still_argument_memory() {
        let e = memory_effects(&facts(ir::Purity::Pure, false), Observed::clean());
        let blob = Slot {
            offset: 0,
            ty: SlotTy::Blob(24),
        };
        let tag = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::I8),
        };
        assert_eq!(
            narrow_for_params(e, &[tag, blob]),
            MemoryEffects::arg_read()
        );
        assert_eq!(narrow_for_params(e, &[tag]), MemoryEffects::none());
    }

    /// The lattice only ever widens, and a new bit has to be joined like the
    /// old ones or the call-graph fixpoint silently loses it.
    #[test]
    fn join_widens_every_bit() {
        let mut o = Observed::clean();
        o.join(Observed::opaque());
        assert_eq!(o, Observed::opaque());
        let mut o = Observed::opaque();
        o.join(Observed::clean());
        assert_eq!(o, Observed::opaque());
    }

    /// **The gate the miscompile was behind.** Same facts, same purity, same
    /// signature; the only difference is whether this backend proved the
    /// function returns, and it decides all three attributes.
    ///
    /// Read off the `FunctionValue` rather than out of the printed module: an
    /// attribute group is printed once at the end of a module and shared by
    /// every function that has the same set, so a `contains` over the text
    /// would answer about some other function.
    #[test]
    fn willreturn_wants_a_termination_proof_and_purity_is_not_one() {
        let ctx = Context::create();
        let module = ctx.create_module("attrs");
        let i64t = ctx.i64_type();
        let slot = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::I64),
        };
        let decorated = |name: &str, observed: Observed| {
            let f = module.add_function(name, i64t.fn_type(&[i64t.into()], false), None);
            let sig = Machine::of(&[vec![slot]], vec![slot]);
            decorate(&ctx, f, &facts(ir::Purity::Pure, false), observed, &sig, 16);
            f
        };
        let has = |f: FunctionValue<'_>, name: &str| {
            f.get_enum_attribute(
                AttributeLoc::Function,
                Attribute::get_named_enum_kind_id(name),
            )
            .is_some()
        };

        let proven = decorated("proven", Observed::clean());
        assert!(has(proven, "willreturn"));
        assert!(has(proven, "mustprogress"));
        assert!(has(proven, "speculatable"));

        let cyclic = decorated(
            "cyclic",
            Observed {
                may_diverge: true,
                ..Observed::clean()
            },
        );
        assert!(
            !has(cyclic, "willreturn"),
            "a function that may not return claims `willreturn`"
        );
        assert!(
            !has(cyclic, "mustprogress"),
            "`mustprogress` lets LLVM delete a diverging loop"
        );
        assert!(
            !has(cyclic, "speculatable"),
            "`speculatable` is what hoists the call"
        );

        // The rest of the discipline is untouched, which is what keeps this a
        // correction rather than a retreat: `memory(none)` is a statement about
        // effects, and calling yourself is not an effect.
        for f in [proven, cyclic] {
            let memory = f
                .get_enum_attribute(
                    AttributeLoc::Function,
                    Attribute::get_named_enum_kind_id("memory"),
                )
                .expect("every function this file decorates carries `memory(...)`");
            assert_eq!(memory.get_enum_value(), MemoryEffects::none().bits());
            assert!(has(f, "nounwind"));
        }
    }

    /// What the backend observed narrows the middle end's answer, never
    /// widens it.
    #[test]
    fn an_allocation_the_middle_end_missed_demotes_the_attribute() {
        let observed = Observed {
            allocates: true,
            ..Observed::clean()
        };
        let e = memory_effects(&facts(ir::Purity::Pure, false), observed);
        assert_eq!(e, MemoryEffects::arg_read().and_allocates());
        assert_ne!(e, MemoryEffects::none());
    }

    /// A defined function keeps a frame record on arm64 and only there; a
    /// declaration describes no frame at all.
    #[test]
    fn an_arm64_function_keeps_a_frame_record() {
        let records = |triple: &str| {
            let ctx = Context::create();
            let module = ctx.create_module("m");
            let ty = ctx.void_type().fn_type(&[], false);
            let defined = module.add_function("defined", ty, None);
            let block = ctx.append_basic_block(defined, "entry");
            let builder = ctx.create_builder();
            builder.position_at_end(block);
            builder.build_return(None).unwrap();
            let declared = module.add_function("declared", ty, None);
            frames(&module, triple);
            let fp = |f: FunctionValue<'_>| {
                f.get_string_attribute(AttributeLoc::Function, "frame-pointer")
                    .map(|a| a.get_string_value().to_str().unwrap().to_owned())
            };
            assert_eq!(fp(declared), None);
            fp(defined)
        };
        assert_eq!(
            records("aarch64-unknown-linux-musl").as_deref(),
            Some("non-leaf")
        );
        assert_eq!(records("aarch64-apple-darwin").as_deref(), Some("non-leaf"));
        assert_eq!(records("x86_64-unknown-linux-musl"), None);
    }

    #[test]
    fn decorate_rt_sets_sound_llvm_21_attributes_and_verifies() {
        let ctx = Context::create();
        let module = ctx.create_module("rt_attrs");
        let ptr = ctx.ptr_type(inkwell::AddressSpace::default());
        let i8t = ctx.i8_type();
        let i32t = ctx.i32_type();
        let i64t = ctx.i64_type();
        let f64t = ctx.f64_type();

        fn add_fn<'ctx>(
            ctx: &'ctx Context,
            module: &inkwell::module::Module<'ctx>,
            name: &str,
            params: &[BasicMetadataTypeEnum<'ctx>],
            ret: Option<inkwell::types::BasicTypeEnum<'ctx>>,
        ) -> FunctionValue<'ctx> {
            use inkwell::types::BasicType;
            let ty = match ret {
                Some(r) => r.fn_type(params, false),
                None => ctx.void_type().fn_type(params, false),
            };
            let f = module.add_function(name, ty, None);
            decorate_rt(ctx, f, name, params, 16);
            f
        }
        macro_rules! add {
            ($name:expr, $params:expr, $ret:expr) => {
                add_fn(&ctx, &module, $name, $params, $ret)
            };
        }

        let alloc = add!("buri_rt_alloc", &[i64t.into()], Some(ptr.into()));
        let free = add!("buri_rt_free", &[ptr.into()], None);
        let incref = add!("buri_rt_incref", &[ptr.into()], None);
        let decref = add!("buri_rt_decref", &[ptr.into(), ptr.into()], None);
        let written = add!("buri_rt_str_written", &[ptr.into()], None);
        let mix = add!(
            "buri_rt_mix",
            &[i64t.into(), i32t.into()],
            Some(i64t.into())
        );
        let is_nan = add!("buri_rt_math_is_nan", &[f64t.into()], Some(i8t.into()));
        let to_upper = add!(
            "buri_rt_character_to_upper",
            &[i32t.into()],
            Some(i32t.into())
        );
        let to_digit = add!(
            "buri_rt_character_to_digit",
            &[i32t.into(), i64t.into(), ptr.into()],
            Some(i32t.into())
        );
        let str_eq = add!(
            "buri_rt_str_equal",
            &[
                ptr.into(),
                ptr.into(),
                i64t.into(),
                ptr.into(),
                ptr.into(),
                i64t.into(),
            ],
            Some(i8t.into())
        );
        let str_cmp = add!(
            "buri_rt_str_compare",
            &[
                ptr.into(),
                ptr.into(),
                i64t.into(),
                ptr.into(),
                ptr.into(),
                i64t.into(),
            ],
            Some(i32t.into())
        );
        let str_hash = add!(
            "buri_rt_str_hash",
            &[ptr.into(), ptr.into(), i64t.into()],
            Some(i64t.into())
        );
        let crc = add!(
            "buri_rt_hash_crc32c",
            &[ptr.into(), i64t.into()],
            Some(i32t.into())
        );
        let to_int = add!(
            "buri_rt_str_to_int",
            &[ptr.into(), ptr.into(), i64t.into(), ptr.into()],
            Some(i32t.into())
        );
        let divmod = add!(
            "buri_rt_i128_divmod",
            &[
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i64t.into(),
                i8t.into(),
                ptr.into(),
                ptr.into(),
            ],
            None
        );
        let unknown = add!("buri_rt_unknown", &[ptr.into()], None);

        module
            .verify()
            .expect("decorated runtime declarations verify");

        let has_at = |f: FunctionValue<'_>, loc: AttributeLoc, name: &str| {
            f.get_enum_attribute(loc, Attribute::get_named_enum_kind_id(name))
                .is_some()
        };
        let mem_bits = |f: FunctionValue<'_>| {
            f.get_enum_attribute(AttributeLoc::Function, known().memory)
                .map(|a| a.get_enum_value())
        };

        // `buri_rt_alloc`: noalias/noundef/align 16, inaccessible+errno,
        // and NEVER `allockind`, `allocsize`, or `nonnull`.
        assert!(has_at(alloc, AttributeLoc::Return, "noalias"));
        assert!(!has_at(alloc, AttributeLoc::Return, "nonnull"));
        assert!(has_at(alloc, AttributeLoc::Return, "noundef"));
        assert_eq!(
            alloc
                .get_enum_attribute(AttributeLoc::Return, known().align)
                .map(|a| a.get_enum_value()),
            Some(16)
        );
        assert!(!has_at(alloc, AttributeLoc::Function, "allockind"));
        assert!(!has_at(alloc, AttributeLoc::Function, "allocsize"));
        assert_eq!(
            mem_bits(alloc),
            Some(
                MemoryEffects::none()
                    .with(Location::InaccessibleMem, ModRef::RefMod)
                    .with(Location::ErrnoMem, ModRef::RefMod)
                    .bits()
            )
        );

        // `buri_rt_free`: no `captures(none)`, touches argmem+inaccessible+errno.
        assert!(!has_at(free, AttributeLoc::Param(0), "captures"));
        assert!(has_at(free, AttributeLoc::Function, "willreturn"));
        assert_eq!(
            mem_bits(free),
            Some(
                MemoryEffects::arg_readwrite()
                    .with(Location::InaccessibleMem, ModRef::RefMod)
                    .with(Location::ErrnoMem, ModRef::RefMod)
                    .bits()
            )
        );

        // `buri_rt_incref` / `buri_rt_decref` / `buri_rt_str_written`.
        assert!(has_at(incref, AttributeLoc::Param(0), "captures"));
        assert!(has_at(incref, AttributeLoc::Param(0), "nonnull"));
        assert!(mem_bits(decref).is_none());
        assert!(!has_at(decref, AttributeLoc::Param(0), "captures"));
        assert!(has_at(written, AttributeLoc::Param(0), "captures"));

        // Pure math/hash/char helpers.
        for f in [mix, is_nan, to_upper] {
            assert_eq!(mem_bits(f), Some(MemoryEffects::none().bits()));
            assert!(has_at(f, AttributeLoc::Function, "speculatable"));
            assert!(has_at(f, AttributeLoc::Function, "willreturn"));
        }
        assert!(has_at(is_nan, AttributeLoc::Return, "range"));
        assert!(has_at(to_upper, AttributeLoc::Return, "range"));

        // Read-only string/hash helpers, `str_compare`, & `crc32c`.
        for f in [str_eq, str_hash] {
            assert_eq!(mem_bits(f), Some(MemoryEffects::arg_read().bits()));
            assert!(has_at(f, AttributeLoc::Function, "willreturn"));
            assert!(has_at(f, AttributeLoc::Param(1), "readonly"));
            assert!(has_at(f, AttributeLoc::Param(1), "captures"));
        }
        assert!(has_at(str_eq, AttributeLoc::Return, "range"));
        assert!(mem_bits(str_cmp).is_none());
        assert!(has_at(str_cmp, AttributeLoc::Function, "willreturn"));
        assert!(has_at(str_cmp, AttributeLoc::Return, "range"));
        assert_eq!(
            mem_bits(crc),
            Some(
                MemoryEffects::arg_read()
                    .with(Location::InaccessibleMem, ModRef::RefMod)
                    .bits()
            )
        );
        assert!(has_at(crc, AttributeLoc::Param(0), "readonly"));
        assert!(has_at(crc, AttributeLoc::Param(0), "captures"));

        // Out-parameter helpers & aborting divmod & conservative unknown.
        assert!(has_at(to_digit, AttributeLoc::Param(2), "nonnull"));
        assert!(has_at(to_int, AttributeLoc::Param(1), "readonly"));
        assert!(has_at(to_int, AttributeLoc::Param(3), "nonnull"));
        assert!(!has_at(divmod, AttributeLoc::Function, "willreturn"));
        assert!(has_at(divmod, AttributeLoc::Param(5), "nonnull"));
        assert!(has_at(divmod, AttributeLoc::Param(6), "nonnull"));
        assert!(mem_bits(unknown).is_none());
        assert!(!has_at(unknown, AttributeLoc::Function, "willreturn"));

        let ir = module.print_to_string().to_string();
        assert!(
            ir.contains("captures(none)"),
            "LLVM 21 must print captures(none):\n{ir}"
        );
    }
}
