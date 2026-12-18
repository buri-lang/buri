//! A debug test suite's objects, linked by `buri` into an image the test host
//! maps.
//!
//! The image is the link `ld64` would do for a runner, less what the runtime
//! is: the host already holds all of `libburi_rt.a`. Objects are laid out in
//! link order, code then constants then data and the stack, and every branch
//! and page reference inside the image is patched here. What's left is a
//! fixup for the host to apply once it knows where things are:
//!
//! ```text
//! header   "BURIIMG\0", version u32, flags u32, the host's key (64 hex digits),
//!          text, const_at, consts, data_at, data, total, entry, stubs: u64,
//!          imports, own, host, named: u32
//! imports  kind u32 (0 host offset, 1 C library name), name length u32, offset u64, name
//! own      at u32 each: an address word holding an offset in the image
//! host     at u32 each: one holding an offset from the host's Mach header
//! named    at u32, import u32 each: one holding an offset from a C library import
//!          zeros to a whole number of pages
//! body     the image as it is in memory, from its first byte to the page the
//!          data ends on: code (its last 16 × imports bytes are the stubs),
//!          zeros to `const_at`, constants, zeros to `data_at`, data
//! ```
//!
//! Every call into the host goes to its import's stub, which the host fills
//! once, so what the host does is one step a stub and one addition an address
//! word. The body starts on a page, so the host maps the constants and the
//! data from the file rather than copying them.
//!
//! `cli/runtime/loader.rs` reads it. Both sides change together, and a host's
//! key holds the runtime archive's hash, so a host and the `buri` that built
//! it always agree.
//!
//! macOS arm64 only: the objects are what `stencil/object.rs` writes, four
//! relocation kinds with page references only into the image itself. They can
//! come off disk damaged, so anything else, and a branch or page reference too
//! far to patch, is an `Err`, and the suite links a runner as before.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and sizes in objects already in memory: each section's \
              bytes are bounds-checked against its object before they are \
              copied, positions are sums of section sizes that fit in memory, \
              and relocation arithmetic wraps where the range check that \
              follows catches the result"
)]

use crate::hash::Map as HashMap;

pub const MAGIC: &[u8; 8] = b"BURIIMG\0";
pub const VERSION: u32 = 2;

const ABS64: u32 = 0;
const BRANCH26: u32 = 1;
const HOST: u32 = 0;
const NAMED: u32 = 1;
const SELF: u32 = u32::MAX;

const PAGE: u64 = 16 * 1024;
const STUB_BYTES: u64 = 16;

// Mach-O.
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_OBJECT: u32 = 1;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const N_STAB: u8 = 0xe0;
const N_TYPE: u8 = 0x0e;
const N_SECT: u8 = 0x0e;
const N_EXT: u8 = 0x01;
const N_WEAK_DEF: u16 = 0x0080;
const S_ZEROFILL: u32 = 0x1;
const S_ATTR_LIVE_SUPPORT: u32 = 0x0800_0000;
const ARM64_RELOC_UNSIGNED: u32 = 0;
const ARM64_RELOC_BRANCH26: u32 = 2;
const ARM64_RELOC_PAGE21: u32 = 3;
const ARM64_RELOC_PAGEOFF12: u32 = 4;
const ARM64_RELOC_ADDEND: u32 = 10;

/// How many bytes [`host_of`] reads.
pub const HEAD: usize = 80;

/// The key of the host an image was linked against, or `None` when the bytes
/// begin no image.
pub fn host_of(head: &[u8]) -> Option<&str> {
    if !head.starts_with(MAGIC) {
        return None;
    }
    std::str::from_utf8(head.get(16..HEAD)?).ok()
}

/// The host's symbols, by Mach-O name, as offsets from its Mach header.
pub struct HostSymbols(HashMap<String, u64>);

impl HostSymbols {
    /// The external symbols an executable defines.
    pub fn of_executable(bytes: &[u8]) -> Result<HostSymbols, String> {
        let file = MachO::parse(bytes)?;
        let text = file
            .segments
            .iter()
            .find(|s| s.name == "__TEXT")
            .map(|s| s.vmaddr);
        let text = text.ok_or("the host has no __TEXT segment")?;
        let mut map = HashMap::default();
        for sym in &file.symbols {
            if sym.global() {
                map.insert(
                    String::from_utf8_lossy(sym.name).into_owned(),
                    sym.n_value.wrapping_sub(text),
                );
            }
        }
        Ok(HostSymbols(map))
    }

    /// Symbols the direct linker placed (`build/direct.rs`).
    pub(crate) fn from_map(map: HashMap<String, u64>) -> HostSymbols {
        HostSymbols(map)
    }

    /// One `name offset` line each, sorted, as kept beside the host.
    pub fn to_text(&self) -> String {
        let mut lines: Vec<String> = self
            .0
            .iter()
            .map(|(name, at)| format!("{name} {at:x}\n"))
            .collect();
        lines.sort();
        lines.concat()
    }

    pub fn from_text(text: &str) -> Option<HostSymbols> {
        let mut map = HashMap::default();
        for line in text.lines() {
            let (name, at) = line.rsplit_once(' ')?;
            map.insert(name.to_string(), u64::from_str_radix(at, 16).ok()?);
        }
        (!map.is_empty()).then_some(HostSymbols(map))
    }

    pub(crate) fn get(&self, name: &str) -> Option<u64> {
        self.0.get(name).copied()
    }
}

/// Where a section's bytes go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Area {
    Text,
    Const,
    /// `__DATA_CONST,__buri_sites`: the places aborts name, after the other
    /// constants, so an executable can give them a section.
    Sites,
    Data,
    Zero,
    /// In a segment an object never has, as an executable's `__LINKEDIT`.
    Other,
}

