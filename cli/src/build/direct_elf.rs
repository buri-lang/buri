//! The direct linker for Linux: a debug program written whole by `buri` as a
//! static PIE, from its objects and the parts of the runtime, musl and the
//! unwinder it reaches, with no linker process.
//!
//! It does what `ld.lld -static -pie --gc-sections --strip-debug` does with the
//! same inputs, in the same order:
//!
//! ```text
//! rcrt1.o crti.o crtbeginS.o <units> libburi_rt.a libunwind.a libc.a crtendS.o crtn.o
//! ```
//!
//! - **Resolution.** Every object's globals go into one table; an undefined
//!   one pulls the archive member that defines it, the first archive first,
//!   as lld's lazy symbols do. A weak reference pulls nothing. Of two COMDAT
//!   groups with one signature the first is kept.
//! - **Collection.** Sections are kept from `_start`, the init and fini
//!   arrays, and every section a kept relocation reaches. A reference to
//!   `__start_X` keeps every section named `X`, and a kept section keeps the
//!   sections linked to it by `SHF_LINK_ORDER`.
//! - **Layout.** One read-only, one executable and one writable segment:
//!
//! ```text
//! R    headers | .rela.dyn | .rodata
//! RX   .init | .fini | .text
//! RW   .tdata | .tbss | .init_array | .fini_array | .dynamic | .got | .data | <named> | .bss
//! ```
//!
//!   An absolute word is an `R_*_RELATIVE` entry `rcrt1.o` applies before
//!   `main`. Thread-local accesses are relaxed to offsets from the thread
//!   pointer, as lld relaxes them in an executable. So is a GOT load of an
//!   address in the image, `adrp` then `ldr` into one register, to `adrp`
//!   then `add`, with no GOT slot.
//!
//! Unwind tables, exception tables, notes and debug sections are left out, as
//! is anything only they reach: the runtime is built with `panic = "abort"`,
//! and the C driver's link strips debug information too.
//!
//! The archives are read once per process, and each member is parsed the
//! first time a link pulls it. Anything it can't do is an `Err`, and the link
//! falls back to the linker (`build/fell_back.rs`).

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and sizes in objects already in memory, each read through \
              a bounds-checked accessor; positions are sums of sizes that fit in \
              memory, and relocation arithmetic wraps where the range check that \
              follows catches the result"
)]

use std::path::Path;
use std::sync::OnceLock;

use crate::build::buildfile::{Arch, Platform};
use crate::compiler::backend::Target;
use crate::hash::Map as HashMap;

const EM_X86_64: u16 = 62;
const EM_AARCH64: u16 = 183;
const ET_REL: u16 = 1;
const ET_DYN: u16 = 3;

const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_DYNAMIC: u32 = 6;
const SHT_NOTE: u32 = 7;
const SHT_NOBITS: u32 = 8;
const SHT_INIT_ARRAY: u32 = 14;
const SHT_FINI_ARRAY: u32 = 15;
const SHT_GROUP: u32 = 17;
const SHT_SYMTAB_SHNDX: u32 = 18;
const SHT_PROGBITS: u32 = 1;
const SHT_STRTAB: u32 = 3;

const SHF_WRITE: u64 = 0x1;
const SHF_ALLOC: u64 = 0x2;
const SHF_EXECINSTR: u64 = 0x4;
const SHF_LINK_ORDER: u64 = 0x80;
const SHF_TLS: u64 = 0x400;
const SHF_GNU_RETAIN: u64 = 0x20_0000;
const SHF_EXCLUDE: u64 = 0x8000_0000;

const SHN_UNDEF: u32 = 0;
const SHN_ABS: u32 = 0xfff1;
const SHN_COMMON: u32 = 0xfff2;
const SHN_XINDEX: u32 = 0xffff;

const STB_WEAK: u8 = 2;
const STT_SECTION: u8 = 3;
const STT_FILE: u8 = 4;
const STT_TLS: u8 = 6;

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_PHDR: u32 = 6;
const PT_TLS: u32 = 7;
const PT_GNU_STACK: u32 = 0x6474_e551;
const PF_X: u32 = 1;
const PF_W: u32 = 2;
const PF_R: u32 = 4;

const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_RELACOUNT: u64 = 0x6fff_fff9;
const DT_FLAGS_1: u64 = 0x6fff_fffb;
const DF_1_PIE: u64 = 0x0800_0000;

const R_AARCH64_NONE: u32 = 0;
const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_ABS32: u32 = 258;
const R_AARCH64_PREL64: u32 = 260;
const R_AARCH64_PREL32: u32 = 261;
const R_AARCH64_ADR_PREL_LO21: u32 = 274;
const R_AARCH64_ADR_PREL_PG_HI21: u32 = 275;
const R_AARCH64_ADD_ABS_LO12_NC: u32 = 277;
const R_AARCH64_LDST8_ABS_LO12_NC: u32 = 278;
const R_AARCH64_TSTBR14: u32 = 279;
const R_AARCH64_CONDBR19: u32 = 280;
const R_AARCH64_JUMP26: u32 = 282;
const R_AARCH64_CALL26: u32 = 283;
const R_AARCH64_LDST16_ABS_LO12_NC: u32 = 284;
const R_AARCH64_LDST32_ABS_LO12_NC: u32 = 285;
const R_AARCH64_LDST64_ABS_LO12_NC: u32 = 286;
const R_AARCH64_LDST128_ABS_LO12_NC: u32 = 299;
const R_AARCH64_ADR_GOT_PAGE: u32 = 311;
const R_AARCH64_LD64_GOT_LO12_NC: u32 = 312;
const R_AARCH64_TLSIE_ADR_GOTTPREL_PAGE21: u32 = 541;
const R_AARCH64_TLSIE_LD64_GOTTPREL_LO12_NC: u32 = 542;
const R_AARCH64_TLSLE_ADD_TPREL_HI12: u32 = 549;
const R_AARCH64_TLSLE_ADD_TPREL_LO12_NC: u32 = 551;
const R_AARCH64_TLSDESC_ADR_PAGE21: u32 = 562;
const R_AARCH64_TLSDESC_LD64_LO12: u32 = 563;
const R_AARCH64_TLSDESC_ADD_LO12: u32 = 564;
const R_AARCH64_TLSDESC_CALL: u32 = 569;
const R_AARCH64_RELATIVE: u64 = 1027;

const R_X86_64_NONE: u32 = 0;
const R_X86_64_64: u32 = 1;
const R_X86_64_PC32: u32 = 2;
const R_X86_64_PLT32: u32 = 4;
const R_X86_64_RELATIVE: u64 = 8;
const R_X86_64_GOTPCREL: u32 = 9;
const R_X86_64_DTPOFF64: u32 = 17;
const R_X86_64_TLSGD: u32 = 19;
const R_X86_64_TLSLD: u32 = 20;
const R_X86_64_DTPOFF32: u32 = 21;
const R_X86_64_GOTTPOFF: u32 = 22;
const R_X86_64_TPOFF32: u32 = 23;
const R_X86_64_PC64: u32 = 24;
const R_X86_64_GOTPCRELX: u32 = 41;
const R_X86_64_REX_GOTPCRELX: u32 = 42;

/// Where a section goes, in the order the executable holds them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum Out {
    /// The `R_*_RELATIVE` entries `rcrt1.o` applies.
    RelaDyn,
    RoData,
    /// An empty `.eh_frame`, its terminator alone, for the references to the
    /// unwind tables left out (`crtbeginS.o` registers them).
    EhFrame,
    Init,
    Fini,
    Text,
    TData,
    TBss,
    InitArray,
    FiniArray,
    Dynamic,
    Got,
    Data,
    /// A writable section named as a C identifier.
    Named,
    Bss,
}

impl Out {
    /// Where a section with this name, type and flags goes, or `None` for one
    /// that's left out. musl's start-up runs `.init` and `.init_array` alone,
    /// so `.ctors` and `.preinit_array` are only data here, as they are to it.
    fn of(name: &[u8], kind: u32, flags: u64) -> Option<Out> {
        let left_out = (flags & SHF_ALLOC == 0)
            | (flags & SHF_EXCLUDE != 0)
            | (kind == SHT_NOTE)
            | (name == b".eh_frame")
            | name.starts_with(b".gcc_except_table");
        if left_out {
            return None;
        }
        let ident = !name.is_empty()
            & name
                .iter()
                .all(|&c| (c == b'_') | c.is_ascii_alphanumeric());
        let (write, exec) = (flags & SHF_WRITE != 0, flags & SHF_EXECINSTR != 0);
        Some(match () {
            () if flags & SHF_TLS != 0 && kind == SHT_NOBITS => Out::TBss,
            () if flags & SHF_TLS != 0 => Out::TData,
            () if kind == SHT_INIT_ARRAY => Out::InitArray,
            () if kind == SHT_FINI_ARRAY => Out::FiniArray,
            () if name == b".init" => Out::Init,
            () if name == b".fini" => Out::Fini,
            () if kind == SHT_NOBITS => Out::Bss,
            () if exec => Out::Text,
            () if ident & write => Out::Named,
            () if write => Out::Data,
            () => Out::RoData,
        })
    }

    /// The name of its section in the executable, for one not named by its
    /// input sections.
    fn name(self) -> &'static [u8] {
        match self {
            Out::RelaDyn => b".rela.dyn",
            Out::EhFrame => b".eh_frame",
            Out::RoData => b".rodata",
            Out::Init => b".init",
            Out::Fini => b".fini",
            Out::Text => b".text",
            Out::TData => b".tdata",
            Out::TBss => b".tbss",
            Out::InitArray => b".init_array",
            Out::FiniArray => b".fini_array",
            Out::Dynamic => b".dynamic",
            Out::Got => b".got",
            Out::Data => b".data",
            Out::Bss => b".bss",
            Out::Named => b"",
        }
    }

    /// Its segment: 0 read-only, 1 executable, 2 writable.
    fn segment(self) -> usize {
        match self {
            Out::RelaDyn | Out::RoData | Out::EhFrame => 0,
            Out::Init | Out::Fini | Out::Text => 1,
            _ => 2,
        }
    }

    /// Whether its bytes are in the file.
    fn in_file(self) -> bool {
        !matches!(self, Out::TBss | Out::Bss)
    }
}

fn cut() -> String {
    "an object is cut short".to_string()
}

fn bytes_at<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], String> {
    at.checked_add(N)
        .and_then(|end| b.get(at..end))
        .and_then(|s| s.try_into().ok())
        .ok_or_else(cut)
}

fn u16_at(b: &[u8], at: usize) -> Result<u16, String> {
    bytes_at(b, at).map(u16::from_le_bytes)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    bytes_at(b, at).map(u32::from_le_bytes)
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, String> {
    bytes_at(b, at).map(u64::from_le_bytes)
}

fn usize_at(b: &[u8], at: usize) -> Result<usize, String> {
    u64_at(b, at).and_then(|v| usize::try_from(v).map_err(|_| cut()))
}

/// The NUL-terminated string at `at` in `b`.
fn c_str(b: &[u8], at: usize) -> Result<&[u8], String> {
    let tail = b.get(at..).ok_or_else(cut)?;
    std::ffi::CStr::from_bytes_until_nul(tail)
        .map(std::ffi::CStr::to_bytes)
        .map_err(|_| cut())
}

/// `len` bytes of `b` from `at`.
fn span(b: &[u8], at: usize, len: usize) -> Result<&[u8], String> {
    at.checked_add(len)
        .and_then(|end| b.get(at..end))
        .ok_or_else(cut)
}

/// A section of an object.
struct Sec<'a> {
    name: &'a [u8],
    flags: u64,
    offset: usize,
    size: u64,
    align: u64,
    /// Its relocations' first byte and count, in its object.
    rela: (usize, usize),
    out: Option<Out>,
    /// The section it's linked to by `SHF_LINK_ORDER`.
    link_order: Option<u32>,
}

