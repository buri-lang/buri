//! Stencils, holes, and the library that maps a configuration to a stencil.
//!
//! Paper correspondence (§3, §5.3): a stencil is "a binary code function that
//! implements a computation logic fragment, where literals, jump addresses, and
//! stack offsets are missing". A hole is "a unique external variable, which
//! translates to a unique symbol referenced by the linker relocation record".
//! Both of those are literally what this file holds: `code` is the bytes clang
//! emitted for one C function, and `holes` is the relocation records grouped by
//! the undefined symbol they name.
//!
//! The one place this deviates from the paper is *what a hole is patched with*,
//! and it is an ISA fact rather than a design choice — see [`HoleKind`].

use super::abi::{HoleName, Reg, Slot};
use crate::hash::Map as HashMap;

/// How a hole's value reaches the instruction stream.
///
/// The three kinds are the same on both instruction sets this library is built
/// for, and mean the same thing — a small literal, a full-width datum, a jump
/// target — but *what a patch does* differs, and the difference is the whole
/// substance of the AArch64 port. The x86-64 side is described under each
/// variant after the AArch64 one.
///
/// On x86-64, the paper's target, every hole is one contiguous field: a 32-bit
/// displacement or a 64-bit `movabs` immediate, and "patching" is a store. On
/// AArch64 no instruction has a 32-bit immediate field, so a hole is always a
/// *pair* of instructions and patching is an instruction rewrite:
///
/// * [`HoleKind::Imm32`] — clang emits `adrp Xd, sym@PAGE` + `add Xd, Xd,
///   sym@PAGEOFF` for the address of a hidden symbol. That pair can only
///   produce a PC-relative address, never an arbitrary small integer, so the
///   patcher **rewrites the pair** into `movz Xd, #lo16` + `movk Xd, #hi16,
///   lsl 16`. Same two instructions, no memory reference, any value below 2^32.
///   This is the AArch64 analogue of the paper's `movabs`, and it is exact.
/// * [`HoleKind::Imm64`] — for a value that needs all 64 bits, clang's GOT form
///   `adrp Xd, sym@GOTPAGE` + `ldr Xd, [Xd, sym@GOTPAGEOFF]` is retargeted at a
///   slot in the JIT region's own constant pool. **This costs one L1 load that
///   the paper's x86-64 `movabs` does not**, and it is the single largest
///   fidelity gap in this port. §"deviations" in the report says so.
/// * [`HoleKind::Branch`] — `ARM64_RELOC_BRANCH26` on `b`/`bl`, patched with a
///   signed 26-bit word displacement. This one *is* the paper's case.
///
/// On x86-64/ELF the same three kinds are recovered from what clang emits for
/// the same C, and each is cheaper:
///
/// * [`HoleKind::Imm32`] — a hidden hole compiles to `lea rD, [rip+disp32]`,
///   seven bytes. `mov rD, imm32` (`REX.W C7 /0`) is *also* seven bytes, so the
///   patch is an in-place rewrite with nothing left over and no second
///   instruction involved. Where the value would not survive that form's sign
///   extension the patcher writes the five-byte zero-extending `mov rD32,
///   imm32` and two bytes of `nop`, which is still one instruction and no
///   memory reference.
/// * [`HoleKind::Imm64`] — a default-visibility hole compiles to `mov rD,
///   sym@GOTPCREL(%rip)`, and the patcher retargets its `disp32` at the JIT
///   region's own constant pool. Same single load as the AArch64 form, and the
///   same fidelity gap against the paper's `movabs` — which does not fit,
///   being ten bytes where the GOT load is seven.
/// * [`HoleKind::Branch`] — `R_X86_64_PLT32` on `jmp`/`call`, patched with a
///   signed 32-bit byte displacement. The paper's case exactly, and unlike
///   AArch64's 26-bit word field it can never be out of range for anything
///   this emitter produces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HoleKind {
    Imm32,
    Imm64,
    Branch,
}

