//! The surgical linker: a debug program on macOS arm64, spliced into a copy of
//! a host linked once per toolchain, with no linker process
//! (`design/CUSTOM_LINKER.md`).
//!
//! The host is the test host's link of all of `libburi_rt.a` and libSystem,
//! with room for more load commands (`build/test_host.rs`, [`Kind::App`]).
//! Each link clones it and adds the program before its `__LINKEDIT`:
//!
//! ```text
//! host's __TEXT __DATA_CONST __DATA | __BURI_TEXT __BURI_CONST __BURI_DATA | __LINKEDIT
//!                                     code, stubs  constants, a     data,    fixups + the program's,
//!                                                  slot per import  zeros    symbols + the program's,
//!                                                                            a new signature
//! ```
//!
//! `build/image.rs` lays the objects out and patches what's inside them. Here
//! the rest is patched: calls into the runtime by the host's symbol offsets,
//! absolute words as rebases and binds in the host's chained fixups, and C
//! library calls through a stub and a slot dyld binds. `LC_MAIN` points at the
//! program's `main`, `LC_UUID` is a digest of what was added, and the ad-hoc
//! signature reuses the host's hash of every page that didn't change.
//!
//! Opt-in while it's a prototype: [`SWITCH`] turns it on. Anything it can't
//! do is an `Err`, and the link falls back to lld ([`fell_back`]).

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and sizes in a host and objects already in memory, each \
              read through a bounds-checked accessor; positions are sums of \
              sizes that fit in memory, and relocation arithmetic wraps where \
              the range check that follows catches the result"
)]

use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::build::image::{self, Fixup, Laid, Slots};
use crate::build::test_host::{self, Host};
use crate::compiler::backend::{Profile, Target};

/// Links debug programs surgically when set to `1`.
pub const SWITCH: &str = "BURI_SURGICAL_LINK";

/// Whether a link for `target` under `profile` is spliced into the app host.
pub fn wanted(target: Target, profile: Profile) -> bool {
    test_host::wanted(target, profile) && std::env::var_os(SWITCH).is_some_and(|v| v == "1")
}

/// Why the first link that fell back to the linker did.
static FELL_BACK: Mutex<Option<String>> = Mutex::new(None);

/// Notes that a link asked to be made `how` ("surgically", "directly") fell
/// back to the linker, and why.
pub fn fall_back(how: &str, why: &str) {
    FELL_BACK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(|| format!("not linked {how}: {why}"));
}

/// What `--verbose` says about a link that fell back to the linker, if one
/// did.
pub fn fell_back() -> Option<String> {
    FELL_BACK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Links `objects` into `out`, against the app host `linker` links.
pub fn link(
    objects: &[&[u8]],
    linker: &crate::build::link::CDriver,
    out: &Path,
) -> Result<(), String> {
    let host = test_host::app(linker)?;
    let parsed = parsed(&host)?;
    let laid = image::lay_out(objects, &host.symbols, Slots::Yes)?;
    let spliced = splice(&parsed, laid)?;
    // A new file, never one an earlier link might share with the cache, and
    // a clone on APFS: only the pages written below are new blocks.
    let _ = std::fs::remove_file(out);
    std::fs::copy(&host.path, out).map_err(|e| format!("cannot copy the app host: {e}"))?;
    let write = || -> std::io::Result<()> {
        use std::os::unix::fs::FileExt as _;
        let file = std::fs::OpenOptions::new().write(true).open(out)?;
        file.write_all_at(&spliced.head, 0)?;
        file.set_len(parsed.linkedit_off)?;
        file.write_all_at(&spliced.program, parsed.linkedit_off)?;
        let after = parsed.linkedit_off + spliced.program.len() as u64;
        file.write_all_at(&spliced.linkedit, after)?;
        Ok(())
    };
    write().map_err(|e| format!("cannot write {}: {e}", out.display()))
}

// Mach-O.
pub(super) const LC_SEGMENT_64: u32 = 0x19;
pub(super) const LC_SYMTAB: u32 = 0x2;
pub(super) const LC_DYSYMTAB: u32 = 0xb;
pub(super) const LC_LOAD_DYLIB: u32 = 0xc;
pub(super) const LC_LOAD_DYLINKER: u32 = 0xe;
pub(super) const LC_UUID: u32 = 0x1b;
pub(super) const LC_CODE_SIGNATURE: u32 = 0x1d;
pub(super) const LC_FUNCTION_STARTS: u32 = 0x26;
pub(super) const LC_DATA_IN_CODE: u32 = 0x29;
const LC_SOURCE_VERSION: u32 = 0x2a;
pub(super) const LC_BUILD_VERSION: u32 = 0x32;
pub(super) const LC_MAIN: u32 = 0x8000_0028;
pub(super) const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
pub(super) const LC_DYLD_CHAINED_FIXUPS: u32 = 0x8000_0034;

pub(super) const PAGE: u64 = 16 * 1024;
/// The signature hashes pages of this size.
pub(super) const SIGNED_PAGE: usize = 4096;
/// `DYLD_CHAINED_PTR_64`: a rebase's target is a virtual address.
const PTR_64: u16 = 2;
/// `DYLD_CHAINED_PTR_64_OFFSET`, as Apple's `ld` writes: a rebase's target
/// is an offset from the Mach header. Otherwise as [`PTR_64`].
pub(super) const PTR_64_OFFSET: u16 = 6;
/// `DYLD_CHAINED_IMPORT`.
pub(super) const IMPORT: u32 = 1;
pub(super) const VM_READ: u32 = 1;
pub(super) const VM_WRITE: u32 = 2;
pub(super) const VM_EXECUTE: u32 = 4;
pub(super) const N_SECT: u8 = 0x0e;
pub(super) const S_ZEROFILL: u32 = 1;
pub(super) const S_THREAD_LOCAL_ZEROFILL: u32 = 0x12;
pub(super) const CODE_ATTRIBUTES: u32 = 0x8000_0400;

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    let mut w = [0u8; 4];
    w.copy_from_slice(
        at.checked_add(4)
            .and_then(|end| b.get(at..end))
            .ok_or("the app host is cut short")?,
    );
    Ok(u32::from_le_bytes(w))
}