/// A symbol of an object.
#[derive(Clone, Copy)]
struct Sym<'a> {
    name: &'a [u8],
    value: u64,
    size: u64,
    shndx: u32,
    info: u8,
    other: u8,
}

impl Sym<'_> {
    fn bind(&self) -> u8 {
        self.info >> 4
    }

    fn kind(&self) -> u8 {
        self.info & 0xf
    }
}

/// A relocation of a section.
#[derive(Clone, Copy)]
struct Rela {
    offset: u64,
    kind: u32,
    sym: u32,
    addend: i64,
}

/// One relocatable object.
struct Obj<'a> {
    bytes: &'a [u8],
    sections: Vec<Sec<'a>>,
    symbols: Vec<Sym<'a>>,
    first_global: usize,
    /// Each COMDAT group: its signature and its sections.
    groups: Vec<(&'a [u8], Vec<u32>)>,
    /// Each section linked to another by `SHF_LINK_ORDER`, and that other,
    /// sorted by the other.
    linked: Vec<(u32, u32)>,
}

impl<'a> Obj<'a> {
    fn parse(bytes: &'a [u8], machine: u16) -> Result<Obj<'a>, String> {
        let ident = bytes.get(..6).ok_or_else(cut)?;
        ((ident, u16_at(bytes, 16)?, u16_at(bytes, 18)?) == (b"\x7fELF\x02\x01", ET_REL, machine))
            .then_some(())
            .ok_or("an input isn't a relocatable object for the target")?;
        let shoff = usize_at(bytes, 40)?;
        let header = |i: usize| -> Result<&'a [u8], String> { span(bytes, shoff + 64 * i, 64) };
        let zero = header(0)?;
        let count = match u16_at(bytes, 60)? {
            0 => usize_at(zero, 32)?,
            n => usize::from(n),
        };
        let shstrndx = match u32::from(u16_at(bytes, 62)?) {
            SHN_XINDEX => u32_at(zero, 40)? as usize,
            n => n as usize,
        };
        let shstr = usize_at(header(shstrndx)?, 24)?;
        let mut sections = Vec::with_capacity(count);
        let mut symtab = None;
        let mut shndx_table = None;
        let mut relas = Vec::new();
        let mut group_headers = Vec::new();
        for i in 0..count {
            let h = header(i)?;
            let name = c_str(bytes, shstr + u32_at(h, 0)? as usize)?;
            let kind = u32_at(h, 4)?;
            let flags = u64_at(h, 8)?;
            let (offset, size) = (usize_at(h, 24)?, u64_at(h, 32)?);
            let (link, info) = (u32_at(h, 40)?, u32_at(h, 44)?);
            match kind {
                SHT_SYMTAB => symtab = Some((offset, size as usize, link, info)),
                SHT_SYMTAB_SHNDX => shndx_table = Some(offset),
                SHT_RELA => relas.push((info, offset, size as usize / 24)),
                SHT_GROUP => group_headers.push((offset, size as usize, info)),
                _ => {}
            }
            let out = Out::of(name, kind, flags);
            sections.push(Sec {
                name,
                flags,
                offset,
                size: if kind == SHT_NOBITS {
                    size
                } else {
                    span(bytes, offset, size as usize)?.len() as u64
                },
                align: u64_at(h, 48)?.max(1),
                rela: (0, 0),
                out,
                link_order: (flags & SHF_LINK_ORDER != 0).then_some(link),
            });
        }
        for (target, offset, n) in relas {
            sections.get_mut(target as usize).ok_or_else(cut)?.rela = (offset, n);
        }
        let (symoff, symsize, strndx, first_global) = symtab.unwrap_or((0, 0, 0, 0));
        let strtab = usize_at(header(strndx as usize)?, 24)?;
        let mut symbols = Vec::with_capacity(symsize / 24);
        for i in 0..symsize / 24 {
            let s = span(bytes, symoff + 24 * i, 24)?;
            let raw = u32::from(u16_at(s, 6)?);
            let shndx = match (raw, shndx_table) {
                (SHN_XINDEX, Some(table)) => u32_at(bytes, table + 4 * i)?,
                _ => raw,
            };
            symbols.push(Sym {
                name: c_str(bytes, strtab + u32_at(s, 0)? as usize)?,
                info: *s.get(4).ok_or_else(cut)?,
                other: *s.get(5).ok_or_else(cut)?,
                shndx,
                value: u64_at(s, 8)?,
                size: u64_at(s, 16)?,
            });
        }
        let mut groups = Vec::new();
        for (offset, size, info) in group_headers {
            let words = span(bytes, offset, size)?;
            // Every group is a COMDAT group: no other kind is defined.
            let signature = symbols.get(info as usize).ok_or_else(cut)?.name;
            let members = (1..size / 4)
                .map(|i| u32_at(words, 4 * i))
                .collect::<Result<Vec<_>, _>>()?;
            groups.push((signature, members));
        }
        let mut linked: Vec<_> = sections
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i as u32, s.link_order?)))
            .collect();
        linked.sort_by_key(|&(_, to)| to);
        Ok(Obj {
            bytes,
            linked,
            sections,
            symbols,
            first_global: first_global as usize,
            groups,
        })
    }

    /// The relocations of section `sec`.
    fn relas(&self, sec: &Sec<'_>) -> impl Iterator<Item = Result<Rela, String>> + '_ {
        let (at, n) = sec.rela;
        (0..n).map(move |i| {
            let r = span(self.bytes, at + 24 * i, 24)?;
            let info = u64_at(r, 8)?;
            Ok(Rela {
                offset: u64_at(r, 0)?,
                kind: info as u32,
                sym: (info >> 32) as u32,
                addend: u64_at(r, 16)? as i64,
            })
        })
    }
}

/// An archive member, parsed the first time a link pulls it.
struct Member {
    bytes: &'static [u8],
    obj: OnceLock<Result<Obj<'static>, String>>,
}

/// The objects every link of one target may use: the crt objects and the
/// archives' members, with the member that defines each global.
struct Library {
    machine: u16,
    /// `rcrt1.o`, `crti.o` and `crtbeginS.o`, then `crtendS.o` and `crtn.o`.
    head: Vec<Obj<'static>>,
    tail: Vec<Obj<'static>>,
    members: Vec<Member>,
    /// The member that defines each global: the first archive's, and in it
    /// the first member's, as the archives' symbol tables find them.
    lazy: HashMap<&'static [u8], u32>,
}

/// The objects of a GNU archive, and its symbol table's entries as names and
/// member indices.
type Archive = (Vec<&'static [u8]>, Vec<(&'static [u8], u32)>);

fn archive(bytes: &'static [u8], first: usize) -> Result<Archive, String> {
    (bytes.starts_with(b"!<arch>\n"))
        .then_some(())
        .ok_or("a library isn't an archive")?;
    let mut members = Vec::new();
    let mut at_member: HashMap<usize, u32> = HashMap::default();
    let mut table: Option<&[u8]> = None;
    let mut at = 8usize;
    while at < bytes.len() {
        let header = span(bytes, at, 60)?;
        let size: usize = std::str::from_utf8(header.get(48..58).ok_or_else(cut)?)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .ok_or("an archive header isn't a number")?;
        let body = span(bytes, at + 60, size)?;
        let name = header.get(..16).ok_or_else(cut)?;
        if name.starts_with(b"/ ") {
            table = Some(body);
        } else if !name.starts_with(b"// ") {
            at_member.insert(at, (first + members.len()) as u32);
            members.push(body);
        }
        at += 60 + size + (size & 1);
    }
    // The table's words are 32-bit and big-endian: an archive under 4 GB.
    let table = table.ok_or("an archive has no symbol table")?;
    let width = 4;
    let word = |at: usize| -> Result<usize, String> {
        bytes_at::<4>(table, at).map(|w| u32::from_be_bytes(w) as usize)
    };
    let count = word(0)?;
    let mut names = width * (count + 1);
    let mut symbols = Vec::with_capacity(count);
    for i in 0..count {
        let name = c_str(table, names)?;
        names += name.len() + 1;
        let member = at_member
            .get(&word(width * (i + 1))?)
            .ok_or("an archive's symbol table names no member")?;
        symbols.push((name, *member));
    }
    Ok((members, symbols))
}

