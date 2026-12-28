//! The buffer one codegen unit's code and constants are copied into, and the
//! relocations that leave it.
//!
//! The prototype this backend grew out of wrote into an `mmap`ed,
//! `PROT_EXEC`able region and patched absolute addresses into it, because it
//! executed what it emitted in its own process. A backend does not: it hands
//! object files to the system linker like the other two do, so the same emitter
//! writes into a plain `Vec<u8>` whose addresses are **section offsets** and
//! records what it could not resolve as a relocation.
//!
//! Nothing about the copy-and-patch emitter had to change for that, and the
//! reason is worth stating because it is the property that made this backend
//! possible at all: **every stencil is position-independent**. A stencil's bytes
//! are whatever clang emitted for a leaf C function; the only addresses in them
//! are the holes, and a hole is either a literal, a pc-relative branch, or a
//! pc-relative load of the constant pool. Emitting at a virtual base of zero and
//! letting the linker choose the real one is therefore the *same* patching, and
//! the two addresses a hole cannot know — a symbol in another object and the
//! runtime's — are exactly the two the relocation format exists for.
//!
//! # Code and pool in two sections
//!
//! [`HoleKind::Imm64`](super::library::HoleKind) is an `adrp`/`ldr` pair aimed
//! at a constant-pool slot, and a pool slot may hold an **address** — a
//! function's, or a string literal's bytes. An eight-byte absolute address is
//! what a relocation is for, and `ld` refuses one inside a code section outright
//! ("Absolute addressing not allowed in arm64 code"), so the pool is its own
//! `__DATA_CONST,__const` and not a tail on `__text`.
//!
//! That in turn means the `adrp`/`ldr` pair crosses a section boundary, whose
//! distance is the linker's choice — so the pair is not patched at all. It is
//! left exactly as clang emitted it, with both immediate fields zero, and given
//! an `ARM64_RELOC_PAGE21`/`ARM64_RELOC_PAGEOFF12` pair naming the pool slot.
//! Which is what clang's own GOT form was before the prototype retargeted it:
//! the port comes back to the relocation it started from once there is a linker
//! to honour it.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "a padding count, a pool slot's end, and one x86-64 addend. The \
              first is `len % to` against an alignment this emitter passes as \
              a literal 4, never zero; the second is one slot's eight bytes \
              past an offset the pool itself handed out. The third is a pool \
              offset less the distance from a relocation field to its \
              instruction's end, and both are positions inside a buffer that \
              is already in memory"
)]

use crate::compiler::semantics::types::FuncIdx;
use crate::hash::Map as HashMap;

use buri_kernel::region_math::{
    align_up_pow2, decode_handle_offset, encode_pool_handle, encode_zero_handle, rebase_offset,
    POOL_TAG, ZERO_TAG,
};

use super::object::RelKind;

/// log2 of the code section's alignment. Instructions are four bytes and
/// nothing here asks for more.
pub const CODE_ALIGN: u32 = 2;

/// log2 of the constant pool's. Eight, because the `ldr` a pool reference
/// becomes scales its twelve-bit offset by eight and every slot is a word.
pub const POOL_ALIGN: u32 = 3;

/// The same, for x86-64: sixteen bytes.
///
/// The pool there also holds the read-only constants clang spilled
/// (`library::ConstRef`), and an SSE constant is read by an instruction that
/// **faults** on a misaligned address rather than running slower. Sixteen is
/// the widest any of them asks for, and `x86.rs` refuses a section that asks
/// for more rather than silently under-aligning it.
pub const POOL_ALIGN_X86_64: u32 = 4;