struct Section {
    addr: u64,
    size: u64,
    offset: u32,
    align: u32,
    reloff: u32,
    nreloc: u32,
    area: Area,
    /// `S_ATTR_LIVE_SUPPORT`: an atom of it is kept when one it refers to is.
    live_support: bool,
    /// Its offset in the image, once laid out.
    placed: u64,
    /// The atoms left out, in address order.
    holes: Vec<Hole>,
}

/// Atoms of a section left out of the image, from `start` to `end` in the
/// object. `cut` is how many bytes every hole up to this one takes out: each
/// takes out a whole number of the section's alignment, so what follows
/// keeps its own.
struct Hole {
    start: u64,
    end: u64,
    cut: u64,
}

impl Section {
    /// Where `addr`, an address in the object, lands from where the section
    /// is placed, or `None` when it's in an atom left out.
    #[inline]
    fn moved(&self, addr: u64) -> Option<u64> {
        let off = addr.wrapping_sub(self.addr);
        if self.holes.is_empty() {
            return Some(off);
        }
        let k = self.holes.partition_point(|h| h.end <= addr);
        if self.holes.get(k).is_some_and(|h| h.start <= addr) {
            return None;
        }
        let before = k.checked_sub(1).and_then(|k| self.holes.get(k));
        Some(off - before.map_or(0, |h| h.cut))
    }

    /// `moved`, for addresses that only go up: `next` is the first hole not
    /// passed yet, so a pass costs one step a hole rather than a search an
    /// address.
    #[inline]
    fn moved_on(&self, next: &mut usize, addr: u64) -> Option<u64> {
        while self.holes.get(*next).is_some_and(|h| h.end <= addr) {
            *next += 1;
        }
        if self.holes.get(*next).is_some_and(|h| h.start <= addr) {
            return None;
        }
        let before = next.checked_sub(1).and_then(|k| self.holes.get(k));
        Some(addr.wrapping_sub(self.addr) - before.map_or(0, |h| h.cut))
    }

    /// Its size in the image.
    fn kept(&self) -> u64 {
        self.size - self.holes.last().map_or(0, |h| h.cut)
    }
}

struct Segment<'a> {
    name: &'a str,
    vmaddr: u64,
}

struct Symbol<'a> {
    name: &'a [u8],
    n_type: u8,
    n_sect: u8,
    n_desc: u16,
    n_value: u64,
}

impl Symbol<'_> {
    /// Defined in a section and visible outside its file.
    fn global(&self) -> bool {
        self.n_type & (N_STAB | N_TYPE | N_EXT) == N_SECT | N_EXT
    }
}