impl Library {
    fn read(
        machine: u16,
        crt: [&'static [u8]; 5],
        archives: [&'static [u8]; 3],
    ) -> Result<Library, String> {
        let [rcrt1, crti, crtbegin, crtend, crtn] = crt;
        let objects = |list: &[&'static [u8]]| -> Result<Vec<Obj<'static>>, String> {
            list.iter().map(|b| Obj::parse(b, machine)).collect()
        };
        let mut library = Library {
            machine,
            head: objects(&[rcrt1, crti, crtbegin])?,
            tail: objects(&[crtend, crtn])?,
            members: Vec::new(),
            lazy: HashMap::default(),
        };
        for bytes in archives {
            let (members, symbols) = archive(bytes, library.members.len())?;
            library
                .members
                .extend(members.into_iter().map(|bytes| Member {
                    bytes,
                    obj: OnceLock::new(),
                }));
            // Sized once for the whole table, not grown a rehash at a time.
            library.lazy.reserve(symbols.len());
            for (name, member) in symbols {
                library.lazy.entry(name).or_insert(member);
            }
        }
        Ok(library)
    }

    fn member(&self, i: u32) -> Result<&Obj<'static>, String> {
        let member = self.members.get(i as usize).ok_or_else(cut)?;
        member
            .obj
            .get_or_init(|| Obj::parse(member.bytes, self.machine))
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Where a link's inputs come from.
#[derive(Clone, Copy)]
pub enum Source<'a> {
    /// The runtime archive and musl sysroot baked into this binary.
    Baked,
    /// A cross runtime's directory (`runtime_cross`).
    Cross(&'a Path),
}

/// The library for `source`, read once per process.
fn library(arch: Arch, source: Source<'_>) -> Result<&'static Library, String> {
    use crate::build::musl;
    use crate::compiler::backend::runtime_native::ARCHIVE;
    let machine = match arch {
        Arch::Arm64 => EM_AARCH64,
        Arch::X86_64 => EM_X86_64,
    };
    match source {
        Source::Baked => {
            static BAKED: OnceLock<Result<Library, String>> = OnceLock::new();
            BAKED
                .get_or_init(|| {
                    let crt = [
                        musl::RCRT1_O,
                        musl::CRTI_O,
                        musl::CRTBEGINS_O,
                        musl::CRTENDS_O,
                        musl::CRTN_O,
                    ];
                    Library::read(machine, crt, [ARCHIVE, musl::LIBUNWIND_A, musl::LIBC_A])
                })
                .as_ref()
                .map_err(Clone::clone)
        }
        Source::Cross(dir) => {
            static CROSS: std::sync::Mutex<Vec<(std::path::PathBuf, &'static Library)>> =
                std::sync::Mutex::new(Vec::new());
            let mut read = CROSS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match read.iter().find(|(d, _)| d == dir) {
                Some(&(_, library)) => Ok(library),
                None => {
                    let file = |name: &str| -> Result<&'static [u8], String> {
                        let path = dir.join(name);
                        std::fs::read(&path)
                            .map(|b| &*Box::leak(b.into_boxed_slice()))
                            .map_err(|e| format!("cannot read {}: {e}", path.display()))
                    };
                    let lib = |name: &str| file(&format!("musl/lib/{name}"));
                    let crt = [
                        lib("rcrt1.o")?,
                        lib("crti.o")?,
                        lib("crtbeginS.o")?,
                        lib("crtendS.o")?,
                        lib("crtn.o")?,
                    ];
                    let archives = [file("libburi_rt.a")?, lib("libunwind.a")?, lib("libc.a")?];
                    let library: &'static Library =
                        Box::leak(Box::new(Library::read(machine, crt, archives)?));
                    read.push((dir.to_path_buf(), library));
                    Ok(library)
                }
            }
        }
    }
}

/// What a symbol of one of a link's objects is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum To<'a> {
    /// An offset into a section of an object.
    Sec(u32, u32, u64),
    Abs(u64),
    /// One of the link's common symbols.
    Common(u32),
    /// A symbol the linker defines.
    Linker(&'a [u8]),
    /// An undefined weak symbol: zero.
    Weak,
}

/// How strongly an object's global defines its name.
const UNDEF_WEAK: u8 = 0;
const UNDEF: u8 = 1;
const COMMON: u8 = 2;
const WEAK: u8 = 3;
const STRONG: u8 = 4;

/// The object and symbol that define a global, and how strongly.
#[derive(Clone, Copy)]
struct Def {
    file: u32,
    sym: u32,
    rank: u8,
}

/// Whether the linker defines `name` when nothing else does.
fn linker_defined(name: &[u8]) -> bool {
    [
        b"_DYNAMIC".as_slice(),
        b"__init_array_start",
        b"__init_array_end",
        b"__fini_array_start",
        b"__fini_array_end",
        b"__ehdr_start",
        b"__executable_start",
        b"_GLOBAL_OFFSET_TABLE_",
        b"_end",
        b"end",
        b"_etext",
        b"etext",
        b"_edata",
        b"edata",
        b"__bss_start",
    ]
    .contains(&name)
}

/// One output section: its input sections, and where it goes.
struct Placed<'a> {
    out: Out,
    name: &'a [u8],
    /// Each input section, by object and index; a common symbol is
    /// `(u32::MAX, its index)`.
    pieces: Vec<(u32, u32)>,
    align: u64,
    addr: u64,
    offset: u64,
    size: u64,
}

/// A link in progress.
struct Link<'a> {
    lib: &'a Library,
    machine: u16,
    files: Vec<&'a Obj<'a>>,
    globals: HashMap<&'a [u8], Def>,
    pending: Vec<&'a [u8]>,
    groups: HashMap<&'a [u8], u32>,
    discarded: crate::hash::Set<(u32, u32)>,
    /// The object each pulled member became.
    pulled: HashMap<u32, u32>,
    /// The sections named as C identifiers, for `__start_` and `__stop_`.
    named: HashMap<&'a [u8], Vec<(u32, u32)>>,
    commons: Vec<(&'a [u8], u64, u64)>,
    common_of: HashMap<&'a [u8], u32>,
    /// What each symbol of an object is, once a relocation has asked.
    targets: Vec<Vec<Option<To<'a>>>>,
    live: Vec<Vec<bool>>,
    work: Vec<(u32, u32)>,
    /// Each input section's address.
    addr: Vec<Vec<u64>>,
    placed: Vec<Placed<'a>>,
    got: HashMap<To<'a>, u64>,
    got_order: Vec<To<'a>>,
    relative: usize,
    /// The thread-local template's start, size and alignment.
    tls: (u64, u64, u64),
    /// The relocations of the kept sections.
    relocations: u64,
    /// The names, discarded sections and GOT slots looked up in a table:
    /// [`Count::LinkLookups`](crate::build::counted::Count::LinkLookups).
    lookups: std::cell::Cell<u64>,
    /// The sections whose names an address was worked out from:
    /// [`Count::LinkSectionNames`](crate::build::counted::Count::LinkSectionNames).
    names_read: std::cell::Cell<u64>,
}

fn align_up(v: u64, a: u64) -> Result<u64, String> {
    buri_kernel::elf64::align_up(v, a.max(1))
        .ok_or_else(|| "invalid alignment or address overflow".to_string())
}

impl<'a> Link<'a> {
    fn file(&self, f: u32) -> Result<&'a Obj<'a>, String> {
        self.files.get(f as usize).copied().ok_or_else(cut)
    }

    fn looked_up(&self) {
        self.lookups.set(self.lookups.get() + 1);
    }

    /// The definition, or reference, that won the global `name`.
    fn global(&self, name: &[u8]) -> Option<Def> {
        self.looked_up();
        self.globals.get(name).copied()
    }

    /// Whether section `sec` of object `file` is in a group another
    /// object's copy replaced.
    fn discarded(&self, file: u32, sec: u32) -> bool {
        self.looked_up();
        self.discarded.contains(&(file, sec))
    }

    /// The GOT slot holding `to`'s address, as an offset into the GOT.
    fn got_slot(&self, to: To<'a>) -> Option<u64> {
        self.looked_up();
        self.got.get(&to).copied()
    }

    /// Adds object `id`'s groups, sections and globals.
    fn add(&mut self, id: u32) -> Result<(), String> {
        let obj = self.file(id)?;
        let before = self.discarded.len();
        for (signature, members) in &obj.groups {
            if self.groups.contains_key(signature) {
                self.discarded.extend(members.iter().map(|&s| (id, s)));
            } else {
                self.groups.insert(signature, id);
            }
        }
        // Only an object with a group another's copy replaced asks which of
        // its symbols' sections went with it.
        let replaced = self.discarded.len() > before;
        for (i, sec) in obj.sections.iter().enumerate() {
            let ident = sec.out == Some(Out::Named);
            if ident {
                self.named.entry(sec.name).or_default().push((id, i as u32));
            }
        }
        for (i, sym) in obj.symbols.iter().enumerate().skip(obj.first_global) {
            let weak = u8::from(sym.bind() == STB_WEAK);
            // A definition in a group another object's copy replaced is a
            // reference to that copy.
            let undefined = (sym.shndx == SHN_UNDEF) | (replaced && self.discarded(id, sym.shndx));
            let rank = match (sym.shndx, undefined) {
                (SHN_COMMON, _) => COMMON,
                (_, true) => UNDEF - weak,
                (_, false) => STRONG - weak,
            };
            let new = Def {
                file: id,
                sym: i as u32,
                rank,
            };
            let old = self.global(sym.name);
            let old_rank = old.map_or(UNDEF_WEAK, |d| d.rank);
            ((rank, old_rank) != (STRONG, STRONG))
                .then_some(())
                .ok_or_else(|| format!("{} is defined twice", String::from_utf8_lossy(sym.name)))?;
            let larger = ((rank, old_rank) == (COMMON, COMMON)) & (sym.size > self.size_of(old)?);
            if old.is_none() | (rank > old_rank) | larger {
                self.globals.insert(sym.name, new);
                if rank == UNDEF {
                    self.pending.push(sym.name);
                }
            }
        }
        Ok(())
    }

    /// The size of the symbol `def` names, or 0 for none.
    fn size_of(&self, def: Option<Def>) -> Result<u64, String> {
        def.map_or(Ok(0), |d| {
            let obj = self.file(d.file)?;
            Ok(obj.symbols.get(d.sym as usize).ok_or_else(cut)?.size)
        })
    }

    /// Pulls the archive members that define what's undefined.
    fn resolve(&mut self) -> Result<(), String> {
        while let Some(name) = self.pending.pop() {
            // Most names no unpulled member defines, and those need no look
            // at the globals.
            let member = self.lib.lazy.get(name).copied();
            let unpulled = member.filter(|m| !self.pulled.contains_key(m));
            let undefined = |link: &Self| link.global(name).is_some_and(|d| d.rank == UNDEF);
            if let Some(m) = unpulled.filter(|_| undefined(self)) {
                let obj = self.lib.member(m)?;
                let id = self.files.len() as u32;
                self.files.push(obj);
                self.pulled.insert(m, id);
                self.add(id)?;
            }
        }
        Ok(())
    }

    /// What symbol `sym` of object `file` is, worked out the first time a
    /// kept section's relocation asks. Only those are: any other may name one
    /// nothing defines, and an object's other symbols cost no lookup.
    fn resolved(&mut self, file: u32, sym: u32) -> Result<To<'a>, String> {
        let f = file as usize;
        if let Some(to) = self
            .targets
            .get(f)
            .and_then(|t| t.get(sym as usize))
            .copied()
            .flatten()
        {
            return Ok(to);
        }
        let to = self.resolve_symbol(file, sym)?;
        let symbols = self.file(file)?.symbols.len();
        if self.targets.len() <= f {
            self.targets.resize_with(f + 1, Vec::new);
        }
        let slots = self.targets.get_mut(f).ok_or_else(cut)?;
        if slots.is_empty() {
            slots.resize(symbols, None);
        }
        *slots.get_mut(sym as usize).ok_or_else(cut)? = Some(to);
        Ok(to)
    }

    /// What symbol `sym` of object `file` is, once [`Link::resolved`] has
    /// answered it: [`Link::collect`] asks for every kept section's
    /// relocations before anything after it does.
    fn target(&self, file: u32, sym: u32) -> Result<To<'a>, String> {
        self.targets
            .get(file as usize)
            .and_then(|t| t.get(sym as usize))
            .copied()
            .flatten()
            .ok_or_else(cut)
    }

    fn resolve_symbol(&self, file: u32, i: u32) -> Result<To<'a>, String> {
        let obj = self.file(file)?;
        let s = obj.symbols.get(i as usize).ok_or_else(cut)?;
        let in_section = |file: u32, s: &Sym<'_>| match s.shndx {
            SHN_ABS => To::Abs(s.value),
            n => To::Sec(file, n, s.value),
        };
        if (i as usize) < obj.first_global {
            return Ok(in_section(file, s));
        }
        let def = self.global(s.name).ok_or_else(cut)?;
        let start_stop = s
            .name
            .strip_prefix(b"__start_")
            .or_else(|| s.name.strip_prefix(b"__stop_"))
            .is_some_and(|section| self.named.contains_key(section));
        Ok(match def.rank {
            WEAK | STRONG => {
                let d = self
                    .file(def.file)?
                    .symbols
                    .get(def.sym as usize)
                    .ok_or_else(cut)?;
                in_section(def.file, d)
            }
            COMMON => To::Common(*self.common_of.get(s.name).ok_or_else(cut)?),
            _ if start_stop | linker_defined(s.name) => To::Linker(s.name),
            UNDEF_WEAK => To::Weak,
            _ => return Err(format!("{} is undefined", String::from_utf8_lossy(s.name))),
        })
    }