fn u64_at(b: &[u8], at: usize) -> Result<u64, String> {
    let mut w = [0u8; 8];
    w.copy_from_slice(
        at.checked_add(8)
            .and_then(|end| b.get(at..end))
            .ok_or("the app host is cut short")?,
    );
    Ok(u64::from_le_bytes(w))
}

pub(super) fn put(b: &mut [u8], at: usize, bytes: &[u8]) -> Result<(), String> {
    at.checked_add(bytes.len())
        .and_then(|end| b.get_mut(at..end))
        .ok_or("a write past the end of what's being linked")?
        .copy_from_slice(bytes);
    Ok(())
}

fn slice(b: &[u8], at: u64, len: u64) -> Result<&[u8], String> {
    let (at, len) = (at as usize, len as usize);
    at.checked_add(len)
        .and_then(|end| b.get(at..end))
        .ok_or_else(|| "a part of the app host is outside it".to_string())
}

/// What a link needs of the host, read once per process, or written by
/// the direct linker (`build/direct.rs`).
pub(super) struct Parsed {
    /// Its first page, the Mach header and load commands in it.
    pub(super) head: Vec<u8>,
    /// Where its `__LINKEDIT` starts in the file, and its bytes.
    pub(super) linkedit_off: u64,
    pub(super) linkedit: Vec<u8>,
    /// The load commands: kind, offset in `head`, size.
    pub(super) commands: Vec<(u32, usize, usize)>,
    /// How many sections its segments have, for a new section's number.
    pub(super) sections: u8,
    pub(super) text_vm: u64,
    /// The first free address after its last segment but `__LINKEDIT`.
    pub(super) end_vm: u64,
    /// Where the first section begins: the room the load commands have.
    pub(super) room: usize,
    pub(super) libsystem: u32,
    /// Its page hashes, one per 4 KiB, from its signature.
    pub(super) hashes: Vec<[u8; 32]>,
    /// Its signature's code directory, up to the hashes.
    pub(super) directory: Vec<u8>,
    pub(super) uuid: [u8; 16],
}

fn parsed(host: &Host) -> Result<Arc<Parsed>, String> {
    static PARSED: OnceLock<Result<Arc<Parsed>, String>> = OnceLock::new();
    PARSED
        .get_or_init(|| parse(&host.path).map(Arc::new))
        .clone()
}

fn parse(path: &Path) -> Result<Parsed, String> {
    use std::os::unix::fs::FileExt as _;
    let io = |e: std::io::Error| format!("cannot read the app host: {e}");
    let file = std::fs::File::open(path).map_err(io)?;
    let mut head = vec![0u8; PAGE as usize];
    file.read_exact_at(&mut head, 0).map_err(io)?;
    (u32_at(&head, 0)? == 0xfeed_facf)
        .then_some(())
        .ok_or("the app host isn't a 64-bit Mach-O file")?;
    let (ncmds, sizeofcmds) = (u32_at(&head, 16)? as usize, u32_at(&head, 20)? as usize);
    (32 + sizeofcmds <= head.len())
        .then_some(())
        .ok_or("the app host's load commands don't fit in a page")?;
    let mut commands = Vec::with_capacity(ncmds);
    let (mut at, mut sections, mut dylibs) = (32usize, 0u32, Vec::new());
    let mut text_vm = None;
    let (mut end_vm, mut room) = (0u64, usize::MAX);
    let mut linkedit = None;
    let mut signature = None;
    let mut uuid = [0u8; 16];
    for _ in 0..ncmds {
        let (cmd, size) = (u32_at(&head, at)?, u32_at(&head, at + 4)? as usize);
        match cmd {
            LC_SEGMENT_64 => {
                let name = head.get(at + 8..at + 24).unwrap_or_default();
                let (vm, vmsize, fileoff) = (
                    u64_at(&head, at + 24)?,
                    u64_at(&head, at + 32)?,
                    u64_at(&head, at + 40)?,
                );
                let nsects = u32_at(&head, at + 64)?;
                if name.starts_with(b"__LINKEDIT\0") {
                    linkedit = Some((vm, fileoff, u64_at(&head, at + 48)?));
                } else {
                    end_vm = end_vm.max(vm + vmsize);
                }
                if name.starts_with(b"__TEXT\0") {
                    text_vm = Some(vm);
                }
                for i in 0..nsects as usize {
                    let s = at + 72 + 80 * i;
                    let offset = u32_at(&head, s + 48)?;
                    // A zero-fill section's offset is 0.
                    if offset != 0 {
                        room = room.min(offset as usize);
                    }
                }
                sections += nsects;
            }
            LC_LOAD_DYLIB => {
                dylibs.push(head.get(at + u32_at(&head, at + 8)? as usize..at + size));
            }
            LC_UUID => {
                uuid.copy_from_slice(head.get(at + 8..at + 24).ok_or("a cut-short LC_UUID")?);
            }
            LC_CODE_SIGNATURE => {
                signature = Some((u32_at(&head, at + 8)?, u32_at(&head, at + 12)?));
            }
            LC_SYMTAB
            | LC_DYSYMTAB
            | LC_LOAD_DYLINKER
            | LC_FUNCTION_STARTS
            | LC_DATA_IN_CODE
            | LC_SOURCE_VERSION
            | LC_BUILD_VERSION
            | LC_MAIN
            | LC_DYLD_EXPORTS_TRIE
            | LC_DYLD_CHAINED_FIXUPS => {}
            other => return Err(format!("the app host has a load command {other:#x}")),
        }
        commands.push((cmd, at, size));
        at += size;
    }
    let (_, linkedit_off, linkedit_size) = linkedit.ok_or("the app host has no __LINKEDIT")?;
    let mut linkedit = vec![0u8; linkedit_size as usize];
    file.read_exact_at(&mut linkedit, linkedit_off)
        .map_err(io)?;
    let (sig_off, sig_size) = signature.ok_or("the app host isn't signed")?;
    let sig = slice(
        &linkedit,
        u64::from(sig_off) - linkedit_off,
        u64::from(sig_size),
    )?;
    let be = |at: usize| -> Result<u32, String> {
        let b = sig.get(at..at + 4).ok_or("a cut-short signature")?;
        Ok(u32::from_be_bytes([
            b.first().copied().unwrap_or(0),
            b.get(1).copied().unwrap_or(0),
            b.get(2).copied().unwrap_or(0),
            b.get(3).copied().unwrap_or(0),
        ]))
    };
    ([be(0)?, be(8)?, be(12)?] == [0xfade_0cc0, 1, 0])
        .then_some(())
        .ok_or("the app host's signature isn't one code directory")?;
    let cd = be(16)? as usize;
    let directory = sig.get(cd..).ok_or("a cut-short signature")?;
    let bed = |at: usize| be(cd + at);
    let (hash_offset, slots) = (bed(16)? as usize, bed(28)? as usize);
    let shape = directory.get(36..40).unwrap_or_default();
    ((bed(0)?, bed(24)?, shape) == (0xfade_0c02, 0, [32, 2, 0, 12].as_slice()))
        .then_some(())
        .ok_or("the app host's code directory isn't SHA-256 over 4 KiB pages")?;
    let hashes = directory
        .get(hash_offset..hash_offset + 32 * slots)
        .ok_or("a cut-short code directory")?
        .as_chunks::<32>()
        .0
        .to_vec();
    let libsystem = dylibs
        .iter()
        .position(|n| n.is_some_and(|n| n.starts_with(b"/usr/lib/libSystem.B.dylib\0")))
        .ok_or("the app host doesn't load libSystem")? as u32
        + 1;
    Ok(Parsed {
        directory: directory.get(..hash_offset).unwrap_or_default().to_vec(),
        head,
        linkedit_off,
        linkedit,
        commands,
        sections: u8::try_from(sections).map_err(|_| "the app host has too many sections")?,
        text_vm: text_vm.ok_or("the app host has no __TEXT")?,
        end_vm,
        room,
        libsystem,
        hashes,
        uuid,
    })
}

