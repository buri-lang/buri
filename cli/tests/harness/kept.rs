//! What the scratch root keeps from one run to the next: the runtime archive,
//! every linked executable, by its bytes, and the cross-build homes
//! ([`cross_home`]).
//!
//! macOS checks an executable file the first time it runs. The check takes
//! about 0.2 s, checks run one at a time, and the result is kept for that
//! file. A copy is a new file and is checked again. A harness that links each
//! program to a new path on every run pays for one check per program per run.
//!
//! So a linked program runs from the file that first held its bytes.
//! [`settle`] hashes a fresh executable. If an earlier link, in this run or an
//! earlier one, produced the same bytes, the fresh file is replaced with a
//! symbolic link to that earlier file. The test still compiles and links every
//! time, and it runs exactly the bytes it linked.
//!
//! A symbolic link rather than a hard link, because macOS does not keep its
//! check for a file with more than one name. Such a file is checked again each
//! time it runs after the kernel has let go of it, which under load is a few
//! minutes. A symbolic link leaves the kept file with one name.
//!
//! Two things make the bytes repeat:
//!
//! * **The runtime archive's path is the same in every run.** The macOS
//!   linker writes the path of each archive member it uses into the debug map
//!   of the executable. When the archive's directory was named for the run,
//!   no two runs linked the same bytes. [`runtime_archive`] names it for the
//!   archive's digest instead.
//! * **A program's stylesheet is kept with it.** The runtime reads
//!   `<executable>.css`, so the sheet is part of what the entry holds and part
//!   of its key.
//!
//! [`sweep_store`] takes back entries nothing has used for the sweep's bound.
//! Under a lock, so it never takes an entry while [`settle`] is handing it out.

// Every binary that sweeps compiles this, and only the native ones link.
#![allow(dead_code)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The directory under the scratch root that holds one entry per distinct
/// executable.
pub const PROGRAMS: &str = "native-programs";

/// The runtime archive's directory, named for the archive's digest.
pub fn archive_dir_name() -> String {
    let digest = buri::compiler::backend::runtime_native::archive_hash();
    format!("runtime-archive-{}", digest.get(..16).unwrap_or(&digest))
}

/// The runtime archive, written once and kept at a path every run shares.
///
/// It's 16 MB. Processes and the threads of one race to write it, so each
/// call writes its own copy and renames it into place, which is atomic.
pub fn runtime_archive() -> PathBuf {
    use buri::compiler::backend::runtime_native::{ARCHIVE, ARCHIVE_NAME};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(archive_dir_name());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(ARCHIVE_NAME);
    if !path.exists() {
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let partial = dir.join(format!("{ARCHIVE_NAME}.{}-{n}", std::process::id()));
        std::fs::write(&partial, ARCHIVE).unwrap();
        std::fs::rename(&partial, &path).unwrap();
    }
    path
}

/// Puts [`runtime_archive`] in `dir` under its own name, which is how the
/// product's link line names it when run in `dir`
/// (`build/link.rs::product_link`). A hard link, or a copy where that fails.
pub fn stage_runtime_archive(dir: &Path) {
    use buri::compiler::backend::runtime_native::ARCHIVE_NAME;
    let kept = runtime_archive();
    let staged = dir.join(ARCHIVE_NAME);
    let _ = std::fs::remove_file(&staged);
    if std::fs::hard_link(&kept, &staged).is_err() {
        std::fs::copy(&kept, &staged).unwrap();
    }
}

fn store() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(PROGRAMS)
}

/// The directory under the scratch root that holds the cross-build homes, one
/// per [`cross_home`] key.
pub const CROSS_HOMES: &str = "cross-homes";

/// A `BURI_HOME` kept from one run to the next, and the lock that keeps the
/// sweep off it while the caller holds it.
///
/// `buri build --output=native/linux-x86_64` builds the runtime for the target
/// into `$BURI_HOME/cross/<key>/` the first time, which is a release build of
/// the whole runtime crate, and reuses it after that. Buri's key covers the
/// runtime's sources, the triple, the features and the `rustc` and `cargo`
/// building it. `key` is for what Buri's key leaves out: the code that does the
/// building. So a home is reused only when every input of the build it holds is
/// the same, and the first run after any of them changes builds from cold.
///
/// Swept like [`PROGRAMS`]: an entry nobody has held for the sweep's bound is
/// taken, and one that is held is not.
pub fn cross_home(key: &str) -> (PathBuf, File) {
    held(CROSS_HOMES, key)
}

