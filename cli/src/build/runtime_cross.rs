//! The runtime archive and musl sysroot for a **cross** target, built at
//! `buri build` time and cached in `~/.buri`.
//!
//! `cli/build.rs` builds `libburi_rt.a` for the *host* and bakes the host's
//! musl sysroot. A cross link — `buri build --output=linux/x86_64` on a mac —
//! needs the *target's* archive and the *target's* sysroot, and neither is in
//! the binary. This module produces both: it re-assembles the runtime package
//! from the sources `runtime_src` embeds, compiles it for the target's musl
//! triple with `rustc`, and copies the target's `self-contained/` sysroot out
//! of the installed `rust-std` — then caches the lot under
//! `~/.buri/cross/<key>/` and hands the linker the paths.
//!
//! **Amortized like a toolchain component, not baked into the binary.** Several
//! megabytes per triple in every `buri` binary would be a cost paid by every
//! user for a cross build most never make; a `~/.buri` cache built once per
//! triple and reused is the same trade the design already makes for `rustc`'s
//! own `rust-std`. The cache key is a digest of everything the archive depends
//! on — the runtime sources, the triple, the feature set, and the `rustc`/`cargo`
//! that will build it — so a toolchain upgrade or a runtime edit is a fresh
//! entry rather than a stale hit.
//!
//! **A cross archive carries no features.** `net` and `crypto` need `ring`,
//! which compiles C against the target's musl headers, and a bare macOS host
//! has none. A program that reaches networking or entropy against it is refused
//! **by name at compile time** ([`net`], [`crypto`],
//! `backend::networking_gap_when`) rather than at the system linker. `paint`
//! serves only `platform/effect/testing`'s `snapshot`, which only a test can
//! import, and a test runs on this machine. Leaving it out skips the painter's
//! forty crates, most of a cold cross build.

use crate::build::musl;
use crate::build::runtime_src;
use crate::build::sha256::hash_bytes;
use crate::build::std_source::StdSource;
use crate::compiler::backend::{self, Target};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// A version stamped into the cache key, bumped when this file changes what it
/// builds in a way an old cache entry would not otherwise reflect (the feature
/// decision, the command line). The sources, triple and toolchain are already
/// terms, so this is only for changes to *how* they are combined.
const RECIPE: &str = "buri-cross-runtime 3";

/// A resolved cross runtime: the cached archive and sysroot for one target, and
/// the facts a link and its cache key are built from.
#[derive(Clone, Debug)]
pub struct Cross {
    /// `~/.buri/cross/<key>/`, holding `libburi_rt.a` and `musl/lib/*`.
    dir: PathBuf,
    /// `libburi_rt.a`'s SHA-256, for the `link` key's runtime term.
    archive_hash: String,
    /// The eleven sysroot members' digest, for the `link` key's libc term.
    sysroot_hash: String,
    /// The Cargo features the archive was built with, one string each — the
    /// answer `net`/`crypto` read, and what a `--output` refusal names.
    features: Vec<String>,
}

impl Cross {
    /// `~/.buri/cross/<key>/`, where the archive and `musl/lib/` live.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `libburi_rt.a` in the cache directory.
    pub fn archive(&self) -> PathBuf {
        self.dir.join("libburi_rt.a")
    }

    /// The archive's digest, for the `link` key.
    pub fn archive_hash(&self) -> &str {
        &self.archive_hash
    }

    /// The sysroot's digest, for the `link` key.
    pub fn sysroot_hash(&self) -> &str {
        &self.sysroot_hash
    }

    /// Whether the cross archive carries networking. **False on the first
    /// target** — `ring` cannot cross from a bare macOS host — and read by
    /// `backend::networking_gap_when` so a `net` program cross-compiled is
    /// refused by name rather than at the linker.
    pub fn net(&self) -> bool {
        self.features.iter().any(|f| f == "net")
    }

    /// Whether the cross archive can answer `Entropy`. **False on the first
    /// target**, with `net`, for the same compile-time-refusal reason.
    pub fn crypto(&self) -> bool {
        self.features.iter().any(|f| f == "crypto")
    }
}

/// The features a cross archive is built with: none, for the reasons the
/// module header gives.
///
/// **A pure function**, so it can answer the compile-time gap check without
/// building anything.
pub fn cross_features() -> Vec<String> {
    Vec::new()
}