/// One of the program's segments.
pub(super) struct NewSegment {
    pub(super) name: &'static [u8],
    /// From the image's first byte, in memory and in the file alike.
    pub(super) at: u64,
    pub(super) vmsize: u64,
    pub(super) filesize: u64,
    pub(super) prot: u32,
    pub(super) flags: u32,
    pub(super) sections: Vec<NewSection>,
}

pub(super) struct NewSection {
    pub(super) name: &'static [u8],
    pub(super) at: u64,
    pub(super) size: u64,
    pub(super) flags: u32,
    /// Its alignment, as a power of two's exponent.
    pub(super) align: u32,
}

/// The host's first page with the new load commands, and everything from its
/// `__LINKEDIT` on: the program, then the new `__LINKEDIT`.
pub(super) fn splice(host: &Parsed, mut laid: Laid<'_>) -> Result<Spliced, String> {
    let base = host.end_vm.next_multiple_of(PAGE);
    let file_base = host.linkedit_off;
    let base_off = base - host.text_vm;
    let file_len = (laid.data_at + laid.data).next_multiple_of(PAGE);
    let mut app = std::mem::take(&mut laid.bytes);
    app.resize(file_len as usize, 0);

    // The program's segments, each a whole number of pages.
    let mut segments = vec![NewSegment {
        name: b"__BURI_TEXT",
        at: 0,
        vmsize: laid.const_at,
        filesize: laid.const_at,
        prot: VM_READ | VM_EXECUTE,
        flags: 0,
        sections: vec![NewSection {
            name: b"__text",
            at: 0,
            size: laid.text,
            flags: CODE_ATTRIBUTES,
            align: 4,
        }],
    }];
    // The slots alone keep it from being empty.
    (laid.data_at > laid.const_at)
        .then_some(())
        .ok_or("a program with no constants")?;
    segments.push(NewSegment {
        name: b"__BURI_CONST",
        at: laid.const_at,
        vmsize: laid.data_at - laid.const_at,
        filesize: laid.data_at - laid.const_at,
        prot: VM_READ | VM_WRITE,
        // Not `SG_READ_ONLY`, as the host's `__DATA_CONST` is: the kernel
        // refuses to start a program with a second such segment.
        flags: 0,
        sections: [
            (b"__const".as_slice(), laid.const_at, laid.sites_at),
            // Where the runtime looks for the places aborts name.
            (b"__buri_sites", laid.sites_at, laid.const_at + laid.consts),
        ]
        .into_iter()
        .filter(|&(_, from, to)| to > from)
        .map(|(name, from, to)| NewSection {
            name,
            at: from,
            size: to - from,
            flags: 0,
            align: 4,
        })
        .collect(),
    });
    segments.push(NewSegment {
        name: b"__BURI_DATA",
        at: laid.data_at,
        vmsize: laid.total - laid.data_at,
        filesize: file_len - laid.data_at,
        prot: VM_READ | VM_WRITE,
        flags: 0,
        sections: vec![
            NewSection {
                name: b"__data",
                at: laid.data_at,
                size: laid.data,
                flags: 0,
                align: 4,
            },
            NewSection {
                name: b"__bss",
                at: laid.data_at + laid.data,
                size: laid.total - laid.data_at - laid.data,
                flags: S_ZEROFILL,
                align: 4,
            },
        ],
    });
    let section_number = |area: u8| -> u8 {
        let mut n = host.sections;
        for seg in &segments {
            for s in &seg.sections {
                n += 1;
                let of = match (seg.name, s.name) {
                    (b"__BURI_TEXT", _) => image::IN_TEXT,
                    (b"__BURI_CONST", b"__buri_sites") => image::IN_SITES,
                    (b"__BURI_CONST", _) => image::IN_CONST,
                    (_, b"__data") => image::IN_DATA,
                    _ => image::IN_ZERO,
                };
                if of == area {
                    return n;
                }
            }
        }
        n
    };

    // The imports the C library answers, each bound in its slot and reached
    // through its stub.
    let fixups_cmd = command(host, LC_DYLD_CHAINED_FIXUPS)?;
    let chained = linkedit_part(host, fixups_cmd, 8)?;
    let (starts_off, imports_off, symbols_off, imports_count, imports_format) = (
        u32_at(chained, 4)? as usize,
        u32_at(chained, 8)? as usize,
        u32_at(chained, 12)? as usize,
        u32_at(chained, 16)? as usize,
        u32_at(chained, 20)?,
    );
    ([u32_at(chained, 0)?, imports_format, u32_at(chained, 24)?] == [0, IMPORT, 0])
        .then_some(())
        .ok_or("the app host's chained fixups aren't in the plain format")?;
    let mut host_imports: crate::hash::Map<&[u8], u32> = crate::hash::Map::default();
    let pool = chained.get(symbols_off..).unwrap_or_default();
    for i in 0..imports_count {
        let word = u32_at(chained, imports_off + 4 * i)?;
        let name = pool.get((word >> 9) as usize..).unwrap_or_default();
        let name = name.split(|&c| c == 0).next().unwrap_or_default();
        host_imports.entry(name).or_insert(i as u32);
    }
    // dyld takes one pointer format for every segment, so the program's
    // chains use the host's.
    let host_segs = u32_at(chained, starts_off)? as usize;
    let mut format = PTR_64;
    for i in 0..host_segs {
        let at = u32_at(chained, starts_off + 4 + 4 * i)? as usize;
        if at != 0 {
            let word = u32_at(chained, starts_off + at + 4)?;
            format = (word >> 16) as u16;
            break;
        }
    }
    let rebase_from = match format {
        PTR_64 => 0,
        PTR_64_OFFSET => host.text_vm,
        other => return Err(format!("the app host's pointers are in format {other}")),
    };
    let mut new_imports: Vec<Vec<u8>> = Vec::new();
    let mut ordinals: Vec<Option<u32>> = Vec::with_capacity(laid.imports.len());
    for import in &laid.imports {
        if import.host.is_some() {
            ordinals.push(None);
            continue;
        }
        let mut name = b"_".to_vec();
        name.extend_from_slice(import.name.as_bytes());
        let ordinal = match host_imports.get(name.as_slice()) {
            Some(&o) => o,
            None => {
                let o = (imports_count + new_imports.len()) as u32;
                new_imports.push(name);
                o
            }
        };
        ordinals.push(Some(ordinal));
    }
    // The stubs: `adrp x16, slot; ldr x16, [x16, slot]; br x16`.
    for (i, ordinal) in ordinals.iter().enumerate() {
        if ordinal.is_none() {
            continue;
        }
        let (stub, slot) = (laid.stubs + 16 * i as u64, laid.slots + 8 * i as u64);
        for (k, w) in stub_words(stub, slot).iter().enumerate() {
            put(&mut app, (stub + 4 * k as u64) as usize, &w.to_le_bytes())?;
        }
    }

    // Every word a fixup leaves: the slots, then the objects' own.
    let mut words: Vec<(u64, u64)> = Vec::new();
    let bind = |ordinal: u32, addend: i64| -> Result<u64, String> {
        let addend = u8::try_from(addend).map_err(|_| "a C library address's addend is too big")?;
        (ordinal < 1 << 24)
            .then_some(())
            .ok_or("too many imports")?;
        Ok((1 << 63) | (u64::from(addend) << 24) | u64::from(ordinal))
    };
    let rebase = |target: u64| -> Result<u64, String> {
        let target = target.wrapping_sub(rebase_from);
        (target < 1 << 36)
            .then_some(target)
            .ok_or_else(|| "an address past what a rebase holds".to_string())
    };
    for (i, ordinal) in ordinals.iter().enumerate() {
        if let Some(o) = ordinal {
            words.push((laid.slots + 8 * i as u64, bind(*o, 0)?));
        }
    }
    for f in &laid.fixups {
        let import = laid.imports.get(f.import as usize);
        match f.kind {
            Fixup::WORD => {
                let word = if f.import == Fixup::SELF {
                    rebase(base.wrapping_add_signed(f.addend))?
                } else {
                    let offset = import
                        .and_then(|i| i.host)
                        .ok_or("a pointer to a system symbol")?;
                    rebase((host.text_vm + offset).wrapping_add_signed(f.addend))?
                };
                words.push((f.at, word));
            }
            _ => {
                let target = match import.and_then(|i| i.host) {
                    Some(offset) => host.text_vm + offset,
                    None => base + laid.stubs + 16 * u64::from(f.import),
                };
                let place = base + f.at;
                let delta = target
                    .wrapping_add_signed(f.addend)
                    .wrapping_sub(place)
                    .cast_signed();
                // Both ends are instructions, so the distance is in whole words.
                (-(1i64 << 27)..(1i64 << 27))
                    .contains(&delta)
                    .then_some(())
                    .ok_or("a call into the host is out of reach")?;
                let at = f.at as usize;
                let insn = u32_at(&app, at)?;
                let insn = (insn & 0xfc00_0000) | ((delta >> 2) as u32 & 0x03ff_ffff);
                put(&mut app, at, &insn.to_le_bytes())?;
            }
        }
    }
    words.sort_unstable_by_key(|w| w.0);

    // The chains, a page at a time in each segment that has fixups.
    let mut starts: Vec<Option<Vec<u8>>> = Vec::new();
    for seg in &segments {
        starts.push(chain(&mut app, &words, seg, base_off, format)?);
    }

    // The new chained fixups: the host's segments, the program's, then
    // `__LINKEDIT`; the host's imports and the new ones.
    let mut fixups = vec![0u8; 32];
    let image_at = fixups.len();
    let segs = host_segs + segments.len();
    fixups.resize(image_at + 4 + 4 * segs, 0);
    put(&mut fixups, image_at, &(segs as u32).to_le_bytes())?;
    let mut per_seg: Vec<Option<&[u8]>> = Vec::with_capacity(segs);
    for i in 0..host_segs {
        let at = u32_at(chained, starts_off + 4 + 4 * i)? as usize;
        per_seg.push(if at == 0 {
            None
        } else {
            let from = starts_off + at;
            Some(
                chained
                    .get(from..from + u32_at(chained, from)? as usize)
                    .ok_or("a cut-short chain start")?,
            )
        });
    }
    let linkedit_starts = per_seg
        .pop()
        .ok_or("the app host's fixups have no segments")?;
    per_seg.extend(starts.iter().map(Option::as_deref));
    per_seg.push(linkedit_starts);
    for (i, s) in per_seg.iter().enumerate() {
        if let Some(s) = s {
            fixups.resize(fixups.len().next_multiple_of(8), 0);
            let at = (fixups.len() - image_at) as u32;
            put(&mut fixups, image_at + 4 + 4 * i, &at.to_le_bytes())?;
            fixups.extend_from_slice(s);
        }
    }
    fixups.resize(fixups.len().next_multiple_of(4), 0);
    let new_imports_off = fixups.len();
    fixups.extend_from_slice(
        chained
            .get(imports_off..imports_off + 4 * imports_count)
            .ok_or("cut-short imports")?,
    );
    let host_pool = chained
        .get(symbols_off..)
        .ok_or("a cut-short symbol pool")?;
    let mut pool_len = host_pool.len();
    for name in &new_imports {
        let word = (u32::try_from(pool_len).map_err(|_| "too many names")? << 9)
            | libsystem_ordinal(host)?;
        fixups.extend_from_slice(&word.to_le_bytes());
        pool_len += name.len() + 1;
    }
    let new_symbols_off = fixups.len();
    fixups.extend_from_slice(host_pool);
    for name in &new_imports {
        fixups.extend_from_slice(name);
        fixups.push(0);
    }
    fixups.resize(fixups.len().next_multiple_of(8), 0);
    put(&mut fixups, 4, &(image_at as u32).to_le_bytes())?;
    put(&mut fixups, 8, &(new_imports_off as u32).to_le_bytes())?;
    put(&mut fixups, 12, &(new_symbols_off as u32).to_le_bytes())?;
    put(
        &mut fixups,
        16,
        &((imports_count + new_imports.len()) as u32).to_le_bytes(),
    )?;
    put(&mut fixups, 20, &IMPORT.to_le_bytes())?;

    // The symbol table: the host's locals, the program's symbols as locals,
    // then the host's globals and undefined symbols.
    let symtab = command(host, LC_SYMTAB)?;
    let dysymtab = command(host, LC_DYSYMTAB)?;
    let (symoff, nsyms, stroff, strsize) = (
        u64::from(u32_at(&host.head, symtab + 8)?),
        u64::from(u32_at(&host.head, symtab + 12)?),
        u64::from(u32_at(&host.head, symtab + 16)?),
        u64::from(u32_at(&host.head, symtab + 20)?),
    );
    let nlocal = u32_at(&host.head, dysymtab + 12)? as usize;
    let host_syms = slice(&host.linkedit, symoff - host.linkedit_off, 16 * nsyms)?;
    let mut strings = slice(&host.linkedit, stroff - host.linkedit_off, strsize)?.to_vec();
    let added = laid.symbols.len();
    let mut syms = Vec::with_capacity(host_syms.len() + 16 * added);
    syms.extend_from_slice(host_syms.get(..16 * nlocal).ok_or("cut-short symbols")?);
    let names: Vec<&[u8]> = laid.symbols.iter().map(|s| s.0).collect();
    let strxs = add_names(&mut strings, &names)?;
    for ((_, at, area), strx) in laid.symbols.iter().zip(strxs) {
        syms.extend_from_slice(&strx.to_le_bytes());
        syms.push(N_SECT);
        syms.push(section_number(*area));
        syms.extend_from_slice(&0u16.to_le_bytes());
        syms.extend_from_slice(&(base + at).to_le_bytes());
    }
    syms.extend_from_slice(host_syms.get(16 * nlocal..).unwrap_or_default());
    strings.resize(strings.len().next_multiple_of(8), 0);
    let (indirect_off, indirect_n) = (
        u64::from(u32_at(&host.head, dysymtab + 56)?),
        u64::from(u32_at(&host.head, dysymtab + 60)?),
    );
    let mut indirect = Vec::with_capacity(4 * indirect_n as usize);
    for i in 0..indirect_n as usize {
        let e = u32_at(
            &host.linkedit,
            (indirect_off - host.linkedit_off) as usize + 4 * i,
        )?;
        // Past the locals, as every entry that names a symbol is.
        let e = if e & 0xc000_0000 == 0 {
            e + added as u32
        } else {
            e
        };
        indirect.extend_from_slice(&e.to_le_bytes());
    }
    for off in [32, 40, 48, 64, 72] {
        (u32_at(&host.head, dysymtab + off)? == 0)
            .then_some(())
            .ok_or("the app host has old-style dynamic tables")?;
    }

    // The new `__LINKEDIT`, its parts in the host's order.
    let mut parts: Vec<(u64, Vec<u8>, Part)> = vec![
        (symoff, syms, Part::Symbols),
        (stroff, strings, Part::Strings),
        (indirect_off, indirect, Part::Indirect),
        (
            u64::from(u32_at(&host.head, fixups_cmd + 8)?),
            fixups,
            Part::Data(LC_DYLD_CHAINED_FIXUPS),
        ),
    ];
    for kind in [LC_DYLD_EXPORTS_TRIE, LC_FUNCTION_STARTS, LC_DATA_IN_CODE] {
        let at = command(host, kind)?;
        parts.push((
            u64::from(u32_at(&host.head, at + 8)?),
            linkedit_part(host, at, 8)?.to_vec(),
            Part::Data(kind),
        ));
    }
    parts.sort_by_key(|p| p.0);
    let linkedit_off = file_base + file_len;
    let mut linkedit = Vec::new();
    let mut placed: Vec<(Part, u64, u64)> = Vec::new();
    for (_, bytes, part) in &parts {
        linkedit.resize(linkedit.len().next_multiple_of(8), 0);
        placed.push((
            *part,
            linkedit_off + linkedit.len() as u64,
            bytes.len() as u64,
        ));
        linkedit.extend_from_slice(bytes);
    }
    linkedit.resize(linkedit.len().next_multiple_of(16), 0);
    let code_limit = linkedit_off + linkedit.len() as u64;
    let slots = (code_limit as usize).div_ceil(SIGNED_PAGE);
    let hash_offset = host.directory.len();
    let signature_len = 24 + hash_offset + 32 * slots;
    let linkedit_size = linkedit.len() as u64 + signature_len as u64;
    let linkedit_vm = (base + laid.total).next_multiple_of(PAGE);
    let at = |part: Part| placed.iter().find(|p| p.0 == part).map(|p| (p.1, p.2));

    // The load commands.
    let mut head = host.head.clone();
    let mut commands: Vec<u8> = Vec::new();
    let mut uuid_at = None;
    for &(cmd, from, size) in &host.commands {
        let mut c = host
            .head
            .get(from..from + size)
            .unwrap_or_default()
            .to_vec();
        match cmd {
            LC_SEGMENT_64 if c.get(8..19) == Some(b"__LINKEDIT\0") => {
                for seg in &segments {
                    segment_command(&mut commands, seg, base, file_base)?;
                }
                put(&mut c, 24, &linkedit_vm.to_le_bytes())?;
                put(
                    &mut c,
                    32,
                    &linkedit_size.next_multiple_of(PAGE).to_le_bytes(),
                )?;
                put(&mut c, 40, &linkedit_off.to_le_bytes())?;
                put(&mut c, 48, &linkedit_size.to_le_bytes())?;
            }
            LC_SYMTAB => {
                let (s, n) = at(Part::Symbols).ok_or("no symbols")?;
                let (t, len) = at(Part::Strings).ok_or("no strings")?;
                put(&mut c, 8, &(s as u32).to_le_bytes())?;
                put(&mut c, 12, &((n / 16) as u32).to_le_bytes())?;
                put(&mut c, 16, &(t as u32).to_le_bytes())?;
                put(&mut c, 20, &(len as u32).to_le_bytes())?;
            }
            LC_DYSYMTAB => {
                let (i, _) = at(Part::Indirect).ok_or("no indirect symbols")?;
                let more = |c: &[u8], off: usize| u32_at(c, off).map(|v| v + added as u32);
                let (nlocals, iext, iundef) = (more(&c, 12)?, more(&c, 16)?, more(&c, 24)?);
                put(&mut c, 12, &nlocals.to_le_bytes())?;
                put(&mut c, 16, &iext.to_le_bytes())?;
                put(&mut c, 24, &iundef.to_le_bytes())?;
                put(&mut c, 56, &(i as u32).to_le_bytes())?;
            }
            LC_DYLD_CHAINED_FIXUPS
            | LC_DYLD_EXPORTS_TRIE
            | LC_FUNCTION_STARTS
            | LC_DATA_IN_CODE => {
                let (off, len) = at(Part::Data(cmd)).ok_or("a lost part of __LINKEDIT")?;
                put(&mut c, 8, &(off as u32).to_le_bytes())?;
                put(&mut c, 12, &(len as u32).to_le_bytes())?;
            }
            LC_CODE_SIGNATURE => {
                put(&mut c, 8, &(code_limit as u32).to_le_bytes())?;
                put(&mut c, 12, &(signature_len as u32).to_le_bytes())?;
            }
            LC_MAIN => {
                put(&mut c, 8, &(base_off + laid.entry).to_le_bytes())?;
            }
            LC_UUID => uuid_at = Some(32 + commands.len() + 8),
            _ => {}
        }
        commands.extend_from_slice(&c);
    }
    let end = 32 + commands.len();
    (end <= host.room)
        .then_some(())
        .ok_or("the app host has no room for the program's load commands")?;
    let old_end = 32 + u32_at(&host.head, 20)? as usize;
    put(&mut head, 32, &commands)?;
    head.get_mut(end..old_end.max(end))
        .ok_or("cut-short load commands")?
        .fill(0);
    let ncmds = u32_at(&head, 16)? + segments.len() as u32;
    put(&mut head, 16, &ncmds.to_le_bytes())?;
    put(&mut head, 20, &((end - 32) as u32).to_le_bytes())?;

    // The signature: the host's hash of every page that is still the host's,
    // and the program's and the new `__LINKEDIT`'s own. The program is whole
    // pages, so no page holds both.
    let header_pages = old_end.max(end).div_ceil(SIGNED_PAGE);
    let host_pages = (file_base as usize) / SIGNED_PAGE;
    let page_hash = |bytes: &[u8]| {
        crate::build::counted::add(crate::build::counted::Count::PagesHashed);
        let mut h = crate::build::sha256::Sha256::new();
        h.update(bytes);
        h.finish_bytes()
    };
    (file_base as usize)
        .is_multiple_of(SIGNED_PAGE)
        .then_some(())
        .ok_or("the app host's __LINKEDIT isn't on a page")?;
    let mut hashes: Vec<[u8; 32]> = Vec::with_capacity(slots);
    // Hashed once the UUID is in.
    hashes.resize(header_pages.min(host_pages), [0; 32]);
    hashes.extend_from_slice(
        host.hashes
            .get(hashes.len()..host_pages)
            .ok_or("the app host's signature is short")?,
    );
    hash_pages(&app, &mut hashes);
    hash_pages(&linkedit, &mut hashes);
    (hashes.len() == slots)
        .then_some(())
        .ok_or("the signature's pages don't cover the file")?;

    // The UUID: a digest of the new load commands and of every new page,
    // through the pages' own hashes.
    let mut digest = crate::build::sha256::Sha256::new();
    digest.update(&host.uuid);
    digest.update(head.get(..end).unwrap_or_default());
    for h in hashes.get(host_pages..).unwrap_or_default() {
        digest.update(h);
    }
    let sum = digest.finish_bytes();
    let uuid_at = uuid_at.ok_or("the app host has no LC_UUID")?;
    put(&mut head, uuid_at, sum.get(..16).unwrap_or_default())?;
    for (page, hash) in hashes.iter_mut().enumerate().take(header_pages) {
        let from = page * SIGNED_PAGE;
        *hash = page_hash(
            head.get(from..from + SIGNED_PAGE)
                .ok_or("a page past the header")?,
        );
    }

    let mut directory = host.directory.clone();
    let cd_len = (hash_offset + 32 * slots) as u32;
    directory
        .get_mut(4..8)
        .ok_or("cut-short")?
        .copy_from_slice(&cd_len.to_be_bytes());
    directory
        .get_mut(28..32)
        .ok_or("cut-short")?
        .copy_from_slice(&(slots as u32).to_be_bytes());
    directory
        .get_mut(32..36)
        .ok_or("cut-short")?
        .copy_from_slice(&(code_limit as u32).to_be_bytes());
    let mut signature = Vec::with_capacity(signature_len);
    signature.extend_from_slice(&0xfade_0cc0u32.to_be_bytes());
    signature.extend_from_slice(&(signature_len as u32).to_be_bytes());
    signature.extend_from_slice(&1u32.to_be_bytes());
    signature.extend_from_slice(&0u32.to_be_bytes());
    signature.extend_from_slice(&24u32.to_be_bytes());
    signature.extend_from_slice(&0u32.to_be_bytes());
    signature.extend_from_slice(&directory);
    for hash in &hashes {
        signature.extend_from_slice(hash);
    }

    linkedit.extend_from_slice(&signature);
    head.truncate(old_end.max(end));
    Ok(Spliced {
        head,
        program: app,
        linkedit,
    })
}