/// The entry for `key` in the kept `store`, made when missing, and its lock,
/// held shared so that no sweep takes the entry while the caller has it.
fn held(store: &str, key: &str) -> (PathBuf, File) {
    let homes = Path::new(env!("CARGO_TARGET_TMPDIR")).join(store);
    std::fs::create_dir_all(&homes).unwrap();
    let entry = homes.join(key);
    // A sweep can take the entry between two of these steps, so a failed step
    // starts again, a bounded number of times.
    for _ in 0..4 {
        if !entry.is_dir() {
            let fresh = homes.join(format!(".new-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&fresh);
            let built = std::fs::create_dir_all(fresh.join("home"))
                .and_then(|()| std::fs::write(fresh.join("lock"), b""))
                .and_then(|()| std::fs::rename(&fresh, &entry));
            if built.is_err() {
                let _ = std::fs::remove_dir_all(&fresh);
            }
        }
        // An entry without its lock or its home is a partial one (a restored
        // cache can leave just the directory), and nothing can ever complete it,
        // so it is cleared for the next try to build afresh.
        let Ok(lock) = File::options().append(true).open(entry.join("lock")) else {
            let _ = std::fs::remove_dir_all(&entry);
            continue;
        };
        if lock.lock_shared().is_err() {
            continue;
        }
        if !entry.join("home").is_dir() {
            drop(lock);
            let _ = std::fs::remove_dir_all(&entry);
            continue;
        }
        touch(&entry);
        return (entry.join("home"), lock);
    }
    panic!("could not hold a kept entry at {}", entry.display());
}

/// The directory under the scratch root that holds what tests build once for
/// every run with the same inputs, one entry per [`built_once`] key.
pub const BUILDS: &str = "kept-builds";

/// The file `name` that `build` writes, built once per `key` and kept from one
/// run to the next.
///
/// `key` must cover every input of the build: a later call with the same key
/// gets the file an earlier one built, in this run or an earlier one. One
/// process builds at a time, under an exclusive lock in the entry; the others
/// wait for it and then find the file. `build` gets the path to write and
/// panics when it can't, so nothing is kept and the next call builds again.
///
/// A kept file also stays the same file, so macOS checks a kept executable
/// once rather than once per run. Swept like [`PROGRAMS`].
pub fn built_once(key: &str, name: &str, build: impl FnOnce(&Path)) -> PathBuf {
    let (dir, _held) = held(BUILDS, key);
    let path = dir.join(name);
    let lock = File::options()
        .create(true)
        .append(true)
        .open(dir.join(".building"))
        .unwrap_or_else(|e| panic!("could not open the build lock in {}: {e}", dir.display()));
    lock.lock()
        .unwrap_or_else(|e| panic!("could not lock {}: {e}", dir.display()));
    if !path.exists() {
        let partial = dir.join(format!(".{name}.{}", std::process::id()));
        let _ = std::fs::remove_file(&partial);
        build(&partial);
        std::fs::rename(&partial, &path).unwrap_or_else(|e| {
            panic!(
                "could not keep {} as {}: {e}",
                partial.display(),
                path.display()
            )
        });
    }
    path
}

/// The code that builds a cross runtime and its sysroot. `include_str!`, so a
/// change to any of it is a new [`cross_home`] key and a build from cold.
const BUILDER: [&str; 4] = [
    include_str!("../../src/build/runtime_cross.rs"),
    include_str!("../../src/build/std_source.rs"),
    include_str!("../../src/build/runtime_src.rs"),
    include_str!("../../src/build/musl.rs"),
];

/// The [`cross_home`] for the code in [`BUILDER`] and the runtime's sources,
/// held until the process exits.
///
/// The sources are in the key so that a home holds one runtime: a test that
/// takes the runtime it finds there gets the one this `buri` links against,
/// not one left by an older runtime.
///
/// Every `buri` that `harness::buri_command` starts gets this as `BURI_HOME`,
/// and so does the one `native::cross` starts. So a run has one cross runtime per runtime version, shared
/// by every test that links for another machine, and no test writes to the
/// developer's own `~/.buri`.
pub fn shared_cross_home() -> &'static Path {
    static HOME: std::sync::OnceLock<(PathBuf, File)> = std::sync::OnceLock::new();
    &HOME
        .get_or_init(|| {
            super::once();
            let builder = BUILDER.concat() + &buri::build::runtime_src::pack_hash();
            let key = buri::build::sha256::hash_bytes(builder.as_bytes());
            cross_home(key.get(..16).unwrap_or(&key))
        })
        .0
}

/// Builds the `linux-x86_64` cross runtime into [`shared_cross_home`] now,
/// unless it is already there.
///
/// **Call it before starting a `buri` that may link for Linux.** The first such
/// link builds the runtime crate in release mode. Under `RUSTC_WRAPPER=sccache`
/// that build runs inside the sccache server, which is not a child of `buri`.
/// The hang cap reads only the child's own process tree, so it sees a `buri`
/// that is asleep and using no processor time, and kills it once that lasts
/// five minutes, which a cold build on a loaded machine can. Measured: under a
/// ten-second cap, `repositories::cli_contract` with an empty `BURI_HOME` was
/// killed in both of its cross builds, each tree having used 0.3 s of
/// processor time.
///
/// So the build happens here, in the test's own process and outside any cap,
/// and every later link finds the runtime in the cache. One process builds at a
/// time, under an exclusive lock beside the home; the others wait for it and
/// then find the entry. A refusal, such as a host without the target's
/// standard library, is left for the `buri` step to report.
///
/// Returns the `linux-x86_64` archive, or `None` when it was refused. The
/// home holds one entry per target, so a test that wants this archive takes
/// it from here rather than from the first entry it finds there: a run that
/// also linked for `linux-arm64` leaves an arm64 archive beside it.
///
/// Only a macOS host builds anything here. A Linux host's corpus cross variant
/// is `macos-x86_64`, which it refuses (`case::platforms_for`).
pub fn warm_cross_runtime() -> Option<&'static Path> {
    static DONE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DONE.get_or_init(|| {
        if !cfg!(target_os = "macos") {
            return None;
        }
        use buri::build::buildfile::{Arch, Platform};
        use buri::compiler::backend::Target;
        let home = shared_cross_home();
        let warm = home.with_file_name("warm");
        let lock = File::options()
            .create(true)
            .append(true)
            .open(&warm)
            .unwrap_or_else(|e| {
                panic!(
                    "could not open the cross-runtime lock {}: {e}",
                    warm.display()
                )
            });
        lock.lock()
            .unwrap_or_else(|e| panic!("could not lock {}: {e}", warm.display()));
        let target = Target {
            platform: Platform::Linux,
            arch: Some(Arch::X86_64),
        };
        buri::build::runtime_cross::resolve_in(home, target)
            .ok()
            .map(|cross| cross.archive())
    })
    .as_deref()
}