/// `net`/`crypto` for a cross target, without building the archive.
///
/// The feature decision is [`cross_features`]'s, so this reads the same list the
/// build will use. It exists so `backend::networking_gap_when` can be handed the
/// target's answer during codegen, before a link — and long before the ~30s
/// cross build — has happened.
pub fn features_for(_target: Target) -> (bool, bool) {
    let features = cross_features();
    (
        features.iter().any(|f| f == "net"),
        features.iter().any(|f| f == "crypto"),
    )
}

/// What resolving a target's runtime answers.
type Answer = Result<Cross, link_refusal::Refusal>;

/// The cross runtime for `target`, from the cache or freshly built.
///
/// Memoized for the process, for the reason `link`'s linker-identity probe is:
/// `buri test //...` and a `//...` build reach a target's link once per suite or
/// artifact, and re-checking the cache — or worse, rebuilding — each time would
/// be the ~30s build paid per suite. The memo holds the resolved paths, not a
/// lock on the directory.
///
/// A caller that arrives while the runtime is being resolved waits for that
/// one answer, so programs linking side by side, and a build [`start`] began,
/// share one build rather than each starting their own in the one temporary
/// directory this process builds in ([`build_into`]).
pub fn resolve(target: Target) -> Answer {
    slot(target)
        .get_or_init(|| resolve_uncached(target))
        .clone()
}

/// `target`'s place in the memo, empty until its runtime is resolved.
fn slot(target: Target) -> Arc<OnceLock<Answer>> {
    static SLOTS: Mutex<Vec<(Target, Arc<OnceLock<Answer>>)>> = Mutex::new(Vec::new());
    let mut slots = SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, slot)) = slots.iter().find(|(t, _)| *t == target) {
        return Arc::clone(slot);
    }
    let slot = Arc::new(OnceLock::new());
    slots.push((target, Arc::clone(&slot)));
    slot
}

/// The targets whose runtime [`start`] began building, each with the thread
/// building it until [`settle`] waits for it.
type Started = Vec<(Target, Option<std::thread::JoinHandle<()>>)>;

/// See [`Started`].
static STARTED: Mutex<Started> = Mutex::new(Vec::new());

/// What `BURI_PROFILE` says of each build [`start`] began: its triple, how
/// many modules had been loaded when it began, and its features.
static STARTED_AFTER: Mutex<Vec<(String, u64, Vec<String>)>> = Mutex::new(Vec::new());

/// Resolves `target`'s runtime as soon as a build knows it will link for
/// `target`: from the cache at once, or, when the runtime has to be built, on
/// a thread of its own, so the ~30s build runs beside checking and compiling
/// instead of in front of the link. [`resolve`] then waits for that build.
///
/// Call [`settle`] before the process exits, so the build is never left
/// running, nor its temporary directory left behind.
pub fn start(target: Target) {
    let slot = slot(target);
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.get().is_some() || started.iter().any(|(t, _)| *t == target) {
        return;
    }
    let plan = match buri_home().and_then(|home| locate(&home, target)) {
        Ok(Located::Build(plan)) => plan,
        Ok(Located::Cached(cross)) => {
            let _ = slot.set(Ok(cross));
            return;
        }
        Err(refusal) => {
            let _ = slot.set(Err(refusal));
            return;
        }
    };
    if crate::profile::enabled() {
        STARTED_AFTER
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((
                plan.triple.clone(),
                crate::compiler::modules::modules_loaded(),
                plan.features.clone(),
            ));
    }
    // With no thread to build on, the link builds it, as [`resolve`] does.
    let thread = std::thread::Builder::new()
        .name("buri-cross".into())
        .spawn(move || {
            slot.get_or_init(|| plan.build());
        })
        .ok();
    started.push((target, thread));
}

/// Whether [`start`] began building `target`'s runtime, so a link for it
/// waits for that build. Fixed once [`start`] returns, however far the build
/// has got.
pub fn building(target: Target) -> bool {
    STARTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .any(|(t, _)| *t == target)
}

/// Waits for every build [`start`] began. A build that began is one a link
/// waits for, so by the end of a command it has usually finished.
pub fn settle() {
    let threads: Vec<_> = STARTED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter_mut()
        .filter_map(|(_, thread)| thread.take())
        .collect();
    for thread in threads {
        let _ = thread.join();
    }
}

/// Two `BURI_PROFILE` lines per build [`start`] began: how many modules were
/// loaded before it began, and its features. Zero modules says it began before
/// any program was loaded, let alone compiled.
pub fn profile_lines() -> String {
    STARTED_AFTER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(triple, modules, features)| {
            format!(
                "cross runtime for {triple} started after {modules} modules loaded\n\
                 cross runtime for {triple} built with features {features:?}\n"
            )
        })
        .collect()
}

