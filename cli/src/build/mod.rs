//! The build system: what a repository declares, and what the toolchain does
//! with it.
//!
//! `workspace` is the graph — packages, targets, labels, visibility, tags,
//! platforms — read from the `BUILD.buri` and `REPO.buri` files that
//! `buildfile` types and `textproto` parses. `actions` is what a target's
//! build actually does, `cache` decides whether it has to happen at all, and
//! `regenerate` writes back the fields of a build file that merely restate the
//! sources.
//!
//! `generators` is the other direction: a rule may declare a program the build
//! runs, and what the program answers *becomes* a Buri module, so that
//! `from "//proto/person.proto" import { Person };` resolves to types and
//! codecs that no one had to write down twice. The `.proto` generator is one
//! of those programs — the `proto` tool, written in Buri — and not a path
//! of its own.
//!
//! `link` is the last action in the graph for a native artifact: the C driver
//! the objects are handed to, the `.buri/link/<key>/` directory they are
//! written into, and the manifest that says which of them this build produced
//! and which came out of the cache.
//!
//! `session` is the handle every command that needs a repository opens first:
//! the root, the loaded workspace, the source map, and the diagnostics.
//! `spawn` is the deterministic environment the one action that leaves this
//! process is started in.

pub mod actions;
pub mod cache;
/// What a run spent its build on, counted: `BURI_PROFILE`'s work counts.
pub mod counted;
/// `buri test --coverage`: where the counts go, the lines they count, and the
/// report (`.notes/COVERAGE.md`).
pub mod coverage;
pub mod direct;
pub mod direct_elf;
/// Which build of `buri` is running: the id the linker wrote into the
/// executable's header, which the cache key folds in.
pub mod exe_identity;
/// Why a run linked a program or its suites the slower way, for `--verbose`.
pub mod fell_back;
/// `generators`: a program the build runs, whose output becomes a module. The
/// wire it speaks, the action that runs it, and the store the compiler reads
/// what it produced through.
pub mod generators;
mod test_prints;
pub(crate) use test_prints::case as test_case;
/// A unit's IR as the bytes its `codegen` key hashes.
mod unit_key;
// A repository platform's `js` file: its exports, the host-file check, and the
// module the build bundles it into with the program.
pub mod hosted;
/// A debug test suite's objects, linked into an image the test host maps.
pub mod image;
/// A JavaScript program's stack: as deep as a native `main`'s.
pub mod js_stack;
/// A `libSystem.tbd` of only the symbols a macOS link needs.
pub mod launcher;
pub mod libsystem;
pub mod link;
/// Which members of the baked archives a link needs, from their symbols:
/// written by `cli/build.rs`, read by `link`.
pub mod members;
/// The musl sysroot `cli/build.rs` baked in: the `libc.a`, unwinder and crt
/// objects that finish a hermetic Linux link, and the `Libc` this toolchain's
/// runtime archive was built against. Bytes and accessors only — the flags and
/// the staging are `link`'s.
pub mod musl;
/// Test runners kept by their bytes, so macOS checks each program once.
pub mod programs;
pub mod regenerate;
/// A linker started once and asked for many links.
pub mod resident;
/// Building and caching the runtime archive and musl sysroot for a **cross**
/// target, at `buri build` time, from the sources `runtime_src` embeds.
pub mod runtime_cross;
/// The runtime's sources, embedded so a cross build can re-assemble them.
pub mod runtime_src;
pub mod session;
/// The loaded state of one repository, kept between the questions asked of
/// it: the graph, the files read so far, and the parses of them.
pub mod sources;
/// SHA-256, from `buri-hash` so the build scripts can hash with it too.
/// `cache` re-exports it, so nothing else spells this path.
pub use buri_hash::build::sha256;
pub mod spawn;
/// Debug programs on macOS arm64 spliced into a host linked once, with no
/// linker process. Opt-in while it's a prototype.
pub mod splice;
pub mod std_source;
/// The one executable debug test processes start as on macOS arm64, so macOS
/// checks it once rather than a runner per edit.
pub mod test_host;
/// `tool` rules: resolving a tool name, the `main` the build writes for one,
/// and asking one to check, format or generate.
pub mod tools;
pub mod workspace;
/// Waiting until a socket has room for what is written next.
pub mod writable;

// What a repository declares, which the checker reads too, is `buri-project`'s.
pub use buri_project::build::{buildfile, platforms, textproto};

/// Makes the directory the file at `path` goes in, best effort: the write that
/// follows reports a failure.
pub fn create_parent(path: &std::path::Path) {
    let _ = path.parent().map(std::fs::create_dir_all);
}

/// `f` of a source's bytes, read to key an action. One too big to compile is
/// refused unread, as the front end would refuse it.
pub fn read_source<R>(path: &std::path::Path, f: impl FnOnce(&[u8]) -> R) -> std::io::Result<R> {
    crate::profile::work(crate::profile::Work::FilesReadForKeys, 1);
    crate::diagnostics::SourceMap::with_bytes(path, |bytes| {
        counted::add_n(counted::Count::KeyedBytes, bytes.len() as u64);
        f(bytes)
    })
}
