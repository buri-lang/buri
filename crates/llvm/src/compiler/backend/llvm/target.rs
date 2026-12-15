//! The target machine and the pass pipeline.
//!
//! Four targets: `x86_64` and `aarch64`, Darwin and Linux,
//! selected by `Target::from_triple` from the `Options::target` the build
//! system already carries as a `(Platform, Option<Arch>)` pair.

use inkwell::llvm_sys::prelude::LLVMValueRef;
use inkwell::module::Module;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{
    CodeModel, FileType, InitializationConfig, RelocMode, Target as LlvmTarget, TargetMachine,
    TargetTriple,
};
use inkwell::OptimizationLevel;

use crate::compiler::backend::{Profile, Target};

/// The LLVM triple for a build target.
///
/// The text is [`crate::compiler::backend::triple_text`]'s, the one triple
/// rendering in this repository, so naming a different architecture than the
/// runtime archive was built for is a link error rather than a miscompile — the
/// right failure.
pub fn triple(target: Target) -> Result<String, String> {
    crate::compiler::backend::triple_text(target).ok_or_else(|| {
        String::from("the LLVM backend does not emit JavaScript; that is the `js` backend")
    })
}

/// Initializes exactly the two target families this compiler emits for.
///
/// `initialize_all` would pull every backend LLVM was built with into the
/// process — thirty of them on a distribution build — for no gain: a triple
/// naming anything else is refused by [`triple`] before this is reached.
/// It also happens exactly once per process. LLVM's target registry is
/// process-global mutable state with no lock of its own, so two threads
/// registering at the same time is a data race that shows up as a `SIGABRT`
/// inside LLVM with no stack to read — which is what a test binary running its
/// cases in parallel does immediately.
pub fn initialize() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let config = InitializationConfig::default();
        LlvmTarget::initialize_x86(&config);
        LlvmTarget::initialize_aarch64(&config);
    });
}

/// The machine to optimize and emit against.
///
/// `Reloc::PIC` on both platforms: macOS has required position-independent
/// executables since 10.7, and every mainstream Linux distribution defaults
/// `cc` to `-pie`. Emitting non-PIC objects would work until the linker was
/// asked for a PIE, and then fail with a relocation error naming a section
/// rather than a decision.
///
/// **No `-mcpu=native`.** The generic CPU for the triple, always. A compiler
/// whose central claim is byte-identical output cannot let the machine it ran
/// on enter the bytes, and `Backend::identity` has no way to report a host
/// feature string that `llvm-config` did not choose.
pub fn machine(triple_text: &str, profile: Profile) -> Result<TargetMachine, String> {
    initialize();
    let triple = TargetTriple::create(triple_text);
    let target = LlvmTarget::from_triple(&triple)
        .map_err(|e| format!("LLVM has no backend for `{triple_text}`: {e}"))?;
    target
        .create_target_machine(
            &triple,
            "generic",
            "",
            optimization(profile),
            RelocMode::PIC,
            CodeModel::Default,
        )
        .ok_or_else(|| format!("LLVM could not create a target machine for `{triple_text}`"))
}

/// `-O0` in debug and `-O2` in release, for the *machine*'s own choices
/// (register allocation, scheduling). The IR-level pipeline is [`optimize`].
fn optimization(profile: Profile) -> OptimizationLevel {
    match (profile, release_level()) {
        (Profile::Debug, _) | (Profile::Release, 0) => OptimizationLevel::None,
        (Profile::Release, 1) => OptimizationLevel::Less,
        (Profile::Release, _) => OptimizationLevel::Default,
    }
}

/// The variable that sets a release build's LLVM level.
pub const LEVEL_VARIABLE: &str = "BURI_LLVM_OPT";

/// A release build's LLVM level: `2`, or `0` or `1` when [`LEVEL_VARIABLE`]
/// says so.
///
/// It's for measurement only: the instruction-count gate builds its programs
/// at `-O0` to hold the stencil backend to them.
/// The level is part of [`Llvm`](super::Llvm)'s identity, so an object built
/// at one level is never served to a build at another.
pub fn release_level() -> u8 {
    static LEVEL: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| match std::env::var(LEVEL_VARIABLE).as_deref() {
        Ok("0") => 0,
        Ok("1") => 1,
        _ => 2,
    })
}

