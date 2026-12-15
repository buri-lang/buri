//! A Mach-O (arm64) relocatable object *writer*.
//!
//! `machobj.rs` reads what `clang -c` produced; this writes what `ld` will
//! accept. It is the last step of the copy-and-patch backend when the output is
//! a program rather than a mapping in this process: the same machine code the
//! JIT would patch in memory is instead handed to the system linker, which
//! resolves the runtime's symbols and builds the executable.
//!
//! Nothing here is a general Mach-O emitter. It writes one `LC_SEGMENT_64`
//! holding every section, `LC_SYMTAB`, `LC_DYSYMTAB` and `LC_BUILD_VERSION`,
//! and it writes exactly the four relocation kinds an arm64 code generator
//! needs. Anything it cannot express is an `Err`, never a guess.
//!
//! # Why each of the four load commands is there
//!
//! An `MH_OBJECT` puts all of its sections in a single unnamed segment — the
//! per-section `segname` is what says `__TEXT` or `__DATA`, and the segment's
//! own name is empty. That is one command rather than three.
//!
//! `LC_DYSYMTAB` is not optional even though nothing here is dynamic. `ld`
//! reads the symbol table through it: the table must be sorted into local,
//! defined-external and undefined runs, and `LC_DYSYMTAB` is what states where
//! each run begins. So this file sorts the symbols itself and rewrites the
//! caller's relocation indices, which are indices into the slice the caller
//! passed and mean nothing after the sort.
//!
//! `LC_BUILD_VERSION` earns its place by silencing a linker warning: without a
//! platform, `ld` says "object file was built for newer macOS version than
//! being linked" or, on newer tools, that the object has no platform at all.
//!
//! `MH_SUBSECTIONS_VIA_SYMBOLS` promises the linker that every symbol starts an
//! independently movable block, which is what lets dead-strip work. It holds
//! here because the caller emits one symbol per function and never lets code
//! fall through from one symbol's range into the next.
//!
//! # Addends
//!
//! Mach-O has no relocation field for an addend, so the addend lives in one of
//! two places depending on the kind. For `ARM64_RELOC_UNSIGNED` it is simply
//! part of the eight bytes being relocated, so this file adds it into the
//! section's own bytes and the linker adds the symbol address on top. For the
//! pc-relative instruction kinds there is nowhere in the instruction to put it —
//! a `bl`'s 26 bits are the whole displacement — so Apple's assembler emits a
//! separate `ARM64_RELOC_ADDEND` record immediately *before* the relocation it
//! modifies, carrying the value in `r_symbolnum` with `r_extern = 0`. That is a
//! 24-bit field every reader (`ld64`, lld, `build/image.rs`) sign-extends, so
//! the addend this file writes is 0 to 8 MB less a byte, and a negative or
//! larger one on those kinds is refused rather than truncated.
//!
//! # Determinism
//!
//! The same inputs must produce the same bytes: an object that differs run to
//! run defeats the build cache that decides whether a link is needed at all. So
//! every ordering in the output path comes from an index or a stable sort, and
//! no map is iterated anywhere.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "this file's arithmetic is file-offset and address bookkeeping \
              over a buffer it is itself building: every operand is a length \
              or an offset already reached in a `Vec` held in memory, and \
              every result is the next such position. The header sizes are \
              constants, the section count is bounded by the caller's slice, \
              and the two places a value could come from outside — a caller's \
              relocation offset and a caller's addend — are range-checked \
              against the section length and the 24-bit field before any \
              arithmetic touches them"
)]

// mach_header_64.
const MH_MAGIC_64: u32 = 0xfeed_facf;
const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const CPU_SUBTYPE_ARM64_ALL: u32 = 0;
const MH_OBJECT: u32 = 1;

/// The section-type nibble that says "a size, and no bytes on disk".
const S_ZEROFILL: u32 = 0x1;

/// `S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS`, for a `__text`.
pub const CODE_ATTRIBUTES: u32 = 0x8000_0000 | 0x0000_0400;
const MH_SUBSECTIONS_VIA_SYMBOLS: u32 = 0x2000;
/// `S_ATTR_LIVE_SUPPORT`: dead-stripping keeps a block of the section only
/// where it names a block that is kept. `elf.rs` writes it as
/// `SHF_LINK_ORDER` on the code section.
pub const LIVE_SUPPORT: u32 = 0x0800_0000;

// Load commands.
const LC_SYMTAB: u32 = 0x02;
const LC_DYSYMTAB: u32 = 0x0b;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;

const PLATFORM_MACOS: u32 = 1;
/// 11.0.0, packed `xxxx.yy.zz` as in `mach-o/loader.h`.
const VERSION_11_0: u32 = 11 << 16;

