//! The test host's loader: a suite's code, copied into this process and run.
//!
//! On macOS arm64, `buri test` starts every native test process from one fixed
//! executable, the test host, rather than from a runner linked per edit that
//! macOS would check before its first start. The host is this archive
//! force-loaded behind a `main` that branches to [`buri_rt_test_host`].
//! `BURI_TEST_IMAGE` names the suite's image, which `buri` linked from the
//! objects a runner is linked from. Without it, the host started by a symbolic
//! link maps `<link>.image`, which is how `cli/tests/native` runs its debug
//! programs. The format is `cli/src/build/image.rs`'s.
//!
//! The image's code goes into `MAP_JIT` memory, written while this thread has
//! it writable and therefore not executable, so no page is ever both. `mprotect`
//! is refused on `MAP_JIT` memory, so the constants and the stack are ordinary
//! mappings in the same reservation, which keeps every distance inside the
//! image the one `buri` patched. What `buri` couldn't patch is left here: each
//! address word gets the image's, the host's or a C library import's address
//! added, and each import's stub, which every call to it goes through, a jump
//! to it. The constants and the data are mapped from the file, so only the
//! pages an address word is in are copied.
//!
//! A failure ends the process with [`CANNOT_LOAD`] and a line on standard
//! error, which `buri` reports as a runner that didn't start.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "offsets and sizes inside an image whose header bounds them: each \
              is checked against the region it lands in before it is used, and \
              addresses are formed with wrapping operations whose results the \
              range checks that follow catch"
)]

use std::ffi::{c_char, c_int, c_void};

/// What an image begins with. `cli/src/build/image.rs` writes the same bytes.
const MAGIC: &[u8; 8] = b"BURIIMG\0";
/// The format both sides read. A host's key holds this archive's hash, so a
/// host and the `buri` that built it agree.
const VERSION: u32 = 2;

/// An import that is an offset from the host's Mach header.
const HOST: u32 = 0;
/// An import the C library answers, by name.
const NAMED: u32 = 1;

/// The exit status of a host that couldn't load its image.
const CANNOT_LOAD: i32 = 96;

const PAGE: usize = 16 * 1024;
/// A stub: `ldr x16, #8; br x16`, then the target.
const STUB_BYTES: usize = 16;
const STUB_CODE: u64 = 0x5800_0050 | (0xd61f_0200 << 32);

/// The variable naming the image.
const IMAGE: &str = "BURI_TEST_IMAGE";
/// The variable that asks the host to show it can write code, and nothing else.
const PROBE: &str = "BURI_TEST_HOST_PROBE";

type Main = unsafe extern "C" fn(c_int, *const *const c_char, *const *const c_char) -> c_int;

/// The test host's `main`.
///
/// # Safety
///
/// Called once, by the host's `main`, with the process's own arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn buri_rt_test_host(
    argc: c_int,
    argv: *const *const c_char,
    envp: *const *const c_char,
) -> c_int {
    if std::env::var_os(PROBE).is_some() {
        return match probe() {
            Ok(()) => 0,
            Err(why) => fail(&why),
        };
    }
    // Where `buri test` started it, the image it named. Started by another
    // name, a symbolic link to the host, the image beside that name, as the
    // runtime finds `<executable>.css`.
    let path = match std::env::var_os(IMAGE) {
        Some(path) => {
            // SAFETY: one thread, before the image's code can start another.
            unsafe { std::env::remove_var(IMAGE) };
            std::path::PathBuf::from(path)
        }
        None => std::env::current_exe()
            .unwrap_or_default()
            .with_extension("image"),
    };
    let loaded = std::fs::File::open(&path)
        .map_err(|e| format!("cannot read {}: {e}", std::path::Path::new(&path).display()))
        .and_then(|file| load(&file));
    match loaded {
        // SAFETY: the image's entry is the shim a linked runner starts at,
        // which takes what a C `main` takes.
        Ok(main) => unsafe { main(argc, argv, envp) },
        Err(why) => fail(&why),
    }
}

#[expect(
    clippy::print_stderr,
    reason = "the host's one line, which `buri` reports as the failed start"
)]
fn fail(why: &str) -> c_int {
    eprintln!("buri test host: {why}");
    CANNOT_LOAD
}