/// `rc-counts`: whether `BURI_RC_COUNTS=1` asks this build to count every
/// retain and release, which is part of [`Llvm`](super::Llvm)'s identity.
#[cfg(feature = "rc-counts")]
pub fn rc_counts() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("BURI_RC_COUNTS").is_some_and(|v| v == "1"))
}

/// The pass pipeline: `default<O2>`, as a pipeline string.
///
/// **`default<O2>`, not `default<O3>`.** O3 differs mainly in unroll and
/// vectorize aggressiveness and in inline thresholds; it costs code size and
/// compile time for a gain that is workload-dependent and usually small, and O2
/// is what production toolchains ship by default for the same reason.
///
/// **A pipeline string, not a hand-assembled pass list.** A custom pipeline is
/// a list that has to be re-derived and re-tuned at every LLVM bump, against a
/// pass manager whose pass names and orderings are internal. `default<O2>` is
/// the pipeline LLVM's own developers regression-test.
///
/// The legacy `PassManager` is `#[llvm_versions(..=16)]` in inkwell and does
/// not exist at all on LLVM 17 and above, so there is no choice to make and no
/// migration to plan. `Module::run_passes` requires a `&TargetMachine`, which
/// is why the target is initialized before any optimization even in a
/// hypothetical IR-only run.
///
/// `FunctionValue::run_passes` exists on LLVM 20+ and is not used: the unit is
/// the module, and a per-function pipeline would lose the
/// module-scoped passes the unit boundary is already narrow enough to cost.
pub fn optimize(
    module: &Module<'_>,
    machine: &TargetMachine,
    profile: Profile,
) -> Result<(), String> {
    let options = PassBuilderOptions::create();
    // Monomorphization produces structurally identical functions at different
    // types — `Option<A>` and `Option<B>` where both are pointer-sized, every
    // `[T]` helper at two pointer-shaped `T`s. Merging them is free size.
    options.set_merge_functions(true);
    // Loop unrolling and loop vectorization are left at their defaults, which
    // is on: the point of `--release` on an `[Int]` fold is the vectorizer.
    //
    // No `verify_each`. `mod.rs` verifies our IR once, before this, in a
    // developer build. Verifying after every pass checks LLVM's passes rather
    // than our IR, and it made `opt` seven times the work on `mixed-10k`.
    squares_by_magnitude(module, machine);
    let pipeline = match (profile, release_level()) {
        (Profile::Release, 0) => "default<O0>",
        (Profile::Release, 1) => "default<O1>",
        (Profile::Release, _) => "default<O2>",
        // A debug build still runs a pipeline, because this backend is only
        // ever selected for `--release` (`backend::select`) — the string is
        // here so that a debug run of the emitter for a *test* produces IR a
        // human can read against the source.
        (Profile::Debug, _) => "default<O0>",
    };
    module
        .run_passes(pipeline, machine, options)
        .map_err(|e| format!("the `{pipeline}` pipeline failed: {e}"))?;
    hide_from_strength_reduction(module);
    lane_multiplies_by_shifts(module, machine);
    Ok(())
}