impl HoleName {
    /// The relocation a hole by this name is written with: the class its slot
    /// is declared in, and a branch for a symbol outside the program, which a
    /// stencil only ever calls.
    pub fn kind(&self) -> HoleKind {
        match self {
            HoleName::Slot(Slot::Lit(_)) => HoleKind::Imm32,
            HoleName::Slot(Slot::Word(_)) => HoleKind::Imm64,
            HoleName::Slot(Slot::Jump(_)) | HoleName::Symbol(_) => HoleKind::Branch,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SiteKind {
    /// `adrp` of a `PAGE21` pair; rewritten to `movz`.
    Adrp,
    /// `add` of a `PAGEOFF12` pair; rewritten to `movk`.
    AddLo12,
    /// `adrp` of a GOT pair; retargeted at the constant pool page.
    GotAdrp,
    /// `ldr` of a GOT pair; retargeted at the constant pool slot.
    GotLdr,
    /// `b` or `bl`.
    Branch26,
    /// A `b.cc`/`cbz`/`cbnz` whose 19-bit word displacement is the hole. Never
    /// produced by a relocation record — clang has no way to spell it — only by
    /// [`fold_cond`], which is this port's second invented fold.
    Cond19,

    // x86-64. A site is recorded at the **`disp32`/`rel32` field**, not at the
    // instruction, because on this ISA the field is what a relocation names and
    // what a patch writes; where the patcher also needs the opcode, the
    // instruction's start travels beside it in `Hole::pairs`.
    /// `lea rD, [rip+disp32]` for a hidden hole; rewritten to a `mov` of the
    /// literal. The x86-64 counterpart of the [`Adrp`](SiteKind::Adrp) /
    /// [`AddLo12`](SiteKind::AddLo12) pair, in one instruction instead of two.
    LeaPc32,
    /// The `disp32` of a rip-relative memory operand that reads the hole out of
    /// the GOT; retargeted at the constant pool. The counterpart of
    /// [`GotAdrp`](SiteKind::GotAdrp) / [`GotLdr`](SiteKind::GotLdr).
    GotPc32,
    /// The `rel32` of a `jmp` or `call`. The counterpart of
    /// [`Branch26`](SiteKind::Branch26).
    Rel32,
    /// The `rel32` of a `jcc`. The counterpart of [`Cond19`](SiteKind::Cond19)
    /// — and, unlike it, **not** something a fold had to invent: clang emits a
    /// conditional branch straight to a `musttail` continuation on this target,
    /// because x86-64 has a 32-bit conditional displacement and AArch64's is 19
    /// bits and could not be trusted to reach. The whole of `fold_cond` is what
    /// this one relocation record gives away for nothing.
    CondRel32,
}

#[derive(Clone, Debug)]
pub struct Site {
    pub off: u32,
    pub kind: SiteKind,
}

#[derive(Clone, Debug)]
pub struct Hole {
    pub name: HoleName,
    /// `name`'s [`HoleName::code`], which is what the emitter matches a bind
    /// against.
    pub key: u64,
    pub kind: HoleKind,
    /// The relocation records this hole was built from, grouped. Populated by
    /// the build script's extractor and **empty in a decoded library**: the
    /// three folds that read it are the ones that turn a hole into an `imm12`
    /// or an `imm19` field, and they run once, when the library is built.
    pub sites: Vec<Site>,
    /// `(adrp offset, add-or-ldr offset)`, already matched by destination
    /// register, for the two immediate kinds.
    pub pairs: Vec<(u32, u32)>,
    /// Offsets of `b`/`bl` instructions, for [`HoleKind::Branch`].
    pub branches: Vec<u32>,
    /// Offsets of conditional branches whose `imm19` is the hole. See
    /// [`fold_cond`].
    pub conds: Vec<u32>,
    /// `(offset, scale)` of a load or store whose *unsigned 12-bit offset
    /// field* is the hole. See [`fold_addressing`].
    pub lo12: Vec<(u32, u32)>,
    /// Offsets of the `movz` that holds the whole value, in a stencil's
    /// [`Stencil::narrow`] twin. See [`narrow`].
    ///
    /// [`narrow`]: super::extract::narrow
    pub movz: Vec<u32>,
}

/// A place where a stencil reads bytes clang spilled, and where in
/// [`Stencil::consts`] those bytes are.
///
/// Not a [`Hole`]: nothing is patched into the instruction and there is no
/// value to bind. What the emitter does is copy [`Stencil::consts`] into the
/// unit's own constant pool and aim the reference at the copy, which is the
/// same thing the linker would have done with clang's `.rodata`.
#[derive(Clone, Copy, Debug)]
pub struct ConstRef {
    /// Byte offset of the four-byte `disp32` field within the stencil.
    pub field: u32,
    /// Byte offset of the end of the instruction the field belongs to, which
    /// is where the processor measures a rip-relative displacement from.
    pub insn_end: u32,
    /// Byte offset within [`Stencil::consts`] of the datum being read.
    pub at: u32,
}

#[derive(Clone, Debug)]
pub struct Stencil {
    pub name: String,
    pub code: Vec<u8>,
    pub holes: Vec<Hole>,
    /// Read-only bytes this stencil reads and no hole can hold. **Empty for
    /// every AArch64 stencil**, where a constant that would need one is an
    /// error the extractor refuses (`extract.rs`); on x86-64 an SSE sign mask
    /// and the two biases of a `u64`-to-`double` conversion arrive this way.
    pub consts: Vec<u8>,
    /// The alignment [`Stencil::consts`] must be copied at. Sixteen for an SSE
    /// constant, and reading one at less is a fault rather than a slowdown.
    pub consts_align: u32,
    pub const_refs: Vec<ConstRef>,
    /// Index in `holes` of the continuation whose `b` is the body's very last
    /// instruction. Copy-and-patch elides that branch when the continuation is
    /// laid out immediately after (the paper's "control is passed directly to
    /// the next operation").
    pub tail: Option<usize>,
    /// The same stencil with each immediate pair one `movz`, for operands that
    /// all fit sixteen bits. See [`narrow`](super::extract::narrow).
    pub narrow: Option<Box<Stencil>>,
    /// The holes with an `imm12` field ([`Hole::lo12`]), with what a literal
    /// must be to fit each one ([`Fit`]), and the holes with a `movz`
    /// ([`Hole::movz`]), by index: the ones the emitter checks before it
    /// copies this stencil as a twin, rather than look at every hole of it.
    /// Filled when the library is read, and empty in one the extractor builds,
    /// which nothing copies.
    pub lo12_fits: Vec<Fit>,
    pub movz_holes: Vec<u32>,
    /// The library indices of the [`FOLD_SUFFIXES`] twins it has, in that
    /// order, read out of the stencil's row once rather than on every copy.
    /// A narrow twin has none.
    pub folds: Vec<u32>,
    /// What a store-then-reload seam may do with this stencil's ends: the
    /// head's and the tail's [`reload_mark`], or 0 where that end takes no
    /// part. Worked out for an A64 stencil when the library is built
    /// (`sources.rs`); none on x86-64.
    ///
    /// The head's first instruction may be dropped: nothing in the stencil
    /// branches back to it, and the only holes in it are `imm12` offsets. The
    /// tail's instruction before its tail branch is a 64-bit or `q` store
    /// (`x`, `d` or `q`) with no hole but an `imm12` offset, and every path through the stencil
    /// ends at it. A head whose mark is the tail's before it reloads that
    /// store's register, from the same base, but for the offset.
    pub seam: [u32; 2],
}

/// The bits of a load an `imm12` hole leaves alone, of the reload of what
/// the store `w` wrote, or of the load `w`.
pub fn reload_mark(w: u32) -> u32 {
    (w | 1 << 22) & !(1 << 24 | 0xfff << 10)
}

/// [`Stencil::seam`] for an A64 stencil.
///
/// A dropped head is reached only by falling into it, and a tail store is on
/// every path to the dropped tail branch, so a reload of what that store wrote,
/// right after it, reads what the register already holds. Only a 64-bit
/// register or a `q` register: a narrower load would clear bits a narrower
/// store left as they were. A `d` load clears the top half of its `q`
/// register too, so a head that loads a `d` register is dropped only when
/// nothing in its stencil can read a top half ([`reads_top_half`]).
pub fn seam(code: &[u8], holes: &[Hole], tail: Option<usize>) -> [u32; 2] {
    let words: Vec<u32> = code
        .as_chunks::<4>()
        .0
        .iter()
        .map(|w| u32::from_le_bytes(*w))
        .collect();
    // Every branch or `adr` target inside the stencil, by byte offset, and
    // the branch's own offset.
    let targets: Vec<(i64, i64)> = words
        .iter()
        .enumerate()
        .map(|(k, w)| {
            let field = |lo: u32, bits: u32| {
                let up = w.wrapping_shl(32u32.wrapping_sub(lo).wrapping_sub(bits)) as i32;
                i64::from(up.wrapping_shr(32u32.wrapping_sub(bits)))
            };
            let b = w & 0x7c00_0000 == 0x1400_0000;
            let imm19 = (w & 0xff00_0010 == 0x5400_0000) | (w & 0x7e00_0000 == 0x3400_0000);
            let imm14 = w & 0x7e00_0000 == 0x3600_0000;
            let adr = w & 0x9f00_0000 == 0x1000_0000;
            let words = i64::from(b).wrapping_mul(field(0, 26))
                | i64::from(imm19).wrapping_mul(field(5, 19))
                | i64::from(imm14).wrapping_mul(field(5, 14))
                | i64::from(adr).wrapping_mul(field(5, 19));
            let imm = words.wrapping_shl(2) | i64::from(adr).wrapping_mul(i64::from(w >> 29 & 3));
            let at = (k as i64).wrapping_mul(4);
            // Not a branch: a target of its own offset, which no test asks.
            let to = at.wrapping_add(i64::from(b | imm19 | imm14 | adr).wrapping_mul(imm));
            (to, at)
        })
        .collect();
    // Whether a hole field other than an `imm12` offset is in the word at `at`.
    let other_hole = |at: u32| {
        holes.iter().any(|h| {
            h.pairs.iter().any(|(a, b)| (*a == at) | (*b == at))
                | h.branches.contains(&at)
                | h.conds.contains(&at)
                | h.movz.contains(&at)
        })
    };
    let to = |t: i64| targets.iter().any(|(to, from)| (*to == t) & (*from != t));
    let d_head = words
        .first()
        .is_some_and(|w| w & 0xc4c0_0000 == 0xc440_0000);
    let head = !other_hole(0) & !to(0) & !(d_head & words.iter().any(|w| reads_top_half(*w)));
    let last = words.len().wrapping_sub(1);
    let at = (last as u32).wrapping_sub(1).wrapping_mul(4);
    let store = words
        .get(last.wrapping_sub(1))
        .is_some_and(|w| is_wide_store(*w));
    // The tail's is the stencil's one branch out: a branch to another
    // continuation might be bound to the next stencil too.
    let one_tail = holes.iter().enumerate().all(|(i, h)| {
        let only = h.branches.is_empty() & h.conds.is_empty();
        let tail_is = (h.branches == [(last as u32).wrapping_mul(4)]) & h.conds.is_empty();
        let is_tail = Some(i) == tail;
        (is_tail & tail_is) | (!is_tail & only)
    }) & tail.is_some();
    let tail = store & one_tail & !other_hole(at) & !to(i64::from(at).wrapping_add(4));
    let mark = |at: usize| words.get(at).map_or(0, |w| reload_mark(*w));
    [
        u32::from(head).wrapping_mul(mark(0)),
        u32::from(tail).wrapping_mul(mark(last.wrapping_sub(1))),
    ]
}

/// A store of an `x`, a `d` or a `q` register at an unsigned `imm12` or an
/// unscaled `imm9` offset. Its reload is the same word with bit 22 set.
pub fn is_wide_store(w: u32) -> bool {
    let form = (w & 0x3b00_0000 == 0x3900_0000) | (w & 0x3b20_0c00 == 0x3800_0000);
    let x_or_d = w & 0xc0c0_0000 == 0xc000_0000;
    let q = w & 0xc4c0_0000 == 0x0480_0000;
    form & (x_or_d | q)
}

/// Whether A64 instruction `w` might read the top half of a SIMD register:
/// a vector instruction, a SIMD structure load or store, a `q` load or
/// store, or the `fmov` of a top half. Only scalar floating point and
/// narrower loads and stores answer no.
pub fn reads_top_half(w: u32) -> bool {
    let simd = w & 0x0e00_0000 == 0x0e00_0000;
    let scalar = w & 0x5e00_0000 == 0x1e00_0000;
    let top = w >> 22 & 3 == 2;
    let memory = w & 0x0a00_0000 == 0x0800_0000;
    let v = w & 1 << 26 != 0;
    let structure = w & 0x3000_0000 == 0;
    let one_q = (w & 0x3800_0000 == 0x3800_0000) & (w >> 30 == 0) & (w & 1 << 23 != 0);
    let pair_q = (w & 0x3800_0000 == 0x2800_0000) & (w >> 30 == 2);
    let literal_q = (w & 0x3b00_0000 == 0x1800_0000) & (w >> 30 == 2);
    (simd & !(scalar & !top)) | (memory & v & (structure | one_q | pair_q | literal_q))
}

/// A hole with `imm12` fields, and the literals that fit all of them.
///
/// A field of scale `s` takes `v` when `v % s == 0` and `v / s < 4096`. Every
/// scale is a power of two, so a literal fits every field of the hole when it
/// is a multiple of the largest scale and below 4096 times the smallest.
///
/// A load or store also has an unscaled form, `ldur`/`stur`, whose signed
/// `imm9` takes any byte offset below 256 (`Jit::patch_lo12` rewrites to it).
/// So where every field is a load or store, a literal below 256 fits too: a
/// sixteen-byte value eight bytes into a frame, which `ldr q`'s scale of
/// sixteen can't reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    /// The hole's [`Hole::key`], which names its bind.
    pub key: u64,
    /// The largest scale less one: the low bits a fitting literal leaves clear.
    pub align: u64,
    /// 4096 times the smallest scale.
    pub below: u64,
    /// 256 where every field is a load or store, and 0 where one is not.
    pub unscaled: u64,
}

impl Fit {
    /// Whether `v` fits every `imm12` field of the hole.
    pub fn takes(&self, v: u64) -> bool {
        buri_kernel::stencil_codec::fit_takes(self.align, self.below, self.unscaled, v)
    }
}

/// Whether `w` is a load or store with an unsigned `imm12` offset, the form
/// `extract::fold_addressing` leaves, which has an unscaled `imm9` twin.
pub fn is_ls_unsigned_offset(w: u32) -> bool {
    w & 0x3b00_0000 == 0x3900_0000
}

impl Stencil {
    /// The three spill fields of a stencil that has none, for the struct-update
    /// syntax. Every AArch64 stencil is one: `extract.rs` refuses an object
    /// that spilled anything at all.
    pub fn unspilled() -> Stencil {
        Stencil {
            name: String::new(),
            code: Vec::new(),
            holes: Vec::new(),
            consts: Vec::new(),
            consts_align: 0,
            const_refs: Vec::new(),
            tail: None,
            narrow: None,
            lo12_fits: Vec::new(),
            movz_holes: Vec::new(),
            folds: Vec::new(),
            seam: [0, 0],
        }
    }
}

/// The folded twins of a stencil, most specific first.
///
/// A twin is the same operation with an offset or a literal folded into an
/// `imm12` field, so it exists only where the fold is representable; the two
/// folds are independent, which is why there are three names and not two.
/// [`Jit::emit`](super::jit::Jit::emit) tries them
/// in this order and takes the first whose fields the operands fit.
pub const FOLD_SUFFIXES: [&str; FOLD_SUFFIXES_LEN] = ["+ifold+fold", "+fold", "+ifold"];
pub const FOLD_SUFFIXES_LEN: usize = 3;

/// The slot of [`FOLD_SUFFIXES`] holding the plain `+fold` twin.
pub const FOLD_PLAIN: usize = 1;

/// The slot of [`Library::fold_twins`] that names no stencil.
pub const NO_TWIN: u32 = u32::MAX;

/// The suffix of a two-target stencil's twin whose arms are laid out the other
/// way round (`extract::swap_arms`).
const SWAP_SUFFIX: &str = "+swap";

/// A row of [`Library::twins`]: the [`FOLD_SUFFIXES`] twins, then the
/// [`SWAP_SUFFIX`] one.
const TWINS: usize = FOLD_SUFFIXES_LEN + 1;

/// The two-target stencils the emitter names without asking whether the
/// library has them, by their index in it.
///
/// [`Known::KEYS`] is the list: the build script refuses a library that lacks
/// one ([`Builder::missing_known`]), and [`Library::decode`] finds each once,
/// so a branch the emitter writes is an index rather than a lookup that could
/// come back empty.
#[derive(Clone, Copy, Debug)]
pub struct Known {
    /// `br/f`: a branch on a boolean in the frame.
    pub br_f: usize,
    /// `br/r0`, `br/r1` and `br/r2`: a branch on a boolean in a register.
    pub br_r0: usize,
    pub br_r1: usize,
    pub br_r2: usize,
    /// `brcmp/eq/u64/fi`: a frame word against a literal.
    pub eq_u64_fi: usize,
    /// `brcmp/lt/u64/ff`: two frame words, unsigned.
    pub lt_u64_ff: usize,
    /// `brcmp/lt/u64/fi`: a frame word against a literal, unsigned.
    pub lt_u64_fi: usize,
    /// `incbr/lt`: a counted loop's increment and test.
    pub inc_lt: usize,
    /// `tagbr/eq8`, `tagbr/eq32` and `tagbr/eq`: an enum's tag of one, four
    /// or eight bytes against a variant.
    pub tag_eq8: usize,
    pub tag_eq32: usize,
    pub tag_eq: usize,
    /// `ldbr/eq` and `ldbr/eq8`: a frame word or a byte tag against a
    /// literal, leaving what was read in `r2`; and `ldbr/eqr`, the
    /// test of a chain after the first, comparing `r2`.
    pub ld_eq: usize,
    pub ld_eq8: usize,
    pub eq_r2: usize,
}

impl Known {
    /// Every key a [`Known`] holds, in its fields' order.
    pub const KEYS: [&'static str; 14] = [
        "br/f",
        "br/r0",
        "br/r1",
        "br/r2",
        "brcmp/eq/u64/fi",
        "brcmp/lt/u64/ff",
        "brcmp/lt/u64/fi",
        "incbr/lt",
        "tagbr/eq8",
        "tagbr/eq32",
        "tagbr/eq",
        "ldbr/eq",
        "ldbr/eq8",
        "ldbr/eqr",
    ];

    /// Each key's index in `index`, or the first key it lacks.
    fn find(index: &Index) -> Result<Known, String> {
        let [br_f, br_r0, br_r1, br_r2, eq_u64_fi, lt_u64_ff, lt_u64_fi, inc_lt, tag_eq8, tag_eq32, tag_eq, ld_eq, ld_eq8, eq_r2] =
            Known::KEYS.map(|key| index.find(key).map(|i| i as usize).ok_or(key));
        let missing = |key: &str| format!("the library has no `{key}` stencil");
        Ok(Known {
            br_f: br_f.map_err(missing)?,
            br_r0: br_r0.map_err(missing)?,
            br_r1: br_r1.map_err(missing)?,
            br_r2: br_r2.map_err(missing)?,
            eq_u64_fi: eq_u64_fi.map_err(missing)?,
            lt_u64_ff: lt_u64_ff.map_err(missing)?,
            lt_u64_fi: lt_u64_fi.map_err(missing)?,
            inc_lt: inc_lt.map_err(missing)?,
            tag_eq8: tag_eq8.map_err(missing)?,
            tag_eq32: tag_eq32.map_err(missing)?,
            tag_eq: tag_eq.map_err(missing)?,
            ld_eq: ld_eq.map_err(missing)?,
            ld_eq8: ld_eq8.map_err(missing)?,
            eq_r2: eq_r2.map_err(missing)?,
        })
    }

    /// The branch on a boolean in this register, or in the frame for `None`.
    pub fn br(&self, at: Option<Reg>) -> usize {
        match at {
            None => self.br_f,
            Some(Reg::R0) => self.br_r0,
            Some(Reg::R1) => self.br_r1,
            Some(Reg::R2) => self.br_r2,
        }
    }
}

/// A library the build script is filling: the stencils in key order, and each
/// key's index. [`Builder::encode`] writes it out; [`Library::decode`] reads it
/// back.
#[derive(Default)]
pub struct Builder {
    stencils: Vec<Stencil>,
    index: HashMap<String, u32>,
    config: String,
}

impl Builder {
    pub fn new(config: String) -> Builder {
        Builder {
            config,
            ..Builder::default()
        }
    }

    pub fn push(&mut self, key: String, s: Stencil) {
        self.index.insert(key, self.stencils.len() as u32);
        self.stencils.push(s);
    }

    /// The first of [`Known::KEYS`] this library lacks, which the build script
    /// refuses: the emitter writes each without asking.
    pub fn missing_known(&self) -> Option<&'static str> {
        Known::KEYS
            .into_iter()
            .find(|key| !self.index.contains_key(*key))
    }
}

/// How many stencils this process read out of a library: the library is read
/// in place, so a build pays only for the stencils it emits. `BURI_PROFILE`
/// prints it, because unlike instructions it is the same on every run.
static STENCILS_READ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`STENCILS_READ`].
pub fn stencils_read() -> u64 {
    STENCILS_READ.load(std::sync::atomic::Ordering::Relaxed)
}

