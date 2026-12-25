//! One codegen unit, as an LLVM module.
//!
//! Direct SSA, and no `alloca` for a value that fits in
//! registers. Block parameters become phis mechanically ([`Function::phis`]);
//! an aggregate is built with `insertvalue` and taken apart with
//! `extractvalue`, both register operations; and nothing here emits a slot for
//! a local, a parameter, a temporary, a match binding or a loop variable of
//! that size.
//!
//! The `alloca`s in the backend are each a genuine aggregate in
//! memory whose fields are accessed by `getelementptr`:
//!
//!  * the two out-parameter buffers `buri_rt_i128_divmod` writes through
//!    ([`Function::divmod_buffers`]), because the runtime's C ABI takes
//!    out-pointers (`cli/runtime/lib.rs` §2 rule 2) and a pointer needs
//!    something to point at;
//!  * the same shape, generalized, for every runtime entry whose result is an
//!    aggregate or a sum and for every generic argument that has to be spilled
//!    ([`Unit::scratch`], §2 rules 2, 3 and 4). Each is one entry-block
//!    `alloca` whose loads are in the same basic block as the call that filled
//!    it, so SROA takes them back to registers wherever the callee did not
//!    escape the pointer;
//!  * a value wider than `repr::WIDEST_IN_REGISTERS`, which is held in memory
//!    end to end ([`Unit::value_buffer`]): its SSA value is the buffer's
//!    address, a call passes it and returns through `sret`, a move is one
//!    `memcpy`, and a block parameter has a buffer of its own that each edge
//!    copies into ([`Unit::edge_copies`]). Moved a slot at a time, such a value
//!    is a run of loads and stores `llc`'s schedulers are quadratic in;
//!  * nothing else. An escape-analysed stack aggregate is not emitted,
//!    because `middle::rc` does not compute the escape analysis yet — every
//!    aggregate that needs memory is a heap block from `buri_rt_alloc`, which
//!    is the conservative direction.
//!
//! # Closures, and the environment block
//!
//! A closure is `{ code, env }`, and this keeps that with the two
//! additions the flattened calling convention forces, which every native
//! backend here shares so that one artifact's closures have one shape whichever
//! built them:
//!
//!  * **`code` is always a thunk.** A closure's callee cannot be the lifted
//!    lambda itself, because `middle::closures` gives the lambda its captures
//!    as an aggregate *first parameter* and an aggregate parameter is its
//!    **leaves** — which a call site holding only a pointer cannot
//!    produce. So `code` points at a generated function that takes the
//!    environment as a pointer, loads those leaves out of it, and forwards. The
//!    same shape covers a capture-free lambda, which `middle::closures` has
//!    already turned into a plain `FuncRef`: it still gets a thunk, because which
//!    of the two a closure value holds is a run-time fact.
//!  * **The environment block leads with its own drop glue.** `Ty::Fn` records
//!    what a function takes and answers and not what it captured, so a `decref`
//!    of a closure has no type from which to derive the function that releases
//!    the environment's contents. The block holds that function pointer in its
//!    first word and the environment record at [`ENV_FIELDS`], and one
//!    universal glue reads it. Eight bytes per closure, against a closure that
//!    could not be freed.
//!
//! # Blocks are emitted in reverse postorder
//!
//! Not in `blocks` order. Dominance says a value's defining block dominates
//! every use, and a dominator precedes its dominatee in reverse postorder — so
//! RPO is the order in which "the operand is already an LLVM value" is a
//! theorem rather than an observation about what `lower` happened to emit.
//! Phis are exempt by construction: every one is created empty before any body
//! is filled, and the incoming values are added last.

use inkwell::basic_block::BasicBlock;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType, IntType};
use inkwell::values::{
    BasicMetadataValueEnum, BasicValue, BasicValueEnum, FloatValue, FunctionValue,
    InstructionValue, IntValue, PointerValue,
};
use inkwell::{FloatPredicate, IntPredicate};

use super::deferred;
use super::late;
use super::lent;
use super::owned;
use super::reserve;
use super::route::{self, Route};
use super::steps;
use super::versioned;
use crate::compiler::backend::intrinsic_keys::{
    char_of, checked_kind, conversion_target, json_arm, native_body, prim_trait_op, CheckedKind,
    JsonArm, Leaf, Num,
};
use crate::compiler::backend::runtime_native;
use crate::compiler::backend::task_thread;
use crate::compiler::middle::ir;
use crate::compiler::middle::layout::{
    self, EnumLayout, EnumRepr, Layouts, Repr as LayoutRepr, Scalar, CAP_MASK, CAP_SETTLED_FLAG,
    CAP_SHARED_FLAG, HEADER_BYTES, HEADER_CAP_OFFSET, HEADER_RC_OFFSET, IMMORTAL, STR_ASCII_FLAG,
    STR_LEN_MASK,
};
use crate::compiler::middle::rc::{self, Counted as _};
use crate::compiler::semantics::builtins::conversion_is_exact;
use crate::compiler::semantics::layered::{Dense, DenseId, Mint};
use crate::compiler::semantics::types::{
    self as types, FieldId, FuncIdx, IntPrim, Prim, Tables, Ty, VariantId,
};
use crate::diagnostics::Invariant;
use crate::hash::{Map, Set};

use super::attrs::{self, Observed};
use super::build::{self, Align, At};
use super::repr::{self, Reprs, Slot, SlotTy};
use crate::compiler::backend::counts::{Counted, Field, Glue, Op, Site};
use crate::compiler::backend::runtime_table as runtime;

/// A heap payload is 16-byte aligned, because the header is 16 bytes and sits
/// immediately before it. This is the number `align` on a
/// pointer parameter and on a pointer return reports.
const HEAP_ALIGN: u32 = 16;

/// The environment record starts one word into its block; the word before it is
/// the block's own drop glue. See this file's header, "Closures".
const ENV_FIELDS: u32 = 16;

/// Where a closure environment block's **copy** function sits, beside the
/// release function in the word before it.
///
/// `stencil/glue.rs`'s `ENV_COPY_WORD` is the same offset, and the two must
/// agree because they write the same block.
const ENV_COPY_WORD: u32 = 8;

/// The widest element, in words, whose all-zero test
/// ([`Unit::unless_spare`]) is one load and `or` per word; a wider one is tested
/// in a loop. The same bound as the frame-threaded backend's.
const SPARE_WORDS_UNROLLED: u32 = 512;

/// The most bytes an insert or a remove shifts in line rather than through
/// libc's `memmove`: the tail of a short list, as a rotation shifts. Eight
/// chunks of 16 bytes, which a 64-bit target holds in vector registers.
const SHIFTED_INLINE: u64 = 128;

/// The most elements a strictly non-escaping `MakeArray` may hold to live on
/// the stack rather than the heap.
const STACK_ARRAY_MAX_ELEMS: usize = 8;

/// The widest payload, in bytes, a stack-allocated `MakeArray` may have.
const STACK_ARRAY_MAX_BYTES: u64 = 64;

/// Whether `program` can ever populate `cli/runtime/scalars.rs`'s index table
/// (`buri_rt_str_indexed`). Only `str.charAt`, `str.slice` and `str.indexOf`
/// build a scalar index; when a program names none of them, open-coded
/// `str.concat` can skip the atomic global load and cold `buri_rt_str_written`
/// check.
pub(super) fn has_scalar_index(program: &ir::Program) -> bool {
    program
        .runtimes
        .iter()
        .chain(program.intrinsics.iter())
        .any(|k| matches!(&**k, "str.charAt" | "str.slice" | "str.indexOf"))
}

/// One module under construction.
pub struct Unit<'ctx, 'a> {
    ctx: &'ctx Context,
    pub module: Module<'ctx>,
    /// The one builder, owned by the caller so that an [`At`] can outlive a
    /// borrow of the unit.
    builder: &'ctx Builder<'ctx>,
    program: &'a ir::Program,
    /// What each intrinsic key the program names is emitted as.
    routes: &'a route::Routes<'a>,
    /// The checker's tables, kept beside [`Reprs`] rather than reached through
    /// it: a structural operation and a `derivePrim*` intrinsic both arrive
    /// carrying a type and nothing else, and `Tables::as_prim` is the only way
    /// to ask which primitive that type is.
    tables: &'a Tables,
    reprs: Reprs<'a>,
    /// What emission will find in each function, computed once for the whole
    /// program — see [`observe`].
    ///
    /// Borrowed rather than owned, because "once for the whole program" is what
    /// it has to be: it is a fixpoint over every body, and computing it inside
    /// each unit made the emission quadratic.
    observed: &'a Dense<FuncIdx, Observed>,
    /// Whether this program can run Buri code on two threads at once
    /// (`runtime::shares_counts`), so every count's fork reads
    /// `buri_rt_shared_mask` — see [`Unit::shared_mask`].
    shares: bool,
    /// Whether this program can ever populate `buri_rt_str_indexed`
    /// ([`has_scalar_index`]), so open-coded `str.concat` must check it before
    /// writing in place.
    has_scalar_index: bool,
    /// The LLVM function for each `FuncIdx`, declared lazily: a unit declares
    /// only what it calls, so a module is not the whole program's symbol table.
    ///
    /// Keyed rather than indexed for the same reason the table is lazy: a slot
    /// per function in the program is an allocation and a memset per unit for a
    /// row that holds the unit's own functions and its handful of imports.
    funcs: Map<FuncIdx, FunctionValue<'ctx>>,
    /// `buri_rt_*` declarations, by symbol.
    runtime: Map<String, FunctionValue<'ctx>>,
    /// Interned string literal bodies, so `"hello"` twice is one global.
    literals: Map<Vec<u8>, PointerValue<'ctx>>,
    /// The generated helpers, by what they are generated *for*. One function
    /// per key per unit: every one of them is reachable through a function
    /// pointer, so a fresh copy per call site would be `n` copies of the same
    /// three instructions and `n` symbols for the linker to keep.
    ///
    /// A helper is inserted here **before** its body is built, which is what
    /// makes the walk over a recursive type terminate: `Release` for a `Tree`
    /// asks for `Release` for a `Tree`, and the second ask finds the first.
    thunks: Map<(u32, Option<ir::RecTy>), FunctionValue<'ctx>>,
    /// [`Unit::made_glue`]'s functions, by type, `op` and kind.
    glues: Map<(Ty, Op, GlueKind), FunctionValue<'ctx>>,
    /// The C-ABI entry thunks of [`Job::Entry`], one per step signature.
    entries: Map<(Vec<Ty>, Ty, Option<usize>, bool), FunctionValue<'ctx>>,
    /// The C-ABI equality thunks of [`Job::Equal`], one per cell type.
    equals: Map<Ty, FunctionValue<'ctx>>,
    /// The slow paths of [`Job::Splice`], by element type, the entry key
    /// or past-in-place symbol they call, and whether they are rare
    /// ([`Slow::Rare`]).
    splices: Map<(&'static str, Ty, bool), FunctionValue<'ctx>>,
    /// [`Unit::env_glue`]'s release, and its copy.
    env_release: Option<FunctionValue<'ctx>>,
    env_copy: Option<FunctionValue<'ctx>>,
    /// Which module's object holds the glue this unit defines.
    glue_home: GlueHome,
    /// The glue this unit asked for, each once, in the order it first did.
    asked: Vec<GlueAsk>,
    /// [`GlueHome::Elsewhere`]'s glue with a body, which
    /// [`Unit::keep_inlinable_glue`] keeps or declares.
    inlinable: Vec<FunctionValue<'ctx>>,
    /// Helper bodies still to be built. Drained by [`Unit::finish`] rather than
    /// built where they are asked for, because a helper is asked for in the
    /// middle of another function's body and the builder is positioned there.
    pending: Vec<Job<'ctx>>,
    /// Intrinsics a function value names, still to be given a body
    /// ([`Unit::runtime_body`]). Drained beside `pending`, for its reason.
    bodies: Vec<(FunctionValue<'ctx>, FuncIdx)>,
    helpers: usize,
    /// The classifier `middle::rc` decided its own operations with — see
    /// [`Unit::rc_counted`].
    rc: std::rc::Rc<std::cell::RefCell<rc::Syntactic>>,
    /// The boxes the function being defined frees and may build into again.
    reuse: Option<Reuse<'ctx>>,
    /// A glue body is being defined: a block that dies in it goes through
    /// `buri_rt_drop` ([`Unit::decref_pointer`]).
    in_glue: bool,
    /// [`late::tails`] over the same program.
    tails: &'a Dense<FuncIdx, bool>,
    /// The block being defined is late ([`late`]): a block with glue that
    /// dies in it goes through `buri_rt_drop_late`.
    late_block: bool,
    /// The unit whose own functions are being defined: only their bodies are
    /// read for [`Unit::callee_facts`], since the unit's key carries no
    /// other.
    defining: Option<u32>,
    /// Each function's body as versioning and deferral leave it.
    prepared: Map<FuncIdx, std::rc::Rc<Prepared>>,
    /// [`Unit::callee_facts`], by function.
    facts: Map<FuncIdx, CalleeFacts>,
    /// The copies of functions that skip taking a parameter over
    /// ([`Unit::held_variant`]), by function and parameter.
    held: Map<(FuncIdx, Variant), FunctionValue<'ctx>>,
    /// Those still to be defined, drained by [`Unit::finish`].
    held_bodies: Vec<(FunctionValue<'ctx>, FuncIdx, Variant)>,
    /// [`lent::find`], by function and parameter.
    lendable: Map<(FuncIdx, usize), Option<std::rc::Rc<Set<ir::ValueId>>>>,
}

/// A private copy of a function whose every caller hands one parameter, by
/// position, a certain way.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Variant {
    /// A list held once ([`Unit::held_variant`]).
    Held(usize),
    /// A value the caller keeps its own count of ([`lent`]).
    Lent(usize),
}

/// A function's body as [`versioned`] and [`deferred`] rewrite it.
struct Prepared {
    versioned: Option<versioned::Versioned>,
    deferred: Option<ir::Code>,
}

impl Prepared {
    fn code<'c>(&'c self, original: &'c ir::Code) -> &'c ir::Code {
        (self.deferred.as_ref())
            .or(self.versioned.as_ref().map(|v| &v.code))
            .unwrap_or(original)
    }
}

/// What a caller may know of a function this unit defines ([`owned::find`]).
#[derive(Clone, Copy)]
struct CalleeFacts {
    /// The parameter the function takes over on its way in, testing its
    /// count, where it takes one over.
    taken: Option<usize>,
    /// Every return answers a list held once.
    answers: bool,
    /// Every return answers a list held once where the caller hands
    /// [`CalleeFacts::taken`] a list held once.
    keeps: bool,
}

/// One function's spare box blocks, by size.
///
/// An [`ir::Inst::Unbox`] that finds its box unique keeps the block in the
/// slot for its size rather than freeing it, and the next box of that size
/// the function builds takes it rather than allocating: a node rebuilt in
/// the arm that took it apart costs no allocation. A block is kept only
/// while its count is 1 and its flags are clear, so its header is already
/// what a new block's is. Whatever a slot still holds is freed at the
/// return. A size has a slot for each `Unbox` of it, up to [`SPARES`], so
/// a node that took two children apart rebuilds both; `mem2reg` turns the
/// slots into registers, and a unique box with every slot full is freed.
struct Reuse<'ctx> {
    func: FunctionValue<'ctx>,
    /// The sizes some `Unbox` in the function frees, and how many slots each
    /// gets.
    sizes: Vec<(u32, usize)>,
    /// The slots built so far, in the entry block.
    slots: Vec<(u32, Vec<PointerValue<'ctx>>)>,
}

/// The most spare blocks [`Reuse`] keeps of one size.
const SPARES: usize = 4;

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// `observed` is [`observe`] over the same program, and
    /// `cycles` is [`layout::Cycles`] over the same tables. Both are taken once
    /// for the whole emission and handed to every unit, and so is `rc`, the
    /// classifier `middle::rc` ran with.
    #[allow(
        clippy::too_many_arguments,
        reason = "each is a whole-emission fact taken once and shared by every unit"
    )]
    pub fn new(
        ctx: &'ctx Context,
        builder: &'ctx Builder<'ctx>,
        program: &'a ir::Program,
        routes: &'a route::Routes<'a>,
        tables: &'a Tables,
        name: &str,
        observed: &'a Dense<FuncIdx, Observed>,
        tails: &'a Dense<FuncIdx, bool>,
        shares: bool,
        has_scalar_index: bool,
        cycles: std::sync::Arc<layout::Cycles>,
        rc: std::rc::Rc<std::cell::RefCell<rc::Syntactic>>,
    ) -> Unit<'ctx, 'a> {
        Unit {
            ctx,
            module: ctx.create_module(name),
            builder,
            program,
            routes,
            tables,
            reprs: Reprs::new(tables, cycles),
            observed,
            shares,
            has_scalar_index,
            funcs: Map::default(),
            runtime: Map::default(),
            literals: Map::default(),
            thunks: Map::default(),
            glues: Map::default(),
            entries: Map::default(),
            equals: Map::default(),
            splices: Map::default(),
            env_release: None,
            env_copy: None,
            glue_home: GlueHome::Elsewhere,
            asked: Vec::new(),
            inlinable: Vec::new(),
            pending: Vec::new(),
            bodies: Vec::new(),
            helpers: 0,
            rc,
            reuse: None,
            in_glue: false,
            tails,
            late_block: false,
            defining: None,
            prepared: Map::default(),
            facts: Map::default(),
            held: Map::default(),
            held_bodies: Vec::new(),
            lendable: Map::default(),
        }
    }

    /// Whether **rc** counts a type — not whether the layout table does.
    ///
    /// The two are different questions and the difference is a leak. `rc` runs
    /// on the program's own descriptors and bodies, so a `Str` is `Yes` only
    /// where some body writes a string literal, a template, or a primitive
    /// operation that names the type; everywhere else it is `Unknown`, which rc
    /// reads as "not counted" and for which it emits **nothing** — no `IncRef`
    /// at a call that owns its argument and no drop in the callee. Retaining on
    /// the layout's answer where rc retains on nothing adds one half of a pair
    /// nothing completes, which is one leaked block per element of a
    /// `list.map`. The same mistake in the debug backend of the day leaked 199
    /// of them over a 200-element `[Str]`.
    ///
    /// The **thunk's** release does not ask this at all: `ir::Passing::Borrow`
    /// is set only where rc's classifier answered `Yes` (`middle/rc.rs`'s
    /// `infer_ownership`, whose other arm is `Own` "by convention" for anything
    /// uncounted), so the ownership column already carries rc's answer exactly.
    fn rc_counted(&mut self, ty: &Ty) -> bool {
        matches!(self.rc.borrow_mut().counted(ty), rc::Answer::Yes)
    }

    // -----------------------------------------------------------------------
    // Signatures
    // -----------------------------------------------------------------------

    /// Declares a Buri function, defining nothing.
    ///
    /// `fastcc` on both the function and every call site, set through
    /// [`attrs::set_convention`] so that the two cannot drift — a mismatch
    /// between them is a miscompile LLVM will not diagnose.
    pub fn declare(&mut self, idx: FuncIdx) -> FunctionValue<'ctx> {
        if let Some(f) = self.funcs.get(&idx) {
            return *f;
        }
        let func = self.func(idx);
        // An intrinsic is not a Buri function at all: the backend declares the
        // runtime import and defines nothing, so a call
        // to one is rewritten at the call site. A function value has no call
        // site, so a closure over one calls a body made of that rewrite.
        if func.runtime().is_some() {
            return self.runtime_body(idx, func);
        }
        let sig = self.machine_of(&func.sig);
        let ty = self.machine_type(&sig, 0);
        let f = self.module.add_function(&func.symbol, ty, None);
        attrs::set_convention(f, attrs::FAST);
        // The attributes a *declaration* carries are the ones a caller reasons
        // with, and they must be the same ones the definition carries — a
        // declaration in unit B claiming `memory(none)` for a function unit A
        // defined as allocating is a miscompile the linker will not notice.
        // [`observe`] is a whole-program answer for exactly that reason.
        let observed = *self.observed.get(idx);
        attrs::decorate(self.ctx, f, &func.facts, observed, &sig, HEAP_ALIGN);
        self.funcs.insert(idx, f);
        f
    }

    /// A function of this unit's own whose one call is intrinsic `idx`, for a
    /// closure over the intrinsic to call. Defined by [`Unit::finish`].
    fn runtime_body(&mut self, idx: FuncIdx, func: &ir::Func) -> FunctionValue<'ctx> {
        let sig = self.machine_of(&func.sig);
        let ty = self.machine_type(&sig, 0);
        let f = self
            .module
            .add_function(&func.symbol, ty, Some(Linkage::Private));
        attrs::set_convention(f, attrs::FAST);
        let observed = *self.observed.get(idx);
        attrs::decorate(self.ctx, f, &func.facts, observed, &sig, HEAP_ALIGN);
        self.funcs.insert(idx, f);
        self.bodies.push((f, idx));
        f
    }

    /// [`Unit::runtime_body`]'s body: its parameters, handed to the
    /// intrinsic, and the intrinsic's answer returned.
    fn define_runtime_body(&mut self, value: FunctionValue<'ctx>, idx: FuncIdx) {
        let func = self.func(idx);
        let ret = func.sig.ret;
        let mut code = ir::Code::new(&func.sig.params);
        let entry = ir::BlockId::ENTRY;
        let args = code.entry().params.clone();
        let dest = code.value(ret);
        let block = code.get_mut(entry);
        block.insts.push(ir::Inst::Call {
            dest,
            func: idx,
            args,
        });
        block.term = ir::Term::Return(dest);
        self.define_code(idx, func, &code, value, None);
    }

    /// Declares a `buri_rt_*` entry with an explicit C signature.
    ///
    /// `ccc`, always: this is the single place in a Buri artifact where a
    /// platform ABI appears (`cli/runtime/lib.rs` §2). `nounwind` too — the
    /// runtime is Rust compiled with `panic = "abort"`, and it installs a panic
    /// hook that exits rather than unwinding.
    fn declare_rt(
        &mut self,
        symbol: &str,
        params: &[BasicMetadataTypeEnum<'ctx>],
        ret: Option<BasicTypeEnum<'ctx>>,
    ) -> FunctionValue<'ctx> {
        if let Some(f) = self.runtime.get(symbol) {
            return *f;
        }
        let ty = match ret {
            Some(t) => t.fn_type(params, false),
            None => self.ctx.void_type().fn_type(params, false),
        };
        let f = self
            .module
            .add_function(symbol, ty, Some(Linkage::External));
        self.platform_abi(f);
        attrs::decorate_rt(self.ctx, f, symbol, params, HEAP_ALIGN);
        self.runtime.insert(symbol.to_string(), f);
        f
    }

    /// Marks a function as carrying the **platform** calling convention:
    /// `ccc`, `nounwind`.
    ///
    /// Extracted from [`Unit::declare_rt`] rather than copied beside it,
    /// because that function's header is the claim *"this is the single place
    /// in a Buri artifact where a platform ABI appears"* and the thread door
    /// ([`Unit::thread_door`]) is the second thing that needs it. Two callers
    /// of one function keep the claim true; two copies of four lines would
    /// have made it false the moment one of them gained an attribute.
    ///
    /// `nounwind` on both sides for the same reason: the runtime is Rust
    /// compiled with `panic = "abort"` and it installs a hook that exits, and
    /// a Buri body has no unwinding of its own to let out.
    fn platform_abi(&self, f: FunctionValue<'ctx>) {
        attrs::set_convention(f, attrs::C);
        f.add_attribute(
            inkwell::attributes::AttributeLoc::Function,
            self.ctx.create_enum_attribute(build::known().nounwind, 0),
        );
    }

    /// A call into the runtime, under the platform convention.
    fn call_c(
        &self,
        b: At<'ctx>,
        f: FunctionValue<'ctx>,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) -> inkwell::values::CallSiteValue<'ctx> {
        let call = b.call(f, args);
        attrs::set_call_convention(call, attrs::C);
        call
    }

    /// A call into the runtime on a path that is rarely taken.
    fn call_cold(
        &self,
        b: At<'ctx>,
        f: FunctionValue<'ctx>,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) {
        let call = self.call_c(b, f, args);
        attrs::cold_call(self.ctx, call);
    }

    /// A call into the runtime that does not come back.
    fn call_noreturn(
        &self,
        b: At<'ctx>,
        f: FunctionValue<'ctx>,
        args: &[BasicMetadataValueEnum<'ctx>],
    ) {
        let call = self.call_c(b, f, args);
        attrs::noreturn_call(self.ctx, call);
    }

    /// `buri_rt_alloc(bytes)`: a fresh block.
    fn alloc(&mut self, b: At<'ctx>, bytes: IntValue<'ctx>, name: &str) -> PointerValue<'ctx> {
        let alloc = self.rt_alloc();
        let call = b.call_answering(alloc, &[bytes.into()], name);
        attrs::set_call_convention(call, attrs::C);
        b.pointer(call)
    }

    fn ptr_ty(&self) -> inkwell::types::PointerType<'ctx> {
        self.ctx.ptr_type(inkwell::AddressSpace::default())
    }

    fn rt_abort(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty().into();
        let n = self.ctx.i64_type().into();
        let f = self.declare_rt(runtime::ABORT, &[p, n], None);
        attrs::mark_noreturn(self.ctx, f);
        f
    }

    fn rt_abort_named(&mut self, symbol: &str) -> FunctionValue<'ctx> {
        let f = self.declare_rt(symbol, &[], None);
        attrs::mark_noreturn(self.ctx, f);
        f
    }

    fn rt_alloc(&mut self) -> FunctionValue<'ctx> {
        let n = self.ctx.i64_type().into();
        let p = self.ptr_ty().as_basic_type_enum();
        self.declare_rt(runtime::ALLOC, &[n], Some(p))
    }

    fn rt_free(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty().into();
        self.declare_rt(runtime::FREE, &[p], None)
    }

    fn rt_drop(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty();
        self.declare_rt(runtime::DROP, &[p.into(), p.into()], None)
    }

    fn rt_drop_late(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty();
        self.declare_rt(runtime::DROP_LATE, &[p.into(), p.into()], None)
    }

    // === G2 begin: the two shared arms =====================================

    fn rt_incref(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty().into();
        self.declare_rt(runtime::INCREF, &[p], None)
    }

    fn rt_decref(&mut self) -> FunctionValue<'ctx> {
        let p = self.ptr_ty();
        self.declare_rt(runtime::DECREF, &[p.into(), p.into()], None)
    }

    // === G2 end ============================================================

    // -----------------------------------------------------------------------
    // Constants
    // -----------------------------------------------------------------------

    /// A private, unnamed-address, constant array of bytes, and a pointer to
    /// it. `unnamed_addr` is what lets the linker merge two literals with the
    /// same bytes across units.
    fn literal(&mut self, bytes: &[u8]) -> PointerValue<'ctx> {
        if let Some(p) = self.literals.get(bytes) {
            return *p;
        }
        let value = self.ctx.const_string(bytes, false);
        let global = self.module.add_global(
            value.get_type(),
            None,
            &format!("buri.str.{}", self.literals.len()),
        );
        global.set_initializer(&value);
        global.set_constant(true);
        global.set_unnamed_addr(true);
        global.set_linkage(Linkage::Private);
        global.set_alignment(1);
        let p = global.as_pointer_value();
        self.literals.insert(bytes.to_vec(), p);
        p
    }

    /// A `Str` literal's register value: `{ base, ptr, len }` with a **null
    /// base**, which is what makes it `IMMORTAL` and touches no allocator
    /// (`ir::Const::Str`).
    fn str_literal(&mut self, b: At<'ctx>, text: &str) -> BasicValueEnum<'ctx> {
        let bytes = text.as_bytes();
        let data = self.literal(bytes);
        let ascii = bytes.iter().all(|b| *b < 0x80);
        let len = (bytes.len() as u64) | if ascii { STR_ASCII_FLAG } else { 0 };
        let values = [
            self.ptr_ty().const_null().into(),
            data.into(),
            self.ctx.i64_type().const_int(len, false).into(),
        ];
        let slots = [
            Slot {
                offset: 0,
                ty: SlotTy::Scalar(Scalar::Ptr),
            },
            Slot {
                offset: 8,
                ty: SlotTy::Scalar(Scalar::Ptr),
            },
            Slot {
                offset: 16,
                ty: SlotTy::Scalar(Scalar::I64),
            },
        ];
        self.assemble(b, &slots, &values)
    }
}

// ---------------------------------------------------------------------------
// One function
// ---------------------------------------------------------------------------

/// The state of one function's emission.
struct Function<'ctx> {
    value: FunctionValue<'ctx>,
    /// The builder, positioned in this function.
    b: At<'ctx>,
    /// One per IR block. Empty for a generated helper, which has no IR.
    blocks: ir::PerBlock<Emitted<'ctx>>,
    /// One entry per `ValueId`. Empty for a generated helper.
    values: ir::PerValue<Option<BasicValueEnum<'ctx>>>,
    /// The block an edge's copies into its target's buffers were emitted in,
    /// by `(block, edge)`: the incoming block for the target's other phis.
    edges: Map<(usize, usize), BasicBlock<'ctx>>,
    /// Where a result held in memory is written, for a function with one.
    sret: Option<PointerValue<'ctx>>,
    /// The entry block, for the in-memory aggregates' `alloca`s.
    entry: BasicBlock<'ctx>,
    divmod: Option<(PointerValue<'ctx>, PointerValue<'ctx>)>,
    observed: Observed,
    /// [`argument_based`], once per body rather than once per `incref`.
    /// Empty for the generated helpers, which carry no attributes at all and
    /// so have nothing to be right or wrong about.
    based: ir::PerValue<bool>,
    /// A tag or a field read out of a value in registers, by the value and
    /// [`Read`]: built once, where the value is defined ([`Unit::read_once`]).
    reads: Map<(usize, Read), BasicValueEnum<'ctx>>,
    /// Where the instruction being emitted was written, while it is a check
    /// whose abort names that place ([`ir::Code::site_place`]).
    site: Option<Box<str>>,
    /// The function's abort blocks, one per runtime entry ([`Unit::abort_when`]).
    aborts: Vec<SharedAbort<'ctx>>,
    /// A list a splice wrote in place, with the flag that says it did, for as
    /// long as nothing since could have taken a count on it ([`keeps_sole`]):
    /// the next splice on it skips the count test.
    sole: Option<(ir::ValueId, IntValue<'ctx>)>,
    /// [`Function::sole`] as it was before the instruction being emitted.
    sole_before: Option<(ir::ValueId, IntValue<'ctx>)>,
    /// The list an open-coded push read, with whether it wrote in place, until
    /// an instruction that can count runs. A drop of it then, in place, writes
    /// nothing: the push left the count at the answer's one, since the drop
    /// was next ([`Function::drops_next`]).
    lent: Option<(ir::ValueId, IntValue<'ctx>)>,
    /// [`Function::lent`] as it was before the instruction being emitted.
    lent_before: Option<(ir::ValueId, IntValue<'ctx>)>,
    /// The value whose `decref` [`Function::lent`] reaches from the
    /// instruction being emitted ([`drops_next`]).
    drops_next: Option<ir::ValueId>,
    /// The lists held once wherever they are named ([`owned::find`]).
    owned: owned::Owned,
    /// Each list an edge takes over on the way into a parameter of
    /// [`owned::Owned::entered`], held once now: by the edge's block, its
    /// position among the block's edges, and the parameter's position.
    owned_args: Map<(usize, usize, usize), BasicValueEnum<'ctx>>,
    /// The count of pushes a loop makes onto the list its entry's jump passes
    /// it ([`reserve::find`]): by the entry block and the list's position, with
    /// the pushes inside the loop that find the block roomy.
    reserves: Map<(usize, usize), (reserve::Count, Vec<ir::ValueId>)>,
    /// The pushes in those loops that find the block held once with room
    /// ([`reserve::Reserve::pushes`]), each with the LLVM count its loop's
    /// entry computed, which says whether the entry set the room aside.
    roomy_pushes: Map<ir::ValueId, IntValue<'ctx>>,
    /// The `unbox`es whose value only goes back into a box ([`Unit::moves`]),
    /// with the box each one read once it is emitted.
    moves: Map<ir::ValueId, Option<PointerValue<'ctx>>>,
    /// The divisions and remainders that can't abort, by their result
    /// ([`versioned::Versioned::divisors`]).
    divisors: Map<ir::ValueId, bool>,
    /// The checked `+ 1`s on an index a test kept below a list's length,
    /// which can't overflow ([`steps::find`]).
    steps: crate::hash::Set<ir::ValueId>,
    /// The values a lent copy borrows ([`lent::find`]): a replace on one
    /// copies without taking its count.
    borrowed: Set<ir::ValueId>,
    /// The parameter the call being emitted lends its callee, where it does.
    lending: Option<usize>,
    /// Small, non-escaping `MakeArray` results of uncounted elements allocated
    /// on the stack ([`Unit::stack_arrays`]). Their `DecRef`s are skipped.
    stack_arrays: Set<ir::ValueId>,
}

/// A block every check of one reason in a function branches to: a call to
/// the runtime's abort, with the place by phi where the checks name one.
#[derive(Clone, Copy)]
struct SharedAbort<'ctx> {
    symbol: &'static str,
    block: BasicBlock<'ctx>,
    phis: Option<(
        inkwell::values::PhiValue<'ctx>,
        inkwell::values::PhiValue<'ctx>,
    )>,
}

/// One IR block's LLVM side.
struct Emitted<'ctx> {
    start: BasicBlock<'ctx>,
    /// The LLVM block the IR block's *terminator* was emitted into, `start`
    /// until then.
    ///
    /// Not always `start`: an instruction that branches — a division's zero
    /// test, a `decref`'s null and count tests, an `exitWith` — leaves the
    /// builder in a block it created, and the terminator lands there. A phi's
    /// incoming edge must name the block control actually came *from*, so this
    /// is what `fill_phis` reads. Naming `start` instead is a "PHI node entries
    /// do not match predecessors" that the verifier catches and that nothing
    /// else would.
    end: std::cell::Cell<BasicBlock<'ctx>>,
    /// The phis for each parameter, so incoming edges can be added last: one
    /// per scalar leaf of its type, in field order (see [`leaves`]). `None`
    /// for a parameter held in memory, which is a buffer and no phi.
    phis: Vec<Option<Vec<inkwell::values::PhiValue<'ctx>>>>,
}

/// **A block parameter of struct type is one phi per scalar leaf**, put back
/// together with `insertvalue` after the block's phis. A phi of a first-class
/// aggregate is opaque to most of `default<O2>`: an `Option` merged out of a
/// `list.get`'s two arms stayed a `{ i8, i64 }` phi, so its tag was
/// materialized and tested with a `select` on every trip of a loop, where the
/// leaf phi of a constant tag folds into the branch that chose it.
fn leaf_types<'ctx>(ty: BasicTypeEnum<'ctx>, out: &mut Vec<BasicTypeEnum<'ctx>>) {
    match ty {
        BasicTypeEnum::StructType(s) => {
            for field in s.get_field_types() {
                leaf_types(field, out);
            }
        }
        other => out.push(other),
    }
}

/// `value`'s scalar leaves, in [`leaf_types`]' order.
fn leaves<'ctx>(b: At<'ctx>, value: BasicValueEnum<'ctx>, out: &mut Vec<BasicValueEnum<'ctx>>) {
    match value {
        BasicValueEnum::StructValue(s) => {
            for i in 0..s.get_type().count_fields() {
                leaves(b, b.extract(s, i, ""), out);
            }
        }
        other => out.push(other),
    }
}

/// A value of type `ty` built back from its leaves, the inverse of [`leaves`].
fn from_leaves<'ctx>(
    b: At<'ctx>,
    ty: BasicTypeEnum<'ctx>,
    leaves: &mut impl Iterator<Item = BasicValueEnum<'ctx>>,
) -> BasicValueEnum<'ctx> {
    match ty {
        BasicTypeEnum::StructType(s) => {
            let mut agg = s.get_poison();
            for (i, field) in s.get_field_types().into_iter().enumerate() {
                let v = from_leaves(b, field, leaves);
                agg = b.insert_field(agg, v, i as u32, "");
            }
            agg.into()
        }
        _ => leaves.next().or_ice("one leaf per scalar field"),
    }
}

impl<'ctx> Function<'ctx> {
    fn block(&self, b: ir::BlockId) -> &Emitted<'ctx> {
        self.blocks.get(b)
    }
}

/// What [`Unit::read_once`] read out of a value, and the value's type.
///
/// The type is part of the key because LLVM uniques constants, so one value
/// can stand for two: `Point { held: (false, 5) }` and its `held` are the same
/// constant, and field 0 of each is a different read.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Read {
    Tag(ir::TypeId),
    Field(ir::TypeId, FieldId),
}

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// Defines one function's body, `code`.
    pub fn define(&mut self, idx: FuncIdx, code: &ir::Code) {
        let func = self.func(idx);
        let value = self.declare(idx);
        value.set_linkage(Linkage::External);
        self.defining = Some(func.unit);
        self.define_code(idx, func, code, value, None);
    }

    /// Defines another unit's function `idx` here as an `available_externally`
    /// copy of its body, `code`, for the inliner
    /// ([`linkage::copyable`](crate::compiler::backend::linkage::copyable)).
    /// Its own unit's object still holds the definition every call that
    /// isn't inlined reaches.
    pub fn define_copy(&mut self, idx: FuncIdx, code: &ir::Code) {
        let func = self.func(idx);
        let value = self.declare(idx);
        self.defining = None;
        self.define_code(idx, func, code, value, None);
        value.set_linkage(Linkage::AvailableExternally);
    }

    /// `func`'s body, `code`, into `value`, as a copy of it whose every
    /// caller hands one parameter the way `variant` says.
    fn define_code(
        &mut self,
        idx: FuncIdx,
        func: &ir::Func,
        code: &ir::Code,
        value: FunctionValue<'ctx>,
        variant: Option<Variant>,
    ) {
        let prepared = self.prepare(idx, func, code);
        let code = prepared.code(code);
        let held = match variant {
            Some(Variant::Held(at)) => Some(at),
            _ => None,
        };
        let borrowed = match variant {
            Some(Variant::Lent(at)) => self.lendable(idx, at),
            _ => None,
        };
        let counted;
        let code = match &borrowed {
            Some(borrowed) => {
                counted = lent::counted(code, borrowed);
                &counted
            }
            None => code,
        };
        let entry = self.ctx.append_basic_block(value, "entry");
        let starts =
            code.map_blocks(|(id, _)| self.ctx.append_basic_block(value, &format!("b{id}")));

        // The entry block's parameters are the function's parameters
        // (`ir::Code`: "nothing branches to it"), so they are bound from the
        // LLVM arguments rather than from phis. Every other block's parameters
        // are phis, created empty here and filled once every predecessor's
        // terminator exists.
        let b = At::end_of(self.builder, entry);
        let reserves = self.reserves(code);
        let mut state = Function {
            value,
            b,
            blocks: ir::PerBlock::default(),
            values: code.per_value(None),
            edges: Map::default(),
            sret: None,
            entry,
            divmod: None,
            observed: Observed::clean(),
            reads: Map::default(),
            site: None,
            aborts: Vec::new(),
            sole: None,
            sole_before: None,
            lent: None,
            lent_before: None,
            drops_next: None,
            owned: self.owned_lists(
                code,
                held.and_then(|at| code.entry().params.get(at).copied()),
                true,
            ),
            owned_args: Map::default(),
            reserves,
            roomy_pushes: Map::default(),
            moves: self.moves(code),
            divisors: (prepared.versioned.as_ref())
                .map(|v| v.divisors.clone())
                .unwrap_or_default(),
            steps: steps::find(code),
            borrowed: borrowed.map(|b| (*b).clone()).unwrap_or_default(),
            lending: None,
            stack_arrays: self.stack_arrays(code),
            based: argument_based(
                code,
                &Boxes::new(self.program, self.tables, self.reprs.layouts()),
            ),
        };

        self.bind_entry_params(&mut state, func, code);
        let mut freed: Vec<u32> = Vec::new();
        let mut built_niche: Set<u32> = Set::default();
        for block in code.blocks() {
            for inst in &block.insts {
                if let ir::Inst::MakeEnum { ty, variant, .. } = inst {
                    if let EnumRepr::PointerNiche {
                        box_variant,
                        payload_size,
                        ..
                    } = self.reprs.of_enum(self.program, *ty).repr
                    {
                        if *variant == box_variant {
                            built_niche.insert(payload_size);
                        }
                    }
                }
            }
        }
        for block in code.blocks() {
            for inst in &block.insts {
                match inst {
                    ir::Inst::Unbox {
                        dest,
                        ty,
                        variant,
                        field,
                        ..
                    } => {
                        if state.moves.contains_key(dest) {
                            continue;
                        }
                        let shape = self.boxed_payload(ty.id(), *variant);
                        freed.extend(shape.get(field.index()).map(|f| f.1));
                    }
                    ir::Inst::DecRef { value } =>
                    {
                        #[expect(
                            clippy::single_match,
                            reason = "middle::rc only emits DecRef on counted aggregate types; match avoids an unreachable scalar branch counter"
                        )]
                        match self.type_of(code.ty_of(*value)) {
                            Some(ty) => {
                                if let LayoutRepr::Enum {
                                    repr: EnumRepr::PointerNiche { payload_size, .. },
                                    ..
                                } = self.reprs.of_ty(&ty).layout.repr
                                {
                                    if built_niche.contains(&payload_size) {
                                        freed.push(payload_size);
                                    }
                                }
                            }
                            None => {}
                        }
                    }
                    _ => {}
                }
            }
        }
        freed.sort_unstable();
        let sizes: Vec<(u32, usize)> = freed
            .chunk_by(|a, b| a == b)
            .filter_map(|run| run.first().map(|s| (*s, run.len().min(SPARES))))
            .collect();
        self.reuse = (!sizes.is_empty()).then(|| Reuse {
            func: value,
            sizes,
            slots: Vec::new(),
        });

        let blocks = code.map_blocks(|(id, block)| {
            let start = *starts.get(id);
            let mut phis = Vec::new();
            if id != ir::BlockId::ENTRY {
                b.to_end(start);
                let mut merged = Vec::new();
                for p in &block.params {
                    // A parameter held in memory is a buffer of its own, which
                    // every edge into the block copies its argument into
                    // ([`Unit::edge_copies`]). Sharing the argument's pointer
                    // instead would let a loop overwrite a buffer the
                    // parameter still names.
                    let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*p));
                    if repr::in_memory(&slots) {
                        let buf = self.value_buffer(b, &slots);
                        self.set(&mut state, *p, buf.into());
                        phis.push(None);
                        continue;
                    }
                    let ty = repr::ir_type(self.ctx, &mut self.reprs, self.program, code.ty_of(*p));
                    let mut types = Vec::new();
                    leaf_types(ty, &mut types);
                    let leaf: Vec<_> = types
                        .into_iter()
                        .map(|t| b.phi(t, &format!("v{p}")))
                        .collect();
                    merged.push((*p, ty, leaf.clone()));
                    phis.push(Some(leaf));
                }
                // Every phi first, then the aggregates built from them.
                for (p, ty, leaf) in merged {
                    let value =
                        from_leaves(b, ty, &mut leaf.iter().map(|phi| phi.as_basic_value()));
                    self.set(&mut state, p, value);
                }
            }
            Emitted {
                start,
                end: std::cell::Cell::new(start),
                phis,
            }
        });
        state.blocks = blocks;

        // The entry `alloca`s go before the jump into b0, which is what makes
        // them eligible for SROA at all.
        b.to_end(entry);
        b.br(state.block(ir::BlockId::ENTRY).start);

        let projections = projections(code);
        let cyclic = self.tails.get(idx).then(|| late::cyclic_blocks(code));
        for id in reverse_postorder(code) {
            let block = code.get(id);
            self.late_block = cyclic.as_ref().and_then(|c| c.get(id.index())) == Some(&false);
            b.to_end(state.block(id).start);
            let (cancelled, unpacks) = self.cancelled_counts(&block.insts, &projections);
            let lends = self.lends(code, &block.insts, &cancelled);
            let drops = drops_next(&block.insts, &cancelled, &lends);
            state.sole = None;
            state.lent = None;
            for (at, (inst, cancelled)) in block.insts.iter().zip(cancelled).enumerate() {
                let held = state.sole.take();
                let lent = state.lent.take();
                if cancelled {
                    self.observe_cancelled(&mut state, code, inst);
                    continue;
                }
                if let Some(unpack) = unpacks.get(&at) {
                    self.decref_pointer_niche_unpack(&mut state, code, unpack.agg, unpack);
                    continue;
                }
                let lending = lends.get(&at).copied();
                if lending == Some(None) {
                    // The `incref` a lent call no longer needs.
                    continue;
                }
                state.lending = lending.flatten();
                state.sole_before = held;
                state.lent_before = lent;
                state.drops_next = drops.get(at).copied().flatten();
                self.inst(&mut state, code, inst);
                state.sole_before = None;
                state.lent_before = None;
                state.lending = None;
                if state.sole.is_none() && keeps_sole(inst) {
                    state.sole = held;
                }
                if state.lent.is_none() && cannot_count(inst) {
                    state.lent = lent;
                }
            }
            state.block(id).end.set(b.block());
            self.terminator(&mut state, code, id.index(), &block.term);
        }
        self.late_block = false;

        self.fill_phis(&mut state, code);
        self.reuse = None;

        // The attributes are rewritten from the same whole-program answer the
        // declaration used, so that a caller in another unit and the definition
        // in this one agree. `state.observed` is what this body actually
        // emitted and is asserted against the table rather than replacing it:
        // a body that found more than the pre-pass predicted is a bug in
        // `observe`, and the safe direction is to widen.
        let sig = self.machine_of(&func.sig);
        let mut observed = *self.observed.get(idx);
        observed.join(state.observed);
        attrs::decorate(self.ctx, value, &func.facts, observed, &sig, HEAP_ALIGN);
        if prepared.versioned.is_some() {
            attrs::hint_inline(self.ctx, value);
        }
    }

    /// `func`'s body, `code`, as versioning and deferral rewrite it, once.
    fn prepare(&mut self, idx: FuncIdx, func: &ir::Func, code: &ir::Code) -> std::rc::Rc<Prepared> {
        if let Some(p) = self.prepared.get(&idx) {
            return std::rc::Rc::clone(p);
        }
        // Only aarch64 defers ([`deferred`]): its copy vectorizes there.
        let arm = (self.module.get_triple().as_str().to_bytes()).starts_with(b"aarch64");
        // A callee's body is read only where the unit's key carries it: in
        // this unit, or copied in (`linkage::copied_into`).
        let callee = |f: FuncIdx| {
            let target = self.program.funcs.get(f);
            match &target.body {
                // A conversion that answers its target type is one
                // instruction that neither aborts nor has an effect.
                ir::Body::Runtime(r) => match *self.routes.bodies.get(r.key) {
                    Route::Numeric(from, op) => match conversion_target(op) {
                        Some(to)
                            if op.starts_with("wrapTo")
                                || conversion_is_exact(from.prim(), to.prim()) =>
                        {
                            deferred::Callee::Pure
                        }
                        _ => deferred::Callee::Other,
                    },
                    _ => deferred::Callee::Other,
                },
                ir::Body::Code(body) if target.unit == func.unit => deferred::Callee::Body(body),
                _ => crate::compiler::backend::linkage::copyable(self.program, target)
                    .map_or(deferred::Callee::Other, deferred::Callee::Body),
            }
        };
        let versioned = versioned::version(code, |inst| self.replaced(inst), &callee);
        let code = versioned.as_ref().map_or(code, |v| &v.code);
        let deferred = arm.then(|| deferred::defer(code, &callee)).flatten();
        let prepared = std::rc::Rc::new(Prepared {
            versioned,
            deferred,
        });
        self.prepared.insert(idx, std::rc::Rc::clone(&prepared));
        prepared
    }

    fn bind_entry_params(&mut self, state: &mut Function<'ctx>, func: &ir::Func, code: &ir::Code) {
        let entry_block = code.entry();
        let sig = self.machine_of(&func.sig);
        let mut args = state.value.get_param_iter();
        if sig.sret.is_some() {
            state.sret = args.next().and_then(|p| p.try_into().ok());
        }
        let mut bound = Vec::with_capacity(entry_block.params.len());
        let mut at = sig.first();
        for p in &entry_block.params {
            let ty = code.ty_of(*p);
            let mut slots = repr::ir_slots(&mut self.reprs, self.program, ty);
            // A value held in memory arrives as its address, which the caller
            // keeps alive and unchanged for the length of the call.
            if repr::in_memory(&slots) {
                slots = vec![repr::ADDRESS];
            }
            // A list's count is never negative: no list holds more elements
            // than an `Int` counts (the runtime aborts first). Saying so is
            // what lets LLVM prove that an index counting up to a length
            // never overflows. A list is always its two slots, the count
            // second.
            if matches!(ty, ir::Type::Agg(ir::Agg::List(_))) {
                attrs::non_negative(self.ctx, state.value, at.saturating_add(1));
            }
            let pieces: Vec<_> = args.by_ref().take(slots.len()).collect();
            at = at.saturating_add(u32::try_from(pieces.len()).unwrap_or(u32::MAX));
            bound.push((*p, self.assemble(state.b, &slots, &pieces)));
        }
        for (p, value) in bound {
            self.set(state, p, value);
        }
    }

    fn fill_phis(&mut self, state: &mut Function<'ctx>, code: &ir::Code) {
        for ((id, block), (_, emitted)) in code.iter().zip(state.blocks.iter()) {
            let i = id.index();
            let end = emitted.end.get();
            for (k, target) in block.term.targets().enumerate() {
                let from = state.edges.get(&(i, k)).copied().unwrap_or(end);
                for (at, (phi, arg)) in state
                    .block(target.block)
                    .phis
                    .iter()
                    .zip(target.args.iter())
                    .enumerate()
                {
                    let Some(phi) = phi else { continue };
                    // Every one of `from`'s edges is a real predecessor of the
                    // target, so every phi in it must get an incoming value from
                    // `from` — a missing entry is the "PHI node entries do not
                    // match predecessors" the verifier rejects. A block argument
                    // whose value never materialised is a **zero-sized** one: a
                    // `()` a unit-returning call produced (`ret` stores nothing
                    // for zero slots), which has no bits and reaches here as
                    // `None`. Its phi is a zero-sized type too, so the edge is
                    // filled with that type's zero rather than dropped — which is
                    // what keeps a `()` merged out of a diverging arm and a
                    // straight-line arm (an `if` whose one side `failWith`s and
                    // whose other is `()`) verifying.
                    let mut values = Vec::with_capacity(phi.len());
                    let owned = state.owned_args.get(&(i, k, at)).copied();
                    match owned.or(*state.values.get(*arg)) {
                        Some(BasicValueEnum::StructValue(agg)) => {
                            state.b.before_terminator(from);
                            leaves(state.b, agg.into(), &mut values);
                        }
                        Some(value) => values.push(value),
                        None => values.extend(
                            phi.iter()
                                .map(|p| p.as_basic_value().get_type().const_zero()),
                        ),
                    }
                    for (phi, value) in phi.iter().zip(values) {
                        phi.add_incoming(&[(&value as &dyn BasicValue<'ctx>, from)]);
                    }
                }
            }
        }
    }

    fn get(&self, state: &Function<'ctx>, v: ir::ValueId) -> BasicValueEnum<'ctx> {
        match *state.values.get(v) {
            Some(value) => value,
            // A value of no bytes, a `()`, has none, and nothing reads it.
            // `ir::verify_func` checks that every other use is dominated by
            // its definition.
            None => self.ctx.i64_type().get_poison().into(),
        }
    }

    fn set(&self, state: &mut Function<'ctx>, v: ir::ValueId, value: BasicValueEnum<'ctx>) {
        *state.values.get_mut(v) = Some(value);
    }

    // -----------------------------------------------------------------------
    // Terminators
    // -----------------------------------------------------------------------

    fn terminator(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        from: usize,
        term: &ir::Term,
    ) {
        match term {
            ir::Term::Jump(t) => {
                self.reserve_edge(state, code, from, t);
                self.own_edge(state, code, (from, 0), t);
                self.edge_copies(state, code, t);
                state.b.br(state.block(t.block).start);
            }
            ir::Term::Branch { cond, then, else_ } => {
                let c = int(self.get(state, *cond));
                let t = self.edge_block(state, code, from, 0, then);
                let e = self.edge_block(state, code, from, 1, else_);
                state.b.cond_br(c, t, e);
            }
            ir::Term::Switch { on, cases, default } => {
                self.switch(state, code, from, *on, cases, default.as_ref())
            }
            ir::Term::Return(v) => self.ret(state, code, *v),
            ir::Term::Unreachable => state.b.unreachable(),
        }
    }

    fn switch(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        from: usize,
        on: ir::ValueId,
        cases: &[(u64, ir::Target)],
        default: Option<&ir::Target>,
    ) {
        let subject = int(self.get(state, on));
        let width = subject.get_type();
        let mut arms: Vec<(IntValue<'ctx>, BasicBlock<'ctx>)> = Vec::with_capacity(cases.len());
        for (k, (key, target)) in cases.iter().enumerate() {
            let bb = self.edge_block(state, code, from, k, target);
            arms.push((width.const_int(*key, false), bb));
        }
        // `default` is `None` wherever the middle end proved the table total,
        // which for an enum is always. LLVM's `switch` still needs one, and it
        // gets `unreachable`, which is what lets the jump table drop its
        // bounds check.
        let fallback = match default {
            Some(t) => self.edge_block(state, code, from, cases.len(), t),
            None => self.total_switch_default(state),
        };
        state.b.switch(subject, fallback, &arms);
    }

    /// Where the `k`th edge out of block `from` jumps: the target itself, or a
    /// block of its own that first copies the arguments the target holds in
    /// memory. A block of its own, because the copies belong to this edge and
    /// not to the terminator's other edges, whose paths may still read the
    /// buffers.
    fn edge_block(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        from: usize,
        k: usize,
        target: &ir::Target,
    ) -> BasicBlock<'ctx> {
        let bb = state.block(target.block).start;
        let copies = code.get(target.block).params.iter().any(|p| {
            repr::in_memory(&repr::ir_slots(
                &mut self.reprs,
                self.program,
                code.ty_of(*p),
            ))
        });
        if !copies {
            return bb;
        }
        let here = state.b.block();
        let edge = self.ctx.append_basic_block(state.value, "edge");
        state.b.to_end(edge);
        self.edge_copies(state, code, target);
        state.b.br(bb);
        state.b.to_end(here);
        state.edges.insert((from, k), edge);
        edge
    }

    /// Copies an edge's arguments into the buffers of the target's parameters
    /// held in memory.
    ///
    /// The copies are a parallel assignment: an argument can be another of the
    /// target's parameters, or a field inside one, as a loop that swaps two
    /// values passes them. So where there are two or more, every source is
    /// copied aside first. One copy is a `memmove`, which is right even where
    /// the argument is the parameter itself.
    fn edge_copies(&mut self, state: &mut Function<'ctx>, code: &ir::Code, target: &ir::Target) {
        let block = code.get(target.block);
        let mut moves: Vec<(PointerValue<'ctx>, PointerValue<'ctx>, Vec<Slot>)> = Vec::new();
        for (p, a) in block.params.iter().zip(&target.args) {
            let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*p));
            if !repr::in_memory(&slots) {
                continue;
            }
            // Both held in memory: a parameter and its argument share a type.
            let (dst, src) = (ptr(self.get(state, *p)), ptr(self.get(state, *a)));
            if dst != src {
                moves.push((dst, src, slots));
            }
        }
        if let [(dst, src, slots)] = moves.as_slice() {
            let bytes = self
                .ctx
                .i64_type()
                .const_int(u64::from(repr::padded(slots)), false);
            let align = Align::of(repr::memory_align(slots));
            state
                .b
                .memmove(*dst, Align::of(HEAP_ALIGN), *src, align, bytes);
            return;
        }
        let mut staged = Vec::with_capacity(moves.len());
        for (dst, src, slots) in moves {
            let aside = self.value_buffer(state.b, &slots);
            self.copy_value(state.b, aside, HEAP_ALIGN, src, &slots);
            staged.push((dst, aside, slots));
        }
        for (dst, aside, slots) in staged {
            self.copy_value(state.b, dst, HEAP_ALIGN, aside, &slots);
        }
    }

    fn total_switch_default(&mut self, state: &mut Function<'ctx>) -> BasicBlock<'ctx> {
        let here = state.b.block();
        let bb = self.ctx.append_basic_block(state.value, "switch.total");
        state.b.to_end(bb);
        state.b.unreachable();
        state.b.to_end(here);
        bb
    }

    fn ret(&mut self, state: &mut Function<'ctx>, code: &ir::Code, v: ir::ValueId) {
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(v));
        let value = self.get(state, v);
        self.free_spares(state.b);
        // A result held in memory goes into the caller's buffer, by one copy.
        if let Some(out) = state.sret {
            self.store_value(state.b, out, &slots, HEAP_ALIGN, value);
            state.b.ret_void();
            return;
        }
        let pieces = self.pieces(state.b, &slots, value);
        match slots.len() {
            0 => state.b.ret_void(),
            _ => {
                let value = self.assemble(state.b, &slots, &pieces);
                state.b.ret(value);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Instructions
    // -----------------------------------------------------------------------

    fn inst(&mut self, state: &mut Function<'ctx>, code: &ir::Code, inst: &ir::Inst) {
        match inst {
            ir::Inst::Const { dest, value } => {
                let v = self.constant(state.b, code.ty_of(*dest), value);
                self.set(state, *dest, v);
            }
            ir::Inst::Unary {
                dest,
                op,
                prim,
                arg,
                site,
            } => {
                let a = self.get(state, *arg);
                let v = if matches!(op, ir::UnOp::Neg) && prim.prim().is_signed() {
                    state.site = code.site_place(*site).map(Box::from);
                    let v = self.checked_neg(state, int(a));
                    state.site = None;
                    v
                } else {
                    self.unary(state.b, *op, a)
                };
                self.set(state, *dest, v);
            }
            ir::Inst::Binary {
                dest,
                op,
                prim,
                lhs,
                rhs,
                site,
            } => {
                let l = self.get(state, *lhs);
                let r = self.get(state, *rhs);
                let operand = code.ty_of(*lhs);
                state.site = code.site_place(*site).map(Box::from);
                let v = match op {
                    ir::BinOp::DivUnchecked => {
                        if prim.is_signed() {
                            state.b.sdiv(int(l), int(r), "sdiv").into()
                        } else {
                            state.b.udiv(int(l), int(r), "udiv").into()
                        }
                    }
                    ir::BinOp::RemUnchecked => {
                        if prim.is_signed() {
                            state.b.srem(int(l), int(r), "srem").into()
                        } else {
                            state.b.urem(int(l), int(r), "urem").into()
                        }
                    }
                    ir::BinOp::Div => match state.divisors.get(dest) {
                        Some(true) => state.b.udiv(int(l), int(r), "udiv").into(),
                        Some(false) => state.b.sdiv(int(l), int(r), "sdiv").into(),
                        None => self.binary(state, *op, *prim, operand, l, r),
                    },
                    ir::BinOp::Rem => match state.divisors.get(dest) {
                        Some(true) => state.b.urem(int(l), int(r), "urem").into(),
                        Some(false) => state.b.srem(int(l), int(r), "srem").into(),
                        None => self.binary(state, *op, *prim, operand, l, r),
                    },
                    ir::BinOp::AddChecked if state.steps.contains(dest) => {
                        state.b.nuw_add(int(l), int(r), "step").into()
                    }
                    _ => self.binary(state, *op, *prim, operand, l, r),
                };
                state.site = None;
                self.set(state, *dest, v);
            }
            ir::Inst::MakeStruct { dest, ty, fields } => {
                self.make_record(state, code, *dest, *ty, fields)
            }
            ir::Inst::MakeEnum {
                dest,
                ty,
                variant,
                fields,
            } => self.make_enum(state, code, *dest, *ty, *variant, fields),
            ir::Inst::MakeArray { dest, ty, elems } => self.make_array(state, *dest, *ty, elems),
            ir::Inst::MakeClosure { dest, func, env } => {
                self.make_closure(state, code, *dest, *func, *env)
            }
            ir::Inst::GetField {
                dest,
                agg,
                ty,
                field,
            } => self.get_field(state, code, *dest, *agg, *ty, *field),
            ir::Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } => self.get_payload(state, code, *dest, *agg, *ty, *variant, *field),
            ir::Inst::GetTag { dest, agg, ty } => self.get_tag(state, *dest, *agg, *ty),
            ir::Inst::ArrayLen { dest, array } => {
                let list = self.get(state, *array);
                let [_, len] = repr::disassemble_n(state.b, list);
                self.set(state, *dest, len);
            }
            ir::Inst::ArrayGet {
                dest,
                array,
                ty,
                index,
            } => self.array_get(state, *dest, *array, *ty, *index),
            ir::Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned: false,
            } => self.array_slice(state, code, *dest, (*array, *ty), *from),
            ir::Inst::ArraySlice {
                dest,
                array,
                ty,
                from,
                owned: true,
            } => self.array_slice_owned(state, code, *dest, (*array, *ty), *from),
            ir::Inst::ArrayAlloc { dest, ty, len, .. } => self.array_alloc(state, *dest, *ty, *len),
            ir::Inst::ArraySet {
                array,
                ty,
                index,
                value,
            } => self.array_set(state, *array, *ty, *index, *value),
            ir::Inst::ArrayPrefix {
                dest,
                array,
                ty,
                len,
            } => self.array_prefix(state, *dest, *array, *ty, *len),
            ir::Inst::Call { dest, func, args } => self.call(state, code, *dest, *func, args),
            ir::Inst::CallIndirect { dest, callee, args } => {
                self.call_indirect(state, code, *dest, *callee, args)
            }
            ir::Inst::CallIntrinsic {
                dest,
                key,
                answer,
                args,
            } => {
                let route = *self.routes.calls.get(*key);
                self.call_intrinsic(state, code, *dest, route, *answer, args)
            }
            ir::Inst::Parallel(p) => self.parallel(state, code, p),
            ir::Inst::Handover(h) => self.handover(state, code, h),
            ir::Inst::ShowPrim {
                dest,
                prim,
                value,
                slot,
            } => match slot {
                Some(k) => self.show_int_in(state, *dest, *prim, *value, *k),
                None => self.show_prim(state, *dest, *prim, *value, false),
            },
            ir::Inst::IncRef { value } => self.incref(state, code, *value),
            ir::Inst::DecRef { value } => self.decref(state, code, *value),
            ir::Inst::Unbox {
                dest,
                agg,
                ty,
                variant,
                field,
            } => self.unbox(state, code, *dest, *agg, *ty, *variant, *field),
            ir::Inst::Abort { message } => {
                self.abort(state, message);
            }
        }
    }

    // -- constants ----------------------------------------------------------

    fn constant(&mut self, b: At<'ctx>, ty: ir::Type, value: &ir::Const) -> BasicValueEnum<'ctx> {
        // A value held in memory is a buffer even when nothing reads it, so
        // that a copy of it reads memory rather than a `poison` address.
        if let ir::Type::Agg(_) = ty {
            let slots = repr::ir_slots(&mut self.reprs, self.program, ty);
            if repr::in_memory(&slots) {
                return match value {
                    ir::Const::Undef => self.value_buffer(b, &slots).into(),
                    _ => self.zeroed(b, &slots),
                };
            }
        }
        let llvm = repr::ir_type(self.ctx, &mut self.reprs, self.program, ty);
        match value {
            ir::Const::Unit => llvm.const_zero(),
            ir::Const::Bool(b) => self.ctx.bool_type().const_int(u64::from(*b), false).into(),
            ir::Const::Int { bits, negative } => self.int_constant(llvm, bits.get(), *negative),
            // A float constant is one of the two float types, as `jit.rs`
            // reads it too.
            ir::Const::Float(f) => {
                let t = if ty == ir::Type::F32 {
                    self.ctx.f32_type()
                } else {
                    self.ctx.f64_type()
                };
                t.const_float(*f).into()
            }
            ir::Const::Str(s) => self.str_literal(b, s),
            ir::Const::Char(c) => self
                .ctx
                .i32_type()
                .const_int(u64::from(*c as u32), false)
                .into(),
            ir::Const::Null => llvm.const_zero(),
            // "A value nothing reads, at the type of its result" — LLVM spells
            // it `poison`, which is exactly the claim: nothing observes it.
            ir::Const::Undef => match llvm {
                BasicTypeEnum::IntType(t) => t.get_poison().into(),
                BasicTypeEnum::FloatType(t) => t.get_poison().into(),
                BasicTypeEnum::PointerType(t) => t.get_poison().into(),
                BasicTypeEnum::StructType(t) => t.get_poison().into(),
                other => other.const_zero(),
            },
        }
    }

    /// An integer literal at the width the layout table chose.
    ///
    /// The IR carries a magnitude and a sign rather than a two's-complement
    /// pattern (`ir::Const::Int`), because choosing the width is the layout
    /// table's job — so the negation happens here, at the width, and wraps,
    /// which is the native answer for overflow.
    fn int_constant(
        &self,
        llvm: BasicTypeEnum<'ctx>,
        bits: u128,
        negative: bool,
    ) -> BasicValueEnum<'ctx> {
        let t = int_ty(llvm);
        let magnitude = if t.get_bit_width() > 64 {
            let words = [bits as u64, (bits >> 64) as u64];
            t.const_int_arbitrary_precision(&words)
        } else {
            t.const_int(bits as u64, false)
        };
        if negative {
            magnitude.const_neg().into()
        } else {
            magnitude.into()
        }
    }

    // -- arithmetic ---------------------------------------------------------

    /// One unary operation. A negation is of a float or else of an integer;
    /// the checker allows the rest at integers and `Bool` only.
    fn unary(&self, b: At<'ctx>, op: ir::UnOp, arg: BasicValueEnum<'ctx>) -> BasicValueEnum<'ctx> {
        match (op, arg) {
            (ir::UnOp::Neg, BasicValueEnum::FloatValue(v)) => b.fneg(v, "fneg").into(),
            // A signed one is `Unit::checked_neg`; this is the unsigned wrap.
            (ir::UnOp::Neg, v) => b.neg(int(v), "neg").into(),
            (ir::UnOp::Not | ir::UnOp::BitNot, v) => b.not(int(v), "not").into(),
            (ir::UnOp::FromBool, v) => b.zext(int(v), self.ctx.i64_type(), "frombool").into(),
        }
    }

    fn binary(
        &mut self,
        state: &mut Function<'ctx>,
        op: ir::BinOp,
        prim: Prim,
        operand: ir::Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        if prim.is_float() {
            return self.binary_float(state.b, op, lhs, rhs);
        }
        // A `Str` is three words and not an integer, so there is no comparison
        // instruction for one. `middle::derives` emits exactly this — a derived
        // `Equal` or `Ordered` over a type with a `Str` in it becomes
        // `ExprKind::Prim { op: Equal, prim: Str }` (`derives.rs`'s `fn equal`), which
        // lowers to an `Inst::Binary` at `Prim::Str` — so falling through to the
        // integer path would compare a struct against a struct and answer with
        // whatever the first operand happened to be.
        if matches!(prim, Prim::Str | Prim::Template) {
            return self.string_binary(state, op, operand, lhs, rhs);
        }
        let (l, r) = (int(lhs), int(rhs));
        let signed = prim.is_signed();
        let b = state.b;
        match op {
            // A program's `+`, `-` and `*` abort out of range (SPEC 6.2). The
            // plain ones are the middle end's own arithmetic and wrap.
            ir::BinOp::AddChecked | ir::BinOp::SubChecked | ir::BinOp::MulChecked => {
                self.checked_arith(state, op, signed, l, r)
            }
            ir::BinOp::Add => b.add(l, r, "add").into(),
            ir::BinOp::Sub => b.sub(l, r, "sub").into(),
            ir::BinOp::Mul => b.mul(l, r, "mul").into(),
            ir::BinOp::BitAnd => b.and(l, r, "and").into(),
            ir::BinOp::BitOr => b.or(l, r, "or").into(),
            ir::BinOp::BitXor => b.xor(l, r, "xor").into(),
            ir::BinOp::Div | ir::BinOp::Rem => self.divide(state, op, prim, l, r),
            _ => b.icmp(int_predicate(op, signed), l, r, "cmp").into(),
        }
    }

    /// An integer `+`, `-` or `*` that aborts with `integer overflow` when
    /// its answer is outside the type: LLVM's `*.with.overflow`, whose flag
    /// branches to a cold block.
    fn checked_arith(
        &mut self,
        state: &mut Function<'ctx>,
        op: ir::BinOp,
        signed: bool,
        l: IntValue<'ctx>,
        r: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let known = build::known();
        let id = match (op, signed) {
            (ir::BinOp::AddChecked, true) => known.sadd_overflow,
            (ir::BinOp::AddChecked, false) => known.uadd_overflow,
            (ir::BinOp::SubChecked, true) => known.ssub_overflow,
            (ir::BinOp::SubChecked, false) => known.usub_overflow,
            (_, true) => known.smul_overflow,
            (_, false) => known.umul_overflow,
        };
        let b = state.b;
        let ty = l.get_type().as_basic_type_enum();
        let pair = self.llvm_intrinsic(b, id, [ty], &[l.into(), r.into()]);
        let pair = pair.into_struct_value();
        let value = b.extract(pair, 0, "ov.v");
        let over = int(b.extract(pair, 1, "ov.f"));
        self.overflow_guard(state, over);
        value
    }

    /// `0 - x` at a signed integer, which aborts at the minimum.
    fn checked_neg(
        &mut self,
        state: &mut Function<'ctx>,
        x: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let zero = x.get_type().const_zero();
        self.checked_arith(state, ir::BinOp::SubChecked, true, zero, x)
    }

    /// A branch to `buri_rt_abort_overflow` when `bad` holds.
    fn overflow_guard(&mut self, state: &mut Function<'ctx>, bad: IntValue<'ctx>) {
        self.abort_when(
            state,
            bad,
            runtime::ABORT_OVERFLOW,
            runtime::ABORT_OVERFLOW_AT,
            "ov.ok",
        );
    }

    fn binary_float(
        &self,
        b: At<'ctx>,
        op: ir::BinOp,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (l, r) = (float(lhs), float(rhs));
        match op {
            ir::BinOp::Add => b.fadd(l, r, "fadd").into(),
            ir::BinOp::Sub => b.fsub(l, r, "fsub").into(),
            ir::BinOp::Mul => b.fmul(l, r, "fmul").into(),
            // Float division by zero is an infinity, not an abort: IEEE 754 is
            // the semantics, and SPEC 6.2's abort is about integers.
            ir::BinOp::Div => b.fdiv(l, r, "fdiv").into(),
            ir::BinOp::Rem => b.frem(l, r, "frem").into(),
            ir::BinOp::Eq | ir::BinOp::Ne => float_equality(b, op, l, r).into(),
            _ => b.fcmp(float_predicate(op), l, r, "fcmp").into(),
        }
    }

    /// Integer division and remainder, with SPEC 6.2's abort in front.
    ///
    /// The zero test is a branch into a **cold** block that calls
    /// `buri_rt_abort_div_zero` and is `unreachable` after it, which is what
    /// puts it out of the hot path in block placement.
    /// The message lives in the runtime rather than at the call site so both
    /// backends print one string.
    ///
    /// 128-bit division is a call to `buri_rt_i128_divmod` rather than an
    /// `sdiv i128`: it is a hundred instructions on both backends and neither
    /// should inline it. Its operands are pairs of
    /// `u64` and its results come back through out-pointers, which is the one
    /// place in this backend an `alloca` appears for a C ABI rather than a
    /// Buri aggregate — and it is still a genuine object in memory that the
    /// ABI writes through.
    fn divide(
        &mut self,
        state: &mut Function<'ctx>,
        op: ir::BinOp,
        prim: Prim,
        l: IntValue<'ctx>,
        r: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        state.observed.aborts = true;
        if matches!(op, ir::BinOp::Div) && prim.is_signed() {
            // The minimum over -1 is one past the maximum.
            let b = state.b;
            let t = l.get_type();
            let bits = t.get_bit_width();
            let min = if bits == 128 {
                t.const_int_arbitrary_precision(&[0, 1 << 63])
            } else {
                t.const_int(1u64 << bits.saturating_sub(1), false)
            };
            let is_min = b.icmp(IntPredicate::EQ, l, min, "div.min");
            let is_neg_one = b.icmp(IntPredicate::EQ, r, t.const_all_ones(), "div.m1");
            let bad = b.and(is_min, is_neg_one, "div.ov");
            self.overflow_guard(state, bad);
        }
        if prim.bits() == 128 {
            return self.divmod_128(state, op, prim, l, r);
        }
        let b = state.b;
        let zero = r.get_type().const_zero();
        let is_zero = b.icmp(IntPredicate::EQ, r, zero, "divzero");
        self.abort_when(
            state,
            is_zero,
            runtime::ABORT_DIV_ZERO,
            runtime::ABORT_DIV_ZERO_AT,
            "div.ok",
        );
        let signed = prim.is_signed();
        match (op, signed) {
            (ir::BinOp::Div, true) => b.sdiv(l, r, "sdiv"),
            (ir::BinOp::Div, false) => b.udiv(l, r, "udiv"),
            // `MIN % -1` is `0`, and an `srem` of it is undefined; any value
            // `% 1` is `0` too.
            (_, true) => {
                let t = r.get_type();
                let minus_one = b.icmp(IntPredicate::EQ, r, t.const_all_ones(), "rem.m1");
                let r = int(b.select(minus_one, t.const_int(1, false), r, "rem.by"));
                b.srem(l, r, "srem")
            }
            (_, false) => b.urem(l, r, "urem"),
        }
        .into()
    }

    fn divmod_buffers(
        &mut self,
        state: &mut Function<'ctx>,
    ) -> (PointerValue<'ctx>, PointerValue<'ctx>) {
        if let Some(pair) = state.divmod {
            return pair;
        }
        let b = state.b;
        let here = b.block();
        // In the entry block, before the branch into b0, which is what makes
        // them eligible for SROA.
        b.top_of(state.entry);
        let word = self.ctx.i64_type();
        let two = word.const_int(2, false);
        let quot = b.array_alloca(word, two, Align::of(8), "divmod.q");
        let rem = b.array_alloca(word, two, Align::of(8), "divmod.r");
        b.to_end(here);
        state.divmod = Some((quot, rem));
        (quot, rem)
    }

    fn divmod_128(
        &mut self,
        state: &mut Function<'ctx>,
        op: ir::BinOp,
        prim: Prim,
        l: IntValue<'ctx>,
        r: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (quot, rem) = self.divmod_buffers(state);
        let word = self.ctx.i64_type();
        let byte = self.ctx.i8_type();
        let ptr = self.ptr_ty();
        let f = self.declare_rt(
            runtime::I128_DIVMOD,
            &[
                word.into(),
                word.into(),
                word.into(),
                word.into(),
                byte.into(),
                ptr.into(),
                ptr.into(),
            ],
            None,
        );
        let b = state.b;
        let halves = |v: IntValue<'ctx>| {
            let lo = b.trunc(v, word, "lo");
            let shifted = b.lshr(v, v.get_type().const_int(64, false), "hi.sh");
            (lo, b.trunc(shifted, word, "hi"))
        };
        let (a_lo, a_hi) = halves(l);
        let (b_lo, b_hi) = halves(r);
        let signed = byte.const_int(u64::from(prim.is_signed()), false);
        let args: [BasicMetadataValueEnum<'ctx>; 7] = [
            a_lo.into(),
            a_hi.into(),
            b_lo.into(),
            b_hi.into(),
            signed.into(),
            quot.into(),
            rem.into(),
        ];
        self.call_c(b, f, &args);
        let out = if matches!(op, ir::BinOp::Div) {
            quot
        } else {
            rem
        };
        let i128 = self.ctx.i128_type();
        let lo = b.load_int(word, out, Align::of(8), "res.lo");
        let hi_ptr = b.byte_offset(out, 8, "res.hi.p");
        let hi = b.load_int(word, hi_ptr, Align::of(8), "res.hi");
        let lo = b.zext(lo, i128, "lo.w");
        let hi = b.zext(hi, i128, "hi.w");
        let hi = b.shl(hi, i128.const_int(64, false), "hi.sh");
        b.or(lo, hi, "i128").into()
    }

    // -- aggregates ---------------------------------------------------------

    fn make_record(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        ty: ir::RecTy,
        fields: &[ir::ValueId],
    ) {
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let boxed = self.boxed_fields(ty);
        if repr::in_memory(&slots) {
            self.make_record_in_memory(state, code, dest, ty, fields, &slots, &boxed);
            return;
        }
        let mut pieces = Vec::with_capacity(slots.len());
        for (f, &boxed) in fields.iter().zip(boxed.iter()) {
            let fs = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*f));
            let value = self.get(state, *f);
            // A boxed field held in memory goes into its block by one copy.
            if boxed && repr::in_memory(&fs) {
                state.observed.allocates = true;
                let (_, size, align) = self.dest_shape(code, *f);
                pieces.push(self.block_with(state.b, size, align, &fs, value).into());
                continue;
            }
            let taken = self.pieces(state.b, &fs, value);
            if boxed {
                state.observed.allocates = true;
                pieces.push(self.box_value(state.b, code, *f, &fs, &taken).into());
                continue;
            }
            pieces.extend(taken);
        }
        let value = self.assemble(state.b, &slots, &pieces);
        self.set(state, dest, value);
    }

    /// A struct held in memory, built in its own buffer: each field is stored
    /// at its offset, and a field held in memory itself is one `memcpy`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the instruction's operands and the record's slots, worked out once by `make_record`"
    )]
    fn make_record_in_memory(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        ty: ir::RecTy,
        fields: &[ir::ValueId],
        slots: &[Slot],
        boxed: &Dense<FieldId, bool>,
    ) {
        let b = state.b;
        let id = ty.id();
        let offsets = self.reprs.of(self.program, id).layout.fields.clone();
        let buf = self.value_buffer(b, slots);
        let members = fields.iter().zip(offsets.iter()).zip(boxed.iter());
        for ((f, at), &boxed) in members {
            let at = at.bytes();
            let fs = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*f));
            let value = self.get(state, *f);
            let into = b.byte_offset(buf, i64::from(at), "rec.f");
            let align = within(HEAP_ALIGN, at);
            if boxed {
                state.observed.allocates = true;
                let (_, size, falign) = self.dest_shape(code, *f);
                let block = self.block_with(state.b, size, falign, &fs, value);
                let slot = [Slot {
                    offset: 0,
                    ty: SlotTy::Scalar(Scalar::Ptr),
                }];
                self.store_slots(b, into, &slot, align, &[block.into()]);
                continue;
            }
            self.store_value(b, into, &fs, align, value);
        }
        // The padding between fields, which no field's own store covers.
        for (start, end) in repr::gaps(slots) {
            self.zero_bytes(b, buf, start, end, HEAP_ALIGN);
        }
        self.set(state, dest, buf.into());
    }

    /// Which of an aggregate's fields `middle::layout` keeps behind an
    /// indirection, in declaration order.
    ///
    fn boxed_fields(&mut self, ty: ir::RecTy) -> Dense<FieldId, bool> {
        let owner = self.program.type_info(ty.id()).ty;
        let fields = self.program.types.fields(ty);
        fields.map(|f| self.reprs.boxes(&owner, f))
    }

    /// The `unbox`es whose value is read once, as a boxed field of a variant
    /// built in the same function. Such a value is a box's contents going
    /// into a box of the same type, so the box itself goes, with its count:
    /// nothing reads it or frees it, and the variant allocates nothing for
    /// it. A box someone else holds too stays shared, as the value's counts
    /// would have.
    fn moves(&mut self, code: &ir::Code) -> Map<ir::ValueId, Option<PointerValue<'ctx>>> {
        let mut unboxed: Map<ir::ValueId, u32> = Map::default();
        for block in code.blocks() {
            for inst in &block.insts {
                if let ir::Inst::Unbox { dest, .. } = inst {
                    unboxed.insert(*dest, 0);
                }
            }
        }
        let mut moves = Map::default();
        if unboxed.is_empty() {
            return moves;
        }
        let mut ops: Vec<ir::ValueId> = Vec::new();
        for block in code.blocks() {
            ops.clear();
            for inst in &block.insts {
                inst.operands(&mut ops);
            }
            block.term.operands(&mut ops);
            ops.extend(block.term.targets().flat_map(|t| t.args.iter().copied()));
            for v in &ops {
                if let Some(n) = unboxed.get_mut(v) {
                    *n = n.saturating_add(1);
                }
            }
        }
        for block in code.blocks() {
            for inst in &block.insts {
                let ir::Inst::MakeEnum {
                    ty,
                    variant,
                    fields,
                    ..
                } = inst
                else {
                    continue;
                };
                let boxes = self.boxed_payload(ty.id(), *variant);
                for (f, (boxed, ..)) in fields.iter().zip(&boxes) {
                    if *boxed && unboxed.get(f) == Some(&1) {
                        moves.insert(*f, None);
                    }
                }
            }
        }
        moves
    }

    /// The same question of **one variant's** payload fields, with the size and
    /// alignment of each so that a boxed one can be allocated and read back.
    ///
    /// A recursive enum is where this is the whole answer: `enum Chain { End,
    /// Link(Box) }` whose `Box` names `Chain` back keeps its payload behind an
    /// indirection, so the variant's slot in the blob is one pointer and not
    /// the payload's own words.
    ///
    /// The last of each is [`Unit::fieldless_mask`]'s answer for a boxed one.
    fn boxed_payload(&mut self, id: ir::TypeId, variant: VariantId) -> Vec<(bool, u32, u32, u64)> {
        let owner = self.program.type_info(id).ty;
        let fields =
            crate::compiler::semantics::types::variant_types(self.tables, &owner, variant.index());
        fields
            .iter()
            .map(|f| {
                let boxed = self.reprs.boxes(&owner, f);
                let layout = self.reprs.of_ty(f).layout.clone();
                let mask = if boxed {
                    self.fieldless_mask(f, layout.size)
                } else {
                    0
                };
                (boxed, layout.size, layout.align, mask)
            })
            .collect()
    }

    /// Bit `t` set for each variant `t` of `ty` that has no fields and a
    /// `buri_rt_fieldless` block, or `0` when `ty` isn't a tagged enum with
    /// one, or a box of `size` bytes is wider than the blocks. The variants
    /// are no more than 64, so a shift by the tag stays in range.
    ///
    /// `stencil/emit.rs`'s `fieldless_mask` is the same question.
    fn fieldless_mask(&mut self, ty: &Ty, size: u32) -> u64 {
        if size > runtime::FIELDLESS_BYTES {
            return 0;
        }
        let layout = self.reprs.of_ty(ty).layout.clone();
        let LayoutRepr::Enum {
            repr: EnumRepr::Tagged { .. },
            variants,
        } = &layout.repr
        else {
            return 0;
        };
        if variants.len() > 64 {
            return 0;
        }
        variants
            .iter()
            .take(runtime::FIELDLESS_TAGS as usize)
            .enumerate()
            .filter(|(_, fields)| fields.is_empty())
            .fold(0, |m, (t, _)| m | 1 << t)
    }

    /// One value in a block of its own, and the pointer that stands for it.
    fn block_of(
        &mut self,
        b: At<'ctx>,
        size: u32,
        align: u32,
        slots: &[Slot],
        pieces: &[BasicValueEnum<'ctx>],
    ) -> PointerValue<'ctx> {
        let block = self.alloc_block(b, size);
        self.store_slots(b, block, slots, align, pieces);
        block
    }

    /// The same from a whole value in either form.
    fn block_with(
        &mut self,
        b: At<'ctx>,
        size: u32,
        align: u32,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
    ) -> PointerValue<'ctx> {
        let block = self.alloc_block(b, size);
        self.store_value(b, block, slots, align, value);
        block
    }

    /// A variant field's block, from its part as [`Unit::build_variant`] takes
    /// it: a field held in memory is given as its address.
    ///
    /// A value whose variant has a bit in `mask` ([`Unit::fieldless_mask`]) is
    /// `buri_rt_fieldless`'s `IMMORTAL` block for its tag rather than a block
    /// of its own, as `stencil/emit.rs`'s `box_into` does: a tree's `.Leaf`
    /// child costs no allocation. The tag of a variant built here is a
    /// constant, so the test folds away.
    fn block_of_part(
        &mut self,
        b: At<'ctx>,
        (size, align, mask): (u32, u32, u64),
        slots: &[Slot],
        pieces: &[BasicValueEnum<'ctx>],
    ) -> PointerValue<'ctx> {
        let in_memory = repr::in_memory(slots);
        let tag = match (mask, in_memory, pieces) {
            (0, _, _) => None,
            (_, true, [one]) => {
                let at = ptr(*one);
                Some(b.load_int(self.ctx.i8_type(), at, Align::of(1), "fl.tag"))
            }
            _ => slots
                .iter()
                .zip(pieces)
                .find(|(s, _)| s.offset == 0)
                .and_then(|(_, piece)| match piece {
                    BasicValueEnum::IntValue(t) => Some(*t),
                    _ => None,
                }),
        };
        let Some(tag) = tag else {
            return match (in_memory, pieces) {
                (true, [one]) => self.block_with(b, size, align, slots, *one),
                _ => self.block_of(b, size, align, slots, pieces),
            };
        };
        let word = self.ctx.i64_type();
        let t = b.zext(tag, word, "fl.t");
        let bits = b.lshr(word.const_int(mask, false), t, "fl.bits");
        let bit = b.and(bits, word.const_int(1, false), "fl.bit");
        let is_fieldless = b.icmp(IntPredicate::NE, bit, word.const_zero(), "fl.is");
        let here = b.block();
        let func = here.get_parent().or_ice("a block is in a function");
        let shared = self.ctx.append_basic_block(func, "fl.shared");
        let own = self.ctx.append_basic_block(func, "fl.own");
        let done = self.ctx.append_basic_block(func, "fl.done");
        b.cond_br(is_fieldless, shared, own);
        b.to_end(shared);
        let blocks = self.fieldless_blocks();
        let stride = u64::from(HEADER_BYTES + runtime::FIELDLESS_BYTES);
        let off = b.add(
            b.mul(t, word.const_int(stride, false), "fl.off"),
            word.const_int(u64::from(HEADER_BYTES), false),
            "fl.at",
        );
        let base = b.ptr_to_int(blocks, word, "fl.base");
        let at = b.add(base, off, "fl.addr");
        let fieldless = b.int_to_ptr(at, self.ptr_ty(), "fl.p");
        b.br(done);
        b.to_end(own);
        let block = match (in_memory, pieces) {
            (true, [one]) => self.block_with(b, size, align, slots, *one),
            _ => self.block_of(b, size, align, slots, pieces),
        };
        let own_end = b.block();
        b.br(done);
        b.to_end(done);
        let phi = b.phi(self.ptr_ty(), "fl.box");
        phi.add_incoming(&[(&fieldless, shared), (&block, own_end)]);
        phi.as_basic_value().into_pointer_value()
    }

    /// `buri_rt_fieldless`, the runtime's `IMMORTAL` blocks for variants with
    /// no fields, declared on first use.
    fn fieldless_blocks(&self) -> PointerValue<'ctx> {
        let global = match self.module.get_global(runtime::FIELDLESS) {
            Some(g) => g,
            None => {
                let word = self.ctx.i64_type();
                let g = self.module.add_global(word, None, runtime::FIELDLESS);
                g.set_linkage(Linkage::External);
                g.set_alignment(16);
                g
            }
        };
        global.as_pointer_value()
    }

    /// `buri_rt_alloc(size)`: a fresh block.
    fn alloc_block(&mut self, b: At<'ctx>, size: u32) -> PointerValue<'ctx> {
        let bytes = self.ctx.i64_type().const_int(u64::from(size.max(1)), false);
        let Some(slots) = self.spare_slots(b, size) else {
            return self.alloc(b, bytes, "box");
        };
        // The last slot first, so the slots fill and empty as a stack.
        let p = self.ptr_ty();
        let func = b.block().get_parent().or_ice("a block is in a function");
        let done = self.ctx.append_basic_block(func, "reuse.done");
        let mut incoming: Vec<(PointerValue<'ctx>, BasicBlock<'ctx>)> = Vec::new();
        for slot in slots.iter().rev() {
            let spare = ptr(b.load(p, *slot, Align::of(8), "reuse.spare"));
            let none = b.is_null(spare, "reuse.none");
            let take = self.ctx.append_basic_block(func, "reuse.take");
            let next = self.ctx.append_basic_block(func, "reuse.next");
            b.cond_br(none, next, take);
            b.to_end(take);
            b.store(*slot, p.const_null(), Align::of(8));
            incoming.push((spare, take));
            b.br(done);
            b.to_end(next);
        }
        let new = self.alloc(b, bytes, "box");
        incoming.push((new, b.block()));
        b.br(done);
        b.to_end(done);
        let phi = b.phi(p, "reuse.box");
        for (v, from) in &incoming {
            phi.add_incoming(&[(v, *from)]);
        }
        phi.as_basic_value().into_pointer_value()
    }

    /// The function's slots for spare boxes of `size` ([`Reuse`]), built on
    /// first use, or `None` where nothing in it frees one.
    fn spare_slots(&mut self, b: At<'ctx>, size: u32) -> Option<Vec<PointerValue<'ctx>>> {
        let func = b.block().get_parent()?;
        let reuse = self.reuse.as_mut().filter(|r| r.func == func)?;
        let (_, n) = reuse.sizes.iter().find(|(s, _)| *s == size)?;
        if let Some((_, slots)) = reuse.slots.iter().find(|(s, _)| *s == size) {
            return Some(slots.clone());
        }
        let slots: Vec<PointerValue<'ctx>> = (0..*n).map(|_| b.entry_null_slot("reuse")).collect();
        reuse.slots.push((size, slots.clone()));
        Some(slots)
    }

    /// Keeps the unique box `block` in the first empty slot of `slots`, or
    /// frees it when every slot is full.
    fn keep_spare(&mut self, b: At<'ctx>, slots: &[PointerValue<'ctx>], block: PointerValue<'ctx>) {
        let p = self.ptr_ty();
        let func = b.block().get_parent().or_ice("a block is in a function");
        let done = self.ctx.append_basic_block(func, "reuse.kept");
        for slot in slots {
            let spare = ptr(b.load(p, *slot, Align::of(8), "reuse.held"));
            let empty = b.is_null(spare, "reuse.empty");
            let keep = self.ctx.append_basic_block(func, "reuse.keep");
            let next = self.ctx.append_basic_block(func, "reuse.full");
            b.cond_br(empty, keep, next);
            b.to_end(keep);
            b.store(*slot, block, Align::of(8));
            b.br(done);
            b.to_end(next);
        }
        let rt_free = self.rt_free();
        self.call_c(b, rt_free, &[block.into()]);
        b.br(done);
        b.to_end(done);
    }

    /// Frees each spare box the function still holds, before it returns.
    /// Every size's slots, built here when no `Unbox` has built them yet: a
    /// return block can come before the block of the `Unbox` that fills them.
    fn free_spares(&mut self, b: At<'ctx>) {
        let func = b.block().get_parent().or_ice("a block is in a function");
        let sizes: Vec<u32> = (self.reuse.iter())
            .filter(|r| r.func == func)
            .flat_map(|r| r.sizes.iter().map(|(s, _)| *s))
            .collect();
        for size in sizes {
            for slot in self.spare_slots(b, size).unwrap_or_default() {
                self.free_spare(b, slot);
            }
        }
    }

    /// Frees the block in `slot`, if it holds one.
    fn free_spare(&mut self, b: At<'ctx>, slot: PointerValue<'ctx>) {
        let p = self.ptr_ty();
        let spare = ptr(b.load(p, slot, Align::of(8), "reuse.left"));
        let none = b.is_null(spare, "reuse.empty");
        let func = b.block().get_parent().or_ice("a block is in a function");
        let free = self.ctx.append_basic_block(func, "reuse.free");
        let done = self.ctx.append_basic_block(func, "reuse.freed");
        b.cond_br(none, done, free);
        b.to_end(free);
        let rt_free = self.rt_free();
        self.call_c(b, rt_free, &[spare.into()]);
        b.br(done);
        b.to_end(done);
    }

    /// A **boxed** field's value: one block holding the field's bytes, and the
    /// pointer that goes where the field would have been.
    ///
    /// `stencil/emit.rs`'s `box_into` is the same three steps, and
    /// a boxed `counts::Field` is what releases and copies what this builds.
    fn box_value(
        &mut self,
        b: At<'ctx>,
        code: &ir::Code,
        field: ir::ValueId,
        slots: &[Slot],
        pieces: &[BasicValueEnum<'ctx>],
    ) -> PointerValue<'ctx> {
        let (_, size, align) = self.dest_shape(code, field);
        self.block_of(b, size, align, slots, pieces)
    }

    fn get_field(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        of: ir::ValueId,
        ty: ir::RecTy,
        field: FieldId,
    ) {
        let id = ty.id();
        let agg = of;
        let (slots, range) = {
            let r = self.reprs.of(self.program, id);
            (r.slots.clone(), r.field_range(field))
        };
        let owner = self.program.type_info(id).ty;
        let boxed = self
            .reprs
            .boxes(&owner, &self.program.types.field(ty, field));
        let whole = self.get(state, agg);
        if let (true, BasicValueEnum::PointerValue(base)) = (repr::in_memory(&slots), whole) {
            let at = self
                .reprs
                .of(self.program, id)
                .layout
                .fields
                .get(field)
                .bytes();
            let value = self.field_in_memory(state.b, code, dest, base, at, boxed);
            self.set(state, dest, value);
            return;
        }
        let (start, end) = range;
        let want = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        // A boxed field holds the block's pointer, so the value is the bytes it
        // names — one load per slot, `stencil/emit.rs`'s `unbox_from`.
        if boxed {
            let block = ptr(repr::slot_at(state.b, whole, start as u32));
            let (_, _, align) = self.dest_shape(code, dest);
            let value = self.load_value(state.b, block, &want, align);
            self.set(state, dest, value);
            return;
        }
        // Only the field's own slots: the rest of a wide struct is not read.
        let b = state.b;
        let value = self.read_once(state, whole, Read::Field(id, field), |this| {
            let taken = this.pieces_range(b, &slots, whole, start..end);
            this.assemble(b, &want, &taken)
        });
        self.set(state, dest, value);
    }

    /// `read` of `of`, a value in registers, built right after `of` is defined
    /// and once per function, so every later read is that one.
    ///
    /// A match is a chain of blocks each testing the same value, and `opt`'s
    /// first `SimplifyCFG` folds the chain into a `switch` only where each
    /// block holds nothing but the compare and the branch. A `zext` or an
    /// `extractvalue` of its own in every block left the chain to InstCombine,
    /// which asks every dominating branch about every compare: `n²` in the
    /// arms. `read` must be pure: it may move earlier.
    fn read_once(
        &mut self,
        state: &mut Function<'ctx>,
        of: BasicValueEnum<'ctx>,
        what: Read,
        read: impl FnOnce(&mut Self) -> BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        use inkwell::values::AsValueRef;
        let key = (of.as_value_ref() as usize, what);
        if let Some(done) = state.reads.get(&key) {
            return *done;
        }
        let b = state.b;
        let here = b.block();
        match of.as_instruction_value() {
            Some(def) => b.after(def),
            // An argument or a constant: the entry block has it, before its jump.
            None => b.before_terminator(state.entry),
        }
        let value = read(self);
        b.to_end(here);
        state.reads.insert(key, value);
        value
    }

    /// The field of type `dest` at byte `at` of a value held in memory at
    /// `base`.
    ///
    /// A field held in memory itself is the address inside `base`, shared and
    /// not copied: values are immutable, and `base` outlives every use of the
    /// field that its own uses do. A boxed field is the bytes its block names,
    /// copied out of the block, which the field's owner may free.
    fn field_in_memory(
        &mut self,
        b: At<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        base: PointerValue<'ctx>,
        at: u32,
        boxed: bool,
    ) -> BasicValueEnum<'ctx> {
        let (want, _, align) = self.dest_shape(code, dest);
        let p = b.byte_offset(base, i64::from(at), "fld");
        if boxed {
            let slot = Slot {
                offset: 0,
                ty: SlotTy::Scalar(Scalar::Ptr),
            };
            let block = ptr(self.load_one(b, p, slot, 8));
            return self.load_value(b, block, &want, align);
        }
        if repr::in_memory(&want) {
            return p.into();
        }
        self.load_value(b, p, &want, align)
    }

    fn get_tag(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        of: ir::ValueId,
        e: ir::EnumTy,
    ) {
        let id = e.id();
        let whole = self.get(state, of);
        let b = state.b;
        let tag = if repr::in_memory(&self.reprs.of(self.program, id).slots) {
            self.tag_of(b, e, whole)
        } else {
            self.read_once(state, whole, Read::Tag(id), |this| this.tag_of(b, e, whole))
        };
        self.set(state, dest, tag);
    }

    /// An enum's discriminant, from the value rather than from a `ValueId`.
    ///
    /// Split out of [`Unit::get_tag`] so that a `Result` this backend built for
    /// itself — the one a `foldResult` step answers — is read by the same three
    /// cases as one the IR named.
    fn tag_of(
        &mut self,
        b: At<'ctx>,
        e: ir::EnumTy,
        whole: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let i32t = self.ctx.i32_type();
        let r = self.reprs.of(self.program, e.id());
        let (slots, shape) = (r.slots.clone(), (r.layout.size, r.layout.align));
        match self.reprs.of_enum(self.program, e).repr {
            // The value *is* the tag; widen it to the `i32` the IR says a tag
            // is (`ir::Inst::GetTag`), and the width it is *stored* at stays
            // the layout table's answer.
            //
            // In registers the value is the tag or `{ tag, payload }`, never a
            // pointer, so a pointer is the value held in memory.
            EnumRepr::Bare { tag } | EnumRepr::Tagged { tag, .. } => {
                let slot = Slot {
                    offset: 0,
                    ty: SlotTy::Scalar(tag),
                };
                let tag = int(match whole {
                    BasicValueEnum::PointerValue(p) => {
                        self.load_one(b, p, slot, repr::memory_align(&slots))
                    }
                    _ => repr::slot_at(b, whole, 0),
                });
                b.zext(tag, i32t, "tag").into()
            }
            // The niche: `.None` is the pointer at `null_at` set to null, so
            // the tag is a null test and a `select` between the two variant
            // indices.
            //
            // Only `Option` has the niche: `.None` is the pointer set to null
            // and `.Some` is everything else. The pointer is read at its
            // offset, so a value in registers is spilled first, which `opt`
            // takes back out.
            EnumRepr::Niche { null_at, .. } => {
                let place = self.addressed(b, &slots, whole, shape);
                let p = self.place_pointer(b, &place, null_at.bytes());
                let is_null = b.is_null(p, "isnone");
                let some = i32t.const_int(VariantId::SOME.index() as u64, false);
                let none = i32t.const_int(VariantId::NONE.index() as u64, false);
                b.select(is_null, none, some, "tag")
            }
            EnumRepr::PointerNiche {
                empty_variant,
                box_variant,
                ..
            } => {
                let is_null = b.is_null(ptr(whole), "isnil");
                let empty = i32t.const_int(empty_variant.index() as u64, false);
                let boxed = i32t.const_int(box_variant.index() as u64, false);
                b.select(is_null, empty, boxed, "tag")
            }
        }
    }

    fn make_enum(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        e: ir::EnumTy,
        variant: VariantId,
        fields: &[ir::ValueId],
    ) {
        let moved: Vec<bool> = fields
            .iter()
            .map(|f| matches!(state.moves.get(f), Some(Some(_))))
            .collect();
        let parts: Vec<(Vec<Slot>, Vec<BasicValueEnum<'ctx>>)> = fields
            .iter()
            .map(|f| {
                if let Some(Some(block)) = state.moves.get(f) {
                    let slot = Slot {
                        offset: 0,
                        ty: SlotTy::Scalar(Scalar::Ptr),
                    };
                    return (vec![slot], vec![(*block).into()]);
                }
                let fs = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*f));
                let value = self.get(state, *f);
                // A field held in memory travels as its address.
                let pieces = if repr::in_memory(&fs) {
                    vec![value]
                } else {
                    self.pieces(state.b, &fs, value)
                };
                (fs, pieces)
            })
            .collect();
        // A boxed payload or a pointer-niche box variant is a heap block, so building it allocates.
        let is_niche_box = matches!(
            self.reprs.of_enum(self.program, e).repr,
            EnumRepr::PointerNiche { box_variant, .. } if variant == box_variant
        );
        if is_niche_box
            || self
                .boxed_payload(e.id(), variant)
                .iter()
                .any(|(boxed, _, _, _)| *boxed)
        {
            state.observed.allocates = true;
        }
        let value = self.build_variant(state.b, e, variant, &parts, &moved);
        self.set(state, dest, value);
    }

    /// One variant of an enum, from field pieces already in registers.
    ///
    /// A field held in memory is given as one piece, its address, and is
    /// copied rather than taken apart.
    ///
    /// The half of [`Unit::make_enum`] that does not need a `ValueId` for each
    /// field, so that a value this backend builds for itself — the `Option` a
    /// `find` answers, the `.Ok` a `foldResult` carries out — is built by the
    /// same three cases as one the IR named.
    ///
    /// A field `moved` names is given as the box it already is
    /// ([`Unit::moves`]), and goes into the variant as it is.
    fn build_variant(
        &mut self,
        b: At<'ctx>,
        e: ir::EnumTy,
        variant: VariantId,
        fields: &[(Vec<Slot>, Vec<BasicValueEnum<'ctx>>)],
        moved: &[bool],
    ) -> BasicValueEnum<'ctx> {
        let id = e.id();
        let slots = self.reprs.of(self.program, id).slots.clone();
        let enum_layout = self.reprs.of_enum(self.program, e);
        let offsets = enum_layout
            .variants
            .get(variant)
            .iter()
            .map(|a| a.bytes())
            .collect::<Vec<u32>>();
        let enum_repr = enum_layout.repr.clone();
        if repr::in_memory(&slots) {
            return self.variant_in_memory(
                b,
                id,
                (variant, moved),
                fields,
                &slots,
                &enum_repr,
                &offsets,
            );
        }
        match enum_repr {
            EnumRepr::Bare { tag } => {
                let t = repr::slot_type(self.ctx, SlotTy::Scalar(tag));
                match t {
                    BasicTypeEnum::IntType(t) => t.const_int(variant.index() as u64, false).into(),
                    other => other.const_zero(),
                }
            }
            // The payload *is* the value, and `.None` is it with the niche
            // pointer null. A zeroed register is the right `.None`: every
            // other slot of a `.None` is unobservable, and zero is the only
            // pattern that is not poison.
            EnumRepr::Niche { .. } => match fields.first() {
                Some((fs, pieces)) => self.assemble(b, fs, pieces),
                None => repr::register_type(self.ctx, &slots).const_zero(),
            },
            EnumRepr::PointerNiche {
                empty_variant,
                payload_size,
                payload_align,
                ..
            } => {
                if variant == empty_variant {
                    self.ptr_ty().const_null().into()
                } else {
                    let block = self.alloc_block(b, payload_size);
                    for ((fs, pieces), &at) in fields.iter().zip(&offsets) {
                        let into = b.byte_offset(block, i64::from(at), "pn.f");
                        let align = within(payload_align, at);
                        match (repr::in_memory(fs), pieces.as_slice()) {
                            (true, [one]) => self.store_value(b, into, fs, align, *one),
                            _ => self.store_slots(b, into, fs, align, pieces),
                        }
                    }
                    block.into()
                }
            }
            EnumRepr::Tagged { tag, .. } => {
                let tag_value = match repr::slot_type(self.ctx, SlotTy::Scalar(tag)) {
                    BasicTypeEnum::IntType(t) => t.const_int(variant.index() as u64, false).into(),
                    other => other.const_zero(),
                };
                // A **boxed** payload field is one pointer in the blob, not its
                // own words: the block holds the value and the variant holds
                // the block. `enum Chain { End, Link(Box) }` whose `Box` names
                // `Chain` back is the shape.
                let boxes = self.boxed_payload(id, variant);
                let mut owned: Vec<(Vec<Slot>, Vec<BasicValueEnum<'ctx>>)> =
                    Vec::with_capacity(fields.len());
                for (i, (fs, pieces)) in fields.iter().enumerate() {
                    match boxes.get(i).copied() {
                        Some((true, size, align, mask)) => {
                            let block = match (moved.get(i), pieces.as_slice()) {
                                (Some(true), [one]) => ptr(*one),
                                _ => self.block_of_part(b, (size, align, mask), fs, pieces),
                            };
                            owned.push((
                                vec![Slot {
                                    offset: 0,
                                    ty: SlotTy::Scalar(Scalar::Ptr),
                                }],
                                vec![block.into()],
                            ));
                        }
                        _ => owned.push((fs.clone(), pieces.clone())),
                    }
                }
                // Each blob holds the fields that start inside it; no field
                // crosses from one into the next (`repr::tagged`).
                let mut values = vec![tag_value];
                for part in slots.iter().skip(1) {
                    let (from, bytes) = (part.offset, part.ty.size());
                    let placed = owned.iter().zip(&offsets).flat_map(|((fs, pieces), at)| {
                        fs.iter().zip(pieces).filter_map(move |(slot, piece)| {
                            let to = at.saturating_add(slot.offset).checked_sub(from)?;
                            (to < bytes).then_some((to, *slot, *piece))
                        })
                    });
                    if let BasicTypeEnum::ArrayType(array) = repr::blob_type(self.ctx, bytes) {
                        let mut blob = array.const_zero();
                        for (within, slot, piece) in placed {
                            blob = repr::put_in_blob(self.ctx, b, blob, within, slot, piece);
                        }
                        values.push(blob.into());
                        continue;
                    }
                    let blob_ty = repr::int_type(self.ctx, bytes);
                    let mut blob: IntValue<'ctx> = blob_ty.const_zero();
                    for (within, slot, piece) in placed {
                        let bits = repr::slot_to_bits(self.ctx, b, slot, piece);
                        let widened = b.zext(bits, blob_ty, "pay.w");
                        let shift = u64::from(within).saturating_mul(8);
                        let moved = b.shl(widened, blob_ty.const_int(shift, false), "pay.sh");
                        blob = b.or(blob, moved, "pay");
                    }
                    values.push(blob.into());
                }
                self.assemble(b, &slots, &values)
            }
        }
    }

    /// [`Unit::build_variant`] for an enum held in memory: the tag stored, the
    /// payload area zeroed, and each field stored at its offset in a buffer of
    /// its own. The niche's `.Some` is its payload, so it is the payload's own
    /// address.
    #[allow(clippy::too_many_arguments)]
    fn variant_in_memory(
        &mut self,
        b: At<'ctx>,
        id: ir::TypeId,
        (variant, moved): (VariantId, &[bool]),
        fields: &[(Vec<Slot>, Vec<BasicValueEnum<'ctx>>)],
        slots: &[Slot],
        enum_repr: &EnumRepr,
        offsets: &[u32],
    ) -> BasicValueEnum<'ctx> {
        let payload = match *enum_repr {
            EnumRepr::Niche { .. } | EnumRepr::PointerNiche { .. } => {
                return match fields.first() {
                    Some((fs, pieces)) => match (repr::in_memory(fs), pieces.as_slice()) {
                        (true, [one]) => *one,
                        _ => self.assemble(b, fs, pieces),
                    },
                    None => self.zeroed(b, slots),
                };
            }
            EnumRepr::Tagged { payload, .. } => payload,
            EnumRepr::Bare { .. } => 0,
        };
        let buf = self.value_buffer(b, slots);
        self.store_tag(b, buf, enum_repr, HEAP_ALIGN, variant);
        // The bytes no field of this variant covers are zero, as the register
        // form's blob is: nothing reads them, and zero is the one pattern that
        // is the same however it is read. An enum held in memory is a wide
        // payload behind a tag.
        let area = repr::padded(slots).saturating_sub(payload);
        let area_p = b.byte_offset(buf, i64::from(payload), "pay.p");
        let bytes = self.ctx.i64_type().const_int(u64::from(area), false);
        let zero = self.ctx.i8_type().const_zero();
        b.memset(area_p, Align::of(within(HEAP_ALIGN, payload)), zero, bytes);
        let boxes = self.boxed_payload(id, variant);
        for (i, ((fs, pieces), &at)) in fields.iter().zip(offsets).enumerate() {
            let into = b.byte_offset(buf, i64::from(at), "pay.f");
            let align = within(HEAP_ALIGN, at);
            match (
                boxes.get(i).copied(),
                repr::in_memory(fs),
                pieces.as_slice(),
            ) {
                (Some((true, size, falign, mask)), _, _) => {
                    let block = match (moved.get(i), pieces.as_slice()) {
                        (Some(true), [one]) => ptr(*one),
                        _ => self.block_of_part(b, (size, falign, mask), fs, pieces),
                    };
                    let slot = [Slot {
                        offset: 0,
                        ty: SlotTy::Scalar(Scalar::Ptr),
                    }];
                    self.store_slots(b, into, &slot, align, &[block.into()]);
                }
                (_, true, [one]) => self.store_value(b, into, fs, align, *one),
                _ => self.store_slots(b, into, fs, align, pieces),
            }
        }
        buf.into()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the `GetPayload` instruction's operands, its enum among them"
    )]
    fn get_payload(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        of: ir::ValueId,
        e: ir::EnumTy,
        variant: VariantId,
        field: FieldId,
    ) {
        let slots = self.reprs.of(self.program, e.id()).slots.clone();
        let layout = self.reprs.of_enum(self.program, e);
        let at = layout.variants.get(variant).get(field).bytes();
        let enum_repr = layout.repr.clone();
        let whole = self.get(state, of);
        let want = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let head = self.program.types.enum_head(e);
        let boxed = self
            .reprs
            .boxes(&head.ty, &head.payload(self.tables, variant, field));
        if let (true, BasicValueEnum::PointerValue(base)) = (repr::in_memory(&slots), whole) {
            let value = match enum_repr {
                // `.Some`'s payload is the whole value (`layout::build_enum`).
                EnumRepr::Niche { .. } => whole,
                _ => self.field_in_memory(state.b, code, dest, base, at, boxed),
            };
            self.set(state, dest, value);
            return;
        }
        // A boxed payload is one pointer in the blob, and the value is the
        // bytes it names: take the pointer the way any other payload field is
        // taken, then load through it (`stencil/emit.rs`'s `unbox_from`).
        let read = if boxed {
            vec![Slot {
                offset: 0,
                ty: SlotTy::Scalar(Scalar::Ptr),
            }]
        } else {
            want.clone()
        };
        let taken = self.payload_of(state.b, &enum_repr, at, &read, whole);
        let value = if boxed {
            let (_, _, align) = self.dest_shape(code, dest);
            self.load_value(state.b, ptr(taken), &want, align)
        } else {
            taken
        };
        self.set(state, dest, value);
    }

    /// `Inst::Unbox`: the boxed payload field's value, which takes the box's
    /// count. A box nothing else holds is freed without touching what is in
    /// it, since its counts are the value's now. A shared one gives the value
    /// counts of its own and is released, which never reaches zero unless
    /// another thread let go of it at the same time, and then its glue runs.
    #[allow(
        clippy::too_many_arguments,
        reason = "the `Unbox` instruction's operands, its enum among them"
    )]
    fn unbox(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        of: ir::ValueId,
        e: ir::EnumTy,
        variant: VariantId,
        field: FieldId,
    ) {
        let slots = self.reprs.of(self.program, e.id()).slots.clone();
        let layout = self.reprs.of_enum(self.program, e);
        let at = layout.variants.get(variant).get(field).bytes();
        let enum_repr = layout.repr.clone();
        let whole = self.get(state, of);
        let want = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let head = self.program.types.enum_head(e);
        let field_ty = head.payload(self.tables, variant, field);
        let (_, size, align) = self.dest_shape(code, dest);
        let b = state.b;
        let word = self.ctx.i64_type();
        let pointer = Slot {
            offset: 0,
            ty: SlotTy::Scalar(Scalar::Ptr),
        };
        let block = match (repr::in_memory(&slots), whole) {
            (true, BasicValueEnum::PointerValue(base)) => {
                let p = b.byte_offset(base, i64::from(at), "unbox.at");
                ptr(self.load_one(b, p, pointer, 8))
            }
            _ => ptr(self.payload_of(b, &enum_repr, at, &[pointer], whole)),
        };
        if let Some(moved) = state.moves.get_mut(&dest) {
            *moved = Some(block);
            state.observed.opaque = true;
            return;
        }
        // A value held in memory is copied out first: the box it was read
        // from may be gone before its last read.
        let value = if repr::in_memory(&want) {
            let buf = self.value_buffer(b, &want);
            let bytes = word.const_int(u64::from(size), false);
            b.memcpy(
                buf,
                Align::of(HEAP_ALIGN),
                block,
                Align::of(align.max(1)),
                bytes,
            );
            buf.into()
        } else {
            self.load_value(b, block, &want, align)
        };
        self.set(state, dest, value);
        state.observed.opaque = true;
        let rc_at = b.byte_offset(block, i64::from(HEADER_RC_OFFSET), "unbox.rcp");
        let rc = b.load_int(word, rc_at, Align::of(8), "unbox.rc");
        let cap_at = b.byte_offset(block, i64::from(HEADER_CAP_OFFSET), "unbox.capp");
        let cap = b.load_int(word, cap_at, Align::of(8), "unbox.cap");
        let marked = match self.shared_mask(b, "unbox") {
            Some(mask) => b.or(cap, mask, "unbox.marked"),
            None => cap,
        };
        let one = word.const_int(1, false);
        let sole = b.icmp(IntPredicate::EQ, rc, one, "unbox.one");
        // Every flag clear: a block kept for reuse ([`Reuse`]) has a new
        // block's header. An arena's block is the arena's to give back, and a
        // settled one vouches for contents the reuse replaces.
        let flags = !CAP_MASK;
        let unmarked = b.icmp(
            IntPredicate::EQ,
            b.and(marked, word.const_int(flags, false), "unbox.mark"),
            word.const_zero(),
            "unbox.unmarked",
        );
        let unique = b.and(sole, unmarked, "unbox.unique");
        let take = self.ctx.append_basic_block(state.value, "unbox.take");
        let keep = self.ctx.append_basic_block(state.value, "unbox.keep");
        let done = self.ctx.append_basic_block(state.value, "unbox.done");
        b.cond_br(unique, take, keep);
        b.to_end(take);
        let box_size = self
            .boxed_payload(e.id(), variant)
            .get(field.index())
            .map_or(size, |(_, s, _, _)| *s);
        match self.spare_slots(b, box_size) {
            Some(slots) => self.keep_spare(b, &slots, block),
            None => {
                let free = self.rt_free();
                self.call_c(b, free, &[block.into()]);
            }
        }
        b.br(done);
        b.to_end(keep);
        self.rc(state, code, dest, Count::Retain);
        let glue = self.glue(Op::Release, &field_ty).map(function_pointer);
        self.decref_pointer(state, block, Counted::NonNull, glue, None);
        state.b.br(done);
        state.b.to_end(done);
    }

    /// One variant field, from the value rather than from a `ValueId`.
    ///
    /// Split out of [`Unit::get_payload`] for [`Unit::tag_of`]'s reason: the
    /// `.Ok` a `foldResult` step answers is a value this backend built, and
    /// taking it apart is the same three cases.
    #[allow(clippy::too_many_arguments)]
    fn payload_of(
        &mut self,
        b: At<'ctx>,
        enum_repr: &EnumRepr,
        at: u32,
        want: &[Slot],
        whole: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        match *enum_repr {
            // A payload area of no bytes has no fields to project; the result
            // is zero-sized by construction.
            EnumRepr::Bare { .. } => self.assemble(b, want, &[]),
            // `.Some`'s payload is the whole value (`layout::build_enum`).
            EnumRepr::Niche { .. } => whole,
            EnumRepr::PointerNiche { payload_align, .. } => {
                let p = b.byte_offset(ptr(whole), i64::from(at), "pn.at");
                self.load_value(b, p, want, within(payload_align, at))
            }
            EnumRepr::Tagged { payload, head, .. } => {
                // `get_payload` reads an enum held in memory there, so this
                // one is in registers. A field past the packed ones is in the
                // second blob when there are two (`repr::tagged`).
                let mut taken = Vec::with_capacity(want.len());
                for slot in want {
                    let to = at.saturating_add(slot.offset);
                    let (index, from) = if head > payload && to >= head {
                        (2, repr::body_at(head))
                    } else {
                        (1, payload)
                    };
                    let blob = repr::slot_at(b, whole, index);
                    let within = to.saturating_sub(from);
                    if let BasicValueEnum::ArrayValue(blob) = blob {
                        taken.push(repr::take_from_blob(self.ctx, b, blob, within, *slot));
                        continue;
                    }
                    let blob = int(blob);
                    let shift = u64::from(within).saturating_mul(8);
                    let moved = b.lshr(blob, blob.get_type().const_int(shift, false), "pay.sh");
                    let narrow = repr::int_type(self.ctx, slot.ty.size());
                    let cut = b.trunc(moved, narrow, "pay.cut");
                    taken.push(repr::slot_from_bits(self.ctx, b, *slot, cut));
                }
                self.assemble(b, want, &taken)
            }
        }
    }

    /// The empty `[T]`: `{ null, 0 }`, and **not a block**.
    ///
    /// The null descriptor `cli/runtime/list.rs`'s `block` answers, which the
    /// stencil backend already writes as two immediates: an empty `[T]`
    /// allocates nothing, which is what makes `list.empty` free. `repr.rs`
    /// marks a list's `ptr` `Counted::Nullable` for exactly this reason and
    /// says so at length: a runtime entry that can answer an empty list already
    /// hands one back — `xs.slice(ctx, 2, 2)` — so the null test is in every
    /// `incref` and `decref` of a list whether or not this arm ever produces
    /// one.
    ///
    /// This used to call `buri_rt_alloc(0)`, on the reasoning that `ptr` had to
    /// be a real payload start because `repr.rs` claimed `NonNull`. It does
    /// not claim that, and the zero-byte block was not free: it is a block the
    /// heap check counts, so a program with a *shared* under-decrement over an
    /// empty list leaked one block here and none on the debug backend. The
    /// backends now account for the same program identically, which is what
    /// `cli/tests/fuzz.rs`'s ownership search compares.
    fn empty_list(&mut self, b: At<'ctx>, ty: ir::Type) -> BasicValueEnum<'ctx> {
        let slots = repr::ir_slots(&mut self.reprs, self.program, ty);
        let values = [
            self.ptr_ty().const_null().into(),
            self.ctx.i64_type().const_zero().into(),
        ];
        self.assemble(b, &slots, &values)
    }

    /// `[T]` of exactly these elements: **one allocation**, `16 + n *
    /// stride(T)` charged, elements stored contiguously.
    ///
    /// **No elements is no allocation** — [`Unit::empty_list`].
    fn make_array(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        list: ir::ListTy,
        elems: &[ir::ValueId],
    ) {
        let id = list.id();
        if elems.is_empty() {
            let value = self.empty_list(state.b, ir::Type::Agg(ir::Agg::List(list)));
            self.set(state, dest, value);
            return;
        }
        let list_slots = self.reprs.of(self.program, id).slots.clone();
        let element = self.program.types.elem(list);
        let (stride, element_slots, element_align) = {
            let r = self.reprs.of_ty(&element);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        let bytes = u64::from(stride).saturating_mul(elems.len() as u64);
        let values: Vec<BasicValueEnum<'ctx>> = elems.iter().map(|e| self.get(state, *e)).collect();
        if !state.owned.safe.contains(&dest) {
            if let Some(block) = self.immortal_list(state.b, &element_slots, bytes, &values) {
                let len = self.ctx.i64_type().const_int(elems.len() as u64, false);
                let value = self.assemble(state.b, &list_slots, &[block.into(), len.into()]);
                self.set(state, dest, value);
                return;
            }
        }
        let block = if state.stack_arrays.contains(&dest) {
            // Entry-block buffer with an explicit 16-byte immortal/shared
            // header immediately before the payload, so even if anything ever
            // inspects `ptr - 16`, it sees `IMMORTAL` and `SHARED | SETTLED`.
            let total = HEADER_BYTES.saturating_add(bytes as u32);
            let raw = state.b.entry_buffer(total, Align::of(HEAP_ALIGN));
            let word = self.ctx.i64_type();
            let cap_ptr = state.b.byte_offset(raw, 8, "stack.cap");
            state
                .b
                .store(raw, word.const_int(IMMORTAL, false), Align::of(16));
            state.b.store(
                cap_ptr,
                word.const_int(bytes | CAP_SHARED_FLAG | CAP_SETTLED_FLAG, false),
                Align::of(8),
            );
            state
                .b
                .byte_offset(raw, i64::from(HEADER_BYTES), "stack.list")
        } else {
            state.observed.allocates = true;
            let size = self.ctx.i64_type().const_int(bytes, false);
            self.alloc(state.b, size, "list")
        };
        for (i, value) in values.into_iter().enumerate() {
            let at = u64::from(stride).saturating_mul(i as u64);
            let p = state.b.byte_offset(block, at as i64, "elem");
            self.store_value(state.b, p, &element_slots, element_align, value);
        }
        let len = self.ctx.i64_type().const_int(elems.len() as u64, false);
        let values = [block.into(), len.into()];
        let value = self.assemble(state.b, &list_slots, &values);
        self.set(state, dest, value);
    }

    /// Small, fixed-size non-empty `MakeArray`s of uncounted elements whose
    /// only uses in `code` are strictly read-only, non-escaping reads plus
    /// local `DecRef`s.
    ///
    /// A candidate never escapes into a struct, enum, closure, list, return,
    /// block argument, user call, `IncRef`, or mutating/escaping runtime call,
    /// so it can live in an entry-block `alloca` with no heap allocation and no
    /// `DecRef`.
    fn stack_arrays(&mut self, code: &ir::Code) -> Set<ir::ValueId> {
        let mut candidates: Set<ir::ValueId> = Set::default();
        for block in code.blocks() {
            for inst in &block.insts {
                let ir::Inst::MakeArray { dest, ty, elems } = inst else {
                    continue;
                };
                if elems.is_empty() || elems.len() > STACK_ARRAY_MAX_ELEMS {
                    continue;
                }
                let element = self.program.types.elem(*ty);
                if self.reprs.counted_type(&element) {
                    continue;
                }
                let stride = self.reprs.of_ty(&element).layout.stride;
                let bytes = u64::from(stride).saturating_mul(elems.len() as u64);
                if bytes <= STACK_ARRAY_MAX_BYTES {
                    candidates.insert(*dest);
                }
            }
        }
        if candidates.is_empty() {
            return candidates;
        }
        let mut operands = Vec::new();
        let mut has_read: Set<ir::ValueId> = Set::default();
        for block in code.blocks() {
            for inst in &block.insts {
                operands.clear();
                inst.operands(&mut operands);
                if !operands.iter().any(|v| candidates.contains(v)) {
                    continue;
                }
                let allowed = match inst {
                    ir::Inst::DecRef { .. } | ir::Inst::ArrayLen { .. } => true,
                    ir::Inst::ArrayGet { array, .. } => {
                        has_read.insert(*array);
                        true
                    }
                    _ => match self.row_of(inst) {
                        Some((Route::OpenCoded("list.length"), _, _, _)) => true,
                        Some((Route::Row(entry), _, _, _)) if entry.key == "str.fromChars" => {
                            for v in &operands {
                                has_read.insert(*v);
                            }
                            true
                        }
                        _ => false,
                    },
                };
                if !allowed {
                    for v in &operands {
                        candidates.remove(v);
                    }
                }
            }
            if let ir::Term::Return(v) = block.term {
                candidates.remove(&v);
            }
            for target in block.term.targets() {
                for v in &target.args {
                    candidates.remove(v);
                }
            }
        }
        candidates.retain(|v| has_read.contains(v));
        candidates
    }

    /// A list literal whose elements are all constant numbers, as a block of
    /// this unit's data rather than an allocation: a header with the count
    /// `IMMORTAL`, then the elements. Answers the payload, or `None` where an
    /// element isn't a lone constant `I8` to `I64`, `F32` or `F64`, which
    /// fills its stride.
    ///
    /// A table such as sha256's round constants, read in a loop, was an
    /// allocation, a copy of every element and a free on each pass. Nothing
    /// writes into it: every write in place first tests the count for 1, and
    /// a copy of it is a fresh block. The global stays writable, because an
    /// `incref` stores the saturated count back, `IMMORTAL` over itself, as
    /// the runtime's own immortal blocks allow (`buri_rt_fieldless`).
    fn immortal_list(
        &mut self,
        b: At<'ctx>,
        element_slots: &[Slot],
        bytes: u64,
        values: &[BasicValueEnum<'ctx>],
    ) -> Option<PointerValue<'ctx>> {
        let [Slot {
            offset: 0,
            ty: SlotTy::Scalar(scalar),
        }] = element_slots
        else {
            return None;
        };
        // Each value has the slot's type, so it reads as that type's constant.
        let ints = || {
            values
                .iter()
                .map(|v| Some(v.into_int_value()).filter(|i| i.is_const()))
                .collect::<Option<Vec<_>>>()
        };
        let floats = || {
            values
                .iter()
                .map(|v| Some(v.into_float_value()).filter(|f| f.is_const()))
                .collect::<Option<Vec<_>>>()
        };
        let payload = match scalar {
            Scalar::I8 => self.ctx.i8_type().const_array(&ints()?),
            Scalar::I16 => self.ctx.i16_type().const_array(&ints()?),
            Scalar::I32 => self.ctx.i32_type().const_array(&ints()?),
            Scalar::I64 => self.ctx.i64_type().const_array(&ints()?),
            Scalar::F32 => self.ctx.f32_type().const_array(&floats()?),
            Scalar::F64 => self.ctx.f64_type().const_array(&floats()?),
            _ => return None,
        };
        let word = self.ctx.i64_type();
        let init = self.ctx.const_struct(
            &[
                word.const_int(IMMORTAL, false).into(),
                word.const_int(bytes, false).into(),
                payload.into(),
            ],
            false,
        );
        let global = self.module.add_global(init.get_type(), None, "buri.list");
        global.set_initializer(&init);
        global.set_linkage(Linkage::Private);
        global.set_alignment(HEAP_ALIGN);
        Some(b.byte_offset(
            global.as_pointer_value(),
            i64::from(HEADER_BYTES),
            "list.lit",
        ))
    }

    /// `[a, b, ..rest]`'s `rest`: a fresh block holding the elements from
    /// `from` to the end.
    ///
    /// `middle::lower` emits this for a rest pattern and for nothing else, and
    /// the bounds are already decided: the arm this instruction is in was
    /// entered by a length test, so `from <= len` holds and the count cannot go
    /// negative. That is the same promise `Unit::array_get` runs on.
    ///
    /// **A copy and not a view.** `cli/runtime/value.rs` states the rule this
    /// rests on — a `[T]` is never a view, so `ptr` is always a payload start
    /// and the header is at `ptr - 16` — so a slice that pointed into the
    /// middle of the source's block would have no header at all, and the first
    /// `decref` of it would read sixteen bytes of somebody's elements as a
    /// reference count. The `Allocator` bound on every list producer in `list.buri`
    /// is the language saying the same thing.
    ///
    /// The elements are **retained**, because the copy is a second owner of
    /// whatever each of them holds. Both halves of that pair are this backend's
    /// own — this retain, and the release the result's own glue does — so the
    /// question asked is [`Reprs::counted_type`] and not `middle::rc`'s.
    fn array_slice(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (array, list): (ir::ValueId, ir::ListTy),
        from: ir::ValueId,
    ) {
        let word = self.ctx.i64_type();
        let list_ty = code.ty_of(array);
        let element = self.program.types.elem(list);
        let (stride, align) = {
            let r = self.reprs.of_ty(&element);
            (r.layout.stride, r.layout.align.max(1))
        };
        let slots = repr::ir_slots(&mut self.reprs, self.program, list_ty);
        let value = self.get(state, array);
        let [base, len] = repr::disassemble_n(state.b, value);
        let (base, len) = (ptr(base), int(len));
        let start = int(self.get(state, from));
        let b = state.b;
        let count = b.sub(len, start, "slice.n");
        let stride_v = word.const_int(u64::from(stride), false);
        let bytes = b.mul(count, stride_v, "slice.bytes");
        let block = self.heap(state, bytes, "slice");
        let src = self.elem_at(b, base, start, stride, "slice.from");
        let align = Align::of(align);
        b.memcpy(block, align, src, align, bytes);
        if self.reprs.counted_type(&element) {
            self.each_element(state, block, count, stride, &element, Op::Retain);
        }
        let out = repr::assemble(self.ctx, b, &slots, &[block.into(), count.into()]);
        self.set(state, dest, out);
    }

    /// [`Unit::array_slice`] over a list the slice takes the count of
    /// (`middle::slices`), through `buri_rt_list_slice_owned`, which drops the
    /// head in place where nothing else holds the list.
    fn array_slice_owned(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (array, list): (ir::ValueId, ir::ListTy),
        from: ir::ValueId,
    ) {
        let element = self.program.types.elem(list);
        let stride = self.reprs.of_ty(&element).layout.stride;
        let value = self.get(state, array);
        let [base, len] = repr::disassemble_n(state.b, value);
        let start = self.get(state, from);
        let null = self.ptr_ty().const_null();
        let retain = self
            .glue(Op::Retain, &element)
            .map_or(null, function_pointer);
        let release = self
            .glue(Op::Release, &element)
            .map_or(null, function_pointer);
        let word = self.ctx.i64_type();
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![
            base.into(),
            len.into(),
            start.into(),
            word.const_int(u64::from(stride), false).into(),
            retain.into(),
            release.into(),
        ];
        self.call_out(state, code, dest, "buri_rt_list_slice_owned", &mut argv);
    }

    /// An element, with the bounds check already done: every emission site is
    /// guarded by a comparison against `ArrayLen` in a dominating block, which
    /// is what `list.get`'s `Option` return means in the source.
    fn array_get(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        array: ir::ValueId,
        list: ir::ListTy,
        index: ir::ValueId,
    ) {
        let read = self.element_at(state, array, list, index);
        let (stride, slots, align) = {
            let r = self.reprs.of_ty(&read.element);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        // Copied out of the block: the list may be released while the element
        // is still in use.
        if repr::in_memory(&slots) {
            let at = self.elem_at(state.b, read.base, read.index, stride, "elem");
            let value = self.load_value(state.b, at, &slots, align);
            self.set(state, dest, value);
            return;
        }
        let (element_slots, taken) =
            self.load_element(state.b, read.base, read.index, &read.element);
        let value = self.assemble(state.b, &element_slots, &taken);
        self.set(state, dest, value);
    }

    /// A block of `len` elements for a loop to fill, whose `cap` header is
    /// exactly that — which is what makes `cap / stride` the element count the
    /// drop glue walks.
    fn array_alloc(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        list: ir::ListTy,
        len: ir::ValueId,
    ) {
        let ir_ty = ir::Type::Agg(ir::Agg::List(list));
        let element = self.program.types.elem(list);
        let stride = self.reprs.of_ty(&element).layout.stride;
        let n = int(self.get(state, len));
        let word = self.ctx.i64_type();
        let stride_v = word.const_int(u64::from(stride), false);
        let bytes = state.b.mul(n, stride_v, "alloc.bytes");
        let block = self.heap(state, bytes, "alloc");
        let slots = repr::ir_slots(&mut self.reprs, self.program, ir_ty);
        let value = self.assemble(state.b, &slots, &[block.into(), n.into()]);
        self.set(state, dest, value);
    }

    /// One element stored into a block [`Unit::array_alloc`] made: the value
    /// moves in, so there is nothing to retain.
    fn array_set(
        &mut self,
        state: &mut Function<'ctx>,
        array: ir::ValueId,
        list: ir::ListTy,
        index: ir::ValueId,
        value: ir::ValueId,
    ) {
        let read = self.element_at(state, array, list, index);
        let (stride, slots, align) = {
            let r = self.reprs.of_ty(&read.element);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        let into = self.elem_at(state.b, read.base, read.index, stride, "set.at");
        let v = self.get(state, value);
        self.store_value(state.b, into, &slots, align, v);
    }

    /// The first `len` elements of a block a loop filled, copied into one exact
    /// block. The source goes back without its elements being walked: they
    /// *moved*, and its count is the one the allocation gave it.
    ///
    /// A copy rather than the block kept with spare slots, because this
    /// backend's `alloc` does not zero, and `filter` keeping a few of many
    /// elements would otherwise hold the whole source's size.
    fn array_prefix(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        array: ir::ValueId,
        list: ir::ListTy,
        len: ir::ValueId,
    ) {
        let ir_ty = ir::Type::Agg(ir::Agg::List(list));
        let element = self.program.types.elem(list);
        let (stride, align) = {
            let r = self.reprs.of_ty(&element);
            (r.layout.stride, r.layout.align.max(1))
        };
        let slots = repr::ir_slots(&mut self.reprs, self.program, ir_ty);
        let source = self.get(state, array);
        let [scratch, _] = repr::disassemble_n(state.b, source);
        let scratch = ptr(scratch);
        let kept = int(self.get(state, len));
        let word = self.ctx.i64_type();
        let b = state.b;
        let stride_v = word.const_int(u64::from(stride), false);
        let bytes = b.mul(kept, stride_v, "prefix.bytes");
        let out = self.heap(state, bytes, "prefix");
        let align = Align::of(align);
        b.memcpy(out, align, scratch, align, bytes);
        let free = self.rt_free();
        self.call_c(b, free, &[scratch.into()]);
        let value = self.assemble(b, &slots, &[out.into(), kept.into()]);
        self.set(state, dest, value);
    }

    /// The block, the index and the element type of one `[T]` read.
    fn element_at(
        &mut self,
        state: &mut Function<'ctx>,
        array: ir::ValueId,
        list_ty: ir::ListTy,
        index: ir::ValueId,
    ) -> ElementRead<'ctx> {
        let element = self.program.types.elem(list_ty);
        let list = self.get(state, array);
        let [base, _] = repr::disassemble_n(state.b, list);
        let base = ptr(base);
        let i = int(self.get(state, index));
        ElementRead {
            base,
            index: i,
            element,
        }
    }

    /// The element type of a value's type, where it is a list.
    fn list_element(&self, ty: ir::Type) -> Option<Ty> {
        match ty {
            ir::Type::Agg(ir::Agg::List(l)) => Some(self.program.types.elem(l)),
            _ => None,
        }
    }

    /// The element at `i`: the slots it is made of, and the pieces loaded out
    /// of the block. The load half of [`Unit::array_get`], and total — every
    /// precondition is its caller's.
    fn load_element(
        &mut self,
        b: At<'ctx>,
        base: PointerValue<'ctx>,
        i: IntValue<'ctx>,
        element: &Ty,
    ) -> (Vec<Slot>, Vec<BasicValueEnum<'ctx>>) {
        let (stride, element_slots, element_align) = {
            let r = self.reprs.of_ty(element);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        let at = self.elem_at(b, base, i, stride, "elem");
        let mut taken = Vec::with_capacity(element_slots.len());
        for slot in &element_slots {
            let p = b.byte_offset(at, i64::from(slot.offset), "sl");
            let ty = repr::slot_type(self.ctx, slot.ty);
            let align = Align::of(repr::access_align(element_align, *slot));
            taken.push(b.load(ty, p, align, "load"));
        }
        (element_slots, taken)
    }

    /// `{ code, env }`, with the two additions the
    /// flattened calling convention forces — see this file's header.
    ///
    /// `code` is **always** a thunk, never the lifted lambda: the lambda takes
    /// its environment as an aggregate parameter, which is that aggregate's
    /// *leaves*, and a call site holding a closure has
    /// only a pointer. The same shape covers a capture-free lambda, which
    /// `middle::closures` has already turned into a plain `FuncRef` — it still
    /// gets a thunk, because the call site cannot know which of the two it is
    /// holding.
    ///
    /// The rejected alternative was to make `code` the lambda and pass the
    /// environment's leaves at the call site. That needs the *caller* to know
    /// the capture layout, which is exactly what `Ty::Fn` does not record.
    fn make_closure(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        func: FuncIdx,
        env: Option<ir::Env>,
    ) {
        let thunk = self.thunk(func, env.map(|e| e.ty));
        let env_ptr = match env {
            None => self.ptr_ty().const_null(),
            Some(e) => self.build_env(state, code, e.value),
        };
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let values = [function_pointer(thunk).into(), env_ptr.into()];
        let value = self.assemble(state.b, &slots, &values);
        self.set(state, dest, value);
    }

    /// The environment block: its own drop glue in the first word, the
    /// environment record at [`ENV_FIELDS`].
    ///
    /// `Ty::Fn` does not record what was captured, so a `decref` of a closure
    /// has no type from which to derive the function that releases the
    /// environment's contents. The block therefore carries that function
    /// pointer itself and one universal glue reads it ([`Unit::build_env_glue`]).
    /// Eight bytes per closure, against a closure that could not be freed.
    fn build_env(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        env: ir::ValueId,
    ) -> PointerValue<'ctx> {
        let b = state.b;
        let (slots, size, align) = self.dest_shape(code, env);
        let bytes = u64::from(size.saturating_add(ENV_FIELDS));
        state.observed.allocates = true;
        let bytes = self.ctx.i64_type().const_int(bytes, false);
        let block = self.alloc(state.b, bytes, "env");
        let captured = self.type_of(code.ty_of(env));
        let glue = captured
            .and_then(|t| self.glue(Op::Release, &t))
            .map(function_pointer)
            .unwrap_or_else(|| self.ptr_ty().const_null());
        state.b.store(block, glue, Align::of(8));
        // The second word: what copies the record, for the same reason the
        // first exists (`ENV_FIELDS`).
        let copy = captured
            .and_then(|t| self.glue(Op::Copy, &t))
            .map(function_pointer)
            .unwrap_or_else(|| self.ptr_ty().const_null());
        let copy_at = b.byte_offset(block, i64::from(ENV_COPY_WORD), "env.copy");
        state.b.store(copy_at, copy, Align::of(8));
        let record = b.byte_offset(block, i64::from(ENV_FIELDS), "env.rec");
        let value = self.get(state, env);
        self.store_value(b, record, &slots, align, value);
        block
    }

    // -- calls --------------------------------------------------------------

    fn flatten_args(
        &mut self,
        state: &Function<'ctx>,
        code: &ir::Code,
        args: &[ir::ValueId],
    ) -> Vec<BasicMetadataValueEnum<'ctx>> {
        let mut out = Vec::new();
        for a in args {
            let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*a));
            let value = self.get(state, *a);
            self.push_arg(state.b, &mut out, &slots, value);
        }
        out
    }

    fn bind_results(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        result: Option<BasicValueEnum<'ctx>>,
    ) {
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        // A result held in memory is already the buffer the call wrote.
        if let (true, Some(v)) = (repr::in_memory(&slots), result) {
            self.set(state, dest, v);
            return;
        }
        let pieces = match result {
            Some(v) => self.pieces(state.b, &slots, v),
            None => Vec::new(),
        };
        let value = self.assemble(state.b, &slots, &pieces);
        self.set(state, dest, value);
    }

    fn call(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        func: FuncIdx,
        args: &[ir::ValueId],
    ) {
        // A direct call to a function whose body is a runtime key is a call
        // into `cli/runtime`, not a call to a Buri
        // function — the backend declares the import and defines nothing.
        let f = self.func(func);
        if let Some(r) = f.runtime() {
            let route = *self.routes.bodies.get(r.key);
            self.call_intrinsic(state, code, dest, route, r.answer, args);
            return;
        }
        // A value the caller keeps, lent ([`Unit::lends`]); else a list held
        // once, handed to a callee that would take it over.
        let held = (self.callee_facts(func).and_then(|facts| facts.taken))
            .filter(|at| args.get(*at).is_some_and(|a| state.owned.safe.contains(a)));
        let variant = (state.lending.map(Variant::Lent)).or(held.map(Variant::Held));
        let callee = match variant {
            Some(variant) => self.held_variant(func, variant),
            None => self.declare(func),
        };
        let sig = self.machine_of(&f.sig);
        let ret = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let argv = self.flatten_args(state, code, args);
        let callee = if self.observed.get(func).recurses {
            Callee::Recursive(callee)
        } else {
            Callee::Direct(callee)
        };
        let result = self.machine_call(state.b, callee, &sig, &ret, argv);
        if f.facts.can_abort {
            state.observed.aborts = true;
        }
        if matches!(f.facts.purity, ir::Purity::Effectful) {
            state.observed.opaque = true;
        }
        if matches!(f.facts.purity, ir::Purity::Allocating) {
            state.observed.allocates = true;
        }
        self.bind_results(state, code, dest, result);
    }

    /// A call through a closure value: take `code`, call it with `env` first.
    ///
    /// The callee is a thunk ([`Unit::make_closure`]), so its signature is
    /// `(ptr env, args-leaves...) -> rets` and the environment is passed even
    /// where it is null — the two thunk shapes have to be call-compatible,
    /// because which one a value holds is a run-time fact.
    fn call_indirect(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        callee: ir::ValueId,
        args: &[ir::ValueId],
    ) {
        let value = self.get(state, callee);
        let [target, env] = repr::disassemble_n(state.b, value);
        let (target, env) = (ptr(target), ptr(env));
        let params: Vec<Vec<Slot>> = args
            .iter()
            .map(|a| repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*a)))
            .collect();
        let ret = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let sig = repr::Machine::of(&params, ret.clone());
        let ty = self.machine_type(&sig, 1);
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![env.into()];
        argv.extend(self.flatten_args(state, code, args));
        let result = self.machine_call(state.b, Callee::Indirect(ty, target), &sig, &ret, argv);
        // An indirect callee's effects are not known here, so the caller keeps
        // the default `memory(readwrite)` rather than a claim it cannot back.
        state.observed.opaque = true;
        self.bind_results(state, code, dest, result);
    }

    /// One intrinsic, by the route [`route::Routes::of`] resolved its key to.
    ///
    /// A generator answers `false` for an argument list it does not take,
    /// which `middle::lower` never writes; its destination is then left
    /// unbound.
    fn call_intrinsic(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        route: Route<'_>,
        answer: ir::Answer,
        args: &[ir::ValueId],
    ) {
        match route {
            Route::Numeric(from, op) => {
                self.numeric(state, code, dest, (from, op), answer, args);
            }
            Route::CopyOut => {
                self.copy_out(state, code, dest, args);
            }
            Route::Leaf(prim, op) => {
                self.leaf(state, code, dest, prim, op, args);
            }
            Route::Bits(op) => {
                self.bits(state, dest, op, args);
            }
            Route::OpenCoded(key) => {
                self.open_coded(state, code, dest, key, args);
            }
            Route::Derived(leaf, prim) => {
                self.derived(state, code, dest, (leaf, prim), answer, args);
            }
            Route::Row(entry) => self.call_row(state, code, dest, entry, answer, args),
        }
    }

    /// A call to the runtime archive's body for `entry`.
    fn call_row(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &'static runtime::Entry,
        answer: ir::Answer,
        args: &[ir::ValueId],
    ) {
        let carried = match self.generic_element(code, dest, entry, args) {
            Some(elem) => (self.reprs.of_ty(&elem).layout.stride, Some(elem)),
            None => self.bare_carrier(code, dest, entry, args),
        };
        if let (Some(splice), ir::Answer::Out, Some(elem)) =
            (Splice::of(entry.runs), answer, &carried.1)
        {
            let elem = *elem;
            let lent = state.lending.is_some() || self.replaces_borrowed(state, entry, args);
            if splice == Splice::Replace && lent {
                self.lent_replace(state, code, dest, entry, args, &elem);
                return;
            }
            if self.splice(state, code, dest, (entry, splice), args, &elem) {
                return;
            }
        }
        let argv = self.entry_args(state, code, entry, args, carried);
        match (entry.key, answer, args) {
            ("str.charAt", ir::Answer::Sum(e), &[text, at]) => {
                let fast = self.ascii_char_at(state, text, at);
                self.call_sum_or(state, dest, e, entry, argv, Some(fast));
            }
            ("character.isSpace", ir::Answer::Bool, &[c]) => {
                self.is_space(state, code, dest, entry, c, argv);
            }
            ("str.slice", ir::Answer::Out, &[text, start, end]) => {
                self.ascii_slice(state, code, dest, entry, (text, start, end), argv);
            }
            // One instruction, rounded as the runtime's `f64::sqrt` is.
            ("math.squareRoot", _, &[x]) => {
                let x = self.get(state, x);
                let ty = x.get_type();
                let v = self.llvm_intrinsic(state.b, build::known().sqrt, [ty], &[x.into()]);
                self.set(state, dest, v);
            }
            _ => self.call_entry(state, code, dest, entry, answer, argv),
        }
    }

    /// Whether `str.charAt(text, at)` is a byte of an ASCII string, and that
    /// byte's address. Such a string's scalars are its bytes, so the character
    /// is the byte, and the runtime's walk is only for the rest.
    fn ascii_char_at(
        &mut self,
        state: &mut Function<'ctx>,
        text: ir::ValueId,
        at: ir::ValueId,
    ) -> (IntValue<'ctx>, PointerValue<'ctx>) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let value = self.get(state, text);
        let [_, ptr_v, raw] = repr::disassemble_n(b, value);
        let raw = int(raw);
        let at = int(self.get(state, at));
        let bytes = b.and(raw, word.const_int(STR_LEN_MASK, false), "char.bytes");
        let flag = b.and(raw, word.const_int(STR_ASCII_FLAG, false), "char.ascii");
        let ascii = b.icmp(IntPredicate::NE, flag, word.const_zero(), "char.isascii");
        // Unsigned, so a negative index is outside too.
        let inside = b.icmp(IntPredicate::ULT, at, bytes, "char.in");
        let fast = b.and(ascii, inside, "char.fast");
        (fast, b.offset(ptr(ptr_v), at, "char.at"))
    }

    /// `str.slice(text, start, end)` of an ASCII string that leaves bytes in
    /// it: the runtime's `slice_of`, a view into the same block that takes a
    /// count on it. Indices are bytes there, clamped as the runtime clamps
    /// them. An empty answer, or a string with wider scalars, calls the
    /// runtime.
    fn ascii_slice(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &runtime::Entry,
        (text, start, end): (ir::ValueId, ir::ValueId, ir::ValueId),
        argv: Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let value = self.get(state, text);
        let [base, ptr_v, raw] = repr::disassemble_n(b, value);
        let raw = int(raw);
        let (start, end) = (int(self.get(state, start)), int(self.get(state, end)));
        let n = b.and(raw, word.const_int(STR_LEN_MASK, false), "slice.n");
        let flag = b.and(raw, word.const_int(STR_ASCII_FLAG, false), "slice.flag");
        let ascii = b.icmp(IntPredicate::NE, flag, word.const_zero(), "slice.ascii");
        let zero = word.const_zero();
        // `x` where `x pred y` holds, else `y`: a max or a min.
        let pick = |b: At<'ctx>, x: IntValue<'ctx>, y: IntValue<'ctx>, pred, name| {
            let keep = b.icmp(pred, x, y, name);
            int(b.select(keep, x, y, name))
        };
        let lo = pick(b, start, zero, IntPredicate::SGT, "slice.lo");
        let hi = pick(b, end, lo, IntPredicate::SGT, "slice.hi");
        let from = pick(b, n, lo, IntPredicate::ULT, "slice.from");
        let to = pick(b, n, hi, IntPredicate::ULT, "slice.to");
        let some = b.icmp(IntPredicate::ULT, from, to, "slice.some");
        let fast = b.and(ascii, some, "slice.fast");
        let view = self.ctx.append_basic_block(state.value, "slice.view");
        let call = self.ctx.append_basic_block(state.value, "slice.call");
        let join = self.ctx.append_basic_block(state.value, "slice.done");
        b.cond_br(fast, view, call);
        b.to_end(view);
        self.incref_pointer(state, ptr(base), Counted::Nullable);
        let b = state.b;
        let at = b.offset(ptr(ptr_v), from, "slice.at");
        let bytes = b.sub(to, from, "slice.bytes");
        let len = b.or(bytes, word.const_int(STR_ASCII_FLAG, false), "slice.len");
        let (slots, _, _) = self.dest_shape(code, dest);
        let viewed = self.assemble(
            b,
            &slots,
            &[base, at.as_basic_value_enum(), len.as_basic_value_enum()],
        );
        let view_end = b.block();
        b.br(join);
        b.to_end(call);
        self.call_entry(state, code, dest, entry, ir::Answer::Out, argv);
        let b = state.b;
        let called = self.get(state, dest);
        let called_end = b.block();
        b.br(join);
        b.to_end(join);
        let phi = b.phi(called.get_type(), "slice");
        phi.add_incoming(&[
            (&viewed as &dyn BasicValue<'ctx>, view_end),
            (&called as &dyn BasicValue<'ctx>, called_end),
        ]);
        self.set(state, dest, phi.as_basic_value());
    }

    /// `character.isSpace(c)`: below 0x80 the answer is a tab through a
    /// carriage return, or a space; past it the runtime's table answers.
    fn is_space(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &runtime::Entry,
        c: ir::ValueId,
        argv: Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let b = state.b;
        let i32t = self.ctx.i32_type();
        let c = int(self.get(state, c));
        let space = b.icmp(IntPredicate::EQ, c, i32t.const_int(0x20, false), "space.sp");
        let shifted = b.sub(c, i32t.const_int(0x09, false), "space.c");
        let control = b.icmp(
            IntPredicate::ULT,
            shifted,
            i32t.const_int(5, false),
            "space.ctl",
        );
        let low = b.or(space, control, "space.low");
        let ascii = b.icmp(
            IntPredicate::ULT,
            c,
            i32t.const_int(0x80, false),
            "space.ascii",
        );
        let here = b.block();
        let call = self.ctx.append_basic_block(state.value, "space.call");
        let join = self.ctx.append_basic_block(state.value, "space.done");
        b.cond_br(ascii, join, call);
        b.to_end(call);
        self.call_entry(state, code, dest, entry, ir::Answer::Bool, argv);
        let b = state.b;
        let called = int(self.get(state, dest));
        let called_end = b.block();
        b.br(join);
        b.to_end(join);
        let low = b.zext(low, called.get_type(), "space.w");
        let phi = b.phi(called.get_type(), "space");
        phi.add_incoming(&[
            (&low as &dyn BasicValue<'ctx>, here),
            (&called as &dyn BasicValue<'ctx>, called_end),
        ]);
        self.set(state, dest, phi.as_basic_value());
    }

    /// One of `core/map`'s splices, or `list.push`, with the write in
    /// place open-coded for a block held once and the runtime's entry for the
    /// rest (`cli/runtime/splice.rs`, `cli/runtime/list.rs`). Answers
    /// `false`, having emitted nothing, where the element leaves nothing to
    /// open-code.
    ///
    /// The paths are the entry's own calls-nothing paths, and ask what they
    /// ask: an index inside the list, a block no one else holds
    /// (`buri_rt_unique_cap`), and for an insert, room for one more. Each
    /// writes the answer into the buffer the entry would have, so both
    /// paths meet at one read of it.
    ///
    /// A push of an element that holds counts needs the slot past the end
    /// to be spare (all zero bytes), so it first ORs that slot's words, for
    /// elements up to [`SPARE_TESTED`] bytes. An insert of such an element
    /// stays a call: every slot it shifts would need the same test.
    fn splice(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (entry, splice): (&'static runtime::Entry, Splice),
        args: &[ir::ValueId],
        elem: &Ty,
    ) -> bool {
        let (stride, slots, align) = {
            let r = self.reprs.of_ty(elem);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        let release = self.glue(Op::Release, elem);
        let appends = matches!(splice, Splice::Insert | Splice::Push);
        // A push of an element that holds counts writes in place only over a
        // spare slot, all zero bytes, which a few word loads test.
        let spare_test = splice == Splice::Push && release.is_some() && stride <= SPARE_TESTED;
        let fits = stride != 0 && (!appends || release.is_none() || spare_test);
        // A `putAt` past the end appends, which is open-coded only where the
        // element holds no counts, as an insert's is; inside, it replaces.
        let moves_out = matches!(splice, Splice::Exchange | Splice::TakeAt);
        let (mut list, mut at, mut item) = (None, None, None);
        for param in c_params(entry, args) {
            match param {
                CParam::Arg(runtime::Arg::Elems, a) => list = Some(a),
                CParam::Arg(runtime::Arg::Scalar, a) => at = Some(a),
                CParam::Arg(runtime::Arg::Spilled, a) => item = Some(a),
                _ => {}
            }
        }
        let (Some(list), true) = (list, fits) else {
            return false;
        };
        let b = state.b;
        let word = self.ctx.i64_type();
        let value = self.get(state, list);
        let [base, len] = repr::disassemble_n(b, value);
        let (base, len) = (ptr(base), int(len));
        // Every map splice takes an index; a push, which takes none, writes
        // at the end.
        let at = match at {
            Some(at) => int(self.get(state, at)),
            None => len,
        };
        let item = item.map(|i| self.get(state, i));
        let (dslots, size, dalign) = self.dest_shape(code, dest);
        let buf = moves_out.then(|| self.scratch(state, size, dalign));
        // The fast path writes its answer to a buffer of its own, which
        // never leaves the function, so LLVM keeps an answer that fits in
        // registers there; only the runtime's call writes `buf`.
        let fast_buf = buf.map(|_| self.scratch(state, size, dalign));
        let stride_v = word.const_int(u64::from(stride), false);
        let one = word.const_int(1, false);

        let fast = self.ctx.append_basic_block(state.value, "splice.inplace");
        let slow = self.ctx.append_basic_block(state.value, "splice.call");
        let join = self.ctx.append_basic_block(state.value, "splice.join");
        // Where the slot past the end needs its test, the paths that find
        // room go to it first.
        let spare = spare_test.then(|| self.ctx.append_basic_block(state.value, "splice.spare"));
        let fast_entry = spare.unwrap_or(fast);

        // An insert clamps its index to the list; the others write inside
        // it, and a remove that would empty the list gives its block back.
        let inside = match splice {
            Splice::Insert | Splice::Push | Splice::PutAt => self.ctx.bool_type().const_all_ones(),
            Splice::Remove | Splice::SwapRemove => {
                let at_ok = b.icmp(IntPredicate::ULT, at, len, "splice.in");
                let stays = b.icmp(IntPredicate::UGT, len, one, "splice.stays");
                b.and(at_ok, stays, "splice.ok")
            }
            Splice::Replace | Splice::Exchange | Splice::TakeAt => {
                b.icmp(IntPredicate::ULT, at, len, "splice.in")
            }
        };
        let some = b.icmp(
            IntPredicate::NE,
            b.ptr_to_int(base, word, "splice.addr"),
            word.const_zero(),
            "splice.some",
        );
        // A list with an element in it has a block: only an empty list, or
        // one of zero-sized elements, which is never open-coded, is null.
        let go = if matches!(splice, Splice::Insert | Splice::Push | Splice::PutAt) {
            b.and(inside, some, "splice.go")
        } else {
            inside
        };
        // A list the last splice wrote in place still has a count of one; an
        // append still needs its room test. Where the last one called the
        // runtime instead, this one does too, rather than test the count: a
        // list that needed a copy has already paid for one, and the test it
        // skips is most of what keeps the function holding a `swap` small
        // enough to inline.
        let rc_at = b.byte_offset(base, i64::from(HEADER_RC_OFFSET), "splice.rcp");
        // A `putAt`, which may append, tests its count and room as an insert
        // does.
        let grows = matches!(splice, Splice::Insert | Splice::Push | Splice::PutAt);
        // A push in a counted push loop whose entry set room aside for every
        // trip ([`reserve::Reserve::pushes`]) finds the block held once with
        // room. The entry did where its count was at least one and at most
        // what `buri_rt_list_reserve` sets aside.
        let roomy = (splice == Splice::Push)
            .then(|| state.roomy_pushes.get(&dest).copied())
            .flatten()
            .map(|count| {
                // A list of fieldless elements needs no room, but its count
                // still says whether the entry made it its own.
                let most = layout::RESERVED_AT_MOST
                    .checked_div(u64::from(stride))
                    .unwrap_or(layout::RESERVED_AT_MOST);
                let below = b.sub(count, one, "splice.trips");
                b.icmp(
                    IntPredicate::ULT,
                    below,
                    word.const_int(most, false),
                    "splice.roomy",
                )
            });
        let known = roomy
            .or_else(|| {
                state
                    .sole_before
                    .filter(|(v, _)| *v == list && !grows)
                    .map(|(_, wrote)| wrote)
            })
            .or_else(|| {
                // A `takeAt` of an element that holds no counts moves out
                // nothing a read doesn't, and leaves the list as it was: the
                // caller writes the place again before anything reads it. So
                // it needs no count test, shared or not.
                let reads = splice == Splice::TakeAt && release.is_none();
                let held = reads || !grows && state.owned.safe.contains(&list);
                held.then(|| self.ctx.bool_type().const_all_ones())
            });
        // A replace whose answer [`owned`] counts on being held once calls
        // the runtime's owning entry (`buri_rt_map_replace_at_owned`), which
        // copies a shared list even for an index outside it.
        let owning = splice == Splice::Replace && state.owned.safe.contains(&dest);
        let room_for_one = |b: At<'ctx>, cap_raw: IntValue<'ctx>| {
            let cap = b.and(cap_raw, word.const_int(CAP_MASK, false), "splice.cap");
            let grown = b.nuw_add(len, one, "splice.grown");
            let needed = b.nuw_mul(grown, stride_v, "splice.needed");
            b.icmp(IntPredicate::UGE, cap, needed, "splice.room")
        };
        // A push onto a list held once, by [`owned`]'s reckoning, tests its
        // room alone.
        let held_push = splice == Splice::Push && state.owned.safe.contains(&list);
        let quiet = splice == Splice::Push && state.drops_next == Some(list);
        // The branch's own condition, where it is one: LLVM folds the lent
        // list's release on it, and not on a phi at the join.
        let mut took = None;
        if let Some(wrote) = known {
            let take = b.and(go, wrote, "splice.known");
            took = spare.is_none().then_some(take);
            b.cond_br(take, fast_entry, slow);
        } else if held_push {
            let probe = self.ctx.append_basic_block(state.value, "splice.probe");
            b.cond_br(go, probe, slow);
            b.to_end(probe);
            let cap_at = b.byte_offset(base, i64::from(HEADER_CAP_OFFSET), "splice.capp");
            let cap_raw = b.load_int(word, cap_at, Align::of(8), "splice.cap.raw");
            b.cond_br(room_for_one(b, cap_raw), fast_entry, slow);
        } else {
            let probe = self.ctx.append_basic_block(state.value, "splice.probe");
            b.cond_br(go, probe, slow);
            b.to_end(probe);
            // A held list, the likelier miss, branches off on its count alone.
            let rc = b.load_int(word, rc_at, Align::of(8), "splice.rc");
            let sole = b.icmp(IntPredicate::EQ, rc, one, "splice.one");
            let marks = self.ctx.append_basic_block(state.value, "splice.marks");
            b.cond_br(sole, marks, slow);
            b.to_end(marks);
            let cap_at = b.byte_offset(base, i64::from(HEADER_CAP_OFFSET), "splice.capp");
            let cap_raw = b.load_int(word, cap_at, Align::of(8), "splice.cap.raw");
            // `buri_rt_unique_cap`'s other half: a block another thread may reach,
            // or a settled one, is never written in place, whatever its count.
            let marked = match self.shared_mask(b, "splice") {
                Some(mask) => b.or(cap_raw, mask, "splice.marked"),
                None => cap_raw,
            };
            let flags = word.const_int(CAP_SHARED_FLAG | layout::CAP_SETTLED_FLAG, false);
            let unmarked = b.icmp(
                IntPredicate::EQ,
                b.and(marked, flags, "splice.flags"),
                word.const_zero(),
                "splice.unmarked",
            );
            let mut take = unmarked;
            if appends {
                take = b.and(take, room_for_one(b, cap_raw), "splice.take");
            }
            if splice == Splice::PutAt {
                let within = b.icmp(IntPredicate::ULT, at, len, "splice.within");
                // Past the end it needs room for one more, where it may append.
                let fine = if release.is_none() {
                    b.or(within, room_for_one(b, cap_raw), "splice.fine")
                } else {
                    within
                };
                take = b.and(take, fine, "splice.take");
            }
            b.cond_br(take, fast_entry, slow);
        }
        if let Some(spare) = spare {
            // The slot at `len` is inside the block: every path here found
            // room for one more.
            b.to_end(spare);
            let slot = self.elem_at(b, base, len, stride, "splice.slot");
            let bits = b.or_words(slot, stride, Align::of(8), "splice.spare");
            let free = b.icmp(IntPredicate::EQ, bits, word.const_zero(), "splice.free");
            b.cond_br(free, fast, slow);
        }

        b.to_end(fast);
        let elem_align = Align::of(align.max(1));
        let new_len = match splice {
            Splice::Push => {
                // The answer's reference, beside the list's own. Where the
                // list's drop comes next, the count stays at the one it was,
                // and that drop writes nothing ([`Unit::decref`]).
                if !quiet {
                    b.store(rc_at, word.const_int(2, false), Align::of(8));
                }
                let slot = self.elem_at(b, base, len, stride, "splice.slot");
                item.into_iter()
                    .for_each(|item| self.store_value(b, slot, &slots, align, item));
                b.nuw_add(len, one, "splice.len")
            }
            Splice::Insert => {
                let zero = word.const_zero();
                let neg = b.icmp(IntPredicate::SLT, at, zero, "splice.neg");
                let pos = int(b.select(neg, zero, at, "splice.pos"));
                let past = b.icmp(IntPredicate::UGT, pos, len, "splice.past");
                let from = int(b.select(past, len, pos, "splice.from"));
                let slot = self.elem_at(b, base, from, stride, "splice.slot");
                let next = b.byte_offset(slot, i64::from(stride), "splice.next");
                let tail = b.nuw_mul(b.sub(len, from, "splice.tailn"), stride_v, "splice.tail");
                self.move_bytes(state, next, slot, tail, SHIFTED_INLINE);
                let b = state.b;
                // An insert and a replace always carry their item.
                item.into_iter()
                    .for_each(|item| self.store_value(b, slot, &slots, align, item));
                b.nuw_add(len, one, "splice.len")
            }
            Splice::Remove => {
                let slot = self.elem_at(b, base, at, stride, "splice.slot");
                if let Some(release) = release {
                    self.release_held(state, slot, stride, release);
                }
                let b = state.b;
                let next = b.byte_offset(slot, i64::from(stride), "splice.next");
                let last = b.sub(len, one, "splice.len");
                let tail = b.nuw_mul(b.sub(last, at, "splice.tailn"), stride_v, "splice.tail");
                // A remove from the end, as a queue's pop is, shifts nothing:
                // skip the call.
                let shift = self.ctx.append_basic_block(state.value, "splice.shift");
                let shifted = self.ctx.append_basic_block(state.value, "splice.shifted");
                let some = b.icmp(IntPredicate::NE, tail, word.const_zero(), "splice.some");
                b.cond_br(some, shift, shifted);
                b.to_end(shift);
                self.move_bytes(state, slot, next, tail, SHIFTED_INLINE);
                let b = state.b;
                b.br(shifted);
                b.to_end(shifted);
                // The slot that frees up is zeroed where the element holds
                // counts: the block's glue walks its whole capacity. Past the
                // end of a list of scalars, nothing reads a slot.
                if release.is_some() {
                    let freed = self.elem_at(b, base, last, stride, "splice.freed");
                    b.memset(freed, elem_align, self.ctx.i8_type().const_zero(), stride_v);
                }
                last
            }
            Splice::Replace | Splice::Exchange => {
                let slot = self.elem_at(b, base, at, stride, "splice.slot");
                if let Some(buf) = fast_buf {
                    // An exchange: the old element moves out with the count
                    // its slot held.
                    let old = b.byte_offset(buf, EXCHANGED_AT, "splice.old");
                    b.memcpy(old, Align::of(dalign), slot, elem_align, stride_v);
                } else if let Some(release) = release {
                    self.release_held(state, slot, stride, release);
                }
                let b = state.b;
                item.into_iter()
                    .for_each(|item| self.store_value(b, slot, &slots, align, item));
                len
            }
            Splice::PutAt => {
                // Only an index inside the list reaches here holding counts.
                let within = b.icmp(IntPredicate::ULT, at, len, "splice.within");
                let pos = int(b.select(within, at, len, "splice.pos"));
                let slot = self.elem_at(b, base, pos, stride, "splice.slot");
                if let Some(release) = release {
                    self.release_held(state, slot, stride, release);
                }
                let b = state.b;
                item.into_iter()
                    .for_each(|item| self.store_value(b, slot, &slots, align, item));
                let grown = b.nuw_add(len, one, "splice.grown");
                int(b.select(within, len, grown, "splice.len"))
            }
            Splice::SwapRemove => {
                let slot = self.elem_at(b, base, at, stride, "splice.slot");
                if let Some(release) = release {
                    self.release_held(state, slot, stride, release);
                }
                let b = state.b;
                let last = b.sub(len, one, "splice.len");
                let freed = self.elem_at(b, base, last, stride, "splice.freed");
                b.memmove(slot, elem_align, freed, elem_align, stride_v);
                if release.is_some() {
                    b.memset(freed, elem_align, self.ctx.i8_type().const_zero(), stride_v);
                }
                last
            }
            Splice::TakeAt => {
                // The element moves out with its counts; a slot that held
                // some is zeroed, as the block's glue walks its whole
                // capacity.
                let slot = self.elem_at(b, base, at, stride, "splice.slot");
                let buf = fast_buf.or_ice("a takeAt moves its element out through a buffer");
                let old = b.byte_offset(buf, EXCHANGED_AT, "splice.old");
                b.memcpy(old, Align::of(dalign), slot, elem_align, stride_v);
                if release.is_some() {
                    b.memset(slot, elem_align, self.ctx.i8_type().const_zero(), stride_v);
                }
                len
            }
        };
        let b = state.b;
        if let Some(buf) = fast_buf {
            let len_at = b.byte_offset(buf, 8, "splice.lenp");
            b.store(buf, base, Align::of(8));
            b.store(len_at, new_len, Align::of(8));
        }
        let fast_value = fast_buf.map(|f| self.adopt(b, f, &dslots, dalign));
        let fast_end = b.block();
        b.br(join);

        b.to_end(slow);
        let carried = (stride, Some(*elem));
        // A replace in a list known to be held once misses only an index
        // outside it, which changes nothing: the runtime would only release
        // the item, and one that holds no counts needs nothing. So it calls
        // nothing, and a loop of such replaces calls nothing either.
        let held = known.is_some_and(|w| w.get_zero_extended_constant() == Some(1));
        let unchanged = splice == Splice::Replace && release.is_none() && held;
        // A copy of a shared list is the rare path: a loop writes in place.
        // An exchange reads the whole answer from the buffer after the join;
        // the others get the list's two words back from an out-of-line call.
        let called = match buf {
            None if unchanged => Some((base, len)),
            Some(buf) => {
                let mut argv = self.entry_args(state, code, entry, args, carried);
                argv.push(buf.into());
                let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
                    .iter()
                    .map(|a| metadata_type_of(self.ctx, *a))
                    .collect();
                let f = self.declare_rt(&entry.symbol(), &param_types, None);
                self.call_cold(state.b, f, &argv);
                None
            }
            None => {
                // Where this splice tested the count itself, the entry's own
                // test would only repeat it.
                let past = if owning {
                    Some("buri_rt_map_replace_at_owned")
                } else {
                    splice.past_in_place().filter(|_| known.is_none())
                };
                let out = (size, dalign);
                // A list this splice found held once misses only on room,
                // rarely. A push onto one it tests the count of may miss on
                // every call: the list it read is often still held.
                let slow = if held_push || known.is_some() || splice != Splice::Push {
                    Slow::Rare
                } else {
                    Slow::Cold
                };
                Some(self.splice_slow(state, code, (entry, past, slow), args, elem, out))
            }
        };
        if !unchanged {
            state.observed.allocates = true;
            state.observed.opaque = true;
        }
        let b = state.b;
        let slow_value = buf.map(|buf| self.adopt(b, buf, &dslots, dalign));
        let slow_end = b.block();
        b.br(join);

        b.to_end(join);
        // Phis first: whether this splice wrote in place, for the next one.
        // A replace that called nothing left the list as it was, held once.
        // One that called the runtime answers a block held once too, where it
        // owns ([`owned`]), but the next splice still goes the slow way after
        // it: LLVM then keeps the two paths apart, and the fast one doesn't
        // pay for an address the slow one changed.
        let wrote = matches!(splice, Splice::Replace | Splice::Remove).then(|| {
            let bit = self.ctx.bool_type();
            if unchanged {
                return bit.const_all_ones();
            }
            let wrote = b.phi(bit, "splice.wrote");
            let (yes, no) = (bit.const_all_ones(), bit.const_zero());
            wrote.add_incoming(&[(&yes, fast_end), (&no, slow_end)]);
            wrote.as_basic_value().into_int_value()
        });
        // A push that wrote in place left its block counted twice, for the
        // answer and the list it read ([`Function::lent`]).
        let mut lent = None;
        if splice == Splice::Push {
            let pushed = took.unwrap_or_else(|| {
                let bit = self.ctx.bool_type();
                let pushed = b.phi(bit, "splice.pushed");
                let (yes, no) = (bit.const_all_ones(), bit.const_zero());
                pushed.add_incoming(&[(&yes, fast_end), (&no, slow_end)]);
                pushed.as_basic_value().into_int_value()
            });
            lent = Some((list, pushed));
        }
        let value = match (called, fast_value.zip(slow_value)) {
            (_, Some((f, s))) => {
                let v = b.phi(f.get_type(), "splice.answer");
                v.add_incoming(&[(&f, fast_end), (&s, slow_end)]);
                v.as_basic_value()
            }
            (called, None) => {
                let (called_ptr, called_len) =
                    called.or_ice("a splice with no buffer calls out of line");
                let p = b.phi(self.ptr_ty(), "splice.ptr");
                p.add_incoming(&[(&base, fast_end), (&called_ptr, slow_end)]);
                // A replace keeps its list's length, on either path: saying
                // so lets LLVM keep the next splice's index test from this
                // one's.
                let n = if splice == Splice::Replace {
                    len.as_basic_value_enum()
                } else {
                    let n = b.phi(word, "splice.n");
                    n.add_incoming(&[(&new_len, fast_end), (&called_len, slow_end)]);
                    n.as_basic_value()
                };
                let pieces = [p.as_basic_value(), n];
                self.assemble(b, &dslots, &pieces)
            }
        };
        if let Some(wrote) = wrote {
            state.sole = Some((dest, wrote));
        }
        state.lent = lent;
        self.set(state, dest, value);
        true
    }

    /// A splice's runtime call, through a function of its own that takes the
    /// list, the index and the item as values and answers the list's two
    /// words: one call of a few arguments at the splice rather than the
    /// entry's nine, its spilled item and its answer buffer. LLVM's inliner
    /// counts every one of those against the function holding the splice,
    /// cold or not, and two splices put a `swap` over its threshold.
    ///
    /// With `past`, it calls that symbol instead: the entry's path past its
    /// write in place, with the entry's arguments less `out`, answering the
    /// list in registers. How often it runs is `slow`'s.
    ///
    /// One function per symbol and element type in a unit. It is `noinline`,
    /// or the inliner would put a function with one caller straight back.
    fn splice_slow(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        (entry, past, slow): (&'static runtime::Entry, Option<&'static str>, Slow),
        args: &[ir::ValueId],
        elem: &Ty,
        out: (u32, u32),
    ) -> (PointerValue<'ctx>, IntValue<'ctx>) {
        let carried = (self.reprs.of_ty(elem).layout.stride, Some(*elem));
        let mut plan: Vec<SlowArg<'ctx>> = Vec::new();
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for param in c_params(entry, args) {
            match param {
                CParam::Extra(mode) => {
                    let one = self.entry_extra(mode, carried);
                    plan.push(SlowArg::Fixed(one));
                }
                CParam::Arg(runtime::Arg::Dropped, _) => {}
                CParam::Arg(runtime::Arg::Spilled, a) => {
                    let ir_ty = code.ty_of(a);
                    let slots = repr::ir_slots(&mut self.reprs, self.program, ir_ty);
                    let (size, align) = self.spill_shape(ir_ty);
                    argv.push(self.get(state, a).into());
                    plan.push(SlowArg::Spilled { slots, size, align });
                }
                CParam::Arg(_, a) => {
                    let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(a));
                    let value = self.get(state, a);
                    let pieces = self.pieces(state.b, &slots, value);
                    plan.push(SlowArg::Passed(pieces.len()));
                    argv.extend(pieces.into_iter().map(BasicMetadataValueEnum::from));
                }
            }
        }
        let cold = slow != Slow::Likely;
        let key = (past.unwrap_or(entry.runs), *elem, slow == Slow::Rare);
        let f = match self.splices.get(&key) {
            Some(f) => *f,
            None => {
                let params: Vec<BasicMetadataTypeEnum<'ctx>> = argv
                    .iter()
                    .map(|a| metadata_type_of(self.ctx, *a))
                    .collect();
                let word = self.ctx.i64_type();
                let ret = self
                    .ctx
                    .struct_type(&[self.ptr_ty().into(), word.into()], false);
                let name = format!("buri.splice.{}", self.helpers);
                self.helpers = self.helpers.saturating_add(1);
                let f = self.module.add_function(
                    &name,
                    ret.fn_type(&params, false),
                    Some(Linkage::Private),
                );
                if cold {
                    attrs::mark_out_of_line(self.ctx, f);
                }
                if slow == Slow::Rare {
                    attrs::set_convention(f, attrs::PRESERVE_MOST);
                }
                self.splices.insert(key, f);
                self.pending.push(Job::Splice {
                    value: f,
                    symbol: past.map_or_else(|| entry.symbol(), String::from),
                    args: plan,
                    out: past.is_none().then_some(out),
                });
                f
            }
        };
        let call = state.b.call(f, &argv);
        attrs::set_call_convention(call, f.get_call_conventions());
        if cold {
            attrs::cold_call(self.ctx, call);
        }
        let both = call
            .try_as_basic_value()
            .basic()
            .or_ice("a splice's slow path answers the list");
        let b = state.b;
        let pair = both.into_struct_value();
        (
            ptr(b.extract(pair, 0, "splice.rptr")),
            int(b.extract(pair, 1, "splice.rlen")),
        )
    }

    /// [`Unit::splice_slow`]'s function: the entry's arguments rebuilt from
    /// the values it was given, the call to `symbol`, and the answer: read
    /// back from the buffer `out` shapes, or without one, the call's own.
    fn build_splice_slow(
        &mut self,
        state: &mut Function<'ctx>,
        value: FunctionValue<'ctx>,
        symbol: &str,
        args: &[SlowArg<'ctx>],
        out: Option<(u32, u32)>,
    ) {
        let mut params = value.get_param_iter();
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for arg in args {
            match arg {
                SlowArg::Fixed(one) => argv.push(*one),
                SlowArg::Passed(n) => {
                    argv.extend(params.by_ref().take(*n).map(BasicMetadataValueEnum::from));
                }
                SlowArg::Spilled { slots, size, align } => {
                    let item = params.next().or_ice("a spilled item is passed");
                    let buf = self.scratch(state, *size, *align);
                    self.store_value(state.b, buf, slots, *align, item);
                    argv.push(buf.into());
                }
            }
        }
        let ret = value
            .get_type()
            .get_return_type()
            .or_ice("a splice's slow path answers the list")
            .into_struct_type();
        let Some((size, align)) = out else {
            let types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
                .iter()
                .map(|a| metadata_type_of(self.ctx, *a))
                .collect();
            let f = self.declare_rt(symbol, &types, Some(ret.into()));
            let pair = self
                .call_c(state.b, f, &argv)
                .try_as_basic_value()
                .basic()
                .or_ice("the slow entry answers the list");
            state.b.ret(pair);
            return;
        };
        let buf = self.scratch(state, size, align);
        argv.push(buf.into());
        let types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt(symbol, &types, None);
        let b = state.b;
        self.call_c(b, f, &argv);
        let word = self.ctx.i64_type();
        let len_at = b.byte_offset(buf, 8, "splice.lenp");
        let list = b.load_ptr(self.ptr_ty(), buf, Align::of(8), "splice.rptr");
        let len = b.load_int(word, len_at, Align::of(8), "splice.rlen");
        let pair = b.insert_field(ret.get_undef(), list, 0, "splice.r0");
        let pair = b.insert_field(pair, len, 1, "splice.r1");
        b.ret(pair);
    }

    /// `release(slot)`, unless the element there is all zero bytes, which
    /// holds nothing: the runtime's `holds`, as one `or` per word where the
    /// element is four words or fewer, and the call alone past that.
    fn release_held(
        &mut self,
        state: &mut Function<'ctx>,
        slot: PointerValue<'ctx>,
        stride: u32,
        release: FunctionValue<'ctx>,
    ) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let call = self.ctx.append_basic_block(state.value, "splice.release");
        let done = self.ctx.append_basic_block(state.value, "splice.released");
        // An element with release glue holds a pointer, so its stride is
        // whole words.
        if stride <= 32 {
            let any = b.or_words(slot, stride, Align::of(8), "splice.any");
            let holds = b.icmp(IntPredicate::NE, any, word.const_zero(), "splice.holds");
            b.cond_br(holds, call, done);
        } else {
            b.br(call);
        }
        b.to_end(call);
        self.call_c(b, release, &[slot.into()]);
        b.br(done);
        b.to_end(done);
    }

    /// `Tasks.parallel`: the row's arguments, then the trampoline's four
    /// words. `{ code, env }` does not cross: it goes into a record the entry
    /// thunk reads, beside the context, so what the runtime holds is a C
    /// function pointer and an opaque record. The two strides are words of
    /// their own rather than an `Arg::Stride` because a step reads one element
    /// type and writes another.
    fn parallel(&mut self, state: &mut Function<'ctx>, code: &ir::Code, p: &ir::Parallel) {
        let entry = runtime::parallel(p.tasks);
        let [_, _, elem] = p.params;
        // The row carries no stride of its own: the step's two are below.
        let row = [p.sched, p.ctx, p.items];
        let mut argv = self.entry_args(state, code, entry, &row, (0, None));
        // The step's index is its second parameter.
        let index = Some(1);
        let bytes = self.step_state_bytes(&p.params, index);
        let record = self.scratch(state, bytes, 8);
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(p.step));
        let value = self.get(state, p.step);
        let pieces = self.pieces(state.b, &slots, value);
        self.store_slots(state.b, record, &slots, 8, &pieces);
        // The context, beside the closure. The row `Arg::Dropped`s it out of
        // the C signature, and this is where it goes instead — read back by
        // the entry thunk, which is the only thing that wants it. The record
        // lends it: the caller keeps its count for the whole call, and the
        // thunk takes one per element.
        for at in self.step_ctx_offsets(&p.params, index) {
            self.store_ctx(state, code, p.ctx, record, at);
        }
        let thunk = self.entry_thunk(&p.params, &p.ret, index, true);
        let (a, b) = (self.reprs.stride_of(&elem), self.reprs.stride_of(&p.ret));
        let word = self.ctx.i64_type();
        argv.push(function_pointer(thunk).into());
        argv.push(record.into());
        argv.push(word.const_int(u64::from(a), false).into());
        argv.push(word.const_int(u64::from(b), false).into());
        self.call_entry(state, code, p.dest, entry, p.answer, argv);
    }

    /// A row that hands the runtime a closure: the row's arguments, then the
    /// closure's words. `{ code, env }` does not cross: it goes into a record
    /// the entry thunk reads, as a step's does.
    fn handover(&mut self, state: &mut Function<'ctx>, code: &ir::Code, h: &ir::Handover) {
        let entry = runtime::handoff(h.kept.row());
        // None of these rows carries a stride of its own.
        let mut argv = self.entry_args(state, code, entry, &h.args, (0, None));
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(h.closure));
        let value = self.get(state, h.closure);
        let pieces = self.pieces(state.b, &slots, value);
        let closure = (slots.as_slice(), pieces.as_slice());
        match h.kept {
            ir::Kept::Compute(_, ps) => self.compute_words(state, h, &ps, closure, &mut argv),
            ir::Kept::Walk(_, ps) => self.walk_words(state, code, entry, h, ps, closure, &mut argv),
            ir::Kept::Press(_, ps) => {
                self.press_words(state, code, entry, h, ps, closure, &mut argv)
            }
        }
        self.call_entry(state, code, h.dest, entry, h.answer, argv);
    }

    /// A deferred body's seven words. The record is built the way a step's is
    /// and holds the same two, and then the runtime **copies** it: this
    /// `alloca` is gone by the time a memo first runs. The count on the
    /// closure's environment is taken here, at the call site, because the
    /// graph keeps the closure for the life of the program and `middle::rc`
    /// releases the argument at this call.
    fn compute_words(
        &mut self,
        state: &mut Function<'ctx>,
        h: &ir::Handover,
        ps: &[Ty; 1],
        (slots, pieces): (&[Slot], &[BasicValueEnum<'ctx>]),
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let r = &h.ret;
        let bytes = self.step_state_bytes(ps, None);
        let record = self.scratch(state, bytes, 8);
        self.store_slots(state.b, record, slots, 8, pieces);
        let glue = self.closure_glue(Op::Retain, &h.ty);
        state.b.call(glue, &[record.into()]);
        let thunk = self.entry_thunk(ps, r, None, false);
        let stride = self.reprs.stride_of(r);
        let release = self
            .glue(Op::Release, r)
            .map(function_pointer)
            .unwrap_or_else(|| self.ptr_ty().const_null());
        let word = self.ctx.i64_type();
        argv.push(function_pointer(thunk).into());
        argv.push(record.into());
        argv.push(word.const_int(u64::from(bytes), false).into());
        // No frame word: this backend's thunk works on the machine stack, so
        // there is nothing for the runtime to fill in.
        argv.push(word.const_all_ones().into());
        argv.push(word.const_int(u64::from(stride), false).into());
        argv.push(release.into());
        // And the record's own walk, which is the closure's: what gives back
        // the reference taken above, at exit, when the graph lets the body go.
        let give_back = self.closure_glue(Op::Release, &h.ty);
        argv.push(function_pointer(give_back).into());
    }

    /// A walk's three words, and four more where the row drops a context. A
    /// walk takes a context, a builder and a node.
    #[allow(clippy::too_many_arguments, reason = "one call site, in `handover`")]
    fn walk_words(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        entry: &runtime::Entry,
        h: &ir::Handover,
        ps: [Ty; 3],
        (slots, pieces): (&[Slot], &[BasicValueEnum<'ctx>]),
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let (args, r) = (&h.args, &h.ret);
        let [cty, _, _] = ps;
        // The context is dropped, the builder handle is the index the runtime
        // supplies, and the node is the element, so `index = Some(1)`.
        let bytes = self.step_state_bytes(&ps, Some(1));
        let record = self.scratch(state, bytes, 8);
        self.store_slots(state.b, record, slots, 8, pieces);
        // The runtime writes the document's context into the record before it
        // drives the walk. Until then the slot is zeroed, a context holding no
        // count, so it is never whatever the stack held (buri-lang/buri#241).
        self.clear_ctx(state.b, record, bytes);
        // A row that drops a context (`mount`) hands it to the document, inside
        // the record: the runtime keeps a copy with a count of its own and
        // supplies it to every walk and handler the document drives later.
        let dropped = (0..args.len()).find(|i| entry.dropped(*i));
        let kept = dropped
            .and_then(|i| args.get(i).copied())
            .zip(self.step_ctx_offsets(&ps, Some(1)).first().copied());
        if let Some((arg, at)) = kept {
            self.store_ctx(state, code, arg, record, at);
        }
        // No retain: the walk is invoked once, during this call, and released
        // by `middle::rc` at its last use here — the runtime keeps nothing of
        // it.
        let thunk = self.entry_thunk(&ps, r, Some(1), false);
        let word = self.ctx.i64_type();
        argv.push(function_pointer(thunk).into());
        argv.push(record.into());
        // No frame word: this backend's thunk works on the machine stack, so
        // there is nothing for the runtime to fill in.
        argv.push(word.const_all_ones().into());
        // And where the kept context is, how wide, and the glue that takes and
        // gives back its count.
        if let Some((_, at)) = kept {
            let width = self.reprs.of_ty(&cty).layout.size;
            argv.push(word.const_int(u64::from(at), false).into());
            argv.push(word.const_int(u64::from(width), false).into());
            for op in [Op::Retain, Op::Release] {
                let glue = self
                    .glue(op, &cty)
                    .map(function_pointer)
                    .unwrap_or_else(|| self.ptr_ty().const_null());
                argv.push(glue.into());
            }
        }
    }

    /// A kept handler's five words. A handler takes a context and an event.
    #[allow(clippy::too_many_arguments, reason = "one call site, in `handover`")]
    fn press_words(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        entry: &runtime::Entry,
        h: &ir::Handover,
        ps: [Ty; 2],
        (slots, pieces): (&[Slot], &[BasicValueEnum<'ctx>]),
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let (args, r) = (&h.args, &h.ret);
        // The context is dropped and the event is the element, so there is no
        // index the runtime supplies: `index = None`.
        let bytes = self.step_state_bytes(&ps, None);
        let record = self.scratch(state, bytes, 8);
        self.store_slots(state.b, record, slots, 8, pieces);
        // The context, where the row drops one (`core/tasks`'s timers): into
        // the record beside the closure, as a step's, so the handler is handed
        // it when it fires. A row that drops none (`ui/node`'s handlers) gets
        // its document's context from the runtime when it fires, so the slot
        // is zeroed until then, as a walk's is.
        // The context, with where it sits in the record.
        let first_ctx = self
            .step_layout(&ps, None)
            .0
            .into_iter()
            .find_map(|p| match p {
                StepParam::Ctx(t, at) => Some((t, at)),
                StepParam::Index | StepParam::Element(_) => None,
            });
        let dropped = (0..args.len()).find(|i| entry.dropped(*i));
        if dropped.is_none() {
            self.clear_ctx(state.b, record, bytes);
        }
        let ctx_arg = dropped.and_then(|i| args.get(i).copied());
        // A context that owns a count: the record keeps one of its own until
        // the runtime lets the handler go, and lends it to the handler each
        // time it fires, as a step's record does.
        let mut kept = None;
        if let (Some(arg), Some((cty, at))) = (ctx_arg, first_ctx) {
            self.store_ctx(state, code, arg, record, at);
            if let Some(retain) = self.glue(Op::Retain, cty) {
                let p = state.b.byte_offset(record, i64::from(at), "ctx.kept");
                state.b.call(retain, &[p.into()]);
                kept = self.glue(Op::Release, cty).map(|g| (g, at));
            }
        }
        // The runtime keeps the handler, so the graph owes its environment a
        // reference — taken here, given back at exit.
        let glue = self.closure_glue(Op::Retain, &h.ty);
        state.b.call(glue, &[record.into()]);
        let thunk = self.entry_thunk(&ps, r, None, kept.is_some());
        let word = self.ctx.i64_type();
        argv.push(function_pointer(thunk).into());
        argv.push(record.into());
        argv.push(word.const_int(u64::from(bytes), false).into());
        // No frame word: this backend's thunk works on the machine stack.
        argv.push(word.const_all_ones().into());
        // The record's own walk: what gives back the references taken above,
        // at exit, when the graph lets the handler go.
        let give_back = self.closure_glue(Op::Release, &h.ty);
        let give_back = match kept {
            Some((ctx, at)) => self.kept_glue(give_back, ctx, at),
            None => give_back,
        };
        argv.push(function_pointer(give_back).into());
    }

    /// `T`, for an entry whose C signature carries a stride and a retain
    /// (`cli/runtime/lib.rs` §2 rule 4).
    ///
    /// The first `[T]` argument answers it for `get`, `concat`, `push`,
    /// `reverse` and `slice`; the **destination** answers it for `repeat`,
    /// whose only mention of `T` is a value whose lowered type is a bare
    /// register shape with no `Ty` behind it. Reading it off the item instead
    /// would work for `[Str]` and fail for `[Int]`, which is the worst place
    /// for a rule to be nearly right.
    ///
    /// A row that carries **one whole value** has no element at all and says
    /// so ([`runtime::Entry::whole_value`]), which is what keeps a
    /// `Signal<[Account]>` from being read as a store of `Account`s: the
    /// destination of `read` at that instantiation *is* a list, and the
    /// fallback below would happily take its element.
    fn generic_element(
        &mut self,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &runtime::Entry,
        args: &[ir::ValueId],
    ) -> Option<Ty> {
        if entry.whole_value {
            return None;
        }
        let list = c_params(entry, args).find_map(|p| match p {
            CParam::Arg(runtime::Arg::Elems, a) => Some(a),
            _ => None,
        });
        match list {
            Some(a) => self.list_element(code.ty_of(a)),
            None => self.list_element(code.ty_of(dest)),
        }
    }

    /// The stride and glue type of a row whose `T` is a **bare type** rather
    /// than a `[T]`'s element, for the case [`Unit::generic_element`] cannot
    /// answer.
    ///
    /// `platform/effect`'s graph is the caller. `Headless.signal(initial: T)` names
    /// its type in a spilled argument and `Headless.read(id): T` names it only
    /// in the result, and neither has a list anywhere. What the runtime needs
    /// is the same pair either way — how many bytes one value is, and how to
    /// take a reference on what it holds.
    ///
    /// A scalar has no `Ty` to ask, because the IR keeps one only for an
    /// aggregate. It needs none: its width is its `ir::Type`, and a scalar
    /// holds no counted pointer, so its glue is null.
    fn bare_carrier(
        &mut self,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &runtime::Entry,
        args: &[ir::ValueId],
    ) -> (u32, Option<Ty>) {
        let spilled = c_params(entry, args).find_map(|p| match p {
            CParam::Arg(runtime::Arg::Spilled, a) => Some(a),
            _ => None,
        });
        let ty = code.ty_of(spilled.unwrap_or(dest));
        match ty {
            ir::Type::Unit | ir::Type::I1 | ir::Type::I8 => (1, None),
            ir::Type::I16 => (2, None),
            ir::Type::I32 | ir::Type::F32 => (4, None),
            ir::Type::I64 | ir::Type::Ptr | ir::Type::F64 => (8, None),
            ir::Type::I128 => (16, None),
            ir::Type::Agg(agg) => {
                let id = agg.id();
                let ty = self.program.type_info(id).ty;
                (self.reprs.of_ty(&ty).layout.stride, Some(ty))
            }
        }
    }

    /// The C parameter list of one runtime entry, from the Buri argument list.
    ///
    /// `cli/runtime/lib.rs` §2 rule 1: every parameter is a scalar leaf,
    /// flattened in declaration order, and a zero-sized one is dropped. The
    /// shapes are checked against what the IR actually holds, so that a table
    /// entry that has drifted from the contract is an internal error here rather
    /// than a wrong answer at run time.
    ///
    /// The walk is over the *C* list ([`c_params`]), because §2 rule 4's
    /// `stride` and `retain` sit inside it at positions that no Buri argument
    /// corresponds to.
    /// An entry argument the row adds rather than takes: the stride, or a
    /// glue, of the `T` the row carries. A bare scalar has no `Ty` behind it,
    /// and holds no counted pointer, so its glue is null.
    fn entry_extra(
        &mut self,
        mode: runtime::Arg,
        (stride, glue_ty): (u32, Option<Ty>),
    ) -> BasicMetadataValueEnum<'ctx> {
        let glue = match mode {
            runtime::Arg::Stride => {
                let word = self.ctx.i64_type();
                return word.const_int(u64::from(stride), false).into();
            }
            runtime::Arg::Release => glue_ty.and_then(|t| self.glue(Op::Release, &t)),
            runtime::Arg::Equal => glue_ty.and_then(|t| self.equal_glue(&t)),
            _ => glue_ty.and_then(|t| self.glue(Op::Retain, &t)),
        };
        glue.map(function_pointer)
            .unwrap_or_else(|| self.ptr_ty().const_null())
            .into()
    }

    fn entry_args(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        entry: &runtime::Entry,
        args: &[ir::ValueId],
        carried: (u32, Option<Ty>),
    ) -> Vec<BasicMetadataValueEnum<'ctx>> {
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for param in c_params(entry, args) {
            let (mode, a) = match param {
                CParam::Arg(mode, a) => (mode, a),
                CParam::Extra(mode) => {
                    argv.push(self.entry_extra(mode, carried));
                    continue;
                }
            };
            let ir_ty = code.ty_of(a);
            let slots = repr::ir_slots(&mut self.reprs, self.program, ir_ty);
            let value = self.get(state, a);
            // A value held in memory crosses only as a spilled argument, which
            // copies it whole; every other mode takes a scalar or a `Str`.
            let pieces = if repr::in_memory(&slots) {
                Vec::new()
            } else {
                self.pieces(state.b, &slots, value)
            };
            match mode {
                // **Dropped whatever it weighs.** The obvious reading — "a
                // context of zero-sized implementations is dropped" — makes
                // zero-sizedness the reason, and it is not:
                // a context is dropped here because the *runtime* has no use for
                // one, allocating through `buri_rt_alloc` and reading no
                // capability. Every context built from a host happens to be
                // empty structs, so the two readings agree until a program
                // builds one from `platform/effect/testing`, whose `TestAllocator` is
                // `struct TestAllocator(I64)` and carries a handle. Then a check on
                // the leaf count refuses a valid program, and a *spread* on the
                // leaf count would put one extra word into a C signature that
                // has no parameter for it and shift every argument after it into
                // the wrong register — which links, runs, and answers garbage.
                runtime::Arg::Dropped => {}
                // The element crosses as a pointer to a stack copy (§2 rule 4):
                // the runtime cannot name `T`'s leaves, so there is nothing to
                // flatten it into. The copy is at `T`'s *memory* layout, which
                // is what `stride` describes and what the runtime's
                // `copy_nonoverlapping` reads.
                runtime::Arg::Spilled => {
                    // The buffer is sized from the value actually being
                    // spilled, not from `element`. A `[T]` operation's spilled
                    // argument is one element and `element` names its type, so
                    // the two agree there. A bare `signal(initial: T)` names its
                    // type only in the spilled argument — `element` is `None` —
                    // and sizing the buffer at zero there gave the runtime a
                    // one-byte `alloca` to read `stride` bytes out of: `store`s
                    // past its end that `default<O2>` was entitled to drop,
                    // which is buri-lang/buri#200's zeroed leading fields.
                    let (size, align) = self.spill_shape(ir_ty);
                    let buf = self.scratch(state, size, align);
                    self.store_value(state.b, buf, &slots, align, value);
                    argv.push(buf.into());
                }
                // The leaves `runtime_table`'s contract test pins.
                _ => {
                    for piece in pieces {
                        argv.push(piece.into());
                    }
                }
            }
        }
        argv
    }

    /// A context, into a step's or a handler's state record at byte `at`. A
    /// context of no bytes stores nothing.
    fn store_ctx(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        ctx: ir::ValueId,
        record: PointerValue<'ctx>,
        at: u32,
    ) {
        let b = state.b;
        let cty = code.ty_of(ctx);
        let cslots = repr::ir_slots(&mut self.reprs, self.program, cty);
        let value = self.get(state, ctx);
        let cpieces = self.pieces(b, &cslots, value);
        // A context of no bytes is no aggregate.
        let align = match cty {
            ir::Type::Agg(id) => self.reprs.of(self.program, id.id()).layout.align,
            _ => 8,
        };
        let into = b.byte_offset(record, i64::from(at), "ctx.p");
        self.store_slots(b, into, &cslots, align, &cpieces);
    }

    /// The call itself, and the four shapes a result comes back in.
    fn call_entry(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &runtime::Entry,
        answer: ir::Answer,
        mut argv: Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        // The two out-pointer shapes append a buffer to the argument list and
        // then take the result out of it, so they are handled before the
        // declaration is written — the buffer is a parameter.
        match answer {
            ir::Answer::Out => {
                self.call_out(state, code, dest, &entry.symbol(), &mut argv);
                return;
            }
            ir::Answer::Sum(e) => {
                self.call_sum_or(state, dest, e, entry, argv, None);
                return;
            }
            ir::Answer::Res(e) => {
                self.call_result(state, code, dest, (e, false), entry, argv);
                return;
            }
            ir::Answer::ResMsg(e) => {
                self.call_result(state, code, dest, (e, true), entry, argv);
                return;
            }
            _ => {}
        }
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        // A row's answer is never `Inline`, which is a key with no row.
        let ret_type = match answer {
            ir::Answer::Void
            | ir::Answer::NoReturn
            | ir::Answer::Out
            | ir::Answer::Sum(_)
            | ir::Answer::Res(_)
            | ir::Answer::ResMsg(_)
            | ir::Answer::Inline(_)
            | ir::Answer::InlineRes(_) => None,
            ir::Answer::Scalar(_) => Some(repr::ir_type(
                self.ctx,
                &mut self.reprs,
                self.program,
                code.ty_of(dest),
            )),
            ir::Answer::Bool => Some(self.ctx.i8_type().as_basic_type_enum()),
            ir::Answer::Order(_) => Some(self.ctx.i32_type().as_basic_type_enum()),
        };
        let f = self.declare_rt(&entry.symbol(), &param_types, ret_type);
        if matches!(answer, ir::Answer::NoReturn) {
            attrs::mark_noreturn(self.ctx, f);
        }
        let call = self.call_c(state.b, f, &argv);
        // A host capability is the world: the caller keeps `memory(readwrite)`.
        state.observed.opaque = true;
        if matches!(answer, ir::Answer::NoReturn) {
            attrs::noreturn_call(self.ctx, call);
            state.b.unreachable();
            let after = self.ctx.append_basic_block(state.value, "after.exit");
            state.b.to_end(after);
            return;
        }
        // `Ret::Bool` and `Ret::Order` are the shapes where the C result is not
        // the dest's register shape: `u8` for a `Bool`, `i32` for a bare tag. The
        // narrowing happens here rather than in the declaration, because the
        // declaration is what has to agree with the archive.
        if let ir::Answer::Bool | ir::Answer::Order(_) = answer {
            let want = int_ty(repr::ir_type(
                self.ctx,
                &mut self.reprs,
                self.program,
                code.ty_of(dest),
            ));
            let value = state.b.answer(call);
            let narrowed = self.narrow_int(state.b, value, want);
            self.set(state, dest, narrowed);
            return;
        }
        self.bind_results(state, code, dest, call.try_as_basic_value().basic());
    }

    /// A branch, when `bad` holds, to the function's one block that calls
    /// `bare`, or `at` with the place where the instruction being emitted was
    /// written, where it has one. The builder continues in a new block
    /// named `ok`.
    ///
    /// **One abort block per function and reason, not one per check.** Each
    /// check's own call was an instruction the inliner charged in full: a
    /// `dot` of five checked operations cost 335 against O2's threshold of
    /// 225, so it stayed a call and lost the constant bound and the strength
    /// reduction its caller would have given it. Merged, the places arrive by
    /// phi and `dot` costs 95. A check still names its own place.
    fn abort_when(
        &mut self,
        state: &mut Function<'ctx>,
        bad: IntValue<'ctx>,
        bare: &'static str,
        at: &'static str,
        ok: &str,
    ) {
        let b = state.b;
        let here = b.block();
        let place = state.site.as_deref().map(|p| {
            let text = self.literal(p.as_bytes());
            let len = self.ctx.i64_type().const_int(p.len() as u64, false);
            (text, len)
        });
        let symbol = if place.is_some() { at } else { bare };
        let shared = match state.aborts.iter().find(|a| a.symbol == symbol) {
            Some(shared) => *shared,
            None => {
                let block = self.ctx.append_basic_block(state.value, "abort");
                b.to_end(block);
                let phis = place.map(|_| {
                    (
                        b.phi(self.ptr_ty(), "abort.at"),
                        b.phi(self.ctx.i64_type(), "abort.len"),
                    )
                });
                match phis {
                    None => {
                        let f = self.rt_abort_named(bare);
                        self.call_noreturn(b, f, &[]);
                    }
                    Some((text, len)) => {
                        let p = self.ptr_ty().into();
                        let n = self.ctx.i64_type().into();
                        let f = self.declare_rt(at, &[p, n], None);
                        attrs::mark_noreturn(self.ctx, f);
                        let args = [text.as_basic_value().into(), len.as_basic_value().into()];
                        self.call_noreturn(b, f, &args);
                    }
                }
                b.unreachable();
                let shared = SharedAbort {
                    symbol,
                    block,
                    phis,
                };
                state.aborts.push(shared);
                shared
            }
        };
        if let (Some((text, len)), Some((text_phi, len_phi))) = (place, shared.phis) {
            text_phi.add_incoming(&[(&text, here)]);
            len_phi.add_incoming(&[(&len, here)]);
        }
        let next = self.ctx.append_basic_block(state.value, ok);
        b.to_end(here);
        b.cond_br(bad, shared.block, next);
        b.to_end(next);
        state.observed.aborts = true;
    }

    fn abort(&mut self, state: &mut Function<'ctx>, message: &str) {
        let text = self.literal(message.as_bytes());
        let len = self.ctx.i64_type().const_int(message.len() as u64, false);
        let f = self.rt_abort();
        self.call_noreturn(state.b, f, &[text.into(), len.into()]);
        state.observed.aborts = true;
    }

    /// `buri_rt_abort_assert(kind)`, from a `Str` argument.
    fn abort_assert(&mut self, state: &mut Function<'ctx>, kind: ir::ValueId) {
        self.abort_str(state, kind, runtime::ABORT_ASSERT);
    }

    /// Call a `(ptr, len) -> !` runtime entry with a borrowed `Str`'s bytes.
    ///
    /// Ends the current block in `unreachable`, and leaves the builder there.
    /// Where emission continues is the caller's: `report` continues in the block
    /// it branched around this one from, and `failWith` continues in a fresh
    /// one. A block appended here and left without a terminator is malformed IR
    /// that nothing in this pipeline catches before a pass dereferences the
    /// terminator it does not have.
    ///
    /// The stored length is masked: bit 63 is the ASCII flag and not part of
    /// the byte count.
    fn abort_str(&mut self, state: &mut Function<'ctx>, message: ir::ValueId, symbol: &str) {
        self.abort_strs(state, &[message], symbol);
    }

    /// The same, for an entry taking more than one `Str`: the test runner's two
    /// reporting entries take the assertion's kind and the values beside it.
    /// One function rather than three, because the flattening is `lib.rs` §2
    /// rule 1 and there is one of it.
    fn abort_strs(&mut self, state: &mut Function<'ctx>, texts: &[ir::ValueId], symbol: &str) {
        self.abort_strs_continuing(state, texts, symbol);
        state.b.unreachable();
    }

    /// The same call, leaving the block open for the terminator the IR says
    /// follows.
    ///
    /// Which of the two a caller wants is a question about the *block*, not
    /// about the callee: a block the IR continues out of has a terminator of
    /// its own, and a second one is malformed IR. `noreturn` on the call is
    /// what tells LLVM the code after it is dead.
    fn abort_strs_continuing(
        &mut self,
        state: &mut Function<'ctx>,
        texts: &[ir::ValueId],
        symbol: &str,
    ) {
        let word = self.ctx.i64_type();
        let mut params: Vec<inkwell::types::BasicMetadataTypeEnum<'ctx>> = Vec::new();
        let mut call_args: Vec<inkwell::values::BasicMetadataValueEnum<'ctx>> = Vec::new();
        for text in texts {
            let value = self.get(state, *text);
            let [_, bytes, raw] = repr::disassemble_n(state.b, value);
            let raw = int(raw);
            let len = state
                .b
                .and(raw, word.const_int(STR_LEN_MASK, false), "assert.bytes");
            params.push(self.ptr_ty().into());
            params.push(word.into());
            call_args.push(bytes.into());
            call_args.push(len.into());
        }
        let f = self.declare_rt(symbol, &params, None);
        attrs::mark_noreturn(self.ctx, f);
        self.call_noreturn(state.b, f, &call_args);
        state.observed.aborts = true;
    }

    /// A fresh block after a call that does not return, for the instructions the
    /// IR still names.
    fn after_abort(&mut self, state: &mut Function<'ctx>) {
        let after = self.ctx.append_basic_block(state.value, "assert.after");
        state.b.to_end(after);
    }

    /// Binds `dest`, the answer of a call that does not return, in the block
    /// nothing reaches after it. It is bound because the IR that follows names
    /// it, and in the form its type takes: a value held in memory is a buffer,
    /// which an edge into a block copies from.
    fn bind_unreached(&mut self, state: &mut Function<'ctx>, code: &ir::Code, dest: ir::ValueId) {
        let value = self.constant(state.b, code.ty_of(dest), &ir::Const::Undef);
        self.set(state, dest, value);
    }

    // -----------------------------------------------------------------------
    // Reference counting, open-coded
    // -----------------------------------------------------------------------

    /// `incref` and `decref` of an SSA value, over every count it owns.
    ///
    /// Driven by [`repr::Reprs::sites`] rather than by the slot list, which
    /// cannot express a tagged enum's payload (one opaque `Blob`) or a boxed
    /// field's pointee. A slot-driven walk silently skipped every count inside
    /// a `Result<Str, E>`.
    fn incref(&mut self, state: &mut Function<'ctx>, code: &ir::Code, v: ir::ValueId) {
        self.rc(state, code, v, Count::Retain);
    }

    fn decref(&mut self, state: &mut Function<'ctx>, code: &ir::Code, v: ir::ValueId) {
        if state.stack_arrays.contains(&v) {
            return;
        }
        let Some((_, take)) = state.lent_before.filter(|(l, _)| *l == v) else {
            self.rc(state, code, v, Count::Release);
            return;
        };
        // The list a push just wrote in place, with this drop next: the push
        // left the count at the answer's one, so the drop writes nothing.
        let b = state.b;
        let counted = self.ctx.append_basic_block(state.value, "lent.counted");
        let join = self.ctx.append_basic_block(state.value, "lent.done");
        b.cond_br(take, join, counted);
        b.to_end(counted);
        self.rc(state, code, v, Count::Release);
        let b = state.b;
        b.br(join);
        b.to_end(join);
    }

    /// Which `incref`s and `decref`s in a block cancel, by instruction.
    ///
    /// A run of `incref`s of fields of `w`, followed by a `decref w`, with
    /// nothing between them that can call, allocate or count but the
    /// `incref`s themselves, is a run of no-ops when the decrement releases
    /// exactly what the increments retained: each `x` is an unboxed field or
    /// payload field of `w`, and together they are every field of `w` (or of
    /// their variant) that holds a count. A `decref` of `x` itself is
    /// `middle::pairs`'s to cancel, before this runs. The middle end plans it
    /// that way where a match binds a field and then drops what it matched
    /// on, as a lookup in a map does at every level of the tree, and where a
    /// loop takes the lists of a struct apart. LLVM can't fold them itself:
    /// it can't tell the decrement doesn't reach zero.
    ///
    /// A `GetPayload` is only emitted where the variant is known (`ir.rs`), so
    /// `x` being a payload of variant `k` says `w` is variant `k` too, and
    /// every payload of `w` in one run is of the same variant.
    fn cancelled_counts(
        &mut self,
        insts: &[ir::Inst],
        projections: &Map<usize, Projection>,
    ) -> (Vec<bool>, Map<usize, NicheUnpack>) {
        let mut cancelled: Set<usize> = Set::default();
        let mut unpacks: Map<usize, NicheUnpack> = Map::default();
        let mut run: Vec<(usize, ir::ValueId)> = Vec::new();
        for (i, inst) in insts.iter().enumerate() {
            let ir::Inst::IncRef { value: x } = inst else {
                continue;
            };
            if cancelled.contains(&i) {
                continue;
            }
            // The `incref`s up to the first instruction that may count. A pair
            // already cancelled is gone, so it counts nothing.
            run.clear();
            run.push((i, *x));
            let mut end = None;
            let rest = insts.iter().enumerate().skip(i.saturating_add(1));
            for (j, next) in rest.filter(|(j, _)| !cancelled.contains(j)) {
                match next {
                    ir::Inst::IncRef { value } => run.push((j, *value)),
                    _ if cannot_count(next) => {}
                    ir::Inst::DecRef { value, .. } => {
                        end = Some((j, *value));
                        break;
                    }
                    _ => break,
                }
            }
            let Some((j, w)) = end else {
                continue;
            };
            if let Some(taken) = self.holds_only(&run, w, projections) {
                cancelled.extend(taken);
                cancelled.insert(j);
            } else if !self.late_block {
                if let Some((sites, unpack)) = self.pointer_niche_unpack(&run, w, projections) {
                    cancelled.extend(sites);
                    unpacks.insert(j, unpack);
                }
            }
        }
        (
            (0..insts.len()).map(|at| cancelled.contains(&at)).collect(),
            unpacks,
        )
    }

    /// For a `PointerNiche` enum `w`, collects the distinct payload fields
    /// retained by `run` immediately before `decref w`, so the drop can transfer
    /// ownership without child RC traffic when `w` is unique.
    fn pointer_niche_unpack(
        &mut self,
        run: &[(usize, ir::ValueId)],
        w: ir::ValueId,
        projections: &Map<usize, Projection>,
    ) -> Option<(Vec<usize>, NicheUnpack)> {
        let member = |x: ir::ValueId| {
            projections
                .get(&x.index())
                .filter(|(agg, _)| *agg == w)
                .map(|(_, m)| *m)
        };
        let Member::Payload(e, variant, _) = member(run.first()?.1)? else {
            return None;
        };
        let EnumRepr::PointerNiche {
            payload_size,
            payload_align,
            ..
        } = self.reprs.of_enum(self.program, e).repr
        else {
            return None;
        };
        let mut by_field: std::collections::BTreeMap<FieldId, (usize, ir::ValueId)> =
            std::collections::BTreeMap::new();
        for (at, x) in run {
            let Some(Member::Payload(_, _, index)) = member(*x) else {
                continue;
            };
            by_field.entry(index).or_insert((*at, *x));
        }
        let mut sites = Vec::with_capacity(by_field.len());
        let mut taken: Vec<(FieldId, ir::ValueId)> = Vec::with_capacity(by_field.len());
        for (index, (at, x)) in by_field {
            sites.push(at);
            taken.push((index, x));
        }
        (!taken.is_empty()).then_some((
            sites,
            NicheUnpack {
                agg: w,
                e,
                variant,
                payload_size,
                payload_align,
                taken,
            },
        ))
    }

    /// Fused unpack-and-drop for a `PointerNiche` enum whose payload fields
    /// `unpack.taken` were retained right before `decref w`.
    ///
    /// When `w` is uniquely owned (`rc == 1`, unshared), `taken` inherits `w`'s
    /// child counts directly (zero child `incref`/`decref`), any remaining
    /// counted fields are released, and `w`'s block is placed into `Reuse` (or
    /// freed). When `w` is shared or immortal, `taken` is retained first and
    /// `w` is decremented normally.
    fn decref_pointer_niche_unpack(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        w: ir::ValueId,
        unpack: &NicheUnpack,
    ) {
        let (e, variant, payload_size, payload_align, taken) = (
            unpack.e,
            unpack.variant,
            unpack.payload_size,
            unpack.payload_align,
            unpack.taken.as_slice(),
        );
        let head = self.program.types.enum_head(e);
        let ty = head.ty;
        let enum_layout = self.reprs.of_enum(self.program, e);
        let offsets: Vec<u32> = enum_layout
            .variants
            .get(variant)
            .iter()
            .map(|a| a.bytes())
            .collect();
        let p = ptr(self.get(state, w));
        let b = state.b;
        #[cfg(feature = "rc-counts")]
        self.count_rc(b, Count::Release);
        let word = self.ctx.i64_type();
        let header = b.byte_offset(p, i64::from(HEADER_RC_OFFSET), "unp.rcp");
        let shared = self.fork_on_shared(state, p, "unp");

        let rc = state.b.load_int(word, header, Align::of(8), "unp.rc");
        let one = word.const_int(1, false);
        let sole = state.b.icmp(IntPredicate::EQ, rc, one, "unp.sole");
        let unique_bb = self.ctx.append_basic_block(state.value, "unp.unique");
        let live_bb = self.ctx.append_basic_block(state.value, "unp.live");
        let join = self.ctx.append_basic_block(state.value, "unp.done");
        state.b.cond_br(sole, unique_bb, live_bb);

        // Unique path: `taken` inherits `w`'s counts; drop only untaken counted fields.
        state.b.to_end(unique_bb);
        let place = Place {
            base: p,
            align: payload_align,
        };
        let untaken: Vec<(u32, Ty)> = head
            .payloads(self.tables, variant)
            .filter(|(fid, _)| !taken.iter().any(|(f, _)| f == fid))
            .filter(|(_, fty)| self.reprs.counted_type(fty))
            .map(|(fid, fty)| (offsets.get(fid.index()).copied().unwrap_or(0), fty))
            .collect();
        for (off, fty) in untaken {
            self.walk_rc(state, &fty, &place, off, Count::Release);
        }
        self.reuse_or_free(state.b, p, Some(payload_size));
        state.b.br(join);

        // Unshared but rc > 1 or IMMORTAL: retain `taken`, decrement `rc` if not immortal.
        state.b.to_end(live_bb);
        for &(_, val) in taken {
            self.rc(state, code, val, Count::Retain);
        }
        let immortal = word.const_int(IMMORTAL, false);
        let is_immortal = state.b.icmp(IntPredicate::EQ, rc, immortal, "unp.imm");
        let dec_bb = self.ctx.append_basic_block(state.value, "unp.dec");
        state.b.cond_br(is_immortal, join, dec_bb);
        state.b.to_end(dec_bb);
        let next = state.b.sub(rc, one, "unp.next");
        state.b.store(header, next, Align::of(8));
        state.b.br(join);

        // Cross-thread shared path: retain `taken` while `w` is alive, then atomic decref.
        state.b.to_end(shared);
        for &(_, val) in taken {
            self.rc(state, code, val, Count::Retain);
        }
        let decref = self.rt_decref();
        let glue = function_pointer(self.pointer_niche_glue(Op::Release, &ty));
        self.call_cold(state.b, decref, &[p.into(), glue.into()]);
        state.b.br(join);

        state.b.to_end(join);
        self.rc_observed(state, w, Count::Release);
        state.observed.opaque = true;
    }

    /// Saves a unique, flag-free block into [`Reuse`] when a slot exists for
    /// `reuse_size`, or frees it through `buri_rt_free`.
    fn reuse_or_free(&mut self, b: At<'ctx>, p: PointerValue<'ctx>, reuse_size: Option<u32>) {
        let Some(slots) = reuse_size.and_then(|s| self.spare_slots(b, s)) else {
            let free = self.rt_free();
            self.call_cold(b, free, &[p.into()]);
            return;
        };
        let word = self.ctx.i64_type();
        let cap_at = b.byte_offset(p, i64::from(HEADER_CAP_OFFSET), "reuse.capp");
        let cap = b.load_int(word, cap_at, Align::of(8), "reuse.cap");
        let flags = word.const_int(!CAP_MASK, false);
        let unmarked = b.icmp(
            IntPredicate::EQ,
            b.and(cap, flags, "reuse.mark"),
            word.const_zero(),
            "reuse.unmarked",
        );
        let func = b.block().get_parent().or_ice("a block is in a function");
        let keep = self.ctx.append_basic_block(func, "reuse.save");
        let drop = self.ctx.append_basic_block(func, "reuse.drop");
        let done = self.ctx.append_basic_block(func, "reuse.after");
        b.cond_br(unmarked, keep, drop);
        b.to_end(keep);
        self.keep_spare(b, &slots, p);
        b.br(done);
        b.to_end(drop);
        let free = self.rt_free();
        self.call_cold(b, free, &[p.into()]);
        b.br(done);
        b.to_end(done);
    }

    /// The `incref`s of `run` that together hold every count `w` holds, one
    /// per field of `w`, if `run` has them and `w` boxes none of its fields.
    /// The first `incref` of `run` is one of them.
    fn holds_only(
        &mut self,
        run: &[(usize, ir::ValueId)],
        w: ir::ValueId,
        projections: &Map<usize, Projection>,
    ) -> Option<Vec<usize>> {
        let member = |x: ir::ValueId| {
            projections
                .get(&x.index())
                .filter(|(agg, _)| *agg == w)
                .map(|(_, m)| *m)
        };
        let first = member(run.first()?.1)?;
        // Each field of `w` the run retains, once, by the `incref` that does.
        let mut taken: Vec<(FieldId, usize)> = Vec::new();
        for (at, x) in run {
            let Some(m) = member(*x) else {
                continue;
            };
            let index = match (first, m) {
                (Member::Field(_, _), Member::Field(_, index)) => index,
                (Member::Payload(..), Member::Payload(_, _, index)) => index,
                _ => return None,
            };
            if taken.iter().all(|(f, _)| *f != index) {
                taken.push((index, *at));
            }
        }
        let fields: Vec<FieldId> = taken.iter().map(|(f, _)| *f).collect();
        let program = self.program;
        let only = match first {
            Member::Field(rec, _) => {
                let owner = program.type_info(rec.id()).ty;
                let fields_of = program.types.fields(rec).entries();
                self.only_counted(&owner, fields_of.map(|(i, f)| (i, *f)), &fields)
            }
            Member::Payload(e, variant, _) => {
                let head = program.types.enum_head(e);
                if self.reprs.is_pointer_niche(&head.ty) {
                    return None;
                }
                self.only_counted(&head.ty, head.payloads(self.tables, variant), &fields)
            }
        };
        only.then(|| taken.into_iter().map(|(_, at)| at).collect())
    }

    /// Whether no field of `owner` is boxed and only `taken` are counted.
    fn only_counted(
        &mut self,
        owner: &Ty,
        mut fields: impl Iterator<Item = (FieldId, Ty)>,
        taken: &[FieldId],
    ) -> bool {
        fields.all(|(i, f)| {
            !self.reprs.boxes(owner, &f) && (taken.contains(&i) || !self.reprs.counted_type(&f))
        })
    }

    /// What a cancelled `incref` or `decref` would have told the attributes,
    /// so that they come out as they would have with the pair in place.
    fn observe_cancelled(&mut self, state: &mut Function<'ctx>, code: &ir::Code, inst: &ir::Inst) {
        let (v, op) = match inst {
            ir::Inst::IncRef { value } => (*value, Count::Retain),
            ir::Inst::DecRef { value, .. } => (*value, Count::Release),
            _ => return,
        };
        // A pair cancels only over a counted value.
        let _ = code;
        self.rc_observed(state, v, op);
    }

    fn rc(&mut self, state: &mut Function<'ctx>, code: &ir::Code, v: ir::ValueId, op: Count) {
        let ty = match self.type_of(code.ty_of(v)) {
            Some(ty) => ty,
            None => return,
        };
        if !self.reprs.counted_type(&ty) {
            return;
        }
        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(v));
        let value = self.get(state, v);
        if let LayoutRepr::Enum {
            repr: EnumRepr::PointerNiche { payload_size, .. },
            ..
        } = self.reprs.of_ty(&ty).layout.repr
        {
            let p = ptr(value);
            match op {
                Count::Retain => self.incref_pointer(state, p, Counted::Nullable),
                Count::Release => {
                    let g = Some(function_pointer(self.pointer_niche_glue(Op::Release, &ty)));
                    self.decref_pointer(state, p, Counted::Nullable, g, Some(payload_size));
                }
            }
            self.rc_observed(state, v, op);
            return;
        }
        // A value held in memory is walked where it is, and is already the
        // block its type's glue wants.
        if let (true, BasicValueEnum::PointerValue(base)) = (repr::in_memory(&slots), value) {
            if self.reprs.rc_weight(&ty) > OPEN_CODED_RC {
                self.call_glue(state.b, op.op(), &ty, base);
            } else {
                let place = Place {
                    base,
                    align: repr::memory_align(&slots),
                };
                self.walk_rc(state, &ty, &place, 0, op);
            }
            self.rc_observed(state, v, op);
            return;
        }
        let shape = self.spill_shape(code.ty_of(v));
        let place = self.spilled(state.b, &slots, value, shape);
        if self.reprs.rc_weight(&ty) > OPEN_CODED_RC {
            // Too large to write out here: the value goes through its type's
            // glue instead.
            self.call_glue(state.b, op.op(), &ty, place.base);
        } else {
            self.walk_rc(state, &ty, &place, 0, op);
        }
        self.rc_observed(state, v, op);
    }

    /// `value`, of `slots`, at an address: its own for one held in memory, and
    /// otherwise [`Unit::spilled`].
    fn addressed(
        &mut self,
        b: At<'ctx>,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
        shape: (u32, u32),
    ) -> Place<'ctx> {
        if let (true, BasicValueEnum::PointerValue(base)) = (repr::in_memory(slots), value) {
            return Place {
                base,
                align: repr::memory_align(slots),
            };
        }
        self.spilled(b, slots, value, shape)
    }

    /// A value in registers, copied to the stack in a buffer of `(size,
    /// align)`, as `Unit::copy_out` hands one to glue: each of its fields is
    /// then read at its offset, which a value in registers has no way to
    /// answer.
    fn spilled(
        &mut self,
        b: At<'ctx>,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
        (size, align): (u32, u32),
    ) -> Place<'ctx> {
        let pieces = self.pieces(b, slots, value);
        let base = b.entry_buffer(size, Align::of(align));
        self.store_slots(b, base, slots, align, &pieces);
        Place { base, align }
    }

    /// What an `incref` or `decref` of `v` tells the attributes.
    fn rc_observed(&mut self, state: &mut Function<'ctx>, v: ir::ValueId, op: Count) {
        // The same split `observe::local` makes from the IR, made again here
        // through the same function so that the two cannot answer it
        // differently: a count in a parameter's block is `argmem`, and a count
        // anywhere else is the default location.
        if *state.based.get(v) {
            state.observed.writes_args = true;
        } else {
            state.observed.reads_far = true;
            state.observed.writes_far = true;
        }
        if op == Count::Release {
            state.observed.opaque = true;
        }
    }

    /// A retain or release of the value at `place`, `base` bytes in.
    fn walk_rc(
        &mut self,
        state: &mut Function<'ctx>,
        ty: &Ty,
        place: &Place<'ctx>,
        base: u32,
        count: Count,
    ) {
        self.walk(state, ty, &Walk::Count(count, place), base);
    }

    /// The walk `op` makes over a value of type `ty` in memory at `base`:
    /// what a glue function does with the block it is handed.
    fn walk_memory(
        &mut self,
        state: &mut Function<'ctx>,
        ty: &Ty,
        base: PointerValue<'ctx>,
        align: u32,
        op: Op,
    ) {
        let place = Place { base, align };
        let walk = match op {
            Op::Retain => Walk::Count(Count::Retain, &place),
            Op::Release => Walk::Count(Count::Release, &place),
            Op::Copy => Walk::Copy { base, align },
        };
        self.walk(state, ty, &walk, 0);
    }

    /// The walk itself, over a value wherever it is.
    ///
    /// `base` is a byte offset into `place`, added to every site's own. A
    /// nested field is *not* rebased to a new address, because an SSA value has
    /// no address to rebase, so the offset travels
    /// instead of the pointer.
    ///
    /// [`Walk::Copy`] writes its answers back where it found the pointers, so it
    /// is a block's address and not a [`Place`]: the glue functions are handed
    /// a block, and [`Unit::copy_out`] spills into an `alloca`. Nothing in a
    /// copy increments a count: *a copy is not a share*.
    fn walk(&mut self, state: &mut Function<'ctx>, ty: &Ty, walk: &Walk<'_, 'ctx>, base: u32) {
        let b = state.b;
        let held;
        let place = match walk {
            Walk::Count(_, place) => *place,
            Walk::Copy { base, align } => {
                held = Place {
                    base: *base,
                    align: *align,
                };
                &held
            }
        };
        for site in self.reprs.sites(ty).iter() {
            match site {
                Site::Block { offset, glue } => {
                    let at = base.saturating_add(offset.bytes());
                    match walk {
                        // A copy is glue's, which walks memory.
                        Walk::Copy { base, .. } => {
                            let p = b.byte_offset(*base, i64::from(at), "rc.at");
                            if *glue == Glue::Str {
                                self.call_copy_str(b, p);
                            } else {
                                let g = self.glue_pointer(Op::Copy, glue);
                                self.replace_with_copy(b, p, g);
                            }
                        }
                        Walk::Count(count, _) => {
                            let p = self.place_pointer(state.b, place, at);
                            match count {
                                Count::Retain => self.incref_pointer(state, p, Counted::Nullable),
                                Count::Release => {
                                    let g = self.glue_pointer(Op::Release, glue);
                                    let reuse_size = match glue {
                                        Glue::PointerNiche(t) => {
                                            match self.reprs.of_ty(t).layout.repr {
                                                LayoutRepr::Enum {
                                                    repr:
                                                        EnumRepr::PointerNiche { payload_size, .. },
                                                    ..
                                                } => Some(payload_size),
                                                _ => None,
                                            }
                                        }
                                        _ => None,
                                    };
                                    self.decref_pointer(state, p, Counted::Nullable, g, reuse_size);
                                }
                            }
                        }
                    }
                }
                Site::Field(f) => self.walk_field(state, walk, place, base, f),
                // One `switch` on the discriminant and one arm per variant with
                // anything counted in it. The default is the join, not an
                // `unreachable`: a variant with nothing counted has no arm.
                Site::Tagged { tag, arms } => {
                    let b = state.b;
                    let raw = self.place_int(b, place, base, *tag);
                    let i32t = self.ctx.i32_type();
                    let key = b.zext(raw, i32t, "rc.tag");
                    let done = self.ctx.append_basic_block(state.value, "rc.join");
                    let blocks: Vec<BasicBlock<'ctx>> = arms
                        .iter()
                        .map(|_| self.ctx.append_basic_block(state.value, "rc.arm"))
                        .collect();
                    let table: Vec<(IntValue<'ctx>, BasicBlock<'ctx>)> = arms
                        .iter()
                        .zip(&blocks)
                        .map(|(arm, bb)| (i32t.const_int(u64::from(arm.variant), false), *bb))
                        .collect();
                    b.switch(key, done, &table);
                    for (arm, bb) in arms.iter().zip(blocks) {
                        b.to_end(bb);
                        for f in arm.fields.iter() {
                            self.walk_field(state, walk, place, base, f);
                        }
                        b.br(done);
                    }
                    b.to_end(done);
                }
                // The niche: `.None` is the payload's own pointer set to null,
                // so the payload is walked only where it is not — and the
                // *test* is the discriminant, so there is no tag to read.
                Site::Guarded { null_at, ty } => {
                    let at = base.saturating_add(null_at.bytes());
                    let b = state.b;
                    let p = self.place_pointer(b, place, at);
                    let is_null = b.is_null(p, "rc.isnone");
                    let live = self.ctx.append_basic_block(state.value, "rc.some");
                    let done = self.ctx.append_basic_block(state.value, "rc.done");
                    b.cond_br(is_null, done, live);
                    b.to_end(live);
                    self.walk(state, ty, walk, base);
                    b.br(done);
                    b.to_end(done);
                }
            }
        }
    }

    /// One field with counts in it. A boxed field *is* the pointer, so it is
    /// one operation on it and no descent.
    fn walk_field(
        &mut self,
        state: &mut Function<'ctx>,
        walk: &Walk<'_, 'ctx>,
        place: &Place<'ctx>,
        base: u32,
        f: &Field,
    ) {
        let b = state.b;
        let at = base.saturating_add(f.offset.bytes());
        if !f.boxed {
            // A large field of a value in memory is its type's glue's, so a
            // glue body stays one level of its type deep.
            if self.reprs.rc_weight(&f.ty) > OPEN_CODED_RC {
                let p = b.byte_offset(place.base, i64::from(at), "rc.at");
                self.call_glue(state.b, walk.op(), &f.ty, p);
                return;
            }
            self.walk(state, &f.ty, walk, at);
            return;
        }
        match walk {
            Walk::Count(Count::Retain, _) => {
                let p = self.place_pointer(state.b, place, at);
                self.incref_pointer(state, p, Counted::NonNull);
            }
            Walk::Count(Count::Release, _) => {
                let p = self.place_pointer(state.b, place, at);
                let g = self.glue(Op::Release, &f.ty).map(function_pointer);
                self.decref_pointer(state, p, Counted::NonNull, g, None);
            }
            Walk::Copy { base, .. } => {
                let p = b.byte_offset(*base, i64::from(at), "rc.at");
                let g = self.glue(Op::Copy, &f.ty).map(function_pointer);
                self.replace_with_copy(b, p, g);
            }
        }
    }

    /// Runs `op` over the value of type `ty` at `p` through the type's glue.
    fn call_glue(&mut self, b: At<'ctx>, op: Op, ty: &Ty, p: PointerValue<'ctx>) {
        let f = self.made_glue(op, GlueKind::Value, ty);
        self.call_c(b, f, &[p.into()]);
    }

    /// The address `at` bytes into `place`, and the alignment a `scalar`
    /// there may claim.
    fn place_at(
        b: At<'ctx>,
        place: &Place<'ctx>,
        at: u32,
        scalar: Scalar,
    ) -> (PointerValue<'ctx>, Align) {
        let p = b.byte_offset(place.base, i64::from(at), "rc.p");
        let slot = Slot {
            offset: at,
            ty: SlotTy::Scalar(scalar),
        };
        (p, Align::of(repr::access_align(place.align, slot)))
    }

    /// The pointer `at` bytes into `place`.
    fn place_pointer(&self, b: At<'ctx>, place: &Place<'ctx>, at: u32) -> PointerValue<'ctx> {
        let (p, align) = Self::place_at(b, place, at, Scalar::Ptr);
        b.load_ptr(self.ptr_ty(), p, align, "rc.v")
    }

    /// The integer `scalar` `at` bytes into `place`.
    fn place_int(
        &self,
        b: At<'ctx>,
        place: &Place<'ctx>,
        at: u32,
        scalar: Scalar,
    ) -> IntValue<'ctx> {
        let (p, align) = Self::place_at(b, place, at, scalar);
        b.load_int(repr::int_type(self.ctx, scalar.size()), p, align, "rc.v")
    }

    /// `incref`: a **saturating** increment of the header count.
    ///
    /// A load, a saturating add, a store,
    /// branchless after the null test. `IMMORTAL` is `u64::MAX` and saturation
    /// keeps it there without a branch, which is what makes a literal `Str` and
    /// an interned constant free.
    fn incref_pointer(&mut self, state: &mut Function<'ctx>, p: PointerValue<'ctx>, kind: Counted) {
        let b = state.b;
        let join = match kind {
            // Null checks are eliminated wherever the layout says the pointer
            // is non-null, which is only the indirection a recursive type's
            // field is behind.
            Counted::NonNull => None,
            Counted::Nullable => {
                let is_null = b.is_null(p, "isnull");
                let body = self.ctx.append_basic_block(state.value, "inc.some");
                let join = self.ctx.append_basic_block(state.value, "inc.done");
                b.cond_br(is_null, join, body);
                b.to_end(body);
                Some(join)
            }
        };
        #[cfg(feature = "rc-counts")]
        self.count_rc(b, Count::Retain);
        let word = self.ctx.i64_type();
        let header = b.byte_offset(p, i64::from(HEADER_RC_OFFSET), "rc.p");

        // === G2 begin: the shared fork ======================================
        // `cap`'s bit 63 says the block may be reached from more than one
        // thread, and it chooses which of the two counts below runs. It is
        // never set today, so the whole of what the fork costs a shipping
        // program is itself: one load, from the same 16-byte header line the
        // count is already in, and one bit test whose answer never changes.
        let shared = self.fork_on_shared(state, p, "inc");
        let meet = self.ctx.append_basic_block(state.value, "inc.meet");
        // === G2 end =========================================================

        let rc = b.load_int(word, header, Align::of(8), "rc");
        let one = word.const_int(1, false);
        let bumped = b.add(rc, one, "rc.inc");
        let immortal = word.const_int(IMMORTAL, false);
        // The saturation: `rc == IMMORTAL ? IMMORTAL : rc + 1`. One `cmov` on
        // x86-64, one `csinv` on aarch64, and `IMMORTAL` stays `IMMORTAL`.
        let is_immortal = b.icmp(IntPredicate::EQ, rc, immortal, "rc.imm");
        let next = b.select(is_immortal, immortal, bumped, "rc.sat");
        b.store(header, next, Align::of(8));
        b.br(meet);

        // === G2 begin: the atomic increment =================================
        // A **call**, where the unshared arm is open-coded, and the asymmetry
        // is the point. `buri_rt_incref` forks on the same bit and takes the
        // same atomic arm, so there is one atomic sequence in the tree per
        // backend rather than two — and the sequence is cold by construction,
        // because nothing sets the bit.
        //
        // It is also **half the price**. Open-coding the saturating
        // `atomicrmw` here instead puts it in front of `opt` at every
        // reference operation in the program, and that was measured: the
        // open-coded form cost a median **+46 %** of native release lowering
        // where this one costs **+21 %**. The
        // machine code on the arm every program actually takes is the same two
        // instructions either way.
        b.to_end(shared);
        let incref = self.rt_incref();
        self.call_cold(b, incref, &[p.into()]);
        b.br(meet);
        // === G2 end =========================================================

        b.to_end(meet);
        if let Some(join) = join {
            b.br(join);
            b.to_end(join);
        }
    }

    // === G2 begin: the three pieces both counts share =======================

    /// The fork on `cap`'s bit 63: emit the test, and leave the builder in the
    /// **unshared** arm.
    ///
    /// Returns the block the caller fills with the atomic form; where the two
    /// arms rejoin is the caller's business, because the increment's arms meet
    /// and the decrement's do not (its two both run into `dec.free`).
    ///
    /// The load is of `cap` at `p - 8`, which shares a cache line with the
    /// count at `p - 16` by construction (the header is 16 bytes and the
    /// payload is 16-byte aligned), so on a block whose
    /// count is about to be touched anyway the fork's memory cost is nothing.
    /// The test is a sign test on a 64-bit word: `tbz`/`tbnz` on aarch64, a
    /// `js`/`jns` on x86-64.
    ///
    /// The unshared arm is the *false* arm, so it is the fallthrough, and the
    /// branch carries a weight saying so. Today that is exactly right — G1
    /// reserved the bit and nothing sets it — and after G3 it is still right:
    /// a value that crosses a task boundary is the exception.
    fn fork_on_shared(
        &mut self,
        state: &mut Function<'ctx>,
        p: PointerValue<'ctx>,
        tag: &str,
    ) -> BasicBlock<'ctx> {
        let b = state.b;
        let word = self.ctx.i64_type();
        let plain = self
            .ctx
            .append_basic_block(state.value, &format!("{tag}.plain"));
        let shared = self
            .ctx
            .append_basic_block(state.value, &format!("{tag}.shared"));
        let capp = b.byte_offset(p, i64::from(HEADER_CAP_OFFSET), &format!("{tag}.capp"));
        let b = state.b;
        let cap = b.load_int(word, capp, Align::of(8), &format!("{tag}.cap"));
        let flag = word.const_int(CAP_SHARED_FLAG, false);
        let bit = b.and(cap, flag, &format!("{tag}.mt"));
        let zero = word.const_zero();
        let is_shared = b.icmp(IntPredicate::NE, bit, zero, &format!("{tag}.isshared"));
        // A block without the bit is still shared once the mask is set. Asked
        // second, so a block marked after sharing began never loads it.
        let unmarked = self.shares.then(|| {
            self.ctx
                .append_basic_block(state.value, &format!("{tag}.unmarked"))
        });
        let br = b.cond_br(is_shared, shared, unmarked.unwrap_or(plain));
        self.unlikely(br);
        if let Some(unmarked) = unmarked {
            b.to_end(unmarked);
            let mask = self.mask_load(b, tag);
            let set = b.icmp(IntPredicate::NE, mask, zero, &format!("{tag}.late"));
            let br = b.cond_br(set, shared, plain);
            self.unlikely(br);
        }
        b.to_end(plain);
        shared
    }
    /// [`owned::find`] over `code`, in a program with one thread. With a
    /// second thread, a block another thread may reach is never written in
    /// place, whatever this body knows about it. `held` is the parameter
    /// every caller hands a list held once. Where `calls`, a call of a
    /// function this unit defines is read by [`Unit::callee_facts`].
    fn owned_lists(
        &mut self,
        code: &ir::Code,
        held: Option<ir::ValueId>,
        calls: bool,
    ) -> owned::Owned {
        if self.shares {
            return owned::Owned::default();
        }
        let dropped = dropped_after_push(code, |inst| {
            let (Route::Row(entry), _, dest, args) = self.row_of(inst)? else {
                return None;
            };
            let list = c_params(entry, args).find_map(|p| match p {
                CParam::Arg(runtime::Arg::Elems, a) => Some(a),
                _ => None,
            })?;
            (Splice::of(entry.runs) == Some(Splice::Push)).then_some((list, dest))
        });
        let consts: Set<ir::ValueId> = code
            .blocks()
            .iter()
            .flat_map(|b| &b.insts)
            .filter_map(|inst| match inst {
                ir::Inst::Const { dest, .. } => Some(*dest),
                _ => None,
            })
            .collect();
        let classify = |unit: &mut Self, inst: &ir::Inst| {
            if let ir::Inst::MakeArray { dest, ty, elems } = inst {
                if !elems.is_empty() {
                    let elem = unit.program.types.elem(*ty);
                    let r = unit.reprs.of_ty(&elem);
                    let may_immortal = matches!(
                        r.slots.as_slice(),
                        [Slot {
                            offset: 0,
                            ty: SlotTy::Scalar(
                                Scalar::I8
                                    | Scalar::I16
                                    | Scalar::I32
                                    | Scalar::I64
                                    | Scalar::F32
                                    | Scalar::F64
                            ),
                        }]
                    ) && elems.iter().all(|e| consts.contains(e));
                    if r.layout.stride != 0 && !may_immortal {
                        return owned::ListUse::Fresh(*dest);
                    }
                }
                return owned::ListUse::Other;
            }
            let facts = match inst {
                ir::Inst::Call { dest, func, args } if calls => {
                    unit.callee_facts(*func).map(|f| (f, *dest, args))
                }
                _ => None,
            };
            if let Some((facts, dest, args)) = facts {
                return owned::ListUse::Call {
                    list: facts.taken.and_then(|at| args.get(at).copied()),
                    dest,
                    fresh: facts.answers,
                    keeps: facts.keeps,
                };
            }
            let Some((route, answer, dest, args)) = unit.row_of(inst) else {
                return owned::ListUse::Other;
            };
            match route {
                Route::OpenCoded("list.length") => match args.first() {
                    Some(list) => owned::ListUse::Reads(*list),
                    None => owned::ListUse::Other,
                },
                Route::Row(entry) => {
                    let list = c_params(entry, args).find_map(|p| match p {
                        CParam::Arg(runtime::Arg::Elems, a) => Some(a),
                        _ => None,
                    });
                    let (Some(splice), ir::Answer::Out, Some(list)) =
                        (Splice::of(entry.runs), answer, list)
                    else {
                        // A row that takes its list over tests the count
                        // itself, and nothing names the list after it.
                        return match list {
                            Some(l)
                                if (args.iter().position(|a| *a == l))
                                    .is_some_and(|at| rc::takes_argument(entry.key, at)) =>
                            {
                                owned::ListUse::Gives(l)
                            }
                            _ => owned::ListUse::Other,
                        };
                    };
                    // As `Unit::splice` decides: a replace is open-coded
                    // wherever its element has a size. A push's answer is
                    // held once from the drop of the list it read on, where
                    // that drop comes next.
                    let fresh = splice == Splice::Replace
                        && unit
                            .generic_element(code, dest, entry, args)
                            .is_some_and(|elem| unit.reprs.of_ty(&elem).layout.stride != 0)
                        || dropped.contains(&dest);
                    owned::ListUse::Splice {
                        list,
                        dest,
                        fresh,
                        keeps: splice != Splice::Push,
                    }
                }
                _ => owned::ListUse::Other,
            }
        };
        owned::find(
            code,
            |inst| classify(self, inst),
            |v| matches!(code.ty_of(v), ir::Type::Agg(ir::Agg::List(_))),
            held,
        )
    }

    /// What a caller may know of `f`, a function the unit being defined
    /// holds ([`Unit::defining`]): which list parameter it takes over on its
    /// way in, and whether it answers a list held once. Read from `f`'s own
    /// [`owned::find`], which reads no call's facts in turn, so a caller
    /// knows less than `f`'s own body does, never more.
    fn callee_facts(&mut self, f: FuncIdx) -> Option<CalleeFacts> {
        let target = self.program.funcs.get(f);
        let code = target.code()?;
        if self.defining != Some(target.unit) {
            return None;
        }
        if let Some(facts) = self.facts.get(&f) {
            return Some(*facts);
        }
        let prepared = self.prepare(f, target, code);
        let code = prepared.code(code);
        let owned = self.owned_lists(code, None, false);
        let params = &code.entry().params;
        let entered = code.blocks().iter().find_map(|block| {
            let ir::Term::Jump(t) = &block.term else {
                return None;
            };
            let into = &code.get(t.block).params;
            into.iter().zip(&t.args).find_map(|(p, a)| {
                owned
                    .entered
                    .contains(p)
                    .then(|| params.iter().position(|q| q == a))?
            })
        });
        // Else a list parameter it splices and names nowhere that counts.
        let mut keeps = false;
        let taken = entered.or_else(|| {
            params.iter().position(|p| {
                matches!(code.ty_of(*p), ir::Type::Agg(ir::Agg::List(_)))
                    && self.owned_lists(code, Some(*p), false).takes
            })
        });
        if let Some(p) = taken.and_then(|at| params.get(at)) {
            keeps = self.owned_lists(code, Some(*p), false).answers;
        }
        let facts = CalleeFacts {
            taken,
            answers: owned.answers,
            keeps,
        };
        self.facts.insert(f, facts);
        Some(facts)
    }

    /// Whether a replace's list is one a lent copy borrows ([`lent`]).
    fn replaces_borrowed(
        &self,
        state: &Function<'ctx>,
        entry: &'static runtime::Entry,
        args: &[ir::ValueId],
    ) -> bool {
        c_params(entry, args).any(
            |p| matches!(p, CParam::Arg(runtime::Arg::Elems, a) if state.borrowed.contains(&a)),
        )
    }

    /// A replace on a list a lent copy borrows: always a copy, through
    /// `buri_rt_map_replace_at_lent`, which takes no count of the list and
    /// answers one held once. A list of scalars with the index inside it is
    /// copied by [`Unit::copy_list`]'s function instead, and the item stored
    /// over its slot.
    fn lent_replace(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        entry: &'static runtime::Entry,
        args: &[ir::ValueId],
        elem: &Ty,
    ) {
        let (dslots, size, dalign) = self.dest_shape(code, dest);
        state.observed.allocates = true;
        state.observed.opaque = true;
        let (stride, slots, align) = {
            let r = self.reprs.of_ty(elem);
            (r.layout.stride, r.slots.clone(), r.layout.align)
        };
        let (mut list, mut at, mut item) = (None, None, None);
        for param in c_params(entry, args) {
            match param {
                CParam::Arg(runtime::Arg::Elems, a) => list = Some(a),
                CParam::Arg(runtime::Arg::Scalar, a) => at = Some(a),
                CParam::Arg(runtime::Arg::Spilled, a) => item = Some(a),
                _ => {}
            }
        }
        let past = (entry, Some("buri_rt_map_replace_at_lent"), Slow::Likely);
        // A list of zero-sized elements has no block, and keeps none.
        let scalars = (stride != 0) & !self.reprs.counted_type(elem);
        let (Some(list), Some(at), Some(item), true) = (list, at, item, scalars) else {
            let (p, n) = self.splice_slow(state, code, past, args, elem, (size, dalign));
            let value = self.assemble(state.b, &dslots, &[p.into(), n.into()]);
            self.set(state, dest, value);
            return;
        };
        let b = state.b;
        let value = self.get(state, list);
        let [base, len] = repr::disassemble_n(b, value);
        let (base, len) = (ptr(base), int(len));
        let at = int(self.get(state, at));
        let item = self.get(state, item);
        let copy = self.ctx.append_basic_block(state.value, "lent.copy");
        let slow = self.ctx.append_basic_block(state.value, "lent.call");
        let join = self.ctx.append_basic_block(state.value, "lent.join");
        let inside = b.icmp(IntPredicate::ULT, at, len, "lent.in");
        b.cond_br(inside, copy, slow);
        b.to_end(copy);
        let fresh = self.copied(b, base, len, elem);
        let slot = self.elem_at(b, fresh, at, stride, "lent.slot");
        self.store_value(b, slot, &slots, align, item);
        let copied = b.block();
        b.br(join);
        b.to_end(slow);
        let (p, n) = self.splice_slow(state, code, past, args, elem, (size, dalign));
        let b = state.b;
        let called = b.block();
        b.br(join);
        b.to_end(join);
        let rptr = b.phi(self.ptr_ty(), "lent.rptr");
        rptr.add_incoming(&[(&fresh, copied), (&p, called)]);
        let rlen = b.phi(self.ctx.i64_type(), "lent.rlen");
        rlen.add_incoming(&[(&len, copied), (&n, called)]);
        let parts = [rptr.as_basic_value(), rlen.as_basic_value()];
        let value = self.assemble(b, &dslots, &parts);
        self.set(state, dest, value);
    }

    /// A fresh block holding a copy of the list of `len` `elem`s at `base`,
    /// scalars, with at least one: a call to [`Unit::copy_list`]'s function.
    fn copied(
        &mut self,
        b: At<'ctx>,
        base: PointerValue<'ctx>,
        len: IntValue<'ctx>,
        elem: &Ty,
    ) -> PointerValue<'ctx> {
        let f = self.copy_list(elem);
        b.pointer(b.call_answering(f, &[base.into(), len.into()], "copy.fresh"))
    }

    /// The function that copies a list of `elem`s, scalars, with at least one
    /// in it: `buri_rt_alloc_copy`, then the bytes, in line up to
    /// [`SHIFTED_INLINE`]. The runtime's copy is a call with the element's
    /// glue, its count test and its register saves on top. One per element
    /// type in a unit, out of line, so that the functions calling it stay
    /// small enough to inline.
    fn copy_list(&mut self, elem: &Ty) -> FunctionValue<'ctx> {
        let key = ("buri_rt_alloc_copy", *elem, false);
        if let Some(f) = self.splices.get(&key) {
            return *f;
        }
        let word = self.ctx.i64_type();
        let ty = self
            .ptr_ty()
            .fn_type(&[self.ptr_ty().into(), word.into()], false);
        let name = format!("buri.copied.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let f = self.module.add_function(&name, ty, Some(Linkage::Private));
        self.splices.insert(key, f);
        self.pending.push(Job::Copy {
            value: f,
            elem: *elem,
        });
        f
    }

    /// [`Unit::copy_list`]'s body.
    fn build_copy(&mut self, state: &mut Function<'ctx>, value: FunctionValue<'ctx>, elem: &Ty) {
        let word = self.ctx.i64_type();
        let base = value
            .get_nth_param(0)
            .and_then(|p| p.try_into().ok())
            .unwrap_or_else(|| self.ptr_ty().const_null());
        let len = value
            .get_nth_param(1)
            .map_or_else(|| word.const_zero(), BasicValueEnum::into_int_value);
        let stride = self.reprs.of_ty(elem).layout.stride;
        let b = state.b;
        let bytes = b.nuw_nsw_mul(len, word.const_int(u64::from(stride), false), "copy.bytes");
        let answer = self.ptr_ty().as_basic_type_enum();
        let f = self.declare_rt("buri_rt_alloc_copy", &[word.into()], Some(answer));
        let call = b.call_answering(f, &[bytes.into()], "copy.fresh");
        attrs::set_call_convention(call, attrs::C);
        let fresh = b.pointer(call);
        self.move_bytes(state, fresh, base, bytes, SHIFTED_INLINE);
        state.b.ret(fresh.as_basic_value_enum());
    }

    /// The list `inst` replaces in, where a lent copy may borrow it: a
    /// replace with an element the backend sizes ([`Unit::lent_replace`]).
    fn lent_replaced(&mut self, code: &ir::Code, inst: &ir::Inst) -> Option<ir::ValueId> {
        let (list, entry, answer, dest, args) = self.replace_of(inst)?;
        (self.generic_element(code, dest, entry, args))
            .filter(|_| answer == ir::Answer::Out)
            .map(|_| list)
    }

    /// [`lent::find`] for parameter `at` of `f`, a function the unit being
    /// defined holds.
    fn lendable(&mut self, f: FuncIdx, at: usize) -> Option<std::rc::Rc<Set<ir::ValueId>>> {
        let target = self.program.funcs.get(f);
        let code = target.code()?;
        if self.defining != Some(target.unit) {
            return None;
        }
        if let Some(known) = self.lendable.get(&(f, at)) {
            return known.clone();
        }
        let prepared = self.prepare(f, target, code);
        let code = prepared.code(code);
        let found =
            lent::find(code, at, |inst| self.lent_replaced(code, inst)).map(std::rc::Rc::new);
        self.lendable.insert((f, at), found.clone());
        found
    }

    /// The calls in a block that lend a value the caller keeps ([`lent`]),
    /// by position, each with the parameter it lends; and the `incref`s those
    /// calls no longer need, with `None`. The `incref` of `x` comes before
    /// the call in the same block with nothing between them naming `x`, and
    /// the call hands `x` on once: to a callee that may borrow it, or as the
    /// list a replace copies ([`Unit::lent_replace`]).
    fn lends(
        &mut self,
        code: &ir::Code,
        insts: &[ir::Inst],
        cancelled: &[bool],
    ) -> Map<usize, Option<usize>> {
        let mut out = Map::default();
        let mut pending: Map<ir::ValueId, usize> = Map::default();
        let mut operands = Vec::new();
        for (j, inst) in insts.iter().enumerate() {
            if cancelled.get(j) == Some(&true) {
                continue;
            }
            operands.clear();
            inst.operands(&mut operands);
            if !pending.is_empty() {
                let once = |a: &ir::ValueId| operands.iter().filter(|b| *b == a).count() == 1;
                let lent = match inst {
                    ir::Inst::Call { func, args, .. } if self.func(*func).runtime().is_none() => {
                        args.iter().enumerate().find(|(at, a)| {
                            once(a)
                                && pending.contains_key(a)
                                && self.lendable(*func, *at).is_some()
                        })
                    }
                    _ => (self.lent_replaced(code, inst))
                        // A replace can't name its list twice: its item is
                        // an element.
                        .filter(|list| pending.contains_key(list))
                        .and_then(|list| operands.iter().enumerate().find(|(_, a)| **a == list)),
                };
                if let Some((at, a)) = lent {
                    out.extend(pending.get(a).map(|i| (*i, None)));
                    out.insert(j, Some(at));
                }
            }
            for v in &operands {
                pending.remove(v);
            }
            if let ir::Inst::IncRef { value } = inst {
                pending.insert(*value, j);
            }
        }
        out
    }

    /// A copy of `f` whose callers each hand a parameter the way `variant`
    /// says: a list held once, so it skips taking that list over
    /// ([`CalleeFacts::taken`]), or a value they keep, which it borrows
    /// ([`lent`]). Private: only this unit's callers know it.
    fn held_variant(&mut self, f: FuncIdx, variant: Variant) -> FunctionValue<'ctx> {
        if let Some(v) = self.held.get(&(f, variant)) {
            return *v;
        }
        let func = self.func(f);
        let ty = self.declare(f).get_type();
        let name = match variant {
            Variant::Held(_) => format!("{}.held", func.symbol),
            Variant::Lent(at) => format!("{}.lent{at}", func.symbol),
        };
        let v = self.module.add_function(&name, ty, Some(Linkage::Private));
        attrs::set_convention(v, attrs::FAST);
        let sig = self.machine_of(&func.sig);
        let observed = *self.observed.get(f);
        attrs::decorate(self.ctx, v, &func.facts, observed, &sig, HEAP_ALIGN);
        self.held.insert((f, variant), v);
        self.held_bodies.push((v, f, variant));
        v
    }

    /// The runtime row `inst` calls, with its answer, its result and its
    /// arguments. A row is called as an intrinsic, or as a function whose body
    /// is the row, as `Unit::call` routes it.
    fn row_of<'i>(
        &self,
        inst: &'i ir::Inst,
    ) -> Option<(Route<'a>, ir::Answer, ir::ValueId, &'i [ir::ValueId])> {
        match inst {
            ir::Inst::CallIntrinsic {
                dest,
                key,
                answer,
                args,
            } => Some((*self.routes.calls.get(*key), *answer, *dest, &args[..])),
            ir::Inst::Call { dest, func, args } => self
                .func(*func)
                .runtime()
                .map(|r| (*self.routes.bodies.get(r.key), r.answer, *dest, &args[..])),
            _ => None,
        }
    }

    /// The list a `replaceAt` reads, where `inst` is one: its result is as
    /// long as that list, whatever the index ([`versioned`]).
    fn replaced(&self, inst: &ir::Inst) -> Option<ir::ValueId> {
        self.replace_of(inst).map(|(list, ..)| list)
    }

    /// The list a `replaceAt` reads, with its row: entry, answer, result
    /// and arguments.
    #[allow(clippy::type_complexity)]
    fn replace_of<'i>(
        &self,
        inst: &'i ir::Inst,
    ) -> Option<(
        ir::ValueId,
        &'static runtime::Entry,
        ir::Answer,
        ir::ValueId,
        &'i [ir::ValueId],
    )> {
        let (Route::Row(entry), answer, dest, args) = self.row_of(inst)? else {
            return None;
        };
        (Splice::of(entry.runs) == Some(Splice::Replace))
            .then(|| {
                c_params(entry, args).find_map(|p| match p {
                    CParam::Arg(runtime::Arg::Elems, a) => Some(a),
                    _ => None,
                })
            })
            .flatten()
            .map(|list| (list, entry, answer, dest, args))
    }

    /// [`reserve::find`] over `code`, by the entry block and the list's
    /// position. Only a jump sets room aside ([`Unit::reserve_edge`]).
    #[allow(clippy::type_complexity)]
    fn reserves(&self, code: &ir::Code) -> Map<(usize, usize), (reserve::Count, Vec<ir::ValueId>)> {
        let pushed = |inst: &ir::Inst| {
            let (Route::Row(entry), _, dest, args) = self.row_of(inst)? else {
                return None;
            };
            let list = c_params(entry, args).find_map(|p| match p {
                CParam::Arg(runtime::Arg::Elems, a) => Some(a),
                _ => None,
            })?;
            (Splice::of(entry.runs) == Some(Splice::Push)).then_some((list, dest))
        };
        reserve::find(code, pushed)
            .into_iter()
            .filter(|r| matches!(code.get(ir::BlockId::at(r.entry)).term, ir::Term::Jump(_)))
            .map(|r| ((r.entry, r.at), (r.count, r.pushes)))
            .collect()
    }

    /// Evaluates a loop's [`reserve::Count`] at its entry block.
    fn reserve_count(&self, state: &Function<'ctx>, count: reserve::Count) -> IntValue<'ctx> {
        let b = state.b;
        let word = self.ctx.i64_type();
        let zero = word.const_zero();
        match count {
            reserve::Count::Down(n) => int(self.get(state, n)),
            reserve::Count::Up { start, limit } => {
                let start = int(self.get(state, start));
                let limit = match limit {
                    reserve::Bound::Value(v) => int(self.get(state, v)),
                    reserve::Bound::Const(c) => word.const_int(c as u64, true),
                };
                let has_trips = b.icmp(IntPredicate::SLT, start, limit, "reserve.up");
                let diff = b.sub(limit, start, "reserve.diff");
                int(b.select(has_trips, diff, zero, "reserve.cnt"))
            }
            reserve::Count::UpArray {
                start,
                array,
                offset,
            } => {
                let start = int(self.get(state, start));
                let list = self.get(state, array);
                let [_, len] = repr::disassemble_n(b, list);
                let len = int(len);
                let off = word.const_int(offset, false);
                let ge_off = b.icmp(IntPredicate::SGE, start, off, "reserve.ge");
                let idx = b.sub(start, off, "reserve.idx");
                let below = b.icmp(IntPredicate::ULT, idx, len, "reserve.in");
                let has_trips = b.and(ge_off, below, "reserve.ok");
                let diff = b.sub(len, idx, "reserve.rem");
                int(b.select(has_trips, diff, zero, "reserve.cnt"))
            }
        }
    }

    /// Hands the runtime each list the jump from `from` passes into a counted
    /// push loop ([`reserve::find`]), for room for the loop's pushes.
    /// [`Unit::own_edge`] never takes such an edge's list over: every trip
    /// passes the loop a push's answer, which is never held once by
    /// [`owned::find`]'s reckoning, so the parameter is entered only where
    /// this edge's list is held once already, and that edge is left be.
    fn reserve_edge(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        from: usize,
        target: &ir::Target,
    ) {
        for (at, a) in target.args.iter().enumerate() {
            let Some((count, pushes)) = state.reserves.get(&(from, at)).cloned() else {
                continue;
            };
            let elem = self
                .list_element(code.ty_of(*a))
                .or_ice("a list a loop pushes onto is a list");
            let f = self.reserve_list(&elem);
            let value = self.get(state, *a);
            let count = self.reserve_count(state, count);
            for push in pushes {
                state.roomy_pushes.insert(push, count);
            }
            let b = state.b;
            let [base, len] = repr::disassemble_n(b, value);
            let reserved = b
                .call(f, &[base.into(), len.into(), count.into()])
                .try_as_basic_value()
                .basic()
                .or_ice("a reserved list answers its block");
            let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*a));
            let list = self.assemble(b, &slots, &[reserved, len]);
            state.owned_args.insert((from, 0, at), list);
        }
    }

    /// Makes each list the edge `(from, k)` passes into a parameter of
    /// [`owned::Owned::entered`] held once, where it may not be already
    /// ([`Unit::own_list`]), for [`Unit::fill_phis`] to pass on.
    fn own_edge(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        (from, k): (usize, usize),
        target: &ir::Target,
    ) {
        let params = &code.get(target.block).params;
        for (at, (p, a)) in params.iter().zip(&target.args).enumerate() {
            // A list whose room the edge set aside is held once already.
            if !state.owned.entered.contains(p)
                || state.owned.safe.contains(a)
                || state.owned_args.contains_key(&(from, k, at))
            {
                continue;
            }
            let elem = self
                .list_element(code.ty_of(*p))
                .or_ice("a parameter that takes a list over is a list");
            let f = self.own_list(&elem, false);
            let value = self.get(state, *a);
            let b = state.b;
            let [base, len] = repr::disassemble_n(b, value);
            let call = b.call(f, &[base.into(), len.into()]);
            let owned = call
                .try_as_basic_value()
                .basic()
                .or_ice("an owned list answers its block");
            let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(*p));
            let list = self.assemble(b, &slots, &[owned, len]);
            state.owned_args.insert((from, k, at), list);
        }
    }

    /// The function that answers a list of `elem`s held once with room for a
    /// count of pushes: its own block where it already is and has the room,
    /// and otherwise the runtime's (`buri_rt_list_reserve`). One per element
    /// type in a unit, small enough for LLVM to inline the test.
    fn reserve_list(&mut self, elem: &Ty) -> FunctionValue<'ctx> {
        let key = ("buri_rt_list_reserve", *elem, false);
        if let Some(f) = self.splices.get(&key) {
            return *f;
        }
        let word = self.ctx.i64_type();
        let ty = self
            .ptr_ty()
            .fn_type(&[self.ptr_ty().into(), word.into(), word.into()], false);
        let name = format!("buri.reserve.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let f = self.module.add_function(&name, ty, Some(Linkage::Private));
        self.splices.insert(key, f);
        self.pending.push(Job::Reserve {
            value: f,
            elem: *elem,
        });
        f
    }

    /// The header of the list `base` names, where its count and capacity are
    /// read: a constant one of count and capacity zero for a null block, an
    /// empty list.
    fn header_of(&mut self, b: At<'ctx>, base: PointerValue<'ctx>) -> PointerValue<'ctx> {
        let word = self.ctx.i64_type();
        let header = word.array_type(2);
        let none = self
            .module
            .get_global("buri.owned.none")
            .unwrap_or_else(|| {
                let g = self.module.add_global(header, None, "buri.owned.none");
                g.set_linkage(Linkage::Private);
                g.set_constant(true);
                g.set_initializer(&header.const_zero());
                g.set_alignment(16);
                g
            });
        let past = b.byte_offset(none.as_pointer_value(), i64::from(HEADER_BYTES), "own.none");
        let some = b.icmp(
            IntPredicate::NE,
            b.ptr_to_int(base, word, "own.addr"),
            word.const_zero(),
            "own.some",
        );
        ptr(b.select(some, base, past, "own.at"))
    }

    /// [`Unit::reserve_list`]'s body: the count and room tests, and the
    /// runtime's copy where they fail. A count that isn't positive reads as
    /// more than any room, unsigned, and the runtime hands the list back. A
    /// block held once with the room stays, so a loop entered with room to
    /// spare, as one appending to a long list is, pays only these tests. A
    /// shared one is copied here rather than by the first push, so the loop's
    /// pushes need no tests of their own ([`Function::roomy_pushes`]).
    fn build_reserve(&mut self, state: &mut Function<'ctx>, value: FunctionValue<'ctx>, elem: &Ty) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let base = value
            .get_nth_param(0)
            .and_then(|p| p.try_into().ok())
            .unwrap_or_else(|| self.ptr_ty().const_null());
        let [len, count] = [1, 2].map(|i| {
            value
                .get_nth_param(i)
                .map_or_else(|| word.const_zero(), BasicValueEnum::into_int_value)
        });
        let stride = self.reprs.of_ty(elem).layout.stride;
        let at = self.header_of(b, base);
        let cap_at = b.byte_offset(at, i64::from(HEADER_CAP_OFFSET), "reserve.capp");
        let cap = b.load_int(word, cap_at, Align::of(8), "reserve.flagged");
        // Elements the block holds room for past the list's end. A block of
        // `len` elements has room for at least those, and the null block's
        // capacity of zero goes with a length of zero.
        let room = b.udiv(
            b.and(cap, word.const_int(CAP_MASK, false), "reserve.cap"),
            word.const_int(u64::from(stride.max(1)), false),
            "reserve.room",
        );
        let spare = b.sub(room, len, "reserve.spare");
        let fits = b.icmp(IntPredicate::ULE, count, spare, "reserve.fits");
        // `buri_rt_unique_cap`'s test, as an open-coded splice makes it.
        let rc_at = b.byte_offset(at, i64::from(HEADER_RC_OFFSET), "reserve.rcp");
        let rc = b.load_int(word, rc_at, Align::of(8), "reserve.rc");
        let sole = b.icmp(
            IntPredicate::EQ,
            rc,
            word.const_int(1, false),
            "reserve.one",
        );
        let marked = match self.shared_mask(b, "reserve") {
            Some(mask) => b.or(cap, mask, "reserve.marked"),
            None => cap,
        };
        let flags = word.const_int(CAP_SHARED_FLAG | layout::CAP_SETTLED_FLAG, false);
        let unmarked = b.icmp(
            IntPredicate::EQ,
            b.and(marked, flags, "reserve.flags"),
            word.const_zero(),
            "reserve.unmarked",
        );
        let held = b.and(sole, unmarked, "reserve.held");
        let fits = b.and(fits, held, "reserve.kept");
        let keep = self.ctx.append_basic_block(value, "reserve.keep");
        let call = self.ctx.append_basic_block(value, "reserve.call");
        b.cond_br(fits, keep, call);
        b.to_end(keep);
        b.ret(base.as_basic_value_enum());
        b.to_end(call);
        let carried = (stride, Some(*elem));
        let argv = [
            base.into(),
            len.into(),
            count.into(),
            self.entry_extra(runtime::Arg::Stride, carried),
            self.entry_extra(runtime::Arg::Retain, carried),
            self.entry_extra(runtime::Arg::Release, carried),
        ];
        let types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt("buri_rt_list_reserve", &types, Some(self.ptr_ty().into()));
        let reserved = self
            .call_c(b, f, &argv)
            .try_as_basic_value()
            .basic()
            .or_ice("the runtime answers the reserved block");
        b.ret(reserved);
    }

    /// The function that answers a list of `elem`s held once: its own block
    /// where it already is, and otherwise a copy, out of line. One per
    /// element type in a unit, small enough for LLVM to inline the test and
    /// leave the copy out of line. `shared` picks the out-of-line function
    /// instead, which copies a list held more than once.
    fn own_list(&mut self, elem: &Ty, shared: bool) -> FunctionValue<'ctx> {
        let key = ("buri_rt_list_owned", *elem, shared);
        if let Some(f) = self.splices.get(&key) {
            return *f;
        }
        let word = self.ctx.i64_type();
        let ty = self
            .ptr_ty()
            .fn_type(&[self.ptr_ty().into(), word.into()], false);
        let name = format!("buri.owned.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let f = self.module.add_function(&name, ty, Some(Linkage::Private));
        if shared {
            attrs::mark_noinline(self.ctx, f);
        }
        self.splices.insert(key, f);
        self.pending.push(Job::Own {
            value: f,
            elem: *elem,
            shared,
        });
        f
    }

    /// [`Unit::own_list`]'s body. Held once, the count test of an
    /// open-coded splice, with a cold call where it fails: to the `shared`
    /// function for a list of scalars, and otherwise to the runtime's copy
    /// (`buri_rt_list_owned`). The `shared` function copies a list of
    /// scalars with [`Unit::copy_list`]'s function where it has an element,
    /// no other thread reaches it, and it isn't immortal, and gives back one
    /// of its counts, which leaves it alive. Any other list takes the
    /// runtime's copy, which hands a null block, an empty list, back.
    fn build_own(
        &mut self,
        state: &mut Function<'ctx>,
        value: FunctionValue<'ctx>,
        elem: &Ty,
        shared: bool,
    ) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let base = value
            .get_nth_param(0)
            .and_then(|p| p.try_into().ok())
            .unwrap_or_else(|| self.ptr_ty().const_null());
        let len = value
            .get_nth_param(1)
            .map_or_else(|| word.const_zero(), BasicValueEnum::into_int_value);
        let scalars = !self.reprs.counted_type(elem);
        let at = self.header_of(b, base);
        let rc_at = b.byte_offset(at, i64::from(HEADER_RC_OFFSET), "own.rcp");
        let cap_at = b.byte_offset(at, i64::from(HEADER_CAP_OFFSET), "own.capp");
        let rc = b.load_int(word, rc_at, Align::of(8), "own.rc");
        let cap = b.load_int(word, cap_at, Align::of(8), "own.cap");
        let flags = word.const_int(CAP_SHARED_FLAG | layout::CAP_SETTLED_FLAG, false);
        let unmarked = b.icmp(
            IntPredicate::EQ,
            b.and(cap, flags, "own.flags"),
            word.const_zero(),
            "own.unmarked",
        );
        if shared {
            let inline = self.ctx.append_basic_block(value, "own.inline");
            let call = self.ctx.append_basic_block(value, "own.call");
            let some = b.icmp(IntPredicate::NE, len, word.const_zero(), "own.some");
            let two = word.const_int(2, false);
            let spare = b.icmp(
                IntPredicate::ULT,
                b.sub(rc, two, "own.past"),
                word.const_int(IMMORTAL - 2, false),
                "own.spare",
            );
            let go = b.and(b.and(some, unmarked, "own.fine"), spare, "own.go");
            b.cond_br(go, inline, call);
            b.to_end(inline);
            let fresh = self.copied(b, base, len, elem);
            let one = word.const_int(1, false);
            b.store(rc_at, b.sub(rc, one, "own.left"), Align::of(8));
            b.ret(fresh.as_basic_value_enum());
            b.to_end(call);
        } else {
            let sole = b.icmp(IntPredicate::EQ, rc, word.const_int(1, false), "own.one");
            let held = b.and(sole, unmarked, "own.held");
            let keep = self.ctx.append_basic_block(value, "own.keep");
            let copy = self.ctx.append_basic_block(value, "own.copy");
            b.cond_br(held, keep, copy);
            b.to_end(keep);
            b.ret(base.as_basic_value_enum());
            b.to_end(copy);
            if scalars {
                let f = self.own_list(elem, true);
                let call = b.call_answering(f, &[base.into(), len.into()], "own.copied");
                attrs::cold_call(self.ctx, call);
                b.ret(b.pointer(call).as_basic_value_enum());
                return;
            }
        }
        let carried = (self.reprs.of_ty(elem).layout.stride, Some(*elem));
        let argv = [
            base.into(),
            len.into(),
            self.entry_extra(runtime::Arg::Stride, carried),
            self.entry_extra(runtime::Arg::Retain, carried),
            self.entry_extra(runtime::Arg::Release, carried),
        ];
        let types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt("buri_rt_list_owned", &types, Some(self.ptr_ty().into()));
        let call = self.call_c(b, f, &argv);
        attrs::cold_call(self.ctx, call);
        let copied = call
            .try_as_basic_value()
            .basic()
            .or_ice("the runtime answers the owned block");
        b.ret(copied);
    }

    /// A load of `buri_rt_shared_mask`, in a program that can fan out
    /// ([`Unit::shares`]), and `None` in one that can't.
    ///
    /// The runtime marks every block from the moment a second thread may run
    /// Buri code, and a block allocated before that moment carries no bit of
    /// its own: the mask is how the fork and the `Str` probe see it marked
    /// anyway. So a program that only *could* fan out keeps plain counts and
    /// its in-place writes until it does (buri-lang/buri#243). `cli/runtime/memory.rs`'s
    /// §"The marking latch" has the argument, and its `is_shared` asks the
    /// same question the same way.
    ///
    /// A monotonic load, which is a plain `ldr` or `mov`: the word changes
    /// once, on the thread running Buri code, before any other thread runs
    /// any. A program that can't fan out never makes the
    /// `buri_rt_values_may_cross_tasks` statement, so its mask stays `0` and it
    /// skips the load.
    fn shared_mask(&self, b: At<'ctx>, tag: &str) -> Option<IntValue<'ctx>> {
        self.shares.then(|| self.mask_load(b, tag))
    }

    /// The load [`Unit::shared_mask`] makes.
    fn mask_load(&self, b: At<'ctx>, tag: &str) -> IntValue<'ctx> {
        let word = self.ctx.i64_type();
        let global = match self.module.get_global(runtime::SHARED_MASK) {
            Some(g) => g,
            None => {
                let g = self.module.add_global(word, None, runtime::SHARED_MASK);
                g.set_linkage(Linkage::External);
                g.set_alignment(8);
                g
            }
        };
        let mask = global.as_pointer_value();
        b.load_monotonic(word, mask, Align::of(8), &format!("{tag}.mask"))
    }

    /// Say that a two-way branch takes its *false* arm.
    ///
    /// `!prof` branch weights, which is how to tell LLVM which arm is hot
    /// without an `llvm.expect` call it then has to fold away. The numbers are
    /// the ones clang emits for `__builtin_expect`.
    fn unlikely(&self, br: InstructionValue<'ctx>) {
        let word = self.ctx.i32_type();
        let node = self.ctx.metadata_node(&[
            self.ctx.metadata_string("branch_weights").into(),
            word.const_int(1, false).into(),
            word.const_int(2000, false).into(),
        ]);
        build::set_metadata(br, node, self.ctx.get_kind_id("prof"));
    }

    // === G2 end ============================================================

    /// `rc-counts`: one more retain or release in the runtime's counter, when
    /// `BURI_RC_COUNTS=1` asked for it (`cli/runtime/counts.rs`).
    #[cfg(feature = "rc-counts")]
    fn count_rc(&mut self, b: At<'ctx>, count: Count) {
        if !super::target::rc_counts() {
            return;
        }
        let name = match count {
            Count::Retain => "buri_rt_retains",
            Count::Release => "buri_rt_releases",
        };
        let word = self.ctx.i64_type();
        let global = self.module.get_global(name).unwrap_or_else(|| {
            let g = self.module.add_global(word, None, name);
            g.set_linkage(Linkage::External);
            g.set_alignment(8);
            g
        });
        b.atomic_add(global.as_pointer_value(), word.const_int(1, false));
    }

    /// `decref`: the decrement, with the free on the cold path.
    ///
    /// ```text
    ///   if p == null: return
    ///   rc = load p[-16]
    ///   if rc == IMMORTAL: return
    ///   if rc == 1: drop_T(p); free(p); return
    ///   store p[-16] = rc - 1
    /// ```
    ///
    /// `drop_T` is `glue`, and it is what makes the free complete: the block
    /// goes back to the allocator *after* whatever it held has been released,
    /// so a `[Str]` that dies takes its strings with it. `None` is still the
    /// common answer — a `Str`'s bytes, an `[Int]`, a struct of scalars hold
    /// nothing — and it costs no call.
    ///
    /// The free path gets `cold` on the call, its highest-value use:
    /// reference counting puts a rarely-taken
    /// branch next to *every* value that dies.
    fn decref_pointer(
        &mut self,
        state: &mut Function<'ctx>,
        p: PointerValue<'ctx>,
        kind: Counted,
        glue: Option<PointerValue<'ctx>>,
        reuse_size: Option<u32>,
    ) {
        let b = state.b;
        let join = self.ctx.append_basic_block(state.value, "dec.done");
        if matches!(kind, Counted::Nullable) {
            let is_null = b.is_null(p, "isnull");
            let live = self.ctx.append_basic_block(state.value, "dec.some");
            b.cond_br(is_null, join, live);
            b.to_end(live);
        }
        #[cfg(feature = "rc-counts")]
        self.count_rc(b, Count::Release);
        let word = self.ctx.i64_type();
        let header = b.byte_offset(p, i64::from(HEADER_RC_OFFSET), "rc.p");

        // === G2 begin: the shared fork ======================================
        // The same fork the increment takes, and for the same reason. The two
        // arms rejoin at `dec.free`, not at `dec.meet`: whichever count found
        // the block dead, it dies exactly once and through one copy of the
        // glue call and one copy of `buri_rt_free`.
        let shared = self.fork_on_shared(state, p, "dec");
        // === G2 end =========================================================

        let rc = b.load_int(word, header, Align::of(8), "rc");
        let immortal = word.const_int(IMMORTAL, false);
        let counted_block = self.ctx.append_basic_block(state.value, "dec.counted");
        let is_immortal = b.icmp(IntPredicate::EQ, rc, immortal, "rc.imm");
        b.cond_br(is_immortal, join, counted_block);

        b.to_end(counted_block);
        let one = word.const_int(1, false);
        let last = b.icmp(IntPredicate::EQ, rc, one, "rc.last");
        let free_block = self.ctx.append_basic_block(state.value, "dec.free");
        let live_block = self.ctx.append_basic_block(state.value, "dec.live");
        b.cond_br(last, free_block, live_block);

        // === G2 begin: the atomic decrement =================================
        // A cold call to `buri_rt_decref`, for `incref`'s reasons, and it
        // carries the glue pointer because the runtime owns the whole of the
        // dying arm on that side: the `atomicrmw sub` whose *returned* value
        // decides who frees, the glue call, and the free. Two threads that
        // each read `1` from a separate load would each free the block, which
        // is why that decision cannot be split across a call boundary and the
        // free path here is not reused.
        //
        // `glue` is null for a type holding no counted references, which is
        // the same null `buri_rt_decref` already documents.
        b.to_end(shared);
        let decref = self.rt_decref();
        let glue_arg = glue.unwrap_or_else(|| self.ptr_ty().const_null());
        self.call_cold(b, decref, &[p.into(), glue_arg.into()]);
        b.br(join);
        // === G2 end =========================================================

        // In a glue body, a block with glue dies through `buri_rt_drop`, which
        // walks the glue in bounded stack: a glue that called the next glue
        // itself recursed once per block, and a long list ran out of stack at
        // its last use. Outside one, the walk is one level deep.
        b.to_end(free_block);
        match glue {
            Some(glue) if self.in_glue => {
                let drop = self.rt_drop();
                self.call_cold(b, drop, &[p.into(), glue.into()]);
            }
            // A block dying on the program's way out may be left to its end.
            Some(glue) if self.late_block => {
                let drop = self.rt_drop_late();
                self.call_cold(b, drop, &[p.into(), glue.into()]);
            }
            Some(glue) => {
                let ty = self.ctx.void_type().fn_type(&[self.ptr_ty().into()], false);
                let call = b.indirect_call(ty, glue, &[p.into()]);
                attrs::set_call_convention(call, attrs::C);
                attrs::cold_call(self.ctx, call);
                self.reuse_or_free(b, p, reuse_size);
            }
            None => {
                self.reuse_or_free(b, p, reuse_size);
            }
        }
        b.br(join);

        b.to_end(live_block);
        let next = b.sub(rc, one, "rc.dec");
        b.store(header, next, Align::of(8));
        b.br(join);

        b.to_end(join);
        state.observed.opaque = true;
    }
}

// ---------------------------------------------------------------------------
// The generated helpers — closures, and the drop glue
// ---------------------------------------------------------------------------

/// What a Buri call is made through.
#[derive(Clone, Copy)]
enum Callee<'ctx> {
    Direct(FunctionValue<'ctx>),
    /// A direct call that stays a call: `notail`, because the callee
    /// recurses ([`Observed::recurses`]).
    Recursive(FunctionValue<'ctx>),
    /// A closure's `code`, at the type the call site writes.
    Indirect(FunctionType<'ctx>, PointerValue<'ctx>),
}

/// The two reference operations an `incref` or `decref` is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Count {
    Retain,
    Release,
}

impl Count {
    fn op(self) -> Op {
        match self {
            Count::Retain => Op::Retain,
            Count::Release => Op::Release,
        }
    }
}

/// What a walk over a value's counts does, and where the value is.
///
/// A copy writes each new pointer back where it found the old one, so it walks
/// a value in memory and never one in registers.
enum Walk<'p, 'ctx> {
    Count(Count, &'p Place<'ctx>),
    Copy {
        base: PointerValue<'ctx>,
        align: u32,
    },
}

impl Walk<'_, '_> {
    fn op(&self) -> Op {
        match self {
            Walk::Count(count, _) => count.op(),
            Walk::Copy { .. } => Op::Copy,
        }
    }
}

/// Where a value's bytes are, for the purpose of finding the counts in them:
/// a heap block or a stack aggregate, at the alignment its layout claims. A
/// value in registers is walked through a stack copy, so every count is at an
/// address.
#[derive(Clone, Copy)]
struct Place<'ctx> {
    base: PointerValue<'ctx>,
    align: u32,
}

/// The largest walk, by `Counts::weight`, that a reference operation writes
/// out in place. A heavier value is handed to its type's glue.
///
/// Every pointer in an open-coded walk is about six blocks, so a state record
/// with a hundred counted fields made each of its retains and releases several
/// hundred blocks. A function that moved such a record through a wide `match`
/// was over twenty thousand blocks before optimization, and LLVM's jump
/// threading spent minutes on each one.
///
/// Nine is a six-variant tree such as deriv's `Expr`, a tag and eight boxes,
/// whose retains through glue spilled each child to the stack for a call.
const OPEN_CODED_RC: u32 = 9;

/// One `Checked` or `Saturating` operation, bundled.
///
/// A struct rather than five parameters because the lint set caps a signature
/// at seven, and the cap is right: `checked` and `saturating` differ in *how*
/// they treat the same four things, so the four travelling together is what the
/// pair is actually about.
#[derive(Clone, Copy)]
struct Wide<'o, 'ctx> {
    op: &'o str,
    prim: IntPrim,
    x: IntValue<'ctx>,
    y: IntValue<'ctx>,
}

/// How one of a step's parameters reaches its entry thunk
/// ([`Unit::step_layout`]).
enum StepParam<'t> {
    /// A context, read out of the state record at this offset.
    Ctx(&'t Ty, u32),
    /// The runtime's loop counter, in its own C argument.
    Index,
    /// The element, the last parameter, through `arg`.
    Element(&'t Ty),
}

/// Which object the machine code of a unit's glue is in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GlueHome {
    /// Another object's: the unit declares it, except for the small glue
    /// [`Unit::keep_inlinable_glue`] keeps for the inliner.
    Elsewhere,
    /// This unit's, for every other unit of the program: the unit
    /// [`GlueHome::Elsewhere`] points at.
    Shared,
}

/// Which kind of type-driven glue function [`Unit::made_glue`] builds.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlueKind {
    Value,
    Elems,
    PointerNiche,
}

/// One glue function a unit asked for: what [`Unit::define_glue`] makes.
#[derive(Clone)]
pub enum GlueAsk {
    /// `op` over a value of `ty`, over `[ty]` elements, or over a `PointerNiche`
    /// block's payload fields.
    Walk {
        name: String,
        op: Op,
        kind: GlueKind,
        ty: Ty,
    },
    /// The glue every closure environment shares.
    Env { name: String, op: Op },
}

impl GlueAsk {
    /// The symbol it defines.
    pub fn name(&self) -> &str {
        match self {
            GlueAsk::Walk { name, .. } | GlueAsk::Env { name, .. } => name,
        }
    }
}

/// A glue function's symbol.
fn glue_name(f: FunctionValue<'_>) -> String {
    f.get_name().to_string_lossy().into_owned()
}

/// The most instructions a glue body may hold, before optimization, for
/// [`Unit::keep_inlinable_glue`] to keep it in each unit.
const INLINABLE_GLUE: usize = 64;

/// Whether `f`'s body is at most [`INLINABLE_GLUE`] instructions and calls no
/// glue function.
fn small_leaf_glue(f: FunctionValue<'_>) -> bool {
    f.get_basic_blocks()
        .into_iter()
        .flat_map(|b| b.get_instructions())
        .enumerate()
        .all(|(i, inst)| i < INLINABLE_GLUE && !calls_glue(inst))
}

/// Whether `inst` is a call of a glue function.
fn calls_glue(inst: inkwell::values::InstructionValue<'_>) -> bool {
    if inst.get_opcode() != inkwell::values::InstructionOpcode::Call {
        return false;
    }
    // A call's callee is its last operand.
    let callee = inst
        .get_operand(inst.get_num_operands().saturating_sub(1))
        .and_then(|o| o.value());
    callee.is_some_and(|c| c.get_name().to_bytes().starts_with(b"buri.glue."))
}

/// A helper whose declaration exists and whose body does not yet.
/// One of a runtime entry's arguments, as [`Unit::splice_slow`]'s function
/// rebuilds it.
enum SlowArg<'ctx> {
    /// A stride or a glue pointer, the same at every call.
    Fixed(BasicMetadataValueEnum<'ctx>),
    /// The next `n` parameters, as they are.
    Passed(usize),
    /// The next parameter, copied into a buffer the entry gets a pointer to.
    Spilled {
        slots: Vec<Slot>,
        size: u32,
        align: u32,
    },
}

enum Job<'ctx> {
    /// The slow path of an open-coded splice ([`Unit::splice_slow`]): the
    /// runtime entry's call, out of line, so that the function holding the
    /// splice stays small enough to inline.
    Splice {
        value: FunctionValue<'ctx>,
        symbol: String,
        args: Vec<SlowArg<'ctx>>,
        /// The answer buffer's size and alignment, or `None` for a symbol
        /// that answers the list in registers.
        out: Option<(u32, u32)>,
    },
    /// [`Unit::copy_list`]'s function, for lists of `elem`s.
    Copy {
        value: FunctionValue<'ctx>,
        elem: Ty,
    },
    /// [`Unit::own_list`]'s function, for lists of `elem`s.
    Own {
        value: FunctionValue<'ctx>,
        elem: Ty,
        shared: bool,
    },
    /// [`Unit::reserve_list`]'s function, for lists of `elem`s.
    Reserve {
        value: FunctionValue<'ctx>,
        elem: Ty,
    },
    /// A closure's `code`: converts an environment *pointer* into the
    /// environment *leaves* the lifted lambda declares.
    Thunk {
        value: FunctionValue<'ctx>,
        func: FuncIdx,
        env: Option<ir::RecTy>,
    },
    /// Run `op` over one value of `ty`, over every element of a `[T]` block,
    /// or over a `PointerNiche` block's payload fields.
    Glue {
        value: FunctionValue<'ctx>,
        op: Op,
        kind: GlueKind,
        ty: Ty,
    },
    /// Read a function pointer out of the block's word at `word` and call it
    /// on the rest: the glue every closure environment shares.
    Env {
        value: FunctionValue<'ctx>,
        word: u32,
    },
    /// The C-ABI entry thunk a **runtime-driven step** is reached through:
    /// `void(state, index, arg, out)`, which runs one closure once on one
    /// element. `params` and `ret` are that closure's own signature, and
    /// `index` is which of `params` the runtime's loop counter goes into.
    /// `lent` is whether the record only lends its contexts, so that the thunk
    /// takes a count on each one per call.
    Entry {
        value: build::Declared<'ctx, 4>,
        params: Vec<Ty>,
        ret: Ty,
        index: Option<usize>,
        lent: bool,
    },
    /// The release of a kept handler's record whose context owns a count:
    /// `body` over the closure at the start, then `ctx` over the context at
    /// `at`.
    Kept {
        value: FunctionValue<'ctx>,
        body: FunctionValue<'ctx>,
        ctx: FunctionValue<'ctx>,
        at: u32,
    },
    /// The C-ABI **equality thunk** the reactive graph compares a write
    /// through: `void(frame, a, b, out)`, which runs `middle::derives`'s
    /// generated `Equal` for `ty` on the two values it is handed and writes the
    /// answer as a byte.
    ///
    /// [`Job::Entry`]'s smaller sibling — the other direction through the C
    /// boundary, and the same reason for existing: the comparison's parameter
    /// list depends on the type, so the runtime cannot make the call and this
    /// is generated where the type is known. `frame` is the Buri frame the
    /// runtime acquired and this backend ignores it, exactly as its
    /// `Arg::Compute` passes `frame_at` as `-1`.
    Equal {
        value: build::Declared<'ctx, 4>,
        func: FuncIdx,
        ty: Ty,
    },
}

/// Where a step's context arguments begin inside its **state record**.
///
/// The record is `{ code, env, ctx... }` — the closure's two words, in
/// `middle::layout`'s order, and then whatever the step's context arguments
/// weigh. It is written by [`Unit::entry_args`] and read by
/// [`Unit::build_entry`], and by nothing between them: the runtime is handed
/// the address and hands it back.
///
/// The frame-threaded backend's record (`stencil/glue.rs`) has a third word
/// this one does not — the Buri frame the thunk is to work in — because a frame
/// there is a byte offset the call site reserves and here it is the machine's.
/// Two shapes for one idea is right: nothing reads both.
const STEP_CTX: u32 = 16;

/// The alignment of `base + at` for a `base` aligned to `align`.
/// Where an enum's payload starts: past the tag's padding, or right after a
/// bare tag.
/// `==` or `!=` at a float, where two `NaN`s are equal.
///
/// SPEC 7.2 makes `==` an equivalence relation, so `NaN == NaN`; SPEC 6.2
/// keeps `-0.0 == 0.0`, which `fcmp oeq` already answers. Together they
/// are `a == b || (isnan(a) && isnan(b))`, and `fcmp uno x, x` is the
/// `isnan` LLVM canonicalises to `llvm.is.fpclass`/a single `ucomisd`.
///
/// Comparing bit patterns instead would be wrong twice over: it separates
/// `-0.0` from `0.0`, and it separates two `NaN`s with different payloads.
fn float_equality<'ctx>(
    b: At<'ctx>,
    op: ir::BinOp,
    l: FloatValue<'ctx>,
    r: FloatValue<'ctx>,
) -> IntValue<'ctx> {
    let equal = b.fcmp(FloatPredicate::OEQ, l, r, "feq");
    let l_nan = b.fcmp(FloatPredicate::UNO, l, l, "feq.lnan");
    let r_nan = b.fcmp(FloatPredicate::UNO, r, r, "feq.rnan");
    let both = b.and(l_nan, r_nan, "feq.nan");
    let same = b.or(equal, both, "feq.same");
    if matches!(op, ir::BinOp::Ne) {
        let one = same.get_type().const_int(1, false);
        return b.xor(same, one, "fne");
    }
    same
}

fn payload_at(enum_repr: &EnumRepr, tag: Scalar) -> u32 {
    match enum_repr {
        EnumRepr::Tagged { payload, .. } => *payload,
        _ => tag.size(),
    }
}

fn within(align: u32, at: u32) -> u32 {
    if at == 0 {
        align.max(1)
    } else {
        align.min(1 << at.trailing_zeros()).max(1)
    }
}

fn function_pointer<'ctx>(f: FunctionValue<'ctx>) -> PointerValue<'ctx> {
    f.as_global_value().as_pointer_value()
}

/// Which of `core/map`'s splices a row runs ([`Unit::splice`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Splice {
    /// `list.push`, which lends its list: an insert at the end that, in
    /// place, takes the second reference `buri_rt_claim_unique` would.
    Push,
    Insert,
    Replace,
    Remove,
    Exchange,
    /// `core/map`'s `putAt`: a replace inside the list, and a push past it.
    PutAt,
    /// `core/map`'s `swapRemove`: the last element moves into the hole.
    SwapRemove,
    /// `core/map`'s `takeAt`: the element moves out and its slot is zeroed.
    TakeAt,
}

impl Splice {
    /// The splice whose archive body `runs` names, if it is one.
    fn of(runs: &str) -> Option<Splice> {
        match runs {
            "list.push" => Some(Splice::Push),
            "map.insertAt" => Some(Splice::Insert),
            "map.replaceAt" => Some(Splice::Replace),
            "map.removeAt" => Some(Splice::Remove),
            "map.exchangeAt" => Some(Splice::Exchange),
            "map.putAt" => Some(Splice::PutAt),
            "map.swapRemove" => Some(Splice::SwapRemove),
            "map.takeAt" => Some(Splice::TakeAt),
            _ => None,
        }
    }

    /// The runtime's path past this splice's write in place
    /// (`cli/runtime/splice.rs`), for a call that has tested the list
    /// itself: the entry's arguments less `out`, answering the list.
    fn past_in_place(self) -> Option<&'static str> {
        match self {
            Splice::Insert => Some("buri_rt_map_insert_at_slow"),
            Splice::Replace => Some("buri_rt_map_replace_at_slow"),
            Splice::Push
            | Splice::Remove
            | Splice::Exchange
            | Splice::PutAt
            | Splice::SwapRemove
            | Splice::TakeAt => None,
        }
    }
}

/// The widest element whose push [`Unit::splice`] open-codes when it holds
/// counts, as the runtime's `spare` reads one slot in a handful of loads.
const SPARE_TESTED: u32 = 64;

/// Where an `exchangeAt` answer's element sits: after the list's two words,
/// as `cli/runtime/splice.rs`'s `EXCHANGED_AT` has it.
const EXCHANGED_AT: i64 = 16;

/// One parameter of a runtime entry's C list: a Buri argument it takes, or
/// one of §2 rule 4's stride and glue words, which take none.
#[derive(Clone, Copy)]
enum CParam {
    Arg(runtime::Arg, ir::ValueId),
    Extra(runtime::Arg),
}

/// `entry`'s C parameter list, each consuming row paired with the Buri
/// argument it takes, in order. The checker passes an intrinsic every
/// argument it declares, so every row has one.
fn c_params<'a>(
    entry: &'a runtime::Entry,
    args: &'a [ir::ValueId],
) -> impl Iterator<Item = CParam> + 'a {
    let mut buri = args.iter().copied();
    entry.args.iter().filter_map(move |mode| {
        if mode.consumes() {
            buri.next().map(|a| CParam::Arg(*mode, a))
        } else {
            Some(CParam::Extra(*mode))
        }
    })
}

/// A value the IR types as an integer, a `Bool` or a tag.
fn int(v: BasicValueEnum<'_>) -> IntValue<'_> {
    match v {
        BasicValueEnum::IntValue(i) => i,
        _ => crate::diagnostics::ice("the verified IR types this value as an integer"),
    }
}

/// The type of a value the IR types as an integer.
fn int_ty(t: BasicTypeEnum<'_>) -> IntType<'_> {
    match t {
        BasicTypeEnum::IntType(t) => t,
        _ => crate::diagnostics::ice("the verified IR types this value as an integer"),
    }
}

/// A value the IR types as a float.
fn float(v: BasicValueEnum<'_>) -> FloatValue<'_> {
    match v {
        BasicValueEnum::FloatValue(f) => f,
        _ => crate::diagnostics::ice("the verified IR types this value as a float"),
    }
}

/// A value held in memory, or a pointer slot.
fn ptr(v: BasicValueEnum<'_>) -> PointerValue<'_> {
    match v {
        BasicValueEnum::PointerValue(p) => p,
        _ => crate::diagnostics::ice("the slot table holds this value as a pointer"),
    }
}

/// Whether `at` holds a loop: a cycle in its blocks, or a call to itself.
fn looped(program: &ir::Program, at: FuncIdx) -> bool {
    program.funcs.get(at).code().is_some_and(|code| {
        let successors: Vec<Vec<usize>> = code
            .blocks()
            .iter()
            .map(|b| b.term.targets().map(|t| t.block.index()).collect())
            .collect();
        reaches_a_cycle_in(&successors).first() == Some(&true)
            || calls(code).any(|callee| callee == at)
    })
}

/// The functions `code` calls or makes a closure of.
fn calls(code: &ir::Code) -> impl Iterator<Item = FuncIdx> + '_ {
    code.iter().flat_map(|(_, b)| {
        b.insts.iter().filter_map(|i| match i {
            ir::Inst::Call { func, .. } | ir::Inst::MakeClosure { func, .. } => Some(*func),
            _ => None,
        })
    })
}

/// The most instructions a loop that only other loops call may hold and
/// still be made internal. bfs_grid's 98-instruction search, called once
/// inside the loop over its rounds, cost 2.4% more inlined there, as more
/// values went to the stack; the loops below it, such as unionfind's
/// 82-instruction `unions`, ran up to 11% faster.
const LOOP_IN_A_LOOP: usize = 90;

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// Makes each of `members` that `kept` doesn't ask for internal to the
    /// module, before the pipeline runs.
    ///
    /// No other unit and no entry point names such a function
    /// (`linkage::named_elsewhere`), and the unit's key carries `kept`, so
    /// nothing outside the object can reach it. Saying so lets the inliner
    /// take a function called once whatever its size: life's per-square
    /// closure, called once inside `list.generate`'s loop, cost 365 against
    /// a threshold of 225 and stayed a call per square.
    ///
    /// A loop over [`LOOP_IN_A_LOOP`] instructions that only other loops of
    /// the unit call stays external, so it isn't inlined into them.
    pub fn internalize(&self, members: impl Iterator<Item = FuncIdx>, kept: &Dense<FuncIdx, bool>) {
        let members: Vec<FuncIdx> = members.collect();
        let program = self.program;
        let from_straight: crate::hash::Set<FuncIdx> = members
            .iter()
            .filter(|&&m| !looped(program, m))
            .filter_map(|&m| program.funcs.get(m).code())
            .flat_map(calls)
            .collect();
        for at in members.into_iter().filter(|at| !*kept.get(*at)) {
            let func = program.funcs.get(at);
            let size: usize = func.code().map_or(0, |c| {
                c.iter().map(|(_, b)| b.insts.len().saturating_add(1)).sum()
            });
            if size > LOOP_IN_A_LOOP && !from_straight.contains(&at) && looped(program, at) {
                continue;
            }
            self.module
                .get_function(func.symbol.as_str())
                .or_ice("a unit defines each of its members")
                .set_linkage(Linkage::Internal);
        }
    }

    /// Deletes each of `members` that nothing left in the module uses and
    /// `kept` doesn't ask for, until there are none.
    ///
    /// Run on the optimized module. A function inlined at every call is still
    /// external, so LLVM keeps it, and generating code for it was 9% of
    /// `mixed-10k`'s `--release` emit. The linker strips it anyway, so the
    /// executable is the same. `kept` says which functions another unit or the
    /// entry point names (`linkage::named_elsewhere`), and the unit's key
    /// carries it.
    ///
    /// The module is walked rather than [`Unit`]'s own table, which can hold a
    /// declaration the pipeline has since deleted.
    pub fn prune(&mut self, members: impl Iterator<Item = FuncIdx>, kept: &Dense<FuncIdx, bool>) {
        self.funcs.clear();
        let droppable: crate::hash::Set<&str> = members
            .filter(|at| !*kept.get(*at))
            .map(|at| self.program.funcs.get(at).symbol.as_str())
            .collect();
        loop {
            let mut candidates = Vec::new();
            let mut next = self.module.get_first_function();
            while let Some(f) = next {
                next = f.get_next_function();
                if f.count_basic_blocks() > 0
                    && f.get_name().to_str().is_ok_and(|n| droppable.contains(n))
                {
                    candidates.push(f);
                }
            }
            // Nothing outside the module holds a candidate: `funcs` was
            // cleared above.
            let deleted = candidates
                .into_iter()
                .filter(|f| build::delete_if_unused(*f))
                .count();
            if deleted == 0 {
                return;
            }
        }
    }

    /// Builds every helper body that has been asked for, and every one those
    /// ask for in turn.
    ///
    /// Called once, after the unit's functions are emitted. A helper cannot be
    /// built where it is asked for, because it is asked for in the middle of
    /// another function's body and there is one builder; and it cannot be
    /// skipped, because a declared function with no body is a link error rather
    /// than a wrong answer.
    pub fn finish(&mut self) {
        loop {
            if let Some((value, f, variant)) = self.held_bodies.pop() {
                let func = self.func(f);
                let code = func
                    .code()
                    .or_ice("a held copy is of a function with a body");
                self.defining = Some(func.unit);
                self.define_code(f, func, code, value, Some(variant));
            } else if let Some((value, func)) = self.bodies.pop() {
                self.define_runtime_body(value, func);
            } else if let Some(job) = self.pending.pop() {
                self.define_helper(job);
            } else {
                break;
            }
        }
        self.keep_inlinable_glue();
        self.check_terminators();
    }

    /// Small glue that calls no other glue, like the walk over a `[Str]`, keeps
    /// its body `available_externally` for the inliner. The rest is declared.
    fn keep_inlinable_glue(&mut self) {
        // Glue comes before the glue its body asks for, so glue only a
        // declared body called is unused by its turn.
        for f in std::mem::take(&mut self.inlinable) {
            let unused = f
                .as_global_value()
                .as_pointer_value()
                .get_first_use()
                .is_none();
            if unused {
                self.glues.retain(|_, g| *g != f);
                // SAFETY: nothing uses `f`, and `glues` no longer holds it.
                unsafe { f.delete() };
                continue;
            }
            if small_leaf_glue(f) {
                f.set_linkage(Linkage::AvailableExternally);
                continue;
            }
            let name = glue_name(f);
            let declared = self.module.add_function(
                &format!("{name}.declared"),
                f.get_type(),
                Some(Linkage::External),
            );
            declared
                .as_global_value()
                .set_visibility(inkwell::GlobalVisibility::Hidden);
            attrs::set_convention(declared, attrs::C);
            f.replace_all_uses_with(declared);
            for glue in self.glues.values_mut() {
                if *glue == f {
                    *glue = declared;
                }
            }
            // SAFETY: every use of `f`, `glues` included, is `declared` now.
            unsafe { f.delete() };
            declared.as_global_value().set_name(&name);
        }
    }

    /// Every block ends in a terminator: the one structural fact a release
    /// build checks, because LLVM crashes on a block without one rather than
    /// rejecting it. It costs 3 M instructions on `mixed-10k`, whose `emit` is
    /// 20 B.
    fn check_terminators(&self) {
        let mut function = self.module.get_first_function();
        while let Some(f) = function {
            let mut block = f.get_first_basic_block();
            while let Some(b) = block {
                b.get_terminator()
                    .or_ice("the emitter ends every block in a terminator");
                block = b.get_next_basic_block();
            }
            function = f.get_next_function();
        }
    }

    /// Where the glue this unit defines is compiled to machine code
    /// ([`GlueHome`]). [`GlueHome::Elsewhere`] unless set.
    pub fn glue_in(&mut self, home: GlueHome) {
        self.glue_home = home;
    }

    /// The glue this unit asked for, each once, in the order it first did.
    /// What [`GlueHome::Shared`]'s unit is built from.
    pub fn asked(&self) -> &[GlueAsk] {
        &self.asked
    }

    /// Defines the glue `ask` names.
    pub fn define_glue(&mut self, ask: &GlueAsk) {
        match ask {
            GlueAsk::Walk { op, kind, ty, .. } => {
                self.made_glue(*op, *kind, ty);
            }
            GlueAsk::Env { op, .. } => {
                self.env_glue(*op);
            }
        }
    }

    /// One `void(ptr)` glue function, and whether it still needs a body.
    ///
    /// Named by what it does and by `key`, the glue key of the type it walks
    /// (`Layouts::glue_key`), so two units that both need the glue for `[Str]`
    /// define the same symbol. Hidden, and linked as [`GlueHome`] says.
    fn glue_function(&mut self, what: &str, key: &str) -> (FunctionValue<'ctx>, bool) {
        let name = format!("buri.glue.{what}.{key}");
        // Two types with one glue key in one unit: the first one's body serves.
        if let Some(f) = self.module.get_function(&name) {
            return (f, false);
        }
        let ty = self.ctx.void_type().fn_type(&[self.ptr_ty().into()], false);
        let f = self.module.add_function(&name, ty, Some(Linkage::External));
        f.as_global_value()
            .set_visibility(inkwell::GlobalVisibility::Hidden);
        // `ccc`: `cli/runtime/list.rs` takes the retain glue as a plain C
        // function pointer, and a closure environment's glue is reached through
        // an indirect call whose signature is written at the call site. One
        // convention for all of them, so no call site has to know which.
        attrs::set_convention(f, attrs::C);
        (f, true)
    }

    /// The `void(ptr)` function that runs `op` over one value of this type, or
    /// `None` where it holds no count.
    ///
    /// `None` for a retain is the answer for `[Int]`, `[U8]` and every struct
    /// of scalars, and it reaches `cli/runtime/list.rs` as a null pointer, so
    /// the common case costs no per-element call at all.
    fn glue(&mut self, op: Op, ty: &Ty) -> Option<FunctionValue<'ctx>> {
        self.glue_for(op, GlueKind::Value, ty)
    }

    /// The same over every element of a `[T]` block, whose element count is
    /// `cap / stride`.
    fn elems_glue(&mut self, op: Op, elem: &Ty) -> Option<FunctionValue<'ctx>> {
        self.glue_for(op, GlueKind::Elems, elem)
    }

    /// The same over the payload fields of a `PointerNiche` heap block.
    fn pointer_niche_glue(&mut self, op: Op, ty: &Ty) -> FunctionValue<'ctx> {
        self.made_glue(op, GlueKind::PointerNiche, ty)
    }

    fn glue_for(&mut self, op: Op, kind: GlueKind, ty: &Ty) -> Option<FunctionValue<'ctx>> {
        if !self.reprs.counted_type(ty) {
            return None;
        }
        Some(self.made_glue(op, kind, ty))
    }

    /// [`Unit::glue_for`]'s function for a type the caller knows is counted: a
    /// closure, or a value it has just asked [`Reprs::counted_type`] about.
    fn made_glue(&mut self, op: Op, kind: GlueKind, ty: &Ty) -> FunctionValue<'ctx> {
        if let Some(f) = self.glues.get(&(*ty, op, kind)) {
            return *f;
        }
        let what = match (op, kind) {
            (Op::Retain, GlueKind::Value) => "retain_elem",
            (Op::Retain, GlueKind::Elems) => "retain_elems",
            (Op::Retain, GlueKind::PointerNiche) => "retain_niche",
            (Op::Release, GlueKind::Value) => "release",
            (Op::Release, GlueKind::Elems) => "release_elems",
            (Op::Release, GlueKind::PointerNiche) => "release_niche",
            (Op::Copy, GlueKind::Value) => "copy",
            (Op::Copy, GlueKind::Elems) => "copy_elems",
            (Op::Copy, GlueKind::PointerNiche) => "copy_niche",
        };
        let key = self.reprs.glue_key(ty);
        let (f, fresh) = self.glue_function(what, &key);
        self.glues.insert((*ty, op, kind), f);
        if fresh {
            self.asked.push(GlueAsk::Walk {
                name: glue_name(f),
                op,
                kind,
                ty: *ty,
            });
            if self.glue_home == GlueHome::Elsewhere {
                self.inlinable.push(f);
            }
            self.pending.push(Job::Glue {
                value: f,
                op,
                kind,
                ty: *ty,
            });
        }
        f
    }

    /// A closure's glue: a closure always holds a count, its environment.
    fn closure_glue(&mut self, op: Op, ty: &Ty) -> FunctionValue<'ctx> {
        self.made_glue(op, GlueKind::Value, ty)
    }

    /// [`Job::Kept`]: the `void(record)` release of a kept handler whose
    /// context owns a count, one per call site.
    fn kept_glue(
        &mut self,
        body: FunctionValue<'ctx>,
        ctx: FunctionValue<'ctx>,
        at: u32,
    ) -> FunctionValue<'ctx> {
        let fty = self.ctx.void_type().fn_type(&[self.ptr_ty().into()], false);
        let name = format!("buri.kept.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let f = self.module.add_function(&name, fty, Some(Linkage::Private));
        // `ccc`, as the glue it stands in for.
        attrs::set_convention(f, attrs::C);
        self.pending.push(Job::Kept {
            value: f,
            body,
            ctx,
            at,
        });
        f
    }

    /// The C-ABI equality thunk for one cell type, or `None` where
    /// `middle::derives` generated no comparison for it — and then the graph
    /// falls back to the bytes, which is the whole of the value for a scalar.
    ///
    /// One per type per unit, memoised for [`Unit::glue_for`]'s reason: it
    /// is reached through a function pointer, so a copy per call site would be
    /// a symbol per call site.
    fn equal_glue(&mut self, ty: &Ty) -> Option<FunctionValue<'ctx>> {
        let func = self.program.cell_equal.get(ty).copied()?;
        if let Some(f) = self.equals.get(ty) {
            return Some(*f);
        }
        let p = self.ptr_ty();
        let void = self.ctx.void_type();
        let name = format!("buri.equal.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let thunk = build::Declared::add(
            &self.module,
            &name,
            [p.into(), p.into(), p.into(), p.into()],
            |ps| void.fn_type(ps, false),
            Linkage::Private,
        );
        let f = thunk.value();
        // `ccc`: the runtime holds this as a plain C function pointer, exactly
        // as it holds the retain and the release beside it.
        attrs::set_convention(f, attrs::C);
        self.equals.insert(*ty, f);
        self.pending.push(Job::Equal {
            value: thunk,
            func,
            ty: *ty,
        });
        Some(f)
    }

    /// [`Unit::equal_glue`]'s body: two pointers in, one Buri call, one byte
    /// out.
    ///
    /// The first C argument is the Buri frame the runtime acquired, and it is
    /// ignored here: this backend's calls work on the machine stack. The two
    /// values are **loaded and not retained**, because the comparison borrows
    /// them — a write asks whether the value it is about to store is the one
    /// already there, and neither side of that question is being given away.
    /// Where the generated function owns a parameter, the count is taken here,
    /// which is [`Unit::build_thunk`]'s reconciliation at a call with one
    /// caller.
    fn build_equal(
        &mut self,
        state: &mut Function<'ctx>,
        [_, left, right, out]: [BasicValueEnum<'ctx>; 4],
        func: FuncIdx,
        ty: &Ty,
    ) {
        let b = state.b;
        let (left, right, out) = (ptr(left), ptr(right), ptr(out));
        let callee = self.declare(func);
        let own = self.func(func).facts.params.clone();
        let r = self.reprs.of_ty(ty);
        let (slots, align) = (r.slots.clone(), r.layout.align);
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for (i, at) in [left, right].into_iter().enumerate() {
            if repr::in_memory(&slots) {
                let value = self.load_value(b, at, &slots, align);
                if let (true, BasicValueEnum::PointerValue(base)) = (
                    own.get(i) == Some(&ir::Passing::Own) && self.rc_counted(ty),
                    value,
                ) {
                    let place = Place {
                        base,
                        align: repr::memory_align(&slots),
                    };
                    self.walk_rc(state, ty, &place, 0, Count::Retain);
                }
                argv.push(value.into());
                continue;
            }
            let pieces = self.load_slots(b, at, &slots, align);
            if own.get(i) == Some(&ir::Passing::Own) && self.rc_counted(ty) {
                self.walk_rc(state, ty, &Place { base: at, align }, 0, Count::Retain);
            }
            argv.extend(pieces.into_iter().map(BasicMetadataValueEnum::from));
        }
        let program = self.program;
        let sig = self.machine_of(&program.funcs.get(func).sig);
        let answer = self.machine_call(b, Callee::Direct(callee), &sig, &[], argv);
        state.observed.opaque = true;
        // A `Bool` is an `i1` in a register and a byte in memory, and the
        // runtime reads one byte: zero is "not the same value".
        let byte = self.ctx.i8_type();
        let answer = match answer {
            Some(BasicValueEnum::IntValue(v)) => b.zext(v, byte, "eq.byte"),
            _ => byte.const_zero(),
        };
        b.store(out, answer, Align::of(1));
        b.ret_void();
    }

    /// The C-ABI entry thunk for one step signature.
    ///
    /// `void(ptr state, i64 index, ptr arg, ptr out)` at `ccc` — the shape
    /// `cli/runtime/list.rs`'s `StepEntry` declares, and the same four
    /// arguments the frame-threaded backend's `Helper::Entry` takes. One per
    /// `(params, ret, index)`, because that is what the body depends on and a
    /// second call site at the same element types wants the same function. The
    /// index *position* is in the key rather than derived from the types: two
    /// steps can take the same types and mean different things by the second
    /// parameter. So is `lent`, for the same reason: a step's record lends its
    /// contexts, and a walk's or a handler's holds a count the runtime took.
    fn entry_thunk(
        &mut self,
        params: &[Ty],
        ret: &Ty,
        index: Option<usize>,
        lent: bool,
    ) -> FunctionValue<'ctx> {
        let key = (params.to_vec(), *ret, index, lent);
        if let Some(f) = self.entries.get(&key) {
            return *f;
        }
        let p = self.ptr_ty();
        let word = self.ctx.i64_type();
        let void = self.ctx.void_type();
        let name = format!("buri.entry.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let thunk = build::Declared::add(
            &self.module,
            &name,
            [p.into(), word.into(), p.into(), p.into()],
            |ps| void.fn_type(ps, false),
            Linkage::Private,
        );
        let f = thunk.value();
        // `ccc`: the runtime holds this as a plain C function pointer. It is
        // the *only* thing in a Buri artifact the runtime calls into, and it is
        // one convention for the same reason the glue above is.
        attrs::set_convention(f, attrs::C);
        self.entries.insert(key, f);
        self.pending.push(Job::Entry {
            value: thunk,
            params: params.to_vec(),
            ret: *ret,
            index,
            lent,
        });
        f
    }

    /// [`Unit::entry_thunk`]'s body: three pointers and a counter in, one Buri
    /// call.
    ///
    /// This is [`Unit::build_thunk`]'s problem from the other side. A thunk
    /// converts a closure's environment for a Buri caller; this converts *C
    /// pointers* for one, and it is the only place a Buri closure is entered
    /// from outside the artifact.
    ///
    /// The element is loaded, **retained**, and passed. The retain is
    /// `middle/rc.rs`'s "a call through a function value owns its arguments":
    /// the runtime lends the element and keeps its own count, so the step's is
    /// taken here — exactly as `middle::lower`'s list loops take it before a
    /// call through a closure.
    ///
    /// The **contexts** come out of the record rather than out of `arg`: they
    /// are the same value at every element, and a C signature has no parameter
    /// for one. A zero-sized context is no leaves at all; `TestAllocator`'s handle
    /// is one, and [`STEP_CTX`] is where it was put. Where the record only
    /// lends them (`lent`, a step's) each is retained as the element is, since
    /// the step owns it too; a walk's or a handler's carries a count already.
    ///
    /// The **index** comes out of neither. It is the runtime's loop counter,
    /// which changes per element and which nothing on this side of the boundary
    /// can derive, so it is its own C argument and is copied straight into the
    /// parameter `index` names. A step whose closure does not take one leaves
    /// the register unread.
    fn build_entry(
        &mut self,
        state: &mut Function<'ctx>,
        [record, counter, arg, out]: [BasicValueEnum<'ctx>; 4],
        params: &[Ty],
        ret: &Ty,
        index: Option<usize>,
        lent: bool,
    ) {
        let b = state.b;
        let ptr_t = self.ptr_ty();
        let (record, arg, out) = (ptr(record), ptr(arg), ptr(out));
        // `{ code, env }`, which is the closure's own two words in the order
        // `middle::layout` gives them (`CLOSURE_CODE`, `CLOSURE_ENV`).
        let code = b.load_ptr(ptr_t, record, Align::of(8), "step.code");
        let env_at = b.byte_offset(record, 8, "step.env.p");
        let env = b.load_ptr(ptr_t, env_at, Align::of(8), "step.env");

        let param_slots: Vec<Vec<Slot>> = params
            .iter()
            .map(|t| self.reprs.of_ty(t).slots.clone())
            .collect();
        let ret_slots: Vec<Slot> = self.reprs.of_ty(ret).slots.clone();
        let sig = repr::Machine::of(&param_slots, ret_slots.clone());
        let fty = self.machine_type(&sig, 1);

        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![env.into()];
        let (travels, _) = self.step_layout(params, index);
        for param in travels {
            match param {
                // The counter, at its declared width. `Int` is `i64` and the
                // C argument already is one, so this is a move.
                StepParam::Index => argv.push(counter.into()),
                StepParam::Ctx(t, off) => {
                    if self.reprs.of_ty(t).slots.is_empty() {
                        continue;
                    }
                    let at = b.byte_offset(record, i64::from(off), "step.ctx");
                    self.load_argument(state, t, at, lent, &mut argv);
                }
                // Copied out of the runtime's element: the step owns its
                // argument.
                StepParam::Element(t) => self.load_argument(state, t, arg, true, &mut argv),
            }
        }
        let answer = self.machine_call(b, Callee::Indirect(fty, code), &sig, &ret_slots, argv);
        state.observed.opaque = true;
        if let Some(answer) = answer {
            let align = self.reprs.of_ty(ret).layout.align;
            self.store_value(b, out, &ret_slots, align, answer);
        }
        b.ret_void();
    }

    /// One argument of type `ty` out of `at`, onto `argv`, and retained first
    /// when `retain` says the callee is to own a count the memory only lends.
    fn load_argument(
        &mut self,
        state: &mut Function<'ctx>,
        ty: &Ty,
        at: PointerValue<'ctx>,
        retain: bool,
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let b = state.b;
        let r = self.reprs.of_ty(ty);
        let (slots, align) = (r.slots.clone(), r.layout.align);
        let retain = retain && self.rc_counted(ty);
        if repr::in_memory(&slots) {
            let value = self.load_value(b, at, &slots, align);
            if let (true, BasicValueEnum::PointerValue(base)) = (retain, value) {
                let place = Place {
                    base,
                    align: repr::memory_align(&slots),
                };
                self.walk_rc(state, ty, &place, 0, Count::Retain);
            }
            argv.push(value.into());
        } else {
            let pieces = self.load_slots(b, at, &slots, align);
            if retain {
                self.walk_rc(state, ty, &Place { base: at, align }, 0, Count::Retain);
            }
            argv.extend(pieces.into_iter().map(BasicMetadataValueEnum::from));
        }
    }

    /// Where each of a step's context arguments sits inside the state record,
    /// and how big the record is.
    ///
    /// One answer, asked twice: by the call site that writes the record and by
    /// the entry thunk that reads it. Two computations of one layout is one of
    /// them being wrong, and nothing would diagnose it — the record is opaque
    /// to everything between the two.
    ///
    /// The last parameter is the element, which travels through `arg`;
    /// `index`, where there is one, travels in its own C argument. Neither is
    /// in the record, so neither takes room in the answer.
    fn step_ctx_offsets(&mut self, params: &[Ty], index: Option<usize>) -> Vec<u32> {
        let (travels, _) = self.step_layout(params, index);
        travels
            .into_iter()
            .filter_map(|param| match param {
                StepParam::Ctx(_, at) => Some(at),
                StepParam::Index | StepParam::Element(_) => None,
            })
            .collect()
    }

    /// How each of a step's parameters reaches the entry thunk, in order, and
    /// the size of the state record: [`Unit::step_ctx_offsets`]'s one answer.
    fn step_layout<'t>(
        &mut self,
        params: &'t [Ty],
        index: Option<usize>,
    ) -> (Vec<StepParam<'t>>, u32) {
        let mut at = STEP_CTX;
        let mut out = Vec::with_capacity(params.len());
        for (i, t) in params.iter().enumerate() {
            if i.saturating_add(1) == params.len() {
                out.push(StepParam::Element(t));
            } else if index == Some(i) {
                out.push(StepParam::Index);
            } else {
                out.push(StepParam::Ctx(t, at));
                let size = self.reprs.of_ty(t).layout.size;
                at = at.saturating_add(size.next_multiple_of(8));
            }
        }
        (out, at)
    }

    /// Zeroes the contexts of a `bytes`-long state record, for a row whose
    /// context the runtime supplies rather than the caller.
    ///
    /// The entry thunk reads every context out of the record and hands it to a
    /// Buri function that owns it, so the bytes must be a value. Zero is one
    /// that holds no count.
    fn clear_ctx(&mut self, b: At<'ctx>, record: PointerValue<'ctx>, bytes: u32) {
        let len = bytes.saturating_sub(STEP_CTX);
        let at = b.byte_offset(record, i64::from(STEP_CTX), "ctx.p");
        let zero = self.ctx.i8_type().const_zero();
        let len = self.ctx.i64_type().const_int(u64::from(len), false);
        b.memset(at, Align::of(8), zero, len);
    }

    /// The size of a step's state record: `{ code, env, ctx... }`.
    fn step_state_bytes(&mut self, params: &[Ty], index: Option<usize>) -> u32 {
        self.step_layout(params, index).1
    }

    /// The glue every closure environment shares: the block's first word (the
    /// release) or second word (the copy) is the type's own function, and the
    /// record follows.
    fn env_glue(&mut self, op: Op) -> FunctionValue<'ctx> {
        let (made, what, word) = match op {
            Op::Copy => (self.env_copy, "env_copy_glue", ENV_COPY_WORD),
            Op::Retain | Op::Release => (self.env_release, "env_glue", 0),
        };
        if let Some(f) = made {
            return f;
        }
        // Fresh: only this table makes the two.
        let (f, _) = self.glue_function(what, "any");
        self.asked.push(GlueAsk::Env {
            name: glue_name(f),
            op,
        });
        match op {
            Op::Copy => self.env_copy = Some(f),
            Op::Retain | Op::Release => self.env_release = Some(f),
        }
        if self.glue_home != GlueHome::Elsewhere {
            self.pending.push(Job::Env { value: f, word });
        }
        f
    }

    /// What `decref` or `buri_rt_copy_block` calls on a block's contents.
    fn glue_pointer(&mut self, op: Op, glue: &Glue) -> Option<PointerValue<'ctx>> {
        match glue {
            // A `Str`'s block holds bytes; the copy's rebase is
            // `buri_rt_copy_str`, called instead of `buri_rt_copy_block`.
            Glue::Str => None,
            Glue::Env => Some(function_pointer(self.env_glue(op))),
            Glue::Elems(t) => self.elems_glue(op, t).map(function_pointer),
            Glue::PointerNiche(t) => Some(function_pointer(self.pointer_niche_glue(op, t))),
        }
    }

    /// A closure's `code` pointer: the thunk over `func`.
    fn thunk(&mut self, func: FuncIdx, env: Option<ir::RecTy>) -> FunctionValue<'ctx> {
        let key = (func.index() as u32, env);
        if let Some(f) = self.thunks.get(&key) {
            return *f;
        }
        let f = self.func(func);
        let sig = ir::Signature {
            params: f
                .sig
                .params
                .iter()
                .skip(usize::from(env.is_some()))
                .copied()
                .collect(),
            ret: f.sig.ret,
        };
        let machine = self.machine_of(&sig);
        let ty = self.machine_type(&machine, 1);
        let name = format!("buri.thunk.{}", self.helpers);
        self.helpers = self.helpers.saturating_add(1);
        let f = self.module.add_function(&name, ty, Some(Linkage::Private));
        if let Some(bytes) = machine.sret {
            attrs::sret(self.ctx, f, bytes);
        }
        // `fastcc`, unlike the `void(ptr)` glue: this one is called by
        // `call_indirect`, which is a Buri-to-Buri call and uses the Buri
        // convention on both sides (`attrs::set_call_convention`).
        attrs::set_convention(f, attrs::FAST);
        self.thunks.insert(key, f);
        self.pending.push(Job::Thunk {
            value: f,
            func,
            env,
        });
        f
    }

    fn define_helper(&mut self, job: Job<'ctx>) {
        let value = match &job {
            Job::Thunk { value, .. }
            | Job::Glue { value, .. }
            | Job::Env { value, .. }
            | Job::Kept { value, .. }
            | Job::Splice { value, .. }
            | Job::Own { value, .. }
            | Job::Copy { value, .. }
            | Job::Reserve { value, .. } => *value,
            Job::Entry { value, .. } | Job::Equal { value, .. } => value.value(),
        };
        let entry = self.ctx.append_basic_block(value, "entry");
        let b = At::end_of(self.builder, entry);
        let mut state = Function {
            value,
            b,
            blocks: ir::PerBlock::default(),
            values: ir::PerValue::default(),
            edges: Map::default(),
            sret: None,
            entry,
            divmod: None,
            observed: Observed::clean(),
            based: ir::PerValue::default(),
            reads: Map::default(),
            site: None,
            aborts: Vec::new(),
            sole: None,
            sole_before: None,
            lent: None,
            lent_before: None,
            drops_next: None,
            owned: owned::Owned::default(),
            owned_args: Map::default(),
            reserves: Map::default(),
            roomy_pushes: Map::default(),
            moves: Map::default(),
            divisors: Map::default(),
            steps: crate::hash::Set::default(),
            borrowed: Set::default(),
            lending: None,
            stack_arrays: Set::default(),
        };
        let first: PointerValue<'ctx> = value
            .get_nth_param(0)
            .and_then(|p| p.try_into().ok())
            .unwrap_or_else(|| self.ptr_ty().const_null());
        match job {
            Job::Thunk { func, env, .. } => {
                self.build_thunk(&mut state, func, env, first);
                return;
            }
            Job::Entry {
                value,
                params,
                ret,
                index,
                lent,
            } => {
                self.build_entry(&mut state, value.params(), &params, &ret, index, lent);
                return;
            }
            Job::Equal { value, func, ty } => {
                self.build_equal(&mut state, value.params(), func, &ty);
                return;
            }
            Job::Splice {
                value,
                symbol,
                args,
                out,
            } => {
                self.build_splice_slow(&mut state, value, &symbol, &args, out);
                return;
            }
            Job::Own {
                value,
                elem,
                shared,
            } => {
                self.build_own(&mut state, value, &elem, shared);
                return;
            }
            Job::Copy { value, elem } => {
                self.build_copy(&mut state, value, &elem);
                return;
            }
            Job::Reserve { value, elem } => {
                self.build_reserve(&mut state, value, &elem);
                return;
            }
            Job::Glue {
                op,
                kind: GlueKind::Value,
                ty,
                ..
            } => {
                let align = self.reprs.of_ty(&ty).layout.align;
                self.in_glue = true;
                self.walk_memory(&mut state, &ty, first, align, op);
                self.in_glue = false;
            }
            // The count is `cap / stride`, and `cap` is the second header word
            // — which is what makes a glue taking only a
            // pointer enough for a list. Bit 63 of the word is the reserved
            // multi-threaded mark (`layout::CAP_SHARED_FLAG`), so it is masked
            // off before the divide: a set bit would make this walk 2^60
            // elements of a block that holds a handful. Headroom past the last
            // element is zeroed and skipped (`Unit::unless_spare`).
            Job::Glue {
                op,
                kind: GlueKind::Elems,
                ty,
                ..
            } => {
                let stride = self.reprs.stride_of(&ty);
                let count = self.block_element_count(b, first, stride);
                self.in_glue = true;
                self.each_element(&mut state, first, count, stride, &ty, op);
                self.in_glue = false;
            }
            Job::Glue {
                op,
                kind: GlueKind::PointerNiche,
                ty,
                ..
            } => {
                let align = match self.reprs.of_ty(&ty).layout.repr {
                    LayoutRepr::Enum {
                        repr: EnumRepr::PointerNiche { payload_align, .. },
                        ..
                    } => payload_align,
                    _ => 8,
                };
                let fields = self.reprs.pointer_niche_fields(&ty);
                let place = Place { base: first, align };
                let walk = match op {
                    Op::Retain => Walk::Count(Count::Retain, &place),
                    Op::Release => Walk::Count(Count::Release, &place),
                    Op::Copy => Walk::Copy { base: first, align },
                };
                self.in_glue = true;
                for f in fields.iter() {
                    self.walk_field(&mut state, &walk, &place, 0, f);
                }
                self.in_glue = false;
            }
            Job::Env { word, .. } => self.build_env_glue(&mut state, first, word),
            Job::Kept { body, ctx, at, .. } => {
                b.call(body, &[first.into()]);
                let p = b.byte_offset(first, i64::from(at), "ctx.p");
                b.call(ctx, &[p.into()]);
            }
        }
        b.ret_void();
    }

    /// `code(env, args...)`, forwarding to the function the closure names.
    ///
    /// With an environment, the record's leaves are loaded out of the block at
    /// [`ENV_FIELDS`] and passed first, which is exactly the aggregate
    /// parameter the lifted lambda declares. Without one, the environment is
    /// ignored: a capture-free lambda is an ordinary `FuncRef` by the time it
    /// reaches here (`middle::closures`), and its callee has no environment
    /// parameter at all — but it still needs a thunk, because the *call site*
    /// cannot know which of the two it is holding.
    fn build_thunk(
        &mut self,
        state: &mut Function<'ctx>,
        func: FuncIdx,
        env: Option<ir::RecTy>,
        env_ptr: PointerValue<'ctx>,
    ) {
        let b = state.b;
        let callee = self.declare(func);
        let f = self.func(func);
        let (full, own) = (&f.sig, f.facts.params.clone());
        let callee_sig = self.machine_of(full);
        let sig = &full.params;
        // The thunk's own `sret`, where the result is held in memory, is the
        // callee's: the caller's buffer, written once.
        let thunk = state.value;
        let mut args = thunk.get_param_iter();
        let out = callee_sig.sret.and_then(|_| args.next());
        // The environment follows it.
        let env_ptr: PointerValue<'ctx> = args
            .next()
            .and_then(|p| p.try_into().ok())
            .unwrap_or(env_ptr);
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        if let Some(out) = out {
            argv.push(out.into());
        }
        // The environment record: the callee's first parameter.
        if let Some(rec) = env {
            let first = ir::Type::Agg(ir::Agg::Record(rec));
            let slots = repr::ir_slots(&mut self.reprs, self.program, first);
            let align = self.reprs.of(self.program, rec.id()).layout.align;
            let record = b.byte_offset(env_ptr, i64::from(ENV_FIELDS), "env.rec");
            // The callee *owns* its environment record, so it drops what
            // the record holds — and the block still holds it too, because
            // the block's own glue releases the record when the closure
            // dies. One of the two counts has to be taken here, or a
            // closure that captured a `Str` and is called once frees it
            // twice.
            if own.first() == Some(&ir::Passing::Own) {
                let ty = self.program.type_info(rec.id()).ty;
                if self.rc_counted(&ty) {
                    let place = Place {
                        base: record,
                        align,
                    };
                    self.walk_rc(state, &ty, &place, 0, Count::Retain);
                }
            }
            if repr::in_memory(&slots) {
                let record = self.load_value(b, record, &slots, align);
                argv.push(record.into());
            } else {
                for piece in self.load_slots(b, record, &slots, align) {
                    argv.push(piece.into());
                }
            }
        }
        // An argument the callee only borrows, kept until after the call.
        let mut borrowed: Vec<(Ty, Place<'ctx>)> = Vec::new();
        // After the `sret` pointer and the environment.
        for (j, p) in sig.iter().enumerate().skip(usize::from(env.is_some())) {
            let slots = repr::ir_slots(&mut self.reprs, self.program, *p);
            // A value held in memory is the caller's address, passed on.
            if repr::in_memory(&slots) {
                let arg = args.next();
                argv.extend(arg.map(BasicMetadataValueEnum::from));
                if let (Some(&ir::Passing::Borrow(agg)), Some(BasicValueEnum::PointerValue(base))) =
                    (own.get(j), arg)
                {
                    borrowed.push((
                        self.program.type_info(agg.id()).ty,
                        Place {
                            base,
                            align: repr::memory_align(&slots),
                        },
                    ));
                }
                continue;
            }
            let taken: Vec<_> = args.by_ref().take(slots.len()).collect();
            argv.extend(taken.iter().map(|v| BasicMetadataValueEnum::from(*v)));
            let Some(&ir::Passing::Borrow(agg)) = own.get(j) else {
                continue;
            };
            // A borrowed value is released from a stack copy, as `Unit::rc`
            // does.
            let ty = self.program.type_info(agg.id()).ty;
            let (size, align) = self.spill_shape(*p);
            let base = self.scratch(state, size, align);
            self.store_slots(b, base, &slots, align, &taken);
            borrowed.push((ty, Place { base, align }));
        }
        let call = b.call(callee, &argv);
        attrs::set_call_convention(call, attrs::FAST);
        if let Some(bytes) = callee_sig.sret {
            attrs::sret_call(self.ctx, call, bytes);
        }
        let answer = call.try_as_basic_value().basic();
        // The two ownership conventions meet here and nowhere else. A call
        // through a function value **owns** its arguments — `middle/rc.rs`, and
        // the reason is that a code pointer cannot carry a per-callee
        // convention — so the caller took a count. The callee's own column says
        // whether it takes one too, and where it does not, this releases the
        // caller's. Without it a `list.map` over a `[Str]` leaks one block per
        // element, and so does any ordinary call through a lambda that only
        // reads its parameter.
        for (ty, place) in borrowed {
            self.walk_rc(state, &ty, &place, 0, Count::Release);
        }
        match answer {
            Some(v) => b.ret(v),
            None => b.ret_void(),
        }
    }

    /// The drop glue every closure environment shares: the block's first word
    /// is the type-specific release function, and the record follows it.
    fn build_env_glue(
        &mut self,
        state: &mut Function<'ctx>,
        block: PointerValue<'ctx>,
        word_at: u32,
    ) {
        let b = state.b;
        let slot = b.byte_offset(block, i64::from(word_at), "env.slot");
        let f = b.load_ptr(self.ptr_ty(), slot, Align::of(8), "env.glue");
        let none = b.is_null(f, "env.none");
        let live = self.ctx.append_basic_block(state.value, "env.some");
        let done = self.ctx.append_basic_block(state.value, "env.done");
        b.cond_br(none, done, live);
        b.to_end(live);
        let record = b.byte_offset(block, i64::from(ENV_FIELDS), "env.rec");
        let ty = self.ctx.void_type().fn_type(&[self.ptr_ty().into()], false);
        let call = b.indirect_call(ty, f, &[record.into()]);
        attrs::set_call_convention(call, attrs::C);
        b.br(done);
        b.to_end(done);
    }

    /// `cap / stride` — a `[T]` block's element count, out of the second
    /// header word.
    ///
    /// Bit 63 of that word is the multi-threaded mark
    /// (`layout::CAP_SHARED_FLAG`), so the load is masked with [`CAP_MASK`]
    /// before the divide: a set bit would turn a walk over a handful of
    /// elements into one over 2^60.
    fn block_element_count(
        &mut self,
        b: At<'ctx>,
        block: PointerValue<'ctx>,
        stride: u32,
    ) -> IntValue<'ctx> {
        let word = self.ctx.i64_type();
        let cap_at = b.byte_offset(block, i64::from(HEADER_CAP_OFFSET), "cap.p");
        let raw = b.load_int(word, cap_at, Align::of(8), "cap.raw");
        let cap = b.and(raw, word.const_int(CAP_MASK, false), "cap");
        b.udiv(cap, word.const_int(u64::from(stride), false), "count")
    }

    /// `*p = buri_rt_copy_block(*p, glue)`.
    fn replace_with_copy(
        &mut self,
        b: At<'ctx>,
        p: PointerValue<'ctx>,
        glue: Option<PointerValue<'ctx>>,
    ) {
        let old = b.load_ptr(self.ptr_ty(), p, Align::of(8), "cp.old");
        let f = self.declare_rt(
            runtime::COPY_BLOCK,
            &[self.ptr_ty().into(), self.ptr_ty().into()],
            Some(self.ptr_ty().into()),
        );
        let g = glue.unwrap_or_else(|| self.ptr_ty().const_null());
        let call = self.call_c(b, f, &[old.into(), g.into()]);
        b.store(p, b.pointer(call), Align::of(8));
    }

    /// `buri_rt_copy_str(p)` — a `Str`'s block, and the rebase of the `ptr`
    /// that points into it.
    fn call_copy_str(&mut self, b: At<'ctx>, p: PointerValue<'ctx>) {
        let f = self.declare_rt(runtime::COPY_STR, &[self.ptr_ty().into()], None);
        self.call_c(b, f, &[p.into()]);
    }

    /// Branches past the element at `at` when all `stride` of its bytes are
    /// zero, and answers the block the walk rejoins at; the builder is left in
    /// the block the walk goes in.
    ///
    /// A `[T]` block's walks run to `cap / stride`, and `cli/runtime/list.rs`'s
    /// `append_dest` grows a block of counted elements with **zeroed headroom**
    /// past the last element, so the walk meets slots nothing was written to.
    /// Skipping them is exact rather than a guess: a reference is a non-null
    /// pointer, so an all-zero element holds none, whether it is headroom or a
    /// value such as `.None` that really was stored. Walking one instead is not
    /// harmless: a boxed field is released without a null test, and a zero
    /// discriminant names a variant that may have one.
    fn unless_spare(
        &mut self,
        state: &mut Function<'ctx>,
        at: PointerValue<'ctx>,
        stride: u32,
    ) -> BasicBlock<'ctx> {
        let b = state.b;
        // Whole words: an element holding a count holds a pointer, so it is
        // word-aligned and its stride a whole number of words.
        let word = self.ctx.i64_type();
        if stride / 8 > SPARE_WORDS_UNROLLED {
            return self.unless_spare_looped(state, at, stride);
        }
        let any = b.or_words(at, stride, Align::of(1), "spare.or");
        let zero = b.icmp(IntPredicate::EQ, any, word.const_zero(), "spare");
        let walk = self.ctx.append_basic_block(state.value, "elem.walk");
        let rejoin = self.ctx.append_basic_block(state.value, "elem.rejoin");
        b.cond_br(zero, rejoin, walk);
        b.to_end(walk);
        rejoin
    }

    /// [`Unit::unless_spare`] for an element wider than
    /// [`SPARE_WORDS_UNROLLED`] words: a loop over its words that leaves for
    /// the walk at the first one that is not zero. An `or` per word in one
    /// chain made an element of megabytes a chain of a hundred thousand
    /// instructions, deeper than InstCombine's recursion over it could go.
    fn unless_spare_looped(
        &mut self,
        state: &mut Function<'ctx>,
        at: PointerValue<'ctx>,
        stride: u32,
    ) -> BasicBlock<'ctx> {
        let b = state.b;
        let word = self.ctx.i64_type();
        let pre = b.block();
        let head = self.ctx.append_basic_block(state.value, "spare.head");
        let next = self.ctx.append_basic_block(state.value, "spare.next");
        let walk = self.ctx.append_basic_block(state.value, "elem.walk");
        let rejoin = self.ctx.append_basic_block(state.value, "elem.rejoin");
        b.br(head);

        b.to_end(head);
        let phi = b.phi(word, "spare.i");
        let index = int(phi.as_basic_value());
        let scaled = b.mul(index, word.const_int(8, false), "spare.off");
        let p = b.offset(at, scaled, "spare.p");
        let v = b.load_int(word, p, Align::of(1), "spare.w");
        let set = b.icmp(IntPredicate::NE, v, word.const_zero(), "spare.set");
        b.cond_br(set, walk, next);

        b.to_end(next);
        let after = b.add(index, word.const_int(1, false), "spare.after");
        let words = word.const_int(u64::from(stride / 8), false);
        let end = b.icmp(IntPredicate::EQ, after, words, "spare.end");
        b.cond_br(end, rejoin, head);
        phi.add_incoming(&[
            (&word.const_zero() as &dyn BasicValue<'ctx>, pre),
            (&after as &dyn BasicValue<'ctx>, next),
        ]);

        b.to_end(walk);
        rejoin
    }

    /// Closes what [`Unit::unless_spare`] opened: the walk falls through to the
    /// block the skip branched to, and the builder continues there.
    fn join_spare(&mut self, b: At<'ctx>, rejoin: BasicBlock<'ctx>) {
        b.br(rejoin);
        b.to_end(rejoin);
    }

    /// A counted loop over a block's elements, walking each in place.
    fn each_element(
        &mut self,
        state: &mut Function<'ctx>,
        base: PointerValue<'ctx>,
        count: IntValue<'ctx>,
        stride: u32,
        elem: &Ty,
        op: Op,
    ) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let pre = b.block();
        let header = self.ctx.append_basic_block(state.value, "elem.head");
        let body = self.ctx.append_basic_block(state.value, "elem.body");
        let done = self.ctx.append_basic_block(state.value, "elem.done");
        b.br(header);

        b.to_end(header);
        let phi = b.phi(word, "i");
        let index = int(phi.as_basic_value());
        let more = b.icmp(IntPredicate::ULT, index, count, "elem.more");
        b.cond_br(more, body, done);

        b.to_end(body);
        let scaled = b.mul(index, word.const_int(u64::from(stride), false), "elem.off");
        // The loop bound is `cap / stride`, so every offset is inside the
        // block this pointer names.
        let at = b.offset(base, scaled, "elem.at");
        let align = self.reprs.of_ty(elem).layout.align;
        let skip = self.unless_spare(state, at, stride);
        self.walk_memory(state, elem, at, align, op);
        self.join_spare(b, skip);
        let next = b.add(index, word.const_int(1, false), "elem.next");
        // The back edge names the block the walk *ended* in, not `body`: a
        // tagged enum or a niche inside the element leaves the builder in a
        // join block it created, and a phi whose incoming block is not a real
        // predecessor is the one error LLVM's verifier catches here.
        let latch = b.block();
        b.br(header);
        phi.add_incoming(&[
            (&word.const_zero() as &dyn BasicValue<'ctx>, pre),
            (&next as &dyn BasicValue<'ctx>, latch),
        ]);

        b.to_end(done);
    }
}

// ---------------------------------------------------------------------------
// The out-pointer boundary — `cli/runtime/lib.rs` §2 rules 2, 3 and 4
// ---------------------------------------------------------------------------

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// One entry-block buffer for a runtime entry that writes through an
    /// out-pointer.
    ///
    /// This is the third `alloca` shape in the backend, for the same reason
    /// the divmod pair is: a C ABI writes through a pointer, and a pointer
    /// needs something to point at. It is not memory standing in for an SSA
    /// value — every load out of it is in the same basic block as the call that
    /// filled it, so SROA turns the pair back into registers wherever the
    /// callee did not escape it.
    ///
    /// In the entry block, before the branch into `b0`: `alloca` in LLVM is not
    /// scoped to a block, so a buffer emitted inside a loop body would grow the
    /// frame once per iteration. One per call site rather than one per
    /// `(size, align)`, because a shared buffer would need a claim about which
    /// two call sites are never live at once and there is nothing here that
    /// proves one.
    fn scratch(&mut self, state: &mut Function<'ctx>, size: u32, align: u32) -> PointerValue<'ctx> {
        state.b.entry_buffer(size, Align::of(align))
    }

    // -- values held in memory (`repr::WIDEST_IN_REGISTERS`) ----------------

    /// A fresh buffer for one value held in memory, in the entry block of the
    /// function the builder is in.
    ///
    /// One per definition site, like [`Unit::scratch`]. A site inside a loop
    /// writes the same buffer each time round, which is safe because a value
    /// that outlives the iteration leaves it through a block parameter, and a
    /// block parameter has a buffer of its own ([`Unit::edge_copies`]).
    fn value_buffer(&mut self, b: At<'ctx>, slots: &[Slot]) -> PointerValue<'ctx> {
        b.entry_buffer(repr::padded(slots), Align::of(HEAP_ALIGN))
    }

    /// The one value a single slot loads from `p`.
    fn load_one(
        &mut self,
        b: At<'ctx>,
        p: PointerValue<'ctx>,
        slot: Slot,
        align: u32,
    ) -> BasicValueEnum<'ctx> {
        let at = b.byte_offset(p, i64::from(slot.offset), "out.p");
        let ty = repr::slot_type(self.ctx, slot.ty);
        b.load(ty, at, Align::of(repr::access_align(align, slot)), "out.v")
    }

    /// A value's slot values, from either form. `repr::disassemble_range` for one in
    /// registers, a load per slot for one in memory.
    fn pieces(
        &mut self,
        b: At<'ctx>,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
    ) -> Vec<BasicValueEnum<'ctx>> {
        self.pieces_range(b, slots, value, 0..slots.len())
    }

    /// The slot values at `range`, and no others.
    fn pieces_range(
        &mut self,
        b: At<'ctx>,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
        range: std::ops::Range<usize>,
    ) -> Vec<BasicValueEnum<'ctx>> {
        match value {
            BasicValueEnum::PointerValue(p) if repr::in_memory(slots) => {
                let range = range.start.min(slots.len())..range.end.min(slots.len());
                let wanted = slots.get(range).unwrap_or(&[]);
                self.load_slots(b, p, wanted, repr::memory_align(slots))
            }
            _ => repr::disassemble_range(b, slots, value, range),
        }
    }

    /// A value from its slot values: `repr::assemble`, or for a value held in
    /// memory a fresh buffer with each slot stored into it.
    fn assemble(
        &mut self,
        b: At<'ctx>,
        slots: &[Slot],
        pieces: &[BasicValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        repr::assemble(self.ctx, b, slots, pieces)
    }

    /// Writes a whole value at `dst`, which is aligned to `align`: a `memcpy`
    /// for one held in memory, a store per slot otherwise.
    fn store_value(
        &mut self,
        b: At<'ctx>,
        dst: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
        value: BasicValueEnum<'ctx>,
    ) {
        if let (true, BasicValueEnum::PointerValue(src)) = (repr::in_memory(slots), value) {
            self.copy_value(b, dst, align, src, slots);
            return;
        }
        let pieces = self.pieces(b, slots, value);
        self.store_slots(b, dst, slots, align, &pieces);
    }

    /// One `memcpy` of a value held in memory.
    fn copy_value(
        &mut self,
        b: At<'ctx>,
        dst: PointerValue<'ctx>,
        dst_align: u32,
        src: PointerValue<'ctx>,
        slots: &[Slot],
    ) {
        let bytes = self
            .ctx
            .i64_type()
            .const_int(u64::from(repr::padded(slots)), false);
        let src_align = Align::of(repr::memory_align(slots));
        b.memcpy(dst, Align::of(dst_align), src, src_align, bytes);
    }

    /// The value at `src`, which something else owns — a heap block, a
    /// runtime's buffer — so a value held in memory is **copied** into a buffer
    /// of its own rather than left pointing into memory that may be freed.
    fn load_value(
        &mut self,
        b: At<'ctx>,
        src: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
    ) -> BasicValueEnum<'ctx> {
        if repr::in_memory(slots) {
            let buf = self.value_buffer(b, slots);
            let bytes = self
                .ctx
                .i64_type()
                .const_int(u64::from(repr::padded(slots)), false);
            b.memcpy(buf, Align::of(HEAP_ALIGN), src, Align::of(align), bytes);
            return buf.into();
        }
        let pieces = self.load_slots(b, src, slots, align);
        repr::assemble(self.ctx, b, slots, &pieces)
    }

    /// The value in `buf`, a buffer this call site owns ([`Unit::scratch`]):
    /// for one held in memory, the buffer *is* the value.
    fn adopt(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
    ) -> BasicValueEnum<'ctx> {
        if repr::in_memory(slots) {
            return buf.into();
        }
        let pieces = self.load_slots(b, buf, slots, align);
        repr::assemble(self.ctx, b, slots, &pieces)
    }

    /// The all-zero value of these slots: the register constant, or a buffer
    /// set to zero.
    fn zeroed(&mut self, b: At<'ctx>, slots: &[Slot]) -> BasicValueEnum<'ctx> {
        let buf = self.value_buffer(b, slots);
        let bytes = self
            .ctx
            .i64_type()
            .const_int(u64::from(repr::padded(slots)), false);
        let zero = self.ctx.i8_type().const_zero();
        b.memset(buf, Align::of(HEAP_ALIGN), zero, bytes);
        buf.into()
    }

    /// The machine signature of a Buri signature.
    ///
    /// An aggregate parameter is its scalar leaves, in
    /// declaration order, and a zero-sized one is dropped entirely
    /// — which is what makes `ctx` free on the platform
    /// context, whose every implementation is an empty struct.
    ///
    /// Too many leaves and the aggregate crosses by pointer. The cap applied is
    /// a size and not a count:
    /// [`repr::WIDEST_IN_REGISTERS`], past which a value is held in memory
    /// end to end and crosses as its address. Below it LLVM spills what does
    /// not fit in registers; above it the spill was the slot-by-slot copy
    /// `llc` is quadratic in.
    fn machine_of(&mut self, sig: &ir::Signature) -> repr::Machine {
        let params: Vec<Vec<Slot>> = sig
            .params
            .iter()
            .map(|t| repr::ir_slots(&mut self.reprs, self.program, *t))
            .collect();
        let ret = repr::ir_slots(&mut self.reprs, self.program, sig.ret);
        repr::Machine::of(&params, ret)
    }

    /// The LLVM type of a machine signature, with `lead` pointer parameters —
    /// a closure's environment — after the `sret` one.
    ///
    /// With one, it is the type of the indirect call a closure value stands
    /// for: the thunk's, and not the lifted lambda's (this file's header). The
    /// environment is passed even where it is null, because the callee is
    /// chosen at run time and the two thunk shapes must be call-compatible.
    fn machine_type(&self, sig: &repr::Machine, lead: usize) -> FunctionType<'ctx> {
        let mut ps: Vec<BasicMetadataTypeEnum<'ctx>> = Vec::new();
        if sig.sret.is_some() {
            ps.push(self.ptr_ty().into());
        }
        ps.extend((0..lead).map(|_| -> BasicMetadataTypeEnum<'ctx> { self.ptr_ty().into() }));
        ps.extend(
            sig.params
                .iter()
                .map(|s| -> BasicMetadataTypeEnum<'ctx> { repr::slot_type(self.ctx, s.ty).into() }),
        );
        match sig.rets.as_slice() {
            [] => self.ctx.void_type().fn_type(&ps, false),
            rets => repr::register_type(self.ctx, rets).fn_type(&ps, false),
        }
    }

    /// One value as the arguments it crosses a call as: its address if it is
    /// held in memory, its slot values otherwise.
    fn push_arg(
        &mut self,
        b: At<'ctx>,
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
        slots: &[Slot],
        value: BasicValueEnum<'ctx>,
    ) {
        if repr::in_memory(slots) {
            argv.push(value.into());
            return;
        }
        for piece in self.pieces(b, slots, value) {
            argv.push(piece.into());
        }
    }

    /// A Buri call through `callee`, by a machine signature: the `sret`
    /// buffer first where the result is held in memory, then `argv`. The
    /// result in its own form, or `None` for `()`.
    fn machine_call(
        &mut self,
        b: At<'ctx>,
        callee: Callee<'ctx>,
        sig: &repr::Machine,
        ret: &[Slot],
        argv: Vec<BasicMetadataValueEnum<'ctx>>,
    ) -> Option<BasicValueEnum<'ctx>> {
        let out = sig.sret.map(|_| self.value_buffer(b, ret));
        let mut all: Vec<BasicMetadataValueEnum<'ctx>> =
            Vec::with_capacity(argv.len().saturating_add(1));
        if let Some(out) = out {
            all.push(out.into());
        }
        all.extend(argv);
        let call = match callee {
            Callee::Direct(f) => b.call(f, &all),
            Callee::Recursive(f) => {
                let call = b.call(f, &all);
                attrs::no_tail(call);
                call
            }
            Callee::Indirect(ty, target) => b.indirect_call(ty, target, &all),
        };
        attrs::set_call_convention(call, attrs::FAST);
        if let Some(bytes) = sig.sret {
            attrs::sret_call(self.ctx, call, bytes);
        }
        match out {
            Some(out) => Some(out.into()),
            None => call.try_as_basic_value().basic(),
        }
    }

    /// The slots of an aggregate, out of the memory form (`repr.rs`'s header):
    /// one `load` per slot at the alignment [`repr::access_align`] allows,
    /// rather than one load of a padded struct type.
    fn load_slots(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
    ) -> Vec<BasicValueEnum<'ctx>> {
        slots
            .iter()
            .map(|slot| self.load_one(b, buf, *slot, align))
            .collect()
    }

    /// The inverse of [`Unit::load_slots`], for spilling a generic argument.
    ///
    /// A whole value's padding is written as zeros ([`repr::gaps`]): a list
    /// element is tested for all-zero bytes, and padding left as the stack or
    /// the allocator had it makes that test read garbage (buri-lang/buri#289,
    /// #291, #293–#295). A small integer followed by padding, which is a tag
    /// before its payload or a `Bool` before the next word, is stored widened
    /// over it, so the common case costs no extra store. Small integers right
    /// after it, such as fields packed beside a tag, join that one store.
    fn store_slots(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
        pieces: &[BasicValueEnum<'ctx>],
    ) {
        self.store_padded(b, buf, slots, align, pieces, repr::gaps(slots));
    }

    /// [`Unit::store_slots`] with the padding to zero named by the caller.
    fn store_padded(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        slots: &[Slot],
        align: u32,
        pieces: &[BasicValueEnum<'ctx>],
        mut gaps: Vec<(u32, u32)>,
    ) {
        let mut i = 0;
        while let (Some(slot), Some(piece)) = (slots.get(i), pieces.get(i)) {
            let p = b.byte_offset(buf, i64::from(slot.offset), "in.p");
            if let BasicValueEnum::IntValue(v) = *piece {
                // The widest of 8, 4 and 2 bytes the slot's offset is aligned
                // to whose bytes are this slot, the small integers right
                // after it (a tag and the fields packed beside it), and
                // padding.
                let wide = [8u32, 4, 2].into_iter().find_map(|w| {
                    let to = slot.offset.saturating_add(w);
                    if w <= slot.ty.size() || !slot.offset.is_multiple_of(w) {
                        return None;
                    }
                    let mut at = slot.offset.saturating_add(slot.ty.size());
                    let mut more = 1usize;
                    loop {
                        if let Some(&(_, end)) = gaps.iter().find(|g| g.0 <= at && at < g.1) {
                            at = end;
                        } else if let (Some(next), Some(BasicValueEnum::IntValue(_))) = (
                            slots.get(i.saturating_add(more)).filter(|n| {
                                (n.offset == at) & (n.offset.saturating_add(n.ty.size()) <= to)
                            }),
                            pieces.get(i.saturating_add(more)),
                        ) {
                            at = at.saturating_add(next.ty.size());
                            more = more.saturating_add(1);
                        } else {
                            return None;
                        }
                        if at >= to {
                            return Some((w, more));
                        }
                    }
                });
                if let Some((w, more)) = wide {
                    let t = repr::int_type(self.ctx, w);
                    let mut word = b.zext(v, t, "in.wide");
                    let joined = slots.iter().zip(pieces).skip(i.saturating_add(1));
                    for (next, n) in joined.take(more.saturating_sub(1)) {
                        let shift =
                            u64::from(next.offset.saturating_sub(slot.offset)).saturating_mul(8);
                        let n = b.zext(n.into_int_value(), t, "in.wide");
                        let n = b.shl(n, t.const_int(shift, false), "in.sh");
                        word = b.or(word, n, "in.or");
                    }
                    b.store(p, word, Align::of(within(align, slot.offset).min(w)));
                    let to = slot.offset.saturating_add(w);
                    for gap in &mut gaps {
                        if gap.0 >= slot.offset && gap.0 < to {
                            gap.0 = gap.1.min(to);
                        }
                    }
                    i = i.saturating_add(more);
                    continue;
                }
            }
            b.store(p, *piece, Align::of(repr::access_align(align, *slot)));
            i = i.saturating_add(1);
        }
        for (start, end) in gaps {
            self.zero_bytes(b, buf, start, end, align);
        }
    }

    /// Zeros `[start, end)` of `buf`, a word at a time where the offset allows.
    fn zero_bytes(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        start: u32,
        end: u32,
        align: u32,
    ) {
        let mut at = start;
        while at < end {
            let w = [8u32, 4, 2, 1]
                .into_iter()
                .find(|w| at.is_multiple_of(*w) && at.saturating_add(*w) <= end)
                .unwrap_or(1);
            let p = b.byte_offset(buf, i64::from(at), "pad.p");
            let zero = repr::int_type(self.ctx, w).const_zero();
            b.store(p, zero, Align::of(within(align, at).min(w)));
            at = at.saturating_add(w);
        }
    }

    /// The slots, size and alignment of a destination.
    ///
    /// An [`ir::Type::Agg`] has all three from the layout table. A scalar has
    /// no `Layout` of its own, so the answer is derived from the one slot it
    /// is — which is exact, because a scalar's size is its alignment.
    fn dest_shape(&mut self, code: &ir::Code, dest: ir::ValueId) -> (Vec<Slot>, u32, u32) {
        match code.ty_of(dest) {
            ir::Type::Agg(agg) => {
                let id = agg.id();
                let r = self.reprs.of(self.program, id);
                (r.slots.clone(), r.layout.size, r.layout.align)
            }
            other => {
                let slots = repr::ir_slots(&mut self.reprs, self.program, other);
                let size = slots
                    .iter()
                    .map(|s| s.offset.saturating_add(s.ty.size()))
                    .max()
                    .unwrap_or(0);
                let align = slots.iter().map(|s| s.ty.size()).max().unwrap_or(1);
                (slots, size, align)
            }
        }
    }

    /// The byte size and alignment a value of `ty` occupies in memory, for a
    /// spilled argument's stack buffer.
    ///
    /// The same rule [`Unit::dest_shape`] uses — the layout table for an
    /// aggregate, the one slot's own width for a scalar — because the buffer a
    /// value is stored into and the buffer it is read back out of are the same
    /// bytes. The runtime reads `stride(ty)` of them, so a buffer any smaller is
    /// a read past its end.
    fn spill_shape(&mut self, ty: ir::Type) -> (u32, u32) {
        match ty {
            ir::Type::Agg(agg) => {
                let id = agg.id();
                let r = self.reprs.of(self.program, id);
                (r.layout.size, r.layout.align)
            }
            other => {
                let slots = repr::ir_slots(&mut self.reprs, self.program, other);
                let size = slots
                    .iter()
                    .map(|s| s.offset.saturating_add(s.ty.size()))
                    .max()
                    .unwrap_or(0);
                let align = slots.iter().map(|s| s.ty.size()).max().unwrap_or(1);
                (size, align)
            }
        }
    }

    /// A call whose aggregate result comes back through a trailing
    /// out-pointer (§2 rule 2), bound to `dest`.
    ///
    /// The buffer is at the *dest's own* layout: `BuriStr` and `BuriList` are
    /// `#[repr(C)]` records of exactly the words `middle::layout` gives `Str`
    /// and `[T]`, so there is one description of those bytes rather than two.
    fn call_out(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        symbol: &str,
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let b = state.b;
        let (slots, size, align) = self.dest_shape(code, dest);
        let buf = self.scratch(state, size, align);
        argv.push(buf.into());
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt(symbol, &param_types, None);
        self.call_c(b, f, argv);
        // Every one of these produces an owned block (`cli/runtime/lib.rs` §3),
        // so the caller is not `memory(none)` and does allocate.
        state.observed.allocates = true;
        state.observed.opaque = true;
        let value = self.adopt(b, buf, &slots, align);
        self.set(state, dest, value);
    }

    /// A call whose result is a discriminant plus a payload through a trailing
    /// out-pointer (§2 rule 3), bound to `dest` as whatever `middle::layout`
    /// chose for the enum.
    ///
    /// The out-pointer is `buf + offset of .Some's payload`, so the runtime
    /// writes the payload **in place** and the two arms only have to settle the
    /// discriminant. That is what makes the niche free: `EnumRepr::Niche`'s
    /// `.Some` *is* the payload, and its non-null pointer is one the runtime
    /// guarantees (`value.rs`'s `EMPTY`, which exists so that the empty string
    /// does not read back as `.None`).
    ///
    /// The answer is held in registers. No entry answers an option wider than
    /// that: `list.get`, the one row generic in its element, is lowered inline
    /// (`lower::lists`), and the language has no method values to reach it
    /// another way.
    ///
    /// With `fast`, a condition and a byte's address: where the condition
    /// holds, the payload is that byte, widened to a `Char`, and the entry is
    /// not called (`str.charAt` on an ASCII string).
    fn call_sum_or(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        e: ir::EnumTy,
        entry: &runtime::Entry,
        mut argv: Vec<BasicMetadataValueEnum<'ctx>>,
        fast: Option<(IntValue<'ctx>, PointerValue<'ctx>)>,
    ) {
        let b = state.b;
        let (some_at, none_at) = (VariantId::SOME, VariantId::NONE);
        let (slots, size, align) = {
            let r = self.reprs.of(self.program, e.id());
            (r.slots.clone(), r.layout.size, r.layout.align)
        };
        let enum_layout = self.reprs.of_enum(self.program, e);
        let payload_at = enum_layout
            .variants
            .get(some_at)
            .get(FieldId::FIRST)
            .bytes();
        let buf = self.scratch(state, size, align);
        let out = b.byte_offset(buf, i64::from(payload_at), "sum.p");
        argv.push(out.into());
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let i32t = self.ctx.i32_type();
        let f = self.declare_rt(
            &entry.symbol(),
            &param_types,
            Some(i32t.as_basic_type_enum()),
        );
        // `BURI_OK` is `-1`, sign-extended into the `i32` the C side returns.
        let ok = i32t.const_int(runtime::BURI_OK as u64, true);
        // The byte read in line is the `.Some` itself: it goes straight to
        // the join, so the buffer is only the call's and the character stays
        // in a register. `fast` comes only with `str.charAt`, whose
        // `Option<Char>` is tagged, with the character its whole payload.
        let direct_slot = match enum_layout.repr {
            EnumRepr::Tagged { tag, payload, head } => {
                match repr::tagged(tag, payload, head, enum_layout.size).as_slice() {
                    [_, slot] => match repr::slot_type(self.ctx, slot.ty) {
                        BasicTypeEnum::IntType(t) => Some((tag, t)),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        };
        let byte = fast.map(|(cond, at)| {
            let read = self.ctx.append_basic_block(state.value, "sum.byte");
            let call = self.ctx.append_basic_block(state.value, "sum.call");
            b.cond_br(cond, read, call);
            b.to_end(read);
            let byte = int(b.load(self.ctx.i8_type(), at, Align::of(1), "sum.b"));
            let direct = match direct_slot {
                Some((tag, t)) => {
                    let tag_value = match repr::slot_type(self.ctx, SlotTy::Scalar(tag)) {
                        BasicTypeEnum::IntType(tt) => tt
                            .const_int(some_at.index() as u64, false)
                            .as_basic_value_enum(),
                        other => other.const_zero(),
                    };
                    let blob = b.zext(byte, t, "sum.c").as_basic_value_enum();
                    Some(self.assemble(b, &slots, &[tag_value, blob]))
                }
                None => {
                    b.store(out, b.zext(byte, i32t, "sum.c"), Align::of(4));
                    None
                }
            };
            let read_end = b.block();
            b.to_end(call);
            (read_end, direct)
        });
        let call = self.call_c(b, f, &argv);
        state.observed.allocates = true;
        state.observed.opaque = true;
        let mut disc = int(b.answer(call));
        let mut direct = None;
        match byte {
            Some((read, Some(value))) => direct = Some((read, value)),
            Some((read, None)) => {
                let called = b.block();
                let met = self.ctx.append_basic_block(state.value, "sum.met");
                b.br(met);
                b.to_end(read);
                b.br(met);
                b.to_end(met);
                let phi = b.phi(i32t, "sum.disc");
                phi.add_incoming(&[
                    (&ok as &dyn BasicValue<'ctx>, read),
                    (&disc as &dyn BasicValue<'ctx>, called),
                ]);
                disc = phi.as_basic_value().into_int_value();
            }
            None => {}
        }
        let is_ok = b.icmp(IntPredicate::EQ, disc, ok, "sum.ok");
        let some_bb = self.ctx.append_basic_block(state.value, "sum.some");
        let none_bb = self.ctx.append_basic_block(state.value, "sum.none");
        let join = self.ctx.append_basic_block(state.value, "sum.done");
        b.cond_br(is_ok, some_bb, none_bb);

        b.to_end(some_bb);
        let some_value = self.sum_arm(b, buf, &slots, &enum_layout, align, some_at, true);
        b.br(join);

        b.to_end(none_bb);
        let none_value = self.sum_arm(b, buf, &slots, &enum_layout, align, none_at, false);
        b.br(join);

        b.to_end(join);
        let ty = repr::register_type(self.ctx, &slots);
        let phi = b.phi(ty, "sum");
        phi.add_incoming(&[
            (&some_value as &dyn BasicValue<'ctx>, some_bb),
            (&none_value as &dyn BasicValue<'ctx>, none_bb),
        ]);
        if let Some((read, value)) = direct {
            b.to_end(read);
            b.br(join);
            b.to_end(join);
            phi.add_incoming(&[(&value as &dyn BasicValue<'ctx>, read)]);
        }
        self.set(state, dest, phi.as_basic_value());
    }

    /// One arm of a [`Unit::call_sum`]: the enum value for `variant`, reading
    /// the payload out of `buf` where there is one to read.
    ///
    /// `.None` never reads the buffer, because nothing wrote it — a runtime
    /// entry that answers `0` leaves the out-pointer untouched
    /// (`cli/runtime/lib.rs` §2 rule 3), so the register constant is the only
    /// defined answer.
    #[allow(clippy::too_many_arguments)]
    fn sum_arm(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        slots: &[Slot],
        enum_layout: &EnumLayout,
        align: u32,
        variant: VariantId,
        loaded: bool,
    ) -> BasicValueEnum<'ctx> {
        let tag_const =
            |ctx: &'ctx Context, tag: Scalar| match repr::slot_type(ctx, SlotTy::Scalar(tag)) {
                BasicTypeEnum::IntType(t) => t
                    .const_int(variant.index() as u64, false)
                    .as_basic_value_enum(),
                other => other.const_zero(),
            };
        match enum_layout.repr {
            EnumRepr::Bare { tag } => tag_const(self.ctx, tag),
            EnumRepr::Niche { .. } | EnumRepr::PointerNiche { .. } => {
                if loaded {
                    let pieces = self.load_slots(b, buf, slots, align);
                    self.assemble(b, slots, &pieces)
                } else {
                    // A zeroed register is the right `.None`, exactly as
                    // `make_enum` builds one: the niche pointer is null and
                    // every other slot of a `.None` is unobservable.
                    repr::register_type(self.ctx, slots).const_zero()
                }
            }
            EnumRepr::Tagged { tag, payload, head } => {
                let mut values = vec![tag_const(self.ctx, tag)];
                for slot in repr::tagged(tag, payload, head, enum_layout.size)
                    .into_iter()
                    .skip(1)
                {
                    values.push(if loaded {
                        self.load_one(b, buf, slot, align)
                    } else {
                        repr::slot_type(self.ctx, slot.ty).const_zero()
                    });
                }
                self.assemble(b, slots, &values)
            }
        }
    }

    /// A call answering a `Result<T, E>` (`cli/runtime/lib.rs` §2.1), bound to
    /// `dest`.
    ///
    /// [`Unit::call_sum`]'s shape with the failure side carrying a number, and
    /// **assembled out of the buffer rather than out of two phis**. That is the
    /// one structural difference and it is worth the sentence: `call_sum`'s
    /// arms each produce a whole enum register, which works because `.None` is
    /// a constant. A `.Err(e)` is not — `e` is a tag *inside* the payload area,
    /// which for a `Tagged` destination is a single opaque blob slot
    /// (`repr::SlotTy::Blob`), and there is no register operation that puts one
    /// integer at a byte offset inside a blob. In memory there is: it is a
    /// store. So both arms write into the buffer the runtime already wrote
    /// `.Ok`'s payload into, and the join loads it once.
    ///
    /// The zeroing of `E`'s payload area on the failure path is §2.1's
    /// restriction made safe rather than merely stated, for the reason
    /// `stencil/rtcall.rs::store_result_tag` gives: the index is a register, so
    /// "the variant it names carries no fields" cannot be checked here, and a
    /// broken entry must produce a value `middle::rc` can walk rather than a
    /// count on whatever the stack held.
    fn call_result(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (r, message): (ir::ResTy, bool),
        entry: &runtime::Entry,
        mut argv: Vec<BasicMetadataValueEnum<'ctx>>,
    ) {
        let b = state.b;
        let (ok_bytes, err_ty) = self.result_shape(r);
        let e = r.enum_ty();
        let (slots, size, align) = self.dest_shape(code, dest);
        let enum_layout = self.reprs.of_enum(self.program, e);
        let ok_at = enum_layout
            .variants
            .get(VariantId::OK)
            .get(FieldId::FIRST)
            .bytes();
        let err_at = enum_layout
            .variants
            .get(VariantId::ERR)
            .get(FieldId::FIRST)
            .bytes();
        let enum_repr = enum_layout.repr.clone();
        let err_layout = self.reprs.of_ty(&err_ty).layout.clone();

        let buf = self.scratch(state, size, align);
        if ok_bytes > 0 {
            let out = b.byte_offset(buf, i64::from(ok_at), "res.ok");
            argv.push(out.into());
        }
        // `E`'s own shape, not a table column (`cli/runtime/lib.rs` §2.1): an
        // enum error is named by an index, an enum error whose last variant
        // carries a `Str` has somewhere to put a message as well, and anything
        // else — `Utf8Error(Int)` — crosses through a second out-pointer whole.
        // Whether this entry *uses* that place is the one column beside it
        // (`Ret::ResMsg`), and it is about the entry rather than about `E`.
        // No entry fails with a value of no bytes. An index names a tagged
        // error by its tag and the payload area from `payload` on, which for a
        // bare tag is empty; an error without a tag crosses whole.
        let err_tag = match err_layout.repr {
            LayoutRepr::Enum {
                repr: EnumRepr::Bare { tag },
                ..
            } => Some((tag, err_layout.size)),
            LayoutRepr::Enum {
                repr: EnumRepr::Tagged { tag, payload, .. },
                ..
            } => Some((tag, payload)),
            _ => None,
        };
        if err_tag.is_none() {
            let out = b.byte_offset(buf, i64::from(err_at), "res.err");
            argv.push(out.into());
        }
        // Only an enum has a message offset.
        let message_at = runtime_native::error_message_offset(&err_layout).filter(|_| message);
        if let Some(at) = message_at {
            let where_ = i64::from(err_at.saturating_add(at));
            let out = b.byte_offset(buf, where_, "res.err.message");
            argv.push(out.into());
            // The half of §2.1's message shape the **caller** owes, paid before
            // the call: the message area is zeroed now, so an entry that
            // answered a classified variant and wrote nothing leaves an empty
            // `Str` there rather than whatever the frame held. On the `.Ok`
            // path the entry's own out-pointer write lands on top of these
            // zeros, because the call happens after this.
            // A `Str` is three words, so the area is too.
            let word = self.ctx.i64_type();
            for off in (at..err_layout.size).step_by(8) {
                let slot = Slot {
                    offset: err_at.saturating_add(off),
                    ty: SlotTy::Scalar(Scalar::I64),
                };
                self.store_slots(
                    b,
                    buf,
                    &[slot],
                    align,
                    &[word.const_zero().as_basic_value_enum()],
                );
            }
        }
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let i32t = self.ctx.i32_type();
        let f = self.declare_rt(
            &entry.symbol(),
            &param_types,
            Some(i32t.as_basic_type_enum()),
        );
        let call = self.call_c(b, f, &argv);
        state.observed.allocates = true;
        state.observed.opaque = true;
        let disc = int(b.answer(call));
        let is_ok = b.icmp(
            IntPredicate::EQ,
            disc,
            i32t.const_int(runtime::BURI_OK as u64, true),
            "res.ok?",
        );
        let good = self.ctx.append_basic_block(state.value, "res.good");
        let bad = self.ctx.append_basic_block(state.value, "res.bad");
        let join = self.ctx.append_basic_block(state.value, "res.done");
        b.cond_br(is_ok, good, bad);

        b.to_end(good);
        self.store_tag(b, buf, &enum_repr, align, VariantId::OK);
        b.br(join);

        b.to_end(bad);
        self.store_tag(b, buf, &enum_repr, align, VariantId::ERR);
        if let Some(tag) = err_tag {
            self.store_variant_index(b, buf, err_at, &err_layout, align, tag, disc, message_at);
        }
        b.br(join);

        b.to_end(join);
        let value = self.adopt(b, buf, &slots, align);
        self.set(state, dest, value);
    }

    /// `.Ok`'s and `.Err`'s variant indices, `.Ok`'s payload size, and `E`, for
    /// a `Result<T, E>` destination.
    ///
    /// The payload's *size* comes from `T` and not from the variant's field
    /// list, because an enum's layout records where a field is and never how
    /// big it is: `Result<(), E>` has a field of no bytes, and whether the C
    /// signature carries an out-pointer turns on exactly that.
    fn result_shape(&mut self, r: ir::ResTy) -> (u32, Ty) {
        let shape = self.program.types.result_shape(r);
        let ok_bytes = self.reprs.of_ty(&shape.t).layout.size;
        (ok_bytes, shape.e)
    }

    /// One constant discriminant, written into a buffer whose payload the
    /// caller has already settled.
    ///
    /// The niche writes nothing for a variant that has a payload, exactly as
    /// [`Unit::sum_arm`] builds one: the payload *is* the discriminant there. A
    /// `Result` never gets a niche — `middle/layout.rs`'s `build_enum` gives one
    /// only to `Option<T>` — so in practice this is the tag store, and the niche
    /// arm is here so the function is about enums rather than about `Result`.
    fn store_tag(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        enum_repr: &EnumRepr,
        align: u32,
        variant: VariantId,
    ) {
        match enum_repr {
            EnumRepr::Bare { tag } | EnumRepr::Tagged { tag, .. } => {
                let slot = Slot {
                    offset: 0,
                    ty: SlotTy::Scalar(*tag),
                };
                let value = match repr::slot_type(self.ctx, slot.ty) {
                    BasicTypeEnum::IntType(t) => t
                        .const_int(variant.index() as u64, false)
                        .as_basic_value_enum(),
                    other => other.const_zero(),
                };
                let payload = payload_at(enum_repr, *tag);
                self.store_discriminant(b, buf, 0, *tag, payload, align, value);
            }
            EnumRepr::Niche { .. } | EnumRepr::PointerNiche { .. } => {
                let offset = match enum_repr {
                    EnumRepr::Niche { null_at, .. } => null_at.bytes(),
                    _ => 0,
                };
                let slot = Slot {
                    offset,
                    ty: SlotTy::Scalar(Scalar::Ptr),
                };
                let zero = self
                    .ctx
                    .ptr_type(inkwell::AddressSpace::default())
                    .const_null();
                self.store_slots(b, buf, &[slot], align, &[zero.as_basic_value_enum()]);
            }
        }
    }

    /// A tag at `buf + at`, and the padding between it and the payload as
    /// zeros, in one store where the payload's offset allows (`store_slots`
    /// says why the padding is written).
    #[allow(clippy::too_many_arguments)]
    fn store_discriminant(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        at: u32,
        tag: Scalar,
        payload: u32,
        align: u32,
        value: BasicValueEnum<'ctx>,
    ) {
        let into = b.byte_offset(buf, i64::from(at), "tag.p");
        let slot = Slot {
            offset: 0,
            ty: SlotTy::Scalar(tag),
        };
        let padding = vec![(tag.size(), payload)];
        self.store_padded(b, into, &[slot], within(align, at), &[value], padding);
    }

    /// An enum at `buf + at`, labelled with a variant index that is a
    /// **register**, and its payload area zeroed.
    ///
    /// [`Unit::store_tag`]'s counterpart for the one place the index is not
    /// known until the call comes back. The zeroing is why the payload area is
    /// walked here rather than left alone; `Unit::call_result`'s comment is the
    /// argument for it.
    #[allow(clippy::too_many_arguments)]
    fn store_variant_index(
        &mut self,
        b: At<'ctx>,
        buf: PointerValue<'ctx>,
        at: u32,
        l: &layout::Layout,
        align: u32,
        (tag, payload): (Scalar, u32),
        index: IntValue<'ctx>,
        message_at: Option<u32>,
    ) {
        let want = int_ty(repr::slot_type(self.ctx, SlotTy::Scalar(tag)));
        let narrowed = self.narrow_int(b, index.as_basic_value_enum(), want);
        self.store_discriminant(b, buf, at, tag, payload, align, narrowed);
        // §2.1's message shape: the entry wrote `E`'s one `Str` at
        // `message_at`, so the zeroing stops in front of it rather than
        // overwriting the sentence the failure came with.
        let until = message_at.unwrap_or(l.size);
        self.zero_bytes(
            b,
            buf,
            at.saturating_add(payload),
            at.saturating_add(until),
            align,
        );
    }

    /// One of the program's functions.
    fn func(&self, idx: FuncIdx) -> &'a ir::Func {
        self.program.funcs.get(idx)
    }

    /// The source type behind an [`ir::Type`], where there is one.
    ///
    /// Only an aggregate has one: `middle::lower` interns a `Ty` exactly when
    /// the type has no register shape (`lower.rs`'s `Types::of`), so a `Char`
    /// and a `U32` are both `ir::Type::I32` and nothing here can tell them
    /// apart, which is why a `derivePrim*` key names its primitive.
    fn type_of(&self, ty: ir::Type) -> Option<Ty> {
        match ty {
            ir::Type::Agg(id) => Some(self.program.type_info(id.id()).ty),
            _ => None,
        }
    }

    fn int_of_width(&self, bits: u32) -> IntType<'ctx> {
        match bits {
            1 => self.ctx.bool_type(),
            8 => self.ctx.i8_type(),
            16 => self.ctx.i16_type(),
            32 => self.ctx.i32_type(),
            128 => self.ctx.i128_type(),
            _ => self.ctx.i64_type(),
        }
    }

    /// An integer the C side returned, at the width the IR wants it.
    ///
    /// Always a truncation or a zero extension and never a sign extension: the
    /// two values that cross this way are a `u8` that is `0` or `1` and an
    /// `Order` tag that is `0`, `1` or `2`, both of which are non-negative by
    /// construction.
    fn narrow_int(
        &self,
        b: At<'ctx>,
        value: BasicValueEnum<'ctx>,
        want: IntType<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        b.trunc(int(value), want, "narrow").into()
    }
}

// ---------------------------------------------------------------------------
// The generated half of the intrinsic surface
// ---------------------------------------------------------------------------

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// `==`, `<` and the rest at a `Str`, which has no comparison instruction.
    ///
    /// `buri_rt_str_equal` is a byte compare with a length test in front and
    /// `buri_rt_str_compare` is a lexicographic one answering `Order`'s own
    /// numbering — `Less = 0`, `Equal = 1`, `Greater = 2`, in declaration order
    /// in `core/order`. Every relational operator is therefore that number
    /// against `Equal`: `<` is `< 1`, `<=` is `<= 1`, `>` is `> 1`. One call
    /// and one comparison, rather than five entry points.
    fn string_binary(
        &mut self,
        state: &mut Function<'ctx>,
        op: ir::BinOp,
        operand: ir::Type,
        lhs: BasicValueEnum<'ctx>,
        rhs: BasicValueEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let b = state.b;
        let slots = repr::ir_slots(&mut self.reprs, self.program, operand);
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = Vec::new();
        for value in [lhs, rhs] {
            for piece in self.pieces(b, &slots, value) {
                argv.push(piece.into());
            }
        }
        let equality = matches!(op, ir::BinOp::Eq | ir::BinOp::Ne);
        let (symbol, width) = if equality {
            ("buri_rt_str_equal", 8)
        } else {
            ("buri_rt_str_compare", 32)
        };
        let ret = self.int_of_width(width);
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt(symbol, &param_types, Some(ret.as_basic_type_enum()));
        let call = self.call_c(b, f, &argv);
        state.observed.opaque = true;
        let answer = int(b.answer(call));
        let (predicate, against) = if equality {
            let p = if matches!(op, ir::BinOp::Eq) {
                IntPredicate::NE
            } else {
                IntPredicate::EQ
            };
            (p, ret.const_zero())
        } else {
            // `Order::Equal` is `1`, so the signed comparison of the tag
            // against it is the operator itself.
            (int_predicate(op, true), ret.const_int(1, false))
        };
        b.icmp(predicate, answer, against, "str.cmp").into()
    }

    /// One primitive as a `Str`, for a template hole (`quoted == false`) or for
    /// `derivePrimShow` (`quoted == true`).
    ///
    /// The two differ in exactly two arms, which is the whole reason they share
    /// a body: `$str` of a `Str` is the string and `$show` of one is
    /// `JSON.stringify`, and `$str` of a `Char` is the character and `$show` of
    /// one is `'c'` (`middle/derives.rs`'s table). Every numeric arm is
    /// identical, and duplicating them would be two places for the float
    /// formatter to be chosen from.
    fn show_prim(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        prim: Prim,
        arg: ir::ValueId,
        quoted: bool,
    ) {
        let value = self.show_prim_value(state, prim, arg, quoted);
        self.set(state, dest, value);
    }

    /// The `Str` register [`Unit::show_prim`] binds to its destination, made
    /// available on its own so a caller with no `ValueId` for it — a checked
    /// conversion rendering the value its `RangeError` names — can place it in
    /// a field instead. `None` for a primitive this backend cannot render, the
    /// gap `show_prim` reports as a refusal.
    fn show_prim_value(
        &mut self,
        state: &mut Function<'ctx>,
        prim: Prim,
        arg: ir::ValueId,
        quoted: bool,
    ) -> BasicValueEnum<'ctx> {
        let b = state.b;
        let value = self.get(state, arg);
        match prim {
            Prim::Str | Prim::Template => {
                if !quoted {
                    // The value itself. Not a copy: a `Str` is three words in a
                    // register and `{ base, ptr, len }` aliased is the same
                    // three words, which is what a `memcpy` of a stack slot
                    // amounts to in a backend that keeps one.
                    return value;
                }
                // `ptr`, `len` and no `base`: the renderer reads the bytes and
                // keeps nothing.
                let [_, ptr, raw] = repr::disassemble_n(b, value);
                let raw = int(raw);
                // **Masked**, unlike every `Arg::Str` argument. `text.rs`'s
                // entries take the stored word and clear bit 63 themselves;
                // `buri_rt_show_str` documents `len` readable bytes and reads
                // exactly that many, so handing it the ASCII flag would ask for
                // a slice of `2^63 + n`. The two conventions are the runtime's,
                // and the call site is where they meet.
                let word = self.ctx.i64_type();
                let len = b.and(raw, word.const_int(STR_LEN_MASK, false), "show.bytes");
                let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![ptr.into(), len.into()];
                self.call_out_str(state, runtime::SHOW_STR, &mut argv)
            }
            // Two literals and a `select`. The debug backend generates a
            // helper; here the two `Str`s are three constants each and LLVM
            // folds the selects into one, so a call would be the more expensive
            // of the two spellings.
            Prim::Bool => {
                let yes = self.str_literal(b, "true");
                let no = self.str_literal(b, "false");
                b.select(int(value), yes, no, "show.bool")
            }
            Prim::Char => {
                let symbol = if quoted {
                    runtime::SHOW_CHAR
                } else {
                    runtime::CHAR_TO_STR
                };
                let mut argv = vec![value.into()];
                self.call_out_str(state, symbol, &mut argv)
            }
            // `buri_rt_show_f32` takes its value widened, as a stencil's call
            // passes it.
            Prim::F32 => {
                let wide = b.fpext(float(value), self.ctx.f64_type(), "show.w");
                let mut argv = vec![wide.into()];
                self.call_out_str(state, runtime::SHOW_F32, &mut argv)
            }
            Prim::F64 => {
                let mut argv = vec![value.into()];
                self.call_out_str(state, runtime::SHOW_F64, &mut argv)
            }
            // A pair of `u64`s, low half first — `buri_rt_i128_divmod`'s shape,
            // for its reason: a 128-bit value is not a scalar leaf, and passing
            // it as one would mean agreeing with the platform ABI about how it
            // is classified.
            Prim::I128 | Prim::U128 => {
                let (lo, hi) = self.halves(b, int(value));
                let symbol = if matches!(prim, Prim::I128) {
                    runtime::SHOW_I128
                } else {
                    runtime::SHOW_U128
                };
                let mut argv = vec![lo.into(), hi.into()];
                self.call_out_str(state, symbol, &mut argv)
            }
            // A `U64` is the one integer whose value does not fit the `i64`
            // [`runtime::SHOW_INT`] takes, and widening cannot help: every bit
            // is already in use. It is rendered as the 128-bit unsigned value
            // whose high half is zero, which `buri_rt_show_u128` already
            // renders — so `U64.maxValue` prints `18446744073709551615` rather
            // than `-1`. The debug backend answers the same digits by a
            // different route: `stencil/rtcall.rs::show_prim` picks the
            // renderer per signedness, so it has an unsigned division to hand
            // and this backend does not.
            Prim::U64 => {
                let word = self.ctx.i64_type();
                let mut argv = vec![int(value).into(), word.const_zero().into()];
                self.call_out_str(state, runtime::SHOW_U128, &mut argv)
            }
            Prim::I8 | Prim::I16 | Prim::I32 | Prim::I64 | Prim::U8 | Prim::U16 | Prim::U32 => {
                let mut argv = vec![self.widened(b, prim, value).into()];
                self.call_out_str(state, runtime::SHOW_INT, &mut argv)
            }
        }
    }

    /// An integer as the `i64` `buri_rt_str_from_int` takes, widened by the
    /// **source's** signedness: `U8` to `I64` is a zero extension and `I8` to
    /// `I64` is a sign extension, and getting that backwards presents as `255`
    /// printing as `-1`.
    fn widened(&self, b: At<'ctx>, prim: Prim, value: BasicValueEnum<'ctx>) -> IntValue<'ctx> {
        let v = int(value);
        let word = self.ctx.i64_type();
        if prim.is_signed() {
            b.sext(v, word, "show.w")
        } else {
            b.zext(v, word, "show.w")
        }
    }

    /// A template's integer hole rendered into digit slot `slot`, a view the
    /// template's joins copy (`ir::Inst::ShowPrim`'s `slot`).
    /// `stencil/rtcall.rs::show_int_in` is the twin.
    fn show_int_in(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        prim: Prim,
        arg: ir::ValueId,
        slot: u8,
    ) {
        let value = self.get(state, arg);
        let wide = self.widened(state.b, prim, value);
        // The first slot's entry takes no slot, so a template of one number
        // passes what `buri_rt_str_from_int` took.
        let shown = if slot == 0 {
            self.call_out_str(state, runtime::SHOW_INT_IN, &mut vec![wide.into()])
        } else {
            let slot = self.ctx.i64_type().const_int(u64::from(slot), false);
            let mut argv = vec![wide.into(), slot.into()];
            self.call_out_str(state, runtime::SHOW_INT_AT, &mut argv)
        };
        self.set(state, dest, shown);
    }

    /// [`Unit::call_out`] fixed to a `Str` result, returning the register
    /// rather than binding it to a `ValueId`. The one caller that needs it —
    /// [`Unit::show_prim_value`] — has a runtime symbol that writes a fresh
    /// `Str` block through a trailing out-pointer and no destination to name.
    fn call_out_str(
        &mut self,
        state: &mut Function<'ctx>,
        symbol: &str,
        argv: &mut Vec<BasicMetadataValueEnum<'ctx>>,
    ) -> BasicValueEnum<'ctx> {
        let b = state.b;
        let (slots, size, align) = {
            let r = self.reprs.of_ty(&self.tables.prim(Prim::Str));
            (r.slots.clone(), r.layout.size, r.layout.align)
        };
        let buf = self.scratch(state, size, align);
        argv.push(buf.into());
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt(symbol, &param_types, None);
        self.call_c(b, f, argv);
        // A fresh block, so the caller allocates and is not `memory(none)` —
        // the same two flags [`Unit::call_out`] sets.
        state.observed.allocates = true;
        state.observed.opaque = true;
        let pieces = self.load_slots(b, buf, &slots, align);
        self.assemble(b, &slots, &pieces)
    }

    /// A 128-bit value as `(lo, hi)`, low half first.
    fn halves(&self, b: At<'ctx>, v: IntValue<'ctx>) -> (IntValue<'ctx>, IntValue<'ctx>) {
        let word = self.ctx.i64_type();
        let lo = b.trunc(v, word, "lo");
        let shifted = b.lshr(v, v.get_type().const_int(64, false), "hi.sh");
        let hi = b.trunc(shifted, word, "hi");
        (lo, hi)
    }

    /// `derivePrimShow.<T>` and `derivePrimHash.<T>`, the two type-directed
    /// leaves `middle::derives` bottoms out at.
    ///
    /// The primitive is in the **key**, not in the IR type of the argument.
    /// `middle::lower`'s `qualified_key` appends it for exactly the reason a
    /// backend needs it: the lowered IR records `I64` for `I64` and `U64`
    /// alike, and `show` of `255` at `U8` is `255` while the same byte at `I8`
    /// is `-1`. So every arm is reachable here, and the unqualified spelling —
    /// which `lower` produces only for a `derivePrim*` at something that is not
    /// a primitive, a bug in `derives.rs` — is deliberately *not* claimed, so
    /// that `missing_intrinsics` names it.
    fn derived(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (name, prim): (Leaf, Prim),
        answer: ir::Answer,
        args: &[ir::ValueId],
    ) -> bool {
        match (name, args, answer) {
            // Quoted: `$show`'s primitive arm, where a `Str` is
            // `JSON.stringify` and a `Char` is `'c'` (`runtime.js:200-210`).
            (Leaf::Show, &[x, ..], _) => self.show_prim(state, dest, prim, x, true),
            (Leaf::Json, &[x, ..], ir::Answer::Inline(Some(e))) => {
                self.json_prim(state, code, dest, e, prim, x);
            }
            (Leaf::Hash, &[acc, x, ..], _) => {
                let acc = self.get(state, acc);
                self.hash_prim(state, code, dest, prim, acc, x);
            }
            _ => return false,
        }
        true
    }

    /// `derivePrimJson.<T>` — one primitive as a `Json`.
    ///
    /// `stencil/emit.rs::json_prim` is the twin, and the two agree because
    /// neither decides anything on its own: [`json_arm`] says which arm a
    /// primitive encodes to, and [`JsonArm::variant`] and [`JsonArm::payload`]
    /// say where that arm sits in `core/json`'s declaration and what its one
    /// field is, which supplies the slots `build_variant` fills. A number
    /// never reaches here: `middle::derives` encodes it as `.Num` of its
    /// `Show` text.
    ///
    /// The `Str` arm carries the one count. `middle::rc`'s contract is that a
    /// runtime intrinsic **borrows** its arguments and returns a fresh count
    /// (`rc.rs`'s header), and this result *keeps* the argument's block — so
    /// the `incref` is the difference between that contract and a double free.
    /// A `Char` needs none: `buri_rt_char_to_str` answers a block of its own.
    fn json_prim(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        e: ir::EnumTy,
        prim: Prim,
        arg: ir::ValueId,
    ) {
        let b = state.b;
        let arm = json_arm(prim).or_ice("a number encodes through `derivePrimShow`");
        let field = self.tables.prim(arm.payload());
        let (slots, size, align) = {
            let r = self.reprs.of_ty(&field);
            (r.slots.clone(), r.layout.size, r.layout.align)
        };
        let pieces = match arm {
            JsonArm::Bool => self.pieces(b, &slots, self.get(state, arg)),
            JsonArm::Str if matches!(prim, Prim::Str | Prim::Template) => {
                self.incref(state, code, arg);
                self.pieces(b, &slots, self.get(state, arg))
            }
            // The `Char` arm, which is the one that builds a value the IR
            // never named: `runtime::CHAR_TO_STR` writes a `Str` through an
            // out-pointer, exactly as `show_prim`'s unquoted `Char` does, and
            // the three words are loaded back at the payload's own slots.
            JsonArm::Str => {
                let buf = self.scratch(state, size, align);
                let value = self.get(state, arg);
                let argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![value.into(), buf.into()];
                let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
                    .iter()
                    .map(|a| metadata_type_of(self.ctx, *a))
                    .collect();
                let f = self.declare_rt(runtime::CHAR_TO_STR, &param_types, None);
                self.call_c(b, f, &argv);
                // The block it writes is fresh, so this caller allocates and is
                // not `memory(none)` — the same two flags `call_out` sets.
                state.observed.allocates = true;
                state.observed.opaque = true;
                self.load_slots(b, buf, &slots, align)
            }
        };
        let value = self.build_variant(b, e, arm.variant(), &[(slots, pieces)], &[]);
        self.set(state, dest, value);
    }

    /// `derivePrimHash.<T>(h, x)`.
    ///
    /// `cli/runtime/hash.rs`'s table, which is `$hashInto`'s shapes: an
    /// integer up to 32 bits or a `Bool` mixes `ToUint32(x)`, a wider integer
    /// mixes each of its fewest 32-bit words, a float mixes as the integer it
    /// holds or else its eight bytes, and a `Char` or a `Str` mixes one **UTF-16
    /// code unit** at a time. The last is the one that cannot be guessed — an
    /// astral scalar is two mixes of its surrogate halves — and is why hashing
    /// is a shared runtime body rather than open-coded here.
    ///
    /// The extension to 32 bits takes the **source's** signedness, because
    /// `ToUint32` of a negative number is its two's-complement pattern: an
    /// `I8` holding `-1` mixes `0xffffffff` and a `U8` holding `255` mixes
    /// `0xff`, and the two are the same byte.
    fn hash_prim(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        prim: Prim,
        acc: BasicValueEnum<'ctx>,
        arg: ir::ValueId,
    ) {
        let b = state.b;
        let value = self.get(state, arg);
        let word = self.ctx.i64_type();
        let i32t = self.ctx.i32_type();
        let f64t = self.ctx.f64_type();
        let (symbol, tail): (&str, Vec<BasicMetadataValueEnum<'ctx>>) = match prim {
            Prim::Str | Prim::Template => {
                let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(arg));
                // `base`, `ptr`, `len` — the whole `Str`, because `hash.rs`
                // takes the block even though it keeps nothing.
                (
                    runtime::HASH_STR,
                    self.pieces(b, &slots, value)
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                )
            }
            Prim::Char => (runtime::HASH_CHAR, vec![value.into()]),
            Prim::F32 => {
                // Promoted, not reinterpreted: on JavaScript there is one
                // number type, so `1.5f32` and `1.5f64` must hash alike.
                let wide = b.fpext(float(value), f64t, "hash.w");
                (runtime::HASH_F64, vec![wide.into()])
            }
            Prim::F64 => (runtime::HASH_F64, vec![value.into()]),
            // Wider than 32 bits, every word goes across, so every bit is mixed.
            Prim::I64 | Prim::U64 => {
                let out = self.hash_word(b, int(acc), int(value), prim == Prim::I64);
                self.set(state, dest, out.into());
                return;
            }
            Prim::I128 | Prim::U128 => {
                let (lo, hi) = self.halves(b, int(value));
                let symbol = if prim == Prim::I128 {
                    runtime::HASH_I128
                } else {
                    runtime::HASH_U128
                };
                (symbol, vec![lo.into(), hi.into()])
            }
            Prim::Bool | Prim::I8 | Prim::I16 | Prim::I32 | Prim::U8 | Prim::U16 | Prim::U32 => {
                let v = int(value);
                let narrowed = if v.get_type().get_bit_width() == 32 {
                    v
                } else if prim.is_signed() {
                    b.sext(v, i32t, "hash.s")
                } else {
                    b.zext(v, i32t, "hash.z")
                };
                let out = self.mix(b, int(acc), narrowed);
                self.set(state, dest, out.into());
                return;
            }
        };
        let mut argv: Vec<BasicMetadataValueEnum<'ctx>> = vec![acc.into()];
        argv.extend(tail);
        let param_types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let f = self.declare_rt(symbol, &param_types, Some(word.as_basic_type_enum()));
        let call = self.call_c(b, f, &argv);
        let out = b.answer(call);
        self.set(state, dest, out);
    }

    /// `buri_rt_mix(h, x)`, open-coded: one FNV-1a step on `h`'s low 32 bits,
    /// zero-extended back to the `U64` a hash is.
    fn mix(&self, b: At<'ctx>, h: IntValue<'ctx>, x: IntValue<'ctx>) -> IntValue<'ctx> {
        let i32t = self.ctx.i32_type();
        let low = b.trunc(h, i32t, "mix.h");
        let mixed = b.xor(low, x, "mix.x");
        let prime = i32t.const_int(u64::from(runtime::HASH_PRIME), false);
        let product = b.mul(mixed, prime, "mix.m");
        b.zext(product, self.ctx.i64_type(), "mix")
    }

    /// `buri_rt_hash_i64` or `buri_rt_hash_u64`, open-coded and branch-free:
    /// the value's fewest 32-bit words, low first, as `cli/runtime/hash.rs`
    /// mixes them.
    ///
    /// - An `I64` mixes its low word, and its high word too unless the low
    ///   word sign-extends to the whole value.
    /// - A `U64` mixes its low word, its high word unless the value is below
    ///   2^31, and a word of zeros too when the high word's top bit is set.
    fn hash_word(
        &self,
        b: At<'ctx>,
        h: IntValue<'ctx>,
        x: IntValue<'ctx>,
        signed: bool,
    ) -> IntValue<'ctx> {
        let (i32t, word) = (self.ctx.i32_type(), self.ctx.i64_type());
        let lo = b.trunc(x, i32t, "hash.lo");
        let hi = b.trunc(
            b.lshr(x, word.const_int(32, false), "hash.sh"),
            i32t,
            "hash.hi",
        );
        let one = self.mix(b, h, lo);
        let two = self.mix(b, one, hi);
        if signed {
            let narrow = b.sext(lo, word, "hash.back");
            let fits = b.icmp(IntPredicate::EQ, narrow, x, "hash.fits");
            int(b.select(fits, one, two, "hash"))
        } else {
            let limit = word.const_int(1 << 31, false);
            let fits = b.icmp(IntPredicate::ULT, x, limit, "hash.fits");
            let high = b.icmp(IntPredicate::SLT, x, word.const_zero(), "hash.top");
            let three = self.mix(b, two, i32t.const_zero());
            let wide = int(b.select(high, three, two, "hash.wide"));
            int(b.select(fits, one, wide, "hash"))
        }
    }

    /// The handful of `str.*` and `list.*` entries that are a load or a copy.
    ///
    /// Each is here because calling a runtime function for it would be a call
    /// to fetch a word this backend already has the address of, or an
    /// allocation and two `memcpy`s wrapped in a `ccc` call. Answers `false`
    /// for a key it does not claim, so the caller falls through to the table.
    /// `core/alloc`'s `copyOut(value)`: the value, and then every counted
    /// block inside it, copied.
    ///
    /// The generic intrinsic's erasure is repaired here rather than in the
    /// runtime: the key carries no type argument, and the *call site* is where
    /// the instantiation is known, so this is where the per-type copy glue is
    /// asked for (`middle/monomorphize.rs`'s `GENERIC_INTRINSICS`).
    ///
    /// A type with nothing counted in it — an `Int`, a `Point { x, y }` — is
    /// copied by the move that is already there, and answers `true` with no
    /// call emitted at all.
    fn copy_out(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        args: &[ir::ValueId],
    ) -> bool {
        match args {
            &[arg] => self.copy_out_of(state, code, dest, arg),
            _ => false,
        }
    }

    fn copy_out_of(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        arg: ir::ValueId,
    ) -> bool {
        let value = self.get(state, arg);
        let counted = self
            .type_of(code.ty_of(arg))
            .filter(|t| self.reprs.counted_type(t));
        let Some(ty) = counted else {
            self.set(state, dest, value);
            return true;
        };
        // The walk writes its replacements back where it found the pointers,
        // so the value is spilled to an `alloca` first and read back after.
        // Every load out of it is in the same block as the call that filled
        // it, so SROA puts the pair back in registers wherever the glue did
        // not escape the buffer — `Unit::scratch`'s own case.
        //
        // Held in memory, the value is copied into the buffer first, because
        // the glue writes and the source is shared.
        let b = state.b;
        let (slots, size, align) = self.dest_shape(code, dest);
        let buf = self.scratch(state, size, align);
        self.store_value(b, buf, &slots, align, value);
        let f = self.made_glue(Op::Copy, GlueKind::Value, &ty);
        self.call_c(b, f, &[buf.into()]);
        state.observed.allocates = true;
        let out = self.adopt(b, buf, &slots, align);
        self.set(state, dest, out);
        true
    }

    /// `str.show`, `character.equal`, `bool.compare` and their siblings: the
    /// same three operations `Unit::numeric` emits, at the three primitives
    /// whose defining module is not `core/number` and whose keys are therefore
    /// two segments rather than three.
    fn leaf(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        prim: Prim,
        op: &str,
        args: &[ir::ValueId],
    ) -> bool {
        let b = state.b;
        match (op, args) {
            ("show", &[x, ..]) => {
                self.show_prim(state, dest, prim, x, false);
                true
            }
            ("hash", &[x, ..]) => {
                let seed = self.ctx.i64_type().const_int(runtime::HASH_SEED, false);
                self.hash_prim(state, code, dest, prim, seed.into(), x);
                true
            }
            ("equal", &[x, y, ..]) => {
                let (l, r) = (self.get(state, x), self.get(state, y));
                let out = self.binary(state, ir::BinOp::Eq, prim, code.ty_of(x), l, r);
                self.set(state, dest, out);
                true
            }
            (_, &[x, y, ..]) => {
                let (l, r) = (self.get(state, x), self.get(state, y));
                let want = repr::ir_type(self.ctx, &mut self.reprs, self.program, code.ty_of(dest));
                let out = self.order(b, l, r, false, int_ty(want));
                self.set(state, dest, out);
                true
            }
            _ => false,
        }
    }

    fn open_coded(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        key: &str,
        args: &[ir::ValueId],
    ) -> bool {
        let b = state.b;
        match (key, args) {
            // `character.toU32()` is the identity: both sides are an `i32`. So
            // is a `charOf`, the other way.
            (k, &[x, ..]) if k == "character.toU32" || char_of(k) => {
                let value = self.get(state, x);
                self.set(state, dest, value);
                true
            }
            // `list.length()` is the element count, exactly, and always O(1).
            ("list.length", &[a, ..]) => {
                let value = self.get(state, a);
                let [_, len] = repr::disassemble_n(b, value);
                self.set(state, dest, len);
                true
            }
            // `str.length()` is the number of Unicode *scalars*. Bit 63 of
            // the stored length answers what that costs: set means every byte
            // is below 0x80, so the count is the byte count and this is a
            // mask; clear means the runtime counts continuation bytes.
            ("str.length", &[a, ..]) => self.str_len(state, dest, a),
            // `str.utf8Length()` is the byte length: the stored length word
            // with the ASCII flag masked off.
            ("str.utf8Length", &[a, ..]) => {
                let value = self.get(state, a);
                let [_, _, raw] = repr::disassemble_n(b, value);
                let word = self.ctx.i64_type();
                let bytes = b.and(int(raw), word.const_int(STR_LEN_MASK, false), "str.utf8len");
                self.set(state, dest, bytes.into());
                true
            }
            // `str.format(ctx, template)` is the identity: a `Template` *is* a
            // `Str`, and `middle::lower` has already turned the holes
            // into a `str.concat` chain. The context is zero-sized and has
            // already been dropped from the argument list.
            //
            // The identity on the *bytes*, not on the count. `middle/rc.rs`'s
            // stated convention is that an intrinsic borrows its arguments and
            // returns a fresh count, and copying three words produces a second
            // name for one block rather than a second reference to it — so the
            // count is taken here. Without it the argument and the result are
            // one block with one count and two owners, and the second drop is
            // a double free.
            ("str.format", &[.., src]) => {
                let value = self.get(state, src);
                self.set(state, dest, value);
                self.incref(state, code, src);
                true
            }
            ("str.concat", _) => self.concat(state, code, dest, args, &[]),
            // A template's first join, with the parts still to come after it.
            ("str.concatRoom", &[l, r, ref rest @ ..]) => {
                self.concat(state, code, dest, &[l, r], rest)
            }
            // The two parts of `platform/effect/testing` that are instructions
            // rather than calls. Every other double is stateful — a captured
            // stdout, an in-memory filesystem — and its state lives on the test
            // runner's side, which is why those are rows in the runtime table.
            //
            // `alloc()` is a fresh `TestAllocator(handle)`, and the handle names an
            // arena the runner reclaims. Natively there is no runner and one
            // allocator, so the handle names nothing and zero is as good a name
            // as any.
            ("host_testing.alloc", _) => {
                let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
                let zero = self.ctx.i64_type().const_zero();
                let values = [zero.into()];
                let value = self.assemble(b, &slots, &values);
                self.set(state, dest, value);
                true
            }
            // The identity on the byte count, which is exactly what
            // `buri_rt_host_allocator_allocate` is: the charge is a
            // function of the *types*, computed by `middle::layout`, so
            // `allocate` returns what it was asked for and the accounting is the
            // caller's.
            ("host_testing.TestAllocator.allocate", &[_, bytes, ..]) => {
                let value = self.get(state, bytes);
                self.set(state, dest, value);
                true
            }
            // `core/testing/assert`'s three bodies. On JavaScript they are the
            // *runner*'s — `$testing_assert_report` throws and `buri test`
            // catches it (`runtime.js:1728`) — and a compiled test binary has no
            // runner, so a failure ends the process. That difference is stated
            // in `cli/runtime/abort.rs`: one process runs every `test` block in
            // order and the first failure is the last thing it does.
            //
            // The two `Shown` keys are `middle::derives`'s substitution for the
            // descriptor a native artifact never receives: both values arrive
            // already rendered by the `Show` generated at their type, so one
            // `commands/test.rs::report_failure` states the failure format for
            // every backend. `stencil/rtcall.rs` lowers the same two keys to
            // the same two entries.
            ("testing_assert.reportShown", &[kind, actual, expected, ..]) => {
                // No `unreachable` and no fresh block: this sits in the else of
                // an `if` the derive pass generated, and the block it is in is
                // the one the merge's phi names as a predecessor. Ending it
                // here would leave the branch to the merge in a block the phi
                // has no entry for, which is IR the verifier rejects. The call
                // is marked `noreturn`, which is the whole of what LLVM needs
                // to know.
                self.abort_strs_continuing(
                    state,
                    &[kind, actual, expected],
                    runtime::TEST_FAIL_COMPARED,
                );
                // `report` answers `()`, and the branch this is the else of
                // merges into a block whose parameter is that `()`. An
                // unbound destination is an edge the phi has no entry for,
                // which the verifier reads before it learns the edge is dead.
                let want = repr::ir_type(self.ctx, &mut self.reprs, self.program, code.ty_of(dest));
                self.set(state, dest, want.const_zero());
                true
            }
            ("testing_assert.failExpectedShown", &[kind, shown, ..]) => {
                self.abort_strs(state, &[kind, shown], runtime::TEST_FAIL_EXPECTED);
                self.after_abort(state);
                self.bind_unreached(state, code, dest);
                true
            }
            // Reached where the derive pass declined to generate a `Show` at
            // the type — an opaque one — so there is nothing to render with and
            // the kind is what makes the failure attributable.
            ("testing_assert.report", &[passed, kind, ..]) => {
                let cond = int(self.get(state, passed));
                let ok = self.ctx.append_basic_block(state.value, "assert.ok");
                let bad = self.ctx.append_basic_block(state.value, "assert.bad");
                b.cond_br(cond, ok, bad);
                b.to_end(bad);
                self.abort_assert(state, kind);
                b.to_end(ok);
                true
            }
            ("testing_assert.failWith", &[message, ..]) => {
                self.abort_str(state, message, runtime::ABORT);
                self.after_abort(state);
                true
            }
            // `failExpected<T, R>(kind, got): R` answers the bottom type. The
            // call above it does not return, so the destination is bound in a
            // block nothing reaches — but it is bound, because the IR that
            // follows names it and LLVM's verifier reads that IR before it
            // learns the block is dead.
            ("testing_assert.failExpected", &[kind, ..]) => {
                self.abort_assert(state, kind);
                self.after_abort(state);
                self.bind_unreached(state, code, dest);
                true
            }
            // `list.empty()` is `Inst::MakeArray` with no elements, and it goes
            // to the same place: the null descriptor, which allocates nothing.
            ("list.empty", _) => {
                let value = self.empty_list(b, code.ty_of(dest));
                self.set(state, dest, value);
                true
            }
            _ => false,
        }
    }

    /// `str.length`, with the ASCII flag's fast path.
    fn str_len(&mut self, state: &mut Function<'ctx>, dest: ir::ValueId, a: ir::ValueId) -> bool {
        let b = state.b;
        let value = self.get(state, a);
        let [_, ptr, raw] = repr::disassemble_n(b, value);
        let raw = int(raw);
        let word = self.ctx.i64_type();
        let bytes = b.and(raw, word.const_int(STR_LEN_MASK, false), "str.bytes");
        let flag = b.and(raw, word.const_int(STR_ASCII_FLAG, false), "str.ascii");
        let is_ascii = b.icmp(IntPredicate::NE, flag, word.const_zero(), "str.isascii");
        let fast = b.block();
        let slow = self.ctx.append_basic_block(state.value, "len.scan");
        let join = self.ctx.append_basic_block(state.value, "len.done");
        b.cond_br(is_ascii, join, slow);

        b.to_end(slow);
        let f = self.declare_rt(
            runtime::STR_SCALAR_LEN,
            &[self.ptr_ty().into(), word.into()],
            Some(word.as_basic_type_enum()),
        );
        let call = self.call_c(b, f, &[ptr.into(), bytes.into()]);
        let scanned = b.answer(call);
        let slow_end = b.block();
        b.br(join);

        b.to_end(join);
        let phi = b.phi(word, "str.length");
        phi.add_incoming(&[
            (&bytes as &dyn BasicValue<'ctx>, fast),
            (&scanned as &dyn BasicValue<'ctx>, slow_end),
        ]);
        self.set(state, dest, phi.as_basic_value());
        true
    }

    /// `core/bits`, open-coded: one instruction behind a range check.
    ///
    /// Every one of the fourteen is a machine operation, and the interesting
    /// part is the operand widths, which are not the same as the *declared*
    /// ones. `bits.shiftRight(x: Int, n)` is a **logical** right shift — `runtime.js`
    /// reinterprets the pattern as unsigned, shifts, and narrows back — while
    /// `bits.shiftRightArithmetic` is the arithmetic one; that they differ is the whole reason
    /// `core/bits` names both. The `U8`, `U32` and `U64` families operate at
    /// their own width, and the shift count is an `Int` at every one of them, so
    /// it is truncated after the range check rather than before.
    ///
    /// The range check aborts (`runtime.js:925`) rather than masking. Masking is
    /// what the hardware does and it is *not* what the language says, and a
    /// shift by 64 that silently answered `x` would make the two backends
    /// disagree.
    fn bits(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        op: &str,
        args: &[ir::ValueId],
    ) -> bool {
        let b = state.b;
        let (x, count) = match args {
            &[x] => (x, None),
            &[x, n, ..] => (x, Some(n)),
            [] => return false,
        };
        let x = int(self.get(state, x));
        // `llvm.ctpop`, `llvm.ctlz` and `llvm.cttz` answer at the operand's own
        // width, which here is `Int`'s, so nothing is converted. `false` for
        // the zero-is-poison flag: `$bits_leadingZeros(0)` is `64` and
        // `$bits_trailingZeros(0)` is `64`, so zero has an answer.
        let zero_defined = self.ctx.bool_type().const_zero().into();
        let known = build::known();
        let counted = match op {
            "popCount" | "popCountU64" => Some((known.ctpop, vec![x.into()])),
            "leadingZeros" | "leadingZerosU64" => Some((known.ctlz, vec![x.into(), zero_defined])),
            "trailingZeros" | "trailingZerosU64" => {
                Some((known.cttz, vec![x.into(), zero_defined]))
            }
            // `llvm.bswap` answers at the operand's own width, which is the
            // key's: `byteSwapU32` reverses four bytes and `byteSwapU64` eight.
            "byteSwapU32" | "byteSwapU64" => Some((known.bswap, vec![x.into()])),
            _ => None,
        };
        if let Some((id, argv)) = counted {
            let ty = x.get_type().as_basic_type_enum();
            let v = self.llvm_intrinsic(b, id, [ty], &argv);
            self.set(state, dest, v);
            return true;
        }
        let n = match count {
            Some(n) => int(self.get(state, n)),
            None => return false,
        };
        let bits = match op {
            "shiftLeftU8" | "shiftRightU8" | "rotateLeftU8" | "rotateRightU8" => 8,
            "shiftLeftU32" | "shiftRightU32" | "rotateLeftU32" | "rotateRightU32" => 32,
            _ => 64,
        };
        // A rotate takes its count modulo the width, so only a shift is
        // checked.
        if !op.starts_with("rotate") {
            self.shift_guard(state, n, bits);
        }
        let want = x.get_type();
        let count = b.trunc(n, want, "sh.n");
        let value = match op {
            "shiftLeft" | "shiftLeftU8" | "shiftLeftU32" | "shiftLeftU64" => b.shl(x, count, "sh"),
            // Logical, at every width: `shiftRight` reinterprets as unsigned and the
            // `U*` families are unsigned already.
            "shiftRight" | "shiftRightU8" | "shiftRightU32" | "shiftRightU64" => {
                b.lshr(x, count, "sh")
            }
            "shiftRightArithmetic" => b.ashr(x, count, "sar"),
            // `llvm.fshl(x, x, n)` *is* a rotate, and it reads its count
            // modulo the width — unlike `(x << n) | (x >> (w - n))`, whose
            // second shift is poison at `n == 0`. The truncated count keeps
            // the low bits, so a negative one turns the other way.
            "rotateLeft" | "rotateRight" | "rotateLeftU8" | "rotateRightU8" | "rotateLeftU32"
            | "rotateRightU32" | "rotateLeftU64" | "rotateRightU64" => {
                let id = if op.starts_with("rotateLeft") {
                    known.fshl
                } else {
                    known.fshr
                };
                let ty = want.as_basic_type_enum();
                let v = self.llvm_intrinsic(b, id, [ty], &[x.into(), x.into(), count.into()]);
                self.set(state, dest, v);
                return true;
            }
            _ => return false,
        };
        self.set(state, dest, value.into());
        true
    }

    /// `0 <= n < bits`, or `buri_rt_abort_shift`.
    fn shift_guard(&mut self, state: &mut Function<'ctx>, n: IntValue<'ctx>, bits: u64) {
        let b = state.b;
        let t = n.get_type();
        let below = b.icmp(IntPredicate::SLT, n, t.const_zero(), "sh.lo");
        let above = b.icmp(IntPredicate::SGE, n, t.const_int(bits, false), "sh.hi");
        let bad = b.or(below, above, "sh.bad");
        let abort = self.ctx.append_basic_block(state.value, "sh.abort");
        let ok = self.ctx.append_basic_block(state.value, "sh.ok");
        b.cond_br(bad, abort, ok);
        b.to_end(abort);
        let f = self.rt_abort_named(runtime::ABORT_SHIFT);
        self.call_noreturn(b, f, &[]);
        b.unreachable();
        state.observed.aborts = true;
        b.to_end(ok);
    }

    /// A call of one LLVM intrinsic at its overload types.
    fn llvm_intrinsic<const N: usize>(
        &mut self,
        b: At<'ctx>,
        id: build::Intrinsic,
        overloads: [BasicTypeEnum<'ctx>; N],
        args: &[BasicMetadataValueEnum<'ctx>],
    ) -> BasicValueEnum<'ctx> {
        b.intrinsic(&self.module, id, overloads, args, "int")
    }

    /// `memmove(dst, src, n)`, with up to `most` bytes copied in line. Past
    /// 16 bytes, `most` being 32, 64 or 128, the copy is 2, 4 or 8 chunks of
    /// 16 bytes, half from the start and half ending at the last byte. Up to
    /// 16 it is two loads of 8 or 4 bytes that may overlap, the second ending
    /// at the last byte, or the first, middle and last byte. Every load comes
    /// before any store, so the ranges may overlap as a `memmove`'s may. The
    /// bytes a join adds, or a splice shifts in a short list, are usually
    /// that few, and libc's call costs more than they do.
    fn move_bytes(
        &mut self,
        state: &mut Function<'ctx>,
        dst: PointerValue<'ctx>,
        src: PointerValue<'ctx>,
        n: IntValue<'ctx>,
        most: u64,
    ) {
        let b = state.b;
        let word = self.ctx.i64_type();
        let k = |v: u64| word.const_int(v, false);
        let done = self.ctx.append_basic_block(state.value, "move.done");
        let call = self.ctx.append_basic_block(state.value, "move.call");
        let small = self.ctx.append_basic_block(state.value, "move.small");
        let big = b.icmp(IntPredicate::UGT, n, k(most), "move.big");
        b.cond_br(big, call, small);
        b.to_end(call);
        b.memmove(dst, Align::of(1), src, Align::of(1), n);
        b.br(done);
        b.to_end(small);
        // From the most chunks down: `n` above half a tier's bytes takes
        // that tier.
        let chunk = word.vec_type(2);
        let mut tier = most;
        while tier > 16 {
            let here = self.ctx.append_basic_block(state.value, "move.chunks");
            let next = self.ctx.append_basic_block(state.value, "move.fewer");
            let fits = b.icmp(IntPredicate::UGT, n, k(tier / 2), "move.fits");
            b.cond_br(fits, here, next);
            b.to_end(here);
            // Each half's chunks: from the start, and back from the end.
            let span = tier / 2;
            let ats: Vec<IntValue<'ctx>> = (0..span)
                .step_by(16)
                .map(k)
                .chain(
                    (16..=span)
                        .step_by(16)
                        .map(|back| b.sub(n, k(back), "move.tail")),
                )
                .collect();
            let reads: Vec<_> = ats
                .iter()
                .map(|&at| b.load(chunk, b.offset(src, at, "move.src"), Align::of(1), "move.v"))
                .collect();
            for (at, v) in ats.into_iter().zip(reads) {
                b.store(b.offset(dst, at, "move.dst"), v, Align::of(1));
            }
            b.br(done);
            b.to_end(next);
            tier /= 2;
        }
        // 8 to 16 bytes in two words, 4 to 7 in two halves, and 1 to 3 as
        // the first, middle and last bytes.
        let types = [self.ctx.i64_type(), self.ctx.i32_type(), self.ctx.i8_type()];
        for (ty, least) in types.into_iter().zip([8, 4, 1]) {
            let here = self.ctx.append_basic_block(state.value, "move.here");
            let next = self.ctx.append_basic_block(state.value, "move.next");
            let fits = b.icmp(IntPredicate::UGE, n, k(least), "move.fits");
            b.cond_br(fits, here, next);
            b.to_end(here);
            let second = if least == 1 {
                b.lshr(n, k(1), "move.mid")
            } else {
                b.sub(n, k(least), "move.tail")
            };
            let reads = [k(0), second].map(|at| {
                let v = b.load_int(ty, b.offset(src, at, "move.src"), Align::of(1), "move.v");
                (at, v)
            });
            let last = (least == 1).then(|| {
                let at = b.sub(n, k(1), "move.last");
                let v = b.load_int(ty, b.offset(src, at, "move.src"), Align::of(1), "move.v");
                (at, v)
            });
            for (at, v) in reads.into_iter().chain(last) {
                b.store(b.offset(dst, at, "move.dst"), v, Align::of(1));
            }
            b.br(done);
            b.to_end(next);
        }
        // Nothing to copy.
        b.br(done);
        b.to_end(done);
    }

    /// `str.concat`, growing a uniquely held left operand in place.
    ///
    /// Generated rather than called: the sequence is short enough that a `ccc`
    /// call would cost more than it saves.
    ///
    /// The ASCII flag is the **conjunction** of the two operands': a
    /// concatenation is all-ASCII exactly when both halves are, and the bit is
    /// a single one so an `and` of the two raw lengths carries it.
    ///
    /// # The three paths
    ///
    /// The same three `cli/runtime/text.rs`'s `buri_rt_str_concat` takes for the
    /// copy-and-patch backend, which calls rather than open-codes them. Its
    /// comment is the argument for why the first one is unobservable — a count
    /// of one
    /// means one live `Str` value, every alias of it carries the same `ptr` and
    /// `len`, and the write here starts at `ptr + len`:
    ///
    ///  1. **In place** — the left operand's block is uniquely owned and has
    ///     the room. Nothing is allocated and nothing is copied but the right
    ///     operand's bytes; the result is the same `base` and `ptr` with a
    ///     longer length, and keeps the count the caller handed over.
    ///  2. **Grown** — uniquely owned but out of room: a call to
    ///     `buri_rt_str_concat_grown`, which doubles the block, in place where
    ///     it is a mapping with room, so the next step of a chain takes path 1.
    ///  3. **Exact** — shared, immortal or a literal: exactly `n` bytes, which
    ///     is what this emitted unconditionally before.
    ///
    /// The left operand is **taken** (`middle::rc`'s `TAKEN_NATIVELY`), so
    /// paths 2 and 3 release it once its bytes are copied out.
    ///
    /// A `memmove` on path 1 rather than a `memcpy`: where the right operand is
    /// a second view into the same block the two ranges can touch, and the
    /// weaker instruction removes the case from the argument rather than
    /// adding a test to it.
    ///
    /// `str.concatRoom` is a template's first join, and `rest` the parts the
    /// template joins after it: paths 2 and 3 then allocate exactly both
    /// lengths plus all of theirs, so the later joins take path 1. The same
    /// rule as `cli/runtime/text.rs`'s `buri_rt_str_concat_room`, so both
    /// backends allocate the same blocks.
    fn concat(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        args: &[ir::ValueId],
        rest: &[ir::ValueId],
    ) -> bool {
        // Two shapes reach this key: `str.concat(self, ctx, other)` from a
        // method call, and `str.concat(a, b)` from `lower::template`, which
        // never had a context. Both flatten to the same six words, so the
        // flattening is the check.
        //
        // A context contributes nothing, whatever it weighs — the same rule
        // `entry_args` applies to `Arg::Dropped`, and for the same reason.
        // `str.concat` has no [`runtime::ENTRIES`] row, so which argument it is
        // comes from the **declaration**: `Str.concat<C: Allocator>(self, ctx:
        // C, other: Str)` is three arguments and the middle one is the context.
        //
        // By position rather than by type. This asked `Ty::Ctx` once, which is
        // the same question only while every `C: Allocator` is instantiated at
        // a `context { … }` record — and `C` is an ordinary type parameter with
        // an ordinary bound (SPEC 10.1), so a value that merely *implements*
        // `Allocator` satisfies it. `platform/effect/testing`'s `alloc()` is
        // `struct TestAllocator(I64)` and carries a handle; one of those in this
        // position spread to a leaf and `pieces` was read off by one from there
        // on.
        let b = state.b;
        let (l, r) = match args {
            &[l, _, r] | &[l, r] => (l, r),
            _ => return false,
        };
        // Two `Str`s, three words each.
        let value = self.get(state, l);
        let [a_base, a_ptr, a_raw] = repr::disassemble_n(b, value);
        let value = self.get(state, r);
        let [_, b_ptr, b_raw] = repr::disassemble_n(b, value);
        let a_base = ptr(a_base);
        let a_ptr = ptr(a_ptr);
        let a_raw = int(a_raw);
        let b_ptr = ptr(b_ptr);
        let b_raw = int(b_raw);
        let word = self.ctx.i64_type();
        let mask = word.const_int(STR_LEN_MASK, false);
        let a_len = b.and(a_raw, mask, "cat.alen");
        let b_len = b.and(b_raw, mask, "cat.blen");
        let total = b.nuw_add(a_len, b_len, "cat.len");

        let probe = self.ctx.append_basic_block(state.value, "cat.probe");
        let check = self.ctx.append_basic_block(state.value, "cat.check");
        let inplace = self.ctx.append_basic_block(state.value, "cat.inplace");
        let fresh = self.ctx.append_basic_block(state.value, "cat.fresh");
        let join = self.ctx.append_basic_block(state.value, "cat.join");

        // The header load stays behind the null test: a literal and a static
        // have no base, and `base == 0` is how a `Str` says so.
        let entry = b.block();
        let no_base = b.is_null(a_base, "cat.nobase");
        b.cond_br(no_base, check, probe);

        b.to_end(probe);
        let rc_at = b.byte_offset(a_base, i64::from(HEADER_RC_OFFSET), "cat.rcp");
        let cap_at = b.byte_offset(a_base, i64::from(HEADER_CAP_OFFSET), "cat.capp");
        let rc = b.load_int(word, rc_at, Align::of(8), "cat.rc");
        // The reserved multi-threaded bit lives in the top of the same word
        // (`layout::CAP_SHARED_FLAG`), and this is a room-for-the-result test:
        // an unmasked read would report the whole address space as headroom and
        // write past the block.
        let cap_raw = b.load_int(word, cap_at, Align::of(8), "cat.cap.raw");
        let cap = b.and(cap_raw, word.const_int(CAP_MASK, false), "cat.cap");
        // `IMMORTAL` is `u64::MAX`, so a literal or an interned constant fails
        // this test by construction and never reaches either fast path.
        let is_one = b.icmp(IntPredicate::EQ, rc, word.const_int(1, false), "cat.one");
        // === G3 begin: a marked block is never unique =======================
        // `buri_rt_unique_cap`'s second half, open-coded here for the same
        // reason the first half is: this is the only uniqueness probe either
        // backend does not route through that function. A block another
        // thread may reach fails the test whatever its count says, because
        // `rc == 1` read off a *borrowed* reference is a number every thread
        // reads at once — see `buri_rt_unique_cap`'s doc.
        //
        // It costs an `and`, a compare and an `and`, on the word the room test
        // above had already loaded, in **every** program: whether a block is
        // marked is a run-time fact, so the probe asks at run time. A program
        // that can fan out ORs `buri_rt_shared_mask` in first, as the count's
        // fork does, so a block made before sharing began is refused after it.
        // A few instructions on a probe that already branches twice and calls
        // `memmove` is not where this operation's time goes.
        let marked = match self.shared_mask(b, "cat") {
            Some(mask) => b.or(cap_raw, mask, "cat.marked"),
            None => cap_raw,
        };
        let unmarked = b.icmp(
            IntPredicate::EQ,
            b.and(marked, word.const_int(CAP_SHARED_FLAG, false), "cat.mark"),
            word.const_zero(),
            "cat.unmarked",
        );
        let is_one = b.and(is_one, unmarked, "cat.sole");
        // === G3 end =========================================================
        b.br(check);

        b.to_end(check);
        let bool_ty = self.ctx.bool_type();
        let unique = b.phi(bool_ty, "cat.uniq");
        unique.add_incoming(&[(&bool_ty.const_zero(), entry), (&is_one, probe)]);
        let unique = unique.as_basic_value().into_int_value();
        let room = b.phi(word, "cat.room");
        room.add_incoming(&[(&word.const_zero(), entry), (&cap, probe)]);
        let room = room.as_basic_value().into_int_value();
        // What has to fit is the offset of the view inside the block plus the
        // whole result, because a `Str` may start in the middle of one.
        let a_at = b.ptr_to_int(a_ptr, word, "cat.at");
        let base_at = b.ptr_to_int(a_base, word, "cat.base");
        let offset = b.sub(a_at, base_at, "cat.off");
        let end = b.add(offset, total, "cat.end");
        let fits = b.icmp(IntPredicate::ULE, end, room, "cat.fits");
        let take = b.and(unique, fits, "cat.take");
        b.cond_br(take, inplace, fresh);

        b.to_end(inplace);
        // The branch above established that `offset + a_len + b_len` is
        // within the block's capacity.
        let at = b.offset(a_ptr, a_len, "cat.end");
        // The write can land on bytes a longer, dead view of this block was
        // indexed over, so the runtime drops any index of the block first
        // (`cli/runtime/scalars.rs`). `buri_rt_str_concat`, which the
        // copy-and-patch backend calls instead, does the same. Until the
        // runtime has kept an index there is none to drop, so the call waits
        // on the flag the runtime's own test reads first.
        if self.has_scalar_index {
            let byte = self.ctx.i8_type();
            let indexed = match self.module.get_global(runtime::STR_INDEXED) {
                Some(g) => g,
                None => {
                    let g = self.module.add_global(byte, None, runtime::STR_INDEXED);
                    g.set_linkage(Linkage::External);
                    g
                }
            };
            let flag = b.load_monotonic(byte, indexed.as_pointer_value(), Align::of(1), "cat.ix");
            let set = b.icmp(IntPredicate::NE, flag, byte.const_zero(), "cat.isix");
            let forget = self.ctx.append_basic_block(state.value, "cat.forget");
            let write = self.ctx.append_basic_block(state.value, "cat.write");
            let br = b.cond_br(set, forget, write);
            self.unlikely(br);
            b.to_end(forget);
            let ptr_ty = self.ptr_ty();
            let written = self.declare_rt(runtime::STR_WRITTEN, &[ptr_ty.into()], None);
            self.call_c(b, written, &[a_base.into()]);
            b.br(write);
            b.to_end(write);
        }
        self.move_bytes(state, at, b_ptr, b_len, 16);
        let b = state.b;
        // The join takes `a`'s count (`middle::rc`'s `TAKEN_NATIVELY`), so
        // the result holds the one the caller gave up and the count stays at
        // one. The `memmove` above writes through `a_base`, which is routinely
        // a parameter. `readonly` is a promise about bytes and this breaks it,
        // whatever a Buri caller can observe — see `attrs.rs`'s header.
        //
        // The pre-pass already reached the same answer by a shorter route:
        // `str.concat` is an `ir::Body::Runtime` callee, so `observe` seeded
        // every caller of it from `Observed::opaque`, which carries both bits.
        // This is the local statement of the same fact, so that the reason is
        // where the store is.
        state.observed.writes_args = true;
        state.observed.writes_far = true;
        let from_inplace = b.block();
        b.br(join);

        b.to_end(fresh);
        // Path 2 is the runtime's, out of line: a doubling chain passes it
        // O(log n) times, and a large block grows there in place.
        let mut grown = None;
        if rest.is_empty() {
            let grow = self.ctx.append_basic_block(state.value, "cat.grow");
            let exact = self.ctx.append_basic_block(state.value, "cat.exact");
            b.cond_br(unique, grow, exact);
            b.to_end(grow);
            let ptr_ty = self.ptr_ty();
            let regrow = self.declare_rt(
                runtime::STR_CONCAT_GROWN,
                &[
                    ptr_ty.into(),
                    ptr_ty.into(),
                    word.into(),
                    ptr_ty.into(),
                    word.into(),
                ],
                Some(ptr_ty.as_basic_type_enum()),
            );
            state.observed.allocates = true;
            let call = b.call_answering(
                regrow,
                &[
                    a_base.into(),
                    a_ptr.into(),
                    a_len.into(),
                    b_ptr.into(),
                    b_len.into(),
                ],
                "cat.grown",
            );
            attrs::set_call_convention(call, attrs::C);
            let block = b.pointer(call);
            // Grown in place, the view stays where it started.
            let moved = b.icmp(
                IntPredicate::NE,
                b.ptr_to_int(block, word, "cat.gat"),
                base_at,
                "cat.moved",
            );
            let start = b
                .select(moved, block, a_ptr, "cat.gptr")
                .into_pointer_value();
            grown = Some((block, start, b.block()));
            b.br(join);
            b.to_end(exact);
        }
        let mut size = total;
        if !rest.is_empty() {
            size = total;
            for &part in rest {
                let value = self.get(state, part);
                let [_, _, raw] = repr::disassemble_n(b, value);
                let len = b.and(int(raw), mask, "cat.restlen");
                size = b.add(size, len, "cat.room");
            }
        }
        let alloc = self.rt_alloc();
        state.observed.allocates = true;
        let call = b.call_answering(alloc, &[size.into()], "cat");
        attrs::set_call_convention(call, attrs::C);
        let block = b.pointer(call);
        // One byte of claimed alignment on both sides: a `Str`'s `ptr` may be a
        // view into the middle of somebody else's allocation, so nothing here
        // knows more than that.
        b.memcpy(block, Align::of(1), a_ptr, Align::of(1), a_len);
        // `a_len` is inside a block of at least `a_len + b_len` bytes this
        // call just allocated.
        let second = b.offset(block, a_len, "cat.at");
        b.memcpy(second, Align::of(1), b_ptr, Align::of(1), b_len);
        // The join took `a`'s count and its bytes are copied out, so the count
        // goes back here. A literal has no block, and a `Str`'s bytes hold
        // nothing to release.
        self.decref_pointer(state, a_base, Counted::Nullable, None, None);
        let from_fresh = b.block();
        b.br(join);

        b.to_end(join);
        let ptr_ty = self.ptr_ty();
        let base = b.phi(ptr_ty, "cat.rbase");
        base.add_incoming(&[(&a_base, from_inplace), (&block, from_fresh)]);
        let start = b.phi(ptr_ty, "cat.rptr");
        start.add_incoming(&[(&a_ptr, from_inplace), (&block, from_fresh)]);
        if let Some((block, at, from_grown)) = grown {
            base.add_incoming(&[(&block, from_grown)]);
            start.add_incoming(&[(&at, from_grown)]);
        }
        let base = base.as_basic_value().into_pointer_value();
        let start = start.as_basic_value().into_pointer_value();

        let both = b.and(a_raw, b_raw, "cat.both");
        let ascii = b.and(both, word.const_int(STR_ASCII_FLAG, false), "cat.ascii");
        let stored = b.or(total, ascii, "cat.raw");

        let slots = repr::ir_slots(&mut self.reprs, self.program, code.ty_of(dest));
        let values = [base.into(), start.into(), stored.into()];
        let value = self.assemble(b, &slots, &values);
        self.set(state, dest, value);
        true
    }
}

// ---------------------------------------------------------------------------
// The blocks `middle::lower`'s list loops build
// ---------------------------------------------------------------------------

/// One `[T]` read, settled: the block, its length, the index and the element
/// type. What [`Unit::element_at`] answers and [`Unit::load_element`] consumes.
struct ElementRead<'ctx> {
    base: PointerValue<'ctx>,
    index: IntValue<'ctx>,
    element: Ty,
}

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// `base + i * stride`.
    fn elem_at(
        &self,
        b: At<'ctx>,
        base: PointerValue<'ctx>,
        i: IntValue<'ctx>,
        stride: u32,
        name: &str,
    ) -> PointerValue<'ctx> {
        let word = self.ctx.i64_type();
        // Every index here is below the block's element count, and never
        // negative.
        let scaled = b.nuw_nsw_mul(i, word.const_int(u64::from(stride), false), "list.off");
        b.forward_offset(base, scaled, name)
    }

    /// A fresh block of `bytes` payload bytes, whose `cap` header is exactly
    /// what was asked for — which is what makes `cap / stride` the element
    /// count the drop glue walks.
    fn heap(
        &mut self,
        state: &mut Function<'ctx>,
        bytes: IntValue<'ctx>,
        name: &str,
    ) -> PointerValue<'ctx> {
        state.observed.allocates = true;
        self.alloc(state.b, bytes, name)
    }
}

// ---------------------------------------------------------------------------
// `number.<T>.<op>` — the numeric surface `core/number` declares without a body
// ---------------------------------------------------------------------------

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// Emitted inline rather than called, for the same reason the JavaScript
    /// backend emits it inline (`js/intrinsics.rs`): there is one conversion
    /// per source-and-target pair (SPEC 6.2.1) and generating two instructions
    /// beats calling a runtime function that generates the same two.
    ///
    /// Answers `false` for an operation it does not implement — `checked*`,
    /// `saturating*`, `compare`, `minValue`, `maxValue` — so that the caller
    /// reports a missing intrinsic instead of emitting a call to a symbol that
    /// does not exist.
    fn numeric(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        (num, op): (Num, &str),
        answer: ir::Answer,
        args: &[ir::ValueId],
    ) -> bool {
        let b = state.b;
        let from = num.prim();
        let want = repr::ir_type(self.ctx, &mut self.reprs, self.program, code.ty_of(dest));
        let first = args.first().copied();
        let a = first.map(|v| self.get(state, v));
        let rhs = args.get(1).copied().map(|v| self.get(state, v));

        // A conversion is named by its target: `toI32`, `wrapToU8`. Both
        // spellings are the same instruction sequence — widen, narrow, or
        // cross between integer and float — chosen from the two types.
        //
        // Only the ones whose result is the target type itself. SPEC 6.2.1
        // gives three shapes and the third is `Result<T, RangeError>`: a
        // narrowing `to` answers one, and so does `U32.toChar`, because not
        // every `U32` is a Unicode scalar. Building that `Result` means
        // building a `RangeError`, whose fields are two `Str`s naming the
        // value and the target — a rendering, not a conversion — so those keys
        // are left to the table and to `missing_intrinsics`.
        if let (Some(to), Some(x)) = (conversion_target(op).map(Num::prim), first) {
            let v = self.get(state, x);
            // The modular form always answers the target type. From a float it
            // truncates and keeps the low bits, as `$wrapTo` does
            // (`float_to_int`).
            if op.starts_with("wrapTo") || conversion_is_exact(from, to) {
                let out = self.cast(b, v, from, to, want);
                self.set(state, dest, out);
                return true;
            }
            // A narrowing `to` answers `Result<T, RangeError>` (SPEC 6.2.1):
            // the value where it fits, a `RangeError` naming the value and the
            // target where it does not. `stencil/emit.rs`'s `convert_checked`
            // is the twin, and the two agree because both render the value with
            // `show_prim` and name the target with a `Str` literal.
            return match answer {
                ir::Answer::InlineRes(r) => self.convert_checked(state, dest, r, from, to, x),
                _ => false,
            };
        }
        // `U32.toChar` is the one inexact conversion [`conversion_target`] does
        // not name — `Char` is not a numeric target — and it is the same
        // `Result<Char, RangeError>` shape: not every `U32` is a Unicode
        // scalar (`text/json.buri`'s `\uXXXX` path is the reachable caller).
        if let ("toChar", Some(x), ir::Answer::InlineRes(r)) = (op, first, answer) {
            return self.convert_checked(state, dest, r, from, Prim::Char, x);
        }

        // `Bounded`'s two, which take no `self` and whose type is in the key
        // rather than in an argument — `middle::lower`'s `bounded_key` puts it
        // there for the reason `qualified_key` puts a `derivePrim*`'s there:
        // the *return* type is a bare register shape, and `I64` and `U64` are
        // the same one.
        if matches!(op, "minValue" | "maxValue") {
            let value = self.bounds(num, op == "minValue", want);
            self.set(state, dest, value);
            return true;
        }

        match (op, first) {
            // `x.show(ctx)` is `$str(x)` and **not** `$show(x)`
            // (`js/intrinsics.rs:58`): a `Str` renders as itself and a `Char`
            // as its own character, unquoted. The quoting is `derivePrimShow`'s
            // and belongs to `derive Show`, not to the method.
            ("show", Some(x)) => {
                self.show_prim(state, dest, from, x, false);
                return true;
            }
            // `x.hash()` is `$hashInto(SEED, x)`: the same body a derived
            // `Hash` reaches, started rather than continued.
            ("hash", Some(x)) => {
                let seed = self.ctx.i64_type().const_int(runtime::HASH_SEED, false);
                self.hash_prim(state, code, dest, from, seed.into(), x);
                return true;
            }
            _ => {}
        }
        let signed = from.is_signed();
        let value = match (op, a, rhs, from.as_int(), answer) {
            // `add` aborts out of range, as `+` does; `wrappingAdd` wraps.
            (
                "add" | "subtract" | "multiply" | "divide" | "remainder" | "wrappingAdd"
                | "wrappingSubtract" | "wrappingMultiply",
                Some(x),
                Some(y),
                _,
                _,
            ) => {
                let int = from.is_integer();
                let binop = match op {
                    "add" if int => ir::BinOp::AddChecked,
                    "subtract" if int => ir::BinOp::SubChecked,
                    "multiply" if int => ir::BinOp::MulChecked,
                    "add" | "wrappingAdd" => ir::BinOp::Add,
                    "subtract" | "wrappingSubtract" => ir::BinOp::Sub,
                    "multiply" | "wrappingMultiply" => ir::BinOp::Mul,
                    "divide" => ir::BinOp::Div,
                    _ => ir::BinOp::Rem,
                };
                // Straight through `binary`, so that SPEC 6.2's division abort
                // and the 128-bit `buri_rt_i128_divmod` call are emitted from
                // one place rather than from two that have to agree.
                self.binary(state, binop, from, code.ty_of(dest), x, y)
            }
            // Only signed integers and floats have `negate`, so an integer
            // here is a signed one.
            ("negate", Some(BasicValueEnum::IntValue(x)), _, _, _) => self.checked_neg(state, x),
            ("negate", Some(x), _, _, _) => self.unary(b, ir::UnOp::Neg, x),
            ("abs", Some(BasicValueEnum::FloatValue(x)), _, _, _) => self.fabs(b, x),
            // `abs` of a signed minimum aborts, as its negation does. The
            // checker refuses an unsigned one.
            ("abs", Some(BasicValueEnum::IntValue(x)), _, _, _) => {
                let zero = x.get_type().const_zero();
                let flipped = int(self.checked_neg(state, x));
                let below = b.icmp(IntPredicate::SLT, x, zero, "abs.lt");
                b.select(below, flipped, x, "abs")
            }
            ("signum", Some(x), _, _, _) => self.signum(b, x, signed),
            // The three structural leaves declared on every primitive
            // (`semantics/builtins.rs`'s `numeric_methods`). Unlike
            // `derivePrimShow` and `derivePrimHash`, the *key* says which
            // primitive this is, so there is no erasure to work around and
            // every arm is reachable. `hash` is the fourth and is not here:
            // `$hash` starts from the FNV-1a seed, which is a Rust `const` in
            // `cli/runtime/hash.rs` rather than an exported symbol, and
            // copying `0x811c9dc5` into a backend would state it twice.
            ("equal", Some(x), Some(y), _, _) => {
                let operand = args
                    .first()
                    .copied()
                    .map_or(ir::Type::I64, |v| code.ty_of(v));
                self.binary(state, ir::BinOp::Eq, from, operand, x, y)
            }
            ("compare", Some(x), Some(y), _, _) => self.order(b, x, y, signed, int_ty(want)),
            // `Checked` and `Saturating`, which are integer traits: exact
            // arithmetic in 128 bits, then a range test or a clamp.
            (
                "checkedAdd" | "checkedSubtract" | "checkedMultiply" | "checkedDivide"
                | "checkedRemainder",
                Some(BasicValueEnum::IntValue(x)),
                Some(BasicValueEnum::IntValue(y)),
                Some(int),
                ir::Answer::Inline(Some(e)),
            ) => {
                let task = Wide {
                    op,
                    prim: int,
                    x,
                    y,
                };
                return self.checked(state, dest, e, &task);
            }
            // `0 - x`, tested against the type's range: the minimum of a signed
            // type has no negative, and neither has any non-zero value of an
            // unsigned one.
            (
                "checkedNegate",
                Some(BasicValueEnum::IntValue(x)),
                _,
                Some(int),
                ir::Answer::Inline(Some(e)),
            ) => {
                let zero = x.get_type().const_zero();
                let task = Wide {
                    op,
                    prim: int,
                    x: zero,
                    y: x,
                };
                return self.checked(state, dest, e, &task);
            }
            (
                "checkedPower",
                Some(BasicValueEnum::IntValue(x)),
                Some(BasicValueEnum::IntValue(power)),
                Some(int),
                ir::Answer::Inline(Some(e)),
            ) => {
                return self.checked_power(state, dest, e, int, x, power);
            }
            (
                "saturatingAdd" | "saturatingSubtract" | "saturatingMultiply",
                Some(BasicValueEnum::IntValue(x)),
                Some(BasicValueEnum::IntValue(y)),
                Some(int),
                _,
            ) => {
                let task = Wide {
                    op,
                    prim: int,
                    x,
                    y,
                };
                return self.saturating(state, code, dest, &task);
            }
            _ => return false,
        };
        self.set(state, dest, value);
        true
    }

    /// `checkedAdd`, `checkedSubtract`, `checkedMultiply`, `checkedDivide` — `Option<T>`.
    ///
    /// **The bound is the type's own range**, which is where this parts company
    /// with the JavaScript backend: there `js/intrinsics.rs` tests
    /// `exact_int_range`, because past `2^53` a double cannot say which integer
    /// it is and `.None` is the only honest answer it has. `Checked` is bounded
    /// by the numbers the *platform* has, and `.Some(v)` promises that `v` is
    /// the true result as this backend represents numbers — a promise both
    /// backends keep, at different widths (SPEC 6.2.2). The band between `2^53`
    /// and the type's own maximum is a documented divergence and
    /// `cli/tests/native/agreement.rs`'s row 2 pins both answers.
    ///
    /// The arithmetic is done in 128 bits rather than with
    /// `llvm.*.with.overflow`, which is both simpler and *more* correct here:
    /// a 64-bit sum, difference or product is exact in 128 bits, so the range
    /// test over the widened value answers "did it overflow the type" directly,
    /// with no per-operation overflow flag to interpret. `i64::MIN / -1` is
    /// `2^63`, which the widening holds and the range test then rejects — which
    /// is `.None`, and is two's-complement overflow rather than a special case.
    ///
    /// The division is guarded rather than branched around: an `sdiv` by zero is
    /// immediate undefined behaviour in LLVM even on a path whose result is
    /// discarded, so the divisor is *replaced* by one and the instruction never
    /// sees it.
    fn checked(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        e: ir::EnumTy,
        task: &Wide<'_, 'ctx>,
    ) -> bool {
        let Wide { op, prim, x, y } = *task;
        if prim.bits() == 128 {
            return self.checked_128(state, dest, e, task);
        }
        let b = state.b;
        let (lo, hi) = prim.range();
        let wide = self.ctx.i128_type();
        let signed = prim.is_signed();
        let l = self.widen(b, x, wide, signed);
        let r = self.widen(b, y, wide, signed);
        let bool_ty = self.ctx.bool_type();
        let mut ok = bool_ty.const_int(1, false);
        let value = match op {
            "checkedAdd" => b.add(l, r, "ck.add"),
            // `checkedNegate` arrives here as `0 - x`, which is the whole of it:
            // the range test below is what rejects a signed minimum and every
            // non-zero unsigned value.
            "checkedSubtract" | "checkedNegate" => b.sub(l, r, "ck.sub"),
            "checkedMultiply" => b.mul(l, r, "ck.mul"),
            // A remainder cannot leave the type's range, so a zero divisor is
            // all there is to guard — and `MIN % -1` is `0`, which `1` in place
            // of `-1` also answers, so the instruction never sees either.
            "checkedRemainder" => {
                let nonzero = b.icmp(IntPredicate::NE, r, wide.const_zero(), "ck.nz");
                let all_ones = wide.const_all_ones();
                let is_minus_one = b.icmp(IntPredicate::EQ, r, all_ones, "ck.m1");
                let unsafe_divisor = b.or(is_minus_one, b.not(nonzero, "ck.zero"), "ck.sub1");
                ok = nonzero;
                let one = wide.const_int(1, false);
                let safe = b.select(unsafe_divisor, one, r, "ck.safe").into_int_value();
                if signed {
                    b.srem(l, safe, "ck.rem")
                } else {
                    b.urem(l, safe, "ck.rem")
                }
            }
            _ => {
                // A checked division by zero is `.None`, not SPEC 6.2's abort.
                // The divisor is *replaced* by one where it is zero rather than
                // branched around: an `sdiv` by zero is immediate undefined
                // behaviour in LLVM even on a path whose result is discarded,
                // so the instruction must never see it.
                let nonzero = b.icmp(IntPredicate::NE, r, wide.const_zero(), "ck.nz");
                ok = nonzero;
                let one = wide.const_int(1, false);
                let safe = b.select(nonzero, r, one, "ck.safe").into_int_value();
                if signed {
                    b.sdiv(l, safe, "ck.div")
                } else {
                    b.udiv(l, safe, "ck.div")
                }
            }
        };
        let low = self.int_constant(wide.as_basic_type_enum(), lo.unsigned_abs(), lo < 0);
        let high = self.int_constant(wide.as_basic_type_enum(), hi, false);
        // Signed comparisons at 128 bits for a signed *and* an unsigned type:
        // every bound of every type of 64 bits or fewer is exactly an `i128`.
        for (predicate, bound) in [(IntPredicate::SGE, low), (IntPredicate::SLE, high)] {
            let inside = b.icmp(predicate, value, int(bound), "ck.in");
            ok = b.and(ok, inside, "ck.ok");
        }
        let narrow = b.trunc(value, x.get_type(), "ck.v");
        let v = self.option_value(b, e, ok, narrow);
        self.set(state, dest, v);
        true
    }

    /// `checkedPower` — the one member of `Checked` that is a loop.
    ///
    /// Exponentiation by squaring in 128 bits, with the type's own range tested
    /// after every multiplication. Two operands under 2^63 multiply to under
    /// 2^126, so the wide arithmetic is exact and the test over it is the same
    /// one [`Unit::checked`] makes.
    ///
    /// The squaring is skipped on the last round, so `x.checkedPower(1)` never
    /// asks whether `x * x` fits. Where a squaring *does* leave the range so has
    /// the answer: the exponent still has a bit above the one just folded in,
    /// and a base of `0`, `1` or `-1` never grows.
    ///
    /// At 128 bits there is no wider type to compute in, so the loop is
    /// `cli/runtime/lib.rs`'s — the same split [`Unit::checked`] makes.
    #[allow(
        clippy::too_many_arguments,
        reason = "the destination and its code locate the `Option`'s layout, \
                  the primitive is the range, and the base and the exponent are \
                  two values of different widths; none is derivable from another"
    )]
    fn checked_power(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        answer: ir::EnumTy,
        prim: IntPrim,
        x: IntValue<'ctx>,
        e: IntValue<'ctx>,
    ) -> bool {
        let b = state.b;
        let wide = self.ctx.i128_type();
        if prim.bits() == 128 {
            let exponent = self.widen(b, e, wide, true);
            let task = Wide {
                op: "checkedPower",
                prim,
                x,
                y: exponent,
            };
            return self.checked_128(state, dest, answer, &task);
        }
        let (lo, hi) = prim.range();
        let ty = wide.as_basic_type_enum();
        let low = int(self.int_constant(ty, lo.unsigned_abs(), lo < 0));
        let high = int(self.int_constant(ty, hi, false));
        let bool_ty = self.ctx.bool_type();
        let count_ty = e.get_type();
        let entry = b.block();
        let head = self.ctx.append_basic_block(state.value, "pw.head");
        let body = self.ctx.append_basic_block(state.value, "pw.body");
        let step = self.ctx.append_basic_block(state.value, "pw.step");
        let square = self.ctx.append_basic_block(state.value, "pw.sq");
        let done = self.ctx.append_basic_block(state.value, "pw.done");

        // A negative exponent is a fraction, which no integer type holds.
        let negative = b.icmp(IntPredicate::SLT, e, count_ty.const_zero(), "pw.neg");
        let base0 = self.widen(b, x, wide, prim.is_signed());
        b.cond_br(negative, done, head);

        b.to_end(head);
        let acc_phi = b.phi(wide, "pw.acc");
        let base_phi = b.phi(wide, "pw.base");
        let n_phi = b.phi(count_ty, "pw.n");
        let acc = int(acc_phi.as_basic_value());
        let base = int(base_phi.as_basic_value());
        let n = int(n_phi.as_basic_value());
        let more = b.icmp(IntPredicate::SGT, n, count_ty.const_zero(), "pw.more");
        b.cond_br(more, body, done);

        // One round: fold the low bit of the exponent into the accumulator.
        b.to_end(body);
        let bit = b.and(n, count_ty.const_int(1, false), "pw.bit");
        let odd = b.icmp(IntPredicate::NE, bit, count_ty.const_zero(), "pw.odd");
        let product = b.mul(acc, base, "pw.mul");
        let folded = b.select(odd, product, acc, "pw.fold").into_int_value();
        let inside = self.inside_range(b, folded, low, high, "pw.in");
        b.cond_br(inside, step, done);

        // Halve the exponent, and square only where a further round needs it.
        b.to_end(step);
        let halved = b.lshr(n, count_ty.const_int(1, false), "pw.half");
        let again = b.icmp(IntPredicate::SGT, halved, count_ty.const_zero(), "pw.again");
        b.cond_br(again, square, head);

        b.to_end(square);
        let squared = b.mul(base, base, "pw.sq");
        let fits = self.inside_range(b, squared, low, high, "pw.sqin");
        b.cond_br(fits, head, done);

        acc_phi.add_incoming(&[
            (&wide.const_int(1, false), entry),
            (&folded, step),
            (&folded, square),
        ]);
        base_phi.add_incoming(&[(&base0, entry), (&base, step), (&squared, square)]);
        n_phi.add_incoming(&[(&e, entry), (&halved, step), (&halved, square)]);

        b.to_end(done);
        let ok_phi = b.phi(bool_ty, "pw.ok");
        let value_phi = b.phi(wide, "pw.v");
        let no = bool_ty.const_zero();
        let yes = bool_ty.const_int(1, false);
        let nothing = wide.const_zero();
        ok_phi.add_incoming(&[(&no, entry), (&yes, head), (&no, body), (&no, square)]);
        value_phi.add_incoming(&[
            (&nothing, entry),
            (&acc, head),
            (&nothing, body),
            (&nothing, square),
        ]);
        let ok = int(ok_phi.as_basic_value());
        let value = int(value_phi.as_basic_value());
        let narrow = b.trunc(value, x.get_type(), "pw.n8");
        let v = self.option_value(b, answer, ok, narrow);
        self.set(state, dest, v);
        true
    }

    /// `low <= v && v <= high`, at 128 bits and signed both ways: every bound of
    /// every type of 64 bits or fewer is exactly an `i128`.
    fn inside_range(
        &mut self,
        b: At<'ctx>,
        v: IntValue<'ctx>,
        low: IntValue<'ctx>,
        high: IntValue<'ctx>,
        name: &str,
    ) -> IntValue<'ctx> {
        let above = b.icmp(IntPredicate::SGE, v, low, name);
        let below = b.icmp(IntPredicate::SLE, v, high, name);
        b.and(above, below, name)
    }

    fn checked_128(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        e: ir::EnumTy,
        task: &Wide<'_, 'ctx>,
    ) -> bool {
        let argv = self.wide_op_args(state.b, task);
        self.call_sum_or(state, dest, e, &runtime::I128_CHECKED_ENTRY, argv, None);
        true
    }

    /// `saturatingAdd`, `saturatingSubtract`, `saturatingMultiply` — clamped to the
    /// **type's own** bounds, which is `$sat`'s rule on the other backend too:
    /// `Saturating` promises a value in range and says nothing about whether a
    /// double could name it, so it is the one family of the three that never
    /// had a second bound to lose.
    fn saturating(
        &mut self,
        state: &mut Function<'ctx>,
        code: &ir::Code,
        dest: ir::ValueId,
        task: &Wide<'_, 'ctx>,
    ) -> bool {
        let Wide { op, prim, x, y } = *task;
        if prim.bits() == 128 {
            let mut argv = self.wide_op_args(state.b, task);
            self.call_out(state, code, dest, runtime::I128_SATURATING, &mut argv);
            return true;
        }
        let b = state.b;
        let (lo, hi) = prim.range();
        let wide = self.ctx.i128_type();
        let signed = prim.is_signed();
        let l = self.widen(b, x, wide, signed);
        let r = self.widen(b, y, wide, signed);
        let value = match op {
            "saturatingAdd" => b.add(l, r, "sat.add"),
            "saturatingSubtract" => b.sub(l, r, "sat.sub"),
            _ => b.mul(l, r, "sat.mul"),
        };
        let low = self.int_constant(wide.as_basic_type_enum(), lo.unsigned_abs(), lo < 0);
        let high = self.int_constant(wide.as_basic_type_enum(), hi, false);
        let mut clamped = value;
        for (predicate, bound) in [(IntPredicate::SLT, low), (IntPredicate::SGT, high)] {
            let bound = int(bound);
            let outside = b.icmp(predicate, clamped, bound, "sat.out");
            clamped = b.select(outside, bound, clamped, "sat.c").into_int_value();
        }
        let narrow = b.trunc(clamped, x.get_type(), "sat.v");
        self.set(state, dest, narrow.into());
        true
    }

    /// `(op, a_lo, a_hi, b_lo, b_hi, signed)` — the argument list both 128-bit
    /// entries take, with the operation as an immediate rather than as four
    /// symbols. `0` add, `1` sub, `2` mul, `3` div.
    fn wide_op_args(
        &mut self,
        b: At<'ctx>,
        task: &Wide<'_, 'ctx>,
    ) -> Vec<BasicMetadataValueEnum<'ctx>> {
        let Wide { op, prim, x, y } = *task;
        let byte = self.ctx.i8_type();
        let code = match op {
            "checkedAdd" | "saturatingAdd" => 0,
            // A negation arrives as `0 - x`, which is the subtraction already.
            "checkedSubtract" | "saturatingSubtract" | "checkedNegate" => 1,
            "checkedMultiply" | "saturatingMultiply" => 2,
            "checkedRemainder" => 4,
            "checkedPower" => 5,
            _ => 3,
        };
        let (a_lo, a_hi) = self.halves(b, x);
        let (b_lo, b_hi) = self.halves(b, y);
        vec![
            byte.const_int(code, false).into(),
            a_lo.into(),
            a_hi.into(),
            b_lo.into(),
            b_hi.into(),
            byte.const_int(u64::from(prim.is_signed()), false).into(),
        ]
    }

    /// One integer at a wider one, by the source's signedness.
    fn widen(
        &self,
        b: At<'ctx>,
        v: IntValue<'ctx>,
        want: IntType<'ctx>,
        signed: bool,
    ) -> IntValue<'ctx> {
        if signed {
            b.sext(v, want, "w")
        } else {
            b.zext(v, want, "w")
        }
    }

    /// `ok ? .Some(payload) : .None`, at whatever `middle::layout` chose for
    /// the destination `Option`.
    ///
    /// A `select` between two register values rather than a branch and a phi:
    /// both arms are constants-and-shifts over values that already dominate, so
    /// there is nothing to make cold and nothing to skip.
    fn option_value(
        &mut self,
        b: At<'ctx>,
        e: ir::EnumTy,
        ok: IntValue<'ctx>,
        payload: IntValue<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (some_at, none_at) = (VariantId::SOME, VariantId::NONE);
        let (slots, size) = {
            let r = self.reprs.of(self.program, e.id());
            (r.slots.clone(), r.layout.size)
        };
        let enum_layout = self.reprs.of_enum(self.program, e);
        let payload_at = enum_layout
            .variants
            .get(some_at)
            .get(FieldId::FIRST)
            .bytes();
        let enum_repr = enum_layout.repr.clone();
        let tag_const = |ctx: &'ctx Context, tag: Scalar, v: VariantId| match repr::slot_type(
            ctx,
            SlotTy::Scalar(tag),
        ) {
            BasicTypeEnum::IntType(t) => t.const_int(v.index() as u64, false).as_basic_value_enum(),
            other => other.const_zero(),
        };
        let (some, none) = match enum_repr {
            EnumRepr::Bare { tag } => (
                tag_const(self.ctx, tag, some_at),
                tag_const(self.ctx, tag, none_at),
            ),
            // No `Option` of an integer takes the niche — it needs a pointer to
            // spend — but the arm is written rather than refused, because which
            // encoding a type got is `middle::layout`'s answer and not this
            // function's assumption.
            EnumRepr::Niche { .. } | EnumRepr::PointerNiche { .. } => (
                payload.as_basic_value_enum(),
                repr::register_type(self.ctx, &slots).const_zero(),
            ),
            EnumRepr::Tagged {
                tag,
                payload: payload_start,
                ..
            } => {
                let bytes = size.saturating_sub(payload_start);
                // An `Option` of one integer has a payload area of one integer,
                // so this is never wider than `repr::WIDEST_INT_BLOB`.
                let blob_ty = repr::int_type(self.ctx, bytes);
                let width = payload.get_type().get_bit_width().saturating_div(8);
                let bits = repr::slot_to_bits(
                    self.ctx,
                    b,
                    Slot {
                        offset: 0,
                        ty: SlotTy::Blob(width),
                    },
                    payload.as_basic_value_enum(),
                );
                let widened = b.zext(bits, blob_ty, "opt.w");
                let shift = u64::from(payload_at.saturating_sub(payload_start)).saturating_mul(8);
                let placed = b.shl(widened, blob_ty.const_int(shift, false), "opt.sh");
                let some = [tag_const(self.ctx, tag, some_at), placed.into()];
                let none = [
                    tag_const(self.ctx, tag, none_at),
                    blob_ty.const_zero().into(),
                ];
                (
                    self.assemble(b, &slots, &some),
                    self.assemble(b, &slots, &none),
                )
            }
        };
        b.select(ok, some, none, "opt")
    }

    /// A narrowing conversion's `Result<T, RangeError>` (SPEC 6.2.1), built
    /// where `stencil/emit.rs::convert_checked` builds the same value: the
    /// range is tested at the source against the target's own ends, the value
    /// goes in `.Ok` where it fits, and where it does not a `RangeError`
    /// renders the value ([`Unit::show_prim_value`]) and names the target (a
    /// `Str` literal). The two backends agree because neither invents the
    /// message — the value is `$str(x)` and the target is the type's name.
    ///
    /// `.Ok` is variant 0 and `.Err` is variant 1 (`core/result`), and the
    /// `RangeError`'s fields are the value then the target (`core/number`).
    ///
    /// The four shapes "does not fit" comes in are [`checked_kind`]'s.
    fn convert_checked(
        &mut self,
        state: &mut Function<'ctx>,
        dest: ir::ValueId,
        r: ir::ResTy,
        from: Prim,
        to: Prim,
        arg: ir::ValueId,
    ) -> bool {
        let b = state.b;
        // A `Result<T, RangeError>`, whose error names the value and the target.
        let id = r.id();
        let kind = checked_kind(from, to);
        let types::ResultShape {
            t: ok_ty,
            e: err_ty,
        } = self.program.types.result_shape(r);
        let e = r.enum_ty();
        let fields: Dense<FieldId, Ty> = types::field_types(self.tables, &err_ty)
            .into_iter()
            .collect();
        let value_ty = *fields.get(FieldId::RANGE_ERROR_VALUE);
        let target_ty = *fields.get(FieldId::RANGE_ERROR_TARGET);
        let ok_slots = self.reprs.of_ty(&ok_ty).slots.clone();
        // A number is one slot, so this is that slot's type.
        let want = repr::register_type(self.ctx, &ok_slots);
        let result_ty = {
            let slots = self.reprs.of(self.program, id).slots.clone();
            repr::register_type(self.ctx, &slots)
        };

        let v = self.get(state, arg);
        // One boolean — "does this value fit `T`" — and the narrowed value the
        // `.Ok` arm places. The float shapes narrow with a saturating cast, so
        // that value is never `poison` even on the path `.Err` takes.
        let (fits, narrowed) = match kind {
            CheckedKind::Ints(_, target) => self.checked_int_fits(b, v, (from, to), target, want),
            CheckedKind::FloatToInt(target) => {
                self.checked_f2i_fits(b, v, (from, to), target, want)
            }
            CheckedKind::ToChar => self.checked_char_fits(b, v, from, want),
            CheckedKind::ToF32 => self.checked_f2f32_fits(b, v),
        };

        let ok_bb = self.ctx.append_basic_block(state.value, "cvt.ok");
        let err_bb = self.ctx.append_basic_block(state.value, "cvt.err");
        let join = self.ctx.append_basic_block(state.value, "cvt.done");
        b.cond_br(fits, ok_bb, err_bb);

        // `.Ok(narrowed)`.
        b.to_end(ok_bb);
        let ok_value = self.build_variant(b, e, VariantId::OK, &[(ok_slots, vec![narrowed])], &[]);
        let ok_end = b.block();
        b.br(join);

        // `.Err(RangeError { value: $str(x), target: "<T>" })`. The render is
        // built here rather than before the branch so the allocating call it is
        // runs only on the failing path.
        b.to_end(err_bb);
        let value_str = self.show_prim_value(state, from, arg, false);
        let target_str = self.str_literal(b, to.name());
        // The `RangeError`'s slots and their values, disassembled — one payload
        // field of the `.Err` variant, which [`Unit::build_variant`] then
        // places (or boxes) as a whole.
        let range_error = self.record_pieces(
            state,
            &err_ty,
            &[(value_ty, value_str), (target_ty, target_str)],
        );
        let err_value = self.build_variant(b, e, VariantId::ERR, &[range_error], &[]);
        let err_end = b.block();
        b.br(join);

        b.to_end(join);
        let phi = b.phi(result_ty, "cvt");
        phi.add_incoming(&[
            (&ok_value as &dyn BasicValue<'ctx>, ok_end),
            (&err_value as &dyn BasicValue<'ctx>, err_end),
        ]);
        self.set(state, dest, phi.as_basic_value());
        true
    }

    /// A record's slots and their values from its fields' register values,
    /// boxing a field whose type `middle::layout` keeps behind an indirection —
    /// the same steps [`Unit::make_record`] takes, from values rather than
    /// `ValueId`s and stopping one short of assembly so the pair can be handed
    /// to [`Unit::build_variant`] as one payload field.
    fn record_pieces(
        &mut self,
        state: &mut Function<'ctx>,
        owner: &Ty,
        fields: &[(Ty, BasicValueEnum<'ctx>)],
    ) -> (Vec<Slot>, Vec<BasicValueEnum<'ctx>>) {
        let rec_slots = self.reprs.of_ty(owner).slots.clone();
        let mut pieces = Vec::with_capacity(rec_slots.len());
        // A `RangeError` holds two `Str`s, and boxes neither.
        for (fty, val) in fields {
            let fslots = self.reprs.of_ty(fty).slots.clone();
            pieces.extend(self.pieces(state.b, &fslots, *val));
        }
        (rec_slots, pieces)
    }

    /// `Checked::Ints`: the range test at the source's own width, widened to
    /// 128 bits so a signed and an unsigned bound are one signed comparison —
    /// every bound of every type this narrows to is exactly an `i128`, which is
    /// [`Unit::checked`]'s reasoning.
    fn checked_int_fits(
        &mut self,
        b: At<'ctx>,
        v: BasicValueEnum<'ctx>,
        (from, to): (Prim, Prim),
        target: IntPrim,
        want: BasicTypeEnum<'ctx>,
    ) -> (IntValue<'ctx>, BasicValueEnum<'ctx>) {
        let bool_ty = self.ctx.bool_type();
        let x = int(v);
        let wide = self.ctx.i128_type();
        let a = self.widen(b, x, wide, from.is_signed());
        let (lo, hi) = target.range();
        let ty = wide.as_basic_type_enum();
        let mut fits = bool_ty.const_int(1, false);
        for (predicate, bound) in [
            (
                IntPredicate::SGE,
                self.int_constant(ty, lo.unsigned_abs(), lo < 0),
            ),
            (IntPredicate::SLE, self.int_constant(ty, hi, false)),
        ] {
            let inside = b.icmp(predicate, a, int(bound), "cvt.in");
            fits = b.and(fits, inside, "cvt.fits");
        }
        (fits, self.cast(b, v, from, to, want))
    }

    /// `Checked::ToChar`: not a range but the Unicode scalar set — everything
    /// above U+10FFFF is out, and so is the surrogate block in the middle of it
    /// (`text/json.buri`'s `$toChar`). The compares are unsigned: a `U32` above
    /// `2^31` is a negative `i32`.
    fn checked_char_fits(
        &mut self,
        b: At<'ctx>,
        v: BasicValueEnum<'ctx>,
        from: Prim,
        want: BasicTypeEnum<'ctx>,
    ) -> (IntValue<'ctx>, BasicValueEnum<'ctx>) {
        let x = int(v);
        let ty = x.get_type();
        let cmp = |p, c: u64, name| b.icmp(p, x, ty.const_int(c, false), name);
        let in_max = cmp(IntPredicate::ULE, 0x0010_ffff, "cvt.max");
        let below = cmp(IntPredicate::ULT, 0xd800, "cvt.lo");
        let above = cmp(IntPredicate::UGT, 0xdfff, "cvt.hi");
        let not_surrogate = b.or(below, above, "cvt.scalar");
        let fits = b.and(in_max, not_surrogate, "cvt.fits");
        (fits, self.cast(b, v, from, Prim::Char, want))
    }

    /// `Checked::FloatToInt`: in range **and** integral. The bounds are written
    /// one past the end (`v >= hi + 1` where a plain `v > hi` has no double),
    /// which every integer type makes a power of two and so an exact double;
    /// the round trip through the saturating narrowing then rejects a fraction.
    /// `NaN` fails the ordered range test, so the narrowing never sees it.
    fn checked_f2i_fits(
        &mut self,
        b: At<'ctx>,
        v: BasicValueEnum<'ctx>,
        (from, to): (Prim, Prim),
        target: IntPrim,
        want: BasicTypeEnum<'ctx>,
    ) -> (IntValue<'ctx>, BasicValueEnum<'ctx>) {
        let x = float(v);
        let f64t = self.ctx.f64_type();
        let xf = b.fpext(x, f64t, "cvt.ext");
        let (lo_i, hi_i) = target.range();
        #[allow(
            clippy::cast_precision_loss,
            reason = "every integer type's lower bound is zero or a negative power of \
                      two, and every `hi + 1` is a power of two at most 2^128; both are \
                      exact doubles, which is the property the bounds rely on"
        )]
        let (lo, over) = (lo_i as f64, hi_i.saturating_add(1) as f64);
        let ge_lo = b.fcmp(FloatPredicate::OGE, xf, f64t.const_float(lo), "cvt.lo");
        let lt_over = b.fcmp(FloatPredicate::OLT, xf, f64t.const_float(over), "cvt.hi");
        let in_range = b.and(ge_lo, lt_over, "cvt.range");
        // Saturating (`Unit::cast`'s `llvm.fpto*.sat`), so the value is defined
        // on the failing path too; the round trip back to a double is what
        // catches a fraction that was in range.
        let narrowed = self.cast(b, v, from, to, want);
        let back = self.cast(b, narrowed, to, Prim::F64, f64t.as_basic_type_enum());
        let integral = b.fcmp(FloatPredicate::OEQ, float(back), xf, "cvt.int");
        let fits = b.and(in_range, integral, "cvt.fits");
        (fits, narrowed)
    }

    /// `Checked::ToF32`: it fails only where the value does not survive as a
    /// finite binary32. Asked of the answer — the rounded value is infinite
    /// exactly when the input overflowed, unless the input was infinite
    /// already, which converts to an infinity rather than failing.
    fn checked_f2f32_fits(
        &mut self,
        b: At<'ctx>,
        v: BasicValueEnum<'ctx>,
    ) -> (IntValue<'ctx>, BasicValueEnum<'ctx>) {
        let x = float(v);
        let f32t = self.ctx.f32_type();
        let f64t = self.ctx.f64_type();
        let narrowed = b.fptrunc(x, f32t, "cvt.f32");
        let back = b.fpext(narrowed, f64t, "cvt.back");
        let inf = f64t.const_float(f64::INFINITY);
        let is_inf = |s: &Self, f: FloatValue<'ctx>, name| {
            let mag = float(s.fabs(b, f));
            b.fcmp(FloatPredicate::OEQ, mag, inf, name)
        };
        let back_inf = is_inf(self, back, "cvt.binf");
        let src_finite = b.not(is_inf(self, x, "cvt.sinf"), "cvt.fin");
        let overflowed = b.and(back_inf, src_finite, "cvt.of");
        let fits = b.not(overflowed, "cvt.fits");
        (fits, narrowed.into())
    }

    /// `Bounded::minValue` and `Bounded::maxValue`, as constants.
    ///
    /// The bounds are the **type's**, not JavaScript's exactly-representable
    /// ones: `js/intrinsics.rs` uses `int_range` here too. `exact_int_range` is
    /// the JavaScript backend's business alone — it is the range a double still
    /// names, and natively nothing has to survive being one.
    ///
    /// A float's bounds are the largest finite magnitude at both signs, which
    /// is what `Bounded` is about. Not `MIN_POSITIVE`, which is the smallest
    /// *positive* one and would make `minValue<F64>()` a number above zero.
    fn bounds(&self, num: Num, low: bool, want: BasicTypeEnum<'ctx>) -> BasicValueEnum<'ctx> {
        let (f32t, f64t) = (self.ctx.f32_type(), self.ctx.f64_type());
        match (num, low) {
            (Num::Int(int), true) => {
                let (lo, _) = int.range();
                self.int_constant(want, lo.unsigned_abs(), lo < 0)
            }
            (Num::Int(int), false) => self.int_constant(want, int.range().1, false),
            (Num::F32, true) => f32t.const_float(f64::from(-f32::MAX)).into(),
            (Num::F32, false) => f32t.const_float(f64::from(f32::MAX)).into(),
            (Num::F64, true) => f64t.const_float(f64::MIN).into(),
            (Num::F64, false) => f64t.const_float(f64::MAX).into(),
        }
    }

    /// `|x|` for a float, as a mask rather than a comparison.
    ///
    /// Clearing the sign bit is what `Math.abs` is: it answers `+0` for `-0`
    /// and `NaN` for `NaN`, both of which a `x < 0 ? -x : x` gets wrong — the
    /// first because `-0 < 0` is false, and the second because every comparison
    /// with `NaN` is false and the sign would survive.
    fn fabs(&self, b: At<'ctx>, x: FloatValue<'ctx>) -> BasicValueEnum<'ctx> {
        let bits = if x.get_type() == self.ctx.f32_type() {
            32
        } else {
            64
        };
        let int_t = self.int_of_width(bits);
        let as_int = int(b.bitcast(x, int_t, "abs.i"));
        // `0x7fff...`: every bit but the sign.
        let mask = int_t.const_all_ones();
        let mask = b.lshr(mask, int_t.const_int(1, false), "abs.m");
        let cleared = b.and(as_int, mask, "abs.b");
        b.bitcast(cleared, x.get_type(), "abs.f")
    }

    /// `(x > y, x < y)`, at whichever of the two comparison instructions the
    /// operand shape asks for.
    ///
    /// The ordered float predicates (`OGT`, `OLT`) rather than the unordered
    /// ones, so that every comparison with a `NaN` is false — which is what
    /// makes `signum(NaN)` fall through to zero, `js/intrinsics.rs`'s answer.
    /// A float's `compare` is [`Self::float_order`] instead.
    /// Whether `x` is above `y`, and whether it is below: two floats or two
    /// integers.
    fn cmp_pair(
        &self,
        b: At<'ctx>,
        x: BasicValueEnum<'ctx>,
        y: BasicValueEnum<'ctx>,
        signed: bool,
    ) -> (IntValue<'ctx>, IntValue<'ctx>) {
        match (x, y) {
            (BasicValueEnum::FloatValue(l), BasicValueEnum::FloatValue(r)) => (
                b.fcmp(FloatPredicate::OGT, l, r, "gt"),
                b.fcmp(FloatPredicate::OLT, l, r, "lt"),
            ),
            _ => {
                let (gt, lt) = if signed {
                    (IntPredicate::SGT, IntPredicate::SLT)
                } else {
                    (IntPredicate::UGT, IntPredicate::ULT)
                };
                (
                    b.icmp(gt, int(x), int(y), "gt"),
                    b.icmp(lt, int(x), int(y), "lt"),
                )
            }
        }
    }

    /// `(x > y, x < y)` in `compare`'s order at a float: `-inf < … < -0.0 ==
    /// 0.0 < … < inf < NaN`, every NaN equal to every other. `runtime.js`'s
    /// `$fcmp` and `stencil/emit.rs`'s `compare_float` are the twins.
    ///
    /// Rust's `total_cmp` on the bits, after every NaN becomes the one
    /// positive quiet NaN and `-0.0` becomes `0.0` (adding `0.0` does that):
    /// flipping every bit but the sign of a negative float makes the signed
    /// integer order the float order.
    fn float_order(
        &self,
        b: At<'ctx>,
        x: FloatValue<'ctx>,
        y: FloatValue<'ctx>,
    ) -> (IntValue<'ctx>, IntValue<'ctx>) {
        let (bits, sign_at, nan) = if x.get_type() == self.ctx.f32_type() {
            (32, 31, u64::from(f32::NAN.to_bits()))
        } else {
            (64, 63, f64::NAN.to_bits())
        };
        let int = self.int_of_width(bits);
        let key = |v: FloatValue<'ctx>| -> IntValue<'ctx> {
            let v = b.fadd(v, v.get_type().const_zero(), "ord.zero");
            let is_nan = b.fcmp(FloatPredicate::UNO, v, v, "ord.nan");
            let raw = b.bitcast(v, int, "ord.bits").into_int_value();
            let canon = b
                .select(is_nan, int.const_int(nan, false), raw, "ord.canon")
                .into_int_value();
            let at = int.const_int(sign_at, false);
            let sign = b.ashr(canon, at, "ord.sign");
            let mask = b.lshr(sign, int.const_int(1, false), "ord.mask");
            b.xor(canon, mask, "ord.key")
        };
        let (l, r) = (key(x), key(y));
        (
            b.icmp(IntPredicate::SGT, l, r, "gt"),
            b.icmp(IntPredicate::SLT, l, r, "lt"),
        )
    }

    /// `x < 0 ? -1 : (x > 0 ? 1 : 0)`, which is `js/intrinsics.rs`'s spelling
    /// and therefore also `NaN`'s answer: both comparisons are false, so a
    /// `NaN` signs as `0` rather than as itself.
    fn signum(&self, b: At<'ctx>, x: BasicValueEnum<'ctx>, signed: bool) -> BasicValueEnum<'ctx> {
        let origin = x.get_type().const_zero();
        let (above, below) = self.cmp_pair(b, x, origin, signed);
        let (zero, one, minus) = match x {
            BasicValueEnum::FloatValue(v) => {
                let t = v.get_type();
                (
                    t.const_zero().as_basic_value_enum(),
                    t.const_float(1.0).as_basic_value_enum(),
                    t.const_float(-1.0).as_basic_value_enum(),
                )
            }
            v => {
                let t = int(v).get_type();
                (
                    t.const_zero().as_basic_value_enum(),
                    t.const_int(1, false).as_basic_value_enum(),
                    t.const_all_ones().as_basic_value_enum(),
                )
            }
        };
        let lower = b.select(below, minus, zero, "sgn.lo");
        b.select(above, one, lower, "sgn")
    }

    /// `compare(x, y)` as an `Order`.
    ///
    /// `core/order` declares `{ Less, Equal, Greater }` with no payload, so
    /// `middle::layout` gives it `EnumRepr::Bare` and the value *is* the tag —
    /// `0`, `1`, `2` in declaration order, which is the numbering
    /// `buri_rt_str_compare` answers with too. Two `select`s and no branch.
    fn order(
        &self,
        b: At<'ctx>,
        x: BasicValueEnum<'ctx>,
        y: BasicValueEnum<'ctx>,
        signed: bool,
        tag: IntType<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let (above, below) = match (x, y) {
            (BasicValueEnum::FloatValue(l), BasicValueEnum::FloatValue(r)) => {
                self.float_order(b, l, r)
            }
            _ => self.cmp_pair(b, x, y, signed),
        };
        let less = tag.const_zero().as_basic_value_enum();
        let equal = tag.const_int(1, false).as_basic_value_enum();
        let greater = tag.const_int(2, false).as_basic_value_enum();
        let lower = b.select(below, less, equal, "ord.lo");
        b.select(above, greater, lower, "ord")
    }

    /// One numeric value at one register shape, at another.
    ///
    /// Widening takes its signedness from the **source**, which is the whole of
    /// the integer rule: `U8` to `I64` is a zero extension and `I8` to `I64` is
    /// a sign extension, and getting that backwards is the classic conversion
    /// bug. A float-to-integer conversion keeps the low bits of the truncated
    /// value ([`Unit::float_to_int`]).
    fn cast(
        &mut self,
        b: At<'ctx>,
        v: BasicValueEnum<'ctx>,
        from: Prim,
        to: Prim,
        want: BasicTypeEnum<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        // A number is a float or else an integer, on both sides.
        match (v, want) {
            (BasicValueEnum::FloatValue(x), BasicTypeEnum::FloatType(t)) => {
                if x.get_type() == t {
                    return v;
                }
                if to.bits() > from.bits() {
                    b.fpext(x, t, "fpext").into()
                } else {
                    b.fptrunc(x, t, "fptrunc").into()
                }
            }
            (BasicValueEnum::FloatValue(x), t) => self.float_to_int(b, x, int_ty(t)),
            (x, BasicTypeEnum::FloatType(t)) => {
                let x = int(x);
                if from.is_signed() {
                    b.sitofp(x, t, "sitofp").into()
                } else {
                    b.uitofp(x, t, "uitofp").into()
                }
            }
            (x, t) => {
                let (x, t) = (int(x), int_ty(t));
                let have = x.get_type().get_bit_width();
                if have == t.get_bit_width() {
                    return v;
                }
                if t.get_bit_width() > have {
                    if from.is_signed() {
                        b.sext(x, t, "sext").into()
                    } else {
                        b.zext(x, t, "zext").into()
                    }
                } else {
                    b.trunc(x, t, "trunc").into()
                }
            }
        }
    }

    /// A float to an integer, **modular**: truncated toward zero, then its low
    /// bits, with `NaN` and the infinities at zero (SPEC 6.2.1, JavaScript's
    /// `$wrapTo`). `stencil/sources.rs`'s `cvt/f2i` is the twin.
    ///
    /// The value is first brought into the signed range of a 64-bit word, or a
    /// 128-bit one for a 128-bit target. Past half that range a double is
    /// whole, so `frem` by the word's modulus is exact and leaves it one exact
    /// subtraction from range. `llvm.fptosi.sat` then never clamps, and a
    /// narrower target takes the low bits. A checked conversion only uses the
    /// answer inside the target's range, where it is the plain truncation.
    fn float_to_int(
        &mut self,
        b: At<'ctx>,
        x: FloatValue<'ctx>,
        want: IntType<'ctx>,
    ) -> BasicValueEnum<'ctx> {
        let f64t = self.ctx.f64_type();
        let x = b.fpext(x, f64t, "wrap.ext");
        let wide = want.get_bit_width() > 64;
        let (bits, word, top) = if wide {
            (128, self.ctx.i128_type(), 2f64.powi(127))
        } else {
            (64, self.ctx.i64_type(), 2f64.powi(63))
        };
        let modulus = f64t.const_float(top * 2.0);
        let half = f64t.const_float(top);
        let low = f64t.const_float(-top);
        let fzero = f64t.const_float(0.0);
        let cmp = |p, l: FloatValue<'ctx>, r: FloatValue<'ctx>, n: &str| b.fcmp(p, l, r, n);
        let pick =
            |c, t: FloatValue<'ctx>, e: FloatValue<'ctx>, n: &str| float(b.select(c, t, e, n));
        let gap = b.fsub(x, x, "wrap.gap");
        let finite = cmp(FloatPredicate::OEQ, gap, fzero, "wrap.finite");
        let above = cmp(FloatPredicate::OGE, x, low, "wrap.ge");
        let below = cmp(FloatPredicate::OLT, x, half, "wrap.lt");
        let inside = b.and(above, below, "wrap.in");
        let m = b.frem(x, modulus, "wrap.rem");
        let down = b.fsub(m, modulus, "wrap.down");
        let up = b.fadd(m, modulus, "wrap.up");
        let high = cmp(FloatPredicate::OGE, m, half, "wrap.high");
        let under = cmp(FloatPredicate::OLT, m, low, "wrap.under");
        let m = pick(under, up, m, "wrap.m1");
        let m = pick(high, down, m, "wrap.m2");
        let v = pick(inside, x, m, "wrap.v");
        let reduced = pick(finite, v, fzero, "wrap.x");
        let overloads = [word.as_basic_type_enum(), f64t.as_basic_type_enum()];
        let whole =
            int(self.llvm_intrinsic(b, build::known().fptosi_sat, overloads, &[reduced.into()]));
        if want.get_bit_width() == bits {
            return whole.as_basic_value_enum();
        }
        b.trunc(whole, want, "wrap.trunc").into()
    }
}

// ---------------------------------------------------------------------------
// What this backend claims, asked before emission
// ---------------------------------------------------------------------------

/// Whether this backend has *something* for a key — a table entry, an inline
/// sequence, or a generated body.
///
/// [`super::Llvm::missing_intrinsics`] is asked this before a second is spent
/// in LLVM, which is the whole reason that hook is on the trait
/// (`backend/mod.rs`).
pub fn implemented(key: &str) -> bool {
    open_coded_key(key) || runtime::entry(key).is_some() || native_body(key)
}

/// `str.show`, `character.equal`, `bool.compare` and their six siblings.
///
/// `semantics/builtins.rs` declares `equal`, `compare`, `show` and `hash` on
/// **every** primitive, and `monomorphize::intrinsic_key` names each after the
/// type's own module — so `Str`'s live under `str.`, `Char`'s under
/// `character.` and `Bool`'s under `bool.`, while the numeric ones are three
/// segments under `number.` because `core/number` defines a dozen types. One rule,
/// two spellings, and this is the half of it `numeric_key` does not cover.
///
/// `str.equal`, `str.compare` and `str.hash` are absent because the archive has
/// bodies for all three and [`runtime::ENTRIES`] is where a body goes.
pub(super) fn prim_leaf(key: &str) -> Option<(Prim, &str)> {
    if !prim_trait_op(key) || key == "character.toU32" {
        return None;
    }
    let (module, op) = key.split_once('.')?;
    let prim = match module {
        "str" => Prim::Str,
        "character" => Prim::Char,
        _ => Prim::Bool,
    };
    Some((prim, op))
}

/// The intrinsics this backend emits as instructions rather than as a call.
///
/// The same list [`Unit::open_coded`] matches on, asked ahead of time. Each is
/// here because a call would fetch a word the backend already has the address
/// of; `str.concat` is the one that is a real body, and it is generated because
/// it is one allocation and two `memcpy`s and a `ccc` call per interpolation
/// would cost more than it saves.
pub(super) fn open_coded_key(key: &str) -> bool {
    matches!(
        key,
        "str.concat"
            | "str.concatRoom"
            | "str.format"
            | "str.length"
            | "str.utf8Length"
            | "list.length"
            | "list.empty"
            | "host_testing.alloc"
            | "host_testing.TestAllocator.allocate"
            // `core/alloc`'s copy-out, which is the per-type copy glue and a
            // spill around it — no runtime table row (G5, `Unit::copy_out`).
            | "alloc.copyOut"
            | "testing_assert.report"
            | "testing_assert.failWith"
            | "testing_assert.failExpected"
            | "testing_assert.reportShown"
            | "testing_assert.failExpectedShown"
            // A `Char` **is** a `U32` (`character.buri`: "Exact: every
            // `Char` is a `U32`"), so this is the identity on the register.
            // The debug backend has had it since its list was written; here it
            // was absent, and `core/character`'s eight arriving in the runtime
            // table is what made the absence reachable — `data/strings.buri`
            // and `text/json.buri` both call it right beside a classifier.
            | "character.toU32"
    ) || char_of(key)
}

// ---------------------------------------------------------------------------
// The emitted entry point
// ---------------------------------------------------------------------------

/// The thread entry's parameters: the caller's record and where to put the
/// answer (`backend/task_thread.rs`).
fn thread_params(ctx: &Context) -> [BasicMetadataTypeEnum<'_>; 2] {
    let ptr = ctx.ptr_type(inkwell::AddressSpace::default());
    [ptr.into(), ptr.into()]
}

/// The thread entry signature as an LLVM function type: `void(ptr, ptr)`.
fn thread_fn_type<'ctx>(
    ctx: &'ctx Context,
    params: &[BasicMetadataTypeEnum<'ctx>],
) -> FunctionType<'ctx> {
    ctx.void_type().fn_type(params, false)
}

impl<'ctx, 'a> Unit<'ctx, 'a> {
    /// `buri_rt_frames_are_per_thread()`, in both emitted entry points.
    ///
    /// A Buri frame here is a machine frame — `middle::layout`'s locals area
    /// becomes `alloca`s in an ordinary LLVM function — so a thread that
    /// enters Buri code brings its own, and `Tasks.parallel` may run two steps
    /// at once. The frame-threaded backend emits no such call and must not
    /// until each thread owns a Buri stack: `runtime::FRAMES_PER_THREAD` is
    /// where the difference is argued, and `cli/runtime/lib.rs` §6 is the
    /// contract.
    ///
    /// It is the one call in §6's list that is *optional*, so an entry point
    /// that lost it would be a program whose tasks stopped overlapping — slow,
    /// never wrong.
    fn declare_frames_are_per_thread(&mut self, b: At<'ctx>) {
        let f = self.declare_rt(runtime::FRAMES_PER_THREAD, &[], None);
        self.call_c(b, f, &[]);
    }

    /// `buri_rt_values_may_cross_tasks()`, in both emitted entry points, and
    /// **only** for a program that can fan out (`runtime::shares_counts`).
    ///
    /// It says that this program's forks read `buri_rt_shared_mask`
    /// ([`Unit::shared_mask`]), which is what lets the runtime begin
    /// sharing at its first fan-out rather than at startup. It goes right after
    /// `buri_rt_argv_init`, before any Buri code runs, and
    /// `runtime::VALUES_MAY_CROSS_TASKS` is where the rest of the contract is
    /// written down.
    fn declare_values_may_cross_tasks(&mut self, b: At<'ctx>) {
        if !self.shares {
            return;
        }
        let f = self.declare_rt(runtime::VALUES_MAY_CROSS_TASKS, &[], None);
        self.call_c(b, f, &[]);
    }

    /// `int main(int, char**)`, the calls `cli/runtime/lib.rs` §6 names, and
    /// SPEC's `Result<(), Str>` contract.
    ///
    /// ```c
    /// int main(int argc, char** argv) {
    ///     buri_rt_argv_init(argc, argv);
    ///     return buri_rt_main_on_stack(buri$main);
    /// }
    /// int buri$main(void) {
    ///     buri_rt_frames_are_per_thread();
    ///     r = buri_main();
    ///     buri_rt_flush();
    ///     if (tag(r) != Ok) { eprintln(payload(r)); buri_rt_flush(); return 1; }
    ///     return 0;
    /// }
    /// ```
    ///
    /// `.Ok(())` exits 0; `.Err(msg)` prints `msg` to standard error and exits
    /// 1 — byte for byte what the JavaScript backend does
    /// (`js/generate.rs:300-310`), because a program's exit status must not
    /// depend on which backend built it.
    /// **`void buri$thread$main(void *state, void *out)`** — the C door into
    /// one root, for a caller that is not this artifact's own `main`.
    ///
    /// `backend/task_thread.rs` is the signature and the argument order; this is
    /// the LLVM half of it, and it is a `ccc` wrapper in front of the `fastcc`
    /// body and nothing else. What the stencil door spends nine instructions
    /// on — asking `buri_rt_stack_acquire` for a Buri data stack no kernel
    /// guards — has no counterpart here, and should not: a frame in this
    /// backend *is* the machine's, and a thread's machine stack is the
    /// OS's and already guarded on the side it grows towards.
    ///
    /// That asymmetry is the reason the signature is written down in a third
    /// file. The two doors are two different programs behind one C type, and
    /// the only thing that keeps them substitutable is that neither one spells
    /// the type itself.
    ///
    /// **External linkage**, unlike [`Unit::entry_thunk`]'s private one: this
    /// is a name something outside the artifact looks up. `-dead_strip` deletes
    /// it from a Mach-O program that never references it, so a single-threaded
    /// artifact pays nothing for it there. On ELF that depends on the door
    /// having a section of its own to be collected — `--gc-sections` collects
    /// sections, not symbols — and neither backend asks for one today, which
    /// `tests/native/stencil.rs`'s thread-door test measures at 84 and 128
    /// bytes for the stencil emitter rather than assuming either way.
    ///
    /// `state` is passed and not read — `task_thread.rs` says why the parameter is
    /// fixed before the caller that fills it exists. A root takes nothing
    /// ([`ir::Root`]), so the door passes it nothing.
    pub fn thread_door(&mut self, root: ir::Root, symbol: &str) {
        let sig = self.func(root.func()).sig.clone();
        let callee = self.declare(root.func());
        let ctx = self.ctx;
        let door = build::Declared::add(
            &self.module,
            symbol,
            thread_params(ctx),
            |ps| thread_fn_type(ctx, ps),
            Linkage::External,
        );
        let out = door.params()[task_thread::OUT];
        let door = door.value();
        self.platform_abi(door);
        let block = self.ctx.append_basic_block(door, "entry");
        let b = At::end_of(self.builder, block);

        let machine = self.machine_of(&sig);
        let rets = repr::ir_slots(&mut self.reprs, self.program, sig.ret);
        let answer = self.machine_call(b, Callee::Direct(callee), &machine, &rets, Vec::new());

        // The return area goes through `out`, in the slots this backend
        // returns it in — the same `store_value` the step entry thunk writes
        // its answer with, because it is the same question.
        if let Some(answer) = answer {
            let align = self.ret_align(&sig);
            self.store_value(b, ptr(out), &rets, align, answer);
        }
        b.ret_void();
    }

    /// The alignment a signature's return area wants, for the one store that
    /// needs to know.
    ///
    /// An aggregate's is `middle::layout`'s; anything else is a word, which is
    /// the widest a scalar slot in a return position is.
    fn ret_align(&mut self, sig: &ir::Signature) -> u32 {
        match sig.ret {
            ir::Type::Agg(id) => self.reprs.of(self.program, id.id()).layout.align,
            _ => 8,
        }
    }

    pub fn entry_point(&mut self, main: ir::Main) {
        let callee = self.declare(main.root.func());
        let i32t = self.ctx.i32_type();
        let (shim, b) = self.main_shim();
        self.declare_values_may_cross_tasks(b);
        self.declare_frames_are_per_thread(b);

        let call = b.call_answering(callee, &[], "r");
        attrs::set_call_convention(call, attrs::FAST);
        let result = b.answer(call);

        let flush = self.declare_rt(runtime::FLUSH, &[], None);
        self.call_c(b, flush, &[]);

        // The result type is `Result<(), Str>`. Its shape comes from the
        // layout table like every other enum's, so a change to the encoding
        // moves this with it.
        let returned = self.declare_rt(runtime::RETURNED, &[], None);
        let e = main.ret;
        let layout = self.reprs.of_enum(self.program, e);
        let message_at = layout
            .variants
            .get(VariantId::ERR)
            .get(FieldId::FIRST)
            .bytes();
        let enum_repr = layout.repr.clone();
        let tag = int(self.tag_of(b, e, result));
        let ok = self.ctx.append_basic_block(shim, "ok");
        let err = self.ctx.append_basic_block(shim, "err");
        let is_ok = b.icmp(IntPredicate::EQ, tag, i32t.const_zero(), "isok");
        b.cond_br(is_ok, ok, err);

        b.to_end(err);
        // `.Err`'s message, its one field.
        let message = self.payload_of(b, &enum_repr, message_at, &repr::STR, result);
        let argv: Vec<BasicMetadataValueEnum<'ctx>> = repr::disassemble_n::<3>(b, message)
            .into_iter()
            .map(Into::into)
            .collect();
        let types: Vec<BasicMetadataTypeEnum<'ctx>> = argv
            .iter()
            .map(|a| metadata_type_of(self.ctx, *a))
            .collect();
        let eprintln = self.declare_rt("buri_rt_host_stderr_eprintln", &types, None);
        self.call_c(b, eprintln, &argv);
        self.call_c(b, flush, &[]);
        b.ret(i32t.const_int(1, false));

        b.to_end(ok);
        self.call_c(b, returned, &[]);
        b.ret(i32t.const_zero());
    }

    /// `main(argc, argv)`, which hands the process's arguments to the runtime
    /// and then runs `buri$main` on a stack of the runtime's
    /// (`runtime::MAIN_ON_STACK`), answering what it answers. Answers
    /// `buri$main`, `int (void)`, and the builder in its empty entry block.
    ///
    /// ```c
    /// int main(int argc, char** argv) {
    ///     buri_rt_argv_init(argc, argv);
    ///     return buri_rt_main_on_stack(buri$main);
    /// }
    /// ```
    fn main_shim(&mut self) -> (FunctionValue<'ctx>, At<'ctx>) {
        let i32t = self.ctx.i32_type();
        let params = [i32t.into(), self.ptr_ty().into()];
        let shim = build::Declared::add(
            &self.module,
            "main",
            params,
            |ps| i32t.fn_type(ps, false),
            Linkage::External,
        );
        attrs::set_convention(shim.value(), attrs::C);
        let program = build::Declared::add(
            &self.module,
            "buri$main",
            [],
            |ps| i32t.fn_type(ps, false),
            Linkage::Internal,
        )
        .value();
        attrs::set_convention(program, attrs::C);

        let block = self.ctx.append_basic_block(shim.value(), "entry");
        let b = At::end_of(self.builder, block);
        let argv_init = self.declare_rt(runtime::ARGV_INIT, &params, None);
        let [argc, argv] = shim.params();
        self.call_c(b, argv_init, &[argc.into(), argv.into()]);
        let on_stack = self.declare_rt(
            runtime::MAIN_ON_STACK,
            &[self.ptr_ty().into()],
            Some(i32t.into()),
        );
        let address = program.as_global_value().as_pointer_value();
        let answer = self.call_c(b, on_stack, &[address.into()]);
        b.ret(b.answer(answer));

        let block = self.ctx.append_basic_block(program, "entry");
        (program, At::end_of(self.builder, block))
    }

    /// The `main` of a **test binary**: every `test` block, in order.
    ///
    /// `stencil/asm.rs::test_entry` is the same statements for the same
    /// reason: a failed assertion is an abort (SPEC 6.9 leaves nothing to
    /// catch), so one process reports at most one failure and `buri test`
    /// assembles a suite's report across as many processes as it has failures.
    /// `buri_rt_test_enter(i)` answers 0 for a block a previous process already
    /// reported, which is what makes the re-run cheap and what tells the
    /// runtime which block an abort belongs to.
    ///
    /// A `test` body answers `()`, so there is nothing to inspect between calls;
    /// `cli/runtime/testing.rs` states the protocol and
    /// `commands/test.rs::run_native` drives it.
    pub fn test_entry_point(&mut self, tests: &[ir::Root]) {
        let i32t = self.ctx.i32_type();
        let (shim, b) = self.main_shim();
        self.declare_values_may_cross_tasks(b);
        self.declare_frames_are_per_thread(b);
        let word = self.ctx.i64_type();
        for (i, test) in tests.iter().enumerate() {
            let callee = self.declare(test.func());
            let enter = self.declare_rt(runtime::TEST_ENTER, &[word.into()], Some(i32t.into()));
            let index = word.const_int(i as u64, false);
            let answer = self.call_c(b, enter, &[index.into()]);
            let run = int(b.answer(answer));
            let cond = b.icmp(IntPredicate::NE, run, i32t.const_zero(), "asked");
            let body = self.ctx.append_basic_block(shim, "test.run");
            let next = self.ctx.append_basic_block(shim, "test.next");
            b.cond_br(cond, body, next);
            b.to_end(body);
            let call = b.call(callee, &[]);
            attrs::set_call_convention(call, attrs::FAST);
            b.br(next);
            b.to_end(next);
        }
        let flush = self.declare_rt(runtime::FLUSH, &[], None);
        self.call_c(b, flush, &[]);
        b.ret(i32t.const_zero());
    }
}

// ---------------------------------------------------------------------------
// What emission will find, for the whole program at once
// ---------------------------------------------------------------------------

/// [`Observed`] for every function, as a fixpoint over the call graph.
///
/// Two things make this necessary rather than a refinement.
///
/// **Soundness across units.** A function is *declared* in every unit that
/// calls it and *defined* in one, and LLVM reasons about a call from the
/// declaration. If the two carried different `memory(...)` bits, a caller in
/// unit B would optimize against a promise unit A's definition does not keep,
/// and no linker would notice. So the answer has to be a property of the
/// program rather than of whichever unit is being emitted.
///
/// **Soundness across calls.** `rc.rs`'s purity fixpoint misses two things
/// (`attrs.rs`'s header has them): only `Array` and `Template` raise
/// `Allocating`, so a struct literal that allocates leaves a function `Pure`;
/// and an inline `ExprKind::Intrinsic` raises purity but never `aborts`. Those
/// have to be found *and then propagated*, because a caller of a function that
/// allocates allocates too — a local scan would let `f` claim `memory(none)`
/// while the `g` it calls builds a list.
///
/// The lattice is three booleans that only ever go from `false` to `true`, so
/// the loop terminates in at most one pass per call-graph level.
///
/// **It has to find everything emission finds.** The definition's attributes
/// are written from this table joined with what its body emitted, but every
/// *declaration* is written from this table alone. A bit only emission finds
/// is a definition and its declarations disagreeing — the first paragraph's
/// miscompile. `ui/node`'s `empty()` was one: `Node(.Empty)` boxes its
/// payload, which only emission knew, so every other unit declared it
/// `memory(none)` and LLVM folded two calls into one block that was then
/// released twice.
pub fn observe(program: &ir::Program, boxes: &Boxes<'_>) -> Dense<FuncIdx, Observed> {
    let shares = runtime::shares_counts(program);
    let mut out: Dense<FuncIdx, Observed> = program
        .funcs
        .iter()
        .map(|f| match &f.body {
            // A function the backend does not define is a runtime import: the
            // world, as far as this compilation can tell.
            ir::Body::Runtime(_) => Observed::opaque(),
            ir::Body::Code(code) => {
                let mut o = local(code, boxes);
                // In a program that can fan out, every count's fork also reads
                // `buri_rt_shared_mask` (`Unit::shared_mask`), which is
                // neither argument memory nor the allocator's. A count of
                // anything else already raised `reads_far`.
                if shares && o.writes_args {
                    o.reads_far = true;
                }
                o
            }
        })
        .collect();

    // The two bits whose seed is a property of the graph rather than of a body.
    for (o, cycles) in out.iter_mut().zip(reaches_a_cycle(program)) {
        o.may_diverge |= cycles;
        o.recurses = cycles;
    }

    let mut changed = true;
    while changed {
        changed = false;
        for (i, f) in program.funcs.entries() {
            let Some(code) = f.code() else { continue };
            let mut here = *out.get(i);
            let before = key(here);
            for block in code.blocks() {
                for inst in &block.insts {
                    if let ir::Inst::Call { func, .. } = inst {
                        here.join(*out.get(*func));
                    }
                }
            }
            if before != key(here) {
                changed = true;
            }
            *out.get_mut(i) = here;
        }
    }
    out
}

/// The eight bits, as a tuple, so the fixpoint's "did anything change" is one
/// comparison that a new bit cannot be left out of by accident.
fn key(o: Observed) -> (bool, bool, bool, bool, bool, bool, bool, bool) {
    (
        o.allocates,
        o.aborts,
        o.opaque,
        o.writes_args,
        o.reads_far,
        o.writes_far,
        o.may_diverge,
        o.recurses,
    )
}

/// The nodes of a directed graph that can reach a **cycle** — every member of
/// one, and everything with a path into one.
///
/// A peel, which is Kahn's algorithm read from the far end: a node every one of
/// whose successors has already been peeled off cannot reach a cycle, so peel it
/// and repeat. What is left when nothing more will peel is exactly the set that
/// can reach one — a self-edge keeps a node in its own count so it never peels,
/// the two members of a two-cycle keep each other in, and every predecessor of
/// either keeps a count above zero. Each edge is walked once.
///
/// Repeated edges are one edge: the peel counts *distinct* successors, because
/// the same edge twice would need two peels and the second never comes. A
/// successor this graph has no node for is dropped, and both callers say why
/// that is their conservative direction.
pub(super) fn reaches_a_cycle_in(successors: &[Vec<usize>]) -> Vec<bool> {
    // The graph's own ids, so that every table below is read by one it minted.
    let nodes: Dense<Node, &Vec<usize>> = successors.iter().collect();
    let ids: Vec<Node> = nodes.ids().collect();
    let succs: Dense<Node, Vec<Node>> = nodes.map(|succ| {
        let mut mine: Vec<Node> = succ.iter().filter_map(|s| ids.get(*s).copied()).collect();
        mine.sort_unstable();
        mine.dedup();
        mine
    });
    let mut preds: Dense<Node, Vec<Node>> = nodes.map(|_| Vec::new());
    for (i, mine) in succs.entries() {
        for s in mine {
            preds.get_mut(*s).push(i);
        }
    }
    // How many of each node's successors are still unpeeled. A node is peeled
    // once this is zero, and a node on or before a cycle never gets there.
    let mut remaining: Dense<Node, usize> = succs.map(Vec::len);
    let mut work: Vec<Node> = remaining
        .entries()
        .filter(|(_, left)| **left == 0)
        .map(|(i, _)| i)
        .collect();
    while let Some(i) = work.pop() {
        for &p in preds.get(i) {
            let left = remaining.get_mut(p);
            *left = left.saturating_sub(1);
            if *left == 0 {
                work.push(p);
            }
        }
    }
    remaining.iter().map(|left| *left > 0).collect()
}

/// A node of the graph [`reaches_a_cycle_in`] peels. Only its tables mint one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Node(usize);

impl DenseId for Node {
    fn from_index(i: usize, _: Mint) -> Self {
        Node(i)
    }

    fn to_index(self) -> usize {
        self.0
    }
}

/// Which functions can reach a cycle in the **call graph** — the seed of
/// [`Observed::may_diverge`].
///
/// [`observe`]'s fixpoint cannot answer this and must not be asked to. It starts
/// each function at what a local scan found and joins its callees' answers
/// upwards, which is a *least* fixpoint: a self-recursive function whose local
/// scan found nothing would have nothing joined into it and would converge on
/// "proven to return", which is the miscompile [`Observed::may_diverge`] exists
/// to stop. So the seeds have to be right before that loop runs, and this is
/// what makes them right.
///
/// The edges are `Inst::Call` — the fixpoint's own edges — plus `DecRef`'s
/// `drop`, which is a call this backend emits and the fixpoint does not follow.
/// It does not have to: a `DecRef` sets `opaque`, which already disqualifies the
/// function. The edge is here so that what the peel walks is the call graph
/// rather than most of it. An index this program has no function for is dropped,
/// which costs nothing: `observe` answers `Observed::opaque` for one, and that
/// carries `may_diverge` anyway.
fn reaches_a_cycle(program: &ir::Program) -> Vec<bool> {
    let callees: Vec<Vec<usize>> = program
        .funcs
        .iter()
        .map(|f| {
            let mut mine: Vec<usize> = Vec::new();
            let Some(code) = f.code() else { return mine };
            for block in code.blocks() {
                for inst in &block.insts {
                    if let ir::Inst::Call { func, .. } = inst {
                        mine.push(func.index());
                    }
                }
            }
            mine
        })
        .collect();
    reaches_a_cycle_in(&callees)
}

/// Which values are *based on* one of this function's parameters, in the sense
/// LangRef's **Pointer Aliasing Rules** define — which is the sense `argmem`
/// is defined in, so it is the one that decides whether an `incref`'s store at
/// `p - 16` is a write to argument memory.
///
/// LangRef's relation is `getelementptr`, `bitcast` and `inttoptr`, closed
/// transitively. Two things follow that are not obvious from the source:
///
///  * **A register projection keeps it.** A `Str` parameter is three LLVM
///    parameters; `bind_entry_params` binds them, and
///    `GetField`/`GetPayload` disassemble and reassemble the same SSA values
///    without touching memory. So a field of a parameter *is* a parameter, and
///    a pointer shifted out of a tagged enum's payload blob comes back through
///    an `inttoptr`, which LangRef makes based on everything that fed it.
///  * **A load loses it.** `ArrayGet` reads an element out of a block; the
///    result points at a *different* object, and no rule in LangRef's list
///    reaches it from the array. Counting it is a write to the default
///    location, not to `argmem` — which is exactly what `opt
///    -passes=function-attrs` answers for the same shape.
///
/// A block parameter takes the **conjunction** of its incoming arguments, which
/// is a meet rather than a join, so this fixpoint descends from an optimistic
/// start instead of ascending from a pessimistic one. That matters for every
/// counted function in the language and not as a corner case:
/// `middle::tail_calls` rewrites self-recursion into a loop, so a parameter a
/// leaf function counts arrives at the `incref` as a *loop header's* parameter
/// whose incoming values are the entry parameter and itself.
///
/// **A boxed field is a load too.** A projection out of a member
/// `middle::layout` keeps behind a box reads the box (`Unit::get_field`), so
/// what it yields is no more based on the parameter than an element is.
fn argument_based(code: &ir::Code, boxes: &Boxes<'_>) -> ir::PerValue<bool> {
    let mut based = code.per_value(true);
    let set = |based: &mut ir::PerValue<bool>, v: ir::ValueId, to: bool, changed: &mut bool| {
        let slot = based.get_mut(v);
        if *slot && !to {
            *slot = false;
            *changed = true;
        }
    };
    let mut operands: Vec<ir::ValueId> = Vec::new();
    let mut changed = true;
    while changed {
        changed = false;
        for block in code.blocks() {
            for inst in &block.insts {
                match inst {
                    // A block this function allocated, or one a callee handed
                    // back. Both are ordinary program memory the caller cannot
                    // name, which is the *default* location and not `argmem`.
                    ir::Inst::MakeArray { dest, .. }
                    | ir::Inst::MakeClosure { dest, .. }
                    | ir::Inst::ArrayAlloc { dest, .. }
                    | ir::Inst::ArrayPrefix { dest, .. } => {
                        set(&mut based, *dest, false, &mut changed);
                    }
                    // A load: see the header.
                    ir::Inst::ArrayGet { dest, .. } => {
                        set(&mut based, *dest, false, &mut changed);
                    }
                    ir::Inst::GetField { dest, .. } | ir::Inst::GetPayload { dest, .. }
                        if boxes.unboxes(inst) =>
                    {
                        set(&mut based, *dest, false, &mut changed);
                    }
                    ir::Inst::MakeEnum { dest, .. } if boxes.boxes(inst) => {
                        set(&mut based, *dest, false, &mut changed);
                    }
                    ir::Inst::ShowPrim { dest, .. }
                    | ir::Inst::Unbox { dest, .. }
                    | ir::Inst::Call { dest, .. }
                    | ir::Inst::CallIndirect { dest, .. }
                    | ir::Inst::CallIntrinsic { dest, .. } => {
                        set(&mut based, *dest, false, &mut changed);
                    }
                    ir::Inst::Parallel(p) => set(&mut based, p.dest, false, &mut changed),
                    ir::Inst::Handover(h) => set(&mut based, h.dest, false, &mut changed),
                    // Everything else either produces a scalar — which is
                    // never counted, so its verdict is read by nobody — or
                    // assembles registers out of values already classified
                    // here. `Inst::MakeStruct`, `Inst::MakeEnum`,
                    // `Inst::GetField`, `Inst::GetPayload` and
                    // `Inst::ArraySlice` are that second group: the
                    // conjunction below is what carries the verdict through
                    // them, because a struct built from a parameter's pieces
                    // holds a parameter's pointers.
                    _ => {
                        operands.clear();
                        inst.operands(&mut operands);
                        let all = operands.iter().all(|u| *based.get(*u));
                        if !all {
                            for d in inst.results() {
                                set(&mut based, *d, false, &mut changed);
                            }
                        }
                    }
                }
            }
        }
        // The entry block's parameters are the function's, and nothing branches
        // to the entry (`ir::Code`), so they are the fixed point's floor.
        let mut all = code.per_value(true);
        for t in code.blocks().iter().flat_map(|b| b.term.targets()) {
            for (p, a) in code.get(t.block).params.iter().zip(&t.args) {
                *all.get_mut(*p) &= *based.get(*a);
            }
        }
        for (_, block) in code.iter().skip(1) {
            for p in &block.params {
                set(&mut based, *p, *all.get(*p), &mut changed);
            }
        }
    }
    based
}

/// Which IR instructions go through a box: the members `middle::layout` keeps
/// behind an indirection. Building one allocates the box
/// and reading one loads out of it, and neither is visible in the IR — it is
/// [`Reprs::boxes`]'s answer, asked here without the slots so that [`observe`]
/// and the emitter answer it alike.
pub struct Boxes<'a> {
    program: &'a ir::Program,
    tables: &'a Tables,
    layouts: &'a Layouts<'a>,
}

impl<'a> Boxes<'a> {
    pub fn new(program: &'a ir::Program, tables: &'a Tables, layouts: &'a Layouts<'a>) -> Self {
        Boxes {
            program,
            tables,
            layouts,
        }
    }

    /// Whether a `MakeStruct` or `MakeEnum` puts a member in a box.
    fn boxes(&self, inst: &ir::Inst) -> bool {
        match inst {
            ir::Inst::MakeStruct { ty, .. } => {
                let owner = self.program.type_info(ty.id()).ty;
                self.program
                    .types
                    .fields(*ty)
                    .iter()
                    .any(|f| self.layouts.boxes(&owner, f))
            }
            ir::Inst::MakeEnum { ty, variant, .. } => {
                let head = self.program.types.enum_head(*ty);
                if self.layouts.is_pointer_niche(&head.ty) {
                    return head.payloads(self.tables, *variant).next().is_some();
                }
                head.payloads(self.tables, *variant)
                    .any(|(_, f)| self.layouts.boxes(&head.ty, &f))
            }
            _ => false,
        }
    }

    /// Whether a `GetField` or `GetPayload` reads a member out of its box.
    fn unboxes(&self, inst: &ir::Inst) -> bool {
        match inst {
            ir::Inst::GetField { ty, field, .. } => {
                let owner = self.program.type_info(ty.id()).ty;
                let f = self.program.types.field(*ty, *field);
                self.layouts.boxes(&owner, &f)
            }
            ir::Inst::GetPayload {
                ty, variant, field, ..
            } => {
                let head = self.program.types.enum_head(*ty);
                if self.layouts.is_pointer_niche(&head.ty) {
                    return true;
                }
                let f = head.payload(self.tables, *variant, *field);
                self.layouts.boxes(&head.ty, &f)
            }
            _ => false,
        }
    }
}

/// One `GetField` or `GetPayload`: the aggregate, and the member it reads.
type Projection = (ir::ValueId, Member);

/// Deferred `IncRef`s of a `PointerNiche` enum's payload fields fused into its
/// immediately following `DecRef`.
struct NicheUnpack {
    agg: ir::ValueId,
    e: ir::EnumTy,
    variant: VariantId,
    payload_size: u32,
    payload_align: u32,
    taken: Vec<(FieldId, ir::ValueId)>,
}

/// The member a projection reads: a record's field, or a field of one
/// variant of an enum.
#[derive(Clone, Copy)]
enum Member {
    Field(ir::RecTy, FieldId),
    Payload(ir::EnumTy, VariantId, FieldId),
}

/// Whether a list a splice just wrote in place still has a count of one after
/// `inst`: an instruction that only reads or computes takes no count on it.
fn keeps_sole(inst: &ir::Inst) -> bool {
    matches!(
        inst,
        ir::Inst::Const { .. }
            | ir::Inst::Unary { .. }
            | ir::Inst::Binary { .. }
            | ir::Inst::GetField { .. }
            | ir::Inst::GetPayload { .. }
            | ir::Inst::GetTag { .. }
            | ir::Inst::ArrayLen { .. }
    )
}

/// Every `GetField` and `GetPayload` in a body, by the value it defines.
fn projections(code: &ir::Code) -> Map<usize, Projection> {
    let mut out = Map::default();
    for inst in code.blocks().iter().flat_map(|b| &b.insts) {
        match inst {
            ir::Inst::GetField {
                dest,
                agg,
                ty,
                field,
            } => {
                out.insert(dest.index(), (*agg, Member::Field(*ty, *field)));
            }
            ir::Inst::GetPayload {
                dest,
                agg,
                ty,
                variant,
                field,
            } => {
                let member = Member::Payload(*ty, *variant, *field);
                out.insert(dest.index(), (*agg, member));
            }
            _ => {}
        }
    }
    out
}

/// Whether an instruction can't touch a count: no call, no allocation, no
/// store. An `incref` and a `decref` with only these between them can cancel
/// (`Unit::cancelled_counts`).
/// The pushes in `code` whose list is dropped next, before any instruction
/// that can count: their answers are held once from there on, whichever
/// way the push went. `pushed` answers a push's list and answer.
fn dropped_after_push(
    code: &ir::Code,
    pushed: impl Fn(&ir::Inst) -> Option<(ir::ValueId, ir::ValueId)>,
) -> Set<ir::ValueId> {
    let mut out = Set::default();
    for block in code.blocks() {
        for (i, inst) in block.insts.iter().enumerate() {
            let Some((list, dest)) = pushed(inst) else {
                continue;
            };
            let next = block
                .insts
                .iter()
                .skip(i.saturating_add(1))
                .find(|n| !cannot_count(n));
            if matches!(next, Some(ir::Inst::DecRef { value }) if *value == list) {
                out.insert(dest);
            }
        }
    }
    out
}

/// For each instruction, the value whose `decref` [`Function::lent`] carries
/// to from it: the first later instruction that can count, where it is a
/// `decref` the block emits, and every instruction between is one the lent
/// flag passes ([`cannot_count`]) and the block emits too.
fn drops_next(
    insts: &[ir::Inst],
    cancelled: &[bool],
    lends: &Map<usize, Option<usize>>,
) -> Vec<Option<ir::ValueId>> {
    let mut out = Vec::with_capacity(insts.len());
    // What an instruction at `k` hands on to the one before it.
    let mut next = None;
    for (k, inst) in insts.iter().enumerate().rev() {
        out.push(next);
        next = if cancelled.get(k) == Some(&true) || lends.get(&k) == Some(&None) {
            None
        } else if cannot_count(inst) {
            next
        } else if let ir::Inst::DecRef { value } = inst {
            Some(*value)
        } else {
            None
        };
    }
    out.reverse();
    out
}

/// How often a splice's runtime call runs ([`Unit::splice_slow`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Slow {
    /// On most calls.
    Likely,
    /// On some: the list may be held elsewhere.
    Cold,
    /// Only when the list runs out of room, through a helper that saves
    /// the registers it clobbers ([`attrs::PRESERVE_MOST`]).
    Rare,
}

fn cannot_count(inst: &ir::Inst) -> bool {
    match inst {
        ir::Inst::Const { .. }
        | ir::Inst::Unary { .. }
        | ir::Inst::GetField { .. }
        | ir::Inst::GetPayload { .. }
        | ir::Inst::GetTag { .. }
        | ir::Inst::ArrayLen { .. } => true,
        ir::Inst::Binary { prim, .. } => !matches!(prim, Prim::Str | Prim::Template),
        _ => false,
    }
}

/// What one body holds, before anything is propagated into it.
fn local(code: &ir::Code, boxes: &Boxes<'_>) -> Observed {
    let mut o = Observed::clean();
    let based = argument_based(code, boxes);
    let from_args = |v: &ir::ValueId| *based.get(*v);
    for block in code.blocks() {
        for inst in &block.insts {
            match inst {
                // One allocation, from `buri_rt_alloc` — which is inaccessible
                // memory.
                ir::Inst::MakeArray { .. } | ir::Inst::ArrayAlloc { .. } => o.allocates = true,
                // A store into a block this function allocated, and a copy out
                // of one: the default location, as an `incref` of a value it
                // did not receive is.
                ir::Inst::ArraySet { .. } => o.writes_far = true,
                ir::Inst::ArrayPrefix { .. } => {
                    o.allocates = true;
                    o.reads_far = true;
                    o.writes_far = true;
                }
                ir::Inst::MakeClosure { env: Some(_), .. } => o.allocates = true,
                // A struct or a variant with a member behind a box allocates
                // the box (`Unit::make_record`, `Unit::make_enum`).
                ir::Inst::MakeStruct { .. } | ir::Inst::MakeEnum { .. } => {
                    if boxes.boxes(inst) {
                        o.allocates = true;
                    }
                }
                // Reading a boxed member loads out of the box, which is
                // argument memory only when the box is a parameter's.
                ir::Inst::GetField { agg, .. } | ir::Inst::GetPayload { agg, .. } => {
                    if boxes.unboxes(inst) && !from_args(agg) {
                        o.reads_far = true;
                    }
                }
                // The runtime, which may free the list or write into it.
                ir::Inst::ArraySlice { owned: true, .. } => o.join(Observed::opaque()),
                // A fresh block, and a retain of every element it copies —
                // counts reached through loads (`Unit::array_slice`).
                ir::Inst::ArraySlice { owned: false, .. } => {
                    o.allocates = true;
                    o.reads_far = true;
                    o.writes_far = true;
                }
                ir::Inst::Abort { .. } => o.aborts = true,
                // SPEC 6.2: integer division by zero aborts. Float division is
                // an infinity and does not.
                ir::Inst::Binary { op, prim, .. } if op.may_abort() => {
                    if !prim.is_float() {
                        o.aborts = true;
                    }
                }
                ir::Inst::Unary {
                    op: ir::UnOp::Neg,
                    prim,
                    ..
                } if prim.prim().is_signed() => o.aborts = true,
                // A host capability, and a `decref` whose free path calls the
                // allocator, are both the world. All of it, as a runtime callee
                // is in [`observe`]: an intrinsic or a closure may grow a list
                // it was handed in place, which is a write through the caller's
                // parameter, and `readonly` reads `writes_args` alone.
                ir::Inst::CallIntrinsic { .. }
                | ir::Inst::CallIndirect { .. }
                | ir::Inst::Parallel(_)
                | ir::Inst::Handover(_) => {
                    o.join(Observed::opaque());
                }
                // Both are runtime calls once emitted — `Unit::string_binary`
                // and `Unit::show_prim` — and are the world for the same reason.
                ir::Inst::Binary {
                    prim: Prim::Str | Prim::Template,
                    ..
                }
                | ir::Inst::ShowPrim { .. } => o.join(Observed::opaque()),
                // A count is memory, and *which* memory decides the attribute
                // — see [`argument_based`]. `decref` keeps `opaque` on top of
                // that for its free path, which goes back to the allocator
                // through glue this scan cannot see.
                ir::Inst::IncRef { value } => {
                    if from_args(value) {
                        o.writes_args = true;
                    } else {
                        o.reads_far = true;
                        o.writes_far = true;
                    }
                }
                // A `decref` of the box, or its free.
                ir::Inst::Unbox { .. } => {
                    o.join(Observed::opaque());
                }
                ir::Inst::DecRef { value, .. } => {
                    o.opaque = true;
                    if from_args(value) {
                        o.writes_args = true;
                    } else {
                        o.reads_far = true;
                        o.writes_far = true;
                    }
                }
                // An element load out of a block this function allocated, or
                // out of one a callee returned, reads the default location.
                // Out of a parameter's block it is `argmem`, which
                // `memory(argmem: read)` already covers.
                ir::Inst::ArrayGet { array, .. } if !from_args(array) => {
                    o.reads_far = true;
                }
                _ => {}
            }
        }
    }
    // A cycle in the control-flow graph is a loop, and nothing in the IR bounds
    // a loop's trip count — see [`Observed::may_diverge`]. Asked as a *cycle*
    // and not as a back edge: `lower` emits blocks in whatever order it built
    // them, and "an edge that points earlier in the list" calls a nested `if`'s
    // join block a loop — which costs the attribute on every branchy function
    // in the program.
    let successors: Vec<Vec<usize>> = code
        .blocks()
        .iter()
        .map(|b| b.term.targets().map(|t| t.block.index()).collect())
        .collect();
    if reaches_a_cycle_in(&successors).iter().any(|c| *c) {
        o.may_diverge = true;
    }
    o
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Reverse postorder from the entry — see the module header.
///
/// Every block is reached: `lower` leaves no unreachable one behind
/// (`Code::retain_reachable`).
fn reverse_postorder(code: &ir::Code) -> Vec<ir::BlockId> {
    let mut seen = code.per_block(false);
    *seen.get_mut(ir::BlockId::ENTRY) = true;
    let mut post = Vec::with_capacity(code.blocks().len());
    // (block, how many successors have been taken), iterative so a deep CFG
    // cannot exhaust the stack.
    let mut work = vec![(ir::BlockId::ENTRY, 0usize)];
    while let Some((b, taken)) = work.pop() {
        match code.get(b).term.target(taken) {
            Some(t) => {
                work.push((b, taken.saturating_add(1)));
                let next = seen.get_mut(t.block);
                if !*next {
                    *next = true;
                    work.push((t.block, 0));
                }
            }
            None => post.push(b),
        }
    }
    post.reverse();
    post
}

/// The LLVM type of an argument already lowered to a metadata value.
///
/// `BasicMetadataValueEnum` has no `get_type`, and a runtime declaration needs
/// one per argument. Every argument this backend passes to a `buri_rt_*` entry
/// is a scalar leaf (`cli/runtime/lib.rs` §2 rule 1), so the three cases below
/// are the whole of it and the fallthrough answers `i64` rather than panicking.
fn metadata_type_of<'ctx>(
    ctx: &'ctx Context,
    v: BasicMetadataValueEnum<'ctx>,
) -> BasicMetadataTypeEnum<'ctx> {
    match v {
        BasicMetadataValueEnum::IntValue(i) => i.get_type().into(),
        BasicMetadataValueEnum::FloatValue(f) => f.get_type().into(),
        BasicMetadataValueEnum::PointerValue(p) => p.get_type().into(),
        BasicMetadataValueEnum::StructValue(s) => s.get_type().into(),
        _ => ctx.i64_type().into(),
    }
}

fn int_predicate(op: ir::BinOp, signed: bool) -> IntPredicate {
    match (op, signed) {
        (ir::BinOp::Eq, _) => IntPredicate::EQ,
        (ir::BinOp::Ne, _) => IntPredicate::NE,
        (ir::BinOp::Lt, true) => IntPredicate::SLT,
        (ir::BinOp::Lt, false) => IntPredicate::ULT,
        (ir::BinOp::Le, true) => IntPredicate::SLE,
        (ir::BinOp::Le, false) => IntPredicate::ULE,
        (ir::BinOp::Gt, true) => IntPredicate::SGT,
        (ir::BinOp::Gt, false) => IntPredicate::UGT,
        (_, true) => IntPredicate::SGE,
        (_, false) => IntPredicate::UGE,
    }
}

/// The **ordering** comparisons: a `NaN` operand answers `false` for every
/// relation, which is IEEE 754 and is what the JavaScript backend's `<` does
/// too. Equality is not here — SPEC 7.2 rules `NaN == NaN`, so `==` and `!=`
/// are [`Unit::float_equality`] and never a single predicate.
fn float_predicate(op: ir::BinOp) -> FloatPredicate {
    match op {
        ir::BinOp::Lt => FloatPredicate::OLT,
        ir::BinOp::Le => FloatPredicate::OLE,
        ir::BinOp::Gt => FloatPredicate::OGT,
        _ => FloatPredicate::OGE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The thread door is `void(ptr, ptr)`**, as LLVM prints the type it is
    /// emitted at — the signature `backend/task_thread.rs` fixes, and the one
    /// the frame-threaded door reads its argument registers by
    /// (`stencil/asm.rs`'s
    /// `the_door_saves_the_argument_register_the_shared_table_names`). A
    /// disagreement would be a `ccc` call made with the wrong number of
    /// arguments at run time.
    #[test]
    fn the_thread_door_is_two_pointers_and_no_answer() {
        let ctx = Context::create();
        let printed = thread_fn_type(&ctx, &thread_params(&ctx))
            .print_to_string()
            .to_string();
        assert_eq!(
            printed.split_whitespace().collect::<String>(),
            "void(ptr,ptr)"
        );
    }
}

#[cfg(test)]
mod cycles {
    use super::*;
    use crate::compiler::semantics::types::FuncIdx;
    use crate::diagnostics::Span;

    /// A program of `edges.len()` functions in which function `i` calls every
    /// index in `edges[i]` from its one block and does nothing else.
    /// [`reaches_a_cycle`] reads calls and nothing else, so this is the whole
    /// of what it needs.
    fn call_graph(edges: &[&[usize]]) -> ir::Program {
        let ids: Vec<FuncIdx> = std::iter::repeat_n((), edges.len())
            .collect::<crate::compiler::semantics::layered::Dense<FuncIdx, ()>>()
            .ids()
            .collect();
        let funcs = edges
            .iter()
            .enumerate()
            .map(|(i, callees)| {
                let mut code = ir::Code::new(&[]);
                let unit = code.value(ir::Type::Unit);
                let entry = code.get_mut(ir::BlockId::ENTRY);
                entry.insts = callees
                    .iter()
                    .map(|c| ir::Inst::Call {
                        dest: unit,
                        func: ids[*c],
                        args: Vec::new(),
                    })
                    .collect();
                entry.term = ir::Term::Return(unit);
                ir::Func {
                    symbol: format!("f{i}"),
                    debug_name: format!("f{i}"),
                    sig: ir::Signature {
                        params: Vec::new(),
                        ret: ir::Type::Unit,
                    },
                    facts: ir::Facts {
                        params: Vec::new(),
                        purity: ir::Purity::Pure,
                        can_abort: false,
                        lends: false,
                    },
                    env: false,
                    unit: 0,
                    body: ir::Body::Code(code),
                    span: Span::default(),
                }
            })
            .collect();
        ir::Program {
            funcs,
            units: vec![ir::Unit {
                name: "main".into(),
                funcs: ids.clone(),
            }],
            types: ir::TypeList::default(),
            crosses_tasks: false,
            cell_equal: Default::default(),
            intrinsics: Default::default(),
            runtimes: Default::default(),
            roots: ir::Roots::Tests(Vec::new()),
        }
    }

    /// A chain ends. A function that calls itself does not, and neither does
    /// anything that can reach one that does.
    #[test]
    fn a_chain_peels_and_a_cycle_does_not() {
        assert_eq!(
            reaches_a_cycle(&call_graph(&[&[1], &[2], &[]])),
            vec![false, false, false]
        );
        assert_eq!(reaches_a_cycle(&call_graph(&[&[0]])), vec![true]);
        // `0` and `1` are the cycle, `2` calls into it, `3` is off to the side.
        assert_eq!(
            reaches_a_cycle(&call_graph(&[&[1], &[0], &[1], &[]])),
            vec![true, true, true, false]
        );
    }

    /// The same edge twice is one edge. Without the dedup, `0` would need two
    /// peels of `1` and only ever get one, so a straight-line program would
    /// report a cycle and lose `willreturn` everywhere.
    #[test]
    fn a_repeated_call_is_one_edge() {
        assert_eq!(
            reaches_a_cycle(&call_graph(&[&[1, 1, 1], &[]])),
            vec![false, false]
        );
    }

    /// The two shapes a **back-edge** rule gets wrong, which is why this is a
    /// peel and not a comparison of indices. Both are what a control-flow
    /// graph looks like: [`local`] asks the same question of one, and `lower`
    /// numbers blocks in the order it built them rather than in any order a
    /// reader could rely on.
    #[test]
    fn an_edge_that_points_backwards_is_not_a_cycle() {
        // `0 -> 2 -> 1`, and nothing returns. A rule that called every edge
        // into a lower index a loop would call `0 -> 2`'s sibling one.
        assert_eq!(
            reaches_a_cycle_in(&[vec![2], vec![], vec![1]]),
            vec![false, false, false]
        );
        // A diamond — a nested `if` and its join — with the join *before* one
        // of its predecessors.
        assert_eq!(
            reaches_a_cycle_in(&[vec![2, 3], vec![], vec![1], vec![1]]),
            vec![false, false, false, false]
        );
    }
}