/// The parts of a Mach-O file this reads.
struct MachO<'a> {
    bytes: &'a [u8],
    filetype: u32,
    sections: Vec<Section>,
    segments: Vec<Segment<'a>>,
    symbols: Vec<Symbol<'a>>,
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, String> {
    let b = at
        .checked_add(4)
        .and_then(|end| bytes.get(at..end))
        .ok_or("a Mach-O file is cut short")?;
    let mut w = [0u8; 4];
    w.copy_from_slice(b);
    Ok(u32::from_le_bytes(w))
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, String> {
    let b = at
        .checked_add(8)
        .and_then(|end| bytes.get(at..end))
        .ok_or("a Mach-O file is cut short")?;
    let mut w = [0u8; 8];
    w.copy_from_slice(b);
    Ok(u64::from_le_bytes(w))
}

fn name16(bytes: &[u8], at: usize) -> Result<&str, String> {
    let b = bytes.get(at..at + 16).ok_or("a Mach-O file is cut short")?;
    let end = b.iter().position(|&c| c == 0).unwrap_or(16);
    std::str::from_utf8(b.get(..end).unwrap_or_default())
        .map_err(|_| "a section name isn't text".to_string())
}

impl<'a> MachO<'a> {
    fn parse(bytes: &'a [u8]) -> Result<MachO<'a>, String> {
        if u32_at(bytes, 0)? != MH_MAGIC_64 {
            return Err("not a 64-bit Mach-O file".into());
        }
        let (filetype, ncmds) = (u32_at(bytes, 12)?, u32_at(bytes, 16)?);
        let mut at = 32usize;
        let mut file = MachO {
            bytes,
            filetype,
            sections: Vec::new(),
            segments: Vec::new(),
            symbols: Vec::new(),
        };
        for _ in 0..ncmds {
            let (cmd, size) = (u32_at(bytes, at)?, u32_at(bytes, at + 4)? as usize);
            if cmd == LC_SEGMENT_64 {
                file.segments.push(Segment {
                    name: name16(bytes, at + 8)?,
                    vmaddr: u64_at(bytes, at + 24)?,
                });
                for i in 0..u32_at(bytes, at + 64)? as usize {
                    let s = at + 72 + 80 * i;
                    let sectname = name16(bytes, s)?;
                    let segname = name16(bytes, s + 16)?;
                    let flags = u32_at(bytes, s + 64)?;
                    let area = if flags & 0xff == S_ZEROFILL {
                        Area::Zero
                    } else {
                        match segname {
                            "__TEXT" => Area::Text,
                            "__DATA_CONST" if sectname == "__buri_sites" => Area::Sites,
                            "__DATA_CONST" => Area::Const,
                            "__DATA" => Area::Data,
                            _ => Area::Other,
                        }
                    };
                    file.sections.push(Section {
                        addr: u64_at(bytes, s + 32)?,
                        size: u64_at(bytes, s + 40)?,
                        offset: u32_at(bytes, s + 48)?,
                        align: u32_at(bytes, s + 52)?,
                        reloff: u32_at(bytes, s + 56)?,
                        nreloc: u32_at(bytes, s + 60)?,
                        area,
                        live_support: flags & S_ATTR_LIVE_SUPPORT != 0,
                        placed: 0,
                        holes: Vec::new(),
                    });
                }
            } else if cmd == LC_SYMTAB {
                let (symoff, nsyms, stroff) = (
                    u32_at(bytes, at + 8)? as usize,
                    u32_at(bytes, at + 12)? as usize,
                    u32_at(bytes, at + 16)? as usize,
                );
                for i in 0..nsyms {
                    let n = symoff + 16 * i;
                    let strx = stroff + u32_at(bytes, n)? as usize;
                    let tail = bytes
                        .get(strx..)
                        .ok_or("a symbol's name is outside the file")?;
                    let name = std::ffi::CStr::from_bytes_until_nul(tail)
                        .map_err(|_| "a symbol's name never ends")?
                        .to_bytes();
                    let head = bytes
                        .get(n + 4..n + 8)
                        .ok_or("the symbol table is cut short")?;
                    let (n_type, n_sect) = (
                        head.first().copied().unwrap_or(0),
                        head.get(1).copied().unwrap_or(0),
                    );
                    let n_desc = u16::from_le_bytes([
                        head.get(2).copied().unwrap_or(0),
                        head.get(3).copied().unwrap_or(0),
                    ]);
                    file.symbols.push(Symbol {
                        name,
                        n_type,
                        n_sect,
                        n_desc,
                        n_value: u64_at(bytes, n + 8)?,
                    });
                }
            }
            at += size;
        }
        Ok(file)
    }
}

/// What a symbol resolves to.
#[derive(Clone, Copy, Debug)]
enum Resolved {
    /// An offset in the image.
    Image(u64),
    /// An import, by index.
    Import(u32),
}

/// What a symbol a relocation names is, before anything is placed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// No relocation names it.
    Unseen,
    /// An object's symbol, by object and index: the global's one
    /// definition, or the symbol itself when it's defined where it's named.
    Global(u32, u32),
    /// An import, by index.
    Import(u32),
    /// An import not numbered yet.
    Extern,
}

/// One of the image's imports.
pub(crate) struct Import {
    /// Without Mach-O's leading underscore.
    pub name: String,
    /// Its offset from the host's Mach header, when the host defines it.
    pub host: Option<u64>,
}

/// What can't be patched until the image's place is known.
pub(crate) struct Fixup {
    pub at: u64,
    /// [`Fixup::WORD`], or else a `b`/`bl`.
    pub kind: u32,
    /// An index into the imports, or [`Fixup::SELF`].
    pub import: u32,
    pub addend: i64,
}

impl Fixup {
    pub const WORD: u32 = ABS64;
    pub const SELF: u32 = SELF;
}

/// Objects laid out and patched as far as they can be without the place
/// they'll run at. Offsets are from the image's first byte, in memory.
pub(crate) struct Laid<'a, B> {
    /// Code, then constants from `const_at`, then data from `data_at`, then
    /// zeros to the end of the page.
    pub bytes: B,
    /// How much nearer the start of `bytes` everything from `const_at` on
    /// is than its offset: what [`Gap`] leaves between code and constants is
    /// shorter in the file than in memory.
    pub hole: u64,
    pub text: u64,
    pub const_at: u64,
    pub consts: u64,
    pub data_at: u64,
    pub data: u64,
    pub total: u64,
    pub entry: u64,
    pub stubs: u64,
    /// Where the places aborts name start: they run to the constants' end.
    pub sites_at: u64,
    pub imports: Vec<Import>,
    pub fixups: Vec<Fixup>,
    /// With [`Executable::Yes`], every symbol the objects define: its name, offset
    /// and whether it's in code, constants, data or zero-filled data.
    pub symbols: Vec<(&'a [u8], u64, u8)>,
}

/// What goes between the code and the constants, in whole pages: another
/// image's data, as long in memory as `vm` and in the file as `file`. And
/// what goes before the code: `lead` bytes of another image's on its page.
#[derive(Clone, Copy)]
pub(crate) struct Gap {
    pub vm: u64,
    pub file: u64,
    pub lead: u64,
}

impl<B> Laid<'_, B> {
    /// Says which imports `host` answers, and where.
    pub(crate) fn resolve(&mut self, host: &HostSymbols) {
        for import in &mut self.imports {
            import.host = host.get(&format!("_{}", import.name));
        }
    }
}

/// Whether the layout is an executable's. An executable lists the objects'
/// symbols, and has no stubs of its own: it calls the C library through the
/// host's (`build/direct.rs`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Executable {
    No,
    Yes,
}

/// A symbol's place in [`Laid::symbols`].
pub(crate) const IN_TEXT: u8 = 0;
pub(crate) const IN_CONST: u8 = 1;
pub(crate) const IN_DATA: u8 = 2;
pub(crate) const IN_ZERO: u8 = 3;
pub(crate) const IN_SITES: u8 = 4;

