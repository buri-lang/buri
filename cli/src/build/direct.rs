//! The direct linker: a debug program on macOS arm64, written whole by `buri`
//! from its objects and only the parts of the runtime it reaches, with no
//! linker process and no prebuilt host.
//!
//! The runtime archive's members are read once per process and cut into
//! atoms, one per symbol, as `ld64` cuts objects built with
//! `MH_SUBSECTIONS_VIA_SYMBOLS`. Each link walks the atoms the program's
//! objects name, and every atom their relocations reach, and writes those:
//!
//! ```text
//! __TEXT       header | runtime code | stubs | read-only constants | the program's code
//! __DATA       slots | constants | data | thread-local descriptors, data | zeros
//! __BURI_CONST, __BURI_DATA, __LINKEDIT    as `build/splice.rs` writes them
//! ```
//!
//! The runtime half is a host of its own, made in memory: its first page,
//! its `__LINKEDIT` and the hash of each of its pages. `splice::splice` adds
//! the program to it. The program's code is in `__TEXT`, because crash
//! reports count only `__TEXT` as the executable's code: a frame past it is
//! put under `???`. So `__DATA` moves up by the program's code, which is laid
//! out after the runtime's and before `__DATA` is written.
//!
//! The runtime is built with `panic = "abort"`, so nothing unwinds through
//! it: its unwind tables, exception tables and debug sections are left out,
//! as are the atoms that only they name.
//!
//! It's how a debug program on macOS arm64 is linked unless `BURI_LINKER`
//! names a linker. Anything it can't do is an `Err`, and the link falls back
//! to lld (`build/fell_back.rs`).

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and sizes in archive members already in memory, each \
              read through a bounds-checked accessor; positions are sums of \
              sizes that fit in memory, and relocation arithmetic wraps where \
              the range check that follows catches the result"
)]

use std::path::Path;
use std::sync::OnceLock;

use crate::build::image::{self, Executable, HostSymbols};
use crate::build::splice::{
    self, NewSection, NewSegment, Parsed, CODE_ATTRIBUTES, FLAT_LOOKUP, IMPORT, LC_BUILD_VERSION,
    LC_CODE_SIGNATURE, LC_DATA_IN_CODE, LC_DYLD_CHAINED_FIXUPS, LC_DYLD_EXPORTS_TRIE, LC_DYSYMTAB,
    LC_FUNCTION_STARTS, LC_LOAD_DYLIB, LC_LOAD_DYLINKER, LC_MAIN, LC_SEGMENT_64, LC_SYMTAB,
    LC_UUID, N_SECT, PAGE, SIGNED_PAGE, S_THREAD_LOCAL_ZEROFILL, S_ZEROFILL, VM_EXECUTE, VM_READ,
    VM_WRITE,
};
use crate::compiler::backend::{Profile, Target};

/// Set, a link to be written falls back to the linker, as one `buri` can't
/// write does.
#[cfg(feature = "test-hooks")]
pub const FALL_BACK: &str = "BURI_TEST_FALL_BACK";

/// Whether a link for `target` under `profile` is written directly: a debug
/// program on macOS arm64, or on Linux (`build/direct_elf.rs`), unless
/// `BURI_LINKER` names the linker to use. A `valgrind` toolchain keeps debug
/// information the direct linkers leave out, so its links use a linker.
pub fn wanted(target: Target, profile: Profile) -> bool {
    let linux = cfg!(all(feature = "backend-stencil", not(feature = "valgrind")))
        & (profile == Profile::Debug)
        & (target.platform == crate::build::buildfile::Platform::Linux);
    (crate::build::test_host::wanted(target, profile) || linux)
        && std::env::var_os("BURI_LINKER").is_none_or(|l| l.is_empty())
}

/// Links `objects` and the runtime they reach into `out`.
///
/// The program is laid out straight into the file, through a shared mapping
/// of it, as lld writes its output: its pages belong to the file, not to
/// `buri`'s memory, so a large program costs `buri` no more memory than lld's
/// link of it would.
pub fn link(objects: &[&[u8]], out: &Path) -> Result<(), String> {
    use std::os::unix::fs::{FileExt as _, OpenOptionsExt as _};
    let runtime = runtime()?;
    let program = image::read(objects)?;
    let names: Vec<String> = program.imported().collect();
    let mut link = runtime.reach(&names)?;
    // The program's code goes right after the runtime's
    // `__TEXT`, and its constants and data after `__DATA`. The program is
    // laid out from the start of the page `page` that holds it, `lead` bytes
    // of the runtime's first.
    let (page, lead) = link.code_page();
    let gap = image::Gap {
        vm: link.data_vm(),
        file: link.data_file(),
        lead,
    };
    let io = |e: std::io::Error| format!("cannot write {}: {e}", out.display());
    let _ = std::fs::remove_file(out);
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(out)
        .map_err(io)?;
    let write = || -> Result<(), String> {
        let mut laid = program.lay_out(Executable::Yes, gap, |len| {
            file.set_len(page + len as u64).map_err(io)?;
            Mapped::new(&file, page, len).map_err(io)
        })?;
        let written = link.write(laid.text)?;
        // The runtime's part of the page, which the signature hashes with
        // the program's.
        let runtime = written.bytes.get(page as usize..(page + lead) as usize);
        laid.bytes
            .get_mut(..lead as usize)
            .ok_or("a program shorter than its first page's lead")?
            .copy_from_slice(runtime.ok_or("a runtime shorter than its own code")?);
        laid.resolve(&written.symbols);
        let spliced = splice::splice(&written.host, laid)?;
        let head = spliced.head.len();
        file.write_all_at(&spliced.head, 0).map_err(io)?;
        // Around the program's code, which is already in the file.
        let data_at = written.host.linkedit_off - gap.file;
        for (from, to) in [(head as u64, page), (data_at, written.host.linkedit_off)] {
            let part = written.bytes.get(from as usize..to as usize);
            file.write_all_at(part.unwrap_or_default(), from)
                .map_err(io)?;
        }
        let after = page + spliced.program.len() as u64;
        file.write_all_at(&spliced.linkedit, after).map_err(io)
    };
    write().inspect_err(|_| {
        let _ = std::fs::remove_file(out);
    })
}

/// A shared, writable mapping of part of a file, unmapped when dropped.
pub(super) struct Mapped {
    at: *mut std::ffi::c_void,
    len: usize,
}

unsafe extern "C" {
    fn mmap(
        addr: *mut std::ffi::c_void,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut std::ffi::c_void;
    fn munmap(addr: *mut std::ffi::c_void, len: usize) -> i32;
}

impl Mapped {
    /// `len` bytes of `file` from `offset`, a whole number of pages in, which
    /// the file already holds.
    pub(super) fn new(file: &std::fs::File, offset: u64, len: usize) -> std::io::Result<Mapped> {
        use std::os::fd::AsRawFd as _;
        const PROT_READ_WRITE: i32 = 1 | 2;
        const MAP_SHARED: i32 = 1;
        let offset = i64::try_from(offset).map_err(std::io::Error::other)?;
        // SAFETY: a new mapping the kernel places, of an open descriptor; it
        // aliases nothing in this process.
        let at = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ_WRITE,
                MAP_SHARED,
                file.as_raw_fd(),
                offset,
            )
        };
        (at as isize != -1)
            .then_some(Mapped { at, len })
            .ok_or_else(std::io::Error::last_os_error)
    }
}

impl std::ops::Deref for Mapped {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        // SAFETY: `len` readable bytes from `at`, mapped until `drop`.
        unsafe { std::slice::from_raw_parts(self.at.cast(), self.len) }
    }
}