/// Where a relocation's value comes from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Target {
    /// A function of this program, by `FuncIdx`: a relocation against its
    /// symbol, which the object spells once however many calls name it.
    Func(FuncIdx),
    /// A symbol outside this program: the runtime archive's, or the C
    /// library's. Borrowed when the name is the stencil library's or a
    /// literal, which is every import a stencil body makes.
    Symbol(std::borrow::Cow<'static, str>),
    /// A byte offset within the constant pool — a string literal's bytes. The
    /// linker still has to see it, because the pool's base is its choice.
    Here(u64),
    /// The constant pool itself, at offset zero.
    Pool,
    /// The unit's zero-filled blocks, at offset zero: one per list of
    /// constant numbers, which its first use copies in from the pool
    /// (`Jit::constant_list`). Writable, because `incref` stores an
    /// `IMMORTAL` count back, and zero-filled, so they cost the file nothing.
    Zero,
}

/// What the linker is asked to do at one place in the section.
#[derive(Clone, Debug)]
pub struct Reloc {
    /// Byte offset within the section.
    pub at: u64,
    pub kind: RelKind,
    pub target: Target,
    /// Added to the target's address before the field is formed.
    pub addend: i64,
}

/// One part of one unit's emitted bytes.
///
/// `base` is zero and stays zero: the emitter's "addresses" are offsets into
/// this section, and the linker supplies the rest. It is zero for *every* part
/// of a unit, not only the first — which is what lets a unit's functions be
/// emitted on several threads and the regions concatenated afterwards
/// ([`Emitted::append`]).
pub struct Region {
    /// The instruction stream.
    pub bytes: Vec<u8>,
    /// The constant pool, laid out after the code by [`Region::finish`].
    pool: Vec<u8>,

    /// Deduplicates the pool: one slot per distinct 64-bit datum. A literal is
    /// pooled once per function in the prototype and once per *unit* here, and
    /// the constants a lowered program repeats are the small integers every
    /// loop bound is.
    pool_index: HashMap<u64, u64>,
    /// Relocations against the code stream.
    pub relocs: Vec<Reloc>,
    /// Relocations against the constant pool.
    pool_relocs: Vec<Reloc>,
    /// The bytes of zero-filled blocks so far ([`Target::Zero`]).
    zero: u64,
}

/// Writes `new` over the bytes at `at`: a patch to an instruction already
/// emitted.
///
/// Every place a patch names is inside what has been emitted. A shim's patch
/// is one its assembler minted over bytes it had just pushed, and nothing
/// shrinks a buffer. A stencil's patch is a hole site inside the stencil's
/// code, which `the_shipped_patch_sites_are_inside_their_stencils` checks for
/// every library this toolchain bakes.
///
/// One `copy_from_slice`: a byte loop here was an eighth of the time the
/// emitter spends copying and patching stencils.
pub fn overwrite(bytes: &mut [u8], at: u64, new: &[u8]) {
    let at = usize::try_from(at).unwrap_or(usize::MAX).min(bytes.len());
    let rest = bytes.get_mut(at..).unwrap_or_default();
    let n = rest.len().min(new.len());
    let (old, _) = rest.split_at_mut(n);
    old.copy_from_slice(new.split_at(n).0);
}

/// Whether a `u64` the emitter is carrying is a pool handle.
pub fn is_pool_handle(v: u64) -> bool {
    buri_kernel::region_math::is_pool_handle(v)
}

/// Whether a `u64` the emitter is carrying is a zero-filled block's handle.
pub fn is_zero_handle(v: u64) -> bool {
    buri_kernel::region_math::is_zero_handle(v)
}

impl Default for Region {
    fn default() -> Region {
        Region::new()
    }
}

impl Region {
    pub fn new() -> Region {
        Region {
            bytes: Vec::new(),
            pool: Vec::new(),
            pool_index: HashMap::default(),
            relocs: Vec::new(),
            pool_relocs: Vec::new(),
            zero: 0,
        }
    }