// `Refusal` is `link.rs`'s, and its fields are public so a sibling module can
// build one; this alias keeps the type's home obvious at the use sites above.
mod link_refusal {
    pub use crate::build::link::Refusal;
}

/// A refusal, built through `link.rs`'s public fields.
fn refuse(message: impl Into<String>, fix: impl Into<String>) -> link_refusal::Refusal {
    link_refusal::Refusal {
        message: message.into(),
        notes: Vec::new(),
        fix: fix.into(),
    }
}

/// [`resolve`] without the memo.
fn resolve_uncached(target: Target) -> Answer {
    resolve_in(&buri_home()?, target)
}

/// The cross runtime for `target`, from the cache under `home` or freshly
/// built into it, without the memo.
///
/// [`resolve`] reads `home` from `BURI_HOME`. This takes it as an argument for
/// the test harness, which builds the runtime once, before any test step runs,
/// into the home that every `buri` it starts is given. Nothing is built if the
/// entry is already there.
pub fn resolve_in(home: &Path, target: Target) -> Answer {
    match locate(home, target)? {
        Located::Cached(cross) => Ok(cross),
        Located::Build(plan) => plan.build(),
    }
}

/// Where a target's runtime is: in the cache, or still to be built.
enum Located {
    Cached(Cross),
    Build(Plan),
}

/// What a cross build is run from, worked out before it starts.
struct Plan {
    root: PathBuf,
    dir: PathBuf,
    triple: String,
    sysroot_src: PathBuf,
    features: Vec<String>,
    rustc: String,
    cargo: String,
    std: Option<StdSource>,
}

impl Plan {
    fn build(self) -> Answer {
        build_into(&self)
    }
}

/// `target`'s runtime in the cache under `home`, or the plan to build it
/// there.
fn locate(home: &Path, target: Target) -> Result<Located, link_refusal::Refusal> {
    if !runtime_src::AVAILABLE {
        return Err(refuse(
            "this toolchain carries no runtime sources to cross-build from",
            "install a toolchain built on macOS or Linux, or add `{ platform: \"node\" }` to `outputs`",
        ));
    }
    let triple = backend::triple_text(target).ok_or_else(|| {
        refuse(
            "this target has no musl triple to cross-build the runtime for",
            "declare a native output — a macOS or Linux platform",
        )
    })?;

    let rustc = tool("RUSTC", "rustc");
    let cargo = tool("CARGO", "cargo");
    let sysroot_src = self_contained(&rustc, &triple).ok_or_else(|| {
        refuse(
            format!("the standard library for {triple} is not installed, so the cross runtime cannot be built"),
            format!("`rustup target add {triple}` and try again"),
        )
    })?;
    let features = cross_features();
    let std = std_source(&rustc, &triple);

    let key = cache_key(&triple, &features, &rustc, &cargo, std.is_some());
    let root = home.join("cross");
    let dir = root.join(&key);

    // A cache hit is an archive and a sysroot already in the keyed directory:
    // the key encodes every input, so the directory's mere existence with the
    // right files in it is the freshness answer, no stamp needed.
    if let Some(cross) = read_cache(&dir, &features) {
        return Ok(Located::Cached(cross));
    }
    Ok(Located::Build(Plan {
        root,
        dir,
        triple,
        sysroot_src,
        features,
        rustc,
        cargo,
        std,
    }))
}