impl std::ops::DerefMut for Mapped {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: `len` writable bytes from `at`, mapped until `drop`, and
        // only reached through `self`.
        unsafe { std::slice::from_raw_parts_mut(self.at.cast(), self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the mapping `new` made, unmapped once.
        unsafe { munmap(self.at, self.len) };
    }
}

// Mach-O objects.
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_OBJECT: u32 = 1;
const MH_SUBSECTIONS_VIA_SYMBOLS: u32 = 0x2000;
const N_STAB: u8 = 0xe0;
const N_TYPE: u8 = 0x0e;
const N_EXT: u8 = 0x01;
const N_NO_DEAD_STRIP: u16 = 0x0020;
const N_WEAK_REF: u16 = 0x0040;
const N_WEAK_DEF: u16 = 0x0080;
const S_ATTR_NO_DEAD_STRIP: u32 = 0x1000_0000;
const S_ATTR_DEBUG: u32 = 0x0200_0000;
const S_ATTR_PURE_INSTRUCTIONS: u32 = 0x8000_0000;
const S_CSTRING_LITERALS: u32 = 2;
const S_4BYTE_LITERALS: u32 = 3;
const S_8BYTE_LITERALS: u32 = 4;
const S_16BYTE_LITERALS: u32 = 0xe;
const S_THREAD_LOCAL_REGULAR: u32 = 0x11;
const S_THREAD_LOCAL_VARIABLES: u32 = 0x13;
const UNSIGNED: u32 = 0;
const BRANCH26: u32 = 2;
const PAGE21: u32 = 3;
const PAGEOFF12: u32 = 4;
const GOT_LOAD_PAGE21: u32 = 5;
const GOT_LOAD_PAGEOFF12: u32 = 6;
const TLVP_LOAD_PAGE21: u32 = 8;
const TLVP_LOAD_PAGEOFF12: u32 = 9;
const ADDEND: u32 = 10;

// The executable.
const TEXT_VM: u64 = 0x1_0000_0000;
/// Where the first section starts: room for the load commands, the
/// program's two segments' included. A whole signed page of room left about
/// 2 KiB of it empty.
const ROOM: u64 = 0x800;
/// The most bytes of load commands `splice::splice` adds: two segments of two
/// sections each.
const PROGRAM_COMMANDS: u64 = 2 * (72 + 2 * 80);
const STUB: u64 = 12;
/// The alignment of the program's code, as a power of two.
const CODE_ALIGN: u32 = 4;
const MH_EXECUTE: u32 = 2;
/// `MH_DYLDLINK | MH_PIE`, as lld's `-flat_namespace` writes: every import
/// is a flat lookup (`splice::FLAT_LOOKUP`), so not `MH_TWOLEVEL`.
const MH_FLAGS: u32 = 0x0020_0004;
const MH_HAS_TLV_DESCRIPTORS: u32 = 0x0080_0000;
/// macOS 14.0, as the linker driver's `-platform_version` gives it.
const MACOS_14: u32 = 0x000e_0000;

/// Where an atom goes, in the order the executable holds them.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Out {
    Text,
    ReadOnly,
    Const,
    Data,
    ThreadVars,
    ThreadData,
    ThreadZeros,
    Zeros,
    /// A section no atom of a program may come from.
    Refused,
}

impl Out {
    /// Where a section with these names and flags goes, or `None` for one
    /// that's left out: debug information, unwind and exception tables.
    fn of(segment: &[u8], section: &[u8], flags: u32) -> Option<Out> {
        let kind = flags & 0xff;
        let left_out = (flags & S_ATTR_DEBUG != 0)
            | [b"__DWARF".as_slice(), b"__LLVM", b"__LD"].contains(&segment)
            | [b"__eh_frame".as_slice(), b"__gcc_except_tab"].contains(&section);
        if left_out {
            return None;
        }
        Some(match (segment, kind) {
            (_, S_ZEROFILL) => Out::Zeros,
            (_, S_THREAD_LOCAL_REGULAR) => Out::ThreadData,
            (_, S_THREAD_LOCAL_ZEROFILL) => Out::ThreadZeros,
            (_, S_THREAD_LOCAL_VARIABLES) => Out::ThreadVars,
            (b"__TEXT", 0) if flags & S_ATTR_PURE_INSTRUCTIONS != 0 => Out::Text,
            (
                b"__TEXT",
                0 | S_CSTRING_LITERALS | S_4BYTE_LITERALS | S_8BYTE_LITERALS | S_16BYTE_LITERALS,
            ) => Out::ReadOnly,
            (b"__DATA", 0) => [Out::Data, Out::Const]
                .get(usize::from(section == b"__const"))
                .copied()
                .unwrap_or(Out::Refused),
            _ => Out::Refused,
        })
    }

    /// Whether its atoms have bytes in the file.
    fn in_file(self) -> bool {
        self < Out::ThreadZeros
    }

    /// Whether it's thread-local data, which a descriptor names by its
    /// offset from the first.
    fn thread_local(self) -> bool {
        [Out::ThreadData, Out::ThreadZeros].contains(&self)
    }
}

/// A section of a member.
struct Section {
    name: &'static [u8],
    addr: u64,
    size: u64,
    offset: u64,
    align: u32,
    /// Its atoms, as a range of [`Runtime::atoms`].
    atoms: (u32, u32),
}

/// One archive member.
struct Member {
    bytes: &'static [u8],
    sections: Vec<Section>,
    symoff: usize,
    nsyms: usize,
    stroff: usize,
}

/// A piece of a section that's kept or left out whole.
struct Atom {
    member: u32,
    section: u32,
    out: Out,
    /// Its address in its object.
    at: u64,
    size: u64,
    /// Its relocations, as a range of [`Runtime::relocs`].
    relocs: (u32, u32),
}

/// A relocation: its address in its section and its `r_info` word.
#[derive(Clone, Copy)]
struct Reloc {
    address: u32,
    info: u32,
}

impl Reloc {
    fn kind(self) -> u32 {
        self.info >> 28
    }

    fn external(self) -> bool {
        (self.info >> 27) & 1 == 1
    }

    fn length(self) -> u32 {
        (self.info >> 25) & 3
    }

    fn symbol(self) -> usize {
        (self.info & 0x00ff_ffff) as usize
    }
}

struct Symbol {
    /// Where its name starts in its member, read only when it's needed.
    name_at: usize,
    bytes: &'static [u8],
    n_type: u8,
    n_sect: u8,
    n_desc: u16,
    n_value: u64,
}

impl Symbol {
    /// Its name, or nothing when it runs off its member.
    fn name(&self) -> &'static [u8] {
        let tail = self.bytes.get(self.name_at..).unwrap_or_default();
        std::ffi::CStr::from_bytes_until_nul(tail).map_or(&[], std::ffi::CStr::to_bytes)
    }
}

/// The runtime archive, cut into atoms.
struct Runtime {
    members: Vec<Member>,
    atoms: Vec<Atom>,
    relocs: Vec<Reloc>,
    /// Each global the members define: its atom and its offset in it.
    globals: crate::hash::Map<&'static [u8], (u32, u64)>,
}

/// What a relocation points at.
#[derive(Clone, Copy)]
enum To {
    /// An atom, and an offset from its start.
    Atom(u32, i64),
    /// One of the link's imports.
    Import(u32),
}

/// The runtime half of an executable.
struct Written {
    /// Its bytes, from the Mach header to the end of `__DATA`'s file.
    bytes: Vec<u8>,
    host: Parsed,
    /// Where each runtime symbol the program names is.
    symbols: HostSymbols,
}

