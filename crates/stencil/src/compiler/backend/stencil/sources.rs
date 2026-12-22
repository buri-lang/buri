//! The stencil generators, and the library builder.
//!
//! Paper §5.1–5.3: "the stencil library is constructed from programmer-specified
//! stencil generators … templates are compiled by the Clang C++ compiler to
//! object code. The stencil library builder then extracts their binary code and
//! the linker relocation records". This file is the generator half — it writes C
//! rather than C++ because there is no template metaprogramming here, the
//! Cartesian product is expanded in Rust — and `stencil::extract` is the other
//! half.
//!
//! # The calling convention, and what it costs against the paper's
//!
//! The paper compiles stencils with **ghccc**, in which every parameter is in a
//! register and *every* register is caller-saved, so a continuation call is one
//! `jmp` and a pass-through parameter is zero instructions. Clang exposes ghccc
//! only to LLVM IR, not to C, and on this host (arm64-apple-darwin) it is not
//! available at all. `preserve_none`, the modern replacement, is X86-only in
//! clang 19.
//!
//! So this port uses **AAPCS64 + `__attribute__((musttail))`**, which recovers
//! the two properties that matter and loses one:
//!
//! * recovered: a continuation call is a single `b` (verified — a stencil whose
//!   body is only `TAIL` compiles to exactly `b _JIT_CONT`);
//! * recovered: pass-through parameters cost nothing, because AAPCS64 puts
//!   arguments 1–8 in `x0`–`x7` and 1–8 float arguments in `d0`–`d7`, and a
//!   parameter forwarded at the same ordinal is already in the right register;
//! * lost: only **7** integer registers are available for the CPS register file
//!   (`x1`–`x7`, since `x0` is the frame pointer) against ghccc's 10+, and
//!   `x19`–`x28` are callee-saved so a stencil that needed them would emit a
//!   prologue. None does; every stencil here is a leaf or a single call.
//!
//! The measured consequence is in the report: it is small, because the register
//! pressure in a stencil is 2–3 values.

use super::abi::{Loc, Reg, StencilTarget, CPS_REGISTER_COUNT, RETURN_SHAPES};
use super::elfobj as elf;
use super::extract::{
    extract, extract_elf_arm64, fold_addressing, fold_cond, fold_imm, narrow, swap_arms,
};
use super::library::{seam, Builder, HoleKind, Stencil};
use super::machobj as macho;
use std::collections::HashMap;
use std::process::Command;
use std::sync::Mutex;

// ---------------------------------------------------------------------------
// Scalar types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Sc {
    pub tag: &'static str,
    pub cty: &'static str,
    pub bits: u32,
    pub float: bool,
    pub signed: bool,
}

pub const I64: Sc = Sc {
    tag: "i64",
    cty: "int64_t",
    bits: 64,
    float: false,
    signed: true,
};
pub const U64: Sc = Sc {
    tag: "u64",
    cty: "uint64_t",
    bits: 64,
    float: false,
    signed: false,
};
pub const I32: Sc = Sc {
    tag: "i32",
    cty: "int32_t",
    bits: 32,
    float: false,
    signed: true,
};
pub const U32: Sc = Sc {
    tag: "u32",
    cty: "uint32_t",
    bits: 32,
    float: false,
    signed: false,
};
pub const I16: Sc = Sc {
    tag: "i16",
    cty: "int16_t",
    bits: 16,
    float: false,
    signed: true,
};
pub const U16: Sc = Sc {
    tag: "u16",
    cty: "uint16_t",
    bits: 16,
    float: false,
    signed: false,
};
pub const I8: Sc = Sc {
    tag: "i8",
    cty: "int8_t",
    bits: 8,
    float: false,
    signed: true,
};
pub const U8: Sc = Sc {
    tag: "u8",
    cty: "uint8_t",
    bits: 8,
    float: false,
    signed: false,
};
pub const I128: Sc = Sc {
    tag: "i128",
    cty: "i128_t",
    bits: 128,
    float: false,
    signed: true,
};
pub const U128: Sc = Sc {
    tag: "u128",
    cty: "u128_t",
    bits: 128,
    float: false,
    signed: false,
};
pub const F64: Sc = Sc {
    tag: "f64",
    cty: "double",
    bits: 64,
    float: true,
    signed: true,
};
pub const F32: Sc = Sc {
    tag: "f32",
    cty: "float",
    bits: 32,
    float: true,
    signed: true,
};

/// Element widths the indexed load/store family is specialised at. Anything
/// else goes through `eload/n`, whose size is a hole and whose body a loop.
pub const ELEM_WIDTHS: [u32; 13] = [1, 2, 4, 8, 12, 16, 20, 24, 32, 40, 48, 56, 64];

/// `buri_rt_fieldless`'s shape, as `runtime_table::FIELDLESS` gives it: the
/// payload bytes each block has, the header in front of it, and the bytes
/// from one block to the next.
const FIELDLESS_BYTES: u32 = 112;
const FIELDLESS_HEADER: u32 = 16;
const FIELDLESS_STRIDE: u32 = FIELDLESS_HEADER + FIELDLESS_BYTES;

/// The types arithmetic is generated for.
const CORE_TYPES: [Sc; 4] = [I64, U64, F64, F32];
/// The narrow widths arithmetic is generated for besides.
const NARROW_TYPES: [Sc; 6] = [I32, U32, I16, U16, I8, U8];

pub const BIN_OPS: [(&str, &str, bool); 16] = [
    ("add", "+", false),
    ("sub", "-", false),
    ("mul", "*", false),
    ("div", "/", false),
    ("rem", "%", false),
    ("and", "&", false),
    ("or", "|", false),
    ("xor", "^", false),
    ("shl", "<<", false),
    ("shr", ">>", false),
    ("eq", "==", true),
    ("ne", "!=", true),
    ("lt", "<", true),
    ("le", "<=", true),
    ("gt", ">", true),
    ("ge", ">=", true),
];

fn op_applies(op: &str, t: Sc) -> bool {
    match op {
        "and" | "or" | "xor" | "shl" | "shr" => !t.float,
        _ => true,
    }
}

/// One [`BIN_OPS`] row as a C expression over two already-read operands.
///
/// Every site that spells a binary operation goes through here, and the reason
/// is `equal`/`ne` at a float. SPEC 7.2 rules that `NaN == NaN` is **true** in
/// this language, so float equality is not C's: both native backends spell it
/// as `a == b || (a != a && b != b)`, which is the same three comparisons.
/// `<`, `<=`, `>` and `>=` stay IEEE-754 and so stay C's, which is the
/// disagreement at `NaN` the language documents.
///
/// It was written *once* and read *twice* — the `bin/*` stencil that
/// materialises the boolean, and the `brcmp/*` supernode that consumes the
/// same comparison in the branch. Only the first had it, so `a == b` was an
/// equivalence as a value and IEEE-754 as an `if` condition, in the same
/// program (buri-lang/buri#40). A shared helper is what stops the two
/// spellings drifting again.
///
/// **`|` and `&`, not `||` and `&&`**, and that is a codegen requirement rather
/// than a style. A short-circuit turns the condition into three basic blocks,
/// and clang then lays a `brcmp` out with an *internal* branch into the arm
/// that `extract::fold_cond_adjacent` deletes — so the equal case jumped to the
/// arm the unequal one should have taken, and `1.5 == 1.5` was false in an `if`
/// while `NaN == NaN` was true. The three comparisons have no side effects and
/// each answers 0 or 1, so the flat form is the same value in one basic block:
/// three `fcmp`/`cset` pairs and the single conditional branch the fold expects.
/// `extract::fold_cond` refuses a shape it cannot see through, so a future
/// operand that does branch is slower rather than wrong.
fn binary_expr(t: Sc, name: &str, cop: &str, ra: &str, rb: &str) -> String {
    // C has no float `%`. `fmod` of two `float`s is exact in `double` and
    // representable in `float`, so one helper serves both widths.
    if t.float && name == "rem" {
        return format!("({})buri_fmod((double)({ra}), (double)({rb}))", t.cty);
    }
    if t.float && (name == "eq" || name == "ne") {
        let eq = format!("((({ra}) == ({rb})) | ((({ra}) != ({ra})) & (({rb}) != ({rb}))))");
        return if name == "eq" { eq } else { format!("!{eq}") };
    }
    if name == "rem" && t.signed {
        return format!("SREM({ra}, {rb})");
    }
    format!("({ra}) {cop} ({rb})")
}

// ---------------------------------------------------------------------------
// C emission
// ---------------------------------------------------------------------------

/// The two spellings of `memcpy`'s declaration.
///
/// The host build reaches the platform's own `<string.h>`, which is what it has
/// always done and what keeps the `macos-arm64` library byte-identical to the
/// one this toolchain shipped before there were three. A cross build has no
/// Linux sysroot on this machine — `clang -target aarch64-unknown-linux-musl`
/// finds its *own* `<stdint.h>` in the resource directory and no libc headers
/// at all — so it declares the one libc function the generators use and nothing
/// else. Clang recognises `memcpy` as a builtin from the declaration alone, so
/// the two produce the same code; `sources::the_two_arm64_libraries_agree`
/// is the assertion, and it compares the whole library byte for byte.
fn memcpy_decl(target: StencilTarget) -> &'static str {
    match target {
        StencilTarget::MacosArm64 => "#include <string.h>",
        // `unsigned long` rather than `size_t`, which would need `<stddef.h>`:
        // it is `size_t` on both LP64 targets here.
        _ => "void *memcpy(void *, const void *, unsigned long);",
    }
}

fn prelude(n: usize, target: StencilTarget) -> String {
    let ar: Vec<String> = (0..n).map(|k| format!("uint64_t r{k}")).collect();
    let ag: Vec<String> = (0..n).map(|k| format!("double g{k}")).collect();
    let pr: Vec<String> = (0..n).map(|k| format!("r{k}")).collect();
    let pg: Vec<String> = (0..n).map(|k| format!("g{k}")).collect();
    format!(
        "#define ARGS_R {}\n#define ARGS_G {}\n#define PASS_R {}\n#define PASS_G {}\n{}{}",
        ar.join(", "),
        ag.join(", "),
        pr.join(", "),
        pg.join(", "),
        memcpy_decl(target),
        PRELUDE
    )
}

const PRELUDE: &str = r#"
// GENERATED — the stencil generators of stencil.
// See crates/stencil/src/compiler/backend/stencil/sources.rs.
#include <stdint.h>
// `-ffp-contract=off` again, in the source: the shard cache keys on the C
// and not on the flags, so only this line rebuilds an object compiled without it.
#pragma STDC FP_CONTRACT OFF

#define HID __attribute__((visibility("hidden")))

// The uniform stencil prototype. x0 is the frame pointer; x1-x3 and d0-d2 are
// the CPS register file (the paper's Figure 8 pass-through parameters).
#define ARGS  uint64_t *fp, ARGS_R, ARGS_G
#define PASS  fp, PASS_R, PASS_G
// The zero-register prototype, for stencils that make a call: nothing may be
// live in the CPS registers across one, so nothing is passed through and clang
// spills nothing.
#define ARGS0 uint64_t *fp
#define PASS0 fp

extern uint64_t *_JIT_CONT(ARGS) HID;
extern uint64_t *_JIT_CONT0(ARGS0) HID;
#define TAIL  __attribute__((musttail)) return _JIT_CONT(PASS)
#define TAIL0 __attribute__((musttail)) return _JIT_CONT0(PASS0)

// A hole. Hidden visibility gives adrp+add, which the patcher rewrites to
// movz+movk: any value below 2^32, no memory reference.
#define H32(n) extern char n[] HID;
// Default visibility gives adrp+ldr through the GOT, which the patcher
// retargets at the JIT region's constant pool: any 64-bit value, one load.
#define H64(n) extern char n[];

#define OFF(n) ((uintptr_t)(n))
#define AT(ty, n) (*(ty *)((char *)fp + OFF(n)))

// The pieces of the runtime a stencil may reach on its own. Each becomes an
// undefined symbol in the object, so each becomes a BRANCH26 relocation the
// system linker resolves out of `libburi_rt.a` — the same archive and the same
// `buri_rt_*` contract both other native backends link against
// (`cli/runtime/lib.rs`).
//
// `noreturn` is load-bearing and not decoration: without it clang must assume
// the call comes back, so every stencil that can reach one saves and restores
// the whole CPS register file around it. That turned `bin/rem/i64/ff/f` — the
// inner loop of the prime kernel — into 41 instructions, twelve of them
// `stp`/`ldp` of callee-saved registers on the path that never traps.
#define NORET __attribute__((noreturn))
NORET void buri_rt_abort_div_zero(void);
NORET void buri_rt_abort_unreachable(void);
NORET void buri_rt_abort(const char *, uint64_t);
// An integer overflow traps rather than calls `buri_rt_abort_overflow`: a call
// is one more hole to patch in every checked stencil. The runtime's trap
// handler (`cli/runtime/overflow.rs`) knows the instruction and aborts.
#if defined(__aarch64__) && __has_builtin(__builtin_arm_trap)
#define OVERFLOW() __builtin_arm_trap(0x4f56)
#elif defined(__aarch64__)
// Older clangs, such as the coverage build's, lack the builtin.
#define OVERFLOW() \
  do { __asm__ volatile("brk #0x4f56"); __builtin_unreachable(); } while (0)
#else
#define OVERFLOW() \
  do { __asm__ volatile("ud2; .byte 0x4f, 0x56"); __builtin_unreachable(); } while (0)
#endif
// A signed remainder. `MIN % -1` is 0, and x86-64's `idiv` faults on it, so
// a divisor of -1 answers 0 there; AArch64's `sdiv` and `msub` already do.
#if defined(__x86_64__)
#define SREM(a, b) ((b) == -1 ? 0 : (a) % (b))
#else
#define SREM(a, b) ((a) % (b))
#endif
void buri_rt_decref(uint64_t, void *);
void buri_rt_free(uint64_t);
void buri_rt_drop(uint64_t, void *);
uint64_t buri_rt_alloc(uint64_t);
uint64_t buri_rt_alloc_zeroed(uint64_t);
// The scalar count of a `Str` whose length word lacks the ASCII flag; the
// runtime masks the flag off itself.
uint64_t buri_rt_str_scalar_len(uint64_t, uint64_t);
// `str.concat`, for every case the `strcat` stencil leaves to it.
void buri_rt_str_concat(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t,
                        void *);
// A template's first join, for every case `strcat/room` leaves to it.
void buri_rt_str_concat_room(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t,
                             void *);
// `core/map`'s splices, for every case the `splice/*` stencils leave to them
// (`cli/runtime/splice.rs`).
void buri_rt_map_insert_at(uint64_t, uint64_t, int64_t, const void *, uint64_t, void *,
                           void *, void *, void *);
void buri_rt_map_replace_at(uint64_t, uint64_t, int64_t, const void *, uint64_t, void *,
                            void *, void *, void *);
void buri_rt_map_remove_at(uint64_t, uint64_t, int64_t, uint64_t, void *, void *, void *,
                           void *);
void buri_rt_map_put_at(uint64_t, uint64_t, int64_t, const void *, uint64_t, void *, void *,
                        void *, void *);
void buri_rt_map_swap_remove(uint64_t, uint64_t, int64_t, uint64_t, void *, void *, void *,
                             void *);
// `list.push`, for every case the `push/*` stencils leave to it.
void buri_rt_list_push(uint64_t, uint64_t, const void *, uint64_t, void *, void *);
// `list.push` and then the release of the list it was handed, for the
// `push/*/dies` stencils.
void buri_rt_list_push_dies(uint64_t, uint64_t, const void *, uint64_t, void *, void *,
                            void *);
// 128-bit division, which is a call on every backend: clang would otherwise
// reach compiler-rt's `__divti3`, and a Buri artifact links `libburi_rt.a` and
// the C library and nothing else. The runtime's entry also owns the
// division-by-zero message, so all three backends produce the same one.
void buri_rt_i128_divmod(uint64_t, uint64_t, uint64_t, uint64_t, uint8_t,
                         uint64_t *, uint64_t *);

H32(_JIT_A) H32(_JIT_B) H32(_JIT_C) H32(_JIT_D)
H32(_JIT_E) H32(_JIT_N) H32(_JIT_P) H32(_JIT_Q)
H64(_JIT_R) H64(_JIT_M)
// One hole per argument of a slots-only runtime call (`runtime_calls`): ten
// integers and two doubles, which is the widest shape `rt_callee` names. They
// are separate names rather than reuses of `_JIT_A`.. because a stencil that
// reads the same hole twice would have one offset for two arguments.
H32(_JIT_S0) H32(_JIT_S1) H32(_JIT_S2) H32(_JIT_S3) H32(_JIT_S4)
H32(_JIT_S5) H32(_JIT_S6) H32(_JIT_S7) H32(_JIT_S8) H32(_JIT_S9)
H32(_JIT_G0) H32(_JIT_G1)
extern uint64_t *_JIT_T(ARGS) HID;
extern uint64_t *_JIT_F(ARGS) HID;
extern uint64_t *_JIT_CALLEE(uint64_t *) HID;
// `call/bare`'s branch, spelled with each object format's symbol prefix, and
// what a callee may write: every caller-saved register but `x30`.
#if defined(__APPLE__)
#define BL_CALLEE "bl __JIT_CALLEE"
#else
#define BL_CALLEE "bl _JIT_CALLEE"
#endif
#define CALL_CLOBBERS "memory", "cc", "x1", "x2", "x3", "x4", "x5", "x6", "x7", \
  "x8", "x9", "x10", "x11", "x12", "x13", "x14", "x15", "x16", "x17", "v0", "v1", \
  "v2", "v3", "v4", "v5", "v6", "v7", "v16", "v17", "v18", "v19", "v20", "v21", \
  "v22", "v23", "v24", "v25", "v26", "v27", "v28", "v29", "v30", "v31"
"#;

struct Out {
    head: String,
    bodies: Vec<String>,
    keys: Vec<String>,
    names: Vec<String>,
}

impl Out {
    fn new(target: StencilTarget) -> Out {
        Out {
            head: format!("{}{HELPERS}", prelude(CPS_REGISTER_COUNT, target)),
            bodies: Vec::new(),
            keys: Vec::new(),
            names: Vec::new(),
        }
    }
    fn push(&mut self, key: &str, body: String) {
        let name = format!("st_{}", key.replace(['/', '.', '-'], "_"));
        // (l) Every stencil hands the frame pointer back in `x0`, where it
        // already is. Nothing costs anything for it — a `musttail` chain
        // forwards the return value for free — and it is what lets a call
        // stencil recover `fp` from the callee instead of preserving it.
        let body = body.replace("void $NAME(", "uint64_t *$NAME(");
        self.bodies
            .push(format!("\n// {key}\n{}\n", body.replace("$NAME", &name)));
        self.keys.push(key.to_string());
        self.names.push(name);
    }
}

/// Reads operand `slot` (hole letter `A`/`B`) of scalar type `t` at location `l`.
fn read(t: Sc, l: Loc, hole: &str) -> String {
    match l {
        Loc::Frame => format!("AT({}, _JIT_{hole})", t.cty),
        Loc::Imm => {
            if t.float {
                format!("imm_{}()", t.tag)
            } else {
                format!("({})(uintptr_t)_JIT_K", t.cty)
            }
        }
        Loc::Reg(k) => {
            if t.float {
                format!("({})g{k}", t.cty)
            } else {
                format!("({})r{k}", t.cty)
            }
        }
    }
}