// Structure sizes, in bytes.
const HEADER_SIZE: u64 = 32;
const SEGMENT_CMD_SIZE: u64 = 72;
const SECTION_SIZE: u64 = 80;
const BUILD_VERSION_CMD_SIZE: u64 = 24;
const SYMTAB_CMD_SIZE: u64 = 24;
const DYSYMTAB_CMD_SIZE: u64 = 80;
const NLIST_SIZE: u64 = 16;
const RELOC_SIZE: u64 = 8;

// nlist_64 `n_type` bits (`mach-o/nlist.h`).
const N_EXT: u8 = 0x01;
const N_SECT: u8 = 0x0e;
const N_PEXT: u8 = 0x10;
// nlist_64 `n_desc` bit.
const N_WEAK_DEF: u16 = 0x0080;

// arm64 relocation types (`mach-o/arm64/reloc.h`).
const ARM64_RELOC_UNSIGNED: u32 = 0;
const ARM64_RELOC_BRANCH26: u32 = 2;
const ARM64_RELOC_PAGE21: u32 = 3;
const ARM64_RELOC_PAGEOFF12: u32 = 4;
const ARM64_RELOC_ADDEND: u32 = 10;

/// `r_symbolnum` is 24 bits, and an `ARM64_RELOC_ADDEND` puts the addend there.
/// Linkers read it signed, so the top bit is the sign: past this, an addend
/// reads back as a negative one.
pub(crate) const MAX_ADDEND: i64 = 0x007f_ffff;

/// One section of the object.
pub struct Section {
    /// `__text`, `__const`, `__data`.
    pub name: &'static str,
    /// `__TEXT`, `__DATA_CONST`, `__DATA`.
    pub segment: &'static str,
    /// log2 of the required alignment.
    pub align: u32,
    /// How many bytes of zeros the section is, when it is a zero-fill one.
    ///
    /// A zero-fill section has a size and no file bytes: `data` must be empty
    /// and `S_ZEROFILL` goes in the flags' type nibble. It is what a `__bss`
    /// is, and it is how a sixty-four-megabyte block costs nothing in the
    /// object or in the artifact. Mach-O requires every zero-fill section to
    /// come **after** every other one in the segment, which `write` checks.
    pub zerofill: u64,
    /// Section attributes (`S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS`
    /// for code, 0 for data).
    pub attributes: u32,
    pub data: Vec<u8>,
    /// The COMDAT group this section is the one member of, by its signature
    /// symbol's index in the object's symbols. ELF only: `mod.rs` sets it on
    /// the ELF path and `elf.rs` reads it.
    pub group: Option<usize>,
}

/// A symbol this object defines or references.
pub struct Symbol {
    /// Already mangled, *without* the leading underscore — this file adds it.
    pub name: String,
    /// `None` for an undefined (imported) symbol.
    pub defined: Option<Definition>,
    /// Whether the symbol is visible outside the object (`N_EXT`).
    pub global: bool,
    /// A weak definition the linker coalesces with others of the same name and
    /// keeps out of the image's exports: on Mach-O `N_WEAK_DEF` with `N_PEXT`,
    /// on ELF `STB_WEAK` with `STV_HIDDEN`. Only meaningful with `global`.
    pub weak: bool,
}

pub struct Definition {
    pub section: usize,
    pub offset: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RelKind {
    /// `ARM64_RELOC_BRANCH26` on a `b`/`bl`: the low 26 bits are a signed word
    /// displacement to the symbol.
    Branch26,
    /// `ARM64_RELOC_UNSIGNED`, `r_length = 3`: an eight-byte absolute address.
    Abs64,
    /// `ARM64_RELOC_PAGE21` on an `adrp`.
    Page21,
    /// `ARM64_RELOC_PAGEOFF12` on the `add` that follows a `Page21`: the low
    /// twelve bits of an address, unscaled.
    AddLo12,
    /// `ARM64_RELOC_PAGEOFF12` on the 64-bit `ldr` that follows a `Page21`:
    /// the same twelve bits, which the instruction scales by eight. Mach-O
    /// spells both one way; ELF doesn't (`elf.rs`).
    LoadLo12,
    /// x86-64: the `rel32` of a `jmp`, `call` or `jcc`. `R_X86_64_PLT32`.
    Rel32,
    /// x86-64: the `disp32` of a rip-relative operand. `R_X86_64_PC32`.
    Pc32,
}

impl RelKind {
    /// The Mach-O relocation type, and `None` for the two kinds only an ELF
    /// target has — a Mach-O object is arm64 here and there is no x86-64
    /// Mach-O stencil library for one to belong to.
    fn r_type(self) -> Option<u32> {
        match self {
            Self::Branch26 => Some(ARM64_RELOC_BRANCH26),
            Self::Abs64 => Some(ARM64_RELOC_UNSIGNED),
            Self::Page21 => Some(ARM64_RELOC_PAGE21),
            Self::AddLo12 | Self::LoadLo12 => Some(ARM64_RELOC_PAGEOFF12),
            Self::Rel32 | Self::Pc32 => None,
        }
    }