fn runtime() -> Result<&'static Runtime, String> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| Runtime::read(crate::compiler::backend::runtime_native::ARCHIVE))
        .as_ref()
        .map_err(Clone::clone)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    let mut w = [0u8; 4];
    w.copy_from_slice(
        at.checked_add(4)
            .and_then(|end| b.get(at..end))
            .ok_or("a runtime member is cut short")?,
    );
    Ok(u32::from_le_bytes(w))
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, String> {
    let mut w = [0u8; 8];
    w.copy_from_slice(
        at.checked_add(8)
            .and_then(|end| b.get(at..end))
            .ok_or("a runtime member is cut short")?,
    );
    Ok(u64::from_le_bytes(w))
}

fn name16(b: &'static [u8], at: usize) -> Result<&'static [u8], String> {
    let n = b.get(at..at + 16).ok_or("a runtime member is cut short")?;
    Ok(n.split(|&c| c == 0).next().unwrap_or_default())
}

/// The members of a thin archive, less its symbol index.
fn members(archive: &'static [u8]) -> Result<Vec<&'static [u8]>, String> {
    archive
        .starts_with(b"!<arch>\n")
        .then_some(())
        .ok_or("the runtime isn't an archive")?;
    let mut out = Vec::new();
    let mut at = 8usize;
    while at < archive.len() {
        let header = archive
            .get(at..at + 60)
            .ok_or("the runtime archive is cut short")?;
        let number = |field: Option<&[u8]>| -> Result<usize, String> {
            std::str::from_utf8(field.unwrap_or_default())
                .ok()
                .and_then(|s| s.trim().parse().ok())
                .ok_or_else(|| "a runtime archive header isn't a number".to_string())
        };
        let size = number(header.get(48..58))?;
        let body = archive
            .get(at + 60..at + 60 + size)
            .ok_or("the runtime archive is cut short")?;
        // A BSD archive's long name comes first in the member's contents.
        let name = header
            .strip_prefix(b"#1/")
            .map(|n| number(n.get(..13)))
            .transpose()?
            .unwrap_or(0);
        let body = body.get(name..).unwrap_or_default();
        if body.starts_with(&MH_MAGIC_64.to_le_bytes()) {
            out.push(body);
        }
        at += 60 + size + (size & 1);
    }
    Ok(out)
}

impl Runtime {
    fn read(archive: &'static [u8]) -> Result<Runtime, String> {
        let mut runtime = Runtime {
            members: Vec::new(),
            atoms: Vec::new(),
            relocs: Vec::new(),
            globals: crate::hash::Map::default(),
        };
        for bytes in members(archive)? {
            let member = runtime.member(bytes)?;
            runtime.members.push(member);
        }
        // Who defines each global: its first strong definition, else the
        // first of its weak ones, as an archive's index finds it.
        let mut found = Vec::new();
        for weak in [false, true] {
            for member in &runtime.members {
                for i in 0..member.nsyms {
                    let sym = runtime.symbol(member, i)?;
                    let global = sym.n_type & (N_STAB | N_TYPE | N_EXT) == N_SECT | N_EXT;
                    let wanted = global & ((sym.n_desc & N_WEAK_DEF != 0) == weak);
                    // A global in a section that's left out is never linked.
                    let at = wanted
                        .then(|| runtime.atom_at(member, sym.n_sect, sym.n_value).ok())
                        .flatten();
                    found.extend(at.map(|at| (sym.name(), at)));
                }
            }
        }
        for (name, at) in found {
            runtime.globals.entry(name).or_insert(at);
        }
        Ok(runtime)
    }

    fn symbol(&self, member: &Member, i: usize) -> Result<Symbol, String> {
        let b = member.bytes;
        let n = member.symoff + 16 * i;
        let strx = member.stroff + u32_at(b, n)? as usize;
        let head = u32_at(b, n + 4)?;
        Ok(Symbol {
            name_at: strx,
            bytes: b,
            n_type: head as u8,
            n_sect: (head >> 8) as u8,
            n_desc: (head >> 16) as u16,
            n_value: u64_at(b, n + 8)?,
        })
    }

    /// Reads one member, adding its atoms and relocations.
    fn member(&mut self, bytes: &'static [u8]) -> Result<Member, String> {
        (u32_at(bytes, 12)? == MH_OBJECT)
            .then_some(())
            .ok_or("a runtime member isn't an object")?;
        let index = self.members.len() as u32;
        let subsections = u32_at(bytes, 24)? & MH_SUBSECTIONS_VIA_SYMBOLS != 0;
        let mut member = Member {
            bytes,
            sections: Vec::new(),
            symoff: 0,
            nsyms: 0,
            stroff: 0,
        };
        // Each section's flags, relocations and where it goes.
        let mut raw: Vec<(u32, usize, usize, Option<Out>)> = Vec::new();
        let mut at = 32usize;
        for _ in 0..u32_at(bytes, 16)? {
            let (cmd, size) = (u32_at(bytes, at)?, u32_at(bytes, at + 4)? as usize);
            if cmd == LC_SEGMENT_64 {
                for i in 0..u32_at(bytes, at + 64)? as usize {
                    let s = at + 72 + 80 * i;
                    let (name, segment) = (name16(bytes, s)?, name16(bytes, s + 16)?);
                    let flags = u32_at(bytes, s + 64)?;
                    member.sections.push(Section {
                        name,
                        addr: u64_at(bytes, s + 32)?,
                        size: u64_at(bytes, s + 40)?,
                        offset: u64::from(u32_at(bytes, s + 48)?),
                        align: u32_at(bytes, s + 52)?,
                        atoms: (0, 0),
                    });
                    raw.push((
                        flags,
                        u32_at(bytes, s + 56)? as usize,
                        u32_at(bytes, s + 60)? as usize,
                        Out::of(segment, name, flags),
                    ));
                }
            } else if cmd == LC_SYMTAB {
                member.symoff = u32_at(bytes, at + 8)? as usize;
                member.nsyms = u32_at(bytes, at + 12)? as usize;
                member.stroff = u32_at(bytes, at + 16)? as usize;
            }
            at += size;
        }
        // Where each section splits: at every symbol, where the object says
        // its sections may be cut there.
        let mut splits: Vec<Vec<u64>> = vec![Vec::new(); member.sections.len()];
        for i in 0..member.nsyms {
            let sym = self.symbol(&member, i)?;
            if sym.n_type & (N_STAB | N_TYPE) == N_SECT {
                splits
                    .get_mut(usize::from(sym.n_sect).wrapping_sub(1))
                    .ok_or("a runtime symbol is in no section")?
                    .push(sym.n_value);
                (sym.n_desc & N_NO_DEAD_STRIP == 0)
                    .then_some(())
                    .ok_or("a runtime symbol is never to be stripped")?;
            }
        }
        for ((section, (flags, reloff, nreloc, out)), mut cuts) in
            member.sections.iter_mut().zip(raw).zip(splits)
        {
            let Some(out) = out else { continue };
            (flags & S_ATTR_NO_DEAD_STRIP == 0)
                .then_some(())
                .ok_or("a runtime section is never to be stripped")?;
            cuts.retain(|c| (section.addr..section.addr + section.size).contains(c));
            if !subsections {
                cuts.clear();
            }
            cuts.push(section.addr);
            cuts.sort_unstable();
            cuts.dedup();
            // The relocations, in address order, a pair's two kept in order.
            let mut relocs = Vec::with_capacity(nreloc);
            for r in 0..nreloc {
                let at = reloff + 8 * r;
                let address = u32_at(bytes, at)?;
                (address & 0x8000_0000 == 0)
                    .then_some(())
                    .ok_or("a runtime member has a scattered relocation")?;
                relocs.push(Reloc {
                    address,
                    info: u32_at(bytes, at + 4)?,
                });
            }
            relocs.sort_by_key(|r| r.address);
            let first = self.atoms.len() as u32;
            let mut r = 0usize;
            for (k, &start) in cuts.iter().enumerate() {
                let end = cuts
                    .get(k + 1)
                    .copied()
                    .unwrap_or(section.addr + section.size);
                let from = r;
                let limit = end - section.addr;
                while relocs.get(r).is_some_and(|x| u64::from(x.address) < limit) {
                    r += 1;
                }
                self.atoms.push(Atom {
                    member: index,
                    section: 0,
                    out,
                    at: start,
                    size: end - start,
                    relocs: (
                        (self.relocs.len() + from) as u32,
                        (self.relocs.len() + r) as u32,
                    ),
                });
            }
            self.relocs.extend_from_slice(&relocs);
            section.atoms = (first, self.atoms.len() as u32);
        }
        // Each atom's section, by index.
        for (i, section) in member.sections.iter().enumerate() {
            for atom in self
                .atoms
                .get_mut(section.atoms.0 as usize..section.atoms.1 as usize)
                .unwrap_or_default()
            {
                atom.section = i as u32;
            }
        }
        Ok(member)
    }

    /// The atom at `addr` in a member's section `n_sect` (counted from 1),
    /// and how far into it `addr` is.
    fn atom_at(&self, member: &Member, n_sect: u8, addr: u64) -> Result<(u32, u64), String> {
        let section = member
            .sections
            .get(usize::from(n_sect).wrapping_sub(1))
            .ok_or("a runtime symbol is in no section")?;
        let (from, to) = section.atoms;
        let atoms = self
            .atoms
            .get(from as usize..to as usize)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                format!(
                    "the runtime refers into {}, which isn't linked",
                    String::from_utf8_lossy(section.name)
                )
            })?;
        let k = atoms.partition_point(|a| a.at <= addr).saturating_sub(1);
        let atom = atoms.get(k).ok_or("a lost atom")?;
        Ok((from + k as u32, addr.wrapping_sub(atom.at)))
    }

    /// Walks and lays out the runtime atoms `names` reach, `__DATA` right
    /// after `__TEXT`.
    fn reach(&self, names: &[String]) -> Result<Link<'_>, String> {
        let mut link = Link::new(self);
        for name in names {
            if let Some(&(atom, offset)) = self.globals.get(name.as_bytes()) {
                link.roots.push((atom, offset, name.clone()));
                link.queue.push(atom);
            }
        }
        link.walk()?;
        // Each C library function the program calls gets the stub the
        // runtime calls it through, as a linker gives both one slot, so dyld
        // binds it once. The program calls only what the runtime calls too:
        // `memcpy`.
        let calls = names
            .iter()
            .filter(|name| !self.globals.contains_key(name.as_bytes()));
        for name in calls.clone() {
            let i = match link.import_of.get(name.as_bytes()).copied() {
                Some(i) => i,
                None => {
                    (name == "_abort")
                        .then_some(())
                        .ok_or_else(|| format!("{name}, which the runtime doesn't call"))?;
                    let next = link.imports.len() as u32;
                    link.import_of.insert(b"_abort", next);
                    link.imports.push(Import {
                        name: b"_abort",
                        weak: false,
                        stub: None,
                        slot: None,
                    });
                    next
                }
            };
            let import = link.imports.get_mut(i as usize).ok_or("a lost import")?;
            import.weak = false;
            import.stub = Some(0);
            import.slot = Some(0);
        }
        link.lay_out()?;
        for name in calls {
            let import = link.import_of.get(name.as_bytes());
            let stub = import.and_then(|&i| link.imports.get(i as usize)?.stub);
            link.stubbed
                .push((stub.ok_or("a lost stub")?, name.clone()));
        }
        Ok(link)
    }
}