/// A library read out of the bytes [`Builder::encode`] wrote, a stencil at a
/// time.
///
/// **Every `buri` process that emits native code decodes one, and most of them
/// use a few hundred of its twenty-five thousand stencils.** Decoding them all
/// up front was half a million allocations, 28% of the processor time of a
/// small `buri test`. So a stencil's holes, code and constants are read the
/// first time the emitter asks for that stencil.
///
/// Nothing is read up front either: the key table and each stencil's twins
/// are laid out by the build script ([`Builder::encode`]), so a lookup reads
/// them in place. Hashing the twenty-five thousand keys into a map on every
/// start was about five million instructions, a tenth of a one-test
/// `buri test`.
pub struct Library {
    pub config: String,
    /// The stencils the emitter names without asking.
    pub known: Known,
    index: Index,
    /// Each stencil, read the first time it is asked for. `None` is a record
    /// that did not read back, which reads as a stencil the library lacks.
    stencils: Vec<std::sync::OnceLock<Option<Stencil>>>,
}

/// The library's tables, read in place: each stencil's row, and the hash
/// table that finds a key's row.
struct Index {
    bytes: &'static [u8],
    /// How many stencils, and where their rows start.
    n: usize,
    rows: usize,
    /// Where the hash table starts, and its size less one, a power of two
    /// less one.
    table: usize,
    mask: usize,
}