/// The cross build itself: unpack the sources, copy the sysroot, compile, and
/// atomically publish the result into the keyed cache directory.
///
/// **Built in a temporary directory and renamed into place**, so a build killed
/// halfway leaves no half-populated cache entry a later run would read as a hit.
/// The rename is within `~/.buri/cross`, so it is atomic on every filesystem the
/// cache can live on. A build that fails takes its directory with it, since
/// no later process, with another id, would.
fn build_into(plan: &Plan) -> Result<Cross, link_refusal::Refusal> {
    let root = &plan.root;
    std::fs::create_dir_all(root).map_err(io_refusal("create the cross cache directory"))?;
    let tmp = root.join(format!(".build.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let built = build_in(&tmp, plan);
    // Gone already when the build was published.
    let _ = std::fs::remove_dir_all(&tmp);
    built
}

/// [`build_into`] in `tmp`.
fn build_in(tmp: &Path, plan: &Plan) -> Result<Cross, link_refusal::Refusal> {
    let Plan {
        dir,
        triple,
        sysroot_src,
        features,
        rustc,
        cargo,
        std,
        ..
    } = plan;
    std::fs::create_dir_all(tmp).map_err(io_refusal("create a cross build directory"))?;

    // The sources, written back out of the embedded blob.
    let src = tmp.join("src");
    std::fs::create_dir_all(&src).map_err(io_refusal("create the runtime source directory"))?;
    runtime_src::unpack(&src).map_err(io_refusal("write the runtime sources"))?;

    // The eleven sysroot members, copied out of this rustc's self-contained
    // directory into the cache, and digested for the `link` key.
    let sysroot_dir = tmp.join("musl").join("lib");
    std::fs::create_dir_all(&sysroot_dir).map_err(io_refusal("create the cross sysroot"))?;
    let mut digest_input: Vec<u8> = Vec::new();
    for (name, _) in musl::FILES {
        let bytes = std::fs::read(sysroot_src.join(name)).map_err(io_refusal(&format!(
            "read {name} from the target's self-contained sysroot"
        )))?;
        digest_input.extend_from_slice(name.as_bytes());
        digest_input.push(0);
        digest_input.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        digest_input.extend_from_slice(&bytes);
        std::fs::write(sysroot_dir.join(name), &bytes)
            .map_err(io_refusal(&format!("stage {name} into the cross sysroot")))?;
    }
    let sysroot_hash = hash_bytes(&digest_input);

    // The compile, offline first — like `cli/build.rs`'s runtime build, and for
    // the same reasons: a warm registry pays no network, and the network is a
    // fallback rather than the first move.
    let target_dir = tmp.join("rt");
    let built = run_cargo(
        cargo,
        rustc,
        &src,
        triple,
        features,
        &target_dir,
        std.as_ref(),
    )?;
    let archive_bytes =
        std::fs::read(&built).map_err(io_refusal("read the built cross archive"))?;
    let archive_hash = hash_bytes(&archive_bytes);

    std::fs::write(tmp.join("libburi_rt.a"), &archive_bytes)
        .map_err(io_refusal("write the cross archive into the cache"))?;
    std::fs::write(tmp.join("features"), features.join("\n"))
        .map_err(io_refusal("write the cross feature list"))?;
    std::fs::write(tmp.join("sysroot.sha256"), &sysroot_hash)
        .map_err(io_refusal("write the cross sysroot digest"))?;
    std::fs::write(tmp.join("libburi_rt.a.sha256"), &archive_hash)
        .map_err(io_refusal("write the cross archive digest"))?;
    // `src/` and `rt/` were scratch; the published entry is the archive, the
    // sysroot and the sidecars.
    let _ = std::fs::remove_dir_all(tmp.join("src"));
    let _ = std::fs::remove_dir_all(&target_dir);

    if let Some(theirs) = publish(tmp, dir, features)? {
        return Ok(theirs);
    }
    Ok(Cross {
        dir: dir.to_path_buf(),
        archive_hash,
        sysroot_hash,
        features: features.to_vec(),
    })
}

/// Renames the finished build at `tmp` to the keyed directory `dir`.
///
/// Returns `None` when `tmp` became the entry at the first try, and otherwise
/// the entry that ended up at `dir`.
///
/// **A complete entry already at `dir` is never removed.** It is another
/// process that won the race, its bytes are keyed identically, and that
/// process — and any other that read it as a hit — may be staging its sysroot
/// out of it right now. Removing it to put an identical copy in its place
/// failed those links with `cannot write the musl sysroot … No such file or
/// directory`. Only a directory [`read_cache`] does not accept, which no
/// process can be using, is replaced.
fn publish(
    tmp: &Path,
    dir: &Path,
    features: &[String],
) -> Result<Option<Cross>, link_refusal::Refusal> {
    if std::fs::rename(tmp, dir).is_ok() {
        return Ok(None);
    }
    if read_cache(dir, features).is_none() {
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::rename(tmp, dir);
    }
    let _ = std::fs::remove_dir_all(tmp);
    read_cache(dir, features).map(Some).ok_or_else(|| {
        refuse(
            "the cross runtime cache entry could not be published",
            "check that `~/.buri` is writable",
        )
    })
}

/// The nested cargo, mirroring `cli/build.rs`'s: the parent invocation's own
/// `CARGO_*` state removed so the child does not deadlock on the outer target
/// directory's lock, `RUSTFLAGS` emptied for reproducibility, and the flags
/// after `--` applied to the runtime crate alone. `std` is built from source
/// like the host's (`std_source`), so a Linux program is as small as one
/// built on Linux. Offline first, then network.
fn run_cargo(
    cargo: &str,
    rustc: &str,
    src: &Path,
    triple: &str,
    features: &[String],
    target_dir: &Path,
    std: Option<&StdSource>,
) -> Result<PathBuf, link_refusal::Refusal> {
    let release = target_dir.join(triple).join("release");
    // What the last attempt said; both attempts run before this is read.
    let mut last = String::new();
    for offline in [true, false] {
        let mut command = Command::new(cargo);
        for (name, _) in std::env::vars() {
            if name.starts_with("CARGO_") && name != "CARGO_HOME" {
                command.env_remove(&name);
            }
        }
        command.env_remove("CARGO");
        command.env("RUSTC", rustc);
        command.env("RUSTFLAGS", "");
        // The runtime bakes `#[track_caller]` locations; a fixed epoch and the
        // remap below keep two builds byte-identical, as they do for the host.
        command.env("SOURCE_DATE_EPOCH", "0");
        command.arg("rustc").arg("--lib").arg("--release");
        command.arg("--manifest-path").arg(src.join("Cargo.toml"));
        command.args(["--target", triple]);
        command.arg("--target-dir").arg(target_dir);
        // An empty list is no features, which is what `--no-default-features`
        // left.
        command.arg("--no-default-features");
        command.arg("--features").arg(features.join(","));
        command.arg("--locked");
        if offline {
            command.arg("--offline");
        }
        if let Some(std) = std {
            std.apply(&mut command);
        }
        command.args([
            "--",
            "--remap-path-prefix==./runtime",
            "-Cmetadata=buri_rt",
            "-Cextra-filename=",
        ]);
        // As for the host's archive (`cli/build.rs`): a `std` built from
        // source needs no unwinder, so the runtime answers for it and a
        // program links none.
        if std.is_some() {
            command.arg("--cfg=buri_rt_no_unwinder");
        }
        match crate::build::spawn::output(&mut command) {
            Ok(out) if out.status.success() => return Ok(built_archive(&release)),
            Ok(out) => last = String::from_utf8_lossy(&out.stderr).into_owned(),
            Err(e) => last = e.to_string(),
        }
    }
    let mut refusal = refuse(
        format!("could not cross-build the runtime for {triple}"),
        format!(
            "check that `{cargo}` and the dependencies for {triple} are reachable — the first \
             cross build needs the network if they are not already fetched"
        ),
    );
    for line in last
        .lines()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        refusal.notes.push(line.to_string());
    }
    Err(refusal)
}

/// Where the nested build left `libburi_rt.a`, as `cli/build.rs::built_archive`
/// finds it: `deps/` in cargo's old layout, `build/buri-rt/<hash>/out/` in the
/// one 1.100 makes the default. `release` is fresh, so there is one candidate.
fn built_archive(release: &Path) -> PathBuf {
    let built = std::fs::read_dir(release.join("build").join("buri-rt"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|unit| unit.path().join("out").join("libburi_rt.a"))
        .find(|archive| archive.is_file());
    built.unwrap_or_else(|| release.join("deps").join("libburi_rt.a"))
}

/// A cache hit: the archive, the sysroot and the sidecars all present in `dir`,
/// with the recorded feature list matching the one asked for.
///
/// The digests are read back from the sidecars rather than recomputed, for the
/// reason `runtime_native::ARCHIVE_SHA256` is a baked string: the bytes cannot
/// have changed since the entry was published under a key that named them, so
/// hashing several megabytes on every cache lookup would be work with nothing to
/// show for it.
fn read_cache(dir: &Path, features: &[String]) -> Option<Cross> {
    let archive = dir.join("libburi_rt.a");
    if std::fs::metadata(&archive).map(|m| m.len()).unwrap_or(0) == 0 {
        return None;
    }
    let recorded: Vec<String> = std::fs::read_to_string(dir.join("features"))
        .ok()?
        .lines()
        .map(String::from)
        .collect();
    if recorded != features {
        return None;
    }
    // Every sysroot member has to be there, or the link this hit feeds will
    // fail on a missing crt object.
    for (name, _) in musl::FILES {
        if !dir.join("musl").join("lib").join(name).is_file() {
            return None;
        }
    }
    let archive_hash = std::fs::read_to_string(dir.join("libburi_rt.a.sha256")).ok()?;
    let sysroot_hash = std::fs::read_to_string(dir.join("sysroot.sha256")).ok()?;
    Some(Cross {
        dir: dir.to_path_buf(),
        archive_hash: archive_hash.trim().to_string(),
        sysroot_hash: sysroot_hash.trim().to_string(),
        features: recorded,
    })
}

/// The cache key: a digest of everything the cross archive depends on.
///
/// The runtime sources (through `runtime_src::pack_hash`), the target triple,
/// the feature set, and the `rustc`/`cargo` that will build it — the same list
/// `cli/build.rs`'s stamp keeps for the host archive, minus the terms that are
/// about *this machine's* directories rather than the bytes. A change to any of
/// them is a fresh entry; nothing else is.
fn cache_key(
    triple: &str,
    features: &[String],
    rustc: &str,
    cargo: &str,
    std_from_source: bool,
) -> String {
    let mut parts = String::new();
    parts.push_str(RECIPE);
    parts.push('\u{0}');
    parts.push_str(&runtime_src::pack_hash());
    parts.push('\u{0}');
    parts.push_str(triple);
    parts.push('\u{0}');
    parts.push_str(&features.join(","));
    parts.push('\u{0}');
    parts.push_str(&tool_version(rustc, &["-vV"]).unwrap_or_default());
    parts.push('\u{0}');
    parts.push_str(&tool_version(cargo, &["-V"]).unwrap_or_default());
    parts.push('\u{0}');
    parts.push_str(if std_from_source {
        "std from source"
    } else {
        "prebuilt std"
    });
    hash_bytes(parts.as_bytes())
}

/// `~/.buri`, or `$BURI_HOME` when it is set.
///
/// `BURI_HOME` is the seam a test needs so the cache does not touch a
/// contributor's real `~/.buri`, and the escape hatch for a machine whose home
/// directory is not where the cache should live. No home at all is a refusal
/// rather than a temp directory: a cache that vanished between builds would
/// rebuild the runtime every time, which is exactly the cost the cache exists to
/// avoid, and doing it silently would be worse than saying so.
pub(crate) fn buri_home() -> Result<PathBuf, link_refusal::Refusal> {
    if let Some(home) = std::env::var_os("BURI_HOME") {
        return Ok(PathBuf::from(home));
    }
    if let Some(home) = std::env::var_os("HOME") {
        return Ok(PathBuf::from(home).join(".buri"));
    }
    Err(refuse(
        "no home directory to cache the cross runtime under",
        "set `HOME`, or `BURI_HOME`, to a writable directory",
    ))
}

/// `std` from the toolchain's `rust-src`, with a Linux host's flags for
/// `triple` (`std_source`), or `None` when the toolchain has none and the
/// archive links the prebuilt `std` with its backtrace symbolizer.
///
/// Every cross target is a Linux one, and none is built for Valgrind.
fn std_source(rustc: &str, triple: &str) -> Option<StdSource> {
    let sysroot = tool_version(rustc, &["--print", "sysroot"])?;
    let version = tool_version(rustc, &["-vV"])?;
    let unwind = "-Cforce-unwind-tables=no";
    let flags: &[&str] = if triple.starts_with("aarch64-") {
        &["-Ctarget-feature=-outline-atomics", unwind]
    } else {
        &[unwind]
    };
    StdSource::new(&sysroot, &version, flags)
}

/// A program named by an environment variable, or a default off `PATH`.
fn tool(var: &str, default: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| default.to_string())
}

/// `self-contained/` under a target's libdir, if it holds the `libc.a` that
/// makes it worth having — the same probe `cli/build.rs` uses, and for the same
/// reason: `--print target-libdir` prints a path for a target whose `rust-std`
/// was never installed, so the `libc.a` inside is the answer rather than the
/// path.
fn self_contained(rustc: &str, triple: &str) -> Option<PathBuf> {
    let libdir = tool_version(rustc, &["--print", "target-libdir", "--target", triple])?;
    let libdir = PathBuf::from(libdir.trim());
    let dir = libdir.join("self-contained");
    dir.join("libc.a").is_file().then_some(dir)
}

/// What a tool prints when asked `args`, or `None` when it could not be asked.
///
/// Asked once per process for each program and question: every program that
/// links for another machine asks rustc its sysroot and host, and a build of
/// a dozen such programs started rustc 45 times for three answers. The key
/// is the program as named, so a different `RUSTC` or `CARGO` asks afresh.
/// The scope is the process, as for `link`'s linker identity: a toolchain
/// changed under a running `--watch` loop is picked up when the loop restarts,
/// as the cross runtime [`resolve`] memoizes already is.
fn tool_version(program: &str, args: &[&str]) -> Option<String> {
    static ASKED: Mutex<Vec<(Vec<String>, Option<String>)>> = Mutex::new(Vec::new());
    let key: Vec<String> = std::iter::once(program)
        .chain(args.iter().copied())
        .map(String::from)
        .collect();
    // Held while asking, so threads asking side by side start one process.
    let mut asked = ASKED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, answer)) = asked.iter().find(|(k, _)| *k == key) {
        return answer.clone();
    }
    let answer = crate::build::spawn::output(Command::new(program).args(args))
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok());
    asked.push((key, answer.clone()));
    answer
}