/// Writes `expr` of scalar type `t` into destination `l`.
///
/// A frame slot always holds a whole 64-bit word: an integer narrower than 64
/// bits is **zero-extended** into it and a `float` is stored as its 32 bits in
/// the low half, so that one `mov` stencil per byte-width serves every type and
/// a frame slot is never partially defined.
///
/// `Loc` spells operands as well as destinations, so it has an `Imm` case that
/// nothing can be written to. [`dsts_for`] never yields one; the error says so
/// rather than assuming it, because the alternative is a stencil that stores
/// somewhere plausible and computes the wrong thing.
fn write(t: Sc, l: Loc, expr: &str) -> Result<String, String> {
    let widened = if t.float && t.bits == 32 {
        format!("f32_bits({expr})")
    } else if t.float {
        format!("f64_bits({expr})")
    } else if t.bits == 64 {
        format!("(uint64_t)({expr})")
    } else {
        format!("(uint64_t)(uint{}_t)({expr})", t.bits)
    };
    Ok(match l {
        Loc::Frame => format!("AT(uint64_t, _JIT_D) = {widened};"),
        Loc::Reg(k) => {
            if t.float {
                format!("g{k} = (double)({expr});")
            } else {
                format!("r{k} = {widened};")
            }
        }
        Loc::Imm => return Err(String::from("an immediate is not a destination")),
    })
}

const HELPERS: &str = r#"
static inline uint64_t f64_bits(double d) { uint64_t b; memcpy(&b, &d, 8); return b; }
static inline uint64_t f32_bits(float f) { uint32_t b; memcpy(&b, &f, 4); return (uint64_t)b; }
static inline double bits_f64(uint64_t b) { double d; memcpy(&d, &b, 8); return d; }
static inline float bits_f32(uint64_t b) { uint32_t x = (uint32_t)b; float f; memcpy(&f, &x, 4); return f; }
// A 64-bit magnitude to binary32, rounded once. This and `u128_f32` exist only
// so Valgrind answers as the hardware does; on the hardware a plain `(float)`
// is already right. `(float)` of a 64-bit integer is `cvtsi2ssq` on x86-64,
// which Valgrind runs as a conversion to double and then to float: two
// roundings, so 2^62 + 2^38 + 1 came back as 2^62 under memcheck and as
// 2^62 + 2^39 on the hardware. Cut to 53 bits first, rounded to odd (truncate,
// and set the lowest kept bit if anything was dropped): the double is then
// exact, and a value rounded to odd with at least two bits more than
// binary32's 24 rounds to binary32 as the original would, so the hardware's
// answer doesn't change.
static inline float u64_f32(uint64_t m) {
  int s = (m >> 53) ? 11 - __builtin_clzll(m) : 0;
  uint64_t low = m & ((1ULL << s) - 1);
  return (float)(double)((m - low) | ((uint64_t)(low != 0) << s));
}
H64(_JIT_K)
// A count's atomic decrement, answering the count before it. Without LSE
// (`linux-arm64`'s baseline, armv8.0), clang expands `__atomic_fetch_sub` into
// an `ldaxr`/`stlxr` loop, and a loop in the function stops clang moving the
// saves of a `decref` stencil onto its dying path: every `decref` then saved
// and restored `x30` and `x19` on the path that frees nothing. Written as one
// `asm` statement, the loop is the same instructions with the same ordering,
// acquire and release, and clang sees no loop. With LSE (Apple's arm64) and on
// x86-64, the decrement is one instruction and stays the builtin.
static inline uint64_t count_sub_acq_rel(uint64_t *rc, uint64_t d) {
#if defined(__aarch64__) && !defined(__ARM_FEATURE_ATOMICS)
  uint64_t old, next; uint32_t failed;
  __asm__ volatile("1: ldaxr %0, [%3]\n\tsub %1, %0, %4\n\tstlxr %w2, %1, [%3]\n\tcbnz %w2, 1b"
                   : "=&r"(old), "=&r"(next), "=&r"(failed) : "r"(rc), "r"(d) : "memory");
  return old;
#else
  return __atomic_fetch_sub(rc, d, __ATOMIC_ACQ_REL);
#endif
}
// A count's atomic increment, relaxed. Without LSE, a clang that finds a GCC
// installation (Ubuntu's, say) defaults to `-moutline-atomics` and turns the
// builtin into a call to libgcc's `__aarch64_ldadd8_relax`, which no program
// links: the direct link then has nothing to resolve it to. The `asm` loop is
// what every other clang expands the builtin into.
static inline void count_add_relaxed(uint64_t *rc, uint64_t d) {
#if defined(__aarch64__) && !defined(__ARM_FEATURE_ATOMICS)
  uint64_t old, next; uint32_t failed;
  __asm__ volatile("1: ldxr %0, [%3]\n\tadd %1, %0, %4\n\tstxr %w2, %1, [%3]\n\tcbnz %w2, 1b"
                   : "=&r"(old), "=&r"(next), "=&r"(failed) : "r"(rc), "r"(d) : "memory");
#else
  __atomic_fetch_add(rc, d, __ATOMIC_RELAXED);
#endif
}
// The two types a frame slot holds in *sixteen* bytes. Read and written with
// `memcpy` rather than a cast, because a frame slot is only eight-aligned and a
// `__int128` load asks for sixteen.
typedef __int128 i128_t;
typedef unsigned __int128 u128_t;
static inline u128_t rd128(const uint64_t *fp, uintptr_t o) {
  u128_t v; memcpy(&v, (const char *)fp + o, 16); return v;
}
static inline void wr128(uint64_t *fp, uintptr_t o, u128_t v) {
  memcpy((char *)fp + o, &v, 16);
}
// A 128-bit magnitude to binary32, rounded once, for Valgrind as `u64_f32` is:
// libgcc's `__floattisf` ends in `cvtsi2ssq`. Its top sixty-four bits with
// a sticky bit for the rest, through `u64_f32`, then scaled by a power of two,
// which is exact up to the overflow to infinity that a correct rounding has too.
static inline float u128_f32(u128_t m) {
  uint64_t hi = (uint64_t)(m >> 64);
  if (!hi) return u64_f32((uint64_t)m);
  int s = 64 - __builtin_clzll(hi);
  uint64_t top = (uint64_t)(m >> s) | (uint64_t)(((uint64_t)m << (64 - s)) != 0);
  return u64_f32(top) * bits_f32((uint64_t)(127 + s) << 23);
}
// A copy whose width is a hole: the `/n` stencils' body. Inline rather than a
// `memcpy` call, which cost about 33 instructions a copy plus saving the CPS
// registers around it. Runs of 128 bytes, as `mov/128n`'s, then one test a
// power of two below that for the tail, so no byte past `n` is written. Runs
// of 32 took about 9 instructions each, so a 1,280-byte element cost 360. A
// copy under 32 bytes, most of a text's pieces, skips the wide tests in one
// branch. The empty `asm` keeps clang's loop-idiom pass from turning the loop
// back into a call.
static inline void copy_n(char *d, const char *s, uint64_t n) {
  if (__builtin_expect(n >= 32, 0)) {
    for (; n >= 128; n -= 128, d += 128, s += 128) {
      memcpy(d, s, 128);
      __asm__ volatile("" : "+r"(d), "+r"(s) :: "memory");
    }
    if (n & 64) { memcpy(d, s, 64); d += 64; s += 64; }
    if (n & 32) { memcpy(d, s, 32); d += 32; s += 32; }
  }
  if (n & 16) { memcpy(d, s, 16); d += 16; s += 16; }
  if (n & 8) { memcpy(d, s, 8); d += 8; s += 8; }
  if (n & 4) { memcpy(d, s, 4); d += 4; s += 4; }
  if (n & 2) { memcpy(d, s, 2); d += 2; s += 2; }
  if (n & 1) { *d = *s; }
}
// The order of the `n` bytes at `p` against the `n` at `q`: negative, zero or
// positive, as `cli/runtime/text.rs`'s `prefix_order` answers. Eight bytes at a
// time as big-endian words, whose order is the bytes' order, then the last
// eight again, overlapping. Under eight, two overlapping four-byte words, or
// the first, middle and last byte, which cover one to three bytes. No byte
// outside either range is read.
static inline uint64_t be8(const char *p) { uint64_t x; memcpy(&x, p, 8); return __builtin_bswap64(x); }
static inline uint64_t be4(const char *p) { uint32_t x; memcpy(&x, p, 4); return __builtin_bswap32(x); }
static inline int bytes_order(const char *p, const char *q, uint64_t n) {
  uint64_t x, y;
  if (n >= 8) {
    for (uint64_t i = 0; i + 8 < n; i += 8) {
      x = be8(p + i); y = be8(q + i);
      if (x != y) return x < y ? -1 : 1;
    }
    x = be8(p + n - 8); y = be8(q + n - 8);
  } else if (n >= 4) {
    x = be4(p) << 32 | be4(p + n - 4); y = be4(q) << 32 | be4(q + n - 4);
  } else if (n) {
    x = (uint64_t)(uint8_t)p[0] << 16 | (uint64_t)(uint8_t)p[n >> 1] << 8 | (uint8_t)p[n - 1];
    y = (uint64_t)(uint8_t)q[0] << 16 | (uint64_t)(uint8_t)q[n >> 1] << 8 | (uint8_t)q[n - 1];
  } else {
    return 0;
  }
  return (x > y) - (x < y);
}
static inline double imm_f64(void) { return bits_f64((uint64_t)(uintptr_t)_JIT_K); }
static inline float imm_f32(void) { return bits_f32((uint64_t)(uintptr_t)_JIT_K); }
// Hardware IEEE-754 `f64::sqrt` and `f64::abs` (`math.squareRoot` and
// `math.absoluteFloat`), avoiding libm/errno calls.
static inline double buri_sqrt(double x) {
  double r;
#if defined(__aarch64__)
  __asm__("fsqrt %d0, %d1" : "=w"(r) : "w"(x));
#elif defined(__x86_64__)
  __asm__("sqrtsd %1, %0" : "=x"(r) : "x"(x));
#endif
  return r;
}
static inline double buri_fabs(double x) {
#if defined(__aarch64__)
  double r;
  __asm__("fabs %d0, %d1" : "=w"(r) : "w"(x));
  return r;
#else
  return bits_f64(f64_bits(x) & 0x7fffffffffffffffULL);
#endif
}
// Float `%`: C's `fmod`, which LLVM's `frem` and JavaScript's `%` both are.
// musl's integer long division, inlined because a stencil may not call libm.
// Exact, so every correct `fmod` answers the same bits; the sign is the dividend's.
__attribute__((always_inline)) static inline double buri_fmod(double x, double y) {
  uint64_t ux = f64_bits(x), uy = f64_bits(y), i;
  int ex = (int)(ux >> 52 & 0x7ff), ey = (int)(uy >> 52 & 0x7ff);
  uint64_t sx = ux >> 63;
  if (uy << 1 == 0 || y != y || ex == 0x7ff) return (x * y) / (x * y);
  if (ux << 1 <= uy << 1) return ux << 1 == uy << 1 ? 0 * x : x;
  if (!ex) { for (i = ux << 12; i >> 63 == 0; ex--, i <<= 1) {} ux <<= -ex + 1; }
  else { ux &= -1ULL >> 12; ux |= 1ULL << 52; }
  if (!ey) { for (i = uy << 12; i >> 63 == 0; ey--, i <<= 1) {} uy <<= -ey + 1; }
  else { uy &= -1ULL >> 12; uy |= 1ULL << 52; }
  for (; ex > ey; ex--) {
    i = ux - uy;
    if (i >> 63 == 0) { if (i == 0) return 0 * x; ux = i; }
    ux <<= 1;
  }
  i = ux - uy;
  if (i >> 63 == 0) { if (i == 0) return 0 * x; ux = i; }
  for (; ux >> 52 == 0; ux <<= 1, ex--) {}
  if (ex > 0) { ux -= 1ULL << 52; ux |= (uint64_t)ex << 52; }
  else ux >>= -ex + 1;
  return bits_f64(ux | sx << 63);
}
"#;

/// Every stencil the library contains, as C source shards.
pub fn sources(target: StencilTarget) -> Result<Vec<Out2>, String> {
    let mut o = Out::new(target);
    moves(&mut o);
    arithmetic(&mut o)?;
    control(&mut o);
    calls(&mut o);
    runtime_calls(&mut o);
    regmoves(&mut o);
    memory(&mut o);
    splices(&mut o);
    pushes(&mut o);
    supernodes(&mut o);
    Ok(shard(o))
}

pub struct Out2 {
    pub src: String,
    pub keys: Vec<String>,
    pub names: Vec<String>,
}