/// Writes and calls one function, so `buri` knows the host can before any suite
/// depends on it.
fn probe() -> Result<(), String> {
    // `mov w0, #42; ret`.
    let code = 0x5280_0540u64 | (0xd65f_03c0 << 32);
    let jit = Jit::map(std::ptr::null_mut(), PAGE)?;
    jit.writable(|text| {
        text.get_mut(..8)
            .ok_or("the probe doesn't fit")?
            .copy_from_slice(&code.to_le_bytes());
        Ok(())
    })?;
    // SAFETY: the two instructions above, a C function of no arguments.
    let f = unsafe { std::mem::transmute::<*mut u8, unsafe extern "C" fn() -> c_int>(jit.base) };
    // SAFETY: as above.
    match unsafe { f() } {
        42 => Ok(()),
        other => Err(format!("the probe answered {other}")),
    }
}

/// A reader over the image's bytes.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let (start, end) = crate::pure_loader::reader_take_span(self.at, n, self.bytes.len())
            .ok_or("the image is cut short")?;
        let got = self.bytes.get(start..end).ok_or("the image is cut short")?;
        self.at = end;
        Ok(got)
    }

    fn u32(&mut self) -> Result<u32, String> {
        let mut word = [0u8; 4];
        word.copy_from_slice(self.take(4)?);
        Ok(u32::from_le_bytes(word))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let mut word = [0u8; 8];
        word.copy_from_slice(self.take(8)?);
        Ok(u64::from_le_bytes(word))
    }

    fn size(&mut self) -> Result<usize, String> {
        usize::try_from(self.u64()?).map_err(|_| "a size in the image is too large".to_string())
    }

    /// `n` words of four bytes, read in place.
    fn words(&mut self, n: u32) -> Result<&'a [[u8; 4]], String> {
        let bytes = self.take(
            (n as usize)
                .checked_mul(4)
                .ok_or("the image is cut short")?,
        )?;
        Ok(bytes.as_chunks::<4>().0)
    }
}

/// The image's layout, out of its header.
struct Layout {
    text: usize,
    const_at: usize,
    consts: usize,
    data_at: usize,
    data: usize,
    total: usize,
    entry: usize,
    stubs: usize,
}

/// The image's address words: where each is, by what it holds an offset
/// from.
struct Words<'a> {
    own: &'a [[u8; 4]],
    host: &'a [[u8; 4]],
    named: &'a [[[u8; 4]; 2]],
}