/// The `u32`s of a stencil's row: its key's offset and length, where its
/// record and its code start, and its [`TWINS`].
const ROW: usize = 4 + TWINS;

/// A key's hash, which the build script and the decode must agree on: the
/// toolchain's table hasher, over the key's bytes.
fn key_hash(key: &[u8]) -> usize {
    use std::hash::Hasher as _;
    let mut h = crate::hash::FxHasher::default();
    h.write(key);
    h.finish() as usize
}

/// The little-endian `u32` at `at`, or `None` past the end.
fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let (start, end) = buri_kernel::stencil_codec::cursor_take_span(at, 4, bytes.len())?;
    let b = bytes.get(start..end)?;
    Some(u32::from_le_bytes(b.try_into().ok()?))
}

impl Index {
    /// The `k`th `u32` of row `i`.
    fn row(&self, i: usize, k: usize) -> Option<u32> {
        ((i < self.n) & (k < ROW)).then_some(())?;
        // In range: the decode checked that `n` rows fit in the bytes.
        u32_at(
            self.bytes,
            self.rows
                .wrapping_add(i.wrapping_mul(ROW).wrapping_add(k).wrapping_mul(4)),
        )
    }

    /// The key of row `i`.
    fn key(&self, i: usize) -> Option<&'static [u8]> {
        let at = self.row(i, 0)? as usize;
        let len = self.row(i, 1)? as usize;
        let (start, end) = buri_kernel::stencil_codec::cursor_take_span(at, len, self.bytes.len())?;
        self.bytes.get(start..end)
    }

    /// `key`'s row: open addressing with linear probing, and a slot holds a
    /// row's index plus one, so zero is an empty slot. The table is at least
    /// twice the rows, so a probe meets an empty slot well before it has
    /// looked at every one.
    fn find(&self, key: &str) -> Option<u32> {
        let mut slot = key_hash(key.as_bytes()) & self.mask;
        for _ in 0..=self.mask {
            // In range: the decode checked that `mask + 1` slots fit.
            let i = u32_at(self.bytes, self.table.wrapping_add(slot.wrapping_mul(4)))?
                .checked_sub(1)?;
            if self.key(i as usize)? == key.as_bytes() {
                return Some(i);
            }
            slot = buri_kernel::stencil_codec::probe_next(slot, self.mask);
        }
        None
    }
}