/// Splits one generated translation unit into shards clang can compile in
/// parallel. Each shard repeats the prelude.
fn shard(o: Out) -> Vec<Out2> {
    // `Out::push` appends to the three vectors together, so they are the same
    // length and the three chunk walks stay in step; `per` is at least 200, so
    // it is never the zero `chunks` refuses.
    let per = 200usize.max(o.bodies.len().div_ceil(10));
    let mut out = Vec::new();
    let shards = o
        .bodies
        .chunks(per)
        .zip(o.keys.chunks(per))
        .zip(o.names.chunks(per));
    for ((bodies, keys), names) in shards {
        let mut s = o.head.clone();
        for b in bodies {
            s.push_str(b);
        }
        out.push(Out2 {
            src: s,
            keys: keys.to_vec(),
            names: names.to_vec(),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Families
// ---------------------------------------------------------------------------

/// Frame-to-frame copies of a fixed width, and immediate stores. Every
/// aggregate operation in the IR — `MakeStruct`, `GetField`, `GetPayload`,
/// `GetTag` on a tagged enum — is one of these, because an aggregate lives flat
/// in the frame at its real `middle::layout` offsets.
fn moves(o: &mut Out) {
    for n in [1u32, 2, 4, 8, 16, 24, 32, 48, 64, 96, 128] {
        o.push(
            &format!("mov/{n}"),
            format!(
                "void $NAME(ARGS) {{ memcpy((char*)fp + OFF(_JIT_D), (char*)fp + OFF(_JIT_A), {n}); TAIL; }}"
            ),
        );
    }
    // `N` runs of 128 bytes, front to back, for an aggregate wider than a few
    // `mov/128`s (`Jit::mv`). A loop rather than a `memcpy` of `128 * N`,
    // which would be a call, and the empty `asm` keeps clang's loop-idiom pass
    // from turning the loop back into one.
    o.push(
        "mov/128n",
        "void $NAME(ARGS) { char *d = (char*)fp + OFF(_JIT_D); \
         const char *s = (const char*)fp + OFF(_JIT_A); uintptr_t n = OFF(_JIT_N); \
         do { memcpy(d, s, 128); d += 128; s += 128; __asm__ volatile(\"\" ::: \"memory\"); } \
         while (--n); TAIL; }"
            .into(),
    );
    // Store an immediate: 64-bit through the constant pool, and a 32-bit form
    // that needs no pool slot at all.
    o.push(
        "imm/64",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = (uint64_t)(uintptr_t)_JIT_M; TAIL; }".into(),
    );
    o.push(
        "imm/32",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = (uint64_t)OFF(_JIT_N); TAIL; }".into(),
    );
    o.push(
        "imm/z",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = 0; TAIL; }".into(),
    );
    // Store an immediate at a byte width, for a narrow field of an aggregate.
    for (n, ty) in [(1u32, "uint8_t"), (2, "uint16_t"), (4, "uint32_t")] {
        o.push(
            &format!("immw/{n}"),
            format!("void $NAME(ARGS) {{ AT({ty}, _JIT_D) = ({ty})OFF(_JIT_N); TAIL; }}"),
        );
    }
    // Load a narrow field of an aggregate into a whole frame word, and store
    // the low bytes of a frame word into a narrow field.
    for (n, uty, ity) in [
        (1u32, "uint8_t", "int8_t"),
        (2, "uint16_t", "int16_t"),
        (4, "uint32_t", "int32_t"),
    ] {
        o.push(
            &format!("loadu/{n}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)AT({uty}, _JIT_A); TAIL; }}"
            ),
        );
        o.push(
            &format!("loads/{n}"),
            format!("void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)(int64_t)AT({ity}, _JIT_A); TAIL; }}"),
        );
        o.push(
            &format!("store/{n}"),
            format!(
                "void $NAME(ARGS) {{ AT({uty}, _JIT_D) = ({uty})AT(uint64_t, _JIT_A); TAIL; }}"
            ),
        );
    }
    // Sign- and zero-extension of a frame word from a width.
    for bits in [8u32, 16, 32] {
        o.push(
            &format!("sext/{bits}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)(int64_t)(int{bits}_t)AT(uint64_t, _JIT_A); TAIL; }}"
            ),
        );
        o.push(
            &format!("zext/{bits}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)(uint{bits}_t)AT(uint64_t, _JIT_A); TAIL; }}"
            ),
        );
    }
    // A store through a pointer held in a frame slot, at a constant offset:
    // what `MakeArray` needs once the payload has been allocated.
    for (n, ty) in [
        (1u32, "uint8_t"),
        (2, "uint16_t"),
        (4, "uint32_t"),
        (8, "uint64_t"),
    ] {
        o.push(
            &format!("pstore/{n}"),
            format!(
                "void $NAME(ARGS) {{ *({ty} *)(AT(uint64_t, _JIT_A) + OFF(_JIT_N)) = \
                 ({ty})AT(uint64_t, _JIT_B); TAIL; }}"
            ),
        );
    }
    // The indexed element access an open-coded `list.*` loop is made of:
    // a base pointer in one frame slot, an index in another, a constant stride,
    // and a fixed-width copy in either direction.
    //
    // A register-machine backend computes the same address in the same three
    // pieces, and drawing it as *one* stencil rather than a multiply, an add
    // and a load is the paper's §4.3 supernode argument applied to the shape a
    // list loop is entirely made of — the shape §6 says supernodes help most.
    // Unlike the L5 supernodes (which measured 1.00× because the branch between
    // two adjacent stencils was already elided), these remove real
    // instructions: an address computation that would otherwise be three
    // stencils' worth of frame traffic per element.
    // The **zero-extending** indexed load, for an element narrower than a
    // frame word. This file's `write` fixes the convention: a frame slot
    // always holds a whole 64-bit word — "an integer narrower than 64 bits is
    // zero-extended into it … so that a frame slot is never partially
    // defined" — and a plain `memcpy` of one byte leaves the other seven
    // holding whatever was there. That is not a slow program, it is a wrong
    // one: `Prim::Bool` compares at 64 bits (`emit.rs::prim_tag`), so a
    // `[Bool]` element compared against `true` answered on garbage.
    //
    // An element's stride is its size (`middle::layout`), so each width bakes
    // it in, and the `ldr` takes its scaled-register form.
    for (n, ty) in [(1u32, "uint8_t"), (2, "uint16_t"), (4, "uint32_t")] {
        o.push(
            &format!("eloadz/{n}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)*(const {ty} *)\
                 (AT(uint64_t, _JIT_A) + AT(uint64_t, _JIT_B) * {n}); TAIL; }}"
            ),
        );
    }
    for n in ELEM_WIDTHS {
        o.push(
            &format!("eload/{n}"),
            format!(
                "void $NAME(ARGS) {{ memcpy((char *)fp + OFF(_JIT_D), \
                 (const char *)(AT(uint64_t, _JIT_A) + AT(uint64_t, _JIT_B) * {n}), \
                 {n}); TAIL; }}"
            ),
        );
        o.push(
            &format!("estore/{n}"),
            format!(
                "void $NAME(ARGS) {{ memcpy((char *)(AT(uint64_t, _JIT_A) + \
                 AT(uint64_t, _JIT_B) * {n}), (const char *)fp + OFF(_JIT_D), \
                 {n}); TAIL; }}"
            ),
        );
    }
    // An `Int` element whose index, destination or stored value is in a CPS
    // register: a loop's index, and the element it reads or writes.
    for b in locs_for() {
        for d in dsts_for() {
            if matches!(b, Loc::Imm) || (b == Loc::Frame && d == Loc::Frame) {
                continue;
            }
            let at = format!("(AT(uint64_t, _JIT_A) + {} * 8)", read(U64, b, "B"));
            // `dsts_for` yields no immediate, the one place `write` refuses.
            let Ok(load) = write(U64, d, &format!("*(const uint64_t *){at}")) else {
                continue;
            };
            o.push(
                &format!("eload/8/{}{}", b.tag(), d.tag()),
                format!("void $NAME(ARGS) {{ {load} TAIL; }}"),
            );
            let value = read(U64, d, "D");
            o.push(
                &format!("estore/8/{}{}", b.tag(), d.tag()),
                format!("void $NAME(ARGS) {{ *(uint64_t *){at} = {value}; TAIL; }}"),
            );
        }
    }
    // An `F64` element loaded into or stored from a float CPS register, with
    // its index in the frame or an integer CPS register.
    for b in locs_for() {
        if matches!(b, Loc::Imm) {
            continue;
        }
        let at = format!("(AT(uint64_t, _JIT_A) + {} * 8)", read(U64, b, "B"));
        for r in Reg::ALL {
            let d = Loc::Reg(r);
            let Ok(load) = write(F64, d, &format!("*(const double *){at}")) else {
                continue;
            };
            o.push(
                &format!("eloadf/{}{}", b.tag(), d.tag()),
                format!("void $NAME(ARGS) {{ {load} TAIL; }}"),
            );
            let value = read(F64, d, "D");
            o.push(
                &format!("estoref/{}{}", b.tag(), d.tag()),
                format!("void $NAME(ARGS) {{ *(double *){at} = {value}; TAIL; }}"),
            );
        }
    }
    // Narrow scalar elements (`1`, `2`, `4` bytes) with index and/or
    // destination/value in integer CPS registers; loads zero-extend to 64 bits.
    for (n, ty) in [(1u32, "uint8_t"), (2, "uint16_t"), (4, "uint32_t")] {
        for b in locs_for() {
            for d in dsts_for() {
                if matches!(b, Loc::Imm) || (b == Loc::Frame && d == Loc::Frame) {
                    continue;
                }
                let at = format!("(AT(uint64_t, _JIT_A) + {} * {n})", read(U64, b, "B"));
                let Ok(load) = write(U64, d, &format!("(uint64_t)*(const {ty} *){at}")) else {
                    continue;
                };
                o.push(
                    &format!("eloadz/{n}/{}{}", b.tag(), d.tag()),
                    format!("void $NAME(ARGS) {{ {load} TAIL; }}"),
                );
                let value = read(U64, d, "D");
                o.push(
                    &format!("estore/{n}/{}{}", b.tag(), d.tag()),
                    format!("void $NAME(ARGS) {{ *({ty} *){at} = ({ty})({value}); TAIL; }}"),
                );
            }
        }
    }
    // Any wider element whose index is in a CPS register: a loop's index,
    // reading or writing a record. Widths 1, 2, 4 and 8 are covered above; any
    // width with no fixed stencil is `eload/n/{r}` and `estore/n/{r}`, its size
    // a hole.
    for r in Reg::ALL {
        let i = read(U64, Loc::Reg(r), "B");
        for n in ELEM_WIDTHS
            .into_iter()
            .filter(|n| !matches!(*n, 1 | 2 | 4 | 8))
        {
            o.push(
                &format!("eload/{n}/{}", r.tag()),
                format!(
                    "void $NAME(ARGS) {{ memcpy((char *)fp + OFF(_JIT_D), \
                     (const char *)(AT(uint64_t, _JIT_A) + {i} * {n}), {n}); TAIL; }}"
                ),
            );
            o.push(
                &format!("estore/{n}/{}", r.tag()),
                format!(
                    "void $NAME(ARGS) {{ memcpy((char *)(AT(uint64_t, _JIT_A) + {i} * {n}), \
                     (const char *)fp + OFF(_JIT_D), {n}); TAIL; }}"
                ),
            );
        }
        o.push(
            &format!("eload/n/{}", r.tag()),
            format!(
                "void $NAME(ARGS) {{ copy_n((char *)fp + OFF(_JIT_D), \
                 (const char *)(AT(uint64_t, _JIT_A) + {i} * OFF(_JIT_N)), \
                 OFF(_JIT_N)); TAIL; }}"
            ),
        );
        o.push(
            &format!("estore/n/{}", r.tag()),
            format!(
                "void $NAME(ARGS) {{ copy_n((char *)(AT(uint64_t, _JIT_A) + {i} * OFF(_JIT_N)), \
                 (const char *)fp + OFF(_JIT_D), OFF(_JIT_N)); TAIL; }}"
            ),
        );
    }
    // A record built straight into its element (`Jit::make_into`): `r2` takes
    // the element's address, the stride a hole, and each word of a field is
    // stored through it at the field's offset. A stride that is a power of
    // two is baked in, so the address is one shifted add, not a move of the
    // stride and a multiply.
    for b in dsts_for() {
        o.push(
            &format!("eaddr/{}", b.tag()),
            format!(
                "void $NAME(ARGS) {{ r2 = AT(uint64_t, _JIT_A) + {} * OFF(_JIT_N); TAIL; }}",
                read(U64, b, "B")
            ),
        );
        // `Jit::eaddr` asks for these.
        for n in [8, 16, 32, 64] {
            o.push(
                &format!("eaddr/{}/{n}", b.tag()),
                format!(
                    "void $NAME(ARGS) {{ r2 = AT(uint64_t, _JIT_A) + {} * {n}; TAIL; }}",
                    read(U64, b, "B")
                ),
            );
        }
    }
    o.push(
        "rput/8",
        "void $NAME(ARGS) { *(uint64_t *)(r2 + OFF(_JIT_N)) = AT(uint64_t, _JIT_A); TAIL; }".into(),
    );
    // A field read where it is in its element (`Jit::fields_in_place`), each
    // word loaded through the address `eaddr` left in `r2`.
    for d in dsts_for() {
        let Ok(load) = write(U64, d, "*(const uint64_t *)(r2 + OFF(_JIT_N))") else {
            continue;
        };
        o.push(
            &format!("rget/8/{}", d.tag()),
            format!("void $NAME(ARGS) {{ {load} TAIL; }}"),
        );
    }
    // Any other width: the size is a hole, copied by `copy_n`.
    o.push(
        "eload/n",
        "void $NAME(ARGS) { copy_n((char *)fp + OFF(_JIT_D), \
         (const char *)(AT(uint64_t, _JIT_A) + AT(uint64_t, _JIT_B) * OFF(_JIT_N)), \
         OFF(_JIT_N)); TAIL; }"
            .into(),
    );
    o.push(
        "estore/n",
        "void $NAME(ARGS) { copy_n((char *)(AT(uint64_t, _JIT_A) + \
         AT(uint64_t, _JIT_B) * OFF(_JIT_N)), (const char *)fp + OFF(_JIT_D), \
         OFF(_JIT_N)); TAIL; }"
            .into(),
    );
    // The one allocation a list loop needs (`ir::Inst::ArrayAlloc`): `n * stride`
    // bytes with the 16-byte header, or a null block for an empty
    // list, which is what `buri_rt_list_new` answers. Once per list operation,
    // not once per element — so it stays a call.
    // Zeroed where the loop may store fewer elements than the block holds
    // (`filter`): the release glue walks a block's whole capacity and skips
    // null entries. `elemalloc/raw` is for a block every element of which is
    // stored before anything reads or releases it, such as `map`'s or a list
    // literal's, where clearing it first is wasted.
    // The hint is at 0.9, as `strcat`'s is, so Apple's clang keeps the call inline.
    for (key, alloc) in [
        ("elemalloc", "buri_rt_alloc_zeroed"),
        ("elemalloc/raw", "buri_rt_alloc"),
    ] {
        o.push(
            key,
            format!(
                "void $NAME(ARGS0) {{ uint64_t n = AT(uint64_t, _JIT_A); \
                 AT(uint64_t, _JIT_D) = __builtin_expect_with_probability(n != 0, 1, 0.9) \
                 ? (uint64_t)(uintptr_t){alloc}(n * (uint64_t)OFF(_JIT_P)) \
                 : (uint64_t)0; TAIL0; }}"
            ),
        );
    }
    // `str.length` (`emit.rs::call`), with `A` the `Str`'s length word and `B`
    // its pointer word: the byte count where the ASCII flag, bit 63, is set,
    // and otherwise the bytes that start a scalar, which are the ones that are
    // not `10xxxxxx`, counted here a word at a time. It makes no call, so it
    // passes the CPS registers through and a loop that asks a length keeps its
    // variables in them. A call on the second path alone made clang for Linux
    // save registers on both. The hint is at 0.9, as `strcat`'s is, or Apple's
    // clang splits the count into a `.cold.1` function.
    o.push(
        "strlen",
        "void $NAME(ARGS) { uint64_t n = AT(uint64_t, _JIT_A), \
         m = n & 0x7FFFFFFFFFFFFFFFull; \
         if (__builtin_expect_with_probability((int64_t)n >= 0, 0, 0.9)) { \
           const unsigned char *p = (const unsigned char *)(uintptr_t)AT(uint64_t, _JIT_B); \
           uint64_t rest = 0, i = 0; \
           _Pragma(\"clang loop vectorize(disable) interleave(disable)\") \
           for (; i + 8 <= m; i += 8) { uint64_t w; memcpy(&w, p + i, 8); \
             rest += (((w >> 7) & ~(w >> 6) & 0x0101010101010101ull) \
               * 0x0101010101010101ull) >> 56; } \
           _Pragma(\"clang loop vectorize(disable) interleave(disable) unroll(disable)\") \
           for (; i < m; i++) rest += (p[i] & 0xC0) == 0x80; \
           m -= rest; \
         } \
         AT(uint64_t, _JIT_D) = m; TAIL; }"
            .into(),
    );
    // `str.concat` of a literal and a string (`rtcall.rs::str_concat`), with
    // `A` and `B` the two operands and `D` the result. A literal has no block,
    // so a result of 1 to 128 bytes is the runtime's path 3 done here: one
    // fresh block of exactly `n` bytes and two copies. The empty result and a
    // longer one are `buri_rt_str_concat`. The hint is at 0.9, not
    // `__builtin_expect`'s, or Apple's clang splits the call into a
    // `.cold.1` function (the shared fork's comment, G2, says why).
    o.push(
        "strcat",
        "void $NAME(ARGS0) { const uint64_t *a = &AT(uint64_t, _JIT_A), \
         *b = &AT(uint64_t, _JIT_B); uint64_t al = a[2], bl = b[2]; \
         uint64_t la = al & 0x7FFFFFFFFFFFFFFFull, lb = bl & 0x7FFFFFFFFFFFFFFFull, \
         n = la + lb; \
         if (__builtin_expect_with_probability(n - 1 < 128, 1, 0.9)) { \
           char *p = (char *)(uintptr_t)buri_rt_alloc(n); \
           copy_n(p, (const char *)(uintptr_t)a[1], la); \
           copy_n(p + la, (const char *)(uintptr_t)b[1], lb); \
           uint64_t *d = &AT(uint64_t, _JIT_D); \
           d[0] = (uint64_t)(uintptr_t)p; d[1] = (uint64_t)(uintptr_t)p; \
           d[2] = n | (al & bl & 0x8000000000000000ull); \
         } else { \
           buri_rt_str_concat(a[0], a[1], al, b[0], b[1], bl, &AT(uint64_t, _JIT_D)); \
         } TAIL0; }"
            .into(),
    );
    // A template's first join when its left side is a literal
    // (`rtcall.rs::str_concat`): `strcat`, with `C` the raw byte count of the
    // parts still to come. The fresh block holds them too, so the joins after
    // this one write into it. The hint is `strcat`'s, for the same reason.
    o.push(
        "strcat/room",
        "void $NAME(ARGS0) { const uint64_t *a = &AT(uint64_t, _JIT_A), \
         *b = &AT(uint64_t, _JIT_B); uint64_t al = a[2], bl = b[2], \
         rest = AT(uint64_t, _JIT_C); \
         uint64_t la = al & 0x7FFFFFFFFFFFFFFFull, lb = bl & 0x7FFFFFFFFFFFFFFFull, \
         n = la + lb; \
         if (__builtin_expect_with_probability(n - 1 < 128, 1, 0.9)) { \
           char *p = (char *)(uintptr_t)buri_rt_alloc(n + (rest & 0x7FFFFFFFFFFFFFFFull)); \
           copy_n(p, (const char *)(uintptr_t)a[1], la); \
           copy_n(p + la, (const char *)(uintptr_t)b[1], lb); \
           uint64_t *d = &AT(uint64_t, _JIT_D); \
           d[0] = (uint64_t)(uintptr_t)p; d[1] = (uint64_t)(uintptr_t)p; \
           d[2] = n | (al & bl & 0x8000000000000000ull); \
         } else { \
           buri_rt_str_concat_room(a[0], a[1], al, b[1], bl, rest, &AT(uint64_t, _JIT_D)); \
         } TAIL0; }"
            .into(),
    );
    // The byte count of one more part, `A` its length word, added into `D`
    // for `strcat/room` and `buri_rt_str_concat_room`.
    o.push(
        "strroom",
        "void $NAME(ARGS0) { AT(uint64_t, _JIT_D) += AT(uint64_t, _JIT_A) & 0x7FFFFFFFFFFFFFFFull; \
         TAIL0; }"
            .into(),
    );
    // `Equal` and `compare` at `Str` (`rtcall.rs::str_order`), with `A` and
    // `B` the two operands and `D` the answer: `Bool`, and `Order`'s tag. The
    // bytes are compared here and the runtime is never called, which was a
    // call of six arguments for what is a few words of most texts. Two
    // lengths that differ are unequal unread, and so are the ASCII flags
    // left out of them. Two views of the same bytes are equal unread, as in
    // `buri_rt_str_equal`.
    o.push(
        "streq",
        "void $NAME(ARGS0) { const uint64_t *a = &AT(uint64_t, _JIT_A), \
         *b = &AT(uint64_t, _JIT_B); const char *p = (const char *)(uintptr_t)a[1], \
         *q = (const char *)(uintptr_t)b[1]; \
         AT(uint64_t, _JIT_D) = ((a[2] ^ b[2]) << 1) == 0 \
           && (p == q || bytes_order(p, q, a[2] & 0x7FFFFFFFFFFFFFFFull) == 0); TAIL0; }"
            .into(),
    );
    o.push(
        "strcmp",
        "void $NAME(ARGS0) { const uint64_t *a = &AT(uint64_t, _JIT_A), \
         *b = &AT(uint64_t, _JIT_B); const char *p = (const char *)(uintptr_t)a[1], \
         *q = (const char *)(uintptr_t)b[1]; \
         uint64_t la = a[2] & 0x7FFFFFFFFFFFFFFFull, lb = b[2] & 0x7FFFFFFFFFFFFFFFull; \
         int c = p == q && la == lb ? 0 : bytes_order(p, q, la < lb ? la : lb); \
         if (!c) c = (la > lb) - (la < lb); \
         AT(uint64_t, _JIT_D) = (uint64_t)(c + 1); TAIL0; }"
            .into(),
    );
    // A box (`emit::box_into`): a block of exactly the value's width, written
    // whole, so it needs neither `elemalloc`'s zeroing nor its index.
    //
    // And a value at a constant offset from a pointer, read into the frame or
    // written out of it (`lists.rs::ptr_load`, `ptr_store`): a box read back,
    // a closure's environment, a thunk's arguments. The offset is a hole the
    // addressing fold puts in the load's own field, where the indexed family
    // needs an index in a slot and a multiply.
    for n in ELEM_WIDTHS {
        o.push(
            &format!("box/{n}"),
            format!(
                "void $NAME(ARGS0) {{ uint64_t p = buri_rt_alloc({n}); \
                 memcpy((void *)(uintptr_t)p, (const char *)fp + OFF(_JIT_A), {n}); \
                 AT(uint64_t, _JIT_D) = p; TAIL0; }}"
            ),
        );
        let from = "(const char *)(uintptr_t)AT(uint64_t, _JIT_A) + OFF(_JIT_N)";
        let read = match n {
            1 | 2 | 4 => format!(
                "AT(uint64_t, _JIT_D) = (uint64_t)*(const uint{}_t *)({from});",
                n.saturating_mul(8)
            ),
            _ => format!("memcpy((char *)fp + OFF(_JIT_D), {from}, {n});"),
        };
        o.push(
            &format!("pload/{n}"),
            format!("void $NAME(ARGS) {{ {read} TAIL; }}"),
        );
        o.push(
            &format!("pput/{n}"),
            format!(
                "void $NAME(ARGS) {{ memcpy((char *)(uintptr_t)AT(uint64_t, _JIT_A) + OFF(_JIT_N), \
                 (const char *)fp + OFF(_JIT_D), {n}); TAIL; }}"
            ),
        );
    }
    // The widths with no fixed stencil: the size is a hole, copied by
    // `copy_n`, as `eload/n` is.
    o.push(
        "pload/n",
        "void $NAME(ARGS) { copy_n((char *)fp + OFF(_JIT_D), \
         (const char *)(uintptr_t)AT(uint64_t, _JIT_A) + OFF(_JIT_N), OFF(_JIT_P)); TAIL; }"
            .into(),
    );
    o.push(
        "pput/n",
        "void $NAME(ARGS) { copy_n((char *)(uintptr_t)AT(uint64_t, _JIT_A) + OFF(_JIT_N), \
         (const char *)fp + OFF(_JIT_D), OFF(_JIT_P)); TAIL; }"
            .into(),
    );
    // A list of constant numbers (`Inst::MakeArray`): the zero-filled block
    // at `R`, whose first use copies in the capacity and elements, `N` words
    // from the pool's `M` on, and stores the `IMMORTAL` count last, so that a
    // thread that reads it reads the elements too. `C` is the length. The
    // empty `asm` keeps the loop a loop, not a `memcpy` call. The hint is at
    // 0.9, not `__builtin_expect`'s, or Apple's clang splits the copy into a
    // `.cold.1` function (the shared fork's comment, G2, says why).
    o.push(
        "list/const",
        "void $NAME(ARGS) { uint64_t *h = (uint64_t *)(uintptr_t)_JIT_R; \
         if (__builtin_expect_with_probability(__atomic_load_n(h, __ATOMIC_ACQUIRE) == 0, 0, 0.9)) { \
         uint64_t *d = h + 1; const uint64_t *s = (const uint64_t *)(uintptr_t)_JIT_M + 1; \
         for (uint64_t n = OFF(_JIT_N); n; n--) { *d++ = *s++; \
         __asm__ volatile(\"\" : \"+r\"(d), \"+r\"(s) :: \"memory\"); } \
         __atomic_store_n(h, (uint64_t)-1, __ATOMIC_RELEASE); } \
         AT(uint64_t, _JIT_D) = (uint64_t)(uintptr_t)(h + 2); \
         *(uint64_t *)((char *)fp + OFF(_JIT_D) + 8) = OFF(_JIT_C); TAIL; }"
            .into(),
    );
    o.push(
        "box/n",
        "void $NAME(ARGS0) { uint64_t p = buri_rt_alloc(OFF(_JIT_N)); \
         copy_n((char *)(uintptr_t)p, (const char *)fp + OFF(_JIT_A), OFF(_JIT_N)); \
         AT(uint64_t, _JIT_D) = p; TAIL0; }"
            .into(),
    );
    // A box of an enum with fieldless variants (`emit::box_into`): bit `t` of
    // the `P` hole says variant `t` has no fields, and such a value is
    // `buri_rt_fieldless`'s `IMMORTAL` block for tag `t`, whose address is
    // the `R` hole plus a stride a tag. The tag is the value's first byte,
    // because a tagged enum's tag is at offset 0 and the variants this takes
    // are fewer than 64. The 0.9 hint keeps the allocating side whole (see
    // the count stencils' note on Apple's clang).
    for (key, size, copy) in ELEM_WIDTHS
        .iter()
        .filter(|n| (8..=FIELDLESS_BYTES).contains(*n))
        .map(|n| {
            (
                format!("box/fl/{n}"),
                n.to_string(),
                format!("memcpy((void *)(uintptr_t)p, (const char *)fp + OFF(_JIT_A), {n});"),
            )
        })
        .chain(std::iter::once((
            String::from("box/fl/n"),
            String::from("OFF(_JIT_N)"),
            String::from(
                "copy_n((char *)(uintptr_t)p, (const char *)fp + OFF(_JIT_A), OFF(_JIT_N));",
            ),
        )))
    {
        o.push(
            &key,
            format!(
                "void $NAME(ARGS0) {{ uint64_t t = *((const uint8_t *)fp + OFF(_JIT_A)); uint64_t p; \
                 if (__builtin_expect_with_probability((OFF(_JIT_P) >> t) & 1, 0, 0.9)) {{ \
                 p = (uint64_t)(uintptr_t)_JIT_R + {FIELDLESS_HEADER} + t * {FIELDLESS_STRIDE}; \
                 }} else {{ p = buri_rt_alloc({size}); {copy} }} \
                 AT(uint64_t, _JIT_D) = p; TAIL0; }}"
            ),
        );
    }
    // The discriminant of a niche-encoded enum: the second niche, where `.None`
    // is a null pointer and the tag is a comparison.
    o.push(
        "niche_tag",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = AT(uint64_t, _JIT_A) == 0 \
         ? (uint64_t)OFF(_JIT_N) : (uint64_t)OFF(_JIT_P); TAIL; }"
            .into(),
    );
    // Float/integer conversions, for `number.*.toF64` and friends.
    o.push("cvt/i2f", "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = f64_bits((double)(int64_t)AT(uint64_t, _JIT_A)); TAIL; }".into());
    o.push(
        "cvt/u2f",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = f64_bits((double)AT(uint64_t, _JIT_A)); TAIL; }"
            .into(),
    );
    // Straight to binary32: through a double would round twice.
    // `u64_f32` rather than `(float)`, so that Valgrind rounds once too.
    o.push("cvt/i2f32", "void $NAME(ARGS) { uint64_t x = AT(uint64_t, _JIT_A); float f = u64_f32((x >> 63) ? 0 - x : x); AT(uint64_t, _JIT_D) = f32_bits((x >> 63) ? -f : f); TAIL; }".into());
    o.push("cvt/u2f32", "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = f32_bits(u64_f32(AT(uint64_t, _JIT_A))); TAIL; }".into());
    // A float to a signed 64-bit integer is **modular**: truncated toward zero,
    // then its low sixty-four bits, with `NaN` and the infinities at zero, which
    // is what `wrapTo*` means on every backend (SPEC 6.2.1) and what a narrower
    // target then takes the low bits of. `fmod` by `2^64` is exact, keeps a
    // value already in range as it is, and leaves any other one subtraction
    // from range. A
    // *checked* conversion only reaches this inside the target's range, where
    // the answer is the plain cast. Written without an early exit: a stencil
    // whose special case left by a path of its own skipped the store.
    //
    // The unsigned direction saturates. Only `convert_checked` uses it, for a
    // `U64` above `2^63`, and only inside the range.
    o.push("cvt/f2i", "void $NAME(ARGS) { uint64_t bits = AT(uint64_t, _JIT_A); double x = ((bits >> 52) & 0x7ff) == 0x7ff ? 0.0 : bits_f64(bits); double m = buri_fmod(x, 18446744073709551616.0); m = m >= 9223372036854775808.0 ? m - 18446744073709551616.0 : m; m = m < -9223372036854775808.0 ? m + 18446744073709551616.0 : m; AT(uint64_t, _JIT_D) = (uint64_t)(int64_t)m; TAIL; }".into());
    o.push("cvt/f2u", "void $NAME(ARGS) { double x = bits_f64(AT(uint64_t, _JIT_A)); uint64_t r; if (x != x) r = 0; else if (x >= 18446744073709551616.0) r = UINT64_MAX; else if (x <= 0.0) r = 0; else r = (uint64_t)x; AT(uint64_t, _JIT_D) = r; TAIL; }".into());
    o.push("cvt/f2f32", "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = f32_bits((float)bits_f64(AT(uint64_t, _JIT_A))); TAIL; }".into());
    o.push("cvt/f322f", "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = f64_bits((double)bits_f32(AT(uint64_t, _JIT_A))); TAIL; }".into());
}