    /// The offset the next byte of code goes to, which is the address the
    /// emitter uses for everything inside the section.
    pub fn code_addr(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn put(&mut self, bytes: &[u8]) -> u64 {
        let at = self.code_addr();
        self.bytes.extend_from_slice(bytes);
        at
    }

    pub fn align_code(&mut self, to: usize) {
        let target = align_up_pow2(self.bytes.len(), to).unwrap_or(self.bytes.len());
        self.bytes.resize(target, 0);
    }

    /// A pool slot holding `v`, by pool offset.
    ///
    /// Eight-aligned, because the `ldr` a constant-pool hole becomes scales its
    /// 12-bit offset by eight: a misaligned slot is not slow, it is a different
    /// address.
    pub fn pool_u64(&mut self, v: u64) -> u64 {
        if let Some(at) = self.pool_index.get(&v) {
            return encode_pool_handle(*at).unwrap_or(POOL_TAG | *at);
        }
        let at = self.align_pool();
        self.pool.extend_from_slice(&v.to_le_bytes());
        self.pool_index.insert(v, at);
        encode_pool_handle(at).unwrap_or(POOL_TAG | at)
    }

    /// A pool slot whose contents the linker fills in.
    pub fn pool_target(&mut self, t: Target) -> u64 {
        // A `Here` arrives carrying the tag every pool handle has; what goes
        // into the relocation is the offset.
        let t = match t {
            Target::Here(off) => Target::Here(decode_handle_offset(off)),
            other => other,
        };
        let at = self.align_pool();
        self.pool.extend_from_slice(&0u64.to_le_bytes());
        // A pool word naming a byte of the pool carries the byte's offset as
        // the relocation's addend — the field, not the slot's bytes: ELF
        // `RELA` resolves to `S + r_addend` and ignores the section's
        // contents, while `object.rs` folds the field into the bytes where
        // Mach-O's `UNSIGNED` reads it.
        let (target, addend) = match t {
            Target::Here(off) => (Target::Pool, off as i64),
            other => (other, 0),
        };
        // Pushed as the slot is laid out, so the pool's relocations stay in
        // ascending order, which is the order `object.rs` writes them in.
        self.pool_relocs.push(Reloc {
            at,
            kind: RelKind::Abs64,
            target,
            addend,
        });
        encode_pool_handle(at).unwrap_or(POOL_TAG | at)
    }

    /// Read-only bytes in the pool at a stated alignment, by **pool offset**.
    ///
    /// Untagged, unlike [`Region::pool_bytes`]: the caller adds a datum's own
    /// offset within the run before naming it, and a tag in the middle of that
    /// sum would be an address rather than a handle.
    pub fn pool_const(&mut self, b: &[u8], align: u32) -> u64 {
        let a = (align as usize).max(8);
        let target = align_up_pow2(self.pool.len(), a).unwrap_or(self.pool.len());
        self.pool.resize(target, 0);
        let at = self.pool.len() as u64;
        self.pool.extend_from_slice(b);
        at
    }

    /// A zero-filled block of `bytes`, sixteen-aligned, by the handle that
    /// [`Region::pool_zero`] takes.
    pub fn zero_block(&mut self, bytes: u64) -> u64 {
        let at = self.zero.next_multiple_of(PART_ALIGN as u64);
        self.zero = at + bytes;
        encode_zero_handle(at).unwrap_or(ZERO_TAG | at)
    }

    /// A pool slot holding the address of the zero-filled block `handle`
    /// names.
    pub fn pool_zero(&mut self, handle: u64) -> u64 {
        let at = self.align_pool();
        self.pool.extend_from_slice(&0u64.to_le_bytes());
        self.pool_relocs.push(Reloc {
            at,
            kind: RelKind::Abs64,
            target: Target::Zero,
            addend: decode_handle_offset(handle) as i64,
        });
        encode_pool_handle(at).unwrap_or(POOL_TAG | at)
    }

    /// Bytes in the pool — a string literal's payload, an abort message.
    pub fn pool_bytes(&mut self, b: &[u8]) -> u64 {
        let at = self.align_pool();
        self.pool.extend_from_slice(b);
        encode_pool_handle(at).unwrap_or(POOL_TAG | at)
    }

    fn align_pool(&mut self) -> u64 {
        let target = align_up_pow2(self.pool.len(), 8).unwrap_or(self.pool.len());
        self.pool.resize(target, 0);
        target as u64
    }

    /// An `adrp`/`ldr` pair aimed at a pool slot, as the relocation pair the
    /// linker resolves. Neither instruction is rewritten: clang emitted them
    /// with zero immediates and the linker fills both fields.
    pub fn pool_ref(&mut self, adrp: u64, ldr: u64, slot: u64) {
        let addend = decode_handle_offset(slot) as i64;
        self.relocs.push(Reloc {
            at: adrp,
            kind: RelKind::Page21,
            target: Target::Pool,
            addend,
        });
        self.relocs.push(Reloc {
            at: ldr,
            kind: RelKind::LoadLo12,
            target: Target::Pool,
            addend,
        });
    }

    /// An x86-64 rip-relative reference to a pool slot: one `disp32` field and
    /// one relocation, where A64 needs an `adrp`/`ldr` pair and two.
    ///
    /// The processor measures the displacement from the **end of the
    /// instruction** and the psABI computes `S + A - P` from the start of the
    /// field, so the addend carries both the slot and the distance between
    /// those two places — which is per site, never a constant four.
    pub fn pool_ref_pc32(&mut self, field: u64, insn_end: u64, slot: u64) {
        let addend = decode_handle_offset(slot) as i64 - (insn_end as i64 - field as i64);
        self.relocs.push(Reloc {
            at: field,
            kind: RelKind::Pc32,
            target: Target::Pool,
            addend,
        });
    }

    pub fn reloc(&mut self, at: u64, kind: RelKind, target: Target) {
        self.relocs.push(Reloc {
            at,
            kind,
            target,
            addend: 0,
        });
    }

    /// [`Region::reloc`] with the addend a pc-relative x86-64 field needs.
    pub fn reloc_with(&mut self, at: u64, kind: RelKind, target: Target, addend: i64) {
        self.relocs.push(Reloc {
            at,
            kind,
            target,
            addend,
        });
    }

    /// The bytes at an offset, for a patcher that rewrites a whole instruction
    /// rather than a field of one.
    pub fn byte_at(&self, addr: u64, i: u64) -> u8 {
        self.bytes.get((addr + i) as usize).copied().unwrap_or(0)
    }

    pub fn set_bytes(&mut self, addr: u64, b: &[u8]) {
        overwrite(&mut self.bytes, addr, b);
    }

    pub fn word_at(&self, addr: u64) -> u32 {
        let o = addr as usize;
        self.bytes
            .get(o..o.saturating_add(4))
            .and_then(|b| <[u8; 4]>::try_from(b).ok())
            .map_or(0, u32::from_le_bytes)
    }

    pub fn set_word(&mut self, addr: u64, w: u32) {
        // Four bytes known at compile time are one store, where
        // [`overwrite`]'s length is a `memcpy` call.
        let o = addr as usize;
        match self.bytes.get_mut(o..o.saturating_add(4)) {
            Some(old) => old.copy_from_slice(&w.to_le_bytes()),
            None => overwrite(&mut self.bytes, addr, &w.to_le_bytes()),
        }
    }

    /// Takes back the last `n` bytes of code, which nothing refers to.
    pub fn unput(&mut self, n: usize) {
        self.bytes.truncate(self.bytes.len().saturating_sub(n));
    }

    /// Drops the code from `code` on and the code relocations from `relocs`
    /// on, so the code can be laid out again. What the pool took stays, and
    /// is found again by what asks for it.
    pub fn truncate(&mut self, code: u64, relocs: usize) {
        self.bytes.truncate(code as usize);
        self.relocs.truncate(relocs);
    }

    /// A body emitted into a region of its own, laid out here: its code at the
    /// next four-aligned offset and its pool at the next [`PART_ALIGN`]-aligned
    /// one, with every offset it carries moved as [`Emitted::append`] moves a
    /// part's. Answers where its code starts.
    pub fn splice(&mut self, body: &Emitted) -> u64 {
        self.align_code(4);
        let pool_target = align_up_pow2(self.pool.len(), PART_ALIGN).unwrap_or(self.pool.len());
        self.pool.resize(pool_target, 0);
        let code_base = self.code_addr();
        let bases = (
            self.pool.len() as u64,
            self.zero.next_multiple_of(PART_ALIGN as u64),
        );
        self.bytes.extend_from_slice(&body.code);
        self.pool.extend_from_slice(&body.pool);
        self.zero = bases.1 + body.zero;
        let code_total = self.bytes.len();
        let pool_total = self.pool.len();
        for r in &body.code_relocs {
            self.relocs.push(r.moved(code_base, code_total, bases));
        }
        for r in &body.pool_relocs {
            self.pool_relocs.push(r.moved(bases.0, pool_total, bases));
        }
        code_base
    }

    /// The two sections and the relocations each still needs.
    pub fn finish(self) -> Emitted {
        Emitted {
            code: self.bytes,
            code_relocs: self.relocs,
            pool: self.pool,
            pool_relocs: self.pool_relocs,
            zero: self.zero,
        }
    }
}

/// What one part's emission comes to.
#[derive(Default)]
pub struct Emitted {
    pub code: Vec<u8>,
    pub code_relocs: Vec<Reloc>,
    pub pool: Vec<u8>,
    pub pool_relocs: Vec<Reloc>,
    /// The bytes of zero-filled blocks ([`Target::Zero`]).
    pub zero: u64,
}

/// The alignment a part may be moved to when it is appended to another.
///
/// Sixteen, on both machines and whatever the section itself asks for. A part's
/// own offsets are relative to its base, so a base that is not a multiple of
/// everything inside it is a misaligned constant: [`Region::pool_const`] aligns
/// a datum to `max(align, 8)` and `x86.rs` refuses a stencil asking for more
/// than [`POOL_ALIGN_X86_64`], so sixteen covers every alignment a part can
/// contain. The code side needs four ([`CODE_ALIGN`], and `align_code(4)` at
/// every function) and is given sixteen for the same reason: one number, and no
/// arm of it to get wrong.
const PART_ALIGN: usize = 16;

impl Emitted {
    /// Room for the parts about to be appended, so that a thirty-megabyte unit
    /// is not grown one doubling at a time.
    pub fn reserve_for<'p, P: IntoIterator<Item = &'p Emitted>>(&mut self, parts: P) {
        let (mut code, mut pool, mut code_relocs, mut pool_relocs) = (0, 0, 0, 0);
        for p in parts {
            code += p.code.len() + PART_ALIGN;
            pool += p.pool.len() + PART_ALIGN;
            code_relocs += p.code_relocs.len();
            pool_relocs += p.pool_relocs.len();
        }
        self.code.reserve(code);
        self.pool.reserve(pool);
        self.code_relocs.reserve(code_relocs);
        self.pool_relocs.reserve(pool_relocs);
    }