    /// Keeps section `sec` of object `file`, and what it keeps.
    fn mark(&mut self, file: u32, sec: u32) -> Result<(), String> {
        let obj = self.file(file)?;
        let live = self
            .live
            .get(file as usize)
            .and_then(|l| l.get(sec as usize))
            .ok_or_else(cut)?;
        // Most relocations reach a section that is already kept, which needs
        // no look at the discarded groups.
        if *live {
            return Ok(());
        }
        let wanted = obj
            .sections
            .get(sec as usize)
            .is_some_and(|s| s.out.is_some())
            & !self.discarded(file, sec);
        if wanted {
            #[expect(clippy::indexing_slicing, reason = "read just above")]
            {
                self.live[file as usize][sec as usize] = true;
            }
            self.work.push((file, sec));
            let from = obj.linked.partition_point(|&(_, to)| to < sec);
            let children = obj.linked.iter().skip(from);
            for &(child, _) in children.take_while(|&&(_, to)| to == sec) {
                self.mark(file, child)?;
            }
        }
        Ok(())
    }

    /// Keeps every section reached from the roots.
    fn collect(&mut self) -> Result<(), String> {
        self.live = self
            .files
            .iter()
            .map(|o| vec![false; o.sections.len()])
            .collect();
        let start = self.global(b"_start").ok_or("nothing defines _start")?;
        let entry = self.resolve_symbol(start.file, start.sym)?;
        self.reach(entry)?;
        for f in 0..self.files.len() as u32 {
            let obj = self.file(f)?;
            for (i, s) in obj.sections.iter().enumerate() {
                let root = matches!(
                    s.out,
                    Some(Out::InitArray | Out::FiniArray | Out::Init | Out::Fini)
                ) | (s.flags & SHF_GNU_RETAIN != 0);
                if root {
                    self.mark(f, i as u32)?;
                }
            }
        }
        while let Some((f, s)) = self.work.pop() {
            let obj = self.file(f)?;
            let sec = obj.sections.get(s as usize).ok_or_else(cut)?;
            for r in obj.relas(sec) {
                let to = self.resolved(f, r?.sym)?;
                self.reach(to)?;
            }
        }
        Ok(())
    }

    /// Keeps what `to` is in: its section, or every section `__start_X` or
    /// `__stop_X` names.
    fn reach(&mut self, to: To<'a>) -> Result<(), String> {
        match to {
            To::Sec(f, s, _) => self.mark(f, s),
            To::Linker(name) => {
                let section = name
                    .strip_prefix(b"__start_")
                    .or_else(|| name.strip_prefix(b"__stop_"))
                    .unwrap_or_default();
                let all = self.named.get(section).cloned().unwrap_or_default();
                all.into_iter().try_for_each(|(f, s)| self.mark(f, s))
            }
            To::Abs(_) | To::Common(_) | To::Weak => Ok(()),
        }
    }
}

/// Whether `kind` reads a GOT slot.
fn reads_got(machine: u16, kind: u32) -> bool {
    match machine {
        EM_AARCH64 => matches!(kind, R_AARCH64_ADR_GOT_PAGE | R_AARCH64_LD64_GOT_LO12_NC),
        _ => matches!(
            kind,
            R_X86_64_GOTPCREL | R_X86_64_GOTPCRELX | R_X86_64_REX_GOTPCRELX
        ),
    }
}

/// Whether the GOT page relocation `adrp`, with `ldr` the relocation after
/// it, loads an address in the image as `adrp xN, :got:s` and then
/// `ldr xN, [xN, :got_lo12:s]` on the next instruction. lld and mold rewrite
/// that pair as `adrp xN, s; add xN, xN, :lo12:s`, which needs no GOT slot
/// and no `RELATIVE` entry for one. `code` is the section's bytes.
///
/// The load must write the register the `adrp` set, so no later instruction
/// can read the GOT's page from it.
fn relaxes(machine: u16, code: &[u8], adrp: &Rela, ldr: Option<&Rela>, to: To<'_>) -> bool {
    let pair = ldr.is_some_and(|l| {
        (l.kind == R_AARCH64_LD64_GOT_LO12_NC)
            & (l.offset == adrp.offset + 4)
            & (l.sym == adrp.sym)
            & (l.addend == adrp.addend)
    });
    // A word past the section's end reads as 0, which is neither instruction.
    let a = u32_at(code, adrp.offset as usize).unwrap_or(0);
    let l = u32_at(code, adrp.offset as usize + 4).unwrap_or(0);
    let rd = a & 0x1f;
    let one_register = (a & 0x9f00_0000 == 0x9000_0000)
        & (l & 0xffc0_0000 == 0xf940_0000)
        & (l & 0x1f == rd)
        & ((l >> 5) & 0x1f == rd);
    (machine == EM_AARCH64)
        & (adrp.kind == R_AARCH64_ADR_GOT_PAGE)
        & pair
        & one_register
        & matches!(to, To::Sec(..) | To::Common(_) | To::Linker(_))
}

/// `add x0, x0, #0`, 64-bit, with its registers and immediate cleared.
const ADD_IMM: u32 = 0x9100_0000;

/// Whether `kind` writes an absolute address.
fn absolute(machine: u16, kind: u32) -> bool {
    match machine {
        EM_AARCH64 => kind == R_AARCH64_ABS64,
        _ => kind == R_X86_64_64,
    }
}

/// Whether a word holding `to` moves with the program, so needs an
/// `R_*_RELATIVE` entry.
fn moves(to: To<'_>) -> bool {
    !matches!(to, To::Abs(_) | To::Weak)
}

/// An `init_array` section's priority: its name's number, or after all of
/// them.
fn priority(name: &[u8]) -> u64 {
    name.rsplit(|&c| c == b'.')
        .next()
        .and_then(|n| std::str::from_utf8(n).ok())
        .and_then(|n| n.parse().ok())
        .unwrap_or(65536)
}

const NOT_PLACED: u64 = u64::MAX;

impl<'a> Link<'a> {
    /// Gives each global that's common a place in `.bss`.
    fn place_commons(&mut self) -> Result<(), String> {
        for f in 0..self.files.len() as u32 {
            let obj = self.file(f)?;
            let globals = obj.symbols.iter().enumerate().skip(obj.first_global);
            for (i, s) in globals.filter(|(_, s)| s.shndx == SHN_COMMON) {
                let def = self.global(s.name);
                if def.is_some_and(|d| d.rank == COMMON && (d.file, d.sym) == (f, i as u32)) {
                    self.common_of.insert(s.name, self.commons.len() as u32);
                    self.commons.push((s.name, s.size, s.value.max(1)));
                }
            }
        }
        Ok(())
    }

    /// The order objects are laid out in: the crt head, the program's units,
    /// the members pulled, then `crtendS.o` and `crtn.o`.
    fn layout_order(&self, units: usize) -> Vec<u32> {
        let tail = 3 + units as u32;
        let n = self.files.len() as u32;
        (0..tail)
            .chain(tail + 2..n)
            .chain([tail, tail + 1])
            .collect()
    }