/// The types direct arithmetic is generated for.
fn types_for() -> Vec<Sc> {
    let mut v: Vec<Sc> = CORE_TYPES.to_vec();
    v.extend_from_slice(&NARROW_TYPES);
    v
}

/// Operand-location combinations.
fn locs_for() -> Vec<Loc> {
    let mut v = vec![Loc::Frame, Loc::Imm];
    v.extend(Reg::ALL.map(Loc::Reg));
    v
}

fn dsts_for() -> Vec<Loc> {
    let mut v = vec![Loc::Frame];
    v.extend(Reg::ALL.map(Loc::Reg));
    v
}

fn arithmetic(o: &mut Out) -> Result<(), String> {
    let locs = locs_for();
    let dsts = dsts_for();
    for t in types_for() {
        for (name, cop, is_cmp) in BIN_OPS {
            if !op_applies(name, t) {
                continue;
            }
            for a in &locs {
                for b in &locs {
                    // A constant left operand is folded by the emitter for
                    // the commutative operations and is rare otherwise;
                    // generating it would double the library for nothing. The
                    // exception is an `Int` taken from a constant, `k - x`,
                    // which a `match` arm negating a payload spells.
                    if matches!(a, Loc::Imm)
                        && !(name == "sub" && t.tag == I64.tag && !matches!(b, Loc::Imm))
                    {
                        continue;
                    }
                    for d in &dsts {
                        let rt = if is_cmp { U64 } else { t };
                        let ra = read(t, *a, "A");
                        let rb = read(t, *b, "B");
                        let expr = binary_expr(t, name, cop, &ra, &rb);
                        let mut guard = if (name == "div" || name == "rem") && !t.float {
                            format!("if (({}) == 0) buri_rt_abort_div_zero();\n  ", rb)
                        } else {
                            String::new()
                        };
                        // An immediate divisor is never -1 (`zero_divisor` in
                        // `jit.rs` keeps it in a slot), so its quotient fits.
                        if name == "div" && t.signed && !t.float && !matches!(b, Loc::Imm) {
                            guard.push_str(&min_over_minus_one(t, &ra, &rb));
                        }
                        let w = write(rt, *d, &expr)?;
                        let key =
                            format!("bin/{name}/{}/{}{}/{}", t.tag, a.tag(), b.tag(), d.tag());
                        o.push(&key, format!("void $NAME(ARGS) {{ {guard}{w} TAIL; }}"));
                    }
                }
            }
        }
        if !t.float {
            checked_arithmetic(o, t, &locs, &dsts)?;
        }
        // Unary. A signed negation aborts at the minimum, which has none.
        for (name, cop) in [("neg", "-"), ("bnot", "~")] {
            if name == "bnot" && t.float {
                continue;
            }
            for a in &locs {
                if matches!(a, Loc::Imm) {
                    continue;
                }
                for d in &dsts {
                    let ra = read(t, *a, "A");
                    let (guard, expr) = if name == "neg" && t.signed && !t.float {
                        (
                            format!(
                                "{cty} r; if (__builtin_sub_overflow(({cty})0, {ra}, &r)) \
                                 OVERFLOW();\n  ",
                                cty = t.cty
                            ),
                            String::from("r"),
                        )
                    } else {
                        (String::new(), format!("{cop}({ra})"))
                    };
                    let w = write(t, *d, &expr)?;
                    o.push(
                        &format!("un/{name}/{}/{}/{}", t.tag, a.tag(), d.tag()),
                        format!("void $NAME(ARGS) {{ {guard}{w} TAIL; }}"),
                    );
                }
            }
        }
    }
    checks(o)?;
    compares(o);
    wide(o);
    // Hardware IEEE-754 `f64::sqrt` and `f64::abs` (`math.squareRoot`,
    // `math.absoluteFloat`).
    for (name, helper) in [("sqrt", "buri_sqrt"), ("abs", "buri_fabs")] {
        for a in &locs {
            if matches!(a, Loc::Imm) {
                continue;
            }
            for d in &dsts {
                let expr = format!("{helper}({})", read(F64, *a, "A"));
                let w = write(F64, *d, &expr)?;
                o.push(
                    &format!("{name}/f64/{}/{}", a.tag(), d.tag()),
                    format!("void $NAME(ARGS) {{ {w} TAIL; }}"),
                );
            }
        }
    }
    // Signed division and remainder by a positive power of two (2^s, with
    // `_JIT_N = 64 - s` and `_JIT_P = s`, `1 <= s <= bits - 2`), matching
    // truncation toward zero without a divide instruction.
    for t in [I8, I16, I32, I64] {
        for a in &locs {
            if matches!(a, Loc::Imm) {
                continue;
            }
            let ra = read(t, *a, "A");
            for d in &dsts {
                let w_div = write(t, *d, &format!("({})q", t.cty))?;
                let w_rem = write(t, *d, &format!("({})r", t.cty))?;
                o.push(
                    &format!("sdiv2/{}/{}/{}", t.tag, a.tag(), d.tag()),
                    format!(
                        "void $NAME(ARGS) {{ int64_t x = (int64_t)({ra}); \
                         int64_t q = (x + (int64_t)((uint64_t)x >> 63)) >> 1; \
                         {w_div} TAIL; }}"
                    ),
                );
                o.push(
                    &format!("srem2/{}/{}/{}", t.tag, a.tag(), d.tag()),
                    format!(
                        "void $NAME(ARGS) {{ int64_t x = (int64_t)({ra}); \
                         int64_t r = (int64_t)((uint64_t)x - \
                         ((uint64_t)(x + (int64_t)((uint64_t)x >> 63)) & ~(uint64_t)1)); \
                         {w_rem} TAIL; }}"
                    ),
                );
                o.push(
                    &format!("sdivp2/{}/{}/{}", t.tag, a.tag(), d.tag()),
                    format!(
                        "void $NAME(ARGS) {{ int64_t x = (int64_t)({ra}); \
                         uint64_t bias = ((uint64_t)(x >> 63)) >> OFF(_JIT_N); \
                         int64_t q = (x + (int64_t)bias) >> OFF(_JIT_P); \
                         {w_div} TAIL; }}"
                    ),
                );
                o.push(
                    &format!("sremp2/{}/{}/{}", t.tag, a.tag(), d.tag()),
                    format!(
                        "void $NAME(ARGS) {{ int64_t x = (int64_t)({ra}); \
                         uint64_t bias = ((uint64_t)(x >> 63)) >> OFF(_JIT_N); \
                         int64_t q = (x + (int64_t)bias) >> OFF(_JIT_P); \
                         int64_t r = (int64_t)((uint64_t)x - ((uint64_t)q << OFF(_JIT_P))); \
                         {w_rem} TAIL; }}"
                    ),
                );
            }
        }
    }
    // Boolean not, which the IR spells `UnOp::Not` on an `I1`.
    for a in &locs {
        if matches!(a, Loc::Imm) {
            continue;
        }
        for d in &dsts {
            let expr = format!("(({}) ^ 1)", read(U64, *a, "A"));
            let w = write(U64, *d, &expr)?;
            o.push(
                &format!("un/lnot/b/{}/{}", a.tag(), d.tag()),
                format!("void $NAME(ARGS) {{ {w} TAIL; }}"),
            );
        }
    }
    Ok(())
}

/// `if (a == MIN && b == -1) OVERFLOW();` for a signed division: the one
/// quotient outside its type.
fn min_over_minus_one(t: Sc, ra: &str, rb: &str) -> String {
    let cty = t.cty;
    format!(
        "if ((({ra}) == ({cty})((uint{bits}_t)1 << {top})) & (({rb}) == ({cty})-1)) \
         OVERFLOW();\n  ",
        bits = t.bits,
        top = t.bits.saturating_sub(1)
    )
}

/// `addv`, `subv` and `mulv`: a program's integer `+`, `-` and `*`, which
/// abort with `integer overflow` when the answer is outside the type. The
/// plain `add`, `sub` and `mul` wrap, for the middle end's own arithmetic and
/// for `wrappingAdd` and its siblings. The locations are `add`'s, including
/// `k - x` at `I64`.
fn checked_arithmetic(o: &mut Out, t: Sc, locs: &[Loc], dsts: &[Loc]) -> Result<(), String> {
    for (name, builtin) in [
        ("addv", "__builtin_add_overflow"),
        ("subv", "__builtin_sub_overflow"),
        ("mulv", "__builtin_mul_overflow"),
    ] {
        for a in locs {
            for b in locs {
                if matches!(a, Loc::Imm)
                    && !(name == "subv" && t.tag == I64.tag && !matches!(b, Loc::Imm))
                {
                    continue;
                }
                for d in dsts {
                    let (ra, rb) = (read(t, *a, "A"), read(t, *b, "B"));
                    let w = write(t, *d, "r")?;
                    o.push(
                        &format!("bin/{name}/{}/{}{}/{}", t.tag, a.tag(), b.tag(), d.tag()),
                        format!(
                            "void $NAME(ARGS) {{ {cty} r; if ({builtin}({ra}, {rb}, &r)) \
                             OVERFLOW();\n  {w} TAIL; }}",
                            cty = t.cty
                        ),
                    );
                }
            }
        }
    }
    Ok(())
}

/// `compare` at an integer: `Less`, `Equal` or `Greater` (`rtcall::LESS`,
/// `EQUAL`, `GREATER`, the declaration order `middle::layout` gives a bare
/// three-variant enum) stored as a tag of `w` bytes.
///
/// One stencil rather than two tests, two branches and three stores: clang
/// turns the nested conditional into two compares and a pair of `csel`s, and a
/// sort spends most of its time here.
fn compares(o: &mut Out) {
    for t in [I64, U64, I32, U32, I16, U16, I8, U8] {
        for (w, bits) in [(1u32, 8u32), (2, 16), (4, 32), (8, 64)] {
            let (a, b) = (read(t, Loc::Frame, "A"), read(t, Loc::Frame, "B"));
            o.push(
                &format!("cmp3/{}/{w}", t.tag),
                format!(
                    "void $NAME(ARGS) {{ {cty} a = {a}, b = {b}; \
                     AT(uint{bits}_t, _JIT_D) = (uint{bits}_t)(a < b ? 0 : (a > b ? 2 : 1)); TAIL; }}",
                    cty = t.cty,

                ),
            );
        }
    }
}

/// `(result, did it overflow)` for the four operations `Checked` and
/// `Saturating` are built out of.
///
/// One stencil per operation and width rather than a sequence of ordinary ones,
/// because the test is different at every width and clang already has it:
/// `__builtin_*_overflow` is exact at the operand's **own** type, which is the
/// bound SPEC 6.2.2 names and every backend checks. Writing it
/// as an extend, a sixty-four-bit operation and a range test would be right at
/// eight, sixteen and thirty-two bits and wrong at sixty-four, where no wider
/// type exists to do the arithmetic in.
///
/// Generated at every integer width, because this is correctness rather than a
/// specialisation.
fn checks(o: &mut Out) -> Result<(), String> {
    for t in [I8, I16, I32, I64, U8, U16, U32, U64] {
        let cty = t.cty;
        let store = |expr: &str| -> String {
            if t.bits == 64 {
                format!("AT(uint64_t, _JIT_D) = (uint64_t)({expr});")
            } else {
                format!(
                    "AT(uint64_t, _JIT_D) = (uint64_t)(uint{}_t)({expr});",
                    t.bits
                )
            }
        };
        for (name, builtin) in [
            ("add", "__builtin_add_overflow"),
            ("sub", "__builtin_sub_overflow"),
            ("mul", "__builtin_mul_overflow"),
        ] {
            o.push(
                &format!("chk/{name}/{}", t.tag),
                format!(
                    "void $NAME(ARGS) {{ {cty} a = AT({cty}, _JIT_A), b = AT({cty}, _JIT_B), r; \
                     AT(uint64_t, _JIT_N) = (uint64_t){builtin}(a, b, &r); {} TAIL; }}",
                    store("r")
                ),
            );
        }
        // Two ways to fail, and the divide must not be reached on either: a
        // zero divisor traps, and `MIN / -1` is the one signed quotient with no
        // representation. The divisor is replaced with `1` on both, so the
        // instruction is always well defined and the answer is discarded.
        let bad = if t.signed {
            format!(
                "(b == 0) || (a == ({cty})((uint{}_t)1 << {}) && b == ({cty})-1)",
                t.bits,
                t.bits.saturating_sub(1)
            )
        } else {
            String::from("(b == 0)")
        };
        o.push(
            &format!("chk/div/{}", t.tag),
            format!(
                "void $NAME(ARGS) {{ {cty} a = AT({cty}, _JIT_A), b = AT({cty}, _JIT_B); \
                 uint64_t bad = ({bad}) ? 1 : 0; {cty} s = bad ? ({cty})1 : b; \
                 AT(uint64_t, _JIT_N) = bad; {} TAIL; }}",
                store("a / s")
            ),
        );
        // A remainder cannot leave the type's range, so a zero divisor is the
        // whole of what can go wrong. `MIN % -1` is `0` and the instruction
        // still traps on it, so `-1` is replaced by `1` — which gives `0` too.
        let substitute = if t.signed {
            format!("(b == 0 || b == ({cty})-1) ? ({cty})1 : b")
        } else {
            format!("(b == 0) ? ({cty})1 : b")
        };
        o.push(
            &format!("chk/rem/{}", t.tag),
            format!(
                "void $NAME(ARGS) {{ {cty} a = AT({cty}, _JIT_A), b = AT({cty}, _JIT_B); \
                 AT(uint64_t, _JIT_N) = (b == 0) ? 1 : 0; {cty} s = {substitute}; \
                 {} TAIL; }}",
                store("a % s")
            ),
        );
        // Negation. Signed: only the minimum has no negative. Unsigned: only
        // zero has one at all.
        let negation = if t.signed {
            format!(
                "uint64_t bad = (a == ({cty})((uint{}_t)1 << {})) ? 1 : 0; \
                 {cty} r = bad ? ({cty})0 : ({cty})(0 - (uint{}_t)a);",
                t.bits,
                t.bits.saturating_sub(1),
                t.bits
            )
        } else {
            format!("uint64_t bad = (a != 0) ? 1 : 0; {cty} r = ({cty})0;")
        };
        o.push(
            &format!("chk/neg/{}", t.tag),
            format!(
                "void $NAME(ARGS) {{ {cty} a = AT({cty}, _JIT_A); {negation} \
                 AT(uint64_t, _JIT_N) = bad; {} TAIL; }}",
                store("r")
            ),
        );
        // The one member of `Checked` that is a loop. Exponentiation by
        // squaring, with `__builtin_mul_overflow` at the type's own width after
        // every multiplication — the same test `chk/mul` makes, made repeatedly.
        // No call, so this is still a leaf stencil.
        o.push(
            &format!("chk/pow/{}", t.tag),
            format!(
                "void $NAME(ARGS) {{ {cty} b = AT({cty}, _JIT_A); \
                 int64_t e = (int64_t)AT(uint64_t, _JIT_B); \
                 {cty} acc = ({cty})1; uint64_t bad = (e < 0) ? 1 : 0; \
                 while (!bad && e > 0) {{ \
                 if (e & 1) {{ if (__builtin_mul_overflow(acc, b, &acc)) {{ bad = 1; break; }} }} \
                 e >>= 1; \
                 if (e > 0 && __builtin_mul_overflow(b, b, &b)) {{ bad = 1; break; }} }} \
                 AT(uint64_t, _JIT_N) = bad; {} TAIL; }}",
                store("acc")
            ),
        );
    }
    Ok(())
}