    /// Append a part of the same unit, rebasing everything it carries, and
    /// answer the code offset it landed at.
    ///
    /// **This is what makes a unit's functions divisible.** A part is emitted
    /// into a region whose base is zero, so every offset in it — a function's
    /// entry, a relocation's site, a pool slot named as an addend — is relative
    /// to that zero, and moving the part is adding one number to each of them.
    /// None of the *bytes* are rewritten, because no address is ever baked into
    /// this backend's code: a call is a relocation (`Jit::call_reloc`), a pool
    /// reference is a relocation pair ([`Region::pool_ref`]), and a
    /// function-local branch was already resolved inside the part, where the
    /// distance is the same whatever the base is.
    ///
    /// The two bases move independently — the code and the pool are two
    /// sections — so a `Target::Pool` addend takes the pool's and every
    /// relocation site takes its own section's.
    pub fn append(&mut self, other: Emitted) -> u64 {
        let code_target = align_up_pow2(self.code.len(), PART_ALIGN).unwrap_or(self.code.len());
        self.code.resize(code_target, 0);
        let pool_target = align_up_pow2(self.pool.len(), PART_ALIGN).unwrap_or(self.pool.len());
        self.pool.resize(pool_target, 0);
        let code_base = self.code.len() as u64;
        let bases = (
            self.pool.len() as u64,
            self.zero.next_multiple_of(PART_ALIGN as u64),
        );
        self.code.extend_from_slice(&other.code);
        self.pool.extend_from_slice(&other.pool);
        self.zero = bases.1 + other.zero;
        let code_total = self.code.len();
        let pool_total = self.pool.len();
        for mut r in other.code_relocs {
            r.rebase(code_base, code_total, bases);
            self.code_relocs.push(r);
        }
        for mut r in other.pool_relocs {
            r.rebase(bases.0, pool_total, bases);
            self.pool_relocs.push(r);
        }
        code_base
    }
}

impl Reloc {
    /// Moved to a section `base` bytes further on, beside a pool and
    /// zero-filled blocks `pool_base` and `zero_base` bytes further on.
    fn rebase(&mut self, base: u64, total_len: usize, (pool_base, zero_base): (u64, u64)) {
        self.at = rebase_offset(self.at as usize, base as usize, total_len)
            .unwrap_or(self.at.wrapping_add(base) as usize) as u64;
        match &mut self.target {
            // A pool offset, whether it is spelled as this relocation's
            // addend or as the `Here` a pool word holds.
            Target::Pool => self.addend += pool_base as i64,
            Target::Here(off) => *off += pool_base,
            Target::Zero => self.addend += zero_base as i64,
            Target::Func(_) | Target::Symbol(_) => {}
        }
    }

