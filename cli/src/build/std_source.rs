//! Building `std` into a runtime archive from the toolchain's `rust-src`,
//! without its backtrace symbolizer.
//!
//! Shared by `cli/build.rs`, for the host's archive, and
//! `build/runtime_cross.rs`, for a cross target's, so the two archives are
//! built the same way.
//!
//! The prebuilt `std` is compiled with the `backtrace` feature. Its default
//! panic hook prints a backtrace when `RUST_BACKTRACE` asks for one, so the
//! hook reaches `gimli`, `addr2line`, `object` and `rustc_demangle`, and no
//! link can drop them: the hook is chosen at run time, so it stays reachable
//! even though `buri_rt_argv_init` replaces it. They were about half of every
//! program's code.
//!
//! Built from source with no `std` features, the hook prints the same message
//! and no backtrace, and the symbolizer is gone. `panic_abort` is the panic
//! runtime `panic = "abort"` links. `RUSTC_BOOTSTRAP` lets the pinned stable
//! toolchain take the two `-Z` flags.
//!
//! `std`'s panic locations name its sources by absolute path, under this
//! toolchain's sysroot. They are remapped to `/rustc/<commit>/library`, the
//! name the prebuilt `std` uses, so the archive is the same bytes wherever the
//! toolchain is installed.
//!
//! On aarch64 Linux, atomics are inline instructions rather than calls to the
//! `__aarch64_*` helpers. From source, `compiler_builtins` defines those
//! helpers weak, so mold takes a C compiler's `libgcc` copies over them, and
//! `libgcc`'s need glibc's `__getauxval`, which a musl link has none of. The
//! prebuilt `std`'s helpers are compiler-rt's, which are strong.
//!
//! On Linux, nothing has unwind tables: `panic = "abort"` unwinds nothing, and
//! a program links no unwinder to read them (`cli/runtime/unwind.rs`). They
//! were about a tenth of every program. A toolchain built for Valgrind keeps
//! them, since its tools walk the runtime's frames with them. macOS keeps its
//! compact unwind tables, which crash reports read.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// The flags that build `std` from source for one target.
pub struct StdSource {
    flags: OsString,
}

impl StdSource {
    /// The flags for `target`, given `rustc --print sysroot` and `rustc -vV`.
    ///
    /// `None` on a toolchain without `rust-src`, which builds against the
    /// prebuilt `std`: the programs work and are larger.
    pub fn new(sysroot: &str, version: &str, target: &str, valgrind: bool) -> Option<Self> {
        let library = Path::new(sysroot.trim()).join("lib/rustlib/src/rust/library");
        if !library.join("Cargo.lock").is_file() {
            return None;
        }
        let commit = version
            .lines()
            .find_map(|line| line.strip_prefix("commit-hash: "))?;
        let mut flags = OsString::from("--remap-path-prefix=");
        flags.push(library.as_os_str());
        flags.push(format!("=/rustc/{commit}/library"));
        if target.starts_with("aarch64-") && target.contains("-linux-") {
            flags.push("\x1f-Ctarget-feature=-outline-atomics");
        }
        if target.contains("-linux-") && !valgrind {
            flags.push("\x1f-Cforce-unwind-tables=no");
        }
        Some(Self { flags })
    }

    /// Adds the flags to a nested `cargo fetch` or `cargo rustc`.
    pub fn apply(&self, command: &mut Command) {
        command.arg("-Zbuild-std=std,panic_abort");
        command.arg("-Zbuild-std-features=");
        command.env("RUSTC_BOOTSTRAP", "1");
        command.env("CARGO_ENCODED_RUSTFLAGS", &self.flags);
    }
}