/// The two types a frame slot holds in sixteen bytes.
///
/// A separate family rather than two more rows in [`types_for`], because the
/// CPS register file is sixty-four bits wide: every operand and every
/// destination here is a **frame slot**, and the `Imm` variant would need a
/// 128-bit hole that `_JIT_K` is not. `jit::constants` only folds a literal
/// into an operand whose `fi` stencil exists, so not generating one is what
/// keeps a 128-bit constant materialised.
///
/// Nothing about this is a specialisation: `core/number` declares `I128` and `U128` at
/// every operation the other widths have, so a library without these is a
/// library that refuses a program rather than one that compiles it slower.
fn wide(o: &mut Out) {
    for t in [I128, U128] {
        let (tag, cty) = (t.tag, t.cty);
        let a = format!("(({cty})rd128(fp, OFF(_JIT_A)))");
        let b = format!("(({cty})rd128(fp, OFF(_JIT_B)))");
        for (name, cop, is_cmp) in BIN_OPS {
            if matches!(name, "shl" | "shr") {
                continue;
            }
            if matches!(name, "div" | "rem") {
                let want = if name == "div" { "q" } else { "r" };
                let guard = if name == "div" && t.signed {
                    "if (x == (u128_t)1 << 127 && y == ~(u128_t)0) OVERFLOW(); "
                } else {
                    ""
                };
                o.push(
                    &format!("bin/{name}/{tag}/ff/f"),
                    format!(
                        "void $NAME(ARGS0) {{ u128_t x = rd128(fp, OFF(_JIT_A)), \
                         y = rd128(fp, OFF(_JIT_B)); {guard}uint64_t q[2], r[2]; \
                         buri_rt_i128_divmod((uint64_t)x, (uint64_t)(x >> 64), \
                         (uint64_t)y, (uint64_t)(y >> 64), {}, q, r); \
                         memcpy((char *)fp + OFF(_JIT_D), {want}, 16); TAIL0; }}",
                        u32::from(t.signed)
                    ),
                );
                continue;
            }
            let body = if is_cmp {
                format!("AT(uint64_t, _JIT_D) = (uint64_t)(({a}) {cop} ({b}));")
            } else {
                format!("wr128(fp, OFF(_JIT_D), (u128_t)(({a}) {cop} ({b})));")
            };
            o.push(
                &format!("bin/{name}/{tag}/ff/f"),
                format!("void $NAME(ARGS) {{ {body} TAIL; }}"),
            );
            if is_cmp {
                o.push(
                    &format!("brcmp/{name}/{tag}/ff"),
                    format!(
                        "void $NAME(ARGS) {{ if (({a}) {cop} ({b})) \
                         {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                         else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
                    ),
                );
            }
        }
        for (name, cop) in [("neg", "-"), ("bnot", "~")] {
            let body = if name == "neg" && t.signed {
                format!(
                    "{cty} r; if (__builtin_sub_overflow(({cty})0, {a}, &r)) \
                     OVERFLOW(); wr128(fp, OFF(_JIT_D), (u128_t)r);"
                )
            } else {
                format!("wr128(fp, OFF(_JIT_D), (u128_t)({cop}{a}));")
            };
            o.push(
                &format!("un/{name}/{tag}/f/f"),
                format!("void $NAME(ARGS) {{ {body} TAIL; }}"),
            );
        }
        for (name, builtin) in [
            ("addv", "__builtin_add_overflow"),
            ("subv", "__builtin_sub_overflow"),
            ("mulv", "__builtin_mul_overflow"),
        ] {
            o.push(
                &format!("bin/{name}/{tag}/ff/f"),
                format!(
                    "void $NAME(ARGS) {{ {cty} r; if ({builtin}({a}, {b}, &r)) \
                     OVERFLOW(); wr128(fp, OFF(_JIT_D), (u128_t)r); TAIL; }}"
                ),
            );
        }
        // The overflow pair, as `checks` builds it at every other width.
        for (name, builtin) in [
            ("add", "__builtin_add_overflow"),
            ("sub", "__builtin_sub_overflow"),
            ("mul", "__builtin_mul_overflow"),
        ] {
            o.push(
                &format!("chk/{name}/{tag}"),
                format!(
                    "void $NAME(ARGS) {{ {cty} x = {a}, y = {b}, r; \
                     AT(uint64_t, _JIT_N) = (uint64_t){builtin}(x, y, &r); \
                     wr128(fp, OFF(_JIT_D), (u128_t)r); TAIL; }}"
                ),
            );
        }
        let bad = if t.signed {
            format!("(y == 0) || (x == ({cty})((u128_t)1 << 127) && y == ({cty})-1)")
        } else {
            String::from("(y == 0)")
        };
        o.push(
            &format!("chk/div/{tag}"),
            format!(
                "void $NAME(ARGS0) {{ {cty} x = {a}, y = {b}; \
                 uint64_t bad = ({bad}) ? 1 : 0; uint64_t q[2] = {{0, 0}}, r[2]; \
                 if (!bad) buri_rt_i128_divmod((uint64_t)(u128_t)x, (uint64_t)((u128_t)x >> 64), \
                 (uint64_t)(u128_t)y, (uint64_t)((u128_t)y >> 64), {}, q, r); \
                 AT(uint64_t, _JIT_N) = bad; \
                 memcpy((char *)fp + OFF(_JIT_D), q, 16); TAIL0; }}",
                u32::from(t.signed)
            ),
        );
        // The remainder, off the same divmod. A zero divisor is the only
        // failure; `MIN % -1` is `0`, which `buri_rt_i128_divmod` answers
        // without dividing.
        o.push(
            &format!("chk/rem/{tag}"),
            format!(
                "void $NAME(ARGS0) {{ {cty} x = {a}, y = {b}; \
                 uint64_t bad = (y == 0) ? 1 : 0; uint64_t q[2], r[2] = {{0, 0}}; \
                 if (!bad) buri_rt_i128_divmod((uint64_t)(u128_t)x, (uint64_t)((u128_t)x >> 64), \
                 (uint64_t)(u128_t)y, (uint64_t)((u128_t)y >> 64), {}, q, r); \
                 AT(uint64_t, _JIT_N) = bad; \
                 memcpy((char *)fp + OFF(_JIT_D), r, 16); TAIL0; }}",
                u32::from(t.signed)
            ),
        );
        let no_negative = if t.signed {
            format!("(x == ({cty})((u128_t)1 << 127))")
        } else {
            String::from("(x != 0)")
        };
        o.push(
            &format!("chk/neg/{tag}"),
            format!(
                "void $NAME(ARGS) {{ {cty} x = {a}; uint64_t bad = {no_negative} ? 1 : 0; \
                 wr128(fp, OFF(_JIT_D), bad ? (u128_t)0 : (u128_t)(0 - (u128_t)x)); \
                 AT(uint64_t, _JIT_N) = bad; TAIL; }}"
            ),
        );
        o.push(
            &format!("chk/pow/{tag}"),
            format!(
                "void $NAME(ARGS) {{ {cty} v = {a}; \
                 int64_t e = (int64_t)AT(uint64_t, _JIT_B); \
                 {cty} acc = ({cty})1; uint64_t bad = (e < 0) ? 1 : 0; \
                 while (!bad && e > 0) {{ \
                 if (e & 1) {{ if (__builtin_mul_overflow(acc, v, &acc)) {{ bad = 1; break; }} }} \
                 e >>= 1; \
                 if (e > 0 && __builtin_mul_overflow(v, v, &v)) {{ bad = 1; break; }} }} \
                 wr128(fp, OFF(_JIT_D), (u128_t)acc); AT(uint64_t, _JIT_N) = bad; TAIL; }}"
            ),
        );
        // A sixty-four-bit word widened into one, and a sixteen-byte value
        // narrowed back. The source of a widening has already been
        // sign-extended to sixty-four bits where its type is signed
        // (`emit.rs::widen`), so the two forms differ only in what the top half
        // becomes.
        o.push(
            &format!("cvt/to/{tag}/i"),
            String::from(
                "void $NAME(ARGS) { wr128(fp, OFF(_JIT_D), \
                 (u128_t)(i128_t)(int64_t)AT(uint64_t, _JIT_A)); TAIL; }",
            ),
        );
        o.push(
            &format!("cvt/to/{tag}/u"),
            String::from(
                "void $NAME(ARGS) { wr128(fp, OFF(_JIT_D), \
                 (u128_t)AT(uint64_t, _JIT_A)); TAIL; }",
            ),
        );
        // A double's low 128 bits after truncation toward zero, built from its
        // mantissa and exponent: the 128-bit `cvt/f2i`. `NaN` and the
        // infinities have the largest exponent, so they land at zero with
        // every value whose low 128 bits are all zero. Signed and unsigned
        // are the same bits.
        o.push(
            &format!("cvt/to/{tag}/f"),
            String::from(
                "void $NAME(ARGS) { uint64_t bits = AT(uint64_t, _JIT_A); \
                 int e = (int)((bits >> 52) & 0x7ff) - 1075; \
                 u128_t m = (u128_t)((bits & 0xfffffffffffffULL) | 0x10000000000000ULL); \
                 u128_t r = (e >= 128 || e <= -64) ? 0 : e >= 0 ? m << e : m >> -e; \
                 wr128(fp, OFF(_JIT_D), (bits >> 63) ? 0 - r : r); TAIL; }",
            ),
        );
        o.push(
            &format!("cvt/from/{tag}/f"),
            format!("void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = f64_bits((double){a}); TAIL; }}"),
        );
        // Straight to binary32: through a double would round twice. Through
        // `u128_f32` rather than `(float)`, whose libgcc `__floattisf` ends in
        // the same `cvtsi2ssq` as `u64_f32`'s note.
        let to_f32 = if t.signed {
            "float f = u128_f32(x < 0 ? 0 - (u128_t)x : (u128_t)x); f = x < 0 ? -f : f;"
        } else {
            "float f = u128_f32(x);"
        };
        o.push(
            &format!("cvt/from/{tag}/f32"),
            format!(
                "void $NAME(ARGS) {{ {cty} x = {a}; {to_f32} \
                 AT(uint64_t, _JIT_D) = f32_bits(f); TAIL; }}"
            ),
        );
        for w in [8u32, 16, 32, 64] {
            o.push(
                &format!("cvt/from/{tag}/{w}"),
                format!(
                    "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = \
                     (uint64_t)(uint{w}_t)rd128(fp, OFF(_JIT_A)); TAIL; }}"
                ),
            );
        }
    }
}

fn control(o: &mut Out) {
    o.push(
        "jump",
        "void $NAME(ARGS) { __attribute__((musttail)) return _JIT_T(PASS); }".into(),
    );
    let locs = locs_for();
    for a in &locs {
        if matches!(a, Loc::Imm) {
            continue;
        }
        let c = read(U64, *a, "A");
        o.push(
            &format!("br/{}", a.tag()),
            format!(
                "void $NAME(ARGS) {{ if ({c}) {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                 else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
            ),
        );
    }
    // (g) The negated branch. A two-target stencil's body is
    // `cmp ; b.cc L ; b _JIT_T ; L: b _JIT_F`, so it is the **false** arm
    // whose branch is the body's last instruction and therefore the only
    // one copy-and-patch can elide. When the IR's `then` side is the block
    // that comes next, the emitter negates the test and swaps the arms
    // rather than paying a branch for the fallthrough.
    for a in &locs {
        if matches!(a, Loc::Imm) {
            continue;
        }
        let c = read(U64, *a, "A");
        o.push(
            &format!("brn/{}", a.tag()),
            format!(
                "void $NAME(ARGS) {{ if (!({c})) {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                 else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
            ),
        );
    }
    for (k, ty) in [("", "uint64_t"), ("8", "uint8_t"), ("32", "uint32_t")] {
        // (l) See `tagbr/eq8`: the byte comparison is widened so that the tag
        // constant folds into the compare.
        let (lhs, rhs) = if k == "8" {
            (
                format!("(uint64_t)AT({ty}, _JIT_A)"),
                "(uint64_t)OFF(_JIT_N)".to_string(),
            )
        } else {
            (format!("AT({ty}, _JIT_A)"), format!("({ty})OFF(_JIT_N)"))
        };
        o.push(
            &format!("tagbr/ne{k}"),
            format!(
                "void $NAME(ARGS) {{ if ({lhs} != {rhs}) \
                 {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                 else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
            ),
        );
    }
    // (d) fused compare-and-branch. The paper's Figure 11b supernode.
    for t in types_for() {
        for (name, cop, is_cmp) in BIN_OPS {
            if !is_cmp {
                continue;
            }
            for a in &locs {
                if matches!(a, Loc::Imm) {
                    continue;
                }
                for b in &locs {
                    let ra = read(t, *a, "A");
                    let rb = read(t, *b, "B");
                    // The same expression the `bin/*` stencil computes —
                    // see [`binary_expr`] for why a float `equal`/`ne` is not
                    // C's, and why fusing the branch has to keep it.
                    let test = binary_expr(t, name, cop, &ra, &rb);
                    o.push(
                        &format!("brcmp/{name}/{}/{}{}", t.tag, a.tag(), b.tag()),
                        format!(
                            "void $NAME(ARGS) {{ if ({test}) \
                             {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                             else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
                        ),
                    );
                }
                if t.float {
                    let ra = read(t, *a, "A");
                    let zero = if t.bits == 32 { "0.0f" } else { "0.0" };
                    let test = binary_expr(t, name, cop, &ra, zero);
                    o.push(
                        &format!("brcmp/{name}/{}/{}z", t.tag, a.tag()),
                        format!(
                            "void $NAME(ARGS) {{ if ({test}) \
                             {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
                             else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
                        ),
                    );
                }
            }
        }
    }
    // Return: the chain stops and control goes back through the link register
    // the caller's `bl` set. Every `Term::Return` is preceded by moves into the
    // frame's return area, so this stencil moves nothing.
    o.push("ret", "void $NAME(ARGS0) { return fp; }".into());
    o.push(
        "abort",
        "void $NAME(ARGS0) { (void)fp; buri_rt_abort((const char *)(uintptr_t)_JIT_M, \
         (uint64_t)OFF(_JIT_N)); }"
            .into(),
    );
    o.push(
        "unreachable",
        "void $NAME(ARGS0) { (void)fp; buri_rt_abort_unreachable(); }".into(),
    );
}

/// (j) The four families cross-block register allocation needs on top of the
/// operand variants: a frame word into a register, a register back into its
/// frame word, and a register into another register.
///
/// The paper's CPS registers only ever hold an expression temporary between the
/// stencil that makes it and the one that eats it, so it never needs any of
/// these. Holding a *loop variable* across a block boundary does: something has
/// to fill the register on the way in and write it back where anything that
/// cannot read a register will look.
fn regmoves(o: &mut Out) {
    for k in 0..CPS_REGISTER_COUNT {
        o.push(
            &format!("ld/r{k}"),
            format!("void $NAME(ARGS) {{ r{k} = AT(uint64_t, _JIT_A); TAIL; }}"),
        );
        o.push(
            &format!("ldg/r{k}"),
            format!("void $NAME(ARGS) {{ g{k} = AT(double, _JIT_A); TAIL; }}"),
        );
        o.push(
            &format!("stw/r{k}"),
            format!("void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = r{k}; TAIL; }}"),
        );
        o.push(
            &format!("stwg/r{k}"),
            format!("void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = f64_bits(g{k}); TAIL; }}"),
        );
        o.push(
            &format!("immr/r{k}"),
            format!("void $NAME(ARGS) {{ r{k} = (uint64_t)OFF(_JIT_N); TAIL; }}"),
        );
        for j in 0..CPS_REGISTER_COUNT {
            if j == k {
                continue;
            }
            o.push(
                &format!("mvr/r{k}/r{j}"),
                format!("void $NAME(ARGS) {{ r{k} = r{j}; TAIL; }}"),
            );
            o.push(
                &format!("mvg/r{k}/r{j}"),
                format!("void $NAME(ARGS) {{ g{k} = g{j}; TAIL; }}"),
            );
        }
    }
}

/// The C return type one shape declares.
fn return_ctype(ret: &str) -> &'static str {
    match ret {
        "i" => "uint64_t",
        "w" => "int32_t",
        "d" => "double",
        "b" => "uint8_t",
        "h" => "uint16_t",
        "u" => "uint32_t",
        _ => "void",
    }
}

/// How the answer reaches the destination slot.
///
/// A frame slot holds an integer **zero-extended**, so every narrow shape casts
/// through its own unsigned width first: that cast is the `movzx` the psABI
/// leaves to the caller, and clang emits it inside the stencil where it costs
/// nothing extra.
fn return_store(ret: &str, call: &str) -> String {
    match ret {
        "i" => format!("AT(uint64_t, _JIT_D) = {call};"),
        "w" => format!("AT(uint64_t, _JIT_D) = (uint64_t)(uint32_t){call};"),
        "u" => format!("AT(uint64_t, _JIT_D) = (uint64_t)(uint32_t){call};"),
        "h" => format!("AT(uint64_t, _JIT_D) = (uint64_t)(uint16_t){call};"),
        "b" => format!("AT(uint64_t, _JIT_D) = (uint64_t)(uint8_t){call};"),
        "d" => format!("AT(uint64_t, _JIT_D) = f64_bits({call});"),
        _ => format!("(void){call};"),
    }
}