/// The image `objects` link into, against the symbols of the host whose key
/// is `host_key`.
pub fn link(objects: &[&[u8]], host: &HostSymbols, host_key: &str) -> Result<Vec<u8>, String> {
    let host_key: &[u8; HEAD - 16] = host_key
        .as_bytes()
        .try_into()
        .map_err(|_| "a test host's key isn't a digest")?;
    let mut laid = read(objects)?.lay_out(
        Executable::No,
        Gap {
            vm: 0,
            file: 0,
            lead: 0,
        },
        |len| Ok(vec![0u8; len]),
    )?;
    laid.resolve(host);
    let Laid {
        mut bytes,
        text,
        const_at,
        consts,
        data_at,
        data,
        total,
        entry,
        stubs,
        imports,
        fixups,
        ..
    } = laid;
    u32::try_from(total).map_err(|_| "the image is too large")?;
    // What the host adds to each address word, by list: the image's
    // address, the host's, or an import's.
    let (mut own, mut in_host, mut named) = (Vec::new(), Vec::new(), Vec::new());
    for f in &fixups {
        let at = f.at as u32;
        if f.kind == BRANCH26 {
            (f.addend == 0)
                .then_some(())
                .ok_or("a call into the host has an offset")?;
            (usize::try_from(f.import).is_ok_and(|i| i < imports.len()))
                .then_some(())
                .ok_or("a call names no import")?;
            let delta = (stubs + STUB_BYTES * u64::from(f.import)).wrapping_sub(f.at);
            let words = (delta < 1 << 27)
                .then_some((delta >> 2) as u32)
                .ok_or("a call is out of its stub's reach")?;
            patch(&mut bytes, f.at, |insn| {
                Ok((insn & 0xfc00_0000) | (words & 0x03ff_ffff))
            })?;
            continue;
        }
        let word = match imports.get(f.import as usize).map(|i| i.host) {
            None => {
                own.push(at);
                f.addend
            }
            Some(Some(offset)) => {
                in_host.push(at);
                f.addend.wrapping_add_unsigned(offset)
            }
            Some(None) => {
                named.push([at, f.import]);
                f.addend
            }
        };
        image_slice(&mut bytes, f.at, 8)?.copy_from_slice(&word.to_le_bytes());
    }
    let count = |n: usize| u32::try_from(n).map_err(|_| "too many fixups");
    let mut out = Vec::with_capacity(bytes.len() + 4 * fixups.len() + PAGE as usize);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(host_key);
    for v in [text, const_at, consts, data_at, data, total, entry, stubs] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    for n in [imports.len(), own.len(), in_host.len(), named.len()] {
        out.extend_from_slice(&count(n)?.to_le_bytes());
    }
    for import in &imports {
        out.extend_from_slice(&(if import.host.is_some() { HOST } else { NAMED }).to_le_bytes());
        out.extend_from_slice(&(import.name.len() as u32).to_le_bytes());
        out.extend_from_slice(&import.host.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(import.name.as_bytes());
    }
    for at in own.iter().chain(&in_host).chain(named.iter().flatten()) {
        out.extend_from_slice(&at.to_le_bytes());
    }
    crate::build::counted::add_n(
        crate::build::counted::Count::ImageFixups,
        (own.len() + in_host.len() + named.len() + imports.len()) as u64,
    );
    out.resize(out.len().next_multiple_of(PAGE as usize), 0);
    out.extend_from_slice(&bytes);
    Ok(out)
}

/// Objects read, each symbol a relocation names resolved, and every atom
/// nothing reaches from `main` left out, as `ld64 -dead_strip` leaves it out.
pub(crate) struct Program<'a> {
    files: Vec<MachO<'a>>,
    globals: HashMap<&'a [u8], (usize, usize)>,
    /// Each object's weak definitions another's replaced, by index, in order.
    replaced: Vec<Vec<u32>>,
    kinds: Vec<Vec<Kind>>,
    /// What the kept atoms import, in the order their relocations first name
    /// it, with no host offsets yet.
    imports: Vec<Import>,
}

/// Reads `objects` and finds what they keep.
pub(crate) fn read<'a>(objects: &[&'a [u8]]) -> Result<Program<'a>, String> {
    let mut files: Vec<MachO<'a>> = objects
        .iter()
        .map(|bytes| MachO::parse(bytes))
        .collect::<Result<_, _>>()?;
    files
        .iter()
        .all(|f| (f.filetype == MH_OBJECT) & f.sections.iter().all(|s| s.area != Area::Other))
        .then_some(())
        .ok_or("an object isn't one stencil writes")?;

    // Who defines each global: its one strong definition, else the first of
    // its weak ones, as `ld` keeps it.
    let mut globals: HashMap<&[u8], (usize, usize)> = HashMap::default();
    let mut replaced: Vec<Vec<u32>> = vec![Vec::new(); files.len()];
    for weak in [false, true] {
        for ((o, file), r) in files.iter().enumerate().zip(replaced.iter_mut()) {
            let defined = |(_, sym): &(usize, &Symbol<'_>)| {
                sym.global() & ((sym.n_desc & N_WEAK_DEF != 0) == weak)
            };
            for (i, sym) in file.symbols.iter().enumerate().filter(defined) {
                let first = *globals.entry(sym.name).or_insert((o, i));
                (weak | (first == (o, i)))
                    .then_some(())
                    .ok_or_else(|| format!("{} is defined twice", name_text(sym.name)))?;
                if first != (o, i) {
                    r.push(i as u32);
                }
            }
        }
    }

    // What each symbol a relocation names is, found by name once per object
    // and symbol rather than once per relocation.
    let main = *globals
        .get(b"_main".as_slice())
        .ok_or("the objects define no main")?;
    let Stripped { kinds, imports } = Atoms::cut(&files)?.strip(&mut files, &globals, main)?;
    Ok(Program {
        files,
        globals,
        replaced,
        kinds,
        imports,
    })
}