/// On aarch64, a pair of `i64` lanes multiplied by a constant `2^a ± 2^b` is
/// two shifts and an add or a subtract, after the pipeline.
///
/// NEON has no multiply of 64-bit lanes, so codegen moves each lane to a
/// general register, multiplies it there and moves it back: six instructions
/// for `x * 3` of two lanes, where `(x << 1) + x` is two. A vectorized
/// `xs.map(fn(x) => x * 3 + k)` ([`super::deferred`]) paid that on every
/// element. It runs after the pipeline because instcombine folds the shifts
/// back into the multiply. Both answer alike, wrapping, in every lane.
fn lane_multiplies_by_shifts(module: &Module<'_>, machine: &TargetMachine) {
    use inkwell::llvm_sys::core::{
        LLVMBuildAdd, LLVMBuildShl, LLVMBuildSub, LLVMConstInt, LLVMConstIntGetSExtValue,
        LLVMConstVector, LLVMCreateBuilderInContext, LLVMDisposeBuilder, LLVMGetAggregateElement,
        LLVMGetModuleContext, LLVMGetOperand, LLVMInstructionEraseFromParent,
        LLVMInt64TypeInContext, LLVMIsAConstant, LLVMIsAConstantInt, LLVMPositionBuilderBefore,
        LLVMReplaceAllUsesWith, LLVMTypeOf, LLVMVectorType,
    };
    use inkwell::values::{AsValueRef, InstructionOpcode};
    if !machine
        .get_triple()
        .as_str()
        .to_bytes()
        .starts_with(b"aarch64")
    {
        return;
    }
    // SAFETY: the module's context outlives this call.
    let pair_of_i64 = unsafe {
        let ctx = LLVMGetModuleContext(module.as_mut_ptr());
        LLVMVectorType(LLVMInt64TypeInContext(ctx), 2)
    };
    let mut products = Vec::new();
    for f in module.get_functions() {
        for block in f.get_basic_blocks() {
            for inst in block.get_instructions() {
                let v = inst.as_value_ref();
                // SAFETY: `v` is a live instruction of this module, and a
                // `mul` has two operands of its own type. A constant
                // `<2 x i64>` answers an element, or null, at lanes 0 and 1;
                // all are LLVM's for the module's lifetime.
                let pair = unsafe {
                    if inst.get_opcode() != InstructionOpcode::Mul
                        || LLVMTypeOf(v) != pair_of_i64
                        || LLVMIsAConstant(LLVMGetOperand(v, 1)).is_null()
                    {
                        continue;
                    }
                    let c = LLVMGetOperand(v, 1);
                    let lane = LLVMGetAggregateElement(c, 0);
                    let splat = !LLVMIsAConstantInt(lane).is_null()
                        & (LLVMGetAggregateElement(c, 1) == lane);
                    splat
                        .then(|| shift_pair(LLVMConstIntGetSExtValue(lane)))
                        .flatten()
                };
                if let Some(pair) = pair {
                    products.push((v, pair));
                }
            }
        }
    }
    // SAFETY: each `v` is a `mul` of this module whose operand 0 is a
    // `<2 x i64>`. The builder is disposed of before returning.
    unsafe {
        let ctx = LLVMGetModuleContext(module.as_mut_ptr());
        let builder = LLVMCreateBuilderInContext(ctx);
        for (v, (high, low, add)) in products {
            LLVMPositionBuilderBefore(builder, v);
            let x = LLVMGetOperand(v, 0);
            let shifted = |by: u32| {
                if by == 0 {
                    return x;
                }
                let lane = LLVMConstInt(LLVMInt64TypeInContext(ctx), u64::from(by), 0);
                let by = LLVMConstVector([lane, lane].as_mut_ptr(), 2);
                LLVMBuildShl(builder, x, by, c"".as_ptr())
            };
            let (high, low) = (shifted(high), shifted(low));
            let product = if add {
                LLVMBuildAdd(builder, high, low, c"".as_ptr())
            } else {
                LLVMBuildSub(builder, high, low, c"".as_ptr())
            };
            LLVMReplaceAllUsesWith(v, product);
            LLVMInstructionEraseFromParent(v);
        }
        LLVMDisposeBuilder(builder);
    }
}

/// `c` above 2 as `2^a + 2^b` (`add`) or `2^a - 2^b`, `a > b`: `(a, b, add)`,
/// or `None` for any other `c`.
fn shift_pair(c: i64) -> Option<(u32, u32, bool)> {
    let c = u64::try_from(c).ok().filter(|c| *c > 2)?;
    // `c` is at most `i64::MAX`, so adding its lowest bit can't wrap.
    let bit = c & c.wrapping_neg();
    let low = bit.trailing_zeros();
    let rest = c ^ bit;
    if rest.is_power_of_two() {
        return Some((rest.trailing_zeros(), low, true));
    }
    let whole = c.wrapping_add(bit);
    whole
        .is_power_of_two()
        .then(|| (whole.trailing_zeros(), low, false))
}