/// The boundary onto `libburi_rt.a`: one stencil per *shape* of C call.
///
/// A stencil cannot name a symbol the emitter chooses, so the callee is a hole
/// — and a hole that is *called* rather than materialised, so that it becomes
/// one `bl` and one `ARM64_RELOC_BRANCH26` instead of a pooled pointer and an
/// indirect call. That is why there is a `_JIT_RT_*` declared per shape rather
/// than one `void *` hole: C has one type per name, and the type is what
/// decides which registers clang reads the arguments out of.
///
/// The arguments do not come from holes at all. AAPCS64 puts the first eight
/// integers in `x0`–`x7` and the first eight doubles in `d0`–`d7`, and reading
/// each from its own frame offset would make the shape the *cross product* of
/// eight offsets — thousands of stencils. Instead the emitter writes the
/// arguments into a **contiguous scratch area** with the ordinary `mov` and
/// `imm` stencils it already has (which is what the frame-threaded convention
/// does for a Buri call anyway), and this stencil reads them off consecutively
/// from one hole. The shape is then just `(integers, doubles, result)`.
///
/// Two areas rather than one because the two register banks are assigned
/// independently: a double in argument position three still goes in `d0` if it
/// is the first float.
fn runtime_calls(o: &mut Out) {
    for ni in 0..=MAX_INT_ARGS {
        for nf in 0..=MAX_FLOAT_ARGS {
            for ret in RETURN_SHAPES {
                let sym = format!("_{}", super::abi::rt_callee(ni, nf, ret));
                let ptypes: Vec<&str> = std::iter::repeat_n("uint64_t", ni)
                    .chain(std::iter::repeat_n("double", nf))
                    .collect();
                let args: Vec<String> = (0..ni)
                    .map(|i| format!("ia[{i}]"))
                    .chain((0..nf).map(|i| format!("fa[{i}]")))
                    .collect();
                let cret = return_ctype(ret);
                let decl = format!(
                    "extern {cret} {sym}({}) HID;",
                    if ptypes.is_empty() {
                        String::from("void")
                    } else {
                        ptypes.join(", ")
                    }
                );
                let call = format!("{sym}({})", args.join(", "));
                let store = return_store(ret, &call);
                let bind = format!(
                    "{}{}",
                    if ni > 0 {
                        "const uint64_t *ia = (const uint64_t *)((char *)fp + OFF(_JIT_A)); "
                    } else {
                        ""
                    },
                    if nf > 0 {
                        "const double *fa = (const double *)((char *)fp + OFF(_JIT_B)); "
                    } else {
                        ""
                    }
                );
                o.push(
                    &format!("crt/{ni}/{nf}/{ret}"),
                    format!("{decl}\nvoid $NAME(ARGS0) {{ {bind}{store} TAIL0; }}"),
                );

                // The slots-only twin of the same shape: every argument read
                // from its **own** frame-offset hole rather than out of one
                // contiguous area.
                //
                // The cross product this file's header rejects is over operand
                // *kinds* — register, slot, immediate — and this is not that
                // one. Every argument here is a slot, so the shape is still
                // `(integers, doubles, result)` and the family is the same 132
                // stencils; what grows is the number of holes in each, not the
                // number of stencils. `extract::fold_addressing` then puts each
                // offset in the `imm12` of the load that uses it, so an
                // argument that is already a frame word costs **one**
                // instruction and no store at all, against the two the caller
                // spent staging it plus its share of the `ldp`s reading it back.
                //
                // Both families are kept, and `rtcall::c_call_to` picks: a
                // folded `imm12` reaches 32 KiB into a frame, and a frame wider
                // than that is what the array-passing form is still for.
                let sargs: Vec<String> = (0..ni)
                    .map(|i| format!("AT(uint64_t, _{})", super::abi::rt_slot(i)))
                    .chain(
                        (0..nf).map(|i| format!("AT(double, _{})", super::abi::rt_float_slot(i))),
                    )
                    .collect();
                let scall = format!("{sym}({})", sargs.join(", "));
                let sstore = return_store(ret, &scall);
                o.push(
                    &format!("crts/{ni}/{nf}/{ret}"),
                    format!("{decl}\nvoid $NAME(ARGS0) {{ {sstore} TAIL0; }}"),
                );
                // The same call with its last integer argument the *address*
                // of its slot rather than the word in it: an out-pointer, which
                // is otherwise written to the frame by a `lea` and read back.
                // Integer arguments alone, which is every row with an
                // out-pointer.
                if let Some(n) = ni.checked_sub(1).filter(|_| nf == 0) {
                    let last = super::abi::rt_slot(n);
                    let mut aargs = sargs.clone();
                    if let Some(a) = aargs.last_mut() {
                        *a = format!("(uint64_t)(uintptr_t)((char *)fp + OFF(_{last}))");
                    }
                    let acall = format!("{sym}({})", aargs.join(", "));
                    let astore = return_store(ret, &acall);
                    o.push(
                        &format!("crts/{ni}/{nf}/{ret}/a"),
                        format!("{decl}\nvoid $NAME(ARGS0) {{ {astore} TAIL0; }}"),
                    );
                }
            }
        }
    }
    // `core/bits`, at the three widths `bits.buri` declares. Every one is a
    // single machine instruction; the range check in front of the shifts is the
    // emitter's, because `$shiftCount`'s abort is a call and a stencil that
    // called would cost the whole CPS register file.
    //
    // A frame slot holds an integer zero-extended at its own width, so a narrow
    // shift truncates on the way back in: `(uint8_t)(x << n)` is `U8`'s answer
    // and `x << n` at sixty-four bits is `Int`'s.
    for w in [8u32, 32, 64] {
        let uty = format!("uint{w}_t");
        o.push(
            &format!("bits/shl/{w}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)({uty})\
                 (AT({uty}, _JIT_A) << AT(uint64_t, _JIT_B)); TAIL; }}"
            ),
        );
        // A literal shifted left, `1 << n` in a mask, as the immediate.
        o.push(
            &format!("bits/shl/{w}/k"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)({uty})\
                 (({uty})(uintptr_t)_JIT_K << AT(uint64_t, _JIT_B)); TAIL; }}"
            ),
        );
        o.push(
            &format!("bits/shr/{w}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)({uty})\
                 (AT({uty}, _JIT_A) >> AT(uint64_t, _JIT_B)); TAIL; }}"
            ),
        );
        // A literal count, inside the width, as the immediate: `x >> 3`.
        for (stem, op) in [("shl", "<<"), ("shr", ">>")] {
            o.push(
                &format!("bits/{stem}/{w}/n"),
                format!(
                    "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = (uint64_t)({uty})\
                     (AT({uty}, _JIT_A) {op} ((uint64_t)(uintptr_t)_JIT_K & ({w} - 1))); TAIL; }}"
                ),
            );
        }
        // A rotate takes its count modulo the width, which the mask is, a
        // negative count included. `x << n | x >> (w - n)` is undefined at
        // `n == 0`, so the second count is masked too: what the AArch64
        // rotate does natively and what clang recognises.
        o.push(
            &format!("bits/rotateLeft/{w}"),
            format!(
                "void $NAME(ARGS) {{ {uty} x = AT({uty}, _JIT_A); \
                 unsigned n = (unsigned)AT(uint64_t, _JIT_B) & ({w} - 1); \
                 AT(uint64_t, _JIT_D) = (uint64_t)({uty})((x << n) | (x >> (({w} - n) & ({w} - 1)))); TAIL; }}"
            ),
        );
        o.push(
            &format!("bits/rotateRight/{w}"),
            format!(
                "void $NAME(ARGS) {{ {uty} x = AT({uty}, _JIT_A); \
                 unsigned n = (unsigned)AT(uint64_t, _JIT_B) & ({w} - 1); \
                 AT(uint64_t, _JIT_D) = (uint64_t)({uty})((x >> n) | (x << (({w} - n) & ({w} - 1)))); TAIL; }}"
            ),
        );
        // The rotates with a literal count, as the immediate.
        for (stem, a, b) in [("rotateLeft", "<<", ">>"), ("rotateRight", ">>", "<<")] {
            o.push(
                &format!("bits/{stem}/{w}/n"),
                format!(
                    "void $NAME(ARGS) {{ {uty} x = AT({uty}, _JIT_A); \
                     unsigned n = (unsigned)(uintptr_t)_JIT_K & ({w} - 1); \
                     AT(uint64_t, _JIT_D) = (uint64_t)({uty})((x {a} n) | (x {b} (({w} - n) & ({w} - 1)))); TAIL; }}"
                ),
            );
        }
        o.push(
            &format!("bits/popCount/{w}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = \
                 (uint64_t)__builtin_popcountll((uint64_t)AT({uty}, _JIT_A)); TAIL; }}"
            ),
        );
        // `__builtin_clzll` is undefined at zero, and `core/bits` answers the
        // width there.
        o.push(
            &format!("bits/leadingZeros/{w}"),
            format!(
                "void $NAME(ARGS) {{ uint64_t x = (uint64_t)AT({uty}, _JIT_A); \
                 AT(uint64_t, _JIT_D) = x ? (uint64_t)(__builtin_clzll(x) - (64 - {w})) : {w}; TAIL; }}"
            ),
        );
        o.push(
            &format!("bits/trailingZeros/{w}"),
            format!(
                "void $NAME(ARGS) {{ uint64_t x = (uint64_t)AT({uty}, _JIT_A); \
                 AT(uint64_t, _JIT_D) = x ? (uint64_t)__builtin_ctzll(x) : {w}; TAIL; }}"
            ),
        );
    }
    // The byte reversals, at the two widths `core/bits` declares them for.
    // `__builtin_bswap*` is one instruction on both architectures this backend
    // emits for, and there is no eight-bit form because one byte reversed is
    // itself.
    for w in [32u32, 64] {
        o.push(
            &format!("bits/byteSwap/{w}"),
            format!(
                "void $NAME(ARGS) {{ AT(uint64_t, _JIT_D) = \
                 (uint64_t)__builtin_bswap{w}((uint{w}_t)AT(uint{w}_t, _JIT_A)); TAIL; }}"
            ),
        );
    }
    // `shiftRightArithmetic` is `Int`'s alone: it is the arithmetic shift, and every other width
    // in `core/bits` is unsigned.
    o.push(
        "bits/sar/64",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = (uint64_t)\
         ((int64_t)AT(uint64_t, _JIT_A) >> AT(uint64_t, _JIT_B)); TAIL; }"
            .into(),
    );

    // The address of a frame slot, for an argument the C side takes by
    // reference: an out-pointer, or a `T` whose width the runtime learns from a
    // stride rather than from a type.
    o.push(
        "lea",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = (uint64_t)(uintptr_t)((char *)fp + OFF(_JIT_A)); TAIL; }"
            .into(),
    );
}

/// How wide a runtime call this backend can make. See [`super::abi`], which is
/// where a number the builder and the emitter both have to know lives.
pub use super::abi::{MAX_FLOAT_ARGS, MAX_INT_ARGS};

fn calls(o: &mut Out) {
    // A direct call. The callee's frame begins at `fp + _JIT_N`, where `_JIT_N`
    // is this function's own frame size, or more where the result is handed
    // straight to a later call (`Fn2::callee_base`), so the emitter has already
    // written the arguments into their places with ordinary `mov` stencils and
    // reads the results back with ordinary `mov` stencils. Nothing is copied
    // here.
    // (l) `_JIT_N` and `_JIT_P` are bound to the *same* offset. Two holes
    // rather than one because each is then materialised separately and each has
    // a single consumer, which is what the immediate fold needs to turn the
    // pair into `add x0, x0, #N` and `sub x0, x0, #N`.
    o.push(
        "call",
        "void $NAME(ARGS0) { fp = (uint64_t *)((char *)_JIT_CALLEE(\
         (uint64_t *)((char *)fp + OFF(_JIT_N))) - OFF(_JIT_P)); TAIL0; }"
            .into(),
    );
    // An indirect call through a closure's code pointer.
    o.push(
        "calli",
        "void $NAME(ARGS0) { fp = (uint64_t *)((char *)\
         ((uint64_t *(*)(uint64_t *))AT(uint64_t, _JIT_A))\
         ((uint64_t *)((char *)fp + OFF(_JIT_N))) - OFF(_JIT_P)); TAIL0; }"
            .into(),
    );
    // The same two calls in a function that kept its return address on the
    // machine stack when it was entered (`enter`), so the call need not keep
    // it again. Clang saves `x30` around any call it sees, so on A64 the
    // branch is written by hand, and `x30` is left out of what it clobbers:
    // `ret/lr` takes the kept address back before the function returns.
    // Nothing is live across either call (the zero-register prototype), so
    // the clobbers only say what the callee may write. x86-64 pushes the
    // return address with the call itself and keeps the plain stencils.
    o.push(
        "call/bare",
        "void $NAME(ARGS0) {\n\
         #if defined(__aarch64__)\n\
         register uint64_t *x0 __asm__(\"x0\") = (uint64_t *)((char *)fp + OFF(_JIT_N));\n\
         __asm__ volatile(BL_CALLEE : \"+r\"(x0) : : CALL_CLOBBERS);\n\
         fp = (uint64_t *)((char *)x0 - OFF(_JIT_P));\n\
         #else\n\
         fp = (uint64_t *)((char *)_JIT_CALLEE((uint64_t *)((char *)fp + OFF(_JIT_N))) - OFF(_JIT_P));\n\
         #endif\n\
         TAIL0; }"
            .into(),
    );
    o.push(
        "calli/bare",
        "void $NAME(ARGS0) {\n\
         #if defined(__aarch64__)\n\
         uint64_t target = AT(uint64_t, _JIT_A);\n\
         register uint64_t *x0 __asm__(\"x0\") = (uint64_t *)((char *)fp + OFF(_JIT_N));\n\
         __asm__ volatile(\"blr %1\" : \"+r\"(x0) : \"r\"(target) : CALL_CLOBBERS);\n\
         fp = (uint64_t *)((char *)x0 - OFF(_JIT_P));\n\
         #else\n\
         fp = (uint64_t *)((char *)((uint64_t *(*)(uint64_t *))AT(uint64_t, _JIT_A))\
         ((uint64_t *)((char *)fp + OFF(_JIT_N))) - OFF(_JIT_P));\n\
         #endif\n\
         TAIL0; }"
            .into(),
    );
    // A function that makes such a call keeps its return address once, on
    // entry, and takes it back on the way out.
    o.push(
        "enter",
        "void $NAME(ARGS0) {\n\
         #if defined(__aarch64__)\n\
         __asm__ volatile(\"str x30, [sp, #-16]!\" : : : \"memory\");\n\
         #endif\n\
         TAIL0; }"
            .into(),
    );
    o.push(
        "ret/lr",
        "void $NAME(ARGS0) {\n\
         #if defined(__aarch64__)\n\
         __asm__ volatile(\"ldr x30, [sp], #16\" : : : \"memory\");\n\
         #endif\n\
         return fp; }"
            .into(),
    );
}

fn memory(o: &mut Out) {
    // The one stencil every runtime-supplied operation goes through. See
    // `rtcall.rs`'s header for why it is one family and not one per signature.

    // Reference counting, open-coded against the one header:
    // `rc` at `ptr - 16`, `IMMORTAL` is `u64::MAX`, and the increment saturates
    // so that it is branchless.
    //
    // === G2 begin: the shared fork ==========================================
    //
    // `cap` at `ptr - 8` carries the multi-threaded mark in bit 63
    // (`middle::layout::CAP_SHARED_FLAG`), and it chooses
    // between the two counts below. **Nothing sets it** in a program that
    // can't fan out, so there the shared arm is dead code and the fork
    // is what it costs: one load — of the word next to the count, in the same
    // 16-byte header, so on the same cache line — and one `tbnz`. The hint is
    // what keeps the unshared arm the fallthrough; the `< 0` spelling is what
    // makes the test a single bit-test-and-branch rather than a mask and a
    // compare.
    //
    // The hint is `__builtin_expect_with_probability(…, 0, 0.9)` and **not**
    // `__builtin_expect`, which is the same hint at 1-in-2000. At that ratio
    // clang's hot/cold splitter reads the atomic arm as a *cold region*,
    // outlines it into `<fn>.cold.1` and gives that function the `unlikely`
    // section prefix — a second executable section, `.text.unlikely.…`, which
    // `extract.rs` refuses: a stencil is one contiguous run of bytes copied
    // out of `.text`, and a body that branches to a sibling section is not
    // one. Apple's clang turns that splitting on at `-O2`; upstream's does
    // not, which is why the `linux-arm64` library built here and not on the
    // macOS CI runner. Measured on Apple clang 21: the arm splits at `0.999`,
    // stays whole at `0.99`, and `0.9` leaves a decade of margin while
    // emitting *byte-identical* code on the arm every program takes —
    // `ldur`+`tbnz`, unshared arm falling through, atomic arm after the tail.
    //
    // The atomic arm's `delta` is `0` for an `IMMORTAL` block and `1`
    // otherwise, which is the plain increment's saturation carried onto the
    // atomic path: a plain `fetch_add(1)` would wrap `u64::MAX` to zero and
    // free every string literal in the program. Relaxed is right for an
    // increment, which publishes nothing; the decrement below is the side that
    // orders.
    //
    // Each count stencil has a `/shared` twin for a program that can fan out.
    // It ORs `buri_rt_shared_mask`, whose address is the `R` hole, into the
    // `cap` it tests, so a block allocated before the first fan-out counts as
    // marked after it (buri-lang/buri#243, `emit.rs`'s `count_stencil`).
    for (suffix, marked) in [
        ("", "(int64_t)*(uint64_t *)(p - 8) < 0"),
        (
            "/shared",
            "(int64_t)(*(uint64_t *)(p - 8) | \
             __atomic_load_n((uint64_t *)(uintptr_t)_JIT_R, __ATOMIC_RELAXED)) < 0",
        ),
    ] {
        memory_counts(o, suffix, marked);
    }
}

