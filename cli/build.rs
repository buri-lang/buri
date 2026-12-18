//! Builds the runtime archive, the one thing a native backend needs and
//! cannot write itself that is not the stencil library (`crates/stencil/build.rs`).
//!
//! # 1. `libburi_rt.a`
//!
//! `cli/runtime` for the host, so that `backend::runtime_native` can
//! `include_bytes!` it.
//!
//! The shape, which this file implements:
//!
//! ```text
//! <assemble $OUT_DIR/rt-pkg from cli/runtime/>
//! cargo fetch --locked --manifest-path $OUT_DIR/rt-pkg/Cargo.toml   # offline first
//! cargo rustc --release --lib --manifest-path $OUT_DIR/rt-pkg/Cargo.toml \
//!             --target <host triple> --target-dir $OUT_DIR/rt \
//!             -- --remap-path-prefix==./runtime -Cmetadata=buri_rt -Cextra-filename=
//! ```
//!
//! Five properties are worth naming, because each of them is a decision:
//!
//! * **No build dependency for the *toolchain*.** `cargo` and `rustc` are
//!   already required to build it, so driving the one that is already running
//!   adds no tool and nothing to the toolchain's own lockfile. The obvious
//!   alternative — the `cc` crate and a runtime written in C — costs a build
//!   dependency *and* makes a C compiler a build-time requirement rather than a
//!   link-time one, which is heavier than the Rust dependency the toolchain
//!   already has.
//!
//!   The *runtime* is a different set and a different bar, and since the `net`
//!   feature it is no longer empty: `tokio`, `hyper`, `rustls`,
//!   `rustls-graviola`, `graviola`, `ring` and `tungstenite` behind `net`, and `quinn` behind `net-h3`, closed by an
//!   exact list. The root `Cargo.toml` states both
//!   halves of the bar, `cli/runtime/manifest.toml` argues each entry, and
//!   `dependencies_stay_behind_the_bar` asserts the equality — so a seventh crate
//!   is a failing test rather than a review comment. What the toolchain's build
//!   inherits from that set is one thing only: the nested `cargo` now has a
//!   dependency tree to resolve, which is the degradation path below.
//!
//! * **The package is assembled in `OUT_DIR`, not checked in.** `cli/runtime/`
//!   holds the sources, `manifest.toml` and `manifest.lock`; this script copies
//!   them to `$OUT_DIR/rt-pkg/` as `Cargo.toml`, `Cargo.lock` and the same
//!   `.rs` files, and builds there. `core.toml`, `paint.toml` and
//!   `crypto.toml` become `core/Cargo.toml`, `paint/Cargo.toml` and
//!   `crypto/Cargo.toml`, the crates under the archive.
//!
//!   The reason is packaging, and it is the regression this repairs. `cargo
//!   package` **skips any subdirectory containing a `Cargo.toml`**,
//!   unconditionally and before `include`/`exclude` are consulted, in both its
//!   git-driven and its filesystem-driven listers — verified, not assumed, and
//!   an explicit `include = ["runtime/**"]` does not override it. A manifest in
//!   `cli/runtime/` therefore deleted the entire directory from the published
//!   `buri` crate: a checkout built, and a `cargo install buri` from a registry
//!   tarball failed here with no runtime to compile. With the manifest under a
//!   name Cargo does not recognise, `cli/runtime/` is an ordinary directory of
//!   ordinary files and ships whole.
//!   `cli/tests/ci.rs::the_published_crate_ships_the_runtime` is the assertion;
//!   `cli/tests/language/corpus.rs` holds the invariant it rests on — no second
//!   `Cargo.toml` anywhere under `cli/`.
//!
//!   Nothing about the compile changes: Cargo still runs `rustc` with the
//!   package root as its working directory and the crate root as the relative
//!   path `lib.rs`, which is exactly what `RUNTIME_RUSTC_ARGS`'s empty
//!   `--remap-path-prefix` prefix depends on. Copies are written **only when
//!   the contents differ**, so a rerun of this script for an unrelated reason
//!   does not move an mtime and does not rebuild the runtime.
//!
//!   The lockfile is regenerated with `BURI_RUNTIME_RELOCK=1 cargo build -p
//!   buri`, which drops `--locked`, lets Cargo resolve, and copies the result
//!   back over `cli/runtime/manifest.lock`. That is the only path on which this
//!   script writes into the source tree, and it is opt-in for exactly that
//!   reason.
//!
//! * **Precompiled, not compiled on demand.** The archive is produced once when
//!   the toolchain is built, not once per `buri build`. A compile-on-demand
//!   runtime would put a `rustc` invocation inside the build loop the rest of
//!   this design spends its effort shortening, and would make the archive's
//!   hash — which enters the `link` cache key — depend on whatever `rustc` was
//!   on `PATH` at *use* time rather than at *install* time.
//!
//! * **The nested build is stamped, because Cargo cannot tell it is fresh.**
//!   `rerun-if-changed` decides whether *this script* runs; it says nothing
//!   about whether the nested `cargo rustc` has work to do, and that build is
//!   never free — the flags in `RUNTIME_RUSTC_ARGS` reach `rustc` through
//!   `cargo rustc --`, and a unit with trailing arguments is a unit Cargo
//!   treats as never fresh. So this script rerunning for a reason that has
//!   nothing to do with the runtime — an edit to a stencil generator, a change
//!   to `CC`, a checkout that moved an mtime under `runtime/` without moving a
//!   byte — used to cost the whole twenty-second rebuild.
//!
//!   `libburi_rt.a.stamp` is a digest of everything the nested build reads,
//!   written beside the archive after a build that succeeded and compared
//!   before the next one: the sources, the assembled package, the toolchain,
//!   the C compiler, the target, the features, the baked sysroot, the
//!   environment the nested cargo is given (it is given no other), its command line, and this
//!   script's own bytes. `stamp_of` is where the list is argued, and the rule
//!   it is built on is that a term nobody can enumerate confidently abandons
//!   the stamp rather than being left out of it — a stale archive is a
//!   miscompiled user program, so "no stamp" (which is a nested build) is
//!   always the safe answer. The stamp is checked against the archive's own
//!   digest as well as against its inputs, so it cannot outlive the bytes it
//!   describes.
//!
//! * **The product triple, which is the host triple on every host but one.**
//!   `--target <product>` names the one triple this build supports, which is
//!   why cross-compilation is refused rather than half-working. The host it
//!   differs on is **Linux/glibc**, and the difference is the whole of what
//!   makes a Buri Linux executable run on a Linux that is not this one: the
//!   archive is built for `<arch>-unknown-linux-musl`, and
//!   `<arch>-unknown-linux-gnu` names only the machine that happened to build
//!   it.
//!
//!   The reason it is musl and not the host's own libc is that glibc is not a
//!   libc you can finish linking. A statically linked glibc still reaches for a
//!   matching `.so` at run time from inside `getaddrinfo` and `iconv` — so a
//!   "static" binary built here would resolve no hostnames on a machine whose
//!   glibc is older, which is precisely the machine the staticness was for.
//!   musl was designed for this link, so the hermetic answer is to build
//!   against it. On Alpine the host triple already ends `-linux-musl` and there
//!   is nothing to change; on Darwin the host triple is the answer and always
//!   was.
//!
//!   **The switch is a probe rather than a `cfg`, and one probe answers two
//!   questions.** `rustc --print target-libdir --target <musl>` names a
//!   directory that exists with a `self-contained/libc.a` in it only when that
//!   target's `rust-std` is installed — so the single question settles both
//!   "can the runtime be built for musl" and "where are the bytes to bake".
//!   A gnu host that fails it keeps its gnu triple, bakes an empty sysroot, and
//!   gets a `cargo:warning` naming `rustup target add
//!   <arch>-unknown-linux-musl`. That is the same degrade shape the C-compiler
//!   probe below uses and it is chosen for the same reason: a contributor's
//!   checkout still builds and still links, it just links against whatever libc
//!   is on the machine, which is what this repository did before.
//!
//!   On a host with no runtime at all — anything that is not macOS or Linux —
//!   the archive is written empty and `runtime_native::AVAILABLE` is false, so
//!   the toolchain still builds and still runs the JavaScript backend, which is
//!   the "degrades rather than breaks" clause of the dependency bar applied to
//!   the runtime itself.
//!
//! * **The archive says which libc it was built against, and carries that libc
//!   with it.** `libburi_rt.a.libc` holds `musl`, `gnu`, or nothing at all, and
//!   `src/build/musl.rs` `include_bytes!`es musl's `libc.a`, `libunwind.a` and
//!   crt objects out of `OUT_DIR` exactly the way `runtime_native::ARCHIVE`
//!   does. The sidecar is written by `libc_beside`, which is `features_beside`
//!   with a different filename, and it is a file for the reason that one is:
//!   one run of this script writes the bytes, their digest, their feature list
//!   and their libc into one `OUT_DIR`, so a stale directory cannot pair one
//!   build's archive with another's answer.
//!
//!   Baked rather than found at use time, because a toolchain that reached for
//!   a musl on the machine running `buri build` would be handing back exactly
//!   the hermeticity this is all for, at the last step. Empty on macOS — the
//!   emptiness is the signal, the same convention the archive uses.
//!
//!   **`libc.a` is on that list because it had to be, and that was measured
//!   rather than assumed.** `nm --defined-only` over a real
//!   `aarch64-unknown-linux-musl` archive finds no `malloc`, no `free`, no
//!   `memcpy` and no `mmap` — all four come back *undefined*, because rustc
//!   archives its own crates' objects and leaves libc to the link. The lone
//!   `libc-*.libc.a*.rcgu.o` member inside is the Rust `libc` crate's code and
//!   not musl's, which is the thing that makes the hope look plausible.
//!   `libunwind.a` is on the list by the same measurement — `_Unwind_*` comes
//!   back undefined too, even though the runtime is `panic = "abort"`, because
//!   `std`'s backtrace machinery references the unwinder whether or not a panic
//!   ever unwinds. Together they are ~6.6 MB, which is why the size budget in
//!   `cli/tests/ci.rs::the_runtime_archive_is_real` is written against the archive
//!   alone and not against `OUT_DIR`.
//!
//!   **No `-Crelocation-model=pic` is pinned, and that was measured too.**
//!   `-static-pie` needs every *allocated* section free of 32-bit absolute
//!   relocations. `llvm-readelf -r` over the staticlib finds `R_X86_64_32` and
//!   `R_AARCH64_ABS32` in `.debug_*` and nowhere else — not allocated, so not a
//!   PIE's problem — and the 64-bit absolute relocations only in
//!   `.data.rel.ro`, which is the section a PIE turns into `R_*_RELATIVE`.
//!   Rust's musl targets set `static_position_independent_executables` and the
//!   object files agree, so `nested` passes no `RUSTFLAGS`.
//!
//! * **A dependency tree that cannot be resolved degrades; one that cannot be
//!   compiled does not.** The second half of the same clause, and the two
//!   halves are deliberately not the same answer. A host that cannot *reach*
//!   the runtime's crates — no network and a cold registry, a sandbox whose
//!   vendoring covers the toolchain's lockfile and not the runtime's, a
//!   lockfile this manifest has outgrown — is a host with no archive: empty,
//!   `AVAILABLE == false`, a `cargo:warning` naming which of the three it was,
//!   and a toolchain that still builds and still runs the JavaScript backend. A
//!   host that resolved the tree and then failed to *compile* it has a broken
//!   runtime, not a missing one, and that fails the build.
//!
//!   The probe is `cargo fetch --locked`, run `--offline` first so that the
//!   warm case costs no network and the sandboxed case is answered without one.
//!   It is deliberately a **separate command** from the build: a single `cargo
//!   rustc` cannot tell the two failures apart, and "the archive quietly went
//!   empty because a crate failed to compile" is precisely the silent green
//!   that `cli/tests/ci.rs::the_runtime_archive_is_real` exists to refuse.
//!
//!   **A sandbox is meant to land in the resolvable case, not in the degraded
//!   one.** `flake.nix` vendors *both* lockfiles into the one directory this
//!   nested cargo sees, and runs `the_runtime_archive_is_real` on what comes out,
//!   because a packaging path that quietly drops the native backend ships a
//!   different compiler under the same version. The degradation above is for a
//!   contributor on a plane, not for a release.
//!
//!   There is a third answer beside those two, and it is a **probe** for the
//!   same reason: `ring`, the TLS fallback provider, compiles C and
//!   assembly, so a host with no C compiler cannot build the runtime with `net`
//!   on. That host gets the `net`-off runtime and a `cargo:warning` — a real
//!   archive, a working toolchain, cleartext HTTP, and an `https://` that
//!   refuses at run time naming the feature — rather than a failed build or an
//!   empty archive. `can_compile` is asked *before* the build so that a compile
//!   failure still means what it means.
//!
//! * **The archive says which features it was built with.** `libburi_rt.a.features`
//!   is written beside the archive and beside its digest, holding the feature
//!   names one to a line — `net`, and `net-h3` beneath it on a toolchain built
//!   with `BURI_RUNTIME_NET_H3=1` — and empty when there is no archive at all.
//!   `runtime_native::net()` and `::h3()` read it, and for `net`
//!   `Backend::missing_intrinsics` turns it into a diagnostic naming the effect
//!   rather than a link error naming a symbol. A file rather than a
//!   `cargo:rustc-env` for the reason `digest_beside` already gives: the bytes,
//!   their digest and their feature list are written by one run of this script
//!   into one `OUT_DIR`, so a stale directory cannot pair one build's archive
//!   with another's answer. The list generalised to two entries without the
//!   mechanism changing, which is what it was a list for.
//!
//! * **`net` is on by default and `net-h3` is not.** The two switches are
//!   `BURI_RUNTIME_NET=0`, which takes the networking stack out, and
//!   `BURI_RUNTIME_NET_H3=1`, which puts QUIC in. The asymmetry is the
//!   dependency bar's: `net`'s five crates are what a program that speaks the
//!   network at all needs, while `quinn` is what a program that asked for
//!   HTTP/3 needs, and the concurrency note gated h3 behind configuration until
//!   the crate is trusted. A toolchain without it answers `.Http3` with an
//!   `.Err(Unsupported)` at run time — `cli/runtime/net.rs`'s `serves` — rather
//!   than refusing the program, because refusing would also refuse every server
//!   that was only ever going to speak HTTP/1.1.
//!
//!   What an off-by-default optional dependency still costs is the **lockfile**:
//!   Cargo records `quinn`'s tree in `manifest.lock` whether the feature is on
//!   or not, so the `resolves` probe below fetches 89 crates on a cold registry
//!   where it used to fetch 66. Nothing in the 23 is *compiled* without
//!   `--features net-h3`, and a host that cannot reach them degrades exactly as
//!   the bullet above describes.