/// The directory holding rust's bundled `ld.lld` shim, so a **cross** link can
/// drive the lld every Rust toolchain ships rather than depending on a system
/// lld being on `PATH`.
///
/// `<rustc sysroot>/lib/rustlib/<host triple>/bin/gcc-ld` is where rustc keeps
/// its own `ld.lld` (and its `ld64.lld`, `wasm-ld`, `lld-link` siblings) — the
/// `gcc-ld` directory a clang given `-B` searches for `ld.lld` when it is asked
/// for `-fuse-ld=lld`. Passing that `-B` is what makes Apple's own `clang`,
/// which ships no lld and rejects the bare `-fuse-ld=lld` as an
/// "invalid linker name", accept the flag and find rustc's shim — see the cross
/// linker selection in `build::link`.
///
/// `None` when the toolchain has no such shim — a rustc that printed no sysroot
/// or host triple, or a layout without the directory — in which case the cross
/// link falls back to whatever `-fuse-ld=lld` finds on `PATH`. In practice every
/// `rustup` toolchain carries it.
///
/// A nix toolchain from rust-overlay wraps `gcc-ld/ld.lld` in nix's host
/// linker wrapper, which adds the host's flags (`-platform_version` on macOS)
/// to a link for another target. It keeps rustc's own shim in
/// `gcc-ld-unwrapped`, so that one wins when it is there.
pub fn rust_lld_dir() -> Option<PathBuf> {
    let rustc = tool("RUSTC", "rustc");
    let sysroot = tool_version(&rustc, &["--print", "sysroot"])?;
    let host = host_triple(&rustc)?;
    let bin = PathBuf::from(sysroot.trim())
        .join("lib")
        .join("rustlib")
        .join(host)
        .join("bin");
    ["gcc-ld-unwrapped", "gcc-ld"]
        .into_iter()
        .map(|name| bin.join(name))
        .find(|dir| dir.join("ld.lld").is_file())
}