/// One import from libSystem: its name, whether it may be missing, and
/// where its stub and slot are, when it has them.
struct Import {
    name: &'static [u8],
    weak: bool,
    stub: Option<u64>,
    slot: Option<u64>,
}

/// One link's walk and layout of the runtime.
struct Link<'r> {
    rt: &'r Runtime,
    queue: Vec<u32>,
    live: Vec<bool>,
    loaded: Vec<bool>,
    /// Each live atom's offset from the Mach header.
    placed: Vec<u64>,
    imports: Vec<Import>,
    import_of: crate::hash::Map<&'static [u8], u32>,
    /// Each part of the executable: where it goes, where it starts and ends.
    parts: Vec<(Out, u64, u64, u32)>,
    stubs: (u64, u64),
    slots: (u64, u64),
    text_end: u64,
    data_at: u64,
    data_file_end: u64,
    data_end: u64,
    thread_start: u64,
    /// Each of the program's names the runtime defines: its atom, its offset
    /// in it and the name.
    roots: Vec<(u32, u64, String)>,
    /// Each of the program's C library functions the runtime has a stub for:
    /// the stub's offset from the Mach header and the name.
    stubbed: Vec<(u64, String)>,
    /// The page the program's code starts on, and its size from there.
    code: (u64, u64),
    /// How far into that page the program's code starts.
    code_lead: u64,
}

impl<'r> Link<'r> {
    fn new(rt: &'r Runtime) -> Link<'r> {
        Link {
            rt,
            queue: Vec::new(),
            live: vec![false; rt.atoms.len()],
            loaded: vec![false; rt.members.len()],
            placed: vec![0; rt.atoms.len()],
            imports: Vec::new(),
            import_of: crate::hash::Map::default(),
            parts: Vec::new(),
            stubs: (0, 0),
            slots: (0, 0),
            text_end: 0,
            data_at: 0,
            data_file_end: 0,
            data_end: 0,
            thread_start: 0,
            roots: Vec::new(),
            stubbed: Vec::new(),
            code: (0, 0),
            code_lead: 0,
        }
    }

    fn atom(&self, a: u32) -> Result<&'r Atom, String> {
        self.rt
            .atoms
            .get(a as usize)
            .ok_or_else(|| "a lost atom".to_string())
    }