/// Makes `binary` run as the kept file with its bytes.
///
/// The first time a program's bytes are seen, they become a new entry in
/// [`PROGRAMS`]. Every time, `binary` is then replaced with a symbolic link to
/// the entry's file. The path does not change, so the directory a program is
/// started in and the files beside it stay where the caller put them.
///
/// Call it straight after the link, before anything runs `binary`. Best
/// effort: when the store cannot be used, `binary` stays the file the linker
/// wrote, which runs just the same. A `binary` that is already a symbolic
/// link, to the store or to the test host (`shared::place_program`), stays.
pub fn settle(binary: &Path) {
    if binary.is_symlink() {
        return;
    }
    let Ok(bytes) = std::fs::read(binary) else {
        return;
    };
    let sheet = std::fs::read(binary.with_extension("css")).ok();
    let mut keyed = bytes.clone();
    if let Some(sheet) = &sheet {
        keyed.extend_from_slice(b"\0stylesheet\0");
        keyed.extend_from_slice(sheet);
    }
    let entry = store().join(buri::build::sha256::hash_bytes(&keyed));
    let kept = entry.join("program");
    // A sweep can take the entry between two of these steps, so a failed step
    // starts again, a bounded number of times.
    for _ in 0..4 {
        if !entry.is_dir() {
            create(&entry, binary, sheet.as_deref());
        }
        let Ok(lock) = File::options().append(true).open(entry.join("lock")) else {
            continue;
        };
        if lock.lock_shared().is_err() {
            continue;
        }
        // Under the shared lock, no sweep is taking the entry. The touch keeps
        // the next sweep from taking it for the sweep's bound.
        match std::fs::read(&kept) {
            Ok(held) if held == bytes => touch(&entry),
            // The same digest over different bytes. Nothing to share.
            Ok(_) => return,
            Err(_) => continue,
        }
        drop(lock);
        let partial = beside(binary);
        let _ = std::fs::remove_file(&partial);
        if std::os::unix::fs::symlink(&kept, &partial).is_ok()
            && std::fs::rename(&partial, binary).is_err()
        {
            let _ = std::fs::remove_file(&partial);
        }
        return;
    }
}