impl<'a> Program<'a> {
    /// The Mach-O name of each symbol the kept atoms import.
    pub(crate) fn imported(&self) -> impl Iterator<Item = String> + '_ {
        self.imports.iter().map(|i| format!("_{}", i.name))
    }

    /// Lays the kept atoms out, `gap` between the code and the constants, and
    /// patches everything inside them, in the zeroed bytes `buffer` gives for
    /// the image's length in the file in whole pages. [`Laid::resolve`] says
    /// which imports a host answers.
    pub(crate) fn lay_out<B: std::ops::DerefMut<Target = [u8]>>(
        self,
        executable: Executable,
        gap: Gap,
        buffer: impl FnOnce(usize) -> Result<B, String>,
    ) -> Result<Laid<'a, B>, String> {
        let Program {
            mut files,
            globals,
            replaced,
            kinds,
            imports,
        } = self;
        // Layout: code and the stubs, then constants, then data and the stack,
        // each starting on a page.
        let mut cursor = gap.lead;
        place(&mut files, Area::Text, &mut cursor)?;
        let stubs = cursor.next_multiple_of(STUB_BYTES);
        let own_stubs = imports.len() as u64 * u64::from(executable == Executable::No);
        let text = stubs + STUB_BYTES * own_stubs;
        let const_at = text.next_multiple_of(PAGE) + gap.vm;
        cursor = const_at;
        place(&mut files, Area::Const, &mut cursor)?;
        // Eight-aligned, as each object's records are, so they run on unbroken.
        let sites_at = cursor.next_multiple_of(8);
        cursor = sites_at;
        place(&mut files, Area::Sites, &mut cursor)?;
        let consts = cursor - const_at;
        let data_at = cursor.next_multiple_of(PAGE);
        cursor = data_at;
        place(&mut files, Area::Data, &mut cursor)?;
        let data = cursor - data_at;
        place(&mut files, Area::Zero, &mut cursor)?;
        let total = cursor.next_multiple_of(PAGE).max(data_at + PAGE);

        // The whole pages an executable rounds the image up to, so nothing
        // copies it again.
        let hole = gap.vm - gap.file;
        let in_file = |at: u64| at - hole * u64::from(at >= const_at);
        let len = usize::try_from(in_file(data_at + data)).map_err(|_| "the image is too large")?;
        let mut bytes = buffer(len.next_multiple_of(PAGE as usize))?;
        for file in &files {
            for s in file.sections.iter().filter(|s| s.area != Area::Zero) {
                let from = s.offset as usize;
                let src = from
                    .checked_add(s.size as usize)
                    .and_then(|end| file.bytes.get(from..end));
                let src = src.ok_or("a section's bytes are outside its object")?;
                // Each run between holes, moved back by what the holes before it
                // take out.
                let (mut from, mut cut) = (0u64, 0u64);
                for (start, end, next) in s
                    .holes
                    .iter()
                    .map(|h| (h.start - s.addr, h.end - s.addr, h.cut))
                    .chain(std::iter::once((s.size, s.size, 0)))
                {
                    let part = src
                        .get(from as usize..start as usize)
                        .ok_or("a hole is outside its section")?;
                    image_slice(&mut bytes, in_file(s.placed + from - cut), part.len())?
                        .copy_from_slice(part);
                    (from, cut) = (end, next);
                }
            }
        }

        let address = |o: usize, sym: &Symbol<'_>| -> Option<u64> {
            let s = files
                .get(o)?
                .sections
                .get(usize::from(sym.n_sect).checked_sub(1)?)?;
            Some(s.placed + s.moved(sym.n_value)?)
        };

        // Each kind, now that every section has its place.
        let mut targets: Vec<Vec<Resolved>> = Vec::with_capacity(files.len());
        for kind in kinds {
            let mut t = Vec::with_capacity(kind.len());
            for k in kind {
                t.push(match k {
                    // Named by no kept atom.
                    Kind::Unseen | Kind::Extern => Resolved::Import(SELF),
                    Kind::Import(i) => Resolved::Import(i),
                    Kind::Global(g, i) => {
                        let (g, i) = (g as usize, i as usize);
                        let sym = files
                            .get(g)
                            .and_then(|f| f.symbols.get(i))
                            .ok_or("a global names no symbol")?;
                        // One left out is named by no kept atom.
                        address(g, sym).map_or(Resolved::Import(SELF), Resolved::Image)
                    }
                });
            }
            targets.push(t);
        }

        let mut fixups: Vec<Fixup> = Vec::new();
        for (file, targets) in files.iter().zip(&targets) {
            for s in &file.sections {
                let (mut addend, mut hole) = (0i64, 0usize);
                for r in relocations(file.bytes, s)? {
                    if r.kind == ARM64_RELOC_ADDEND {
                        // A signed 24-bit addend, in place of a symbol.
                        addend = (((r.symbol as u32) << 8).cast_signed() >> 8).into();
                        continue;
                    }
                    let a = std::mem::take(&mut addend);
                    r.external
                        .then_some(())
                        .ok_or("a relocation is against a section")?;
                    // In address order, as `Atoms::strip` checked.
                    let Some(at) = s.moved_on(&mut hole, s.addr + u64::from(r.address)) else {
                        continue;
                    };
                    let place = s.placed + at;
                    let target = *targets
                        .get(r.symbol)
                        .ok_or("a relocation names no symbol")?;
                    match (r.kind, target) {
                        (ARM64_RELOC_UNSIGNED, _) => {
                            (r.length == 3)
                                .then_some(())
                                .ok_or("an absolute relocation isn't eight bytes")?;
                            let field = image_slice(&mut bytes, in_file(place), 8)?;
                            let mut w = [0u8; 8];
                            w.copy_from_slice(field);
                            field.fill(0);
                            let implicit = u64::from_le_bytes(w).cast_signed();
                            fixups.push(match target {
                                Resolved::Image(t) => Fixup {
                                    at: place,
                                    kind: ABS64,
                                    import: SELF,
                                    addend: t.cast_signed() + implicit + a,
                                },
                                Resolved::Import(i) => Fixup {
                                    at: place,
                                    kind: ABS64,
                                    import: i,
                                    addend: implicit + a,
                                },
                            });
                        }
                        (ARM64_RELOC_BRANCH26, Resolved::Image(t)) => {
                            let delta = t.wrapping_add_signed(a).wrapping_sub(place).cast_signed();
                            let reach = (-(1i64 << 27)..(1i64 << 27)).contains(&delta);
                            let words = reach
                                .then_some(delta >> 2)
                                .ok_or("a branch inside the image is out of reach")?;
                            let words = words.cast_unsigned();
                            patch(&mut bytes, in_file(place), |insn| {
                                Ok((insn & 0xfc00_0000) | (words as u32 & 0x03ff_ffff))
                            })?;
                        }
                        (ARM64_RELOC_BRANCH26, Resolved::Import(i)) => fixups.push(Fixup {
                            at: place,
                            kind: BRANCH26,
                            import: i,
                            addend: a,
                        }),
                        (ARM64_RELOC_PAGE21, Resolved::Image(t)) => {
                            let pages = (t.wrapping_add_signed(a) >> 12)
                                .wrapping_sub(place >> 12)
                                .cast_signed();
                            let reach = (-(1i64 << 20)..(1i64 << 20)).contains(&pages);
                            let pages = reach
                                .then_some(pages)
                                .ok_or("a page reference inside the image is out of reach")?;
                            let p = pages.cast_unsigned() as u32;
                            patch(&mut bytes, in_file(place), |insn| {
                                Ok((insn & 0x9f00_001f)
                                    | ((p & 3) << 29)
                                    | (((p >> 2) & 0x7_ffff) << 5))
                            })?;
                        }
                        (ARM64_RELOC_PAGEOFF12, Resolved::Image(t)) => {
                            let low = (t.wrapping_add_signed(a) & 0xfff) as u32;
                            patch(&mut bytes, in_file(place), |insn| pageoff12(insn, low))?;
                        }
                        (kind, _) => {
                            return Err(format!("a relocation of type {kind} against {target:?}"))
                        }
                    }
                }
            }
        }

        let entry = globals
            .get(b"_main".as_slice())
            .and_then(|&(g, i)| address(g, files.get(g)?.symbols.get(i)?))
            .filter(|&e| e < text)
            .ok_or("the objects define no main")?;

        let mut symbols = Vec::new();
        if executable == Executable::Yes {
            for (o, file) in files.iter().enumerate() {
                for (i, sym) in file.symbols.iter().enumerate() {
                    let gone = replaced
                        .get(o)
                        .is_some_and(|r| r.binary_search(&(i as u32)).is_ok());
                    if (sym.n_type & (N_STAB | N_TYPE) != N_SECT) | gone {
                        continue;
                    }
                    let s = usize::from(sym.n_sect)
                        .checked_sub(1)
                        .and_then(|i| file.sections.get(i))
                        .ok_or("a symbol in no section")?;
                    let Some(at) = address(o, sym) else {
                        continue;
                    };
                    let area = match s.area {
                        Area::Text => IN_TEXT,
                        Area::Const => IN_CONST,
                        Area::Sites => IN_SITES,
                        Area::Data => IN_DATA,
                        _ => IN_ZERO,
                    };
                    symbols.push((sym.name, at, area));
                }
            }
        }
        Ok(Laid {
            bytes,
            hole,
            text,
            const_at,
            consts,
            data_at,
            data,
            total,
            entry,
            stubs,
            sites_at,
            imports,
            fixups,
            symbols,
        })
    }
}