    fn member(&self, m: u32) -> Result<&'r Member, String> {
        self.rt
            .members
            .get(m as usize)
            .ok_or_else(|| "a lost member".to_string())
    }

    fn relocs(&self, atom: &Atom) -> &'r [Reloc] {
        self.rt
            .relocs
            .get(atom.relocs.0 as usize..atom.relocs.1 as usize)
            .unwrap_or_default()
    }

    /// What `r`, in `atom`, points at, and the addend its place holds.
    fn resolve(&mut self, atom: &Atom, r: Reloc) -> Result<(To, i64), String> {
        let member = self.member(atom.member)?;
        let section = member
            .sections
            .get(atom.section as usize)
            .ok_or("a lost section")?;
        let place = (section.offset + u64::from(r.address)) as usize;
        let held = match r.length() {
            3 => u64_at(member.bytes, place)?.cast_signed(),
            _ => i64::from(u32_at(member.bytes, place)?.cast_signed()),
        };
        let held = held * i64::from(r.kind() == UNSIGNED);
        r.external()
            .then_some(())
            .ok_or("a runtime relocation is relative to a section")?;
        let sym = self.rt.symbol(member, r.symbol())?;
        // A definition in the same member, unless a strong one elsewhere
        // may take a weak one's place.
        let here = sym.n_type & N_TYPE == N_SECT;
        if here & ((sym.n_type & N_EXT == 0) | (sym.n_desc & N_WEAK_DEF == 0)) {
            let (a, off) = self.rt.atom_at(member, sym.n_sect, sym.n_value)?;
            return Ok((To::Atom(a, off.cast_signed()), held));
        }
        let name = sym.name();
        if let Some(&(a, off)) = self.rt.globals.get(name) {
            return Ok((To::Atom(a, off.cast_signed()), held));
        }
        // Rust's own symbols are never the C library's.
        (!name.starts_with(b"__R") & !name.starts_with(b"__ZN"))
            .then_some(())
            .ok_or_else(|| {
                format!(
                    "the runtime needs {}, which nothing defines",
                    String::from_utf8_lossy(name)
                )
            })?;
        let next = self.imports.len() as u32;
        let i = *self.import_of.entry(name).or_insert(next);
        let weak = sym.n_desc & N_WEAK_REF != 0;
        if i == next {
            self.imports.push(Import {
                name,
                weak,
                stub: None,
                slot: None,
            });
        }
        // Weak only where every reference is.
        let import = self.imports.get_mut(i as usize).ok_or("a lost import")?;
        import.weak &= weak;
        Ok((To::Import(i), held))
    }

    /// Marks every atom the queue reaches as live, and notes which imports
    /// need a stub or a slot.
    fn walk(&mut self) -> Result<(), String> {
        while let Some(a) = self.queue.pop() {
            let live = self.live.get_mut(a as usize).ok_or("a lost atom")?;
            if *live {
                continue;
            }
            *live = true;
            let atom = self.atom(a)?;
            let member = self.member(atom.member)?;
            (atom.out != Out::Refused).then_some(()).ok_or_else(|| {
                let name = member.sections.get(atom.section as usize).map(|s| s.name);
                format!(
                    "the runtime needs its section {}, which isn't linked",
                    String::from_utf8_lossy(name.unwrap_or_default())
                )
            })?;
            *self
                .loaded
                .get_mut(atom.member as usize)
                .ok_or("a lost member")? = true;
            for &r in self.relocs(atom) {
                if r.kind() == ADDEND {
                    continue;
                }
                match self.resolve(atom, r)? {
                    (To::Atom(t, _), _) => self.queue.push(t),
                    (To::Import(i), _) => {
                        let import = self.imports.get_mut(i as usize).ok_or("a lost import")?;
                        let stub = r.kind() == BRANCH26;
                        let slot = stub | (r.kind() == GOT_LOAD_PAGE21);
                        import.stub = import.stub.or(stub.then_some(0));
                        import.slot = import.slot.or(slot.then_some(0));
                    }
                }
            }
        }
        Ok(())
    }

    /// Places each live atom, `out` by `out`, from `cursor` on.
    fn place(&mut self, out: Out, cursor: &mut u64) -> Result<(), String> {
        let start = *cursor;
        let mut align = 0u32;
        for (a, atom) in self.rt.atoms.iter().enumerate() {
            if (atom.out != out) | !self.live.get(a).copied().unwrap_or(false) {
                continue;
            }
            let member = self.member(atom.member)?;
            let section = member
                .sections
                .get(atom.section as usize)
                .ok_or("a lost section")?;
            (section.align <= 14)
                .then_some(())
                .ok_or("a runtime section asks for more than a page's alignment")?;
            align = align.max(section.align);
            // Aligned as its offset in its section is, up to the section's
            // alignment, as lld aligns a subsection. Keeping each atom's offset
            // modulo a 64-byte section alignment padded the runtime's code by
            // about 2%.
            let off = (atom.at - section.addr).trailing_zeros();
            *cursor = cursor.next_multiple_of(1u64 << section.align.min(off));
            *self.placed.get_mut(a).ok_or("a lost atom")? = *cursor;
            *cursor += atom.size;
        }
        self.parts.push((out, start, *cursor, align));
        Ok(())
    }

    fn lay_out(&mut self) -> Result<(), String> {
        let mut cursor = ROOM;
        self.place(Out::Text, &mut cursor)?;
        cursor = cursor.next_multiple_of(4);
        let from = cursor;
        for import in &mut self.imports {
            import.stub = import.stub.map(|_| {
                cursor += STUB;
                cursor - STUB
            });
        }
        self.stubs = (from, cursor);
        self.place(Out::ReadOnly, &mut cursor)?;
        self.text_end = cursor;
        self.data_at = cursor.next_multiple_of(PAGE);
        cursor = self.data_at;
        for import in &mut self.imports {
            import.slot = import.slot.map(|_| {
                cursor += 8;
                cursor - 8
            });
        }
        self.slots = (self.data_at, cursor);
        for out in [Out::Const, Out::Data, Out::ThreadVars, Out::ThreadData] {
            self.place(out, &mut cursor)?;
        }
        self.data_file_end = cursor;
        self.place(Out::ThreadZeros, &mut cursor)?;
        self.place(Out::Zeros, &mut cursor)?;
        self.data_end = cursor;
        self.thread_start = self
            .parts
            .iter()
            .find(|p| p.0.thread_local() & (p.2 > p.1))
            .map_or(0, |p| p.1);
        Ok(())
    }

    /// `__DATA`'s size in memory, in whole pages.
    fn data_vm(&self) -> u64 {
        (self.data_end - self.data_at)
            .next_multiple_of(PAGE)
            .max(PAGE)
    }

    /// `__DATA`'s size in the file, in whole pages.
    fn data_file(&self) -> u64 {
        (self.data_file_end - self.data_at).next_multiple_of(PAGE)
    }

    /// Moves `__DATA` and everything in it up `by` bytes, a whole number of
    /// pages, so no alignment changes.
    fn move_data(&mut self, by: u64) {
        for (atom, placed) in self.rt.atoms.iter().zip(&mut self.placed) {
            *placed += by * u64::from(atom.out >= Out::Const);
        }
        for part in &mut self.parts {
            let by = by * u64::from(part.0 >= Out::Const);
            (part.1, part.2) = (part.1 + by, part.2 + by);
        }
        for import in &mut self.imports {
            import.slot = import.slot.map(|s| s + by);
        }
        self.slots = (self.slots.0 + by, self.slots.1 + by);
        self.data_at += by;
        self.data_file_end += by;
        self.data_end += by;
        self.thread_start += by * u64::from(self.thread_start != 0);
    }

    /// The page the program's code starts on, and how far into it: right
    /// after the runtime's `__TEXT`, as aligned as `__buri_text` is. A whole
    /// page of its own left the rest of the runtime's last one empty, 8 KiB a
    /// program, and the next signed page about 2 KiB.
    fn code_page(&self) -> (u64, u64) {
        let at = self.text_end.next_multiple_of(1 << CODE_ALIGN);
        (at - at % PAGE, at % PAGE)
    }

    /// Makes room for the program's code, `code` bytes from the start of
    /// [`Link::code_page`]'s page, and writes the runtime half.
    fn write(&mut self, code: u64) -> Result<Written, String> {
        let (page, lead) = self.code_page();
        self.code = (page, code);
        self.code_lead = lead;
        self.move_data(page + code.next_multiple_of(PAGE) - self.data_at);
        let mut symbols = crate::hash::Map::default();
        for (atom, offset, name) in std::mem::take(&mut self.roots) {
            symbols.insert(name, self.address(atom)? + offset);
        }
        symbols.extend(
            std::mem::take(&mut self.stubbed)
                .into_iter()
                .map(|(at, n)| (n, at)),
        );
        let (bytes, host) = self.write_host()?;
        Ok(Written {
            bytes,
            host,
            symbols: HostSymbols::from_map(symbols),
        })
    }

    fn address(&self, atom: u32) -> Result<u64, String> {
        self.placed
            .get(atom as usize)
            .copied()
            .ok_or_else(|| "a lost atom".to_string())
    }

    /// Where `to` is, from the Mach header.
    fn target(&self, to: To) -> Result<u64, String> {
        match to {
            To::Atom(a, off) => Ok(self.address(a)?.wrapping_add_signed(off)),
            To::Import(_) => Err("a reference to the C library that isn't a call".to_string()),
        }
    }

    /// The runtime half's bytes, and the host `splice::splice` adds the
    /// program to.
    fn write_host(&mut self) -> Result<(Vec<u8>, Parsed), String> {
        let data_file = self.data_file();
        let file_base = self.data_at + data_file;
        let mut bytes = vec![0u8; file_base as usize];
        let mut words: Vec<(u64, u64)> = Vec::new();
        let live: Vec<u32> = (0..self.rt.atoms.len() as u32)
            .filter(|&a| self.live.get(a as usize).copied().unwrap_or(false))
            .collect();
        for &a in &live {
            let atom = self.atom(a)?;
            if !atom.out.in_file() {
                continue;
            }
            let member = self.member(atom.member)?;
            let section = member
                .sections
                .get(atom.section as usize)
                .ok_or("a lost section")?;
            let from = (section.offset + atom.at - section.addr) as usize;
            let src = member
                .bytes
                .get(from..from + atom.size as usize)
                .ok_or("a runtime atom is outside its member")?;
            let at = self.address(a)? as usize;
            bytes
                .get_mut(at..at + src.len())
                .ok_or("a runtime atom is outside the executable")?
                .copy_from_slice(src);
        }
        for import in &self.imports {
            if let (Some(stub), Some(slot)) = (import.stub, import.slot) {
                for (k, w) in splice::stub_words(stub, slot).iter().enumerate() {
                    splice::put(&mut bytes, stub as usize + 4 * k, &w.to_le_bytes())?;
                }
            }
        }
        for (i, import) in self.imports.iter().enumerate() {
            if let Some(slot) = import.slot {
                words.push((slot, bind(i as u32, 0)?));
            }
        }
        for &a in &live {
            let atom = self.atom(a)?;
            let base = self.address(a)?;
            let mut addend = 0i64;
            for &r in self.relocs(atom) {
                let place = base + u64::from(r.address) - (atom.at - self.section_addr(atom)?);
                if r.kind() == ADDEND {
                    // A signed 24-bit addend, in place of a symbol.
                    addend = i64::from(((r.symbol() as u32) << 8).cast_signed() >> 8);
                    continue;
                }
                let (to, held) = self.resolve(atom, r)?;
                let a = std::mem::take(&mut addend) + held;
                self.relocate(&mut bytes, &mut words, place, r, to, a)?;
            }
        }
        words.sort_unstable_by_key(|w| w.0);
        self.finish(bytes, &words, file_base, data_file)
    }

    fn section_addr(&self, atom: &Atom) -> Result<u64, String> {
        self.member(atom.member)?
            .sections
            .get(atom.section as usize)
            .map(|s| s.addr)
            .ok_or_else(|| "a lost section".to_string())
    }

    /// Patches one relocation at `place`, or notes its fixup in `words`.
    fn relocate(
        &self,
        bytes: &mut [u8],
        words: &mut Vec<(u64, u64)>,
        place: u64,
        r: Reloc,
        to: To,
        addend: i64,
    ) -> Result<(), String> {
        let at = place as usize;
        let insn = || u32_at(bytes, at);
        match (r.kind(), to) {
            (UNSIGNED, To::Import(i)) => {
                (r.length() == 3)
                    .then_some(())
                    .ok_or("an absolute address isn't eight bytes")?;
                words.push((place, bind(i, addend)?));
            }
            (UNSIGNED, To::Atom(t, _)) => {
                (r.length() == 3)
                    .then_some(())
                    .ok_or("an absolute address isn't eight bytes")?;
                let target = self.target(to)?.wrapping_add_signed(addend);
                if self.atom(t)?.out.thread_local() {
                    // A descriptor's offset into each thread's copy.
                    let offset = target.wrapping_sub(self.thread_start);
                    splice::put(bytes, at, &offset.to_le_bytes())?;
                } else {
                    (target < 1 << 36)
                        .then_some(())
                        .ok_or("an address past what a rebase holds")?;
                    words.push((place, target));
                }
            }
            (BRANCH26, _) => {
                let target = match to {
                    To::Import(i) => self.stub(i)?,
                    To::Atom(..) => self.target(to)?,
                };
                let delta = target
                    .wrapping_add_signed(addend)
                    .wrapping_sub(place)
                    .cast_signed();
                (-(1i64 << 27)..(1i64 << 27))
                    .contains(&delta)
                    .then_some(())
                    .ok_or("a call in the runtime is out of reach")?;
                let word = (insn()? & 0xfc00_0000) | ((delta >> 2) as u32 & 0x03ff_ffff);
                splice::put(bytes, at, &word.to_le_bytes())?;
            }
            (PAGE21 | GOT_LOAD_PAGE21 | TLVP_LOAD_PAGE21, _) => {
                // A load from the GOT or of a thread-local descriptor of
                // something in the executable is an address, not a load.
                let target = match (r.kind(), to) {
                    (GOT_LOAD_PAGE21, To::Import(i)) => self.slot(i)?,
                    _ => self.target(to)?.wrapping_add_signed(addend),
                };
                let pages = ((target >> 12).wrapping_sub(place >> 12)).cast_signed();
                (-(1i64 << 20)..(1i64 << 20))
                    .contains(&pages)
                    .then_some(())
                    .ok_or("a page reference in the runtime is out of reach")?;
                let p = pages.cast_unsigned() as u32;
                let word = (insn()? & 0x9f00_001f) | ((p & 3) << 29) | (((p >> 2) & 0x7_ffff) << 5);
                splice::put(bytes, at, &word.to_le_bytes())?;
            }
            (PAGEOFF12, To::Atom(..)) => {
                let low = (self.target(to)?.wrapping_add_signed(addend) & 0xfff) as u32;
                let word = page_offset(insn()?, low)?;
                splice::put(bytes, at, &word.to_le_bytes())?;
            }
            (GOT_LOAD_PAGEOFF12, To::Import(i)) => {
                let low = (self.slot(i)? & 0xfff) as u32;
                let word = page_offset(insn()?, low)?;
                splice::put(bytes, at, &word.to_le_bytes())?;
            }
            (GOT_LOAD_PAGEOFF12 | TLVP_LOAD_PAGEOFF12, To::Atom(..)) => {
                // `ldr xd, [xn, slot]` becomes `add xd, xn, target`.
                let word = insn()?;
                (word & 0xffc0_0000 == 0xf940_0000)
                    .then_some(())
                    .ok_or("a load through the GOT isn't an ldr")?;
                let low = (self.target(to)?.wrapping_add_signed(addend) & 0xfff) as u32;
                let word = 0x9100_0000 | (low << 10) | (word & 0x3ff);
                splice::put(bytes, at, &word.to_le_bytes())?;
            }
            (kind, _) => return Err(format!("the runtime has a relocation of type {kind}")),
        }
        Ok(())
    }

    fn stub(&self, i: u32) -> Result<u64, String> {
        self.imports
            .get(i as usize)
            .and_then(|i| i.stub)
            .ok_or_else(|| "a call with no stub".to_string())
    }

    fn slot(&self, i: u32) -> Result<u64, String> {
        self.imports
            .get(i as usize)
            .and_then(|i| i.slot)
            .ok_or_else(|| "a load with no slot".to_string())
    }

    /// The load commands, `__LINKEDIT` and page hashes around `bytes`.
    fn finish(
        &self,
        mut bytes: Vec<u8>,
        words: &[(u64, u64)],
        file_base: u64,
        data_file: u64,
    ) -> Result<(Vec<u8>, Parsed), String> {
        let text_size = self.data_at;
        let section = |out: Out, name: &'static [u8], flags: u32| -> Option<NewSection> {
            let &(_, from, to, align) = self.parts.iter().find(|p| p.0 == out)?;
            (to > from).then_some(NewSection {
                name,
                at: from,
                size: to - from,
                flags,
                align,
            })
        };
        let plain = |name: &'static [u8], (from, to): (u64, u64), flags: u32, align: u32| {
            (to > from).then_some(NewSection {
                name,
                at: from,
                size: to - from,
                flags,
                align,
            })
        };
        let text: Vec<(Option<Out>, Option<NewSection>)> = vec![
            (
                Some(Out::Text),
                section(Out::Text, b"__text", CODE_ATTRIBUTES),
            ),
            (None, plain(b"__stubs", self.stubs, CODE_ATTRIBUTES, 2)),
            (Some(Out::ReadOnly), section(Out::ReadOnly, b"__const", 0)),
            (
                None,
                plain(
                    b"__buri_text",
                    (self.code.0 + self.code_lead, self.code.0 + self.code.1),
                    CODE_ATTRIBUTES,
                    CODE_ALIGN,
                ),
            ),
        ];
        let data: Vec<(Option<Out>, Option<NewSection>)> = vec![
            (None, plain(b"__got", self.slots, 0, 3)),
            (Some(Out::Const), section(Out::Const, b"__const", 0)),
            (Some(Out::Data), section(Out::Data, b"__data", 0)),
            (
                Some(Out::ThreadVars),
                section(Out::ThreadVars, b"__thread_vars", S_THREAD_LOCAL_VARIABLES),
            ),
            (
                Some(Out::ThreadData),
                section(Out::ThreadData, b"__thread_data", S_THREAD_LOCAL_REGULAR),
            ),
            (
                Some(Out::ThreadZeros),
                section(Out::ThreadZeros, b"__thread_bss", S_THREAD_LOCAL_ZEROFILL),
            ),
            (Some(Out::Zeros), section(Out::Zeros, b"__bss", S_ZEROFILL)),
        ];
        // Each kind of atom's section number, counted from 1.
        let mut numbers: Vec<(Out, u8)> = Vec::new();
        let mut n = 0u8;
        for (out, _) in text.iter().chain(&data).filter(|s| s.1.is_some()) {
            n += 1;
            numbers.extend(out.map(|o| (o, n)));
        }
        // The program's code is `__TEXT`'s last section.
        let code_section = text.iter().filter(|s| s.1.is_some()).count() as u8;
        let segments = [
            NewSegment {
                name: b"__PAGEZERO",
                at: 0,
                vmsize: TEXT_VM,
                filesize: 0,
                prot: 0,
                flags: 0,
                sections: Vec::new(),
            },
            NewSegment {
                name: b"__TEXT",
                at: 0,
                vmsize: text_size,
                filesize: text_size,
                prot: VM_READ | VM_EXECUTE,
                flags: 0,
                sections: text.into_iter().filter_map(|s| s.1).collect(),
            },
            NewSegment {
                name: b"__DATA",
                at: self.data_at,
                vmsize: self.data_vm(),
                filesize: data_file,
                prot: VM_READ | VM_WRITE,
                flags: 0,
                sections: data.into_iter().filter_map(|s| s.1).collect(),
            },
        ];

        // The chained fixups: `__DATA`'s chains, the imports and their names.
        // The slots alone give `__DATA` fixups.
        let data_starts = splice::chain(
            &mut bytes,
            words,
            segments.get(2).ok_or("a lost segment")?,
            0,
            0,
        )?
        .ok_or("a runtime with no pointers")?;
        let mut fixups = vec![0u8; 32];
        put32(&mut fixups, 4, 32)?;
        fixups.extend_from_slice(&4u32.to_le_bytes());
        fixups.extend_from_slice(&[0u8; 16]);
        fixups.resize(fixups.len().next_multiple_of(8), 0);
        let at = (fixups.len() - 32) as u32;
        put32(&mut fixups, 32 + 4 + 4 * 2, at)?;
        fixups.extend_from_slice(&data_starts);
        fixups.resize(fixups.len().next_multiple_of(4), 0);
        let imports_off = fixups.len();
        let mut pool: Vec<u8> = Vec::new();
        for import in &self.imports {
            let word = (u32::try_from(pool.len()).map_err(|_| "too many names")? << 9)
                | (u32::from(import.weak) << 8)
                | FLAT_LOOKUP;
            fixups.extend_from_slice(&word.to_le_bytes());
            pool.extend_from_slice(import.name);
            pool.push(0);
        }
        let symbols_off = fixups.len();
        fixups.extend_from_slice(&pool);
        fixups.resize(fixups.len().next_multiple_of(8), 0);
        put32(&mut fixups, 8, imports_off as u32)?;
        put32(&mut fixups, 12, symbols_off as u32)?;
        put32(&mut fixups, 16, self.imports.len() as u32)?;
        put32(&mut fixups, 20, IMPORT)?;

        // The symbol table: every runtime symbol at a live atom, as a local.
        let mut kept: Vec<(&[u8], u8, u64)> = Vec::new();
        for (m, member) in self.rt.members.iter().enumerate() {
            if !self.loaded.get(m).copied().unwrap_or(false) {
                continue;
            }
            for i in 0..member.nsyms {
                let sym = self.rt.symbol(member, i)?;
                if sym.n_type & (N_STAB | N_TYPE) != N_SECT {
                    continue;
                }
                let name = sym.name();
                let named = name.starts_with(b"_");
                if !named {
                    continue;
                }
                // Symbols in left-out sections, and in atoms not linked, stay out.
                let Some((a, off)) = self
                    .rt
                    .atom_at(member, sym.n_sect, sym.n_value)
                    .ok()
                    .filter(|&(a, _)| self.live.get(a as usize).copied().unwrap_or(false))
                else {
                    continue;
                };
                let out = self.atom(a)?.out;
                let number = numbers.iter().find(|n| n.0 == out).map_or(0, |n| n.1);
                kept.push((name, number, TEXT_VM + self.address(a)? + off));
            }
        }
        let mut strings: Vec<u8> = vec![b' ', 0];
        let names: Vec<&[u8]> = kept.iter().map(|k| k.0).collect();
        let strxs = splice::add_names(&mut strings, &names)?;
        let mut syms: Vec<u8> = Vec::with_capacity(16 * kept.len());
        for ((_, number, value), strx) in kept.iter().zip(strxs) {
            syms.extend_from_slice(&strx.to_le_bytes());
            syms.push(N_SECT);
            syms.push(*number);
            syms.extend_from_slice(&0u16.to_le_bytes());
            syms.extend_from_slice(&value.to_le_bytes());
        }
        strings.resize(strings.len().next_multiple_of(8), 0);
        let nsyms = (syms.len() / 16) as u32;

        let mut linkedit = fixups;
        let symoff = linkedit.len();
        linkedit.extend_from_slice(&syms);
        let stroff = linkedit.len();
        linkedit.extend_from_slice(&strings);
        let abs = |off: usize| (file_base + off as u64) as u32;

        // The load commands.
        let mut head: Vec<u8> = vec![0u8; 32];
        let mut commands: Vec<(u32, usize, usize)> = Vec::new();
        for (k, seg) in segments.iter().enumerate() {
            let at = head.len();
            let base = [0, TEXT_VM, TEXT_VM].get(k).copied().unwrap_or(TEXT_VM);
            splice::segment_command(&mut head, seg, base, 0)?;
            commands.push((LC_SEGMENT_64, at, head.len() - at));
        }
        let at = head.len();
        splice::segment_command(
            &mut head,
            &NewSegment {
                name: b"__LINKEDIT",
                at: 0,
                vmsize: 0,
                filesize: 0,
                prot: VM_READ,
                flags: 0,
                sections: Vec::new(),
            },
            0,
            0,
        )?;
        commands.push((LC_SEGMENT_64, at, head.len() - at));
        let mut command = |head: &mut Vec<u8>, cmd: u32, body: &[u8]| {
            let at = head.len();
            head.extend_from_slice(&cmd.to_le_bytes());
            head.extend_from_slice(&((8 + body.len()) as u32).to_le_bytes());
            head.extend_from_slice(body);
            commands.push((cmd, at, 8 + body.len()));
        };
        let words32 = |w: &[u32]| -> Vec<u8> { w.iter().flat_map(|v| v.to_le_bytes()).collect() };
        command(
            &mut head,
            LC_DYLD_CHAINED_FIXUPS,
            &words32(&[abs(0), symoff as u32]),
        );
        command(&mut head, LC_DYLD_EXPORTS_TRIE, &words32(&[abs(symoff), 0]));
        command(
            &mut head,
            LC_SYMTAB,
            &words32(&[
                abs(symoff),
                nsyms,
                abs(stroff),
                (linkedit.len() - stroff) as u32,
            ]),
        );
        // Every symbol is local, so the external and undefined ranges start
        // where the locals end, and are empty.
        let dysymtab = [
            0, nsyms, nsyms, 0, nsyms, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        command(&mut head, LC_DYSYMTAB, &words32(&dysymtab));
        let mut dylinker = words32(&[12]);
        dylinker.extend_from_slice(b"/usr/lib/dyld\0\0\0\0\0\0\0");
        command(&mut head, LC_LOAD_DYLINKER, &dylinker);
        command(&mut head, LC_UUID, &[0u8; 16]);
        command(
            &mut head,
            LC_BUILD_VERSION,
            &words32(&[1, MACOS_14, MACOS_14, 0]),
        );
        command(&mut head, LC_MAIN, &[0u8; 16]);
        let mut dylib = words32(&[24, 2, 0x0001_0000, 0x0001_0000]);
        dylib.extend_from_slice(b"/usr/lib/libSystem.B.dylib\0\0\0\0\0\0");
        command(&mut head, LC_LOAD_DYLIB, &dylib);
        command(&mut head, LC_FUNCTION_STARTS, &words32(&[abs(symoff), 0]));
        command(&mut head, LC_DATA_IN_CODE, &words32(&[abs(symoff), 0]));
        command(&mut head, LC_CODE_SIGNATURE, &words32(&[0, 0]));
        let threads = self
            .parts
            .iter()
            .any(|p| (p.0 == Out::ThreadVars) & (p.2 > p.1));
        let flags = MH_FLAGS | (u32::from(threads) * MH_HAS_TLV_DESCRIPTORS);
        let header = [
            0xfeed_facf,
            0x0100_000c,
            0,
            MH_EXECUTE,
            commands.len() as u32,
            (head.len() - 32) as u32,
            flags,
            0,
        ];
        put_bytes(&mut head, 0, &words32(&header))?;
        ((head.len() as u64) + PROGRAM_COMMANDS <= ROOM)
            .then_some(())
            .ok_or("the runtime's load commands leave no room")?;
        put_bytes(&mut bytes, 0, &head)?;

        // Each page's hash; the pages past what each segment holds are zeros.
        // From the code page on, the program's pages are the program's to
        // hash, the runtime's tail sharing the first of them included
        // (`splice.rs`), so the runtime stops at that page.
        let zero = zero_page_hash();
        let page = SIGNED_PAGE as u64;
        let mut hashes = Vec::with_capacity(file_base as usize / SIGNED_PAGE);
        for (from, to) in [
            (0, self.code.0),
            (self.data_at, self.data_file_end.next_multiple_of(page)),
        ] {
            hashes.resize((from / page) as usize, zero);
            splice::hash_pages(
                bytes.get(from as usize..to as usize).unwrap_or_default(),
                &mut hashes,
            );
        }
        hashes.resize(file_base as usize / SIGNED_PAGE, zero);
        let mut digest = crate::build::sha256::Sha256::new();
        for h in &hashes {
            digest.update(h);
        }
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(digest.finish_bytes().get(..16).unwrap_or_default());

        let host = Parsed {
            head: bytes.get(..PAGE as usize).unwrap_or_default().to_vec(),
            linkedit_off: file_base,
            linkedit,
            commands,
            sections: n,
            code: (self.code.0, code_section),
            text_vm: TEXT_VM,
            room: ROOM as usize,
            hashes,
            directory: directory(text_size),
            uuid,
        };
        Ok((bytes, host))
    }
}