#![allow(
    clippy::print_stderr,
    reason = "a build script's standard error *is* its diagnostic channel: \
              cargo prints it when the script fails, and there is no \
              `Session::emit` here to route it through."
)]

use std::path::{Path, PathBuf};
use std::process::Command;

// The toolchain's one hash, a build dependency. The archive written below
// enters a cache key **as its own digest**, through `link_key`'s runtime term,
// and a digest of bytes that cannot change after this script has written them
// has no business being recomputed by every process that later reads them. Ten
// megabytes of SHA-256 is about fifty-five milliseconds, paid once per `buri`
// invocation that reaches a native backend and paid *before* any cache lookup,
// so it lands on the no-op build as squarely as on the cold one.
//
// Shared rather than restated: `hash_bytes` here and `hash_bytes` in the
// toolchain must produce the same string, and the only way to be sure of that
// is for there to be one of them. `buri-hash`'s `sha256.rs` header is the whole
// argument; `runtime_native::the_hash_is_of_the_bytes` is the assertion.
use buri_hash::build::sha256;

fn main() {
    // `runtime/allocator.rs` is this crate's allocator too; its tests run in
    // the runtime's own test binaries, not again in this crate's.
    println!("cargo::rustc-check-cfg=cfg(buri_cli)");
    println!("cargo::rustc-cfg=buri_cli");
    let manifest = PathBuf::from(env("CARGO_MANIFEST_DIR"));
    // The toolchain names itself by the id its linker writes into the header
    // (`src/build/exe_identity.rs`). ld64 always writes an `LC_UUID`; on Linux
    // not every linker writes a build id unless asked, the static-PIE musl
    // release included, and without one every process hashes its own binary.
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "linux") {
        println!("cargo:rustc-link-arg=-Wl,--build-id=sha1");
    }
    runtime_archive(&manifest);
}

/// Writes `bytes` to `path`, **only if what is there differs**.
///
/// [`copy_if_different`]'s rule applied to the files this script produces
/// itself, and it is the same rule for the same reason: Cargo's fingerprints
/// are mtimes, and every file this script writes into `OUT_DIR` is reached from
/// the crate by `include_bytes!` or `include_str!` — which rustc records as a
/// dependency. Rewriting one with the bytes it already holds therefore
/// recompiles the toolchain, and this script reruns for several reasons that
/// change none of them (an edit to a stencil generator, a change to `CC`, a
/// `touch` under `runtime/`).
///
/// A read before every write, which is the cost: these files are the archive's
/// sidecars and the baked sysroot, and the largest of them is a few megabytes
/// against a compile of the whole toolchain.
fn write_if_different(path: &Path, bytes: &[u8]) {
    if std::fs::read(path).is_ok_and(|existing| existing == bytes) {
        return;
    }
    if let Err(e) = std::fs::write(path, bytes) {
        fail(&format!("could not write {}: {e}", path.display()));
    }
}

/// Writes `<out>.sha256` beside a blob this script produced, and answers the
/// digest it wrote.
///
/// A file rather than a `cargo:rustc-env`: the bytes are reached with
/// `include_bytes!(concat!(env!("OUT_DIR"), …))` and the digest is reached with
/// `include_str!` of the same shape, so the two travel together and a stale
/// `OUT_DIR` cannot pair one with the other's digest.
///
/// Sixty-four hex digits and no newline, so that `include_str!` is the digest
/// and not the digest plus whitespace to trim.
///
/// The digest is *returned* as well as written because the runtime's stamp
/// records it ([`stamp_of`]): the archive's own digest is what makes a stamp
/// self-checking, and hashing ten megabytes twice in one run to learn the same
/// number is a cost with nothing to show for it.
fn digest_beside(out: &Path) -> String {
    let bytes = match std::fs::read(out) {
        Ok(b) => b,
        Err(e) => fail(&format!(
            "could not read back {} to hash it: {e}",
            out.display()
        )),
    };
    let digest = sha256::hash_bytes(&bytes);
    write_digest_beside(out, &digest);
    digest
}

/// [`digest_beside`] for a digest already in hand.
fn write_digest_beside(out: &Path, digest: &str) {
    let path = out.with_file_name(format!(
        "{}.sha256",
        out.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    ));
    write_if_different(&path, digest.as_bytes());
}

/// Writes `<out>.features` beside the runtime archive: the Cargo features it
/// was built with, one per line, and empty when there is no archive.
///
/// The toolchain reads it with `include_str!` of the same shape
/// [`digest_beside`]'s output is read with, and for the same reason — one
/// `OUT_DIR`, one run of this script, so the answer cannot be paired with
/// another build's bytes.
///
/// A list rather than a bool because of `net-h3`, and that generalisation has
/// now been spent: the second feature is a second line here and a second
/// `runtime_native::declares` call there, and nothing about the file's shape
/// had to change. Whole lines are what makes it work — `net-h3` contains `net`,
/// so a substring lookup would read an h3-only archive as a networking one.
fn features_beside(out: &Path, features: &[&str]) {
    let path = out.with_file_name(format!(
        "{}.features",
        out.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    ));
    write_if_different(&path, features.join("\n").as_bytes());
}

/// Writes `<out>.libc` beside the runtime archive: the C library the archive
/// was built against, and empty when there is no archive.
///
/// `features_beside` with a different filename, deliberately — the two answer
/// questions of the same shape about the same bytes, and the mechanism that
/// keeps a feature list from drifting away from the archive it describes is the
/// mechanism this needs. One run of this script, one `OUT_DIR`, so a stale
/// directory cannot pair one build's bytes with another build's libc.
///
/// Three values and no more: `musl`, `gnu`, and the empty file. The empty one
/// is not "unknown" — it is "there is no Linux libc question here", which is
/// macOS and every host that wrote an empty archive.
///
/// It is a **separate file from `.features`** rather than a fourth line in it
/// because it is not a feature: `runtime_native::declares` is a whole-line
/// membership test over a set, and a libc is a single-valued field. Folding
/// them together would make `declares("musl")` answerable, which is a question
/// with no meaning.
fn libc_beside(out: &Path, libc: &str) {
    let path = out.with_file_name(format!(
        "{}.libc",
        out.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    ));
    write_if_different(&path, libc.as_bytes());
}

/// The triple the runtime archive is *built for*, and the musl sysroot to bake
/// beside it.
///
/// The header's product-triple bullet is the argument; this is the decision
/// table it describes. Three cases and they are all the same shape — a triple,
/// a directory to bake from or `None`, and the word that goes in the sidecar.
struct Product {
    /// What the nested cargo is given as `--target`.
    target: String,
    /// musl's `self-contained/` directory, when there is one to bake from.
    /// `None` on Darwin, on a gnu host that failed the probe, and on an Alpine
    /// whose `rustc` ships no self-contained musl of its own — in that last
    /// case the archive is still a musl archive, it is just one whose libc the
    /// system already has.
    sysroot: Option<PathBuf>,
    /// What [`libc_beside`] writes.
    libc: &'static str,
}

/// `self-contained/` under a target's libdir, if it holds the `libc.a` that
/// makes it worth having.
///
/// One `rustc` invocation answering two questions, which is why the probe is
/// shaped this way rather than as a `rustup target list --installed` parse:
/// `--print target-libdir` succeeds and prints a plausible path for a target
/// whose `rust-std` was never installed, so the path is not the answer — the
/// `libc.a` inside it is. A directory with one means the standard library is
/// there to compile against *and* the bytes are there to bake.
fn self_contained(rustc: &str, target: &str) -> Option<PathBuf> {
    let out = Command::new(rustc)
        .args(["--print", "target-libdir", "--target", target])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let libdir = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim().to_string());
    let dir = libdir.join("self-contained");
    dir.join("libc.a").is_file().then_some(dir)
}