/// What [`splice`] makes: the file's first page, and what follows the host's
/// last segment, written one after the other.
pub(super) struct Spliced {
    /// The host's first page with the new load commands.
    pub(super) head: Vec<u8>,
    /// The program's segments, whole pages.
    pub(super) program: Vec<u8>,
    /// The new `__LINKEDIT`, its signature last.
    pub(super) linkedit: Vec<u8>,
}

/// Writes the chain of every word in `words` (sorted, from `bytes`' first
/// byte) that falls in `seg`, and answers the segment's
/// `dyld_chained_starts_in_segment`, or `None` when it has no fixups.
/// `offset` is where `bytes` starts from the Mach header.
pub(super) fn chain(
    bytes: &mut [u8],
    words: &[(u64, u64)],
    seg: &NewSegment,
    offset: u64,
    format: u16,
) -> Result<Option<Vec<u8>>, String> {
    let from = words.partition_point(|w| w.0 < seg.at);
    let to = words.partition_point(|w| w.0 < seg.at + seg.filesize);
    let mine = words.get(from..to).unwrap_or_default();
    if mine.is_empty() {
        return Ok(None);
    }
    (seg.prot & VM_WRITE != 0)
        .then_some(())
        .ok_or("an absolute address in code")?;
    // The file's pages only: dyld maps every page a segment's starts count
    // from the file, so counting its zero-fill would fill it with the bytes
    // that follow it in the file.
    let pages = seg.filesize.div_ceil(PAGE) as usize;
    let mut page_start = vec![0xffffu16; pages];
    for (k, &(at, word)) in mine.iter().enumerate() {
        (at % 4 == 0)
            .then_some(())
            .ok_or("an absolute address isn't aligned")?;
        let page = ((at - seg.at) / PAGE) as usize;
        let next = mine
            .get(k + 1)
            .filter(|n| (n.0 - seg.at) / PAGE == page as u64)
            .map_or(0, |n| (n.0 - at) / 4);
        if let Some(start) = page_start.get_mut(page).filter(|s| **s == 0xffff) {
            *start = ((at - seg.at) % PAGE) as u16;
        }
        put(bytes, at as usize, &(word | (next << 51)).to_le_bytes())?;
    }
    let mut s = Vec::with_capacity(22 + 2 * pages);
    s.extend_from_slice(&((22 + 2 * pages) as u32).to_le_bytes());
    s.extend_from_slice(&(PAGE as u16).to_le_bytes());
    s.extend_from_slice(&format.to_le_bytes());
    s.extend_from_slice(&(offset + seg.at).to_le_bytes());
    s.extend_from_slice(&0u32.to_le_bytes());
    s.extend_from_slice(&(pages as u16).to_le_bytes());
    for p in page_start {
        s.extend_from_slice(&p.to_le_bytes());
    }
    Ok(Some(s))
}