/// `insertAt`, `replaceAt` and `removeAt` of a list whose elements hold no
/// counts and are whole words, and `core/map`'s `putAt` and `swapRemove` of
/// one (`rtcall.rs::splice`), each with a `/shared`
/// twin as the counts have. `A` is the list, `B` the index, `C` the item, `D`
/// the answer and `N` the stride in bytes.
///
/// Each is its runtime entry's path that calls nothing, written here: an
/// index inside the list, a block held once (`buri_rt_unique_cap`'s two
/// tests, the settled mark among them) and, for an insert, room for one
/// more. Everything else is the entry. The list and the index are read
/// before the answer is written, which may share their slots. The empty
/// `asm` keeps clang's loop-idiom pass from turning a shift into a call.
fn splices(o: &mut Out) {
    let sole = |mask: &str| {
        format!(
            "p && *(uint64_t *)(p - 16) == 1 && \
             !((*(uint64_t *)(p - 8) | {mask}) & 0xA000000000000000ull)"
        )
    };
    let head = "const uint64_t *l = &AT(uint64_t, _JIT_A); uint64_t p = l[0], n = l[1]; \
                int64_t a = AT(int64_t, _JIT_B); uint64_t s = OFF(_JIT_N), w = s / 8; \
                uint64_t *d = &AT(uint64_t, _JIT_D);";
    let item = "const uint64_t *x = &AT(uint64_t, _JIT_C);";
    let each = "_Pragma(\"clang loop vectorize(disable) interleave(disable) unroll(disable)\")";
    // A word loop beats the runtime's call and `memmove` up to about this
    // many words shifted; past it the call wins, so a long tail takes it.
    let shifted = 16;
    for (suffix, mask) in [
        ("", "0".to_string()),
        (
            "/shared",
            "__atomic_load_n((uint64_t *)(uintptr_t)_JIT_R, __ATOMIC_RELAXED)".to_string(),
        ),
    ] {
        let sole = sole(&mask);
        o.push(
            &format!("splice/put{suffix}"),
            format!(
                "void $NAME(ARGS0) {{ {head} {item} \
                 if (__builtin_expect_with_probability((uint64_t)a < n && {sole}, 1, 0.9)) {{ \
                   uint64_t *at = (uint64_t *)(p + (uint64_t)a * s); \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     at[k] = x[k]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   d[0] = p; d[1] = n; \
                 }} else {{ buri_rt_map_replace_at(p, n, a, x, s, 0, 0, 0, d); }} TAIL0; }}"
            ),
        );
        // The same write at each stride up to eight words, the copy
        // straight-line: a loop on the path that calls nothing keeps clang
        // from moving the call's register saves onto the call's own path.
        for w in 1..=8u32 {
            let head = head.replace(
                "uint64_t s = OFF(_JIT_N), w = s / 8;",
                &format!("uint64_t s = {w} * 8;"),
            );
            let copy: String = (0..w).map(|k| format!("at[{k}] = x[{k}]; ")).collect();
            o.push(
                &format!("splice/put{suffix}/{w}"),
                format!(
                    "void $NAME(ARGS0) {{ {head} {item} \
                     if (__builtin_expect_with_probability((uint64_t)a < n && {sole}, 1, 0.9)) {{ \
                       uint64_t *at = (uint64_t *)(p + (uint64_t)a * s); {copy}\
                       d[0] = p; d[1] = n; \
                     }} else {{ buri_rt_map_replace_at(p, n, a, x, s, 0, 0, 0, d); }} TAIL0; }}"
                ),
            );
        }
        o.push(
            &format!("splice/ins{suffix}"),
            format!(
                "void $NAME(ARGS0) {{ {head} {item} \
                 uint64_t f = a < 0 ? 0 : ((uint64_t)a > n ? n : (uint64_t)a); \
                 if (__builtin_expect_with_probability({sole} && \
                     (*(uint64_t *)(p - 8) & 0x1FFFFFFFFFFFFFFFull) >= (n + 1) * s && \
                     (n - f) * w <= {shifted}, 1, 0.9)) {{ \
                   uint64_t *b = (uint64_t *)p; \
                   {each} for (uint64_t k = n * w; k > f * w; k--) {{ \
                     b[k - 1 + w] = b[k - 1]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     b[f * w + k] = x[k]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   d[0] = p; d[1] = n + 1; \
                 }} else {{ buri_rt_map_insert_at(p, n, a, x, s, 0, 0, 0, d); }} TAIL0; }}"
            ),
        );
        o.push(
            &format!("splice/del{suffix}"),
            format!(
                "void $NAME(ARGS0) {{ {head} \
                 if (__builtin_expect_with_probability((uint64_t)a < n && n > 1 && {sole} && \
                     (n - 1 - (uint64_t)a) * w <= {shifted}, 1, 0.9)) {{ \
                   uint64_t *b = (uint64_t *)p; \
                   {each} for (uint64_t k = (uint64_t)a * w; k < (n - 1) * w; k++) {{ \
                     b[k] = b[k + w]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     b[(n - 1) * w + k] = 0; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   d[0] = p; d[1] = n - 1; \
                 }} else {{ buri_rt_map_remove_at(p, n, a, s, 0, 0, 0, d); }} TAIL0; }}"
            ),
        );
        // `core/map`'s `putAt`: the item over the element at the index, or
        // pushed for an index outside the list when the block has room.
        o.push(
            &format!("splice/putat{suffix}"),
            format!(
                "void $NAME(ARGS0) {{ {head} {item} \
                 uint64_t inside = (uint64_t)a < n; \
                 if (__builtin_expect_with_probability({sole} && (inside || \
                     (*(uint64_t *)(p - 8) & 0x1FFFFFFFFFFFFFFFull) >= (n + 1) * s), 1, 0.9)) {{ \
                   uint64_t *at = (uint64_t *)(p + (inside ? (uint64_t)a : n) * s); \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     at[k] = x[k]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   d[0] = p; d[1] = inside ? n : n + 1; \
                 }} else {{ buri_rt_map_put_at(p, n, a, x, s, 0, 0, 0, d); }} TAIL0; }}"
            ),
        );
        // `core/map`'s `swapRemove`: the last element moved over the one at
        // the index, and its slot zeroed.
        o.push(
            &format!("splice/swap{suffix}"),
            format!(
                "void $NAME(ARGS0) {{ {head} \
                 if (__builtin_expect_with_probability((uint64_t)a < n && n > 1 && {sole}, 1, 0.9)) {{ \
                   uint64_t *b = (uint64_t *)p, last = (n - 1) * w; \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     b[(uint64_t)a * w + k] = b[last + k]; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   {each} for (uint64_t k = 0; k < w; k++) {{ \
                     b[last + k] = 0; __asm__ volatile(\"\" ::: \"memory\"); }} \
                   d[0] = p; d[1] = n - 1; \
                 }} else {{ buri_rt_map_swap_remove(p, n, a, s, 0, 0, 0, d); }} TAIL0; }}"
            ),
        );
    }
}

/// `list.push` of an element of one, two or four bytes, or of one to eight
/// whole words (`rtcall.rs::push`), each with a `/shared` twin as the splices
/// have. `A` is the list, `C` the item, `D` the answer, `R` the shared mask on
/// the twin and `M` the element's retain glue on a `/spare` stencil.
///
/// Each is `buri_rt_list_push`'s path that calls nothing: a block held once,
/// with no flag set and room for one more. With no flag set, the capacity
/// word is the capacity. An arena block takes the entry, which claims it as
/// any other. The claim `buri_rt_claim_unique` makes is the count going from
/// one to two, since the push answers a second reference to the block and
/// the list it was handed is released after it. An element that holds counts
/// (`/spare`) also needs its slot past the end to be all zero, as the entry's
/// `spare` test asks. Everything else is the entry. The list and the item are
/// read before the answer is written, which may share the list's slot.
///
/// A `/dies` twin is the push and the release of the list it was handed,
/// which comes right after it: in place, the count goes neither up nor down,
/// so nothing is written to it. Otherwise it is `buri_rt_list_push_dies`,
/// handed the list's release glue, in `R` where the elements hold counts. Its `/shared` twin needs `R` for the mask, so there is none
/// for elements that hold counts.
fn pushes(o: &mut Out) {
    let head = "const uint64_t *l = &AT(uint64_t, _JIT_A); uint64_t p = l[0], n = l[1]; \
                uint64_t *d = &AT(uint64_t, _JIT_D); uint64_t *h = (uint64_t *)(p - 16);";
    for (suffix, mask) in [
        ("", "0"),
        (
            "/shared",
            "__atomic_load_n((uint64_t *)(uintptr_t)_JIT_R, __ATOMIC_RELAXED)",
        ),
    ] {
        let sole = format!("p && h[0] == 1 && (h[1] | {mask}) >> 61 == 0 && h[1] >= (n + 1) * s");
        for (dies, claim, release) in [("", "h[0] = 2; ", "0"), ("/dies", "", "RELEASE")] {
            let call = |retain: &str| match release {
                "0" => format!("buri_rt_list_push(p, n, x, s, {retain}, d);"),
                _ => format!("buri_rt_list_push_dies(p, n, x, s, {retain}, d, RELEASE);"),
            };
            for (bytes, ty) in [(1u32, "uint8_t"), (2, "uint16_t"), (4, "uint32_t")] {
                let call = call("0").replace("RELEASE", "0");
                o.push(
                    &format!("push{suffix}/{bytes}{dies}"),
                    format!(
                        "void $NAME(ARGS0) {{ {head} uint64_t s = {bytes}; \
                         const {ty} *x = &AT({ty}, _JIT_C); \
                         if (__builtin_expect_with_probability({sole}, 1, 0.9)) {{ \
                           {claim}(({ty} *)p)[n] = *x; d[0] = p; d[1] = n + 1; \
                         }} else {{ {call} }} TAIL0; }}"
                    ),
                );
            }
            for (w, bytes) in (1..=8u32).zip((8..=64u32).step_by(8)) {
                let copy: String = (0..w).map(|k| format!("at[{k}] = x[{k}]; ")).collect();
                let zero: Vec<String> = (0..w).map(|k| format!("at[{k}]")).collect();
                for (spare, test, glue) in [
                    ("", String::new(), "0"),
                    (
                        "/spare",
                        format!(" && !({})", zero.join(" | ")),
                        "(void *)_JIT_M",
                    ),
                ] {
                    if suffix == "/shared" && dies == "/dies" && spare == "/spare" {
                        continue;
                    }
                    let freed = if spare.is_empty() {
                        "0"
                    } else {
                        "(void *)_JIT_R"
                    };
                    let call = call(glue).replace("RELEASE", freed);
                    o.push(
                        &format!("push{suffix}/{bytes}{spare}{dies}"),
                        format!(
                            "void $NAME(ARGS0) {{ {head} uint64_t s = {w} * 8; \
                             const uint64_t *x = &AT(uint64_t, _JIT_C); \
                             uint64_t *at = (uint64_t *)(p + n * s); \
                             if (__builtin_expect_with_probability({sole}{test}, 1, 0.9)) {{ \
                               {claim}{copy}d[0] = p; d[1] = n + 1; \
                             }} else {{ {call} }} TAIL0; }}"
                        ),
                    );
                }
            }
        }
    }
}

/// `incref`, `decref/drop` and `decref/free`, under `suffix`, with `marked` as
/// the test that picks the atomic arm. Each has an `/at` twin that counts the
/// pointer at offset `N` of the block whose address is in slot `A`, which is
/// how glue walks a value wider than one load field by field.
fn memory_counts(o: &mut Out, suffix: &str, marked: &str) {
    for (at, load) in [
        ("", "AT(uint64_t, _JIT_A)"),
        ("/at", "*(uint64_t *)(AT(uint64_t, _JIT_A) + OFF(_JIT_N))"),
    ] {
        o.push(
            &format!("incref{suffix}{at}"),
            format!(
                "void $NAME(ARGS) {{ uint64_t p = {load}; if (p) {{ \
             uint64_t *rc = (uint64_t *)(p - 16); \
             if (__builtin_expect_with_probability({marked}, 0, 0.9)) {{ \
             uint64_t v = __atomic_load_n(rc, __ATOMIC_RELAXED); \
             count_add_relaxed(rc, (uint64_t)(v != (uint64_t)-1)); \
             }} else {{ uint64_t v = *rc; *rc = v + (v != (uint64_t)-1); }} }} TAIL; }}"
            ),
        );
        // === G2 end =========================================================
        // The decrement decides here when a block dies, the way `llvm/emit.rs`'s
        // `decref_pointer` has all along, rather than in `buri_rt_decref`,
        // which would re-load the header and decide again. Two backends
        // deciding separately when a block dies is the one divergence
        // reference counting cannot tolerate. A dying block goes to
        // `buri_rt_free`, or to `buri_rt_drop` with its glue's address in the
        // `M` hole, and `buri_rt_free` stays the sole owner of the free and of
        // the live-block counters.
        //
        // A surviving block returns before anything is called, so clang saves
        // callee-saved registers on the dying path only, provided the atomic
        // arm has no loop (`count_sub_acq_rel`). The glue is called
        // from `buri_rt_drop` rather than from here: a call here keeps `p`
        // live across it, and that puts the saves back on every path.
        //
        // === G2 begin: the shared fork, again ===============================
        //
        // The decrement's atomic arm reads the count *before* the
        // subtraction, so the block is this thread's to free when that value
        // was `1` — the atomic spelling of the `v == 1` the unshared arm
        // tests, and the reason it cannot be a separate load: two threads
        // that each read `1` would each free. `ACQ_REL` is release so this
        // thread's writes to the value reach whichever thread performs the
        // last decrement, and acquire so that thread sees them before it runs
        // the glue. An `IMMORTAL` block subtracts nothing and answers
        // `u64::MAX`, which is not `1`, so it is not freed — the same no-op
        // `buri_rt_free` promises for one.
        for (kind, dies) in [
            ("drop", "buri_rt_drop(p, (void *)_JIT_M)"),
            ("free", "buri_rt_free(p)"),
        ] {
            o.push(
                &format!("decref/{kind}{suffix}{at}"),
                format!(
                    "void $NAME(ARGS0) {{ uint64_t p = {load}; if (p) {{ \
                 uint64_t *rc = (uint64_t *)(p - 16); int dies; \
                 if (__builtin_expect_with_probability({marked}, 0, 0.9)) {{ \
                 uint64_t v = __atomic_load_n(rc, __ATOMIC_RELAXED); \
                 dies = count_sub_acq_rel(rc, (uint64_t)(v != (uint64_t)-1)) == 1; \
                 }} else {{ uint64_t v = *rc; \
                 if (v > 1 && v != (uint64_t)-1) {{ *rc = v - 1; TAIL0; }} \
                 dies = v != (uint64_t)-1; }} \
                 if (dies) {{ {dies}; }} }} TAIL0; }}"
                ),
            );
        }
        // === G2 end =========================================================
    }
    // The branch `Inst::Unbox` takes on a box it holds the only count of:
    // the same test `decref/free` makes before it frees, so a box this
    // passes would have died at the release, and the value it held keeps the
    // counts the box gave it. A marked box takes the other arm, which counts.
    o.push(
        &format!("unique/br{suffix}"),
        format!(
            "void $NAME(ARGS) {{ uint64_t p = AT(uint64_t, _JIT_A); \
             if (p && *(uint64_t *)(p - 16) == 1 && !({marked})) \
             {{ __attribute__((musttail)) return _JIT_T(PASS); }} \
             else {{ __attribute__((musttail)) return _JIT_F(PASS); }} }}"
        ),
    );
}

/// (e) and (f): supernodes over two and three IR operations.
///
/// Chosen from what the paper says pays — §4.3's `if (a[i] <op> b[j])` and
/// `c = a[i] <op> b[<literal>]` shapes, and §6's observation that the
/// memory-bound benchmarks are the ones supernodes help most — intersected with
/// what this IR actually contains (the census in the report).
fn supernodes(o: &mut Out) {
    // Two and three parallel frame copies in one stencil: every control-flow
    // edge in this IR carries block arguments, and at Base each one is its own
    // `mov` stencil with its own continuation branch.
    for n in 2..=4usize {
        let holes = ["A", "B", "C", "E"];
        let dsts = ["D", "N", "P", "Q"];
        let mut body = String::new();
        // `n` runs to four, which is the length of both letter tables.
        for (i, h) in holes.iter().take(n).enumerate() {
            body.push_str(&format!("uint64_t t{i} = AT(uint64_t, _JIT_{h}); "));
        }
        for (i, d) in dsts.iter().take(n).enumerate() {
            body.push_str(&format!("AT(uint64_t, _JIT_{d}) = t{i}; "));
        }
        o.push(
            &format!("movn/{n}"),
            format!("void $NAME(ARGS) {{ {body}TAIL; }}"),
        );
    }
    // Field load fused into a comparison-and-branch: the enum-tag test that
    // every `match` in this language lowers to.
    o.push(
        "tagbr/eq",
        "void $NAME(ARGS) { if (AT(uint64_t, _JIT_A) == (uint64_t)OFF(_JIT_N)) \
         { __attribute__((musttail)) return _JIT_T(PASS); } \
         else { __attribute__((musttail)) return _JIT_F(PASS); } }"
            .into(),
    );
    // (l) The byte tag. Written at the field's own width, the comparison gets
    // `cmp w8, w9, uxtb` from clang — the
    // *extended*-register form, which `extract::fold_imm` refuses, so the tag
    // constant costs a `movz`/`movk` pair in every arm of every match. Widening
    // the comparison to 64 bits removes the extension and the pair folds into
    // the compare's `imm12`. It is the same test: the loaded byte is
    // zero-extended either way, and a tag that did not fit its own field could
    // not have been stored there.
    o.push(
        "tagbr/eq8",
        "void $NAME(ARGS) { if ((uint64_t)AT(uint8_t, _JIT_A) == (uint64_t)OFF(_JIT_N)) \
         { __attribute__((musttail)) return _JIT_T(PASS); } \
         else { __attribute__((musttail)) return _JIT_F(PASS); } }"
            .to_string(),
    );
    o.push(
        "tagbr/eq32",
        "void $NAME(ARGS) { if (AT(uint32_t, _JIT_A) == (uint32_t)OFF(_JIT_N)) \
         { __attribute__((musttail)) return _JIT_T(PASS); } \
         else { __attribute__((musttail)) return _JIT_F(PASS); } }"
            .into(),
    );
    // (m) The first test of a chain of tests on one frame word or one byte
    // tag: where the test fails, what it read stays in `r2`, so that the
    // chain's later tests compare the register (`ldbr/eqr`) instead
    // of loading it again. Only a terminator's test uses them, where nothing
    // is live in `r2`.
    //
    // Where the test passes `r2` is left undefined. Passed on, it would be
    // the literal, which clang then rebuilds with a `mov` on that arm.
    for (key, read) in [
        ("ldbr/eq", "AT(uint64_t, _JIT_A)"),
        ("ldbr/eq8", "(uint64_t)AT(uint8_t, _JIT_A)"),
    ] {
        o.push(
            key,
            format!(
                "void $NAME(ARGS) {{ uint64_t t = {read}; \
                 if (t == (uint64_t)(uintptr_t)_JIT_K) \
                 {{ __asm__(\"\" : \"=r\"(r2)); \
                 __attribute__((musttail)) return _JIT_T(PASS); }} \
                 else {{ r2 = t; __attribute__((musttail)) return _JIT_F(PASS); }} }}"
            ),
        );
    }
    // The chain's later tests, of `r2`, which they keep the same way.
    o.push(
        "ldbr/eqr",
        "void $NAME(ARGS) { if (r2 == (uint64_t)(uintptr_t)_JIT_K) \
         { __asm__(\"\" : \"=r\"(r2)); __attribute__((musttail)) return _JIT_T(PASS); } \
         else { __attribute__((musttail)) return _JIT_F(PASS); } }"
            .into(),
    );
    // Increment, store, and branch on the comparison: the back edge of every
    // `core/list` loop (`middle/lower/lists.rs`, `jit.rs`'s `Incbr`). Without
    // it the increment stores the counter and the comparison loads it straight
    // back, which is the paper's §4.3 "common subtree" with a data dependence
    // rather than only a control one.
    o.push(
        "incbr/lt",
        "void $NAME(ARGS) { uint64_t t = AT(uint64_t, _JIT_A) + (uint64_t)OFF(_JIT_N); \
         AT(uint64_t, _JIT_D) = t; if (t < AT(uint64_t, _JIT_B)) \
         { __attribute__((musttail)) return _JIT_T(PASS); } \
         else { __attribute__((musttail)) return _JIT_F(PASS); } }"
            .into(),
    );
    // A move and a jump in one stencil: the single commonest pair in the IR,
    // because every loop back edge is a run of moves followed by a jump.
    o.push(
        "movjump/1",
        "void $NAME(ARGS) { AT(uint64_t, _JIT_D) = AT(uint64_t, _JIT_A); \
         __attribute__((musttail)) return _JIT_T(PASS); }"
            .into(),
    );
    for n in 2..=4usize {
        let holes = ["A", "B", "C", "E"];
        let dsts = ["D", "N", "P", "Q"];
        let mut body = String::new();
        // `n` runs to four, which is the length of both letter tables.
        for (i, h) in holes.iter().take(n).enumerate() {
            body.push_str(&format!("uint64_t t{i} = AT(uint64_t, _JIT_{h}); "));
        }
        for (i, d) in dsts.iter().take(n).enumerate() {
            body.push_str(&format!("AT(uint64_t, _JIT_{d}) = t{i}; "));
        }
        o.push(
            &format!("movjump/{n}"),
            format!("void $NAME(ARGS) {{ {body} __attribute__((musttail)) return _JIT_T(PASS); }}"),
        );
    }
}

// ---------------------------------------------------------------------------
// Building
// ---------------------------------------------------------------------------