/// [`Product`] for a host triple.
fn product_target(rustc: &str, host: &str) -> Product {
    // Already musl, which is Alpine and the container images built from it.
    // Nothing to switch: the host triple is the product triple, and the sysroot
    // is baked when this rustc has one so that the answer does not depend on
    // which musl the *user's* machine has either. A distro rustc that links
    // against the system musl has no `self-contained/`, and that is the one
    // case where a musl archive ships without a musl beside it.
    if host.contains("-linux-musl") {
        return Product {
            target: host.to_string(),
            sysroot: self_contained(rustc, host),
            libc: "musl",
        };
    }
    // Not Linux at all: Darwin, and the unsupported hosts that never get here.
    // The host triple is the answer and there is no Linux libc to name.
    if !host.contains("-linux-gnu") {
        return Product {
            target: host.to_string(),
            sysroot: None,
            libc: "",
        };
    }

    // Linux/glibc, the one host where the product is not the host.
    //
    // A substring replacement rather than `<arch>-unknown-linux-musl` built
    // from the architecture, because the two are the same answer on the triples
    // this actually meets and the replacement is right on more of them:
    // `arm-unknown-linux-gnueabihf` becomes `arm-unknown-linux-musleabihf`,
    // which is a real target, where a rebuild from the arch would have dropped
    // the ABI suffix and named one that is not.
    let musl = host.replace("-linux-gnu", "-linux-musl");
    match self_contained(rustc, &musl) {
        Some(dir) => Product {
            target: musl,
            sysroot: Some(dir),
            libc: "musl",
        },
        // The degrade. Not an error, for the reason the C-compiler probe below
        // is not an error: this is the configuration every checkout had before
        // musl, it builds and it links, and what it loses is portability of the
        // *output* rather than the ability to produce output at all.
        None => {
            println!(
                "cargo:warning=the runtime is being built for {host} rather than {musl}, because \
                 {musl}'s standard library is not installed. Executables this toolchain links \
                 will depend on this machine's glibc and will not run on a Linux with an older \
                 one. `rustup target add {musl}` and rebuild to get static-musl executables."
            );
            Product {
                target: host.to_string(),
                sysroot: None,
                libc: "gnu",
            }
        }
    }
}

/// The baked sysroot's members, in the order their digest is taken over them.
///
/// `libc.a` and `libunwind.a` are here because the archive genuinely does not
/// contain them — the header's measurement — and the crt objects because a
/// link needs whichever of them the mode selects: `rcrt1.o` for `-static-pie`,
/// `Scrt1.o` for a dynamic PIE, `crt1.o` for a non-PIE, `crti.o`/`crtn.o`
/// bracketing all three, and `crtbegin*.o`/`crtend*.o` bracketing them inside
/// that. All of them are baked rather than only the static-PIE three so that
/// choosing a link mode stays a decision the linker code can make on its own,
/// without coming back here for bytes.
///
/// **`crtbegin*.o`/`crtend*.o` were left out at first, on the theory that they
/// belong to the compiler's runtime and that clang supplies its own. That is
/// true of a clang linking against the *host's* sysroot and false of the link
/// this file exists to make.** clang finds `crtbeginS.o` by locating a GCC
/// installation relative to `--sysroot`, and the sysroot staged from these
/// bytes has no GCC installation in it, so the link ended at
/// `mold: fatal: cannot open crtbeginS.o: No such file or directory` — measured
/// on Debian trixie, clang 19, `aarch64-unknown-linux-musl`. Nor is
/// `-rtlib=compiler-rt` a way out: Debian ships no
/// `libclang_rt.builtins.a` for a musl triple, so that route ends at the same
/// error one file later. `rustc` links its own musl binaries from exactly these
/// eleven files (`--print link-args` on this image names all of them out of
/// `self-contained/`), which is the strongest evidence available that eleven is
/// the complete set: it is the set the toolchain that produced `libc.a` uses to
/// finish a link against it.
const SYSROOT_FILES: &[&str] = &[
    "libc.a",
    "libunwind.a",
    "rcrt1.o",
    "crt1.o",
    "Scrt1.o",
    "crti.o",
    "crtn.o",
    "crtbegin.o",
    "crtbeginS.o",
    "crtend.o",
    "crtendS.o",
];

/// Copies the musl sysroot into `$OUT_DIR/musl/` for `build::musl` to
/// `include_bytes!`, and writes one digest covering the lot.
///
/// **Every file is written on every path**, empty when `from` is `None`, for
/// the reason the archive is written empty rather than `--cfg`-ed away: the
/// `include_bytes!` is unconditional, so the file has to exist on macOS too,
/// and the emptiness is what `build::musl::BAKED` reads.
///
/// One digest over all eleven rather than eleven digests, because there is one
/// question — "is this the same sysroot" — and it enters one cache key. The
/// name and the length go into the hash ahead of each member's bytes so that
/// the digest distinguishes a renamed member and a shuffled boundary from the
/// concatenation that would otherwise be identical.
///
/// The digest is answered as well as written: it is the one term of the
/// runtime's stamp ([`stamp_of`]) that says which *standard library* the nested
/// build will compile against, and a rustc whose musl `rust-std` changed under
/// a checkout is a rustc that produces a different archive.
fn bake_sysroot(out_dir: &Path, from: Option<&Path>) -> String {
    let dir = out_dir.join("musl");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        fail(&format!("could not create {}: {e}", dir.display()));
    }
    let mut digested = Vec::new();
    for name in SYSROOT_FILES {
        let bytes = match from {
            Some(src) => match std::fs::read(src.join(name)) {
                Ok(b) => b,
                // The probe found `libc.a` in this directory, so a member
                // missing from it now is a sysroot that is not the shape every
                // Rust musl target has had. That is a broken toolchain rather
                // than an absent one, and it fails like one.
                Err(e) => fail(&format!(
                    "{} has a self-contained musl directory but no {name} in it: {e}",
                    src.display()
                )),
            },
            None => Vec::new(),
        };
        digested.extend_from_slice(name.as_bytes());
        digested.push(0);
        digested.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        digested.extend_from_slice(&bytes);
        write_if_different(&dir.join(name), &bytes);
    }
    let digest = sha256::hash_bytes(&digested);
    write_if_different(&dir.join("sysroot.sha256"), digest.as_bytes());
    digest
}