    /// [`Reloc::rebase`], of a copy.
    fn moved(&self, base: u64, total_len: usize, bases: (u64, u64)) -> Reloc {
        let mut r = self.clone();
        r.rebase(base, total_len, bases);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::super::runtime;
    use super::*;

    #[test]
    fn a_patch_rewrites_only_bytes_already_emitted() {
        let mut r = Region::new();
        r.put(&[1, 2, 3, 4, 5, 6]);
        r.set_word(1, 0xaabb_ccdd);
        assert_eq!(r.word_at(1), 0xaabb_ccdd);
        // Past the end, a word is cut short, and nothing grows.
        r.set_word(4, 0x1122_3344);
        r.set_bytes(5, &[9, 9]);
        assert_eq!(r.bytes, [1, 0xdd, 0xcc, 0xbb, 0x44, 9]);
        assert_eq!(r.word_at(4), 0);
        r.set_word(64, 7);
        assert_eq!(r.bytes.len(), 6);
    }

    #[test]
    fn one_datum_is_pooled_once() {
        let mut r = Region::new();
        let a = r.pool_u64(7);
        let b = r.pool_u64(7);
        let c = r.pool_u64(8);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    /// The pool is its own section, and the bytes of a literal are at the
    /// offset the handle named.
    #[test]
    fn the_pool_is_its_own_section() {
        let mut r = Region::new();
        r.put(&[0xaa; 6]);
        let s = r.pool_bytes(b"hi");
        let out = r.finish();
        assert!(out.pool_relocs.is_empty());
        assert_eq!(out.code.len(), 6);
        assert_eq!(out.pool.get(0..2), Some(&b"hi"[..]));
        assert_eq!(s & !(1 << 40), 0);
    }

    /// A part appended to another keeps its bytes and moves its offsets: the
    /// code by the code base, every pool offset by the pool base, and a
    /// relocation naming a symbol not at all.
    ///
    /// The two bases are different numbers here on purpose — the code and the
    /// pool are two sections and a part's code is not the same size as its
    /// pool — so a rebase that used one for both would fail this.
    #[test]
    fn a_part_moves_its_offsets_and_not_its_bytes() {
        let mut first = Region::new();
        first.put(&[0x11; 20]);
        first.pool_bytes(b"first pool");
        let first = first.finish();

        let mut second = Region::new();
        let at = second.put(&[0x22; 8]);
        let slot = second.pool_u64(0xdead_beef);
        second.pool_ref(at, at + 4, slot);
        let here = second.pool_bytes(b"xy");
        second.pool_target(Target::Here(here & !(1 << 40)));
        second.reloc(at, RelKind::Branch26, Target::Symbol(runtime::FLUSH.into()));
        let second = second.finish();
        let (code_relocs, pool_relocs) = (second.code_relocs.clone(), second.pool_relocs.clone());
        let (second_code, second_pool) = (second.code.clone(), second.pool.clone());

        let mut whole = first;
        let base = whole.append(second);
        // The base is where the second part's code went, and its bytes are
        // there unchanged.
        assert_eq!(base, 32, "20 bytes of code, padded to the part alignment");
        assert_eq!(whole.code.get(base as usize..), Some(&second_code[..]));
        let pool_base = 16u64; // "first pool" is ten bytes, padded to sixteen.
        assert_eq!(whole.pool.get(pool_base as usize..), Some(&second_pool[..]));

        // Every relocation of the appended part, moved: its site by its own
        // section's base, and a pool addend by the pool's.
        for (before, after) in code_relocs.iter().zip(whole.code_relocs.iter()) {
            assert_eq!(after.at, before.at + base);
            match before.target {
                Target::Pool => assert_eq!(after.addend, before.addend + pool_base as i64),
                _ => assert_eq!(after.addend, before.addend),
            }
        }
        // The first part had none of its own, so the pool relocations here are
        // all the second's.
        for (before, after) in pool_relocs.iter().zip(whole.pool_relocs.iter()) {
            assert_eq!(after.at, before.at + pool_base);
            match before.target {
                Target::Pool => assert_eq!(after.addend, before.addend + pool_base as i64),
                _ => assert_eq!(after.addend, before.addend),
            }
        }
        // And a symbol is a symbol wherever the part landed.
        assert!(whole
            .code_relocs
            .iter()
            .any(|r| r.target == Target::Symbol(runtime::FLUSH.into())));
    }

    /// A pool word that names a symbol becomes a relocation and stays zero in
    /// the bytes; one that names this section carries the offset as the
    /// relocation's addend, and its bytes also stay zero.
    #[test]
    fn pool_targets_become_relocations() {
        let mut r = Region::new();
        r.put(&[0; 8]);
        r.pool_bytes(b"leading bytes");
        let here = r.pool_bytes(b"abcd");
        r.pool_target(Target::Symbol(runtime::FLUSH.into()));
        r.pool_target(Target::Here(here & !(1 << 40)));
        let out = r.finish();
        assert_eq!(out.pool_relocs.len(), 2);
        assert_eq!(
            out.pool_relocs.first().map(|x| x.kind),
            Some(RelKind::Abs64)
        );
        assert_eq!(out.pool_relocs.first().map(|x| x.addend), Some(0));
        assert_ne!(here & !(1 << 40), 0);
        assert_eq!(
            out.pool_relocs.get(1).map(|x| x.addend),
            Some((here & !(1 << 40)) as i64)
        );
        let slot = out.pool_relocs.get(1).map(|x| x.at).unwrap_or(0) as usize;
        let w = out.pool.get(slot..slot + 8).map(|b| {
            let mut a = [0u8; 8];
            a.copy_from_slice(b);
            u64::from_le_bytes(a)
        });
        assert_eq!(w, Some(0));
    }
}