/// Generates the C for every target in `targets`, compiles it with `cc`, and
/// extracts each target's library, answering in the order asked.
///
/// `dir` is a scratch directory (`OUT_DIR`) that both the sources and the
/// objects are written into, so that a rebuild whose generated C is
/// byte-identical does not pay for clang again. The sharding exists because one
/// translation unit of twenty-three thousand functions is a minute of clang and
/// twelve are a second.
///
/// **Every target's shards are one queue** for `jobs` workers. One pool per
/// target waited three times for its slowest shard, with workers idle at the
/// end of each; one queue keeps them busy until the last shard of the last
/// target. Each library is still assembled from its own shards alone, so the
/// bytes are the ones a target built by itself gets.
///
/// The compiler is `cc` rather than `clang` by name, taken from `CC` when it is
/// set, because that is the variable a cross-build or a Nix shell already sets
/// and the toolchain has no business having its own.
pub fn build_all(
    cc: &str,
    dir: &std::path::Path,
    jobs: usize,
    targets: &[StencilTarget],
) -> Vec<Result<Builder, String>> {
    let plans: Vec<Result<Plan, String>> = targets.iter().map(|t| plan(dir, cc, *t)).collect();
    // One slot per shard of every planned target, filled by whichever worker
    // took it.
    let work: Vec<(usize, usize)> = plans
        .iter()
        .enumerate()
        .filter_map(|(ti, p)| p.as_ref().ok().map(|p| (ti, p.shards.len())))
        .flat_map(|(ti, n)| (0..n).map(move |i| (ti, i)))
        .collect();
    let slots: Vec<Mutex<Result<Vec<Stencil>, String>>> =
        work.iter().map(|_| Mutex::new(Ok(Vec::new()))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..jobs.max(1) {
            scope.spawn(|| loop {
                let k = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some(&(ti, i)) = work.get(k) else { return };
                let Some(Ok(p)) = plans.get(ti) else { continue };
                let Some(shard) = p.shards.get(i) else {
                    continue;
                };
                let r = shard_library(cc, &p.dir, i, &shard.src, &p.flags, p.target);
                if let Some(Ok(mut slot)) = slots.get(k).map(Mutex::lock) {
                    *slot = r;
                }
            });
        }
    });
    let mut done: Vec<Vec<Result<Vec<Stencil>, String>>> =
        targets.iter().map(|_| Vec::new()).collect();
    for ((ti, _), slot) in work.iter().zip(slots) {
        let r = slot
            .into_inner()
            .unwrap_or_else(|_| Err(String::from("a stencil shard's worker panicked")));
        if let Some(d) = done.get_mut(*ti) {
            d.push(r);
        }
    }
    // The folds are a pass over every stencil, so the targets assemble side
    // by side too.
    std::thread::scope(|scope| {
        let assembling: Vec<_> = plans
            .iter()
            .zip(&done)
            .map(|(p, results)| {
                scope.spawn(move || match p {
                    Ok(p) => assemble(cc, p, results),
                    Err(e) => Err(e.clone()),
                })
            })
            .collect();
        assembling
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(String::from("a stencil library's assembly panicked")))
            })
            .collect()
    })
}

/// One target's generated C, and how it is compiled.
struct Plan {
    target: StencilTarget,
    dir: std::path::PathBuf,
    flags: Vec<String>,
    shards: Vec<Out2>,
}

fn plan(dir: &std::path::Path, cc: &str, target: StencilTarget) -> Result<Plan, String> {
    // One scratch directory per target. The generated C differs between them
    // by one line (`memcpy_decl`) and the objects differ entirely, so sharing
    // `s0.c`/`s0.o` between targets would make every target's build invalidate
    // every other's — three clang runs per rebuild instead of the one that
    // actually changed.
    let dir = dir.join(target.slug());
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let flags = compile_flags(cc, target)?;
    let shards = sources(target)?;
    Ok(Plan {
        target,
        dir,
        flags,
        shards,
    })
}

/// One target's library, from its shards' stencils in shard order.
fn assemble(
    cc: &str,
    plan: &Plan,
    done: &[Result<Vec<Stencil>, String>],
) -> Result<Builder, String> {
    let target = plan.target;
    let shards = &plan.shards;
    let mut byname: HashMap<String, Stencil> = HashMap::new();
    for r in done {
        for st in r.as_ref().map_err(String::clone)? {
            byname.insert(st.name.clone(), st.clone());
        }
    }
    let mut lib = Builder::new(config(target));
    for sh in shards.iter() {
        for (key, name) in sh.keys.iter().zip(sh.names.iter()) {
            let Some(base) = byname.get(name) else {
                // On x86-64 a key can be legitimately absent: `x86.rs` drops
                // the stencils that reach a constant clang spilled, and the
                // emitter refuses the IR shapes that needed them. On arm64
                // nothing may be missing, and a missing symbol is a generator
                // that stopped compiling.
                if target.is_arm64() {
                    return Err(format!("{cc} emitted no symbol for {name} ({key})"));
                }
                continue;
            };
            // A hole is relocated the way its name was declared, which is
            // what `Jit` patches it by: a slot by its class, and a symbol
            // outside the program, which is only ever called, by a branch.
            if let Some(h) = base.holes.iter().find(|h| h.kind != h.name.kind()) {
                return Err(format!(
                    "{name} ({key}) reaches {} as an {:?} hole",
                    h.name, h.kind
                ));
            }
            let mut base = base.clone();
            base.name = key.clone();
            let mut variants: Vec<(String, Stencil)> = vec![(key.clone(), base.clone())];
            // The four folds read the body as A64 instructions and are this
            // port's own; x86-64 gets three of the four from its own operand
            // encodings and needs no rewriting at all. `x86.rs`'s header is the
            // table, and it is why the x86-64 library has one variant per key
            // where the arm64 ones have up to six.
            if target.is_arm64() {
                // The conditional-branch fold, which is what makes a two-way
                // branch two instructions instead of three.
                if let Some(c) = fold_cond(&base) {
                    base = c;
                    variants = vec![(key.clone(), base.clone())];
                }
                // Up to four twins per stencil: the arm swap, the immediate
                // fold, the addressing fold, and the last two together.
                // `Jit::emit` picks the most specific one whose fields the
                // operands fit.
                if let Some(sw) = swap_arms(&base) {
                    variants.push((format!("{key}+swap"), sw));
                }
                let mut extra = Vec::new();
                for (k, v) in &variants {
                    if let Some(t) = fold_imm(v) {
                        extra.push((format!("{k}+ifold"), t));
                    }
                }
                variants.append(&mut extra);
                let mut extra = Vec::new();
                for (k, v) in &variants {
                    // `Jit::elidable_at` reads the tail off the unfolded body,
                    // so a fold that moved it is no twin.
                    let tail =
                        |s: &Stencil| s.tail.and_then(|i| s.holes.get(i)).map(|h| h.name.clone());
                    if let Some(t) = fold_addressing(v).filter(|t| tail(t) == tail(v)) {
                        extra.push((format!("{k}+fold"), t));
                    }
                }
                variants.append(&mut extra);
            }
            for (k, mut v) in variants {
                v.name.clone_from(&k);
                if target.is_arm64() {
                    one_register_pairs(&k, &v)?;
                    // Every twin has its own narrow form, so a fold and the
                    // sixteen-bit `movz` never have to be traded for each other.
                    v.narrow = narrow(&v).map(|mut n| {
                        n.seam = seam(&n.code, &n.holes, n.tail);
                        Box::new(n)
                    });
                    // Only A64 bodies are read for a store-then-reload seam.
                    v.seam = seam(&v.code, &v.holes, v.tail);
                }
                lib.push(k, v);
            }
        }
    }
    // The emitter writes these without asking, so a library without one is
    // a generator that stopped producing it.
    if let Some(key) = lib.missing_known() {
        return Err(format!("{} has no `{key}` stencil", target.slug()));
    }
    Ok(lib)
}

/// Refuses an arm64 stencil whose immediate pair writes more than one register.
///
/// `Jit::patch_hole` turns a GOT `adrp`/`ldr` pair into `movz`/`movk` when the
/// value fits 32 bits, which is only the same code when both instructions name
/// one register: the `adrp`'s destination, the `ldr`'s base and the `ldr`'s
/// destination. The extractor already matched the first two.
fn one_register_pairs(key: &str, v: &Stencil) -> Result<(), String> {
    let word = |o: u32| {
        let o = o as usize;
        v.code
            .get(o..o + 4)
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map(u32::from_le_bytes)
    };
    for h in v.holes.iter().filter(|h| h.kind == HoleKind::Imm64) {
        for (a, b) in &h.pairs {
            let (Some(wa), Some(wb)) = (word(*a), word(*b)) else {
                return Err(format!("{key} pairs {} past its own code", h.name));
            };
            if (wa & 0x1f) != (wb & 0x1f) || (wa & 0x1f) != ((wb >> 5) & 0x1f) {
                return Err(format!("{key} loads {} through two registers", h.name));
            }
        }
    }
    Ok(())
}

/// The `cc` arguments one target's shards are compiled with.
///
/// Computed once per library rather than per shard, because the cross targets
/// need `cc -print-resource-dir` and that is a process.
///
/// The cross flags are the whole of what makes a Linux library buildable on a
/// machine with no Linux sysroot, and each one is load-bearing:
///
/// * `-target <triple>` picks the ISA and the container. Nothing else does.
/// * `-nostdinc` plus `-isystem <resource-dir>/include` gives clang its **own**
///   headers and no host ones. `<stdint.h>` is clang's, so it is right for the
///   target; the host's `<string.h>` would not be, and `memcpy_decl` is why
///   nothing needs it.
/// * `-fno-asynchronous-unwind-tables` — the Linux drivers default it *on*,
///   where the Darwin one does not, and the result is a `.eh_frame` the size of
///   the code. Nothing reads it: a stencil is copied out of `.text` without its
///   unwind entry, and an entry that survived would describe a body that has
///   been rewritten. This is the ELF counterpart of the `collect-loh` flag.
/// * The `collect-loh` flag itself is arm64-only and clang rejects it as
///   unused elsewhere, so it is not passed to the x86-64 build.
///
/// One flag is neither cross-specific nor optional and is passed to every ELF
/// build, a native Linux one included: `-fPIC`, argued where it is pushed.
fn compile_flags(cc: &str, target: StencilTarget) -> Result<Vec<String>, String> {
    let mut f: Vec<String> = [
        // The one level that was measured: `-O3` moves the four kernels by 1 %
        // and `-Oz` produces a library that does not run, because it lets
        // clang share a tail between two stencils.
        "-O2",
        "-c",
        "-fno-stack-protector",
        "-fomit-frame-pointer",
        "-fno-unwind-tables",
        // A fused `a * b + c` rounds once where LLVM and JavaScript round twice.
        "-ffp-contract=off",
    ]
    .iter()
    .map(|s| String::from(*s))
    .collect();
    if target.is_arm64() {
        // Linker-optimization hints are notes *about* an instruction pair, and
        // a stencil is copied out of the object without them; a hint that
        // survived would describe a pair that has been rewritten.
        f.push(String::from("-mllvm"));
        f.push(String::from("-aarch64-enable-collect-loh=false"));
    }
    if target.is_elf() {
        // **`-fPIC`, said rather than defaulted to.** Every one of these bytes
        // is copied into an object that is linked into a `-static-pie`
        // executable (`build/link.rs`'s header), so the code has to be
        // position-independent — and until this flag it was, for a reason this
        // file never stated: `CLANG_DEFAULT_PIE_ON_LINUX`, a *build option of
        // whichever clang the toolchain was built with*. A clang configured
        // without it emits absolute addressing here, and the failure then
        // arrives as `relocation R_AARCH64_ABS64 … can not be used; recompile
        // with -fPIC` out of the linker of somebody else's program, naming a
        // stencil they did not write. The condition is asked of this file
        // rather than of the host.
        //
        // **`-fPIC` and not `-fPIE`**, though these bytes only ever reach an
        // executable and `-fPIE` is the tighter claim to make about one. The
        // difference is not overhead here, it is the *hole vocabulary*: this
        // file's `H64` declares a hole at **default** visibility precisely so
        // that clang emits `adrp`+`ldr` through the GOT, which
        // `extract.rs` reads as `GotAdrp`/`GotLdr` and the patcher retargets at
        // the constant pool. `-fPIE` invites clang to assume such a symbol is
        // defined in the image being built and reach it directly — the same
        // `adrp`+`add` pair `H32` asks for, under a relocation that means
        // something else — so the sixty-four-bit holes would silently become
        // thirty-two-bit ones. `-fPIC` is also what the other native backend
        // asks LLVM for on the same targets (`RelocMode::PIC`,
        // `llvm/target.rs`), and two backends whose objects meet in one link
        // should not disagree about what position-independent means. The
        // `.data.rel.ro` constant pool `stencil/mod.rs` argues for is this same
        // bargain on the data side.
        //
        // **Measured, and it had to be**, because the shard cache keys on the
        // generated C and deliberately not on these flags ([`shard_library`]):
        // both Linux scratch directories were removed, `cargo build -p buri
        // --tests` rebuilt the libraries from empty, and
        // `stencils-linux-arm64.bin` and `stencils-linux-x86_64.bin` came out
        // byte-identical to the ones the implicit default produced, digests
        // included. So `Stencil::identity` did not move and no cached object
        // was invalidated: the flag states what was already true on this
        // toolchain's clang, which is the only condition under which adding it
        // is free.
        //
        // Not passed on the Mach-O target, where it would be a different
        // question: `arm64-apple-darwin` is PIC-only, the driver has no
        // `-fno-PIC` to have defaulted away from, and the flag would be a
        // no-op that invited a reader to look for a Mach-O reason for it.
        f.push(String::from("-fPIC"));
    }
    if target != StencilTarget::MacosArm64 {
        // `--target=`, with two dashes: the one-dash spelling takes the triple
        // as a separate argument and clang rejects `-target=…` outright.
        f.push(format!("--target={}", target.triple()));
        f.push(String::from("-fno-asynchronous-unwind-tables"));
        let out = Command::new(cc)
            .arg("-print-resource-dir")
            .output()
            .map_err(|e| format!("could not run {cc} -print-resource-dir: {e}"))?;
        if !out.status.success() {
            return Err(format!("{cc} could not name its resource directory"));
        }
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if dir.is_empty() {
            return Err(format!("{cc} named an empty resource directory"));
        }
        f.push(String::from("-nostdinc"));
        f.push(String::from("-isystem"));
        f.push(format!("{dir}/include"));
    }
    Ok(f)
}

/// Whether this `cc` can produce an object for `target` at all.
///
/// A compile of three lines with the real flags, rather than a `--version` or a
/// look at the triple: a clang that is a Nix cross-wrapper, or one whose
/// resource directory has no headers for the target, answers a version quite
/// happily and then fails on the first `#include`. The generated C's own
/// prelude is what is compiled, so the probe fails exactly where the library
/// would.
///
/// This is the "degrades rather than breaks" clause of the dependency bar
/// applied per target: a host that cannot cross-compile gets an **empty**
/// library for the targets it cannot reach and a full one for the target it
/// can, rather than a build failure.
pub fn can_build(cc: &str, dir: &std::path::Path, target: StencilTarget) -> bool {
    let Ok(flags) = compile_flags(cc, target) else {
        return false;
    };
    let dir = dir.join(target.slug());
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let c = dir.join("probe.c");
    let obj = dir.join("probe.o");
    // The prelude and one stencil-shaped body, which is what exercises
    // `musttail`, hidden visibility and the GOT form all at once.
    let src = format!(
        "{}\nuint64_t *st_probe(ARGS) {{ AT(uint64_t, _JIT_D) = \
         AT(uint64_t, _JIT_A) + (uintptr_t)_JIT_R; TAIL; }}\n",
        prelude(CPS_REGISTER_COUNT, target)
    );
    if std::fs::write(&c, src).is_err() {
        return false;
    }
    Command::new(cc)
        .args(&flags)
        .arg(&c)
        .arg("-o")
        .arg(&obj)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// One shard: write the C, compile it if the C moved, and extract.
fn shard_library(
    cc: &str,
    dir: &std::path::Path,
    i: usize,
    src: &str,
    flags: &[String],
    target: StencilTarget,
) -> Result<Vec<Stencil>, String> {
    let c = dir.join(format!("s{i}.c"));
    let obj = dir.join(format!("s{i}.o"));
    // The generated C is the whole of the cache key, and `flags` deliberately
    // is not part of it: the scratch directory outlives a `build.rs` rerun, so
    // an edit that changes only how `cc` is invoked — the target triple, say —
    // reuses the objects the previous flags produced until `OUT_DIR` is
    // cleared. That is fine for the flags that have ever changed here (the
    // `-gnu`-to-`-musl` rename produced identical objects, which is why it is
    // fine and not merely unnoticed) and it is why the one measurement that
    // settles such a change has to be taken from an empty scratch directory.
    let unchanged = std::fs::read(&c)
        .map(|old| old == src.as_bytes())
        .unwrap_or(false)
        && obj.exists();
    if !unchanged {
        std::fs::write(&c, src).map_err(|e| format!("{}: {e}", c.display()))?;
        let out = Command::new(cc)
            .args(flags)
            .arg(&c)
            .arg("-o")
            .arg(&obj)
            .output()
            .map_err(|e| format!("could not run {cc}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "{cc} failed on stencil shard {i} for {}:\n{}",
                target.slug(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    let bytes = std::fs::read(&obj).map_err(|e| format!("{}: {e}", obj.display()))?;
    match target {
        StencilTarget::MacosArm64 => {
            let o = macho::read(&bytes)?;
            extract(&o)
        }
        StencilTarget::LinuxArm64 => {
            let o = elf::read(&bytes)?;
            extract_elf_arm64(&o)
        }
        StencilTarget::LinuxX86_64 => {
            let o = elf::read(&bytes)?;
            let (stencils, dropped) = super::x86::extract_elf_x86(&o)?;
            // **A drop is bounded, not free.** `x86.rs` refuses a stencil that
            // reaches a constant clang spilled, because there is no hole to put
            // one in; three families do it and thirty keys of thirteen thousand
            // nine hundred are affected. A clang that started spilling somewhere
            // else would quietly shrink the library, and a silent loss of
            // coverage is exactly what a per-key refusal makes easy to miss —
            // so the *count* is the guard, and it names what it dropped.
            if dropped.len() > MAX_DROPPED_PER_SHARD {
                let named: Vec<String> = dropped
                    .iter()
                    .map(|d| format!("{} ({})", d.name, d.why))
                    .collect();
                return Err(format!(
                    "shard {i} dropped {} x86-64 stencils, more than the {MAX_DROPPED_PER_SHARD} \
                     the three spilled-constant families account for:\n  {}",
                    dropped.len(),
                    named.join("\n  ")
                ));
            }
            Ok(stencils)
        }
    }
    .map_err(|e| format!("stencil shard {i} ({}): {e}", target.slug()))
}

/// How many stencils one x86-64 shard may lose.
///
/// **Nothing is dropped today.** A constant clang spilled into `.rodata` used
/// to cost a key — `un/neg/f32`, `un/neg/f64`, `cvt/u2f` and `chk/div/i128`
/// were the four — and now travels with the stencil into the emitted unit's own
/// constant pool (`x86.rs::spilled`), so the three libraries cover the same
/// operations. The ceiling stays because `x86.rs` still *can* drop: a spilled
/// reference whose addend is not a distance to an instruction's end, or one
/// into a section with no bytes. It is a ceiling on a *silent* loss rather than
/// an exact count, because the exact count would be a property of how `shard`
/// happened to split the generators and would be a test of nothing. That the
/// set is empty is asserted at the library level, by
/// `stencil::tests::the_x86_64_library_covers_what_the_arm64_ones_do`.
const MAX_DROPPED_PER_SHARD: usize = 40;

/// The library's identity, which enters `Backend::identity` and therefore every
/// `codegen` cache key this backend produces.
///
/// It names what the *bytes of a stencil* depend on and nothing else: the width
/// of the CPS register file, and the generators' revision. The
/// compiler's own version is not here — it is hashed in, along with everything
/// else, by `cli/build.rs`, which has the library in front of it.
pub fn config(target: StencilTarget) -> String {
    format!("{} L12-tag r{CPS_REGISTER_COUNT}", target.slug())
}