/// What symbol `index` of object `o` is, the first time a relocation names it.
fn classify(
    o: usize,
    file: &MachO<'_>,
    globals: &HashMap<&[u8], (usize, usize)>,
    index: usize,
) -> Result<Kind, String> {
    let sym = file
        .symbols
        .get(index)
        .ok_or("a relocation names no symbol")?;
    // A file's own local symbol may share a global's name.
    let global = (sym.n_type & (N_EXT | N_TYPE) != N_SECT)
        .then(|| globals.get(sym.name))
        .flatten();
    Ok(if let Some(&(g, i)) = global {
        Kind::Global(g as u32, i as u32)
    } else if sym.n_type & N_TYPE == N_SECT {
        Kind::Global(o as u32, index as u32)
    } else {
        Kind::Extern
    })
}

/// The objects' atoms: each section cut at every symbol defined in it, as
/// `MH_SUBSECTIONS_VIA_SYMBOLS` lets a linker cut it. An atom runs from its
/// start to the next one's, or to its section's end.
struct Atoms {
    /// Each atom's start, section by section, object by object.
    starts: Vec<u64>,
    /// Each object's sections' atoms, as ranges of `starts`.
    ranges: Vec<Vec<(u32, u32)>>,
    /// Each symbol's atom, object by object; any for one in no section.
    of: Vec<Vec<u32>>,
}

/// What `Atoms::strip` finds.
struct Stripped {
    /// What each symbol a relocation names is.
    kinds: Vec<Vec<Kind>>,
    /// What the kept atoms import, in the order their relocations first name
    /// it.
    imports: Vec<Import>,
}