    /// Groups the kept sections into output sections, in the executable's
    /// order, and finds the GOT's slots and the number of `RELATIVE` entries.
    fn group(&mut self, units: usize) -> Result<(), String> {
        let mut index: HashMap<(Out, &'a [u8]), usize> = HashMap::default();
        let mut placed: Vec<Placed<'a>> = Vec::new();
        let mut at = |out: Out, name: &'a [u8], placed: &mut Vec<Placed<'a>>| -> usize {
            *index.entry((out, name)).or_insert_with(|| {
                placed.push(Placed {
                    out,
                    name,
                    pieces: Vec::new(),
                    align: 1,
                    addr: 0,
                    offset: 0,
                    size: 0,
                });
                placed.len() - 1
            })
        };
        for out in [Out::RelaDyn, Out::EhFrame, Out::Dynamic, Out::Got] {
            at(out, out.name(), &mut placed);
        }
        for f in self.layout_order(units) {
            let obj = self.file(f)?;
            for (i, sec) in obj.sections.iter().enumerate() {
                let live = self
                    .live
                    .get(f as usize)
                    .and_then(|l| l.get(i))
                    .copied()
                    .unwrap_or(false);
                if let Some(out) = sec.out.filter(|_| live) {
                    let name = if out == Out::Named {
                        sec.name
                    } else {
                        out.name()
                    };
                    let p = at(out, name, &mut placed);
                    let p = placed.get_mut(p).ok_or_else(cut)?;
                    p.pieces.push((f, i as u32));
                    p.align = p.align.max(sec.align);
                }
            }
        }
        let p = at(Out::Bss, Out::Bss.name(), &mut placed);
        let p = placed.get_mut(p).ok_or_else(cut)?;
        for (i, &(_, _, align)) in self.commons.iter().enumerate() {
            p.pieces.push((u32::MAX, i as u32));
            p.align = p.align.max(align);
        }
        placed.sort_by_key(|p| p.out);
        for p in &mut placed {
            if matches!(p.out, Out::InitArray | Out::FiniArray) {
                let files = &self.files;
                p.pieces.sort_by_cached_key(|&(f, s)| {
                    files
                        .get(f as usize)
                        .and_then(|o| o.sections.get(s as usize))
                        .map_or(65536, |s| priority(s.name))
                });
            }
        }
        // The GOT's slots, and the words that move with the program.
        let mut relative = 0usize;
        let mut relocations = 0;
        for p in &placed {
            for &(f, s) in p.pieces.iter().filter(|(f, _)| *f != u32::MAX) {
                let obj = self.file(f)?;
                let sec = obj.sections.get(s as usize).ok_or_else(cut)?;
                // From the section's start: a zero-filled one has no bytes in
                // its object, and no relocations either.
                let code = obj.bytes.get(sec.offset..).unwrap_or_default();
                let mut relas = obj.relas(sec).peekable();
                while let Some(r) = relas.next() {
                    let r = r?;
                    relocations += 1;
                    if reads_got(self.machine, r.kind) {
                        let to = self.target(f, r.sym)?;
                        let next = relas.peek().and_then(|n| n.as_ref().ok());
                        let relaxed = relaxes(self.machine, code, &r, next, to);
                        // The pair's load is counted here and needs no slot.
                        relocations += u64::from(relas.next_if(|_| relaxed).is_some());
                        if (!relaxed).then(|| self.got_slot(to)) == Some(None) {
                            self.got.insert(to, 8 * self.got_order.len() as u64);
                            self.got_order.push(to);
                            relative += usize::from(moves(to));
                        }
                    } else {
                        let moving = absolute(self.machine, r.kind) & moves(self.target(f, r.sym)?);
                        ((sec.flags & SHF_WRITE != 0) | !moving)
                            .then_some(())
                            .ok_or_else(|| {
                                format!(
                                    "an absolute address in the read-only section {}",
                                    String::from_utf8_lossy(sec.name)
                                )
                            })?;
                        relative += usize::from(moving);
                    }
                }
            }
        }
        self.relative = relative;
        self.relocations = relocations;
        self.placed = placed;
        Ok(())
    }

    fn piece_size(&self, (f, s): (u32, u32)) -> Result<(u64, u64), String> {
        if f == u32::MAX {
            let &(_, size, align) = self.commons.get(s as usize).ok_or_else(cut)?;
            return Ok((size, align));
        }
        let sec = self.file(f)?.sections.get(s as usize).ok_or_else(cut)?;
        Ok((sec.size, sec.align))
    }

    /// Gives every output section and input section its address and file
    /// offset; returns the end of the program's bytes in the file.
    fn lay_out(&mut self, page: u64, headers: u64) -> Result<Layout, String> {
        self.addr = self
            .files
            .iter()
            .map(|o| vec![NOT_PLACED; o.sections.len()])
            .collect();
        let mut commons = vec![NOT_PLACED; self.commons.len()];
        let tls_align = self
            .placed
            .iter()
            .filter(|p| matches!(p.out, Out::TData | Out::TBss))
            .map(|p| p.align)
            .max();
        let (mut off, mut addr) = (headers, headers);
        let mut segment = 0;
        let mut segments = [(0u64, 0u64, 0u64, 0u64); 3];
        let mut tls: Option<(u64, u64, u64)> = None;
        let synthetic = [
            (Out::RelaDyn, 24 * self.relative as u64),
            (Out::EhFrame, 4),
            (Out::Dynamic, 16 * 6),
            (Out::Got, 8 * self.got_order.len() as u64),
        ];
        for i in 0..self.placed.len() {
            let p = self.placed.get(i).ok_or_else(cut)?;
            let (out, pieces) = (p.out, p.pieces.clone());
            let mut align = p.align;
            if let Some(size) = synthetic.iter().find(|(o, _)| *o == out).map(|&(_, s)| s) {
                align = 8;
                let place = self.placed.get_mut(i).ok_or_else(cut)?;
                place.size = size;
            }
            if matches!(out, Out::TData | Out::TBss) && tls.is_none() {
                align = align.max(tls_align.unwrap_or(1));
            }
            while segment < out.segment() {
                let s = segments.get_mut(segment).ok_or_else(cut)?;
                (s.2, s.3) = (off, addr);
                segment += 1;
                addr = align_up(addr, page)? + off % page;
                let s = segments.get_mut(segment).ok_or_else(cut)?;
                (s.0, s.1) = (off, addr);
            }
            let before = addr;
            let pad = align_up(addr, align)? - addr;
            addr += pad;
            if out.in_file() {
                off += pad;
            }
            let (start, start_off) = (addr, off);
            for piece in pieces {
                let (size, a) = self.piece_size(piece)?;
                let pad = align_up(addr, a)? - addr;
                addr += pad;
                let slot = match piece {
                    (u32::MAX, c) => commons.get_mut(c as usize),
                    (f, s) => self
                        .addr
                        .get_mut(f as usize)
                        .and_then(|v| v.get_mut(s as usize)),
                };
                *slot.ok_or_else(cut)? = addr;
                addr += size;
            }
            let place = self.placed.get_mut(i).ok_or_else(cut)?;
            place.size = place.size.max(addr - start);
            addr = start + place.size;
            (place.addr, place.offset, place.align) = (start, start_off, align);
            if out.in_file() {
                off = start_off + place.size;
            }
            if matches!(out, Out::TData | Out::TBss) {
                let (s, _, a) = tls.unwrap_or((start, 0, align));
                tls = Some((s, addr - s, a));
            }
            // `.tbss` takes no room in the segment, its alignment's padding
            // included: what follows must keep its address and offset apart
            // by the segment's own distance.
            if out == Out::TBss {
                addr = before;
            }
        }
        let s = segments.get_mut(segment).ok_or_else(cut)?;
        (s.2, s.3) = (off, addr);
        for later in segment + 1..3 {
            let addr = align_up(addr, page)? + off % page;
            *segments.get_mut(later).ok_or_else(cut)? = (off, addr, off, addr);
        }
        self.tls = tls.unwrap_or((0, 0, 1));
        // `.bss` ends the writable segment's memory, not its file bytes.
        let file_end = self
            .placed
            .iter()
            .filter(|p| p.out.segment() == 2 && p.out.in_file())
            .map(|p| p.addr + p.size)
            .max();
        let rw = segments.get_mut(2).ok_or_else(cut)?;
        let rw_file = file_end.map_or(0, |e| e.saturating_sub(rw.1));
        Ok(Layout {
            segments,
            rw_file,
            end: off,
            commons,
        })
    }
}

/// Where the segments are: each one's file offset and address at its start
/// and end.
struct Layout {
    segments: [(u64, u64, u64, u64); 3],
    /// The writable segment's bytes in the file.
    rw_file: u64,
    /// The end of the program's bytes in the file.
    end: u64,
    commons: Vec<u64>,
}

/// Whether `v` fits in a signed field of `bits` bits.
fn fits(v: i64, bits: u32) -> bool {
    buri_kernel::elf64::fits_signed(v, bits)
}

fn far(kind: u32) -> String {
    format!("a relocation of type {kind} is out of range")
}

fn put32(buf: &mut [u8], at: usize, v: u32) -> Result<(), String> {
    buf.get_mut(at..at + 4)
        .ok_or_else(cut)?
        .copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put64(buf: &mut [u8], at: usize, v: u64) -> Result<(), String> {
    buf.get_mut(at..at + 8)
        .ok_or_else(cut)?
        .copy_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put(buf: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), String> {
    buf.get_mut(at..at + bytes.len())
        .ok_or_else(cut)?
        .copy_from_slice(bytes);
    Ok(())
}

/// A signed 32-bit field.
fn put_i32(buf: &mut [u8], at: usize, v: i64, kind: u32) -> Result<(), String> {
    fits(v, 32).then_some(()).ok_or_else(|| far(kind))?;
    put32(buf, at, v as u32)
}

/// An instruction with `mask`'s bits replaced by `bits`.
fn patch(buf: &mut [u8], at: usize, mask: u32, bits: u32) -> Result<(), String> {
    let insn = u32_at(buf, at)?;
    put32(buf, at, buri_kernel::elf64::patch_bits(insn, mask, bits))
}

impl<'a> Link<'a> {
    /// The address a linker-defined symbol stands for.
    fn linker(&self, name: &[u8], layout: &Layout) -> Result<u64, String> {
        let out = |o: Out| self.placed.iter().find(|p| p.out == o);
        let start_end =
            |o: Out, end: bool| out(o).map_or(0, |p| p.addr + if end { p.size } else { 0 });
        let [_, (_, _, _, text_end), (_, rw, _, rw_end)] = layout.segments;
        Ok(match name {
            b"_DYNAMIC" => start_end(Out::Dynamic, false),
            b"_GLOBAL_OFFSET_TABLE_" => start_end(Out::Got, false),
            b"__init_array_start" => start_end(Out::InitArray, false),
            b"__init_array_end" => start_end(Out::InitArray, true),
            b"__fini_array_start" => start_end(Out::FiniArray, false),
            b"__fini_array_end" => start_end(Out::FiniArray, true),
            b"__ehdr_start" | b"__executable_start" => 0,
            b"_end" | b"end" => rw_end,
            b"_etext" | b"etext" => text_end,
            b"_edata" | b"edata" => rw + layout.rw_file,
            b"__bss_start" => out(Out::Bss).map_or(rw + layout.rw_file, |p| p.addr),
            _ => {
                let (section, end) = match name.strip_prefix(b"__start_") {
                    Some(s) => (s, false),
                    None => (name.strip_prefix(b"__stop_").ok_or_else(cut)?, true),
                };
                let p = self
                    .placed
                    .iter()
                    .find(|p| (p.name == section) & (p.out == Out::Named));
                p.map_or(0, |p| p.addr + if end { p.size } else { 0 })
            }
        })
    }

    fn value(&self, to: To<'_>, layout: &Layout) -> Result<u64, String> {
        let placed = |v: Option<&u64>, name: &[u8]| -> Result<u64, String> {
            v.copied().filter(|&a| a != NOT_PLACED).ok_or_else(|| {
                format!(
                    "a kept section reaches {}, which isn't kept",
                    String::from_utf8_lossy(name)
                )
            })
        };
        Ok(match to {
            To::Sec(f, s, v) => {
                let at = self.addr.get(f as usize).and_then(|a| a.get(s as usize));
                match at.filter(|&&a| a != NOT_PLACED) {
                    Some(a) => a + v,
                    // An `.eh_frame` is left out, and what reaches it reaches
                    // the empty one in its place.
                    None => {
                        self.names_read.set(self.names_read.get() + 1);
                        let name = self
                            .file(f)?
                            .sections
                            .get(s as usize)
                            .map_or(&b""[..], |s| s.name);
                        let eh_frame = (name == b".eh_frame")
                            .then(|| self.placed.iter().find(|p| p.out == Out::EhFrame))
                            .flatten();
                        match eh_frame {
                            Some(empty) => empty.addr,
                            None => placed(at, name)? + v,
                        }
                    }
                }
            }
            To::Abs(v) => v,
            To::Common(c) => placed(layout.commons.get(c as usize), b"a common symbol")?,
            To::Linker(name) => self.linker(name, layout)?,
            To::Weak => 0,
        })
    }

    /// The offset from the thread pointer of the thread-local at `v`.
    fn tp_offset(&self, v: u64) -> Result<i64, String> {
        let (start, size, align) = self.tls;
        Ok(match self.machine {
            EM_AARCH64 => (align_up(16, align)? + v - start) as i64,
            _ => v.wrapping_sub(start).wrapping_sub(align_up(size, align)?) as i64,
        })
    }

    /// Copies every kept section into `buf` and applies its relocations;
    /// returns the `RELATIVE` entries, as place and value. They come in
    /// address order where each section's relocations are in the order of
    /// their places, as a compiler writes them; a loader needs no order.
    fn apply(
        &self,
        buf: &mut [u8],
        layout: &Layout,
        got_addr: u64,
    ) -> Result<Vec<(u64, u64)>, String> {
        let mut relative = Vec::with_capacity(self.relative);
        for p in self.placed.iter().filter(|p| p.out.in_file()) {
            // The GOT's slots, in their place among the sections.
            let got: &[To<'a>] = if p.out == Out::Got {
                &self.got_order
            } else {
                &[]
            };
            for (i, &to) in got.iter().enumerate() {
                let place = got_addr + 8 * i as u64;
                let v = self.value(to, layout)?;
                put64(buf, (p.offset + 8 * i as u64) as usize, v)?;
                if moves(to) {
                    relative.push((place, v));
                }
            }
            for &(f, s) in p.pieces.iter().filter(|(f, _)| *f != u32::MAX) {
                let obj = self.file(f)?;
                let sec = obj.sections.get(s as usize).ok_or_else(cut)?;
                let addr = self.value(To::Sec(f, s, 0), layout)?;
                let base = (p.offset + addr - p.addr) as usize;
                let code = span(obj.bytes, sec.offset, sec.size as usize)?;
                put(buf, base, code)?;
                let mut relas = obj.relas(sec).peekable();
                while let Some(r) = relas.next() {
                    let r = r?;
                    let to = self.target(f, r.sym)?;
                    let place = addr + r.offset;
                    let at = base + r.offset as usize;
                    let s_a = self.value(to, layout)?.wrapping_add(r.addend as u64);
                    let next = relas.peek().and_then(|n| n.as_ref().ok());
                    let relaxed = relaxes(self.machine, code, &r, next, to);
                    // A relaxed pair is `adrp xN, s` and then, in place of
                    // the load, `add xN, xN, :lo12:s`.
                    let kind = r.kind
                        ^ ((r.kind ^ R_AARCH64_ADR_PREL_PG_HI21)
                            & 0u32.wrapping_sub(u32::from(relaxed)));
                    relas
                        .next_if(|_| relaxed)
                        .map(|_| -> Result<bool, String> {
                            let ldr = u32_at(buf, at + 4)?;
                            put32(buf, at + 4, ADD_IMM | (ldr & 0x3ff))?;
                            let add = R_AARCH64_ADD_ABS_LO12_NC;
                            self.aarch64(buf, at + 4, add, to, s_a, place + 4, None)
                        })
                        .transpose()?;
                    let got = reads_got(self.machine, kind)
                        .then(|| self.got_slot(to))
                        .flatten()
                        .map(|g| got_addr + g);
                    let skip = match self.machine {
                        EM_AARCH64 => self.aarch64(buf, at, kind, to, s_a, place, got)?,
                        _ => self.x86_64(buf, at, r.kind, s_a, r.addend, place, got)?,
                    };
                    if absolute(self.machine, r.kind) & moves(to) {
                        relative.push((place, s_a));
                    }
                    if skip {
                        relas.next();
                    }
                }
            }
        }
        Ok(relative)
    }

    #[expect(clippy::too_many_arguments, reason = "one relocation's terms")]
    fn aarch64(
        &self,
        buf: &mut [u8],
        at: usize,
        kind: u32,
        to: To<'_>,
        s_a: u64,
        place: u64,
        got: Option<u64>,
    ) -> Result<bool, String> {
        let page = |v: u64| v & !0xfff;
        let weak = to == To::Weak;
        // An undefined weak branch goes to the next instruction.
        let branch = |plus: u64| {
            if weak {
                plus as i64
            } else {
                s_a.wrapping_sub(place) as i64
            }
        };
        // Code reaches an undefined weak symbol through the GOT, or by a
        // branch; anything else is left to the linker.
        let pc = || -> Result<i64, String> {
            (!weak)
                .then(|| s_a.wrapping_sub(place) as i64)
                .ok_or_else(|| {
                    format!("a relocation of type {kind} reaches an undefined weak symbol")
                })
        };
        let adr = |buf: &mut [u8], v: i64| -> Result<(), String> {
            let insn = u32_at(buf, at)?;
            let patched = buri_kernel::elf64::patch_adr_imm21(insn, v).ok_or_else(|| far(kind))?;
            put32(buf, at, patched)
        };
        let lo12 = |buf: &mut [u8], v: u64, shift: u32| -> Result<(), String> {
            let insn = u32_at(buf, at)?;
            let patched =
                buri_kernel::elf64::patch_lo12_nc(insn, v, shift).ok_or_else(|| far(kind))?;
            put32(buf, at, patched)
        };
        let tls = |v: u64| -> Result<u64, String> {
            let off = self.tp_offset(v)?;
            (0..1 << 32)
                .contains(&off)
                .then_some(off as u64)
                .ok_or_else(|| far(kind))
        };
        match kind {
            R_AARCH64_NONE => {}
            R_AARCH64_ABS64 => put64(buf, at, s_a)?,
            R_AARCH64_ABS32 => {
                u32::try_from(s_a)
                    .ok()
                    .or_else(|| i32::try_from(s_a as i64).ok().map(|v| v as u32))
                    .ok_or_else(|| far(kind))?;
                put32(buf, at, s_a as u32)?;
            }
            R_AARCH64_PREL64 => put64(buf, at, pc()? as u64)?,
            R_AARCH64_PREL32 => put_i32(buf, at, pc()?, kind)?,
            R_AARCH64_ADR_PREL_LO21 => {
                let v = pc()?;
                fits(v, 21).then_some(()).ok_or_else(|| far(kind))?;
                adr(buf, v)?;
            }
            R_AARCH64_ADR_PREL_PG_HI21 => {
                pc()?;
                let v = page(s_a).wrapping_sub(page(place)) as i64 >> 12;
                fits(v, 21).then_some(()).ok_or_else(|| far(kind))?;
                adr(buf, v)?;
            }
            R_AARCH64_ADD_ABS_LO12_NC | R_AARCH64_LDST8_ABS_LO12_NC => lo12(buf, s_a, 0)?,
            R_AARCH64_LDST16_ABS_LO12_NC => lo12(buf, s_a, 1)?,
            R_AARCH64_LDST32_ABS_LO12_NC => lo12(buf, s_a, 2)?,
            R_AARCH64_LDST64_ABS_LO12_NC => lo12(buf, s_a, 3)?,
            R_AARCH64_LDST128_ABS_LO12_NC => lo12(buf, s_a, 4)?,
            R_AARCH64_CALL26 | R_AARCH64_JUMP26 => {
                let v = branch(4);
                fits(v, 28).then_some(()).ok_or_else(|| far(kind))?;
                patch(buf, at, 0x03ff_ffff, (v >> 2) as u32)?;
            }
            R_AARCH64_CONDBR19 => {
                let v = branch(4);
                fits(v, 21).then_some(()).ok_or_else(|| far(kind))?;
                patch(buf, at, 0x7ffff << 5, ((v >> 2) as u32) << 5)?;
            }
            R_AARCH64_TSTBR14 => {
                let v = branch(4);
                fits(v, 16).then_some(()).ok_or_else(|| far(kind))?;
                patch(buf, at, 0x3fff << 5, ((v >> 2) as u32) << 5)?;
            }
            R_AARCH64_ADR_GOT_PAGE => {
                let v = page(got.ok_or_else(cut)?).wrapping_sub(page(place)) as i64 >> 12;
                fits(v, 21).then_some(()).ok_or_else(|| far(kind))?;
                adr(buf, v)?;
            }
            R_AARCH64_LD64_GOT_LO12_NC => lo12(buf, got.ok_or_else(cut)?, 3)?,
            // Thread-locals, relaxed to the local-exec model: a descriptor
            // call becomes `movz x0; movk x0; nop; nop`, and a GOT load of
            // the offset `movz; movk` of it.
            R_AARCH64_TLSDESC_ADR_PAGE21 => {
                let v = tls(s_a)?;
                put32(buf, at, 0xd2a0_0000 | (((v >> 16) as u32 & 0xffff) << 5))?;
            }
            R_AARCH64_TLSDESC_LD64_LO12 => {
                let v = tls(s_a)?;
                put32(buf, at, 0xf280_0000 | ((v as u32 & 0xffff) << 5))?;
            }
            R_AARCH64_TLSDESC_ADD_LO12 | R_AARCH64_TLSDESC_CALL => put32(buf, at, 0xd503_201f)?,
            R_AARCH64_TLSIE_ADR_GOTTPREL_PAGE21 => {
                let reg = u32_at(buf, at)? & 31;
                let v = tls(s_a)?;
                put32(
                    buf,
                    at,
                    0xd2a0_0000 | reg | (((v >> 16) as u32 & 0xffff) << 5),
                )?;
            }
            R_AARCH64_TLSIE_LD64_GOTTPREL_LO12_NC => {
                let reg = u32_at(buf, at)? & 31;
                let v = tls(s_a)?;
                put32(buf, at, 0xf280_0000 | reg | ((v as u32 & 0xffff) << 5))?;
            }
            R_AARCH64_TLSLE_ADD_TPREL_HI12 => {
                let v = tls(s_a)?;
                buri_kernel::elf64::fits_unsigned(v, 24)
                    .then_some(())
                    .ok_or_else(|| far(kind))?;
                patch(buf, at, 0xfff << 10, ((v >> 12) as u32 & 0xfff) << 10)?;
            }
            R_AARCH64_TLSLE_ADD_TPREL_LO12_NC => {
                patch(buf, at, 0xfff << 10, (tls(s_a)? as u32 & 0xfff) << 10)?
            }
            _ => {
                return Err(format!(
                    "a relocation of type {kind} isn't written directly"
                ));
            }
        }
        Ok(false)
    }

    /// Applies one x86-64 relocation; true when it consumed the next one too.
    #[expect(clippy::too_many_arguments, reason = "one relocation's terms")]
    fn x86_64(
        &self,
        buf: &mut [u8],
        at: usize,
        kind: u32,
        s_a: u64,
        addend: i64,
        place: u64,
        got: Option<u64>,
    ) -> Result<bool, String> {
        let pc = |v: u64| v.wrapping_sub(place) as i64;
        match kind {
            R_X86_64_NONE => {}
            R_X86_64_64 => put64(buf, at, s_a)?,
            R_X86_64_PC32 | R_X86_64_PLT32 => put_i32(buf, at, pc(s_a), kind)?,
            R_X86_64_PC64 => put64(buf, at, pc(s_a) as u64)?,
            R_X86_64_GOTPCREL | R_X86_64_GOTPCRELX | R_X86_64_REX_GOTPCRELX => {
                put_i32(
                    buf,
                    at,
                    pc(got.ok_or_else(cut)?.wrapping_add(addend as u64)),
                    kind,
                )?;
            }
            // Thread-locals, relaxed to the local-exec model as lld relaxes
            // them: a `__tls_get_addr` call becomes a read of `%fs:0`.
            R_X86_64_TLSGD => {
                let lea = at.checked_sub(4).ok_or_else(cut)?;
                ((span(buf, lea, 4)? == [0x66, 0x48, 0x8d, 0x3d])
                    & (span(buf, at + 4, 4)? == [0x66, 0x66, 0x48, 0xe8]))
                .then_some(())
                .ok_or("a general-dynamic thread-local access isn't the usual sequence")?;
                put(
                    buf,
                    lea,
                    &[0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0, 0x48, 0x8d, 0x80],
                )?;
                put_i32(buf, at + 8, self.tp_offset(s_a.wrapping_add(4))?, kind)?;
                return Ok(true);
            }
            R_X86_64_TLSLD => {
                let lea = at.checked_sub(3).ok_or_else(cut)?;
                ((span(buf, lea, 3)? == [0x48, 0x8d, 0x3d]) & (span(buf, at + 4, 1)? == [0xe8]))
                    .then_some(())
                    .ok_or("a local-dynamic thread-local access isn't the usual sequence")?;
                put(
                    buf,
                    lea,
                    &[0x66, 0x66, 0x66, 0x64, 0x48, 0x8b, 0x04, 0x25, 0, 0, 0, 0],
                )?;
                return Ok(true);
            }
            R_X86_64_DTPOFF32 | R_X86_64_TPOFF32 => put_i32(buf, at, self.tp_offset(s_a)?, kind)?,
            R_X86_64_DTPOFF64 => put64(buf, at, self.tp_offset(s_a)? as u64)?,
            R_X86_64_GOTTPOFF => {
                let op = at.checked_sub(3).ok_or_else(cut)?;
                let [rex, mov, modrm] = bytes_at::<3>(buf, op)?;
                (matches!(rex, 0x48 | 0x4c) & (mov == 0x8b))
                    .then_some(())
                    .ok_or("an initial-exec thread-local access isn't a mov")?;
                // REX.R, which named the register, becomes REX.B.
                let rex = 0x48 | ((rex & 4) >> 2);
                put(buf, op, &[rex, 0xc7, 0xc0 | ((modrm >> 3) & 7)])?;
                put_i32(buf, at, self.tp_offset(s_a.wrapping_add(4))?, kind)?;
            }
            _ => {
                return Err(format!(
                    "a relocation of type {kind} isn't written directly"
                ));
            }
        }
        Ok(false)
    }
}

/// A symbol of the executable's `.symtab`.
struct OutSym<'a> {
    name: &'a [u8],
    info: u8,
    other: u8,
    shndx: u16,
    value: u64,
    size: u64,
}

/// A string table, each string once.
#[derive(Default)]
struct Strings<'a> {
    bytes: Vec<u8>,
    at: HashMap<&'a [u8], u32>,
}

impl<'a> Strings<'a> {
    fn add(&mut self, s: &'a [u8]) -> u32 {
        if self.bytes.is_empty() {
            self.bytes.push(0);
        }
        if s.is_empty() {
            return 0;
        }
        let bytes = &mut self.bytes;
        *self.at.entry(s).or_insert_with(|| {
            let at = bytes.len() as u32;
            bytes.extend_from_slice(s);
            bytes.push(0);
            at
        })
    }
}

const STV_INTERNAL: u8 = 1;
const STV_HIDDEN: u8 = 2;

impl<'a> Link<'a> {
    /// The executable's symbols: the objects' named locals, then the globals
    /// each defines, a hidden one as a local.
    fn symbols(&self, layout: &Layout) -> Result<(Vec<OutSym<'a>>, usize), String> {
        let mut section_of: HashMap<(u32, u32), u16> = HashMap::default();
        let mut bss = 0;
        for (i, p) in self.placed.iter().enumerate() {
            let index = u16::try_from(i + 1).map_err(|_| "too many sections".to_string())?;
            for &piece in &p.pieces {
                section_of.insert(piece, index);
            }
            if p.out == Out::Bss {
                bss = index;
            }
        }
        let tls = self.tls.0;
        let mut locals = vec![OutSym {
            name: b"",
            info: 0,
            other: 0,
            shndx: 0,
            value: 0,
            size: 0,
        }];
        let mut globals = Vec::new();
        // The symbols that won their name, read off the globals once rather
        // than each looked up by name.
        let mut won: Vec<Vec<bool>> = self
            .files
            .iter()
            .map(|o| vec![false; o.symbols.len()])
            .collect();
        for d in self.globals.values().filter(|d| d.rank >= COMMON) {
            let slot = won
                .get_mut(d.file as usize)
                .and_then(|w| w.get_mut(d.sym as usize));
            *slot.ok_or_else(cut)? = true;
        }
        for f in self.layout_order(
            self.files.len() - self.lib.head.len() - self.lib.tail.len() - self.pulled.len(),
        ) {
            let obj = self.file(f)?;
            let won = won.get(f as usize).ok_or_else(cut)?;
            for (i, s) in obj.symbols.iter().enumerate().skip(1) {
                let global = i >= obj.first_global;
                let wins = won.get(i).copied().unwrap_or(false);
                let named = !s.name.is_empty()
                    && !matches!(s.kind(), STT_SECTION | STT_FILE)
                    && !s.name.starts_with(b".L")
                    && !s.name.starts_with(b"$");
                if !named || (global && !wins) {
                    continue;
                }
                let (shndx, value) = match s.shndx {
                    SHN_ABS => (SHN_ABS as u16, s.value),
                    SHN_COMMON => {
                        let c = *self.common_of.get(s.name).ok_or_else(cut)?;
                        (
                            bss,
                            layout.commons.get(c as usize).copied().ok_or_else(cut)?,
                        )
                    }
                    n => match section_of.get(&(f, n)) {
                        Some(&index) => (index, self.value(To::Sec(f, n, s.value), layout)?),
                        None => continue,
                    },
                };
                let value = if s.kind() == STT_TLS {
                    value - tls
                } else {
                    value
                };
                let hidden = matches!(s.other & 3, STV_HIDDEN | STV_INTERNAL);
                let info = if hidden { s.kind() } else { s.info };
                let sym = OutSym {
                    name: s.name,
                    info,
                    other: s.other,
                    shndx,
                    value,
                    size: s.size,
                };
                if global && !hidden {
                    globals.push(sym);
                } else {
                    locals.push(sym);
                }
            }
        }
        let first_global = locals.len();
        locals.append(&mut globals);
        Ok((locals, first_global))
    }
}

/// The executable's ELF header, at the start of `buf`.
fn header(
    buf: &mut [u8],
    machine: u16,
    entry: u64,
    phnum: u16,
    shoff: u64,
    shnum: u16,
    shstrndx: u16,
) -> Result<(), String> {
    put(buf, 0, b"\x7fELF\x02\x01\x01")?;
    put(buf, 16, &ET_DYN.to_le_bytes())?;
    put(buf, 18, &machine.to_le_bytes())?;
    put32(buf, 20, 1)?;
    put64(buf, 24, entry)?;
    put64(buf, 32, 64)?;
    put64(buf, 40, shoff)?;
    put(buf, 52, &64u16.to_le_bytes())?;
    put(buf, 54, &56u16.to_le_bytes())?;
    put(buf, 56, &phnum.to_le_bytes())?;
    put(buf, 58, &64u16.to_le_bytes())?;
    put(buf, 60, &shnum.to_le_bytes())?;
    put(buf, 62, &shstrndx.to_le_bytes())
}

/// One program header: type, flags, offset, address, file and memory size,
/// alignment.
fn program_header(
    buf: &mut [u8],
    at: usize,
    h: (u32, u32, u64, u64, u64, u64, u64),
) -> Result<(), String> {
    let (kind, flags, offset, addr, filesz, memsz, align) = h;
    put32(buf, at, kind)?;
    put32(buf, at + 4, flags)?;
    for (i, v) in [offset, addr, addr, filesz, memsz, align]
        .into_iter()
        .enumerate()
    {
        put64(buf, at + 8 + 8 * i, v)?;
    }
    Ok(())
}

/// One section header: name, type, flags, address, offset, size, link,
/// info, alignment, entry size.
fn section_header(
    buf: &mut [u8],
    at: usize,
    h: (u32, u32, u64, u64, u64, u64, u32, u32, u64, u64),
) -> Result<(), String> {
    let (name, kind, flags, addr, offset, size, link, info, align, entsize) = h;
    put32(buf, at, name)?;
    put32(buf, at + 4, kind)?;
    put64(buf, at + 8, flags)?;
    put64(buf, at + 16, addr)?;
    put64(buf, at + 24, offset)?;
    put64(buf, at + 32, size)?;
    put32(buf, at + 40, link)?;
    put32(buf, at + 44, info)?;
    put64(buf, at + 48, align)?;
    put64(buf, at + 56, entsize)
}

/// Links `objects`, a program's units for `target`, with the runtime, musl
/// and the unwinder from `source`, into the static PIE `out`.
pub fn link(
    target: Target,
    source: Source<'_>,
    objects: &[&[u8]],
    out: &Path,
) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    (target.platform == Platform::Linux)
        .then_some(())
        .ok_or("only a Linux program is written directly as ELF")?;
    let arch = target.arch.unwrap_or(if cfg!(target_arch = "x86_64") {
        Arch::X86_64
    } else {
        Arch::Arm64
    });
    let lib = library(arch, source)?;
    let machine = lib.machine;
    let page: u64 = if machine == EM_AARCH64 {
        0x10000
    } else {
        0x1000
    };
    let units = objects
        .iter()
        .map(|b| Obj::parse(b, machine))
        .collect::<Result<Vec<_>, _>>()?;
    let mut link = Link {
        lib,
        machine,
        files: lib.head.iter().chain(&units).chain(&lib.tail).collect(),
        globals: HashMap::default(),
        pending: Vec::new(),
        groups: HashMap::default(),
        discarded: crate::hash::Set::default(),
        pulled: HashMap::default(),
        named: HashMap::default(),
        commons: Vec::new(),
        common_of: HashMap::default(),
        targets: Vec::new(),
        live: Vec::new(),
        work: Vec::new(),
        addr: Vec::new(),
        placed: Vec::new(),
        got: HashMap::default(),
        got_order: Vec::new(),
        relative: 0,
        tls: (0, 0, 1),
        relocations: 0,
        lookups: std::cell::Cell::new(0),
        names_read: std::cell::Cell::new(0),
    };
    // The archive members a program pulls add about as many globals as its
    // own objects name, so twice those fits the table without growing it.
    let named: usize = link
        .files
        .iter()
        .map(|o| o.symbols.len().saturating_sub(o.first_global))
        .sum();
    link.globals.reserve(2 * named);
    for id in 0..link.files.len() as u32 {
        link.add(id)?;
    }
    link.resolve()?;
    link.place_commons()?;
    link.collect()?;
    link.group(units.len())?;
    // A program with no thread-locals gets an empty `PT_TLS`.
    let phnum: u16 = 7;
    let headers = 64 + 56 * u64::from(phnum);
    let layout = link.lay_out(page, headers)?;
    let (symbols, first_global) = link.symbols(&layout)?;