impl Library {
    pub fn get(&self, key: &str) -> Option<&Stencil> {
        self.at(key).map(|(_, s)| s)
    }

    /// [`Library::get`], with the index the fold twins are asked by.
    pub fn at(&self, key: &str) -> Option<(usize, &Stencil)> {
        let i = self.index.find(key)? as usize;
        Some((i, self.stencil(i)?))
    }

    /// The stencil at `i`, read out of the bytes the first time.
    pub fn stencil(&self, i: usize) -> Option<&Stencil> {
        self.stencils
            .get(i)?
            .get_or_init(|| {
                STENCILS_READ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (record, code) = (self.index.row(i, 2)?, self.index.row(i, 3)?);
                let mut s = read_stencil(self.index.bytes, record, code).ok()?;
                s.folds = (0..FOLD_SUFFIXES_LEN)
                    .filter_map(|k| self.index.row(i, k.wrapping_add(4)))
                    .filter(|j| *j != NO_TWIN)
                    .collect();
                Some(s)
            })
            .as_ref()
    }

    /// How many stencils the library has.
    pub fn len(&self) -> usize {
        self.index.n
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Every stencil, in key order.
    pub fn iter(&self) -> impl Iterator<Item = &Stencil> {
        (0..self.len()).filter_map(|i| self.stencil(i))
    }

    /// Every key, in key order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        (0..self.len()).filter_map(|i| std::str::from_utf8(self.index.key(i)?).ok())
    }

    /// The `k`th [`FOLD_SUFFIXES`] twin of the stencil at `i`, if the library
    /// has one.
    pub fn fold_twin(&self, i: usize, k: usize) -> Option<&Stencil> {
        self.twin(i, k).map(|(_, s)| s)
    }

    /// The [`FOLD_SUFFIXES`] twins of `s` that the library has, in that
    /// order: [`Library::fold_twin`] for every `k`, by the indices `s` keeps
    /// ([`Stencil::folds`]).
    pub fn fold_twins<'a>(&'a self, s: &'a Stencil) -> impl Iterator<Item = &'a Stencil> {
        s.folds
            .iter()
            .filter_map(move |j| self.stencil(*j as usize))
    }

    /// The [`SWAP_SUFFIX`] twin of the stencil at `i`, and its index, if the
    /// library has one.
    pub fn swap_twin(&self, i: usize) -> Option<(usize, &Stencil)> {
        self.twin(i, FOLD_SUFFIXES_LEN)
    }

    /// The emitter asks for the fold twins on **every stencil it copies**, so
    /// they're an index in the stencil's row rather than a lookup of a name
    /// with a suffix.
    fn twin(&self, i: usize, k: usize) -> Option<(usize, &Stencil)> {
        (k < TWINS).then_some(())?;
        let j = self.index.row(i, k.wrapping_add(4))?;
        if j == NO_TWIN {
            return None;
        }
        Some((j as usize, self.stencil(j as usize)?))
    }
}