impl Atoms {
    fn cut(files: &[MachO<'_>]) -> Result<Atoms, String> {
        let mut atoms = Atoms {
            starts: Vec::new(),
            ranges: Vec::with_capacity(files.len()),
            of: Vec::with_capacity(files.len()),
        };
        for file in files {
            let mut cuts: Vec<(u8, u64)> = file
                .symbols
                .iter()
                .filter(|sym| sym.n_type & (N_STAB | N_TYPE) == N_SECT)
                .map(|sym| (sym.n_sect, sym.n_value))
                .collect();
            cuts.sort_unstable();
            cuts.dedup();
            let mut cuts = cuts.into_iter().peekable();
            let mut ranges = Vec::with_capacity(file.sections.len());
            for (n, section) in file.sections.iter().enumerate() {
                let from = atoms.starts.len() as u32;
                atoms.starts.push(section.addr);
                while let Some((_, at)) = cuts.next_if(|c| usize::from(c.0) <= n + 1) {
                    if at > section.addr {
                        atoms.starts.push(at);
                    }
                }
                ranges.push((from, atoms.starts.len() as u32));
            }
            let of = file
                .symbols
                .iter()
                .map(|sym| {
                    let (from, to) = usize::from(sym.n_sect)
                        .checked_sub(1)
                        .and_then(|n| ranges.get(n))
                        .copied()
                        .unwrap_or_default();
                    let starts = atoms.starts.get(from as usize..to as usize);
                    let k = starts
                        .unwrap_or_default()
                        .partition_point(|&a| a <= sym.n_value);
                    from + k.saturating_sub(1) as u32
                })
                .collect();
            atoms.ranges.push(ranges);
            atoms.of.push(of);
        }
        Ok(atoms)
    }

    /// Where `a` ends: the next atom's start, or its section's end.
    fn end(&self, a: usize, to: usize, section: &Section) -> u64 {
        let next = self.starts.get(a + 1).filter(|_| a + 1 < to);
        next.copied().unwrap_or(section.addr + section.size)
    }

    /// Leaves out of each section, as holes, the atoms nothing reaches from
    /// `main`'s, and numbers what the kept ones import. An atom of a
    /// live-support section, as each place aborts name is, is kept when an
    /// atom it refers to is.
    ///
    /// Stencil writes each section's relocations in address order, so one
    /// pass finds each one's atom and the references come out sorted by it.
    fn strip(
        &self,
        files: &mut [MachO<'_>],
        globals: &HashMap<&[u8], (usize, usize)>,
        main: (usize, usize),
    ) -> Result<Stripped, String> {
        let atom_of = |o: usize, i: usize| self.of.get(o).and_then(|of| of.get(i)).copied();
        let mut kinds: Vec<Vec<Kind>> = Vec::with_capacity(files.len());
        // Each reference to an atom, and each import's naming, by the atom
        // it's in, in order.
        let mut refs: Vec<(u32, u32)> = Vec::new();
        let mut externs: Vec<(u32, u32, u32)> = Vec::new();
        let mut support: Vec<u32> = Vec::new();
        for (o, (file, ranges)) in files.iter().zip(&self.ranges).enumerate() {
            let mut kind = vec![Kind::Unseen; file.symbols.len()];
            for (section, &(from, to)) in file.sections.iter().zip(ranges) {
                if section.live_support {
                    support.extend(from..to);
                }
                let mut a = from as usize;
                for r in relocations(file.bytes, section)? {
                    if r.kind == ARM64_RELOC_ADDEND {
                        continue;
                    }
                    let at = section.addr + u64::from(r.address);
                    while self.starts.get(a + 1).is_some_and(|&s| s <= at) & (a + 1 < to as usize) {
                        a += 1;
                    }
                    self.starts
                        .get(a)
                        .is_some_and(|&s| s <= at)
                        .then_some(())
                        .ok_or("a section's relocations aren't in address order")?;
                    let k = kind
                        .get_mut(r.symbol)
                        .ok_or("a relocation names no symbol")?;
                    if *k == Kind::Unseen {
                        *k = classify(o, file, globals, r.symbol)?;
                    }
                    if let Kind::Global(g, i) = *k {
                        let to =
                            atom_of(g as usize, i as usize).ok_or("a global names no symbol")?;
                        refs.push((a as u32, to));
                    } else {
                        externs.push((a as u32, o as u32, r.symbol as u32));
                    }
                }
            }
            kinds.push(kind);
        }

        // Each atom's references: `first[a]..first[a + 1]` of `refs`.
        let mut first = vec![0u32; self.starts.len() + 1];
        for &(a, _) in &refs {
            *first.get_mut(a as usize + 1).ok_or("a lost atom")? += 1;
        }
        let mut sum = 0;
        for n in &mut first {
            sum += *n;
            *n = sum;
        }
        let refs_of = |a: u32| {
            let from = first.get(a as usize).copied().unwrap_or_default() as usize;
            let to = first.get(a as usize + 1).copied().unwrap_or_default() as usize;
            refs.get(from..to).unwrap_or_default().iter().map(|r| r.1)
        };
        let mut live = vec![false; self.starts.len()];
        let main = atom_of(main.0, main.1).ok_or("main names no symbol")?;
        let mut queue = vec![main];
        while !queue.is_empty() {
            while let Some(a) = queue.pop() {
                let seen = live.get_mut(a as usize).ok_or("a lost atom")?;
                if !std::mem::replace(seen, true) {
                    queue.extend(refs_of(a));
                }
            }
            for &a in &support {
                let reached = refs_of(a).any(|t| live.get(t as usize) == Some(&true));
                if reached & (live.get(a as usize) == Some(&false)) {
                    queue.push(a);
                }
            }
        }
        for (file, ranges) in files.iter_mut().zip(&self.ranges) {
            for (section, &(from, to)) in file.sections.iter_mut().zip(ranges) {
                let align = (1u64 << section.align.min(15)) - 1;
                for a in from as usize..to as usize {
                    if live.get(a) != Some(&false) {
                        continue;
                    }
                    let start = self.starts.get(a).copied().unwrap_or_default();
                    let end = self.end(a, to as usize, section);
                    // One hole for each run of atoms left out.
                    let (start, before) = match section.holes.pop_if(|h| h.end == start) {
                        Some(h) => (h.start, h.cut - ((h.end - h.start) & !align)),
                        None => (start, section.holes.last().map_or(0, |h| h.cut)),
                    };
                    section.holes.push(Hole {
                        start,
                        end,
                        cut: before + ((end - start) & !align),
                    });
                }
            }
        }

        let mut imports: Vec<Import> = Vec::new();
        let mut import_of: HashMap<&[u8], u32> = HashMap::default();
        for (a, o, i) in externs {
            let kind = kinds
                .get_mut(o as usize)
                .and_then(|k| k.get_mut(i as usize))
                .ok_or("a relocation names no symbol")?;
            let sym = files
                .get(o as usize)
                .and_then(|f| f.symbols.get(i as usize))
                .ok_or("a relocation names no symbol")?;
            if (*kind != Kind::Extern) | (live.get(a as usize) != Some(&true)) {
                continue;
            }
            let next = u32::try_from(imports.len()).map_err(|_| "too many imports")?;
            let index = *import_of.entry(sym.name).or_insert(next);
            if index == next {
                let name =
                    std::str::from_utf8(sym.name).map_err(|_| "a symbol's name isn't text")?;
                imports.push(Import {
                    name: name.strip_prefix('_').unwrap_or(name).to_string(),
                    host: None,
                });
            }
            *kind = Kind::Import(index);
        }
        Ok(Stripped { kinds, imports })
    }
}

/// A symbol's name, for a message.
fn name_text(name: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(name)
}

/// Places every section of `area`, in object order, from `cursor` on.
fn place(files: &mut [MachO<'_>], area: Area, cursor: &mut u64) -> Result<(), String> {
    for file in files {
        for s in file.sections.iter_mut().filter(|s| s.area == area) {
            (s.align <= 15)
                .then_some(())
                .ok_or("a section asks for more than a page's alignment")?;
            *cursor = cursor.next_multiple_of(1 << s.align);
            s.placed = *cursor;
            *cursor += s.kept();
        }
    }
    Ok(())
}

fn image_slice(bytes: &mut [u8], at: u64, len: usize) -> Result<&mut [u8], String> {
    let at = usize::try_from(at).map_err(|_| "an offset past the image")?;
    at.checked_add(len)
        .and_then(|end| bytes.get_mut(at..end))
        .ok_or_else(|| "an offset past the image".to_string())
}

/// Rewrites the instruction at `at` with `f` of what it was.
fn patch(
    bytes: &mut [u8],
    at: u64,
    f: impl FnOnce(u32) -> Result<u32, String>,
) -> Result<(), String> {
    let field = image_slice(bytes, at, 4)?;
    let mut w = [0u8; 4];
    w.copy_from_slice(field);
    field.copy_from_slice(&f(u32::from_le_bytes(w))?.to_le_bytes());
    Ok(())
}

/// An `add` or a general register load or store's twelve-bit offset, scaled
/// by its access size. Stencil writes no other instruction here and offsets
/// only to what its access size aligns.
fn pageoff12(insn: u32, low: u32) -> Result<u32, String> {
    let load = insn & 0x3b00_0000 == 0x3900_0000;
    let scale = u32::from(load) * (insn >> 30);
    (!load | (insn & 0x0400_0000 == 0))
        .then_some(())
        .ok_or("a page offset loads a vector register")?;
    low.is_multiple_of(1 << scale)
        .then_some(())
        .ok_or("a page offset isn't aligned to its access")?;
    Ok((insn & !(0xfff << 10)) | ((low >> scale) << 10))
}

/// One relocation record.
struct Relocation {
    address: u32,
    symbol: usize,
    length: u32,
    external: bool,
    kind: u32,
}

fn relocations<'b>(
    bytes: &'b [u8],
    s: &Section,
) -> Result<impl Iterator<Item = Relocation> + 'b, String> {
    let from = s.reloff as usize;
    let records = (s.nreloc as usize)
        .checked_mul(8)
        .and_then(|len| from.checked_add(len))
        .and_then(|end| bytes.get(from..end))
        .ok_or("a Mach-O file is cut short")?;
    Ok(records.as_chunks::<8>().0.iter().map(|r| {
        let [a0, a1, a2, a3, i0, i1, i2, i3] = *r;
        let (address, info) = (
            u32::from_le_bytes([a0, a1, a2, a3]),
            u32::from_le_bytes([i0, i1, i2, i3]),
        );
        Relocation {
            address,
            symbol: (info & 0x00ff_ffff) as usize,
            length: (info >> 25) & 3,
            external: (info >> 27) & 1 == 1,
            kind: info >> 28,
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_offset_is_scaled_by_its_access() {
        // `add x0, x0, #0` takes the offset as it is.
        assert_eq!(
            pageoff12(0x9100_0000, 0x123),
            Ok(0x9100_0000 | (0x123 << 10))
        );
        // `ldr x0, [x0]` takes it in eight-byte steps.
        assert_eq!(
            pageoff12(0xf940_0000, 0x128),
            Ok(0xf940_0000 | (0x25 << 10))
        );
    }

    #[test]
    fn host_symbols_survive_their_text() {
        let mut map = HashMap::default();
        map.insert("_buri_rt_alloc".to_string(), 0x4000u64);
        map.insert("_buri_rt_shared_mask".to_string(), 0x8_0010u64);
        let symbols = HostSymbols(map);
        let back = HostSymbols::from_text(&symbols.to_text()).unwrap();
        assert_eq!(back.get("_buri_rt_alloc"), Some(0x4000));
        assert_eq!(back.get("_buri_rt_shared_mask"), Some(0x8_0010));
    }
}