fn load(file: &std::fs::File) -> Result<Main, String> {
    use std::os::fd::AsRawFd as _;
    let size = file
        .metadata()
        .map_err(|e| format!("cannot read the image: {e}"))?
        .len();
    let size = usize::try_from(size).map_err(|_| "the image is too large")?;
    let whole = Mapped::file(file.as_raw_fd(), size)?;
    let mut r = Reader {
        bytes: whole.bytes(),
        at: 0,
    };
    if r.take(8)? != MAGIC {
        return Err("the file is not a test image".into());
    }
    let version = r.u32()?;
    if version != VERSION {
        return Err(format!(
            "the image is format {version}, and this host reads {VERSION}"
        ));
    }
    let _flags = r.u32()?;
    // The host's key, which `buri` checks before it starts one.
    let _host = r.take(64)?;
    let l = Layout {
        text: r.size()?,
        const_at: r.size()?,
        consts: r.size()?,
        data_at: r.size()?,
        data: r.size()?,
        total: r.size()?,
        entry: r.size()?,
        stubs: r.size()?,
    };
    let [imports, own, host_words, named_words] = [r.u32()?, r.u32()?, r.u32()?, r.u32()?];
    let ordered = match crate::pure_loader::compute_wx_layout(l.text, l.consts, l.data, PAGE) {
        Some(min) => {
            let const_end_ok = match l.const_at.checked_add(l.consts) {
                Some(end) => end <= l.data_at,
                None => false,
            };
            let data_end_ok = match l.data_at.checked_add(l.data) {
                Some(end) => end <= l.total,
                None => false,
            };
            let stubs_end_ok = match l
                .stubs
                .checked_add(STUB_BYTES.saturating_mul(imports as usize))
            {
                Some(end) => end <= l.text,
                None => false,
            };
            (min.const_at <= l.const_at)
                & (min.data_at <= l.data_at)
                & (min.total <= l.total)
                & const_end_ok
                & data_end_ok
                & l.const_at.is_multiple_of(PAGE)
                & l.data_at.is_multiple_of(PAGE)
                & l.total.is_multiple_of(PAGE)
                & (l.entry < l.text)
                & stubs_end_ok
        }
        None => false,
    };
    #[expect(
        clippy::match_bool,
        reason = "avoid short-circuit/if branch coverage gaps"
    )]
    match ordered {
        true => {}
        false => return Err("the image's regions overlap".into()),
    }
    let host = host_base();
    let mut targets = Vec::with_capacity(imports as usize);
    for _ in 0..imports {
        let kind = r.u32()?;
        let len = r.u32()? as usize;
        let value = r.u64()?;
        let name = r.take(len)?;
        targets.push(match kind {
            HOST => host.wrapping_add(value),
            NAMED => named(name)?,
            other => return Err(format!("an import of kind {other}")),
        });
    }
    let words = Words {
        own: r.words(own)?,
        host: r.words(host_words)?,
        named: r
            .words(named_words.checked_mul(2).ok_or("the image is cut short")?)?
            .as_chunks::<2>()
            .0,
    };
    // The body: the image as it is in memory, from the next page on, to the
    // page the data ends on.
    let body = crate::pure_loader::page_align_up(r.at, PAGE).ok_or("the image is cut short")?;
    let in_file = l
        .data_at
        .checked_add(l.data)
        .and_then(|end| crate::pure_loader::page_align_up(end, PAGE))
        .ok_or("the image is cut short")?;
    if body.checked_add(in_file).is_none_or(|end| end > size) {
        return Err("the image is cut short".into());
    }

    let image = Image::map(host, l.const_at, l.total)?;
    let base = image.text.base as u64;
    // The constants and the data, mapped from the file, so only a page an
    // address word is in is copied.
    image.map_file(file.as_raw_fd(), body + l.const_at, in_file - l.const_at)?;
    // SAFETY: the read-write mapping this value owns, `total - const_at` long,
    // which the header check above says holds the constants and the data.
    let rest = unsafe { std::slice::from_raw_parts_mut(image.rest, l.total - l.const_at) };
    let text = whole.ahead(body, body + l.text)?;
    image.text.writable(|code| {
        code.get_mut(..l.text)
            .ok_or("the code doesn't fit")?
            .copy_from_slice(text);
        let mut add = |at: &[u8; 4], to: u64| -> Result<(), String> {
            let at = u32::from_le_bytes(*at) as usize;
            let word = if at < l.const_at {
                code.get_mut(at..at + 8).filter(|_| at + 8 <= l.text)
            } else {
                rest.get_mut(at - l.const_at..at - l.const_at + 8)
            };
            let word: &mut [u8; 8] = word
                .and_then(|w| w.try_into().ok())
                .ok_or("an address word is out of range")?;
            *word = u64::from_le_bytes(*word).wrapping_add(to).to_le_bytes();
            Ok(())
        };
        for at in words.own {
            add(at, base)?;
        }
        for at in words.host {
            add(at, host)?;
        }
        for [at, import] in words.named {
            let import = u32::from_le_bytes(*import) as usize;
            add(
                at,
                *targets
                    .get(import)
                    .ok_or("an address word names no import")?,
            )?;
        }
        for (i, &target) in targets.iter().enumerate() {
            stub(code, l.stubs + STUB_BYTES * i, base, target)?;
        }
        Ok(())
    })?;
    image.seal_constants(l.consts)?;
    // The zero-fill after the data holds the image's stack, and so its guard.
    let zero = base as usize + l.data_at + l.data;
    crate::overflow::zerofill(zero, base as usize + l.total);
    let main = (base + l.entry as u64) as usize;
    // SAFETY: the address of the image's entry shim, now executable.
    Ok(unsafe { std::mem::transmute::<usize, Main>(main) })
}