/// Builds an entry beside the store and renames it in, so no process ever
/// sees an entry without its executable, its sheet or its lock. When another
/// process got there first, the rename fails and this copy goes.
fn create(entry: &Path, binary: &Path, sheet: Option<&[u8]>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let fresh = store().join(format!(".new-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fresh);
    let built = std::fs::create_dir_all(&fresh)
        .and_then(|()| std::fs::hard_link(binary, fresh.join("program")))
        .and_then(|()| match sheet {
            Some(sheet) => std::fs::write(fresh.join("program.css"), sheet),
            None => Ok(()),
        })
        .and_then(|()| std::fs::write(fresh.join("lock"), b""))
        .and_then(|()| std::fs::rename(&fresh, entry));
    if built.is_err() {
        let _ = std::fs::remove_dir_all(&fresh);
    }
}

/// A name beside `binary` that no other process is using.
fn beside(binary: &Path) -> PathBuf {
    let name = binary
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    binary.with_file_name(format!(".{name}.{}.kept", std::process::id()))
}

/// Marks an entry as used now. The directory's time is set rather than the
/// executable's, so the executable's file is unchanged.
fn touch(entry: &Path) {
    if let Ok(dir) = File::open(entry) {
        let _ = dir.set_modified(std::time::SystemTime::now());
    }
}

fn older_than(path: &Path, stale: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age > stale)
}

/// Takes every entry in `store` that nothing has used for `stale`.
///
/// An entry is taken under its lock, held exclusively, and its age is read
/// again once the lock is held. [`settle`] touches an entry under the same
/// lock, held shared, so an entry it is handing out is never taken.
pub fn sweep_store(store: &Path, stale: Duration) {
    let Ok(entries) = std::fs::read_dir(store) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !older_than(&path, stale) {
            continue;
        }
        match File::options().append(true).open(path.join("lock")) {
            Ok(lock) => {
                if lock.try_lock().is_ok() && older_than(&path, stale) {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
            // Only an entry that was never finished has no lock.
            Err(_) => {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

#[cfg(test)]
mod kept_tests {
    use super::*;

    /// Two links that produced the same bytes run as one file, and a link that
    /// produced other bytes does not.
    #[test]
    fn the_same_bytes_are_the_same_file() {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("kept-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Unique to this process, so no other run's entry can match.
        let text = format!(
            "kept {} {:?}",
            std::process::id(),
            std::time::SystemTime::now()
        );
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        std::fs::write(&a, &text).unwrap();
        std::fs::write(&b, &text).unwrap();
        std::fs::write(&c, format!("{text} and more")).unwrap();
        settle(&a);
        settle(&b);
        settle(&c);
        let file = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_eq!(file(&a), file(&b));
        assert_ne!(file(&a), file(&c));
        assert_eq!(std::fs::read_to_string(&b).unwrap(), text);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A program's stylesheet is part of what it is: the same executable with
    /// another sheet is another entry, and the sheet is beside the kept file.
    #[test]
    fn the_stylesheet_is_kept_with_the_program() {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("kept-sheet-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let text = format!(
            "sheet {} {:?}",
            std::process::id(),
            std::time::SystemTime::now()
        );
        let (a, b) = (root.join("a/program"), root.join("b/program"));
        for (binary, sheet) in [(&a, "p { color: red }"), (&b, "p { color: blue }")] {
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(binary, &text).unwrap();
            std::fs::write(binary.with_extension("css"), sheet).unwrap();
            settle(binary);
        }
        let file = |p: &Path| std::fs::canonicalize(p).unwrap();
        assert_ne!(file(&a), file(&b));
        assert_eq!(
            std::fs::read_to_string(file(&b).with_extension("css")).unwrap(),
            "p { color: blue }"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A second build with the same key gets the first one's file and builds
    /// nothing; another key builds its own.
    #[test]
    fn a_key_is_built_once() {
        let key = format!(
            "built-once-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let builds = std::cell::Cell::new(0);
        let build = |text: &'static str| {
            let builds = &builds;
            move |path: &Path| {
                builds.set(builds.get() + 1);
                std::fs::write(path, text).unwrap();
            }
        };
        let first = built_once(&key, "file", build("first"));
        let second = built_once(&key, "file", build("second"));
        assert_eq!(builds.get(), 1, "the same key built twice");
        assert_eq!(first, second);
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "first");
        let other = built_once(&format!("{key}-other"), "file", build("other"));
        assert_eq!(builds.get(), 2, "another key reused a build");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
        // `<store>/<key>/home/file`: the entry goes, the store stays
        for path in [&first, &other] {
            let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
        }
    }

    /// The sweep takes an entry nothing has used, and leaves one whose lock is
    /// held.
    #[test]
    fn a_held_entry_is_not_swept() {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("kept-sweep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (held, free) = (root.join("held"), root.join("free"));
        for entry in [&held, &free] {
            std::fs::create_dir_all(entry).unwrap();
            std::fs::write(entry.join("lock"), b"").unwrap();
        }
        let lock = File::options()
            .append(true)
            .open(held.join("lock"))
            .unwrap();
        lock.lock_shared().unwrap();
        sweep_store(&root, Duration::ZERO);
        assert!(held.is_dir(), "an entry being handed out was taken");
        assert!(!free.exists(), "an entry nothing used was kept");
        drop(lock);
        let _ = std::fs::remove_dir_all(&root);
    }
}