// ---------------------------------------------------------------------------
// The serialized library
// ---------------------------------------------------------------------------
//
// `cli/build.rs` runs clang, extracts the stencils and writes this; the backend
// reads it back out of `include_bytes!`. It is not a general format and has no
// version negotiation, because both halves are compiled from this file in the
// same build — a change here changes both sides at once, and a toolchain never
// meets a library it did not build: `build.rs` reruns whenever this file
// changes. What it does carry is [`Library::config`], which enters
// `Backend::identity` so that two toolchains whose *stencils* differ do not
// share cached objects.
//
// Everything is little-endian, and the config is length-prefixed:
//
//   config, n, slots,
//   n rows                 key offset, key length, record offset, code
//                          offset, and the TWINS twins' indices
//   slots u32s             the hash table: a row's index plus one, or zero
//   every key, concatenated
//   n records              name, holes, constants
//   every stencil's code, concatenated
//
// The rows and the hash table are what let a decode read nothing: a key is
// found in place, and a record is read when its stencil is first asked for
// ([`Library::stencil`]).

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (start, end) =
            buri_kernel::stencil_codec::cursor_take_span(self.at, n, self.bytes.len())
                .ok_or("stencil library: truncated")?;
        let out = self
            .bytes
            .get(start..end)
            .ok_or("stencil library: truncated")?;
        self.at = end;
        Ok(out)
    }
    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([
            *b.first().unwrap_or(&0),
            *b.get(1).unwrap_or(&0),
            *b.get(2).unwrap_or(&0),
            *b.get(3).unwrap_or(&0),
        ]))
    }
    fn usize(&mut self) -> Result<usize, String> {
        Ok(self.u32()? as usize)
    }
    fn text(&mut self) -> Result<&'a str, String> {
        let n = self.usize()?;
        std::str::from_utf8(self.take(n)?).map_err(|e| format!("stencil library: {e}"))
    }
    fn str(&mut self) -> Result<String, String> {
        self.text().map(String::from)
    }
    fn pairs(&mut self) -> Result<Vec<(u32, u32)>, String> {
        let n = self.usize()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let a = self.u32()?;
            out.push((a, self.u32()?));
        }
        Ok(out)
    }
    fn u32s(&mut self) -> Result<Vec<u32>, String> {
        let n = self.usize()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.u32()?);
        }
        Ok(out)
    }
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len() as u32);
    out.extend_from_slice(s.as_bytes());
}

fn put_pairs(out: &mut Vec<u8>, v: &[(u32, u32)]) {
    put_u32(out, v.len() as u32);
    for (a, b) in v {
        put_u32(out, *a);
        put_u32(out, *b);
    }
}

fn put_u32s(out: &mut Vec<u8>, v: &[u32]) {
    put_u32(out, v.len() as u32);
    for x in v {
        put_u32(out, *x);
    }
}

/// One stencil's record, the inverse of what [`Library::encode`] writes for it.
fn put_record(out: &mut Vec<u8>, s: &Stencil) {
    put_str(out, &s.name);
    put_u32(out, s.code.len() as u32);
    put_u32(out, s.tail.map_or(u32::MAX, |t| t as u32));
    put_u32(out, s.seam[0]);
    put_u32(out, s.seam[1]);
    put_u32(out, s.holes.len() as u32);
    for h in &s.holes {
        put_str(out, &h.name.to_string());
        put_u32(
            out,
            match h.kind {
                HoleKind::Imm32 => 0,
                HoleKind::Imm64 => 1,
                HoleKind::Branch => 2,
            },
        );
        put_pairs(out, &h.pairs);
        put_u32s(out, &h.branches);
        put_u32s(out, &h.conds);
        put_pairs(out, &h.lo12);
        put_u32s(out, &h.movz);
    }
    put_u32(out, s.consts.len() as u32);
    out.extend_from_slice(&s.consts);
    put_u32(out, s.consts_align);
    put_u32(out, s.const_refs.len() as u32);
    for c in &s.const_refs {
        put_u32(out, c.field);
        put_u32(out, c.insn_end);
        put_u32(out, c.at);
    }
    // The narrow twin travels inside its stencil's record, code first, so
    // that it costs the index nothing and is read with the stencil.
    match &s.narrow {
        None => put_u32(out, 0),
        Some(n) => {
            put_u32(out, 1);
            put_u32(out, n.code.len() as u32);
            out.extend_from_slice(&n.code);
            put_record(out, n);
        }
    }
}

/// The stencil whose record starts at `record` and whose code starts at `code`.
fn read_stencil(bytes: &[u8], record: u32, code: u32) -> Result<Stencil, String> {
    let mut c = Cursor {
        bytes,
        at: record as usize,
    };
    let name = c.str()?;
    let len = c.usize()?;
    let tail = c.u32()?;
    let seam = [c.u32()?, c.u32()?];
    let nh = c.usize()?;
    let mut holes = Vec::with_capacity(nh);
    for _ in 0..nh {
        let hname = HoleName::of(&c.str()?);
        let kind = match c.u32()? {
            0 => HoleKind::Imm32,
            1 => HoleKind::Imm64,
            _ => HoleKind::Branch,
        };
        holes.push(Hole {
            key: hname.code(),
            name: hname,
            kind,
            sites: Vec::new(),
            pairs: c.pairs()?,
            branches: c.u32s()?,
            conds: c.u32s()?,
            lo12: c.pairs()?,
            movz: c.u32s()?,
        });
    }
    let nc = c.usize()?;
    let consts = c.take(nc)?.to_vec();
    let consts_align = c.u32()?;
    let nr = c.usize()?;
    let mut const_refs = Vec::with_capacity(nr);
    for _ in 0..nr {
        const_refs.push(ConstRef {
            field: c.u32()?,
            insn_end: c.u32()?,
            at: c.u32()?,
        });
    }
    let narrow = match c.u32()? {
        0 => None,
        _ => {
            let n = c.usize()?;
            let code_at = c.at;
            c.take(n)?;
            Some(Box::new(read_stencil(bytes, c.at as u32, code_at as u32)?))
        }
    };
    let code = Cursor {
        bytes,
        at: code as usize,
    }
    .take(len)?
    .to_vec();
    let having = |field: fn(&Hole) -> bool| {
        (0..holes.len() as u32)
            .filter(|i| holes.get(*i as usize).is_some_and(field))
            .collect()
    };
    let lo12_fits = holes
        .iter()
        .filter(|h| !h.lo12.is_empty())
        .map(|h| {
            let (most, least) = h
                .lo12
                .iter()
                .fold((1, u64::MAX), |(most, least), (_, scale)| {
                    let scale = u64::from(*scale);
                    (scale.max(most), scale.min(least))
                });
            let ls = h.lo12.iter().all(|(at, _)| {
                let w = code.get(*at as usize..*at as usize + 4);
                w.and_then(|w| w.try_into().ok())
                    .is_some_and(|w| is_ls_unsigned_offset(u32::from_le_bytes(w)))
            });
            Fit {
                key: h.key,
                align: most.saturating_sub(1),
                below: least.saturating_mul(4096),
                unscaled: if ls { 256 } else { 0 },
            }
        })
        .collect();
    let tail = (tail != u32::MAX).then_some(tail as usize);
    Ok(Stencil {
        name,
        seam,
        code,
        lo12_fits,
        movz_holes: having(|h| !h.movz.is_empty()),
        folds: Vec::new(),
        holes,
        consts,
        consts_align,
        const_refs,
        tail,
        narrow,
    })
}