/// On aarch64, a checked square `x * x` asks whether `|x|` is above the
/// largest square root in the type, not what the multiply's high half is.
///
/// The two answer alike: `|x| <= 3037000499` exactly when `x * x` fits an
/// `i64`, and `abs` of the minimum stays the minimum, which is above the bound
/// read unsigned. The high half is an `smulh` and a compare there, beside the
/// `mul`. The bound is one compare, and it tells the pipeline the range of
/// `x`: a loop that steps `x` by a constant after it loses that step's check
/// too. In `kernel/primes`, `d * d > n` with `d + 2` after it, the inner loop
/// went from 11 instructions a step to 9.
///
/// Not on x86_64, where `imul` sets the overflow flag itself, so the check is
/// one `jo`, and a compare against a 64-bit constant costs a shift or a
/// `movabs` more.
fn squares_by_magnitude(module: &Module<'_>, machine: &TargetMachine) {
    use inkwell::llvm_sys::core::{
        LLVMBuildCall2, LLVMBuildICmp, LLVMBuildInsertValue, LLVMBuildNSWMul, LLVMConstInt,
        LLVMCreateBuilderInContext, LLVMDisposeBuilder, LLVMGetCalledValue, LLVMGetIntTypeWidth,
        LLVMGetIntrinsicDeclaration, LLVMGetModuleContext, LLVMGetOperand, LLVMGetPoison,
        LLVMGetValueName2, LLVMInstructionEraseFromParent, LLVMInt1TypeInContext,
        LLVMIntrinsicGetType, LLVMIsACallInst, LLVMLookupIntrinsicID, LLVMPositionBuilderBefore,
        LLVMReplaceAllUsesWith, LLVMTypeOf,
    };
    use inkwell::llvm_sys::LLVMIntPredicate;
    use inkwell::values::AsValueRef;
    if !machine
        .get_triple()
        .as_str()
        .to_bytes()
        .starts_with(b"aarch64")
    {
        return;
    }
    let mut squares = Vec::new();
    for f in module.get_functions() {
        for block in f.get_basic_blocks() {
            for inst in block.get_instructions() {
                let v = inst.as_value_ref();
                // SAFETY: `v` is a live instruction of this module. A call to
                // `llvm.smul.with.overflow` has two arguments, operands 0
                // and 1; every pointer read is LLVM's for the module's
                // lifetime.
                let square = unsafe {
                    !LLVMIsACallInst(v).is_null()
                        && {
                            let mut len = 0;
                            let name = LLVMGetValueName2(LLVMGetCalledValue(v), &mut len);
                            std::slice::from_raw_parts(name.cast::<u8>(), len)
                                .starts_with(b"llvm.smul.with.overflow.")
                        }
                        && LLVMGetOperand(v, 0) == LLVMGetOperand(v, 1)
                };
                if square {
                    squares.push(v);
                }
            }
        }
    }
    // SAFETY: each `v` is a call to `llvm.smul.with.overflow.iN` of this
    // module, whose operand 0 is an integer and whose type is `{iN, i1}`. The
    // builder is disposed of before returning.
    unsafe {
        let ctx = LLVMGetModuleContext(module.as_mut_ptr());
        let builder = LLVMCreateBuilderInContext(ctx);
        let abs = LLVMLookupIntrinsicID(c"llvm.abs".as_ptr(), 8);
        for v in squares {
            LLVMPositionBuilderBefore(builder, v);
            let x = LLVMGetOperand(v, 0);
            let mut ty = LLVMTypeOf(x);
            let width = LLVMGetIntTypeWidth(ty);
            // The largest `iN` is `i128::MAX` shifted right by `128 - N`, and
            // its root fits 64 bits for every `N` up to 128.
            let largest = i128::MAX.wrapping_shr(128u32.wrapping_sub(width));
            let root = u64::try_from(largest.isqrt()).unwrap_or(u64::MAX);
            let product = LLVMBuildNSWMul(builder, x, x, c"sq.v".as_ptr());
            let declared = LLVMGetIntrinsicDeclaration(module.as_mut_ptr(), abs, &mut ty, 1);
            let fn_ty = LLVMIntrinsicGetType(ctx, abs, &mut ty, 1);
            let mut args = [x, LLVMConstInt(LLVMInt1TypeInContext(ctx), 0, 0)];
            let magnitude = LLVMBuildCall2(
                builder,
                fn_ty,
                declared,
                args.as_mut_ptr(),
                2,
                c"sq.abs".as_ptr(),
            );
            let over = LLVMBuildICmp(
                builder,
                LLVMIntPredicate::LLVMIntUGT,
                magnitude,
                LLVMConstInt(ty, root, 0),
                c"sq.f".as_ptr(),
            );
            let pair = LLVMGetPoison(LLVMTypeOf(v));
            let pair = LLVMBuildInsertValue(builder, pair, product, 0, c"sq".as_ptr());
            let pair = LLVMBuildInsertValue(builder, pair, over, 1, c"sq".as_ptr());
            LLVMReplaceAllUsesWith(v, pair);
            LLVMInstructionEraseFromParent(v);
        }
        LLVMDisposeBuilder(builder);
    }
}