/// `adrp x16, slot; ldr x16, [x16, slot]; br x16`: a stub at `stub` that
/// jumps where the eight-byte slot at `slot` says.
pub(super) fn stub_words(stub: u64, slot: u64) -> [u32; 3] {
    let pages = ((slot >> 12).wrapping_sub(stub >> 12)) as u32;
    [
        0x9000_0010 | ((pages & 3) << 29) | (((pages >> 2) & 0x7_ffff) << 5),
        0xf940_0210 | ((((slot & 0xfff) / 8) as u32) << 10),
        0xd61f_0200,
    ]
}

/// Whether a section of these flags has no bytes in the file.
pub(super) fn zero_filled(flags: u32) -> bool {
    [S_ZEROFILL, S_THREAD_LOCAL_ZEROFILL].contains(&(flags & 0xff))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Symbols,
    Strings,
    Indirect,
    Data(u32),
}

/// Where the load command of `kind` is in the host's first page.
fn command(host: &Parsed, kind: u32) -> Result<usize, String> {
    host.commands
        .iter()
        .find(|c| c.0 == kind)
        .map(|c| c.1)
        .ok_or_else(|| format!("the app host has no load command {kind:#x}"))
}

/// The bytes a `linkedit_data_command` at `at` names, `field` bytes in.
fn linkedit_part(host: &Parsed, at: usize, field: usize) -> Result<&[u8], String> {
    let (off, size) = (
        u32_at(&host.head, at + field)?,
        u32_at(&host.head, at + field + 4)?,
    );
    if size == 0 {
        return Ok(&[]);
    }
    slice(
        &host.linkedit,
        u64::from(off)
            .checked_sub(host.linkedit_off)
            .ok_or("a part of __LINKEDIT before it")?,
        u64::from(size),
    )
}