impl Builder {
    /// The bytes `cli/build.rs` writes.
    ///
    /// The hash table and each stencil's twins are worked out here, once, so
    /// that [`Library::decode`] has nothing to build.
    pub fn encode(&self) -> Vec<u8> {
        let n = self.stencils.len();
        // Keys in the order the stencils are in, which is the order the
        // generators produced them: deterministic, and no map is iterated.
        let mut keys: Vec<(&str, u32)> = self.index.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        keys.sort_unstable_by_key(|(_, v)| *v);
        let slots = n.saturating_mul(2).next_power_of_two();
        let mut table = vec![0u32; slots];
        let mask = slots.saturating_sub(1);
        for (key, i) in &keys {
            // The first empty slot from the key's own: there is one, since
            // the table is at least twice the keys.
            let hash = key_hash(key.as_bytes());
            let empty = (0..slots)
                .map(|d| hash.wrapping_add(d) & mask)
                .find(|slot| table.get(*slot) == Some(&0));
            table
                .get_mut(empty.unwrap_or_default())
                .into_iter()
                .for_each(|s| *s = i.saturating_add(1));
        }
        let mut records = Vec::new();
        let mut starts = Vec::with_capacity(n);
        let mut code_at = 0usize;
        for s in &self.stencils {
            starts.push((records.len(), code_at));
            put_record(&mut records, s);
            code_at = code_at.saturating_add(s.code.len());
        }

        let mut out = Vec::new();
        put_str(&mut out, &self.config);
        put_u32(&mut out, n as u32);
        put_u32(&mut out, slots as u32);
        let keys_at = out
            .len()
            .saturating_add(n.saturating_mul(ROW * 4))
            .saturating_add(slots.saturating_mul(4));
        let records_at = keys_at.saturating_add(keys.iter().map(|(k, _)| k.len()).sum());
        let code_base = records_at.saturating_add(records.len());
        let mut key_at = keys_at;
        for ((key, _), (s, (record, code))) in keys.iter().zip(self.stencils.iter().zip(starts)) {
            put_u32(&mut out, key_at as u32);
            put_u32(&mut out, key.len() as u32);
            key_at = key_at.saturating_add(key.len());
            put_u32(&mut out, records_at.saturating_add(record) as u32);
            put_u32(&mut out, code_base.saturating_add(code) as u32);
            for twin in self.twins_of(&s.name) {
                put_u32(&mut out, twin);
            }
        }
        for slot in table {
            put_u32(&mut out, slot);
        }
        for (key, _) in &keys {
            out.extend_from_slice(key.as_bytes());
        }
        out.extend_from_slice(&records);
        for s in &self.stencils {
            out.extend_from_slice(&s.code);
        }
        out
    }

    /// The [`FOLD_SUFFIXES`] twins and the [`SWAP_SUFFIX`] one of the stencil
    /// called `name`, by index, or [`NO_TWIN`].
    fn twins_of(&self, name: &str) -> [u32; TWINS] {
        let mut out = [NO_TWIN; TWINS];
        for (slot, suffix) in out
            .iter_mut()
            .zip(FOLD_SUFFIXES.iter().chain([&SWAP_SUFFIX]))
        {
            *slot = self
                .index
                .get(&format!("{name}{suffix}"))
                .copied()
                .unwrap_or(NO_TWIN);
        }
        out
    }
}