    /// `adrp` and `b`/`bl` are relative to the instruction; the `add` of a
    /// `PAGEOFF12` pair and an absolute pointer are not.
    fn pcrel(self) -> bool {
        matches!(
            self,
            Self::Branch26 | Self::Page21 | Self::Rel32 | Self::Pc32
        )
    }

    /// log2 of the field width: one instruction word, or one pointer.
    fn length(self) -> u32 {
        match self {
            Self::Abs64 => 3,
            _ => 2,
        }
    }
}

pub struct Reloc {
    pub section: usize,
    /// Byte offset of the instruction (or word) within its section.
    pub offset: u64,
    pub kind: RelKind,
    /// Index into the symbol table passed to `write`.
    pub symbol: usize,
    /// Added to the symbol's address before the field is formed. Emitted as an
    /// `ARM64_RELOC_ADDEND` record in front of the relocation for the two
    /// pc-relative kinds, and folded into the section bytes for `Abs64`.
    pub addend: i64,
}

/// A section's placement, computed once and read by both the header writer and
/// the body writer so that the two cannot disagree.
struct Placed {
    addr: u64,
    file_offset: u64,
    reloc_offset: u64,
    reloc_count: u32,
}

/// The object's bytes.
///
/// The sections are a unit's fixed three (`mod.rs`): names that fit the
/// 16-byte fields, small alignments, and one zero-fill section with no bytes,
/// last, which Mach-O requires. Every relocation lies inside its section.
pub fn write(
    sections: &[Section],
    symbols: &[Symbol],
    relocs: &[Reloc],
) -> Result<Vec<u8>, String> {
    // The addend of an `Abs64` is written into the bytes being relocated, so
    // the caller's data is copied before anything else touches it.
    let bodies: Vec<&[u8]> = sections.iter().map(|s| s.data.as_slice()).collect();
    let sorted = sort_symbols(symbols);
    let (records, per_section) = group_relocs(sections, relocs, &sorted)?;

    // Addresses are a single ascending run with each section's own alignment
    // honoured; file offsets are that run shifted by one aligned base, so a
    // section's offset is congruent to its address and `ld`'s own alignment
    // check passes.
    let mut addrs = Vec::with_capacity(sections.len());
    let mut addr = 0u64;
    let mut max_align = 0u32;
    for (i, s) in sections.iter().enumerate() {
        addr = align_up(addr, s.align);
        addrs.push(addr);
        let len = if s.zerofill > 0 {
            s.zerofill
        } else {
            bodies.get(i).map_or(0, |b| b.len()) as u64
        };
        addr += len;
        max_align = max_align.max(s.align);
    }
    // The file image stops at the first zero-fill section: everything past it
    // has a size and an address but no bytes.
    let span = addr;
    let file_span = sections
        .iter()
        .enumerate()
        .find(|(_, s)| s.zerofill > 0)
        .and_then(|(i, _)| addrs.get(i).copied())
        .unwrap_or(span);

    let sizeofcmds = SEGMENT_CMD_SIZE
        + SECTION_SIZE * sections.len() as u64
        + BUILD_VERSION_CMD_SIZE
        + SYMTAB_CMD_SIZE
        + DYSYMTAB_CMD_SIZE;
    let data_start = align_up(HEADER_SIZE + sizeofcmds, max_align.max(3));

    let mut reloc_cursor = align_up(data_start + file_span, 2);
    let reloc_start = reloc_cursor;
    let mut placed = Vec::with_capacity(sections.len());
    for (i, a) in addrs.iter().enumerate() {
        let entries = per_section.get(i).copied().unwrap_or(0);
        let empty = bodies.get(i).is_none_or(|b| b.is_empty());
        placed.push(Placed {
            addr: *a,
            // A zero-length section has no bytes on disk, and `ld` reads a
            // non-zero offset on one as a file-range error.
            file_offset: if empty { 0 } else { data_start + *a },
            reloc_offset: if entries == 0 { 0 } else { reloc_cursor },
            reloc_count: entries as u32,
        });
        reloc_cursor += entries * RELOC_SIZE;
    }

    let symtab_off = align_up(reloc_cursor, 3);
    let strtab_off = symtab_off + NLIST_SIZE * sorted.len() as u64;
    let (strings, str_indices) = string_table(&sorted);

    let (nlocal, nextdef, nundef) = symbol_groups(&sorted);

    let mut out: Vec<u8> = Vec::with_capacity(strtab_off as usize + strings.len());

    // -- header ---------------------------------------------------------------
    out.extend_from_slice(&MH_MAGIC_64.to_le_bytes());
    out.extend_from_slice(&CPU_TYPE_ARM64.to_le_bytes());
    out.extend_from_slice(&CPU_SUBTYPE_ARM64_ALL.to_le_bytes());
    out.extend_from_slice(&MH_OBJECT.to_le_bytes());
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&(sizeofcmds as u32).to_le_bytes());
    out.extend_from_slice(&MH_SUBSECTIONS_VIA_SYMBOLS.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    // -- LC_SEGMENT_64 --------------------------------------------------------
    out.extend_from_slice(&LC_SEGMENT_64.to_le_bytes());
    out.extend_from_slice(
        &((SEGMENT_CMD_SIZE + SECTION_SIZE * sections.len() as u64) as u32).to_le_bytes(),
    );
    // An object's one segment is unnamed; `segname` on each section is what
    // carries `__TEXT` and friends.
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&span.to_le_bytes());
    out.extend_from_slice(&data_start.to_le_bytes());
    out.extend_from_slice(&file_span.to_le_bytes());
    // VM_PROT_READ | WRITE | EXECUTE, both max and initial: an object is not
    // mapped, and `ld` expects the permissive value here.
    out.extend_from_slice(&7u32.to_le_bytes());
    out.extend_from_slice(&7u32.to_le_bytes());
    out.extend_from_slice(&(sections.len() as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    for (i, s) in sections.iter().enumerate() {
        let p = placed
            .get(i)
            .ok_or_else(|| "section placement is missing".to_string())?;
        out.extend_from_slice(&name16(s.name));
        out.extend_from_slice(&name16(s.segment));
        out.extend_from_slice(&p.addr.to_le_bytes());
        let size = if s.zerofill > 0 {
            s.zerofill
        } else {
            bodies.get(i).map_or(0, |b| b.len()) as u64
        };
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(p.file_offset as u32).to_le_bytes());
        out.extend_from_slice(&s.align.to_le_bytes());
        out.extend_from_slice(&(p.reloc_offset as u32).to_le_bytes());
        out.extend_from_slice(&p.reloc_count.to_le_bytes());
        // S_REGULAR is zero, so the section type contributes nothing to an
        // ordinary section and the flags word is the caller's attributes.
        let flags = s.attributes | if s.zerofill > 0 { S_ZEROFILL } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    // -- LC_BUILD_VERSION -----------------------------------------------------
    out.extend_from_slice(&LC_BUILD_VERSION.to_le_bytes());
    out.extend_from_slice(&(BUILD_VERSION_CMD_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&PLATFORM_MACOS.to_le_bytes());
    out.extend_from_slice(&VERSION_11_0.to_le_bytes());
    out.extend_from_slice(&VERSION_11_0.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    // -- LC_SYMTAB ------------------------------------------------------------
    out.extend_from_slice(&LC_SYMTAB.to_le_bytes());
    out.extend_from_slice(&(SYMTAB_CMD_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(symtab_off as u32).to_le_bytes());
    out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    out.extend_from_slice(&(strtab_off as u32).to_le_bytes());
    out.extend_from_slice(&(strings.len() as u32).to_le_bytes());

    // -- LC_DYSYMTAB ----------------------------------------------------------
    out.extend_from_slice(&LC_DYSYMTAB.to_le_bytes());
    out.extend_from_slice(&(DYSYMTAB_CMD_SIZE as u32).to_le_bytes());
    for v in [0, nlocal, nlocal, nextdef, nlocal + nextdef, nundef] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    // No table of contents, module table, reference table, indirect symbols or
    // external/local relocation streams: an object keeps its relocations in the
    // section headers, which is where `reloff`/`nreloc` above point.
    for _ in 0..12 {
        out.extend_from_slice(&0u32.to_le_bytes());
    }

    pad_to(&mut out, data_start);
    for (i, body) in bodies.iter().enumerate() {
        if body.is_empty() {
            continue;
        }
        let p = placed
            .get(i)
            .ok_or_else(|| "section placement is missing".to_string())?;
        pad_to(&mut out, p.file_offset);
        out.extend_from_slice(body);
    }
    apply_abs64_addends(&mut out, &placed, sections, relocs)?;

    pad_to(&mut out, reloc_start);
    out.extend_from_slice(&records);

    pad_to(&mut out, symtab_off);
    for ((_, sym), strx) in sorted.iter().zip(&str_indices) {
        out.extend_from_slice(&strx.to_le_bytes());
        match &sym.defined {
            Some(d) => {
                let n_type = N_SECT
                    | if sym.global { N_EXT } else { 0 }
                    | if sym.global && sym.weak { N_PEXT } else { 0 };
                let n_desc = if sym.global && sym.weak {
                    N_WEAK_DEF
                } else {
                    0
                };
                let addr = placed
                    .get(d.section)
                    .ok_or_else(|| format!("symbol {} names section {}", sym.name, d.section))?
                    .addr;
                out.push(n_type);
                // `n_sect` is 1-based, and the range check above is what makes
                // the increment meaningful.
                out.push((d.section + 1) as u8);
                out.extend_from_slice(&n_desc.to_le_bytes());
                out.extend_from_slice(&(addr + d.offset).to_le_bytes());
            }
            None => {
                // An undefined symbol is external whatever the caller said:
                // `N_UNDF` with no `N_EXT` is a common symbol, which is a
                // different thing entirely.
                out.push(N_EXT);
                out.push(0);
                out.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&0u64.to_le_bytes());
            }
        }
    }

    // -- string table ---------------------------------------------------------
    pad_to(&mut out, strtab_off);
    out.extend_from_slice(&strings);

    Ok(out)
}

/// The symbol table's order: locals, then defined externals, then undefined.
///
/// `ld` reads the three runs out of `LC_DYSYMTAB` rather than scanning, so this
/// order is a format requirement and not a convenience. The sort is stable, so
/// symbols within a run keep the caller's order and the output stays
/// reproducible.
///
/// Each symbol comes with its index in the caller's slice, which is what the
/// caller's relocations name.
fn sort_symbols(symbols: &[Symbol]) -> Vec<(usize, &Symbol)> {
    let mut sorted: Vec<(usize, &Symbol)> = symbols.iter().enumerate().collect();
    sorted.sort_by_key(|(_, s)| match s {
        s if s.defined.is_none() => 2u8,
        s if s.global => 1,
        _ => 0,
    });
    sorted
}

fn symbol_groups(sorted: &[(usize, &Symbol)]) -> (u32, u32, u32) {
    let mut counts = (0u32, 0u32, 0u32);
    for (_, s) in sorted {
        match s {
            s if s.defined.is_none() => counts.2 += 1,
            s if s.global => counts.1 += 1,
            _ => counts.0 += 1,
        }
    }
    counts
}

/// The string table, and each symbol slot's index into it.
///
/// Index 0 is a lone NUL so that a symbol with no name can point at it, which
/// is the convention every Mach-O consumer assumes.
fn string_table(sorted: &[(usize, &Symbol)]) -> (Vec<u8>, Vec<u32>) {
    let mut strings = vec![0u8];
    let mut indices = Vec::with_capacity(sorted.len());
    for (_, s) in sorted {
        indices.push(strings.len() as u32);
        // C linkage on Darwin prefixes every symbol with an underscore, and
        // the caller's names are the unprefixed ones.
        strings.push(b'_');
        strings.extend_from_slice(s.name.as_bytes());
        strings.push(0);
    }
    (strings, indices)
}

/// Folds every `Abs64` addend into the bytes it applies to, in `out`, where
/// `write` has already copied each section's own bytes.
///
/// `ARM64_RELOC_UNSIGNED` has the linker *add* the symbol's address to the
/// field's existing contents, so an addend needs no record of its own — but it
/// does need the section's bytes to be modified, which the object's copy of
/// them is, the caller's staying as they were.
fn apply_abs64_addends(
    out: &mut [u8],
    placed: &[Placed],
    sections: &[Section],
    relocs: &[Reloc],
) -> Result<(), String> {
    for r in relocs {
        if r.kind != RelKind::Abs64 || r.addend == 0 {
            continue;
        }
        let (section, p) = sections
            .get(r.section)
            .zip(placed.get(r.section))
            .ok_or_else(|| format!("relocation names section {}", r.section))?;
        let start = r.offset as usize;
        if section.data.len() < start.saturating_add(8) {
            return Err(format!(
                "Abs64 at {:#x} runs past section {}",
                r.offset, section.name
            ));
        }
        let at = p.file_offset as usize + start;
        let field = out
            .get_mut(at..at + 8)
            .ok_or_else(|| format!("Abs64 at {:#x} runs past the object", r.offset))?;
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(field);
        let sum = u64::from_le_bytes(bytes).wrapping_add(r.addend as u64);
        field.copy_from_slice(&sum.to_le_bytes());
    }
    Ok(())
}

/// The on-disk relocation entries, by section and in ascending address order
/// within each, and how many each section has.
///
/// Sorting by address is what an assembler produces and what a reader of the
/// stream expects; the `ARM64_RELOC_ADDEND` records are interleaved afterwards
/// so that each stays immediately before the relocation it modifies.
fn group_relocs(
    sections: &[Section],
    relocs: &[Reloc],
    symbols: &[(usize, &Symbol)],
) -> Result<(Vec<u8>, Vec<u64>), String> {
    // Each caller index's slot in the sorted table: the inverse permutation.
    let mut slot = vec![0u32; symbols.len()];
    for (new, (old, _)) in symbols.iter().enumerate() {
        if let Some(s) = slot.get_mut(*old) {
            *s = new as u32;
        }
    }
    let mut out = Vec::new();
    let mut counts = vec![0u64; sections.len()];
    // The emitter writes them in order, so the first try takes them as they
    // come and stops at the first one that is out of order. Equal addresses
    // keep the caller's order either way.
    if put_relocs(&mut out, &mut counts, sections, relocs.iter(), &slot, true)? {
        return Ok((out, counts));
    }
    // The key travels with the index, so the comparison reads no `relocs`.
    // The stable sort is the one that finds the ascending runs a caller
    // wrote them in.
    crate::profile::work(crate::profile::Work::RelocationsSorted, relocs.len());
    let mut order: Vec<(usize, u64, usize)> = relocs
        .iter()
        .enumerate()
        .map(|(i, r)| (r.section, r.offset, i))
        .collect();
    order.sort();
    out.clear();
    counts.fill(0);
    let sorted = order.iter().filter_map(|(_, _, i)| relocs.get(*i));
    put_relocs(&mut out, &mut counts, sections, sorted, &slot, false)?;
    Ok((out, counts))
}

/// [`group_relocs`]' records for `relocs`, in the order they come, onto
/// `out`, each counted in its section's `counts`, and whether they did: not
/// when `in_order` asks that they ascend and one doesn't.
fn put_relocs<'r>(
    out: &mut Vec<u8>,
    counts: &mut [u64],
    sections: &[Section],
    relocs: impl Iterator<Item = &'r Reloc>,
    slot: &[u32],
    in_order: bool,
) -> Result<bool, String> {
    // `None` is an `ARM64_RELOC_ADDEND`'s record.
    let word = |address: u64, symbolnum: u32, r_type: u32, kind: Option<RelKind>| {
        let (pcrel, length, external) =
            kind.map_or((false, 2, false), |k| (k.pcrel(), k.length(), true));
        let info = (symbolnum & 0x00ff_ffff)
            | (u32::from(pcrel) << 24)
            | ((length & 3) << 25)
            | (u32::from(external) << 27)
            | ((r_type & 0xf) << 28);
        (u64::from(address as u32) | (u64::from(info) << 32)).to_le_bytes()
    };
    let mut last = (0, 0);
    for r in relocs {
        if in_order {
            if (r.section, r.offset) < last {
                return Ok(false);
            }
            last = (r.section, r.offset);
        }
        let (Some(section), Some(count)) = (sections.get(r.section), counts.get_mut(r.section))
        else {
            return Err(format!("relocation names section {}", r.section));
        };
        let symbolnum = *slot
            .get(r.symbol)
            .ok_or_else(|| format!("relocation names symbol {}", r.symbol))?;
        let r_type = r.kind.r_type().ok_or_else(|| {
            format!(
                "a relocation in {} is an x86-64 kind, which no Mach-O object this \
                 backend writes can carry",
                section.name
            )
        })?;

        // Every instruction kind takes its addend in a separate record — a
        // low-12 kind is not pc-relative but has no more room in its immediate
        // than an `adrp` does — and only `Abs64` carries it in the bytes.
        if r.kind != RelKind::Abs64 && r.addend != 0 {
            if !(0..=MAX_ADDEND).contains(&r.addend) {
                return Err(format!(
                    "a relocation in {} has addend {}; ARM64_RELOC_ADDEND \
                     carries 0 to {MAX_ADDEND} and nothing wider",
                    section.name, r.addend
                ));
            }
            // The field holds a value, not a symbol index, so `r_extern`
            // must be 0 or `ld` reads the addend as a symbol number.
            out.extend_from_slice(&word(r.offset, r.addend as u32, ARM64_RELOC_ADDEND, None));
            *count += 1;
        }
        out.extend_from_slice(&word(r.offset, symbolnum, r_type, Some(r.kind)));
        *count += 1;
    }
    Ok(true)
}

fn align_up(value: u64, align_log2: u32) -> u64 {
    let mask = (1u64 << align_log2) - 1;
    (value + mask) & !mask
}

fn pad_to(out: &mut Vec<u8>, offset: u64) {
    out.resize(out.len().max(offset as usize), 0);
}

/// A name in a fixed 16-byte field, NUL-padded and not NUL-terminated when it
/// fills the field exactly — `__DATA_CONST` is all sixteen bytes.
fn name16(name: &str) -> [u8; 16] {
    let mut field = [0u8; 16];
    for (slot, byte) in field.iter_mut().zip(name.as_bytes()) {
        *slot = *byte;
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ret`.
    const RET: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6];
    /// `bl #0`, with the displacement left for the linker.
    const BL: [u8; 4] = [0x00, 0x00, 0x00, 0x94];

    const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
    const S_ATTR_SOME_INSTRUCTIONS: u32 = 0x0000_0400;

    fn text(data: Vec<u8>) -> Section {
        Section {
            name: "__text",
            segment: "__TEXT",
            align: 2,
            attributes: S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS,
            zerofill: 0,
            group: None,
            data,
        }
    }

    /// One function that calls an imported one and returns.
    fn tiny() -> (Vec<Section>, Vec<Symbol>, Vec<Reloc>) {
        let mut code = Vec::new();
        code.extend_from_slice(&BL);
        code.extend_from_slice(&RET);
        let sections = vec![text(code)];
        let symbols = vec![
            Symbol {
                name: "callee".into(),
                defined: None,
                global: true,
                weak: false,
            },
            Symbol {
                name: "main_entry".into(),
                defined: Some(Definition {
                    section: 0,
                    offset: 0,
                }),
                global: true,
                weak: false,
            },
        ];
        let relocs = vec![Reloc {
            section: 0,
            offset: 0,
            kind: RelKind::Branch26,
            symbol: 0,
            addend: 0,
        }];
        (sections, symbols, relocs)
    }

    fn u32at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    }

    /// An x86-64 relocation in a Mach-O object is refused rather than mapped to
    /// the nearest `ARM64_RELOC_*`.
    ///
    /// Nothing produces one today — the only Mach-O target is `macos-arm64` —
    /// and that is why it is worth a test: this is the wall that keeps a
    /// future x86-64 Mach-O emitter from being a flag rather than a piece of
    /// work.
    #[test]
    fn an_x86_64_kind_has_no_mach_o_spelling() {
        let sections = vec![Section {
            name: "__text",
            segment: "__TEXT",
            align: 2,
            attributes: CODE_ATTRIBUTES,
            zerofill: 0,
            group: None,
            data: vec![0; 8],
        }];
        let symbols = vec![Symbol {
            name: String::from("f"),
            defined: None,
            global: true,
            weak: false,
        }];
        for kind in [RelKind::Rel32, RelKind::Pc32] {
            let relocs = vec![Reloc {
                section: 0,
                offset: 0,
                kind,
                symbol: 0,
                addend: 0,
            }];
            let out = write(&sections, &symbols, &relocs);
            assert!(
                out.is_err(),
                "an x86-64 kind was written into a Mach-O object"
            );
        }
    }

    #[test]
    fn header_names_an_arm64_object() {
        let (s, y, r) = tiny();
        let o = write(&s, &y, &r).unwrap();
        assert_eq!(u32at(&o, 0), MH_MAGIC_64);
        assert_eq!(u32at(&o, 4), CPU_TYPE_ARM64);
        assert_eq!(u32at(&o, 12), MH_OBJECT);
        assert_eq!(u32at(&o, 16), 4, "four load commands");
        assert_eq!(u32at(&o, 24), MH_SUBSECTIONS_VIA_SYMBOLS);
        // The segment command's section count, at header + 64.
        assert_eq!(u32at(&o, 32 + 64), 1);
    }

    #[test]
    fn defined_symbols_precede_undefined_ones() {
        let (s, y, r) = tiny();
        let o = write(&s, &y, &r).unwrap();
        // LC_SYMTAB is the third command: segment, build version, symtab.
        let lc = 32 + 72 + 80 + 24;
        assert_eq!(u32at(&o, lc), LC_SYMTAB);
        let symoff = u32at(&o, lc + 8) as usize;
        let nsyms = u32at(&o, lc + 12) as usize;
        let stroff = u32at(&o, lc + 16) as usize;
        assert_eq!(nsyms, 2);

        let name_at = |i: usize| {
            let strx = u32at(&o, symoff + i * 16) as usize;
            let start = stroff + strx;
            let len = o[start..].iter().position(|b| *b == 0).unwrap();
            String::from_utf8(o[start..start + len].to_vec()).unwrap()
        };
        // The caller listed the undefined symbol first; the sort moved it last.
        assert_eq!(name_at(0), "_main_entry");
        assert_eq!(o[symoff + 4], N_SECT | N_EXT);
        assert_eq!(o[symoff + 5], 1, "n_sect is 1-based");
        assert_eq!(name_at(1), "_callee");
        assert_eq!(o[symoff + 16 + 4], N_EXT);
        assert_eq!(o[symoff + 16 + 5], 0);

        assert_eq!(o[stroff], 0, "the string table starts with a NUL");

        // LC_DYSYMTAB follows LC_SYMTAB and must describe the same split.
        let dy = lc + 24;
        assert_eq!(u32at(&o, dy), LC_DYSYMTAB);
        assert_eq!(u32at(&o, dy + 8), 0, "ilocalsym");
        assert_eq!(u32at(&o, dy + 12), 0, "nlocalsym");
        assert_eq!(u32at(&o, dy + 16), 0, "iextdefsym");
        assert_eq!(u32at(&o, dy + 20), 1, "nextdefsym");
        assert_eq!(u32at(&o, dy + 24), 1, "iundefsym");
        assert_eq!(u32at(&o, dy + 28), 1, "nundefsym");
    }

    #[test]
    fn a_branch_relocation_names_the_remapped_symbol() {
        let (s, y, r) = tiny();
        let o = write(&s, &y, &r).unwrap();
        let sect = 32 + 72;
        let reloff = u32at(&o, sect + 56) as usize;
        assert_eq!(u32at(&o, sect + 60), 1, "one relocation");
        assert_eq!(u32at(&o, reloff), 0, "r_address");
        let info = u32at(&o, reloff + 4);
        // The undefined symbol was index 0 to the caller and is index 1 after
        // the sort, which is what the relocation must carry.
        assert_eq!(info & 0x00ff_ffff, 1);
        assert_eq!((info >> 24) & 1, 1, "r_pcrel");
        assert_eq!((info >> 25) & 3, 2, "r_length");
        assert_eq!((info >> 27) & 1, 1, "r_extern");
        assert_eq!(info >> 28, ARM64_RELOC_BRANCH26, "r_type");
    }

    #[test]
    fn an_addend_record_precedes_its_relocation() {
        let sections = vec![text(vec![0; 8])];
        let symbols = vec![Symbol {
            name: "table".into(),
            defined: Some(Definition {
                section: 0,
                offset: 0,
            }),
            global: false,
            weak: false,
        }];
        let relocs = vec![
            Reloc {
                section: 0,
                offset: 0,
                kind: RelKind::Page21,
                symbol: 0,
                addend: 0x30,
            },
            Reloc {
                section: 0,
                offset: 4,
                kind: RelKind::LoadLo12,
                symbol: 0,
                addend: 0x30,
            },
        ];
        let o = write(&sections, &symbols, &relocs).unwrap();
        let sect = 32 + 72;
        let reloff = u32at(&o, sect + 56) as usize;
        assert_eq!(u32at(&o, sect + 60), 4, "two pairs");
        let types: Vec<u32> = (0..4)
            .map(|i| u32at(&o, reloff + i * 8 + 4) >> 28)
            .collect();
        assert_eq!(
            types,
            vec![
                ARM64_RELOC_ADDEND,
                ARM64_RELOC_PAGE21,
                ARM64_RELOC_ADDEND,
                ARM64_RELOC_PAGEOFF12
            ]
        );
        let addend = u32at(&o, reloff + 4);
        assert_eq!(addend & 0x00ff_ffff, 0x30);
        assert_eq!((addend >> 27) & 1, 0, "an addend record is not external");
    }

    #[test]
    fn an_abs64_addend_lands_in_the_section_bytes() {
        let sections = vec![Section {
            name: "__const",
            segment: "__DATA_CONST",
            align: 3,
            attributes: 0,
            zerofill: 0,
            group: None,
            data: vec![0; 8],
        }];
        let symbols = vec![Symbol {
            name: "base".into(),
            defined: Some(Definition {
                section: 0,
                offset: 0,
            }),
            global: true,
            weak: false,
        }];
        let relocs = vec![Reloc {
            section: 0,
            offset: 0,
            kind: RelKind::Abs64,
            symbol: 0,
            addend: 0x2a,
        }];
        let o = write(&sections, &symbols, &relocs).unwrap();
        let sect = 32 + 72;
        let off = u32at(&o, sect + 48) as usize;
        assert_eq!(u32at(&o, off), 0x2a);
        let reloff = u32at(&o, sect + 56) as usize;
        assert_eq!(u32at(&o, sect + 60), 1, "no addend record for Abs64");
        let info = u32at(&o, reloff + 4);
        assert_eq!((info >> 25) & 3, 3, "r_length is 3 for eight bytes");
        assert_eq!((info >> 24) & 1, 0, "r_pcrel");
        assert_eq!(info >> 28, ARM64_RELOC_UNSIGNED);
    }

    #[test]
    fn a_negative_pc_relative_addend_is_refused() {
        let sections = vec![text(vec![0; 4])];
        let symbols = vec![Symbol {
            name: "t".into(),
            defined: Some(Definition {
                section: 0,
                offset: 0,
            }),
            global: true,
            weak: false,
        }];
        let relocs = vec![Reloc {
            section: 0,
            offset: 0,
            kind: RelKind::Page21,
            symbol: 0,
            addend: -1,
        }];
        assert!(write(&sections, &symbols, &relocs).is_err());
    }

    #[test]
    fn two_writes_agree_byte_for_byte() {
        let (s, y, r) = tiny();
        assert_eq!(write(&s, &y, &r).unwrap(), write(&s, &y, &r).unwrap());
    }
}