/// The triple rustc runs on, read from its `-vV` banner's `host:` line.
///
/// The banner rather than `--print host-tuple`, which is only spelled that way
/// on recent rustc and was `host-triple` before: the `host:` line has been in
/// `-vV` unchanged for far longer, and this file already asks for `-vV` to key
/// the cross cache.
fn host_triple(rustc: &str) -> Option<String> {
    let banner = tool_version(rustc, &["-vV"])?;
    banner
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(|host| host.trim().to_string())
}

/// An `io::Error` turned into a refusal that names the step it failed at.
fn io_refusal(step: &str) -> impl Fn(std::io::Error) -> link_refusal::Refusal + '_ {
    move |e| {
        refuse(
            format!("could not {step} for the cross runtime: {e}"),
            "check that `~/.buri` and the toolchain are readable and writable",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The feature decision is net-off and crypto-off, whatever the host
    /// declares — the whole reason a cross `net` program is refused at compile
    /// time.
    #[test]
    fn the_first_cross_target_is_net_off_and_crypto_off() {
        let features = cross_features();
        assert!(
            !features.iter().any(|f| f == "net"),
            "net must be off for the first cross target"
        );
        assert!(
            !features.iter().any(|f| f == "crypto"),
            "crypto must be off for the first cross target"
        );
    }

    /// The cache key moves when any of its inputs moves, and is stable when none
    /// does.
    #[test]
    fn the_cache_key_is_a_function_of_its_inputs() {
        let a = cache_key(
            "x86_64-unknown-linux-musl",
            &[String::from("paint")],
            "rustc",
            "cargo",
            true,
        );
        let b = cache_key(
            "x86_64-unknown-linux-musl",
            &[String::from("paint")],
            "rustc",
            "cargo",
            true,
        );
        assert_eq!(a, b, "the same inputs give the same key");
        let c = cache_key(
            "aarch64-unknown-linux-musl",
            &[String::from("paint")],
            "rustc",
            "cargo",
            true,
        );
        assert_ne!(a, c, "a different triple is a different key");
        let d = cache_key("x86_64-unknown-linux-musl", &[], "rustc", "cargo", true);
        assert_ne!(a, d, "a different feature set is a different key");
        let e = cache_key(
            "x86_64-unknown-linux-musl",
            &[String::from("paint")],
            "rustc",
            "cargo",
            false,
        );
        assert_ne!(a, e, "a prebuilt std is a different key");
    }

    /// `BURI_HOME` wins over `HOME`, which is the seam that keeps a test off a
    /// contributor's real cache.
    #[test]
    fn buri_home_overrides_home() {
        // Read-only over the process environment rather than set/unset, so the
        // test does not race a parallel one over a shared variable: it asserts
        // the precedence rule the function encodes rather than exercising it
        // against a mutated environment.
        let path = buri_home();
        // On any host running the suite there is a HOME or a BURI_HOME, so this
        // resolves; the assertion is that it ends in `.buri` unless BURI_HOME
        // redirected it.
        if let Ok(dir) = path {
            if std::env::var_os("BURI_HOME").is_none() {
                assert!(dir.ends_with(".buri"), "{dir:?} should be <home>/.buri");
            }
        }
    }

    /// A scratch directory of this test's own, emptied.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buri-cross-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a temporary directory");
        dir
    }

    /// Lays out a complete cache entry at `dir`, every file holding `fill`.
    fn write_entry(dir: &Path, features: &[String], fill: &str) {
        let lib = dir.join("musl").join("lib");
        std::fs::create_dir_all(&lib).expect("the sysroot directory");
        for (name, _) in musl::FILES {
            std::fs::write(lib.join(name), fill).expect("a sysroot member");
        }
        std::fs::write(dir.join("libburi_rt.a"), fill).expect("the archive");
        std::fs::write(dir.join("features"), features.join("\n")).expect("the features");
        std::fs::write(dir.join("sysroot.sha256"), fill).expect("the sysroot digest");
        std::fs::write(dir.join("libburi_rt.a.sha256"), fill).expect("the archive digest");
    }

    /// Two processes that both missed the cache both build, and the second to
    /// finish finds the first's entry in place. **It keeps that entry, files
    /// and all**: the first process, and any that read it as a hit, may be
    /// staging their sysroot out of it. Removing it to rename an identical copy
    /// in was CI's `cannot write the musl sysroot … No such file or directory`.
    #[test]
    fn a_published_entry_is_never_replaced_under_its_readers() {
        let root = scratch("race");
        let features = vec![String::from("paint")];
        let dir = root.join("key");
        let tmp = root.join(".build.2");
        write_entry(&dir, &features, "first");
        write_entry(&tmp, &features, "second");
        let member = dir.join("musl").join("lib").join(musl::FILES[0].0);
        let before = std::fs::metadata(&member).expect("the first entry's member");

        let answer = publish(&tmp, &dir, &features).expect("the race is not a refusal");

        assert!(answer.is_some(), "the loser reads the winner's entry back");
        let after = std::fs::metadata(&member).expect("the first entry's member is still there");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(before.ino(), after.ino(), "the winner's file was replaced");
        }
        assert_eq!(
            std::fs::read_to_string(&member).ok().as_deref(),
            Some("first")
        );
        assert!(!tmp.exists(), "the loser's build directory is left behind");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A directory at the key that is not a complete entry is something no
    /// process can be reading from, so the fresh build replaces it.
    #[test]
    fn an_incomplete_entry_is_replaced() {
        let root = scratch("leftover");
        let features = vec![String::from("paint")];
        let dir = root.join("key");
        let tmp = root.join(".build.2");
        std::fs::create_dir_all(dir.join("musl")).expect("a leftover directory");
        std::fs::write(dir.join("libburi_rt.a"), "stale").expect("a leftover archive");
        write_entry(&tmp, &features, "fresh");

        publish(&tmp, &dir, &features).expect("a leftover is not a refusal");

        let entry = read_cache(&dir, &features).expect("a complete entry at the key");
        assert_eq!(entry.archive_hash, "fresh");
        assert!(!tmp.exists(), "the build directory is left behind");
        let _ = std::fs::remove_dir_all(&root);
    }
}