impl Library {
    /// The inverse, over `include_bytes!`'s slice: where the rows and the
    /// hash table are, and each stencil when it is first asked for
    /// ([`Library::stencil`]).
    pub fn decode(bytes: &'static [u8]) -> Result<Library, String> {
        let mut c = Cursor { bytes, at: 0 };
        let config = c.str()?;
        let n = c.usize()?;
        let slots = c.usize()?;
        (slots.is_power_of_two() & (slots >= n))
            .then_some(())
            .ok_or("stencil library: a bad hash table")?;
        let rows = c.at;
        c.take(
            n.checked_mul(ROW * 4)
                .ok_or("stencil library: length overflow")?,
        )?;
        let table = c.at;
        c.take(slots.saturating_mul(4))?;
        let index = Index {
            bytes,
            n,
            rows,
            table,
            mask: slots.saturating_sub(1),
        };
        Ok(Library {
            config,
            known: Known::find(&index)?,
            index,
            stencils: (0..n).map(|_| std::sync::OnceLock::new()).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Builder {
        let s = Stencil {
            name: String::from("bin/add/i64/ff/f"),
            code: vec![1, 2, 3, 4, 5, 6, 7, 8],
            holes: vec![Hole {
                name: HoleName::of("JIT_A"),
                key: HoleName::of("JIT_A").code(),
                kind: HoleKind::Imm32,
                sites: vec![Site {
                    off: 0,
                    kind: SiteKind::Adrp,
                }],
                pairs: vec![(0, 4)],
                branches: vec![8],
                conds: vec![],
                lo12: vec![(4, 8)],
                movz: vec![12],
            }],
            consts: vec![9, 9, 9, 9, 9, 9, 9, 9],
            consts_align: 16,
            const_refs: vec![ConstRef {
                field: 2,
                insn_end: 6,
                at: 0,
            }],
            tail: Some(0),
            lo12_fits: Vec::new(),
            movz_holes: Vec::new(),
            folds: Vec::new(),
            seam: [0, 0],
            narrow: Some(Box::new(Stencil {
                name: String::from("bin/add/i64/ff/f+narrow"),
                code: vec![1, 2, 3, 4],
                tail: Some(0),
                ..Stencil::unspilled()
            })),
        };
        let mut lib = Builder::new(String::from("r3"));
        lib.push(s.name.clone(), s.clone());
        // The stencils every library has, after the one the tests read.
        for key in Known::KEYS {
            let mut known = s.clone();
            known.name = key.to_string();
            lib.push(known.name.clone(), known);
        }
        lib
    }

    fn read(lib: &Builder) -> Library {
        Library::decode(lib.encode().leak()).unwrap()
    }

    /// [`FOLD_PLAIN`] names the plain `+fold` slot, which is the one
    /// `Jit::elidable_at` asks for. An index into a constant array is the kind
    /// of thing that silently means something else after the array is reordered.
    #[test]
    fn the_plain_fold_slot_is_the_plain_fold_suffix() {
        assert_eq!(FOLD_SUFFIXES.get(FOLD_PLAIN), Some(&"+fold"));
        assert_eq!(FOLD_SUFFIXES.len(), FOLD_SUFFIXES_LEN);
    }

    /// A library whose stencil has no twin answers `None` in all three slots,
    /// and one that has them answers each in its own slot.
    #[test]
    fn fold_twins_are_resolved_into_their_own_slots() {
        let lib = read(&sample());
        assert_eq!(lib.at("bin/add/i64/ff/f").map(|(i, _)| i), Some(0));
        for k in 0..FOLD_SUFFIXES_LEN {
            assert!(lib.fold_twin(0, k).is_none(), "slot {k}");
        }

        let mut with_twins = sample();
        for suffix in FOLD_SUFFIXES {
            let mut twin = with_twins
                .stencils
                .first()
                .cloned()
                .expect("the sample stencil");
            twin.name = format!("bin/add/i64/ff/f{suffix}");
            with_twins.push(twin.name.clone(), twin);
        }
        let with_twins = read(&with_twins);
        for (k, suffix) in FOLD_SUFFIXES.iter().enumerate() {
            assert_eq!(
                with_twins.fold_twin(0, k).map(|s| s.name.as_str()),
                Some(format!("bin/add/i64/ff/f{suffix}").as_str())
            );
        }
        // A suffix is part of a name, so `+ifold`'s own `+fold` twin is
        // `+ifold+fold` — which the library has, because it was just added.
        // That is the one relation between two twins, and every other slot of
        // every other twin is empty.
        for (i, st) in with_twins.iter().enumerate().skip(1) {
            for (k, suffix) in FOLD_SUFFIXES.iter().enumerate() {
                let want = with_twins.get(&format!("{}{suffix}", st.name)).is_some();
                assert_eq!(with_twins.fold_twin(i, k).is_some(), want, "{i} {k}");
            }
        }
        // Past the end is `None` rather than a panic.
        assert!(with_twins.fold_twin(999, 0).is_none());
    }

    /// The two halves are compiled from this file, so the property that has to
    /// hold is that they are inverses — not that the bytes have any particular
    /// shape.
    #[test]
    fn a_library_survives_a_round_trip() {
        let back = read(&sample());
        assert_eq!(back.config, "r3");
        assert_eq!(back.len(), 1 + Known::KEYS.len());
        let s = back.get("bin/add/i64/ff/f").unwrap();
        assert_eq!(s.code, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(s.tail, Some(0));
        let h = s.holes.first().unwrap();
        assert_eq!(h.name, HoleName::of("JIT_A"));
        assert_eq!(h.kind, HoleKind::Imm32);
        assert_eq!(h.pairs, vec![(0, 4)]);
        assert_eq!(h.branches, vec![8]);
        assert_eq!(h.lo12, vec![(4, 8)]);
        assert_eq!(h.movz, vec![12]);
        // Reading it finds the holes a twin's fit is asked of.
        assert_eq!(
            s.lo12_fits,
            vec![Fit {
                key: h.key,
                align: 7,
                below: 8 * 4096,
                unscaled: 0,
            }]
        );
        assert_eq!(s.movz_holes, vec![0]);
        // The narrow twin is read with its stencil, code and all.
        let n = s.narrow.as_deref().unwrap();
        assert_eq!(n.name, "bin/add/i64/ff/f+narrow");
        assert_eq!(n.code, vec![1, 2, 3, 4]);
        assert_eq!(n.tail, Some(0));
        // The spilled constants travel with the stencil, because there is
        // nothing else that could supply them at emission time.
        assert_eq!(s.consts, vec![9, 9, 9, 9, 9, 9, 9, 9]);
        assert_eq!(s.consts_align, 16);
        assert_eq!(s.const_refs.len(), 1);
        assert_eq!(
            s.const_refs.first().map(|c| (c.field, c.insn_end, c.at)),
            Some((2, 6, 0))
        );
        // The relocation records are the build script's working notes and are
        // deliberately not carried.
        assert!(h.sites.is_empty());
    }

    /// A library without a stencil the emitter writes unasked is refused, by
    /// the build and by the decode, and one with them all answers each key's
    /// own index.
    #[test]
    fn a_library_has_every_known_stencil() {
        let lib = sample();
        assert_eq!(lib.missing_known(), None);
        let back = read(&lib);
        let k = back.known;
        let found: [usize; Known::KEYS.len()] = [
            k.br_f,
            k.br_r0,
            k.br_r1,
            k.br_r2,
            k.eq_u64_fi,
            k.lt_u64_ff,
            k.lt_u64_fi,
            k.inc_lt,
            k.tag_eq8,
            k.tag_eq32,
            k.tag_eq,
            k.ld_eq,
            k.ld_eq8,
            k.eq_r2,
        ];
        for (key, at) in Known::KEYS.iter().zip(found) {
            assert_eq!(back.at(key).map(|(i, _)| i), Some(at), "{key}");
        }

        let mut short = Builder::new(String::from("r3"));
        for key in Known::KEYS.iter().filter(|k| **k != "incbr/lt") {
            let mut s = Stencil::unspilled();
            s.name = key.to_string();
            short.push(s.name.clone(), s);
        }
        assert_eq!(short.missing_known(), Some("incbr/lt"));
        let refused = Library::decode(short.encode().leak()).err();
        assert_eq!(
            refused.as_deref(),
            Some("the library has no `incbr/lt` stencil")
        );
    }

    /// Bytes that end before the table does are refused, never read past.
    #[test]
    fn truncated_bytes_are_refused() {
        assert!(Library::decode(b"not a library at all").is_err());
        assert!(Library::decode(&[]).is_err());
    }

    /// Cache keys are computed from these bytes, so two encodes of one library
    /// must not differ — and the index is a `HashMap`, whose iteration order
    /// does not repeat between runs.
    #[test]
    fn encoding_is_deterministic() {
        let lib = sample();
        assert_eq!(lib.encode(), lib.encode());
        assert_eq!(sample().encode(), sample().encode());
    }
}