/// A rebase-or-bind word that binds import `ordinal`, plus `addend`.
fn bind(ordinal: u32, addend: i64) -> Result<u64, String> {
    let addend = u8::try_from(addend).map_err(|_| "a C library address's addend is too big")?;
    (ordinal < 1 << 24)
        .then_some(())
        .ok_or("too many imports")?;
    Ok((1 << 63) | (u64::from(addend) << 24) | u64::from(ordinal))
}

/// An `add` or a load or store's twelve-bit offset, scaled by its access.
fn page_offset(insn: u32, low: u32) -> Result<u32, String> {
    let load = insn & 0x3b00_0000 == 0x3900_0000;
    // A vector register's 128-bit access, or else the size field's.
    let wide = insn & 0x0480_0000 == 0x0480_0000;
    let scale = if !load {
        0
    } else if wide {
        4
    } else {
        insn >> 30
    };
    low.is_multiple_of(1 << scale)
        .then_some(())
        .ok_or("a page offset isn't aligned to its access")?;
    Ok((insn & !(0xfff << 10)) | ((low >> scale) << 10))
}

fn put32(b: &mut [u8], at: usize, v: u32) -> Result<(), String> {
    splice::put(b, at, &v.to_le_bytes())
}

fn put_bytes(b: &mut [u8], at: usize, v: &[u8]) -> Result<(), String> {
    splice::put(b, at, v)
}