/// Whether `cc` will accept `--target=<triple>`, which is to say whether it is
/// clang.
///
/// Asked by compiling nothing: `-E -x c -` with a closed stdin preprocesses an
/// empty translation unit, so the exit status is about the *flag* and not about
/// any source. gcc has no `--target=` and rejects it, which is the whole
/// distinction this needs to draw.
fn accepts_target(cc: &str, triple: &str) -> bool {
    Command::new(cc)
        .args([format!("--target={triple}").as_str(), "-E", "-x", "c", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Points `cc-rs` at a C compiler that will produce musl objects, for the one
/// dependency that compiles C.
///
/// `ring` — `rustls`'s fallback crypto provider — builds C and assembly through
/// `cc-rs`, and `cc-rs` cross-compiling to `<arch>-unknown-linux-musl` goes
/// looking for `musl-gcc` and friends by name. On the hosts this actually runs
/// on there is no such binary and there does not need to be: the clang that is
/// already required for `buri`'s own links compiles for any target it was built
/// with, given `--target=`.
///
/// So the target-specific `CC_*`/`CFLAGS_*` variables are set **explicitly**,
/// which is the pair `cc-rs` consults before it starts guessing. Nothing is set
/// when the compiler is not a clang: the fallback is the host compiler
/// unmodified, and its failure mode is undefined symbols at link time with the
/// names of the C functions in them, which is loud and points at the cause.
/// Silently dropping `net` here would be quieter and worse — it would turn a
/// missing clang into a toolchain whose `https://` refuses at run time.
///
/// The `-isystem` is Debian's musl-dev layout, where musl's headers live under
/// `/usr/include/<arch>-linux-musl` rather than where clang would look for
/// them. It is added only when the directory is there, so a host with a
/// complete musl sysroot elsewhere is not told a wrong answer.
///
/// **An ambient `CC_<target>` wins, and nothing here is set on top of it.**
/// That is `cc-rs`'s own contract — a per-target `CC_*` is the most specific
/// thing it consults, so a caller that sets one has already answered the
/// question this function exists to answer — and it is what makes a
/// non-Debian musl sysroot expressible at all. `flake.nix` is the caller that
/// needs it: a nix sandbox has no `/usr/include/<arch>-linux-musl` and no
/// `cc` that would accept `--target=`, so the derivation names a clang and
/// `${musl.dev}/include` itself, and this function overwriting that with its
/// own guess would be the difference between a hermetic musl toolchain and a
/// build that cannot find `stdlib.h`. `CFLAGS_<target>` is left alone in the
/// same breath rather than appended to: the ambient `CC_*` may be a compiler
/// that takes no `--target=` (a `musl-gcc`), and half of somebody else's
/// answer is worse than none of it.
fn musl_cc_env(command: &mut Command, target: &str, cc: &str) {
    if !target.contains("-linux-musl") {
        return;
    }
    let key = target.replace('-', "_");
    // Read rather than passed through: `command` inherits this process's
    // environment, so an ambient pair is already on its way to `cc-rs` and the
    // only thing to decide is whether to overwrite it.
    println!("cargo:rerun-if-env-changed=CC_{key}");
    println!("cargo:rerun-if-env-changed=CFLAGS_{key}");
    if std::env::var_os(format!("CC_{key}")).is_some() {
        return;
    }
    if !accepts_target(cc, target) {
        return;
    }
    let mut cflags = format!("--target={target}");
    let arch = target.split('-').next().unwrap_or_default();
    let headers = format!("/usr/include/{arch}-linux-musl");
    if Path::new(&headers).is_dir() {
        cflags.push_str(" -isystem ");
        cflags.push_str(&headers);
    }
    command.env(format!("CC_{key}"), cc);
    command.env(format!("CFLAGS_{key}"), cflags);
}

/// Builds `std` into the archive from the toolchain's `rust-src`, without its
/// backtrace symbolizer.
///
/// The prebuilt `std` is compiled with the `backtrace` feature. Its default
/// panic hook prints a backtrace when `RUST_BACKTRACE` asks for one, so the
/// hook reaches `gimli`, `addr2line`, `object` and `rustc_demangle`, and no
/// link can drop them: the hook is chosen at run time, so it stays reachable
/// even though `buri_rt_argv_init` replaces it. They were about half of every
/// program's code.
///
/// Built from source with no `std` features, the hook prints the same message
/// and no backtrace, and the symbolizer is gone. `panic_abort` is the panic
/// runtime `panic = "abort"` links. `RUSTC_BOOTSTRAP` lets the pinned stable
/// toolchain take the two `-Z` flags.
///
/// `std`'s panic locations name its sources by absolute path, under this
/// toolchain's sysroot. They are remapped to `/rustc/<commit>/library`, the
/// name the prebuilt `std` uses, so the archive is the same bytes wherever the
/// toolchain is installed.
///
/// On aarch64 Linux, atomics are inline instructions rather than calls to the
/// `__aarch64_*` helpers. From source, `compiler_builtins` defines those
/// helpers weak, so mold takes a C compiler's `libgcc` copies over them, and
/// `libgcc`'s need glibc's `__getauxval`, which a musl link has none of. The
/// prebuilt `std`'s helpers are compiler-rt's, which are strong.
///
/// On Linux, nothing has unwind tables: `panic = "abort"` unwinds nothing, and
/// a program links no unwinder to read them (`cli/runtime/unwind.rs`). They
/// were about a tenth of every program. A toolchain built for Valgrind keeps
/// them, since its tools walk the runtime's frames with them. macOS keeps its
/// compact unwind tables, which crash reports read.
///
/// `None` on a toolchain without `rust-src`, which builds against the prebuilt
/// `std` as before: the programs work and are larger.
struct StdSource {
    flags: std::ffi::OsString,
}

impl StdSource {
    fn find(rustc: &str, target: &str, valgrind: bool) -> Option<Self> {
        let sysroot = tool_version(rustc, &["--print", "sysroot"])?;
        let library = Path::new(sysroot.trim()).join("lib/rustlib/src/rust/library");
        if !library.join("Cargo.lock").is_file() {
            return None;
        }
        let version = tool_version(rustc, &["-vV"])?;
        let commit = version
            .lines()
            .find_map(|line| line.strip_prefix("commit-hash: "))?;
        let mut remap = std::ffi::OsString::from("--remap-path-prefix=");
        remap.push(library.as_os_str());
        remap.push(format!("=/rustc/{commit}/library"));
        if target.starts_with("aarch64-") && target.contains("-linux-") {
            remap.push("\x1f-Ctarget-feature=-outline-atomics");
        }
        if target.contains("-linux-") && !valgrind {
            remap.push("\x1f-Cforce-unwind-tables=no");
        }
        Some(Self { flags: remap })
    }

    /// Adds the flags to a nested `cargo fetch` or `cargo rustc`.
    fn apply(&self, command: &mut Command) {
        command.arg("-Zbuild-std=std,panic_abort");
        command.arg("-Zbuild-std-features=");
        command.env("RUSTC_BOOTSTRAP", "1");
        command.env("CARGO_ENCODED_RUSTFLAGS", &self.flags);
    }
}

/// The three flags that reach `rustc` on the command line rather than through
/// `cli/runtime/manifest.toml`, because Cargo has no profile key for any of
/// them.
///
/// They are all for one property: two builds of the same tree must produce the
/// same archive, because `--check-reproducible` compares linked artifacts byte
/// for byte and the archive is an input to every link.
///
/// * `--remap-path-prefix` keeps the checkout's absolute path out of the
///   panic locations the runtime's own `#[track_caller]` sites bake in. The
///   empty *from* prefix is not a typo and it is not a trick: Cargo runs
///   `rustc` with the package root as its working directory and passes the
///   crate root as the **relative** path `lib.rs`, so there is no absolute
///   prefix left to strip. An empty prefix matches every relative path and
///   nothing else — `Path::strip_prefix("")` fails on an absolute one — so
///   `abort.rs` becomes `./runtime/abort.rs`, which is exactly the string the
///   raw-`rustc` invocation produced, and the sysroot's own already-remapped
///   `/rustc/<hash>/library/...` paths are untouched.
/// * `-C metadata` and an empty `-C extra-filename` pin *our* half of the
///   crate disambiguator and the output file name. Cargo prepends a
///   disambiguator of its own — `-C metadata` is a list rustc hashes whole, so
///   ours does not replace it — and that one is derived from the package's
///   name, version and profile rather than from where the tree is checked out,
///   so the archive is still the same bytes at any path. The empty
///   `extra-filename` is what keeps the artifact at a name this script can
///   name: `<target-dir>/<triple>/release/deps/libburi_rt.a`, with no hash in
///   it, and with the archive's own member names free of one too.
///
/// **They are passed through `cargo rustc --`, which applies them to the
/// runtime crate alone, and not through `RUSTFLAGS`, which would apply them to
/// every crate in the tree.** That distinction was free while the tree was one
/// crate and is not free now: an empty `-C extra-filename` is a *collision* the
/// moment two versions of one crate appear, and two do — the runtime's lockfile
/// carries `getrandom` at 0.2 and 0.3 — so both would compile to
/// `deps/libgetrandom.rlib`.
const RUNTIME_RUSTC_ARGS: &[&str] = &[
    "--remap-path-prefix==./runtime",
    "-Cmetadata=buri_rt",
    "-Cextra-filename=",
];

/// Copies `from` over `to`, **only if the bytes differ**.
///
/// Cargo's fingerprints are mtimes, so an unconditional copy would rebuild the
/// runtime — now a dependency tree rather than one crate — every time this
/// script reran for an unrelated reason, of which there are several: an edit to
/// `sha256.rs`, an edit to any stencil generator, a change to `CC`.
fn copy_if_different(from: &Path, to: &Path) {
    let bytes = match std::fs::read(from) {
        Ok(b) => b,
        Err(e) => fail(&format!("could not read {}: {e}", from.display())),
    };
    if std::fs::read(to).is_ok_and(|existing| existing == bytes) {
        return;
    }
    if let Err(e) = std::fs::write(to, &bytes) {
        fail(&format!("could not write {}: {e}", to.display()));
    }
}

/// Assembles the runtime's cargo package in `OUT_DIR` from the plain directory
/// of files `cli/runtime/` is, and answers where it put it.
///
/// The header's second bullet is the whole argument for why the package is
/// assembled rather than checked in. Mechanically it is three things: the
/// manifest and the lockfile under the names Cargo insists on, the `.rs` files
/// beside them, and the removal of anything left over from a previous build —
/// a source file deleted from `cli/runtime/` must not go on being compiled out
/// of a stale `OUT_DIR`.
///
/// `fonts/` is the one subdirectory that comes too. `paint.rs` reaches the
/// three bundled faces through `include_bytes!`, which resolves against the
/// assembled package and not against `cli/runtime/` — the same reason
/// `switch.rs`'s `.s` files are copied.
fn assemble(runtime: &Path, out_dir: &Path) -> PathBuf {
    let pkg = out_dir.join("rt-pkg");
    if let Err(e) = std::fs::create_dir_all(&pkg) {
        fail(&format!("could not create {}: {e}", pkg.display()));
    }

    let mut wanted = vec![String::from("Cargo.toml"), String::from("Cargo.lock")];
    copy_if_different(&runtime.join("manifest.toml"), &pkg.join("Cargo.toml"));
    copy_if_different(&runtime.join("manifest.lock"), &pkg.join("Cargo.lock"));
    // The crate under the archive, whose sources are the `.rs` files below
    // (`core.toml`'s header).
    let core = pkg.join("core");
    if let Err(e) = std::fs::create_dir_all(&core) {
        fail(&format!("could not create {}: {e}", core.display()));
    }
    copy_if_different(&runtime.join("core.toml"), &core.join("Cargo.toml"));
    for name in ["paint", "crypto"] {
        let dir = pkg.join(name);
        if let Err(e) = std::fs::create_dir_all(&dir) {
            fail(&format!("could not create {}: {e}", dir.display()));
        }
        copy_if_different(
            &runtime.join(format!("{name}.toml")),
            &dir.join("Cargo.toml"),
        );
    }

    let entries = match std::fs::read_dir(runtime) {
        Ok(e) => e,
        Err(e) => fail(&format!("could not read {}: {e}", runtime.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // `.s` as well as `.rs` since B9: `cli/runtime/switch.rs` reaches its
        // three hand-written blocks through `include_str!`, which resolves
        // against the assembled package rather than against `cli/runtime/`.
        if path.extension().is_some_and(|e| e == "rs" || e == "s") {
            let name = entry.file_name().to_string_lossy().to_string();
            copy_if_different(&path, &pkg.join(&name));
            wanted.push(name);
        }
    }

    copy_tree(&runtime.join("fonts"), &pkg.join("fonts"));

    if let Ok(existing) = std::fs::read_dir(&pkg) {
        for entry in existing.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.path().is_file() && !wanted.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    pkg
}

/// Packs the runtime's sources into one deterministic blob for the toolchain to
/// embed, so `build::runtime_cross` can write them back out and cross-build the
/// archive for a foreign Linux triple.
///
/// The set is exactly what [`assemble`] copies — the manifest and lockfile under
/// Cargo's names, every `.rs` and `.s`, and `fonts/` — because the package the
/// cross build compiles has to be the package the host build compiles, or the
/// cross archive is a different runtime. The one difference from `assemble` is
/// the destination: a directory there, one file here.
///
/// **The format is a length-prefixed concatenation and the order is sorted**,
/// for the reason every other blob this script writes is deterministic:
/// `write_if_different` only skips a rewrite when the bytes match, and a blob
/// whose member order followed `read_dir` would reshuffle between two checkouts
/// and recompile the toolchain for no change. Each member is a relative path
/// (`fonts/DejaVuSans.ttf` keeps its slash), its length, and its bytes; the
/// reader ([`build::runtime_src::unpack`]) recreates the tree from the paths.
///
/// Written on every path, empty when the runtime directory cannot be read, for
/// the reason the sysroot is: the `include_bytes!` on the other side is
/// unconditional.
fn pack_runtime_src(runtime: &Path, out_dir: &Path) {
    let mut members: Vec<(String, Vec<u8>)> = Vec::new();
    if let Ok(manifest) = std::fs::read(runtime.join("manifest.toml")) {
        members.push((String::from("Cargo.toml"), manifest));
    }
    if let Ok(lock) = std::fs::read(runtime.join("manifest.lock")) {
        members.push((String::from("Cargo.lock"), lock));
    }
    if let Ok(core) = std::fs::read(runtime.join("core.toml")) {
        members.push((String::from("core/Cargo.toml"), core));
    }
    for name in ["paint", "crypto"] {
        if let Ok(manifest) = std::fs::read(runtime.join(format!("{name}.toml"))) {
            members.push((format!("{name}/Cargo.toml"), manifest));
        }
    }
    if let Ok(entries) = std::fs::read_dir(runtime) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "rs" || e == "s") {
                if let Ok(bytes) = std::fs::read(&path) {
                    members.push((entry.file_name().to_string_lossy().into_owned(), bytes));
                }
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(runtime.join("fonts")) {
        for entry in entries.flatten() {
            if entry.path().is_file() {
                if let Ok(bytes) = std::fs::read(entry.path()) {
                    members.push((
                        format!("fonts/{}", entry.file_name().to_string_lossy()),
                        bytes,
                    ));
                }
            }
        }
    }
    // Sorted by path, so the blob is a function of the sources and not of the
    // order the filesystem listed them.
    members.sort_by(|a, b| a.0.cmp(&b.0));
    let mut packed: Vec<u8> = Vec::new();
    for (name, bytes) in &members {
        packed.extend_from_slice(&(name.len() as u32).to_le_bytes());
        packed.extend_from_slice(name.as_bytes());
        packed.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        packed.extend_from_slice(bytes);
    }
    write_if_different(&out_dir.join("runtime-src.pack"), &packed);
}

/// Copies one flat directory of files, and removes what is no longer in it.
///
/// [`assemble`]'s loop over `cli/runtime/` for a subdirectory, with the same
/// two properties: `copy_if_different` leaves an unchanged file's mtime alone,
/// so a rerun of this script does not rebuild the runtime, and a file deleted
/// upstream is deleted here rather than going on being compiled.
fn copy_tree(from: &Path, to: &Path) {
    let entries = match std::fs::read_dir(from) {
        Ok(e) => e,
        Err(e) => fail(&format!("could not read {}: {e}", from.display())),
    };
    if let Err(e) = std::fs::create_dir_all(to) {
        fail(&format!("could not create {}: {e}", to.display()));
    }
    let mut wanted: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        copy_if_different(&entry.path(), &to.join(&name));
        wanted.push(name);
    }
    if let Ok(existing) = std::fs::read_dir(to) {
        for entry in existing.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.path().is_file() && !wanted.contains(&name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// A `cargo` for the assembled package, given only the variables [`passed`]
/// names and none of the parent invocation's state.
///
/// **The environment is cleared, then filled from a list.** That makes the
/// stamp exact: a variable the nested build never sees cannot reach the
/// archive, so the stamp hashes what the child is given and nothing else
/// ([`hash_environment`]). A terminal's, a shell's or an agent session's own
/// variables then cost no rebuild without anyone having to list them.
///
/// **No `CARGO_*` variable but `CARGO_HOME` is passed.** A build script runs
/// inside a cargo invocation and inherits its state: `CARGO_ENCODED_RUSTFLAGS`
/// would silently outrank `RUSTFLAGS` (it is the one Cargo reads first),
/// `CARGO_MAKEFLAGS` hands over a jobserver whose tokens this process is
/// holding, and `CARGO_TARGET_DIR` would point the nested build at the
/// workspace's target directory — whose lock the outer cargo owns for as long
/// as this script runs, which is a deadlock rather than a slowdown.
/// `--target-dir` says where instead, and the assembled package is its own
/// workspace root, so there are two independent reasons the nested build cannot
/// reach the outer lock.
///
/// `CARGO_HOME` is the exception, and it is deliberate: it is not build state,
/// it is *where cargo lives*. A sandboxed build — `nix build`'s
/// `buildRustPackage` is the one that matters here — points it at a writable
/// vendored directory precisely because `$HOME` is not writable, so withholding
/// it would turn a hermetic build into a failure. It cannot cause the deadlock
/// above: it names no target directory and carries no jobserver.
///
/// **No `RUSTFLAGS` is passed either.** A contributor's ambient flags would
/// make the archive a different archive on every machine, and the flags this
/// build does need go to the runtime crate alone ([`RUNTIME_RUSTC_ARGS`]).
///
/// **None for the musl build either, and that is a measurement rather than
/// an oversight.** `-static-pie` is the point of the musl product triple, and
/// the obvious worry is that it needs `-Crelocation-model=pic` pinned here —
/// which would sit awkwardly with the rule above, since a flag pinned as a
/// literal is not ambient state and the rule is only about ambient state.
/// `llvm-readelf -r` over the staticlib says it is not needed: the 32-bit
/// absolute relocations are confined to `.debug_*`, which is not allocated, and
/// the 64-bit ones to `.data.rel.ro`, which is where a PIE wants them. Rust's
/// musl targets already set `static_position_independent_executables`, so the
/// default relocation model is the one `-static-pie` requires and there is
/// nothing to pin. If a future target ever disagrees, the flag belongs here as
/// a literal `env` with this paragraph attached — the rule's *reason* is
/// reproducibility, and a flag this file chooses is reproducible.
fn nested(cargo: &str, rustc: &str) -> Command {
    let mut command = Command::new(cargo);
    command.env_clear();
    for (name, value) in std::env::vars_os() {
        if name.to_str().is_some_and(passed) {
            command.env(name, value);
        }
    }
    command.env("RUSTC", rustc);
    command
}

/// Whether the runtime's dependency tree can be reached, and whether reaching
/// it needed the network.
///
/// `Some(true)` means the lockfile resolved with no network at all, which is
/// the warm case and the sandboxed one; `Some(false)` means it took a fetch.
/// `None` is the degradation: the tree is out of reach, and the caller writes
/// an empty archive rather than failing the toolchain's build.
///
/// Offline first, deliberately. `cargo fetch` without `--offline` updates the
/// registry index, which is a network round trip on every cold build script
/// even when every crate is already in `CARGO_HOME` — and the answer it would
/// give is the one `--offline` already gave.
///
/// `--locked` on both, because a lockfile the manifest has outgrown is not a
/// thing to resolve around silently: the archive's contents would stop being a
/// function of the tree. Regenerating it is `BURI_RUNTIME_RELOCK=1`, which
/// passes `locked` false.
///
/// With `std`, the fetch also reaches `std`'s own dependencies, which
/// `-Zbuild-std` resolves from `CARGO_HOME` like any other crate.
fn resolves(
    cargo: &str,
    rustc: &str,
    pkg: &Path,
    target: &str,
    locked: bool,
    std: Option<&StdSource>,
) -> Option<bool> {
    for offline in [true, false] {
        let mut command = nested(cargo, rustc);
        command.arg("fetch");
        if locked {
            command.arg("--locked");
        }
        command.arg("--manifest-path").arg(pkg.join("Cargo.toml"));
        command.args(["--target", target]);
        if let Some(std) = std {
            std.apply(&mut command);
        }
        if offline {
            command.arg("--offline");
        }
        if command.status().is_ok_and(|s| s.success()) {
            return Some(offline);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// The nested build's stamp
// ---------------------------------------------------------------------------

/// The stamp file's first line, and the version of the *question* the rest of
/// it answers.
///
/// Bumped when the meaning of the digest below changes in a way an old stamp
/// would still parse — a term removed, a term's encoding changed. Adding a term
/// needs no bump: a stamp written before it existed hashes differently and is a
/// miss, which is the answer that rebuilds.
const STAMP: &str = "buri-runtime-stamp 2";

/// Why the stamp exists, in one place, because everything below is in service
/// of it.
///
/// Cargo's `rerun-if-changed` decides whether *this script* runs. It does not
/// decide whether the **nested** `cargo rustc` inside it does any work, and
/// that nested build is not free even when it has nothing to do: the flags in
/// [`RUNTIME_RUSTC_ARGS`] reach `rustc` through `cargo rustc --`, and Cargo
/// treats a unit carrying trailing arguments as never fresh — it recompiles the
/// runtime crate, relinks the staticlib, and hands back the same bytes, every
/// time. So a rerun of this script for a reason that has nothing to do with the
/// runtime — an edit to a stencil generator, a change to `CC`, a `git checkout`
/// that moved an mtime under `runtime/` without moving a byte — costs the full
/// nested build.
///
/// The stamp is the answer: a digest of everything the nested build reads,
/// written beside the archive after a build that succeeded, and compared before
/// the next one. Two rules govern what goes into it, and both are about the
/// same failure — a stale archive is a *miscompiled user program*, which is the
/// worst bug this repository can ship:
///
/// * **Anything that could reach the bytes is a term.** The runtime's sources,
///   the assembled package (manifest and lockfile included), the compiler and
///   `cargo` that will run, the C compiler `ring` compiles through, the target
///   triple, the feature set, the baked sysroot's digest, the environment
///   the nested `cargo` is given (it is given no other), its command line, and the bytes of this
///   script and of the hash it shares with the toolchain.
/// * **Anything that cannot be enumerated confidently abandons the stamp.** A
///   directory that will not list, a file that will not read, a `rustc` that
///   will not answer `-vV`: each returns `None` here, and `None` means the
///   nested build runs. A stamp that is missing an input is worse than no stamp
///   at all, so there is no partial one.
///
/// And the stamp is checked against the archive it describes as well as against
/// its inputs, so a stamp that outlived the bytes it was written for — an empty
/// archive left by a degraded build, a truncated `OUT_DIR`, a file removed by
/// hand — is a miss rather than a wrong answer.
///
/// One thing is out of reach and is named rather than left implicit: the
/// **contents of `CARGO_HOME`**, where the runtime's dependencies are unpacked.
/// The lockfile is a term, so which versions those are is covered, and Cargo
/// verifies a registry crate's checksum when it extracts it — but a source
/// directory edited by hand after extraction is invisible here. It was also
/// invisible before: Cargo does not re-verify an extracted crate on a rebuild
/// either, so the nested build that used to run every time would have compiled
/// the edited source just as happily. This changes no exposure; it inherits
/// one.
///
/// What is deliberately *not* a term is `--offline`. Which of the two fetches
/// answered says whether the registry was reachable, not what the compiler
/// produced: the lockfile is a term, and a build that resolves the same
/// lockfile from a warm `CARGO_HOME` and one that resolves it from the network
/// compile the same tree.
#[allow(
    clippy::too_many_arguments,
    reason = "the argument list is the input list, and that is the point: every one of these \
              is something the nested build reads, so a struct to carry them would be a \
              second place to forget one. The compiler counting them is the closest thing \
              to a reminder that the count is the subject."
)]
fn stamp_of(
    manifest: &Path,
    runtime: &Path,
    pkg: &Path,
    target: &str,
    libc: &str,
    sysroot: &str,
    features: &[&str],
    relock: bool,
    cargo: &str,
    rustc: &str,
    cc: &str,
    command: &Command,
    out_dir: &Path,
) -> Option<String> {
    let mut h = sha256::Sha256::new();
    h.text(STAMP);
    // This script's own logic, and the hash it shares with the toolchain. A
    // change to either can change what the nested build is asked to do without
    // changing a single one of the terms below. The hash is a build dependency
    // now, so it is named by what it computes: a changed hash changes this
    // digest.
    h.field(&std::fs::read(manifest.join("build.rs")).ok()?);
    h.text(&sha256::hash_bytes(STAMP.as_bytes()));
    // The sources, twice over: `cli/runtime/` because that is what a
    // contributor edits, and the assembled package because that is what the
    // nested cargo actually compiles. They are not the same set — `assemble`
    // copies the manifests under Cargo's names and takes only `.rs` and `.s` —
    // and hashing both means neither a file this script forgot to copy nor a
    // file left behind in `OUT_DIR` can go unnoticed.
    hash_tree(&mut h, runtime)?;
    hash_tree(&mut h, pkg)?;
    h.text(target);
    h.text(libc);
    h.text(sysroot);
    h.text("features");
    for feature in features {
        h.text(feature);
    }
    h.text(if relock { "relock" } else { "locked" });
    // The toolchain that will do the work. `-vV` rather than `-V` because it
    // carries the commit hash and the host triple as well as the release.
    h.text(&tool_version(rustc, &["-vV"])?);
    h.text(&tool_version(cargo, &["-V"])?);
    // And the C compiler, for `ring`'s C and assembly. `unwrap_or_default` is
    // right here and nowhere else in this function: a `cc` that cannot answer
    // is a `cc` that failed `can_compile`, which took `net` out of the feature
    // list above — so the empty string is not a missing input, it is the input
    // saying there is no C to compile.
    h.text(&tool_version(cc, &["--version"]).unwrap_or_default());
    // The command line, minus the two flags added after this point:
    // `--locked` (which is `relock`, already a term) and `--offline` (which is
    // not about the bytes, see the header).
    //
    // `OUT_DIR` is written as a placeholder, here and in the environment, so
    // that every `OUT_DIR` in every target directory shares one key
    // ([`SharedArchive`]).
    h.field(command.get_program().as_encoded_bytes());
    for arg in command.get_args() {
        h.field(&portable(arg, out_dir));
    }
    h.text("trailing");
    for arg in RUNTIME_RUSTC_ARGS {
        h.text(arg);
    }
    hash_environment(&mut h, command, out_dir);
    Some(h.finish())
}

/// `value` with every occurrence of `out_dir` replaced by `$OUT_DIR`.
fn portable(value: &std::ffi::OsStr, out_dir: &Path) -> Vec<u8> {
    let from = out_dir.as_os_str().as_encoded_bytes();
    let mut portable = Vec::with_capacity(value.len());
    let mut rest = value.as_encoded_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if let Some(after) = rest.strip_prefix(from).filter(|_| !from.is_empty()) {
            portable.extend_from_slice(b"$OUT_DIR");
            rest = after;
        } else {
            portable.push(first);
            rest = tail;
        }
    }
    portable
}

/// The target directory `out_dir` is in: the nearest directory above it
/// holding the `CACHEDIR.TAG` cargo writes when it creates one.
fn target_dir_of(out_dir: &Path) -> Option<&Path> {
    out_dir
        .ancestors()
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())
}

/// Hashes every file under `dir`, name and bytes, in sorted order.
///
/// `None` when anything at all could not be read: a directory that will not
/// list, an entry that will not stat, a file that will not open. The caller
/// turns that into "no stamp", which is a nested build — see [`stamp_of`]'s
/// second rule.
///
/// Names are hashed as well as bytes, and directories are marked, so that
/// moving a file between two directories or renaming it changes the digest.
fn hash_tree(h: &mut sha256::Sha256, dir: &Path) -> Option<()> {
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        paths.push(entry.ok()?.path());
    }
    paths.sort();
    for path in paths {
        h.field(path.file_name()?.as_encoded_bytes());
        if path.is_dir() {
            h.text("dir");
            hash_tree(h, &path)?;
        } else {
            h.text("file");
            h.field(&std::fs::read(&path).ok()?);
        }
    }
    Some(())
}

/// A tool's version banner, or `None` when it could not be asked.
fn tool_version(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status.success().then_some(())?;
    String::from_utf8(out.stdout).ok()
}

/// Hashes the variables the nested `cargo` is given.
///
/// [`nested`] clears the child's environment and passes only what [`passed`]
/// names, so `get_envs` is the whole of what the child sees. Every one of them
/// is hashed except [`UNKEYED`], which reach the build without reaching its
/// output.
fn hash_environment(h: &mut sha256::Sha256, command: &Command, out_dir: &Path) {
    let mut env: Vec<_> = command
        .get_envs()
        .filter_map(|(key, value)| Some((key, value?)))
        .filter(|(key, _)| !key.to_str().is_some_and(|key| UNKEYED.contains(&key)))
        .collect();
    env.sort();
    h.text("env");
    for (key, value) in env {
        h.field(key.as_encoded_bytes());
        h.field(&portable(value, out_dir));
    }
}

/// Whether the nested build is given `name` from this process's environment.
///
/// Everything else is withheld, so every variable here is one the build needs
/// in order to run or one that decides what it produces. All of them but
/// [`UNKEYED`] are in the stamp, and the reason each one is passed is the
/// reason it is a key.
fn passed(name: &str) -> bool {
    KEYED.contains(&name)
        || UNKEYED.contains(&name)
        || c_toolchain(name)
        // nix's `cc` wrapper takes its flags, SDK and hardening from these.
        || name.starts_with("NIX_")
}

/// Passed and hashed, each for a reason of its own.
const KEYED: &[&str] = &[
    // Where cargo finds the linker for the dependencies' build scripts, and
    // where `cc-rs` finds `cc` and `ar` for `ring` when nothing names them.
    "PATH",
    // Where the dependencies are unpacked: `CARGO_HOME`, which defaults to a
    // directory under `HOME`. Their absolute paths are in the archive, in the
    // panic locations rustc bakes into the dependencies.
    "HOME",
    "CARGO_HOME",
    // Which toolchain answers when `cargo` or `rustc` is a rustup proxy.
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    // A program in front of every `rustc` call. It is usually sccache, but
    // whatever it is stands between the sources and the bytes.
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    // Which SDK the macOS compiler and linker use, and the oldest macOS the
    // objects say they run on.
    "SDKROOT",
    "DEVELOPER_DIR",
    "MACOSX_DEPLOYMENT_TARGET",
    // The timestamps the C compiler and the archiver write into objects.
    // `nix develop` sets both.
    "SOURCE_DATE_EPOCH",
    "ZERO_AR_DATE",
];

/// Passed and not hashed, because neither kind can change a byte of the
/// archive.
const UNKEYED: &[&str] = &[
    // Scratch directories. `nix develop` names a fresh one for every shell.
    // Compilers write temporary files there and nothing from it reaches the
    // archive.
    "TMPDIR",
    "TMP",
    "TEMP",
    "TEMPDIR",
    // A nix build's scratch directory and its core count. The first changes
    // with every `nix develop`, and nix's `cc` wrapper fails without it.
    "NIX_BUILD_TOP",
    "NIX_BUILD_CORES",
    // Downloads only. The lockfile pins every dependency and cargo checks
    // each download against its checksum, so how a crate arrived cannot change
    // what it compiles to.
    "http_proxy",
    "HTTP_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// The C compiler and archiver `cc-rs` drives for `ring`, the linker for the
/// dependencies' build scripts, and their flags. Each is passed bare (`CC`),
/// per target (`CC_aarch64_unknown_linux_musl`) and per side (`TARGET_CC`,
/// `HOST_CFLAGS`), the spellings `cc-rs` reads. `flake.nix` sets the
/// per-target pair for the musl build, and [`musl_cc_env`] sets it when
/// nothing else has.
const C_TOOLCHAIN: &[&str] = &[
    "CC",
    "CXX",
    "AR",
    "RANLIB",
    "LD",
    "CFLAGS",
    "CXXFLAGS",
    "CPPFLAGS",
    "LDFLAGS",
    "ARFLAGS",
    "CRATE_CC_NO_DEFAULTS",
];

/// Whether `name` is one of [`C_TOOLCHAIN`] in any of its spellings.
///
/// The per-target suffix is a triple, and triples are lower-case. That is what
/// keeps the loader's `LD_LIBRARY_PATH` and `LD_PRELOAD` out: they start with
/// `LD_` and are not the linker. Cargo points `LD_LIBRARY_PATH` at the outer
/// target directory and its profile for every build script it runs, so passing
/// it made a release build of the toolchain miss the archive a dev build kept.
/// The nested build loads nothing from there.
fn c_toolchain(name: &str) -> bool {
    let base = name
        .strip_prefix("TARGET_")
        .or_else(|| name.strip_prefix("HOST_"))
        .unwrap_or(name);
    let triple = |rest: &str| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.".contains(&b))
    };
    C_TOOLCHAIN.iter().any(|tool| {
        base.strip_prefix(tool)
            .is_some_and(|rest| rest.is_empty() || rest.strip_prefix('_').is_some_and(triple))
    })
}

/// Where the stamp is written: beside the archive, like its digest and its
/// feature list, and for the reason those are there — one run of this script
/// writes the bytes and everything that describes them into one `OUT_DIR`.
fn stamp_path(out: &Path) -> PathBuf {
    out.with_file_name(format!(
        "{}.stamp",
        out.file_name().and_then(|n| n.to_str()).unwrap_or_default()
    ))
}

/// The stamp on disk: the digest of the inputs and the digest of the archive
/// it was written for.
///
/// Anything that does not parse is `None`, which is a miss. A stamp is a cache
/// and never a contract, so a file from another version of this script is a
/// nested build rather than an error.
fn read_stamp(out: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(stamp_path(out)).ok()?;
    let mut lines = text.lines();
    (lines.next()? == STAMP).then_some(())?;
    let inputs = lines.next()?.to_string();
    let archive = lines.next()?.to_string();
    Some((inputs, archive))
}

/// Writes the stamp for a build that has just succeeded.
fn write_stamp(out: &Path, inputs: &str, archive: &str) {
    write_if_different(
        &stamp_path(out),
        format!("{STAMP}\n{inputs}\n{archive}\n").as_bytes(),
    );
}

/// Removes any stamp, for a path that is about to leave an archive the stamp
/// does not describe.
///
/// Belt and braces: [`read_stamp`]'s answer is checked against the archive's
/// own digest before it is believed, so a leftover stamp beside an empty
/// archive is already a miss. Removing it says so at the point the archive
/// changes rather than leaving a file that reads as an answer.
fn clear_stamp(out: &Path) {
    let _ = std::fs::remove_file(stamp_path(out));
}

fn runtime_archive(manifest: &Path) {
    let runtime = manifest.join("runtime");
    let out_dir = PathBuf::from(env("OUT_DIR"));
    let out = out_dir.join("libburi_rt.a");

    // The runtime *sources*, packed into one blob the toolchain embeds, so that
    // `build::runtime_cross` can re-assemble the package and cross-build the
    // archive for a foreign Linux triple at `buri build` time. Written on
    // **every** path — before the host check below — because
    // `build::runtime_src::PACK` `include_bytes!`es it unconditionally, exactly
    // as the sysroot and the archive are written empty on hosts that have
    // neither. It is the same set of sources `assemble` copies, in one file
    // rather than a directory, and it is deterministic so it does not move the
    // toolchain binary's bytes between two builds of it.
    pack_runtime_src(&runtime, &out_dir);

    // Cargo reruns this script when anything under `runtime/` changes, and
    // *only* then: without these lines it reruns on every change to any file in
    // the package, which would put a rustc invocation in front of every edit to
    // the compiler.
    println!("cargo:rerun-if-changed={}", runtime.display());
    for name in [
        "BURI_RUNTIME_CARGO",
        "BURI_RUNTIME_RUSTC",
        "BURI_RUNTIME_NET",
        "BURI_RUNTIME_NET_H3",
        "BURI_RUNTIME_CRYPTO",
        "BURI_RUNTIME_RELOCK",
    ] {
        println!("cargo:rerun-if-env-changed={name}");
    }

    let target = env("TARGET");
    if !supported(&target) {
        // Not an error. The archive is only reachable through the native
        // backends, and a host with no runtime is a host that has no native
        // backend to reach it from.
        // An empty archive rather than a `--cfg`: the emptiness *is* the
        // signal, `runtime_native::AVAILABLE` reads it, and there is no
        // conditional compilation for a `check-cfg` list to have to know about.
        write_empty(&out);
        // No archive is no features, and the file exists on every path because
        // the toolchain `include_str!`s it unconditionally.
        features_beside(&out, &[]);
        // Nor any libc, and for the same unconditional-`include_str!` reason.
        // A host with no native backend has no link to name a libc for.
        libc_beside(&out, "");
        // And an empty sysroot, which `build::musl` `include_bytes!`es just as
        // unconditionally. The emptiness is the signal.
        bake_sysroot(&out_dir, None);
        clear_stamp(&out);
        return;
    }

    // The cargo that is already running this script, unless something names
    // another. `CARGO` is cleared from the *child's* environment, so it is read
    // here while it is still there.
    let cargo = std::env::var("BURI_RUNTIME_CARGO")
        .or_else(|_| std::env::var("CARGO"))
        .unwrap_or_else(|_| "cargo".to_string());
    // Likewise the compiler: `RUSTC` is how Cargo is told which one to use, and
    // the toolchain's own is the right answer, so a nested build that picked a
    // different `rustc` off `PATH` would produce an archive built by a compiler
    // the rest of the binary was not.
    let rustc = std::env::var("BURI_RUNTIME_RUSTC")
        .or_else(|_| std::env::var("RUSTC"))
        .unwrap_or_else(|_| "rustc".to_string());

    // The product triple, which is where `TARGET` stops being the answer. The
    // header's bullet argues it; `product_target` is the table. Everything
    // below — the fetch probe, the `--target` on the build, the path the
    // archive is copied from — reads the product triple, because a build whose
    // fetch and whose compile disagreed about the target would resolve one tree
    // and build another.
    let product = product_target(&rustc, &target);
    let target = product.target;
    // Baked here rather than beside the archive's own write, because the
    // sysroot is a fact about *this rustc* and not about whether the runtime's
    // dependency tree happened to resolve. Every path from here down leaves the
    // same eleven files in `OUT_DIR`.
    let sysroot = bake_sysroot(&out_dir, product.sysroot.as_deref());

    let pkg = assemble(&runtime, &out_dir);
    let target_dir = out_dir.join("rt");
    // `BURI_RUNTIME_NET=0` is the runtime's `net` feature off: no dependency
    // tree, no resolution to fail, and the archive this repository had before
    // the feature existed. It is how the twenty-four-byte figure in
    // `manifest.toml` was measured and what a host with an unreachable registry
    // can fall back to by hand.
    let net = !matches!(std::env::var("BURI_RUNTIME_NET").as_deref(), Ok("0"));
    // And the second way `net` can be off, which is not a choice anybody made.
    //
    // `ring` — `rustls`'s provider on a CPU `graviola` cannot run on —
    // compiles C and assembly with a host C compiler. A machine without one
    // cannot build the runtime with the feature on, and the third clause of the
    // dependency bar says that must **degrade** rather than break: this host
    // gets the same runtime `BURI_RUNTIME_NET=0` produces, cleartext HTTP still
    // works, and `https://` refuses at run time with a message naming the
    // feature. A probe rather than a retry-on-failure, deliberately: retrying a
    // failed compile with the feature off would also mask a genuine bug in the
    // runtime's own TLS code as a silently net-less toolchain, which is the
    // exact silent-green `cli/tests/ci.rs::the_runtime_archive_is_real` exists to
    // refuse. This asks a question whose answer is known before the build.
    println!("cargo:rerun-if-env-changed=CC");
    let cc = std::env::var("CC").unwrap_or_else(|_| String::from("cc"));
    let net = net
        && (can_compile(&cc) || {
            println!(
                "cargo:warning=no C compiler was found ({cc}), so the runtime is built without \
                 its `net` feature: `ring`, the TLS fallback, compiles C and assembly. The \
                 toolchain works and `http://` works; `https://` will refuse at run time naming \
                 the feature. Set CC, or install the platform's compiler, and rebuild."
            );
            false
        });
    // `net-h3` — `quinn`, QUIC, and therefore HTTP/3 — is the **opt-in** half,
    // and the asymmetry with `net` above is the point. `net`'s five crates are
    // what a program that speaks the network at all needs, so they are on
    // unless something says otherwise; `quinn` is what a program that has asked
    // for HTTP/3 needs, and the concurrency note's gate was "behind
    // configuration until the crate is trusted". `manifest.toml`'s feature
    // block argues it; this line is the configuration.
    //
    // `BURI_RUNTIME_NET_H3=1` and nothing else, so that an empty value or a
    // stale `0` reads as off rather than as on.
    let h3 = matches!(std::env::var("BURI_RUNTIME_NET_H3").as_deref(), Ok("1"));
    // And it cannot outlive `net`. `net-h3` implies `net` in the manifest —
    // QUIC carries TLS 1.3 inside the transport and wants the same reactor — so
    // asking for h3 on a host that just lost `net` is a contradiction, and the
    // honest answer is the smaller runtime plus a sentence saying which of the
    // two reasons took it.
    let h3 = h3
        && (net || {
            println!(
                "cargo:warning=`BURI_RUNTIME_NET_H3=1` was asked for and the runtime's `net` \
                 feature is off, so HTTP/3 is off too: `net-h3` implies `net` because QUIC \
                 carries TLS inside the transport. Either BURI_RUNTIME_NET=0 is set or no C \
                 compiler was found."
            );
            false
        });
    // `BURI_RUNTIME_CRYPTO=0` is the runtime's `crypto` feature off: no
    // `getrandom`, no `buri_rt_host_entropy_bytes` in the archive, and a
    // program that reaches `Entropy` refused by name before code generation.
    // On by default for `net`'s reason and unlike `net` in what it costs;
    // `manifest.toml`'s feature block argues both halves.
    //
    // It also carries `ring`, for `core/crypto`'s `seal`, `open` and signature
    // checks, so it needs the C compiler `net` probes for and degrades the same
    // way without one.
    let crypto = !matches!(std::env::var("BURI_RUNTIME_CRYPTO").as_deref(), Ok("0"))
        && (can_compile(&cc) || {
            println!(
                "cargo:warning=no C compiler was found ({cc}), so the runtime is built without \
                 its `crypto` feature: `ring` compiles C and assembly. Programs that reach \
                 `Entropy` or `core/crypto`'s sealing and signatures are refused by name. Set \
                 CC, or install the platform's compiler, and rebuild."
            );
            false
        });
    // The opt-in write-back path. Without `--locked` Cargo resolves and updates
    // the assembled package's `Cargo.lock`; this is what carries the result back
    // to the file a reviewer reads.
    let relock = std::env::var_os("BURI_RUNTIME_RELOCK").is_some();

    // The feature set, decided once and used three times: on the command line
    // below, in the sidecar beside the archive, and in the stamp. One list
    // rather than three because the sidecar's whole job is to say what the
    // archive was built with, and two expressions of that are one of them being
    // wrong.
    //
    // `net` first, then `net-h3`, then `crypto` - the manifest's declaration
    // order, which is also the order a reader would expect. Nothing reads the
    // sidecar positionally (`runtime_native::declares` is a whole-line lookup),
    // so this is legibility rather than contract.
    let mut features: Vec<&str> = Vec::new();
    if net {
        features.push("net");
    }
    if h3 {
        features.push("net-h3");
    }
    if crypto {
        features.push("crypto");
    }
    // `paint` unconditionally, and it is the one feature with no environment
    // variable behind it. The other three can be turned off because each costs
    // something a host might not be able to pay - a dependency tree to fetch, a
    // C compiler for `ring`. The painter is three pure-Rust crates and a font,
    // so the fallback path a host with no `cc` takes keeps it, and
    // `platform/effect/testing`'s `snapshot` works on every toolchain this script can build.
    features.push("paint");
    // `buri`'s own `valgrind` feature, passed down: a toolchain built for
    // Valgrind builds programs its tools can see into.
    if std::env::var_os("CARGO_FEATURE_VALGRIND").is_some() {
        features.push("valgrind");
    }
    // And `rc-counts`, for the counters a measurement toolchain's code adds to.
    if std::env::var_os("CARGO_FEATURE_RC_COUNTS").is_some() {
        features.push("rc-counts");
    }

    // The command line is built **before** the freshness question rather than
    // after it, because it is one of the things the stamp is a digest of: the
    // flags and the environment the nested cargo would be given are as much an
    // input to the archive as the sources are. The two flags still added below
    // are the two the stamp deliberately does not hash - see [`stamp_of`].
    let mut command = nested(&cargo, &rustc);
    // `cargo rustc`, not `cargo build`: the flags after `--` are for the crate
    // being built and not for its dependencies. See `RUNTIME_RUSTC_ARGS`.
    command.arg("rustc").arg("--lib");
    // `--release` is what selects `[profile.release]` in the runtime's
    // manifest: `lto = "thin"`, `panic = "abort"`, `codegen-units = 1`,
    // `debug = 0`. Each is argued where it is written.
    command.arg("--release");
    command.arg("--manifest-path").arg(pkg.join("Cargo.toml"));
    command.args(["--target", &target]);
    command.arg("--target-dir").arg(&target_dir);
    // `--no-default-features` unconditionally, with the set spelled out, rather
    // than adding to the default: there are two features in `default` now, so
    // "the default plus this one" and "the default minus that one" would be two
    // shapes of command line to keep in agreement instead of one.
    command.arg("--no-default-features");
    if !features.is_empty() {
        command.arg("--features").arg(features.join(","));
    }
    // `ring`'s C, told which target it is for. A no-op on Darwin and on a gnu
    // host that stayed gnu, because the product triple is the host triple there
    // and `cc-rs` needs no help finding a compiler for the machine it is on.
    musl_cc_env(&mut command, &target, &cc);
    // `std` from source when the toolchain has it and its dependencies can be
    // fetched. Asked before the stamp, because the flags change the archive;
    // the answer also says whether the runtime's own tree resolved, since the
    // fetch covers both.
    let std = match StdSource::find(&rustc, &target, features.contains(&"valgrind")) {
        Some(std) => match resolves(&cargo, &rustc, &pkg, &target, !relock, Some(&std)) {
            Some(offline) => Some((std, offline)),
            None => {
                println!(
                    "cargo:warning=std's dependencies could not be fetched, so the runtime \
                     archive keeps std's backtrace symbolizer and every program is about \
                     150 KiB larger."
                );
                None
            }
        },
        None => {
            println!(
                "cargo:warning=this toolchain has no rust-src, so the runtime archive keeps \
                 std's backtrace symbolizer and every program is about 150 KiB larger. \
                 `rustup component add rust-src` and rebuild to drop it."
            );
            None
        }
    };
    if let Some((std, _)) = &std {
        std.apply(&mut command);
    }

    // Whether the nested build has anything to do. [`stamp_of`] is the whole
    // argument; these are the two conditions it is checked under, and they are
    // here rather than inside it because both are about *this* `OUT_DIR` rather
    // than about the inputs.
    //
    // The archive's own digest is the second condition and it is not
    // redundant: a stamp says "these inputs produced that archive", so a
    // directory whose archive has since been emptied, truncated or removed is
    // a miss however well the inputs match.
    let stamp = stamp_of(
        manifest,
        &runtime,
        &pkg,
        &target,
        product.libc,
        &sysroot,
        &features,
        relock,
        &cargo,
        &rustc,
        &cc,
        &command,
        &out_dir,
    );
    if let (Some(fresh), Some((inputs, archive))) = (&stamp, read_stamp(&out)) {
        let current = std::fs::read(&out).map(|bytes| sha256::hash_bytes(&bytes));
        if fresh == &inputs && current.is_ok_and(|d| d == archive) {
            // Everything the nested build would have left behind is already
            // here, so what is left is the three sidecars - written through `write_if_different`, so a run that changes
            // nothing moves no mtime and recompiles nothing.
            write_digest_beside(&out, &archive);
            features_beside(&out, &features);
            libc_beside(&out, product.libc);
            return;
        }
    }
    // Another `OUT_DIR` may have built this archive already. Held until the
    // end, so a second script with the same key waits rather than building.
    let shared = stamp
        .as_deref()
        .filter(|_| !relock)
        .and_then(|key| SharedArchive::open(&out_dir, key));
    if let (Some(shared), Some(fresh)) = (&shared, &stamp) {
        if let Some((bytes, digest)) = shared.get() {
            write_if_different(&out, &bytes);
            write_digest_beside(&out, &digest);
            features_beside(&out, &features);
            libc_beside(&out, product.libc);
            write_stamp(&out, fresh, &digest);
            return;
        }
    }

    // Whether there is a dependency tree at all. `net` used to be the whole of
    // this question and `crypto` is why it no longer is: a `net`-off,
    // `crypto`-on runtime still resolves one crate, so taking the shortcut on
    // `net` alone would build `--offline` against a `CARGO_HOME` that may not
    // hold `getrandom` - a hard failure where every other shape of this is a
    // degrade.
    let deps = net || crypto;
    let offline = match (deps, relock, &std) {
        (_, _, Some((_, offline))) => Some(*offline),
        (false, _, None) => Some(true),
        (true, true, None) => Some(false),
        (true, false, None) => match resolves(&cargo, &rustc, &pkg, &target, true, None) {
            Some(offline) => Some(offline),
            None => {
                // The degradation the header's fifth bullet argues for. A
                // `cargo:warning` rather than silence, because the consequence
                // - no native backend - is one a contributor will otherwise
                // meet as a test that skipped.
                println!(
                    "cargo:warning=the runtime's dependency tree could not be resolved, so this \
                     toolchain has no native runtime archive and no native backend. Either the \
                     registry is unreachable and CARGO_HOME holds none of the crates, or \
                     cli/runtime/manifest.lock no longer matches manifest.toml - \
                     `BURI_RUNTIME_RELOCK=1 cargo build -p buri` fixes the second. \
                     `BURI_RUNTIME_NET=0 BURI_RUNTIME_CRYPTO=0` builds the runtime with no \
                     dependency tree at all."
                );
                write_empty(&out);
                features_beside(&out, &[]);
                // An empty archive is not a musl archive, whatever the product
                // triple would have been: there is nothing to link and so
                // nothing to link against.
                libc_beside(&out, "");
                // And no stamp: the archive this `OUT_DIR` now holds is not one
                // any set of inputs produced.
                clear_stamp(&out);
                return;
            }
        },
    };

    if !relock {
        command.arg("--locked");
    }
    if offline == Some(true) {
        command.arg("--offline");
    }
    command.arg("--").args(RUNTIME_RUSTC_ARGS);
    // A `std` built from source with `panic = "abort"` names the unwinder only
    // from code no program runs, so on Linux the runtime answers for it
    // (`cli/runtime/unwind.rs`). The prebuilt `std` unwinds, and needs the
    // real one. `CARGO_ENCODED_RUSTFLAGS` already puts the choice in the stamp.
    if std.is_some() && target.contains("-linux-") {
        command.arg("--cfg=buri_rt_no_unwinder");
    }

    // The runtime crate is rebuilt every time (see [`STAMP`]), so clearing its
    // build directory costs nothing and leaves `built_archive` one candidate.
    let release = target_dir.join(&target).join("release");
    let _ = std::fs::remove_dir_all(release.join("build").join("buri-rt"));
    match command.status() {
        Ok(s) if s.success() => {}
        // A tree that resolved and then failed to compile is a broken runtime
        // rather than a missing one, so this is a failure and not a degrade.
        Ok(s) => fail(&format!("{cargo} failed to build the runtime ({s})")),
        Err(e) => fail(&format!("could not run {cargo} to build the runtime: {e}")),
    }

    if relock {
        copy_if_different(&pkg.join("Cargo.lock"), &runtime.join("manifest.lock"));
    }

    let built = built_archive(&release);
    let bytes = match std::fs::read(&built) {
        Ok(bytes) => bytes,
        Err(e) => fail(&format!(
            "cargo reported success but {} could not be read: {e}",
            built.display()
        )),
    };
    // Through `write_if_different` for the reason that function gives, and the
    // reason bites hardest here: the archive is the largest thing the crate
    // `include_bytes!`es, so rewriting it with the bytes it already holds
    // recompiles the toolchain. A nested build that ran because the stamp could
    // not be taken - or because something moved that the archive did not depend
    // on - reproduces the same archive from the same tree, and that is the
    // common case rather than the rare one.
    write_if_different(&out, &bytes);
    let digest = sha256::hash_bytes(&bytes);
    write_digest_beside(&out, &digest);
    // What the build asked for and got. The command line above named exactly
    // this list and a tree that resolved and compiled is one whose features are
    // the ones it was given, so the sidecar is that list written down rather
    // than a second decision about it.
    features_beside(&out, &features);
    // And which libc those features were compiled against. Written beside the
    // digest and the feature list, by the one run of the script that wrote the
    // bytes all three describe.
    libc_beside(&out, product.libc);
    // Last of all, and only now: the stamp names the inputs that produced
    // *these* bytes, so it is written after the bytes are on disk and after
    // everything that describes them. A run whose inputs could not all be
    // enumerated leaves no stamp and removes any older one, which is the
    // conservative half of the rule in `stamp_of` - no stamp is a nested build,
    // and a nested build is always correct.
    match &stamp {
        Some(fresh) => write_stamp(&out, fresh, &digest),
        None => clear_stamp(&out),
    }
    if let Some(shared) = &shared {
        shared.put(&bytes, &digest);
    }
}

/// Archives kept by stamp, shared by every `OUT_DIR` in a target directory and
/// by every target directory on the machine.
///
/// Each profile and feature set gets its own `OUT_DIR`, so without this a
/// test build, a dev build, a clippy run and a `backend-llvm` build each pay
/// for a nested build of the same runtime. Every fresh target directory paid
/// once more: a new checkout, a new worktree, a `cargo clean`. That nested
/// build is the critical path of a cold build, about fifty seconds, because
/// the toolchain's own crate can't compile until the archive exists.
///
/// So there are two stores, asked in order:
///
/// * `<target-dir>/buri-runtime/`. The target directory is the nearest one
///   holding the `CACHEDIR.TAG` cargo writes when it creates the directory.
///   Not `.rustc_info.json`, which cargo writes when it *exits*, so the first
///   build in a fresh directory, the one that pays, never found it.
/// * `~/.buri/toolchain-build/runtime/`, for the next target directory. A
///   sandboxed build has no writable home and builds as it always did.
///
/// The stamp serves as the key in both, because it is path-independent: it
/// writes `OUT_DIR` as a placeholder ([`portable`])
/// and hashes only the variables the nested build is given ([`passed`]). The
/// bytes are path-independent too:
/// the nested build remaps the runtime's own paths, its dependencies come from
/// `CARGO_HOME`, and two checkouts of one commit produce one digest.
struct SharedArchive {
    stores: Vec<Store>,
}

impl SharedArchive {
    /// Opens and locks the entry for `key` in every store it can. `None` when
    /// it can't open any, which means building.
    ///
    /// Always in the same order, target directory first, so two scripts with
    /// the same key never hold one lock each.
    fn open(out_dir: &Path, key: &str) -> Option<Self> {
        let target = target_dir_of(out_dir);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let roots = [
            target.map(|dir| dir.join("buri-runtime")),
            home.map(|dir| dir.join(".buri/toolchain-build/runtime")),
        ];
        let stores: Vec<Store> = roots
            .into_iter()
            .flatten()
            .filter_map(|root| Store::open(&root, key))
            .collect();
        (!stores.is_empty()).then_some(SharedArchive { stores })
    }

    /// The first kept archive whose bytes still match their digest, copied
    /// into the stores asked before it.
    fn get(&self) -> Option<(Vec<u8>, String)> {
        let (at, found) = self
            .stores
            .iter()
            .enumerate()
            .find_map(|(at, store)| Some((at, store.get()?)))?;
        for store in self.stores.iter().take(at) {
            store.put(&found.0, &found.1);
        }
        Some(found)
    }

    fn put(&self, bytes: &[u8], digest: &str) {
        for store in &self.stores {
            store.put(bytes, digest);
        }
    }
}

/// One store's entry for a key, and the lock that makes it this script's.
struct Store {
    entry: PathBuf,
    _lock: std::fs::File,
}

impl Store {
    fn open(root: &Path, key: &str) -> Option<Self> {
        std::fs::create_dir_all(root).ok()?;
        prune(root);
        let lock = std::fs::File::create(root.join(format!("{key}.lock"))).ok()?;
        lock.lock().ok()?;
        Some(Store {
            entry: root.join(key),
            _lock: lock,
        })
    }

    /// The kept archive and its digest, when its bytes still match it.
    fn get(&self) -> Option<(Vec<u8>, String)> {
        let digest = std::fs::read_to_string(self.entry.join("sha256")).ok()?;
        let bytes = std::fs::read(self.entry.join("libburi_rt.a")).ok()?;
        (sha256::hash_bytes(&bytes) == digest).then_some(())?;
        // Kept fresh for `prune`.
        let _ = std::fs::write(self.entry.join("used"), b"");
        Some((bytes, digest))
    }

    /// Best effort: a failed write leaves no entry, which is a build next time.
    fn put(&self, bytes: &[u8], digest: &str) {
        let _ = std::fs::create_dir_all(&self.entry);
        let _ = std::fs::write(self.entry.join("libburi_rt.a"), bytes)
            .and_then(|()| std::fs::write(self.entry.join("used"), b""))
            .and_then(|()| std::fs::write(self.entry.join("sha256"), digest));
    }
}

/// Removes entries nothing has used for a week. A runtime edit leaves its old
/// archive behind, and each one is about 16 MB.
fn prune(root: &Path) {
    const WEEK: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten().filter(|e| e.path().is_dir()) {
        let used = std::fs::metadata(entry.path().join("used")).and_then(|m| m.modified());
        if used.is_ok_and(|t| t.elapsed().is_ok_and(|age| age > WEEK)) {
            let _ = std::fs::remove_dir_all(entry.path());
            let _ = std::fs::remove_file(entry.path().with_extension("lock"));
        }
    }
}

/// Whether `cc` exists and can produce an object at all.
///
/// A version probe rather than a `which`: `cc` on a machine with the Xcode
/// command-line tools missing exists, is on `PATH`, and fails with a dialog.
fn can_compile(cc: &str) -> bool {
    Command::new(cc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// macOS and Linux. The runtime is `std` over `cfg(unix)`, and no other host
/// has a native backend to link it into.
fn supported(target: &str) -> bool {
    target.contains("-apple-darwin") || target.contains("-linux-")
}

/// The blob a host with no runtime, no `cc` or no arm64 gets. The emptiness
/// *is* the signal (see both headers above), and it gets a digest too: the
/// digest of no bytes is a perfectly good identity for no bytes, and a missing
/// file would be an `include_str!` that does not compile on exactly the hosts
/// this branch exists to keep building.
fn write_empty(out: &Path) {
    write_if_different(out, &[]);
    digest_beside(out);
}

fn env(name: &str) -> String {
    match std::env::var(name) {
        Ok(v) => v,
        Err(_) => fail(&format!("cargo did not set {name}")),
    }
}

/// Where the nested build left `libburi_rt.a` under `release`.
///
/// Cargo uplifts an artifact only when its name differs from the one it was
/// built under, and an empty `-C extra-filename` makes them the same, so the
/// archive stays where it was built: `deps/` in cargo's old layout, and
/// `build/buri-rt/<hash>/out/` in the one 1.100 makes the default.
/// `cli/src/build/runtime_cross.rs` looks in the same two places.
fn built_archive(release: &Path) -> PathBuf {
    let built = std::fs::read_dir(release.join("build").join("buri-rt"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|unit| unit.path().join("out").join("libburi_rt.a"))
        .find(|archive| archive.is_file());
    built.unwrap_or_else(|| release.join("deps").join("libburi_rt.a"))
}

fn fail(message: &str) -> ! {
    eprintln!("error: {message}");
    std::process::exit(1)
}