    let mut strtab = Strings::default();
    let names: Vec<u32> = symbols.iter().map(|s| strtab.add(s.name)).collect();
    let mut shstrtab = Strings::default();
    let section_names: Vec<u32> = link.placed.iter().map(|p| shstrtab.add(p.name)).collect();
    let tables = [
        shstrtab.add(b".symtab"),
        shstrtab.add(b".strtab"),
        shstrtab.add(b".shstrtab"),
    ];
    let symtab_off = align_up(layout.end, 8)?;
    let strtab_off = symtab_off + 24 * symbols.len() as u64;
    let shstrtab_off = strtab_off + strtab.bytes.len() as u64;
    let shoff = align_up(shstrtab_off + shstrtab.bytes.len() as u64, 8)?;
    let shnum = link.placed.len() + 4;
    let total = shoff + 64 * shnum as u64;

    let io = |e: std::io::Error| format!("cannot write {}: {e}", out.display());
    let _ = std::fs::remove_file(out);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(out)
        .map_err(io)?;
    // `RELATIVE` entries after one at a higher address.
    let mut disorder = 0u64;
    let mut write = || -> Result<(), String> {
        file.set_len(total).map_err(io)?;
        let mut buf = crate::build::direct::Mapped::new(&file, 0, total as usize).map_err(io)?;
        let buf: &mut [u8] = &mut buf;
        let find = |o: Out| link.placed.iter().find(|p| p.out == o).ok_or_else(cut);
        let (got, dynamic, rela) = (find(Out::Got)?, find(Out::Dynamic)?, find(Out::RelaDyn)?);
        let relative = link.apply(buf, &layout, got.addr)?;
        let rela_kind = if machine == EM_AARCH64 {
            R_AARCH64_RELATIVE
        } else {
            R_X86_64_RELATIVE
        };
        let mut last = 0;
        for (i, &(place, value)) in relative.iter().enumerate() {
            disorder += u64::from(place < last);
            last = place;
            let at = rela.offset as usize + 24 * i;
            put64(buf, at, place)?;
            put64(buf, at + 8, rela_kind)?;
            put64(buf, at + 16, value)?;
        }
        let entries = [
            (DT_RELA, rela.addr),
            (DT_RELASZ, rela.size),
            (DT_RELAENT, 24),
            (DT_RELACOUNT, relative.len() as u64),
            (DT_FLAGS_1, DF_1_PIE),
            (0, 0),
        ];
        for (i, (tag, value)) in entries.into_iter().enumerate() {
            put64(buf, dynamic.offset as usize + 16 * i, tag)?;
            put64(buf, dynamic.offset as usize + 16 * i + 8, value)?;
        }
        let start = link.global(b"_start").ok_or_else(cut)?;
        let entry = link.value(link.resolve_symbol(start.file, start.sym)?, &layout)?;
        header(
            buf,
            machine,
            entry,
            phnum,
            shoff,
            shnum as u16,
            shnum as u16 - 1,
        )?;
        let [r, x, w] = layout.segments;
        let (tls_start, tls_size, tls_align) = link.tls;
        let tdata = link
            .placed
            .iter()
            .filter(|p| p.out == Out::TData)
            .map(|p| p.size)
            .sum::<u64>();
        let tls_off = link
            .placed
            .iter()
            .find(|p| matches!(p.out, Out::TData | Out::TBss))
            .map_or(0, |p| p.offset);
        let mut phdrs = vec![
            (PT_PHDR, PF_R, 64, 64, headers - 64, headers - 64, 8),
            (PT_LOAD, PF_R, r.0, r.1, r.2 - r.0, r.3 - r.1, page),
            (PT_LOAD, PF_R | PF_X, x.0, x.1, x.2 - x.0, x.3 - x.1, page),
            (
                PT_LOAD,
                PF_R | PF_W,
                w.0,
                w.1,
                layout.rw_file,
                w.3 - w.1,
                page,
            ),
        ];
        phdrs.push((PT_TLS, PF_R, tls_off, tls_start, tdata, tls_size, tls_align));
        phdrs.push((
            PT_DYNAMIC,
            PF_R | PF_W,
            dynamic.offset,
            dynamic.addr,
            dynamic.size,
            dynamic.size,
            8,
        ));
        phdrs.push((PT_GNU_STACK, PF_R | PF_W, 0, 0, 0, 0, 16));
        for (i, h) in phdrs.into_iter().enumerate() {
            program_header(buf, 64 + 56 * i, h)?;
        }
        for (i, s) in symbols.iter().enumerate() {
            let at = symtab_off as usize + 24 * i;
            put32(buf, at, names.get(i).copied().unwrap_or(0))?;
            put(buf, at + 4, &[s.info, s.other])?;
            put(buf, at + 6, &s.shndx.to_le_bytes())?;
            put64(buf, at + 8, s.value)?;
            put64(buf, at + 16, s.size)?;
        }
        put(buf, strtab_off as usize, &strtab.bytes)?;
        put(buf, shstrtab_off as usize, &shstrtab.bytes)?;
        for (i, p) in link.placed.iter().enumerate() {
            let (kind, entsize) = match p.out {
                Out::RelaDyn => (SHT_RELA, 24),
                Out::Dynamic => (SHT_DYNAMIC, 16),
                Out::InitArray => (SHT_INIT_ARRAY, 8),
                Out::FiniArray => (SHT_FINI_ARRAY, 8),
                Out::Bss | Out::TBss => (SHT_NOBITS, 0),
                _ => (SHT_PROGBITS, 0),
            };
            let flags = SHF_ALLOC
                | if p.out.segment() == 2 { SHF_WRITE } else { 0 }
                | if p.out.segment() == 1 {
                    SHF_EXECINSTR
                } else {
                    0
                }
                | if matches!(p.out, Out::TData | Out::TBss) {
                    SHF_TLS
                } else {
                    0
                };
            let name = section_names.get(i).copied().unwrap_or(0);
            let h = (
                name, kind, flags, p.addr, p.offset, p.size, 0, 0, p.align, entsize,
            );
            section_header(buf, shoff as usize + 64 * (i + 1), h)?;
        }
        let n = link.placed.len();
        let [symtab, strtab_name, shstrtab_name] = tables;
        let at = |k: usize| shoff as usize + 64 * (n + k);
        let symtab_size = 24 * symbols.len() as u64;
        section_header(
            buf,
            at(1),
            (
                symtab,
                SHT_SYMTAB,
                0,
                0,
                symtab_off,
                symtab_size,
                n as u32 + 2,
                first_global as u32,
                8,
                24,
            ),
        )?;
        let strtab_size = strtab.bytes.len() as u64;
        section_header(
            buf,
            at(2),
            (
                strtab_name,
                SHT_STRTAB,
                0,
                0,
                strtab_off,
                strtab_size,
                0,
                0,
                1,
                0,
            ),
        )?;
        let shstrtab_size = shstrtab.bytes.len() as u64;
        section_header(
            buf,
            at(3),
            (
                shstrtab_name,
                SHT_STRTAB,
                0,
                0,
                shstrtab_off,
                shstrtab_size,
                0,
                0,
                1,
                0,
            ),
        )
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(out);
    })?;
    use crate::build::counted::{add_n, Count};
    add_n(Count::LinkRelocations, link.relocations);
    add_n(Count::LinkLookups, link.lookups.get());
    add_n(Count::RelativeDisorder, disorder);
    add_n(Count::LinkSectionNames, link.names_read.get());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An input section of `size` bytes aligned to `align`.
    fn sec(name: &'static [u8], size: u64, align: u64) -> Sec<'static> {
        Sec {
            name,
            flags: 0,
            offset: 0,
            size,
            align,
            rela: (0, 0),
            out: None,
            link_order: None,
        }
    }

    /// Lays out a writable segment of `.tdata`, a `.tbss` aligned to
    /// `tbss_align`, `.dynamic`, `.got`, `.data` and a `.bss` aligned to
    /// `bss_align`, on `machine`'s page size, and answers each output
    /// section's kind, address and file offset, and the layout.
    fn lay_out(machine: u16, tbss_align: u64, bss_align: u64) -> (Vec<(Out, u64, u64)>, Layout) {
        let lib: &'static Library = Box::leak(Box::new(Library {
            machine,
            head: Vec::new(),
            tail: Vec::new(),
            members: Vec::new(),
            lazy: HashMap::default(),
        }));
        let obj: &'static Obj<'static> = Box::leak(Box::new(Obj {
            bytes: &[],
            sections: vec![
                sec(b"", 0, 1),
                sec(b".text", 0x40, 4),
                sec(b".tdata", 0x88, 8),
                sec(b".tbss", 0x100, tbss_align),
                sec(b".data", 0x18, 8),
                sec(b".bss", 0x20, bss_align),
            ],
            symbols: Vec::new(),
            first_global: 0,
            groups: Vec::new(),
            linked: Vec::new(),
        }));
        let placed = |out, name, pieces: Vec<(u32, u32)>, align| Placed {
            out,
            name,
            pieces,
            align,
            addr: 0,
            offset: 0,
            size: 0,
        };
        let mut link = Link {
            lib,
            machine,
            files: vec![obj],
            globals: HashMap::default(),
            pending: Vec::new(),
            groups: HashMap::default(),
            discarded: crate::hash::Set::default(),
            pulled: HashMap::default(),
            named: HashMap::default(),
            commons: Vec::new(),
            common_of: HashMap::default(),
            targets: Vec::new(),
            live: Vec::new(),
            work: Vec::new(),
            addr: Vec::new(),
            placed: vec![
                placed(Out::Text, b".text", vec![(0, 1)], 4),
                placed(Out::TData, b".tdata", vec![(0, 2)], 8),
                placed(Out::TBss, b".tbss", vec![(0, 3)], tbss_align),
                placed(Out::Dynamic, b".dynamic", Vec::new(), 8),
                placed(Out::Got, b".got", Vec::new(), 8),
                placed(Out::Data, b".data", vec![(0, 4)], 8),
                placed(Out::Bss, b".bss", vec![(0, 5)], bss_align),
            ],
            got: HashMap::default(),
            got_order: Vec::new(),
            relative: 0,
            tls: (0, 0, 1),
            relocations: 0,
            lookups: std::cell::Cell::new(0),
            names_read: std::cell::Cell::new(0),
        };
        let page = if machine == EM_AARCH64 {
            0x10000
        } else {
            0x1000
        };
        let layout = link.lay_out(page, 0x200).unwrap();
        let sections = link
            .placed
            .iter()
            .map(|p| (p.out, p.addr, p.offset))
            .collect();
        (sections, layout)
    }

    /// Every section after `.tbss` in the writable segment sits as far from
    /// its file offset as the segment's start does, however far `.tbss` is
    /// aligned past `.tdata`'s end, as the loader maps it.
    #[test]
    fn what_follows_an_aligned_tbss_is_where_its_bytes_are() {
        for machine in [EM_X86_64, EM_AARCH64] {
            for align in [8, 64, 4096] {
                let (sections, layout) = lay_out(machine, align, 8);
                let (off, addr, _, _) = layout.segments[2];
                for (out, a, o) in sections {
                    if out.segment() == 2 && out.in_file() {
                        assert_eq!(
                            a - o,
                            addr - off,
                            "{out:?} on machine {machine} after a .tbss aligned to {align}"
                        );
                    }
                }
            }
        }
    }

    /// A `.bss` aligned past `.data`'s end leaves the file's bytes where
    /// `.data` ends: the segment's file size takes in no padding of its.
    #[test]
    fn an_aligned_bss_adds_no_file_bytes() {
        for machine in [EM_X86_64, EM_AARCH64] {
            let (narrow, narrow_layout) = lay_out(machine, 8, 8);
            let (wide, wide_layout) = lay_out(machine, 8, 4096);
            let data = |s: &[(Out, u64, u64)]| *s.iter().find(|p| p.0 == Out::Data).unwrap();
            assert_eq!(data(&narrow), data(&wide), "machine {machine}");
            assert_eq!(
                narrow_layout.rw_file, wide_layout.rw_file,
                "machine {machine}"
            );
            assert_eq!(narrow_layout.end, wide_layout.end, "machine {machine}");
            let bss = wide.iter().find(|p| p.0 == Out::Bss).unwrap();
            assert_eq!(bss.1 % 4096, 0, "machine {machine}");
        }
    }

    #[test]
    fn fits_guards_zero_and_wide_bitwidths() {
        assert!(!fits(0, 0));
        assert!(!fits(-1, 0));
        assert!(fits(0, 1));
        assert!(fits(-1, 1));
        assert!(!fits(1, 1));
        assert!(fits((1i64 << 20) - 1, 21));
        assert!(fits(-(1i64 << 20), 21));
        assert!(!fits(1i64 << 20, 21));
        assert!(!fits(-(1i64 << 20) - 1, 21));
        assert!(fits(i64::MIN, 64));
        assert!(fits(i64::MAX, 64));
        assert!(fits(i64::MIN, 65));
        assert!(fits(i64::MAX, 128));
    }

    #[test]
    fn align_up_rejects_non_power_of_two_and_overflow() {
        assert_eq!(align_up(0, 0), Ok(0));
        assert_eq!(align_up(1, 4096), Ok(4096));
        assert!(align_up(1, 3).is_err());
        assert!(align_up(u64::MAX, 8).is_err());
    }
}