/// The SHA-256 of a page of zeros.
fn zero_page_hash() -> [u8; 32] {
    static ZERO: OnceLock<[u8; 32]> = OnceLock::new();
    *ZERO.get_or_init(|| {
        let mut h = crate::build::sha256::Sha256::new();
        h.update(&[0u8; SIGNED_PAGE]);
        h.finish_bytes()
    })
}

/// An ad-hoc, linker-signed code directory up to its hashes, as
/// `splice::splice` completes it.
fn directory(text_size: u64) -> Vec<u8> {
    let ident = b"app\0";
    let hash_offset = 88 + ident.len() as u32;
    let mut d = Vec::with_capacity(hash_offset as usize);
    for w in [
        0xfade_0c02u32,
        0,
        0x0002_0400,
        0x0002_0002,
        hash_offset,
        88,
        0,
        0,
        0,
    ] {
        d.extend_from_slice(&w.to_be_bytes());
    }
    d.extend_from_slice(&[32, 2, 0, 12]);
    d.extend_from_slice(&[0u8; 16]);
    d.extend_from_slice(&0u64.to_be_bytes());
    d.extend_from_slice(&0u64.to_be_bytes());
    d.extend_from_slice(&text_size.to_be_bytes());
    d.extend_from_slice(&1u64.to_be_bytes());
    d.extend_from_slice(ident);
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vector_load_is_scaled_by_sixteen() {
        // `ldr q0, [x0]`.
        assert_eq!(
            page_offset(0x3dc0_0000, 0x120),
            Ok(0x3dc0_0000 | (0x12 << 10))
        );
        // `ldr x0, [x0]`.
        assert_eq!(
            page_offset(0xf940_0000, 0x128),
            Ok(0xf940_0000 | (0x25 << 10))
        );
    }
}