/// Fills the stub at `at` in `code`, for an image at `base`, with a jump to
/// `target`: one `b` where it reaches, and a load and `br` where it doesn't.
fn stub(code: &mut [u8], at: usize, base: u64, target: u64) -> Result<(), String> {
    let place = base.wrapping_add(at as u64);
    let words: [u64; 2] = match crate::pure_loader::encode_arm64_branch26_rel(place, target) {
        Some(insn) => [u64::from(insn), 0],
        None => [STUB_CODE, target],
    };
    let stub = match crate::pure_loader::reader_take_span(at, STUB_BYTES, code.len()) {
        Some((start, end)) => code.get_mut(start..end),
        None => None,
    }
    .ok_or("a stub is out of range")?;
    for (word, value) in stub.as_chunks_mut::<8>().0.iter_mut().zip(words) {
        word.copy_from_slice(&value.to_le_bytes());
    }
    Ok(())
}

/// A file mapped to be read.
struct Mapped {
    base: *mut u8,
    len: usize,
}

impl Mapped {
    fn file(fd: c_int, len: usize) -> Result<Mapped, String> {
        if len == 0 {
            return Err("the image is empty".into());
        }
        // SAFETY: a new private read-only mapping of the whole file.
        let p = unsafe { mmap(std::ptr::null_mut(), len, PROT_READ, MAP_PRIVATE, fd, 0) };
        if failed(p) {
            return Err(format!(
                "cannot map the image: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Mapped {
            base: p.cast(),
            len,
        })
    }

    /// The bytes from `at` to `end`, which are about to be read in order:
    /// asked for ahead, which costs less than finding each page missing.
    fn ahead(&self, at: usize, end: usize) -> Result<&[u8], String> {
        let bytes = self.bytes().get(at..end).ok_or("the image is cut short")?;
        // SAFETY: advice about pages of the mapping this value owns.
        unsafe { madvise(bytes.as_ptr().cast_mut(), bytes.len(), MADV_WILLNEED) };
        Ok(bytes)
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping this value owns, readable for its life.
        unsafe { std::slice::from_raw_parts(self.base, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the mapping this value owns, which nothing reads after it.
        unsafe { munmap(self.base.cast(), self.len) };
    }
}

unsafe extern "C" {
    fn mmap(
        addr: *mut c_void,
        len: usize,
        prot: c_int,
        flags: c_int,
        fd: c_int,
        offset: i64,
    ) -> *mut c_void;
    fn munmap(addr: *mut c_void, len: usize) -> c_int;
    fn madvise(addr: *mut u8, len: usize, advice: i32) -> i32;
    fn mprotect(addr: *mut c_void, len: usize, prot: c_int) -> c_int;
    fn pthread_jit_write_protect_np(enabled: c_int);
    fn sys_icache_invalidate(start: *mut c_void, len: usize);
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn _NSGetMachExecuteHeader() -> *const u8;
}

const PROT_NONE: c_int = 0;
const PROT_READ: c_int = 1;
const PROT_WRITE: c_int = 2;
const PROT_EXEC: c_int = 4;
const MAP_PRIVATE: c_int = 0x2;
const MAP_FIXED: c_int = 0x10;
const MAP_ANON: c_int = 0x1000;
const MAP_JIT: c_int = 0x800;
const MADV_WILLNEED: c_int = 3;
const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;
const LC_SEGMENT_64: u32 = 0x19;

fn failed(p: *mut c_void) -> bool {
    p as isize == -1
}

/// The host's Mach header, which every host offset is from.
fn host_base() -> u64 {
    // SAFETY: the main executable's header, loaded for the process's life.
    // Not dyld's image 0: a library inserted with `DYLD_INSERT_LIBRARIES`
    // comes before the executable there.
    unsafe { _NSGetMachExecuteHeader() as u64 }
}

/// Where the host's last segment ends, as mapped.
fn host_end(host: u64) -> u64 {
    let word = |at: u64| -> u64 {
        // SAFETY: inside the loaded header and load commands, which dyld
        // mapped for the process's life.
        unsafe { (at as *const u64).read_unaligned() }
    };
    let half = |at: u64| -> u32 {
        // SAFETY: as above.
        unsafe { (at as *const u32).read_unaligned() }
    };
    let ncmds = half(host + 16);
    let mut at = host + 32;
    let mut end = host;
    // Segments carry their link-time addresses. `__TEXT` starts at the
    // header, so the difference is the slide. `__PAGEZERO` maps nothing.
    let mut text: Option<u64> = None;
    for _ in 0..ncmds {
        let (cmd, size) = (half(at), half(at + 4));
        if cmd == LC_SEGMENT_64 {
            let (name, vmaddr, vmsize) = (word(at + 8), word(at + 24), word(at + 32));
            if name == u64::from_le_bytes(*b"__TEXT\0\0") {
                text = Some(vmaddr);
            }
            if let Some(t) = text.filter(|&t| vmaddr >= t) {
                end = end.max(host.wrapping_add(vmaddr - t).wrapping_add(vmsize));
            }
        }
        at += u64::from(size);
    }
    end
}

/// A C library symbol, by name.
fn named(name: &[u8]) -> Result<u64, String> {
    let text = String::from_utf8_lossy(name).into_owned();
    let c = std::ffi::CString::new(name).map_err(|_| format!("the import {text:?} holds a NUL"))?;
    // SAFETY: a lookup over every loaded image, by a NUL-terminated name.
    let address = unsafe { dlsym(RTLD_DEFAULT, c.as_ptr()) };
    if address.is_null() {
        return Err(format!("nothing in this process is called {text}"));
    }
    Ok(address as u64)
}

/// Code memory.
struct Jit {
    base: *mut u8,
    len: usize,
}

impl Jit {
    fn map(at: *mut c_void, len: usize) -> Result<Jit, String> {
        // SAFETY: a new private mapping, at a hint or anywhere.
        let p = unsafe {
            mmap(
                at,
                len,
                PROT_READ | PROT_WRITE | PROT_EXEC,
                MAP_PRIVATE | MAP_ANON | MAP_JIT,
                -1,
                0,
            )
        };
        if failed(p) {
            return Err(format!(
                "cannot map code memory: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(Jit {
            base: p.cast(),
            len,
        })
    }

    /// Runs `f` over the code while this thread can write it, and so can't
    /// execute it, then makes what it wrote visible to instruction fetch.
    fn writable(&self, f: impl FnOnce(&mut [u8]) -> Result<(), String>) -> Result<(), String> {
        // SAFETY: `MAP_JIT` memory this value owns, writable for this thread
        // alone, and only between the two calls.
        unsafe {
            pthread_jit_write_protect_np(0);
            let done = f(std::slice::from_raw_parts_mut(self.base, self.len));
            pthread_jit_write_protect_np(1);
            sys_icache_invalidate(self.base.cast(), self.len);
            done
        }
    }
}

/// The image in memory: code first, then the constants, data and stack.
struct Image {
    text: Jit,
    rest: *mut u8,
    rest_len: usize,
}

impl Image {
    /// Reserves `total` bytes within reach of the host, `code` of them first.
    fn map(host: u64, code: usize, total: usize) -> Result<Image, String> {
        let end = host_end(host).next_multiple_of(PAGE as u64);
        let mut last = String::from("nothing was tried");
        // Right after the host, where a `bl` reaches the runtime, then further
        // out, all within a page reference's 4 GB.
        for step in 0..32u64 {
            let hint = end.wrapping_add(step * (64 << 20)) as *mut c_void;
            match Image::map_at(hint, code, total) {
                Ok(image)
                    if (image.text.base as u64).abs_diff(host) + total as u64 + (1 << 26)
                        < (1 << 32) =>
                {
                    return Ok(image);
                }
                Ok(image) => {
                    image.unmap();
                    last = "the system placed it out of reach".into();
                }
                Err(why) => last = why,
            }
        }
        Err(format!("cannot map the image near the host: {last}"))
    }

    /// A `MAP_JIT` mapping can't be placed with `MAP_FIXED`, so the reservation
    /// gives up its first `code` bytes and the code is asked for at that
    /// address, then checked.
    fn map_at(hint: *mut c_void, code: usize, total: usize) -> Result<Image, String> {
        // SAFETY: a new private reservation, then mappings over it alone.
        unsafe {
            let r = mmap(hint, total, PROT_NONE, MAP_PRIVATE | MAP_ANON, -1, 0);
            if failed(r) {
                return Err(format!(
                    "cannot reserve {total} bytes: {}",
                    std::io::Error::last_os_error()
                ));
            }
            let rest = r.cast::<u8>().add(code);
            let rest_len = total - code;
            if rest_len > 0
                && failed(mmap(
                    rest.cast(),
                    rest_len,
                    PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANON | MAP_FIXED,
                    -1,
                    0,
                ))
            {
                munmap(r, total);
                return Err(format!(
                    "cannot map the image's data: {}",
                    std::io::Error::last_os_error()
                ));
            }
            munmap(r, code);
            match Jit::map(r, code) {
                Ok(text) if text.base == r.cast() => Ok(Image {
                    text,
                    rest,
                    rest_len,
                }),
                Ok(text) => {
                    munmap(text.base.cast(), code);
                    munmap(rest.cast(), rest_len);
                    Err("the code memory moved".into())
                }
                Err(why) => {
                    munmap(rest.cast(), rest_len);
                    Err(why)
                }
            }
        }
    }

    /// Maps `len` bytes of `fd` from `offset` over the start of the
    /// read-write part, privately: a page is copied only once it's written.
    fn map_file(&self, fd: c_int, offset: usize, len: usize) -> Result<(), String> {
        if len == 0 {
            return Ok(());
        }
        let offset = i64::try_from(offset).map_err(|_| "the image is too large")?;
        // SAFETY: over the start of the read-write mapping this value owns,
        // which is at least `len` long: `len` ends on the page the data ends
        // on, and `total` past it.
        let p = unsafe {
            mmap(
                self.rest.cast(),
                len.min(self.rest_len),
                PROT_READ | PROT_WRITE,
                MAP_PRIVATE | MAP_FIXED,
                fd,
                offset,
            )
        };
        if failed(p) {
            return Err(format!(
                "cannot map the image's constants: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    fn unmap(self) {
        // SAFETY: both mappings are this value's.
        unsafe {
            munmap(self.text.base.cast(), self.text.len);
            munmap(self.rest.cast(), self.rest_len);
        }
    }

    /// The constants become read-only. The data and the stack stay read-write;
    /// the image's entry puts the guard above the stack itself.
    fn seal_constants(&self, len: usize) -> Result<(), String> {
        let len = match crate::pure_loader::page_align_up(len, PAGE) {
            Some(aligned) => aligned.min(self.rest_len),
            None => self.rest_len,
        };
        // SAFETY: the start of the read-write mapping this value owns.
        if len > 0 && unsafe { mprotect(self.rest.cast(), len, PROT_READ) } != 0 {
            return Err(format!(
                "cannot make the constants read-only: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(buffer: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(
            buffer
                .get(at..at + 4)
                .and_then(|b| b.try_into().ok())
                .unwrap_or_default(),
        )
    }

    /// A stub whose target is in reach is one branch there.
    #[test]
    fn a_near_stub_is_one_branch() {
        let mut code = vec![0u8; 0x100];
        assert!(stub(&mut code, 0xe0, 0x1_0000_0000, 0x1_0000_10e0).is_ok());
        assert_eq!(word(&code, 0xe0), 0x1400_0400);
    }

    /// One out of reach loads its target and branches to it.
    #[test]
    fn a_far_stub_loads_its_target() {
        let mut code = vec![0u8; 0x100];
        let far = 0x2_0000_0000u64;
        assert!(stub(&mut code, 0xf0, 0x1_0000_0000, far).is_ok());
        assert_eq!(word(&code, 0xf0), 0x5800_0050);
        assert_eq!(word(&code, 0xf4), 0xd61f_0200);
        assert_eq!(code.get(0xf8..0x100), Some(&far.to_le_bytes()[..]));
    }

    /// A stub past the code is an error, not a write.
    #[test]
    fn a_stub_out_of_range_is_refused() {
        let mut code = vec![0u8; 0x100];
        assert!(stub(&mut code, 0xf8, 0x1_0000_0000, 0x1_0000_0000).is_err());
    }
}