fn libsystem_ordinal(host: &Parsed) -> Result<u32, String> {
    (host.libsystem < 256)
        .then_some(host.libsystem)
        .ok_or_else(|| "libSystem's ordinal is too big".to_string())
}

/// Appends an `LC_SEGMENT_64` for `seg`.
pub(super) fn segment_command(
    out: &mut Vec<u8>,
    seg: &NewSegment,
    base: u64,
    file_base: u64,
) -> Result<(), String> {
    let name16 = |name: &[u8]| {
        let mut n = [0u8; 16];
        n.iter_mut().zip(name).for_each(|(d, s)| *d = *s);
        n
    };
    out.extend_from_slice(&LC_SEGMENT_64.to_le_bytes());
    out.extend_from_slice(&((72 + 80 * seg.sections.len()) as u32).to_le_bytes());
    out.extend_from_slice(&name16(seg.name));
    out.extend_from_slice(&(base + seg.at).to_le_bytes());
    out.extend_from_slice(&seg.vmsize.to_le_bytes());
    let fileoff = file_base + seg.at;
    out.extend_from_slice(&fileoff.to_le_bytes());
    out.extend_from_slice(&seg.filesize.to_le_bytes());
    out.extend_from_slice(&seg.prot.to_le_bytes());
    out.extend_from_slice(&seg.prot.to_le_bytes());
    out.extend_from_slice(&(seg.sections.len() as u32).to_le_bytes());
    out.extend_from_slice(&seg.flags.to_le_bytes());
    for s in &seg.sections {
        out.extend_from_slice(&name16(s.name));
        out.extend_from_slice(&name16(seg.name));
        out.extend_from_slice(&(base + s.at).to_le_bytes());
        out.extend_from_slice(&s.size.to_le_bytes());
        let offset = if zero_filled(s.flags) {
            0
        } else {
            u32::try_from(file_base + s.at).map_err(|_| "the program is too large")?
        };
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&s.align.to_le_bytes());
        out.extend_from_slice(&[0u8; 8]);
        out.extend_from_slice(&s.flags.to_le_bytes());
        out.extend_from_slice(&[0u8; 12]);
    }
    Ok(())
}

/// Appends each of `names` to `strings`, ended by a NUL, and returns where
/// each starts. A name given twice is written once. Half a program's names
/// repeat another object's, and sharing tails as well, as `ld` does, saves
/// nothing more here.
pub(super) fn add_names(strings: &mut Vec<u8>, names: &[&[u8]]) -> Result<Vec<u32>, String> {
    let mut seen: crate::hash::Map<&[u8], u32> = crate::hash::Map::default();
    seen.reserve(names.len());
    let mut at = Vec::with_capacity(names.len());
    for &name in names {
        let next = u32::try_from(strings.len()).map_err(|_| "too many symbol names")?;
        let start = *seen.entry(name).or_insert(next);
        if start == next {
            strings.extend_from_slice(name);
            strings.push(0);
        }
        at.push(start);
    }
    Ok(at)
}

/// Appends the hash of each page of `data` to `out`, the last page as far as
/// `data` goes.
pub(super) fn hash_pages(data: &[u8], out: &mut Vec<[u8; 32]>) {
    let pages = data.len().div_ceil(crate::build::sha256::PAGE);
    crate::build::counted::add_n(crate::build::counted::Count::PagesHashed, pages as u64);
    crate::build::sha256::pages(data, out);
}