/// What codegen's loop strength reduction is not to see, after the pipeline.
/// Each change costs no instruction.
///
/// **A checked step the optimizer kept stays one register in its loop.** The
/// pipeline has already turned every `llvm.*.with.overflow` it could prove
/// safe into a plain `add nsw`, so a step still checked here is one that can
/// overflow. Loop strength reduction then sees the checked `steps + 1` as an
/// induction variable and rewrites the loop around a fresh counter of its
/// own. The checked sum stays alive beside it for its overflow bit and for
/// the value after the loop, so each step costs an `adds` for the check and
/// an `add` for the new counter: 6 instructions a step down a chain where 5
/// do. A `freeze` of the sum hides it from that rewrite. The sum of a checked
/// operation is never poison, since it wraps, so the `freeze` changes no
/// value. Only sums that feed a `phi` are frozen, the ones a loop can carry.
///
/// **A division by a constant stays where it was written.** Scalar evolution
/// reads `i % 13` of a loop's counter `i` as an expression of the counter, and
/// the rewrite computes such an expression in the loop's header, on every
/// step, rather than in the arm of a `match` that asked for it. On x86_64 that
/// moved all five remainders of `run/match` into the header: 24% more
/// instructions. So a division or remainder by a constant of a loop's counter
/// ([`counter_based`]) divides `freeze (add x, 0)` instead, which scalar
/// evolution can't see through. A `freeze` of `x` alone isn't enough:
/// codegen's `canon-freeze` moves a freeze of a counter to the counter's
/// start. Instruction selection folds the `add`.
///
/// **A check's compare stays on the counter.** A compare of a counter against
/// a constant that branches to an abort, a block ending `unreachable`, gets
/// the same `freeze (add x, 0)`. The rewrite
/// otherwise compares a counter of its own, one `add` more a step: the
/// magnitude test of `d` in `kernel/primes` ([`squares_by_magnitude`]) cost
/// 10 instructions a step against 9.
fn hide_from_strength_reduction(module: &Module<'_>) {
    use inkwell::llvm_sys::core::{
        LLVMBuildAdd, LLVMBuildFreeze, LLVMConstNull, LLVMCreateBuilderInContext,
        LLVMDisposeBuilder, LLVMGetBasicBlockTerminator, LLVMGetCalledValue, LLVMGetCondition,
        LLVMGetFirstUse, LLVMGetModuleContext, LLVMGetNextInstruction, LLVMGetNextUse,
        LLVMGetOperand, LLVMGetSuccessor, LLVMGetUser, LLVMGetValueName2, LLVMIsACallInst,
        LLVMIsAConstantInt, LLVMIsAICmpInst, LLVMIsAPHINode, LLVMIsAUnreachableInst,
        LLVMIsConditional, LLVMPositionBuilderBefore, LLVMReplaceAllUsesWith, LLVMSetOperand,
        LLVMTypeOf,
    };
    use inkwell::values::{AsValueRef, InstructionOpcode};
    let mut sums = Vec::new();
    let mut hidden = Vec::new();
    for f in module.get_functions() {
        for block in f.get_basic_blocks() {
            for inst in block.get_instructions() {
                let v = inst.as_value_ref();
                match inst.get_opcode() {
                    InstructionOpcode::UDiv
                    | InstructionOpcode::URem
                    | InstructionOpcode::SDiv
                    | InstructionOpcode::SRem => {
                        // SAFETY: a division has two operands, and both are
                        // values LLVM owns for the module's lifetime.
                        let counted = unsafe {
                            !LLVMIsAConstantInt(LLVMGetOperand(v, 1)).is_null()
                                && counter_based(LLVMGetOperand(v, 0))
                        };
                        if counted {
                            hidden.push(v);
                        }
                    }
                    InstructionOpcode::Br => {
                        // SAFETY: `v` is a live branch of this module. A
                        // conditional one has a condition, a compare has two
                        // operands, and every block has a terminator once the
                        // pipeline has run; all are LLVM's for the module's
                        // lifetime.
                        let guard = unsafe {
                            LLVMIsConditional(v) != 0 && {
                                let cmp = LLVMGetCondition(v);
                                !LLVMIsAICmpInst(cmp).is_null()
                                    && !LLVMIsAConstantInt(LLVMGetOperand(cmp, 1)).is_null()
                                    && counter_based(LLVMGetOperand(cmp, 0))
                                    && (0..2).any(|i| {
                                        let end =
                                            LLVMGetBasicBlockTerminator(LLVMGetSuccessor(v, i));
                                        !LLVMIsAUnreachableInst(end).is_null()
                                    })
                            }
                        };
                        if guard {
                            // SAFETY: as above.
                            hidden.push(unsafe { LLVMGetCondition(v) });
                        }
                    }
                    InstructionOpcode::ExtractValue if inst.get_indices() == [0] => {
                        // SAFETY: `v` is a live extractvalue of this module,
                        // so it has an operand 0, and every pointer read below
                        // is one LLVM owns for the module's lifetime.
                        let (checked, carried) = unsafe {
                            let call = LLVMIsACallInst(LLVMGetOperand(v, 0));
                            let checked = !call.is_null() && {
                                let mut len = 0;
                                let name = LLVMGetValueName2(LLVMGetCalledValue(call), &mut len);
                                let name = std::slice::from_raw_parts(name.cast::<u8>(), len);
                                name.starts_with(b"llvm.")
                                    && name.windows(14).any(|w| w == b".with.overflow")
                            };
                            let mut carried = false;
                            let mut u = LLVMGetFirstUse(v);
                            while !u.is_null() && !carried {
                                carried = !LLVMIsAPHINode(LLVMGetUser(u)).is_null();
                                u = LLVMGetNextUse(u);
                            }
                            (checked, carried)
                        };
                        if checked && carried {
                            sums.push(v);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if sums.is_empty() && hidden.is_empty() {
        return;
    }
    hidden.sort_unstable();
    hidden.dedup();
    // SAFETY: each `v` is an instruction of this module. A sum has a next
    // instruction (a block ends in a terminator, never an extractvalue), a
    // division or a compare of a counter has an integer operand 0, and the
    // builder is disposed of before returning.
    unsafe {
        let builder = LLVMCreateBuilderInContext(LLVMGetModuleContext(module.as_mut_ptr()));
        for v in sums {
            LLVMPositionBuilderBefore(builder, LLVMGetNextInstruction(v));
            let frozen = LLVMBuildFreeze(builder, v, c"".as_ptr());
            LLVMReplaceAllUsesWith(v, frozen);
            LLVMSetOperand(frozen, 0, v);
        }
        for v in hidden {
            LLVMPositionBuilderBefore(builder, v);
            let x = LLVMGetOperand(v, 0);
            let copy = LLVMBuildAdd(builder, x, LLVMConstNull(LLVMTypeOf(x)), c"".as_ptr());
            let frozen = LLVMBuildFreeze(builder, copy, c"".as_ptr());
            LLVMSetOperand(v, 0, frozen);
        }
        LLVMDisposeBuilder(builder);
    }
}

/// Whether `x` is a loop's counter, or the counter with a constant applied:
/// a `phi` one of its own incoming values steps, `i = phi [0, i + 1]`, which
/// scalar evolution reads as a recurrence. The pipeline has put the counter
/// first and the constant second. A quotient of anything else, such as a
/// loop's bound, keeps what scalar evolution knows of it.
///
/// # Safety
///
/// `x` is a live value of a module.
unsafe fn counter_based(x: LLVMValueRef) -> bool {
    use inkwell::llvm_sys::core::{
        LLVMCountIncoming, LLVMGetIncomingValue, LLVMGetOperand, LLVMIsABinaryOperator,
        LLVMIsAConstantInt, LLVMIsAPHINode,
    };
    // SAFETY: the caller promises `x`; each operand and incoming value read
    // is one LLVM owns for the module's lifetime.
    unsafe {
        let counter = |phi: LLVMValueRef| {
            !LLVMIsAPHINode(phi).is_null()
                && (0..LLVMCountIncoming(phi)).any(|i| {
                    let step = LLVMGetIncomingValue(phi, i);
                    !LLVMIsABinaryOperator(step).is_null() && LLVMGetOperand(step, 0) == phi
                })
        };
        counter(x)
            || (!LLVMIsABinaryOperator(x).is_null()
                && counter(LLVMGetOperand(x, 0))
                && !LLVMIsAConstantInt(LLVMGetOperand(x, 1)).is_null())
    }
}

/// One optimized module as an object file.
pub fn object(module: &Module<'_>, machine: &TargetMachine) -> Result<Vec<u8>, String> {
    machine
        .write_to_memory_buffer(module, FileType::Object)
        .map(|buffer| buffer.as_slice().to_vec())
        .map_err(|e| format!("LLVM could not emit an object file: {e}"))
}
