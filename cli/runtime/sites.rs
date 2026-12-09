//! The places a stencil's aborts name.
//!
//! A stencil stops on an overflow with a trap and on a division by zero with
//! a call, and neither carries the place its operation was written at. The
//! compiler writes each one into a section of the program instead
//! (`stencil/sites.rs` has the layout), and an abort looks up the address it
//! stopped at there. Nothing reads the section before an abort.
//!
//! On macOS the section is `__DATA_CONST,__buri_sites` of the executable, or
//! `__BURI_CONST,__buri_sites` where the program was spliced into a prebuilt
//! host (`cli/src/build/surgical.rs`). On
//! Linux it is `buri_sites`, between the linker's `__start_buri_sites` and
//! `__stop_buri_sites`. A program with no places, and any program LLVM built,
//! has no section, and every lookup answers `None`.

/// The place of the operation whose code holds `pc`.
pub(crate) fn place_of(pc: usize) -> Option<&'static [u8]> {
    let (mut at, end) = bounds();
    // SAFETY: `[at, end)` is the section the compiler wrote, mapped and
    // read-only by now, and each read below stays inside it.
    let word = |a: usize| unsafe { (a as *const u32).read_unaligned() } as usize;
    while at != 0 && at.wrapping_add(16) <= end {
        // SAFETY: as above.
        let func = unsafe { (at as *const usize).read_unaligned() };
        let size = word(at.wrapping_add(8));
        let count = word(at.wrapping_add(12));
        if size < 16 || at.wrapping_add(size) > end {
            return None;
        }
        let from = pc.wrapping_sub(func);
        for i in 0..count {
            let entry = at.wrapping_add(16).wrapping_add(i.wrapping_mul(16));
            if from >= word(entry) && from < word(entry.wrapping_add(4)) {
                let place = at.wrapping_add(word(entry.wrapping_add(8)));
                let len = word(entry.wrapping_add(12));
                if place.wrapping_add(len) > at.wrapping_add(size) {
                    return None;
                }
                // SAFETY: inside the record, as just checked.
                return Some(unsafe { std::slice::from_raw_parts(place as *const u8, len) });
            }
        }
        at = at.wrapping_add(size);
    }
    None
}

/// The section's start and end, or zeros where the program has none.
#[cfg(target_os = "macos")]
fn bounds() -> (usize, usize) {
    unsafe extern "C" {
        fn _NSGetMachExecuteHeader() -> *const u8;
        fn getsectiondata(
            header: *const u8,
            segment: *const std::ffi::c_char,
            section: *const std::ffi::c_char,
            size: *mut std::ffi::c_ulong,
        ) -> *mut u8;
    }
    for segment in [c"__DATA_CONST", c"__BURI_CONST"] {
        let mut size: std::ffi::c_ulong = 0;
        // SAFETY: the header is this executable's (not dyld's image 0, which
        // an inserted library takes), and both names are C strings.
        let low = unsafe {
            getsectiondata(
                _NSGetMachExecuteHeader(),
                segment.as_ptr(),
                c"__buri_sites".as_ptr(),
                &raw mut size,
            )
        } as usize;
        if low != 0 {
            return (low, low.wrapping_add(size as usize));
        }
    }
    (0, 0)
}

/// The section's start and end, or zeros where the program has none: both
/// symbols are weak, so a program without the section still links.
#[cfg(not(target_os = "macos"))]
fn bounds() -> (usize, usize) {
    let (low, high): (usize, usize);
    // SAFETY: two loads from the global offset table.
    unsafe {
        #[cfg(target_arch = "aarch64")]
        core::arch::asm!(
            ".weak __start_buri_sites",
            ".weak __stop_buri_sites",
            "adrp {low}, :got:__start_buri_sites",
            "ldr {low}, [{low}, :got_lo12:__start_buri_sites]",
            "adrp {high}, :got:__stop_buri_sites",
            "ldr {high}, [{high}, :got_lo12:__stop_buri_sites]",
            low = out(reg) low,
            high = out(reg) high,
            options(nostack, readonly, preserves_flags),
        );
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!(
            ".weak __start_buri_sites",
            ".weak __stop_buri_sites",
            "mov {low}, qword ptr [rip + __start_buri_sites@GOTPCREL]",
            "mov {high}, qword ptr [rip + __stop_buri_sites@GOTPCREL]",
            low = out(reg) low,
            high = out(reg) high,
            options(nostack, readonly, preserves_flags),
        );
    }
    (low, high)
}
