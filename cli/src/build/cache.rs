//! Hermeticity and the incremental cache.
//!
//! The claim this is trying to earn: the same commit, on any machine, produces
//! byte-identical artifacts, and a build after a one-line edit does the
//! minimum work that edit implies. Those are one property, not two — a cache
//! is only safe if the thing it is caching depends on nothing it did not
//! declare.
//!
//! An action key hashes everything that can affect the output:
//!
//! ```text
//! key = H(action_kind, toolchain_identity, build_mode,
//!         platform, arch, rule_identity, H(content of each input file),
//!         key(each input action))
//!
//! `toolchain_identity` names the running executable, not its version: a
//! rebuilt `buri` at the same version is a different compiler, and the id its
//! linker derived from the linked bytes is what stops it from being served the
//! previous build's artifacts.
//! ```
//!
//! Four properties, each ruling out a class of stale-cache bug: content rather
//! than timestamps, repository-relative paths, dependencies entering as keys,
//! and the platform in the key while tags are not — a tag decides whether a
//! build is *allowed*, never what it *produces*.
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the one piece of arithmetic left here is a deadline ten seconds out. It takes \
              neither a length nor an offset from a file the user wrote"
)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::build::buildfile::{self, Platform};
use crate::build::counted::Count;

// ---------------------------------------------------------------------------
// SHA-256
// ---------------------------------------------------------------------------

/// The hash every key here is built from lives in `buri-hash`, and is
/// re-exported so that it is still spelled `build::cache::{Sha256, hash_bytes}`
/// wherever it was.
///
/// It is a crate of its own for one reason: **the build scripts hash with it
/// too**. `cli/build.rs` and `crates/stencil/build.rs` write the blobs the
/// toolchain embeds, and each of them enters a cache key as its own digest, so
/// the digest is taken where the bytes are written rather than in every process
/// that later reads them.
///
/// Nothing about the hash changed, and nothing may: `super::sha256`'s vectors
/// and `runtime_native::the_hash_is_of_the_bytes` between them say that the
/// digest baked at build time is the digest [`hash_bytes`] computes.
pub use super::sha256::{hash_bytes, Sha256};
pub use buri_hash::build::action_key::ActionKey;

// ---------------------------------------------------------------------------
// The toolchain's identity
// ---------------------------------------------------------------------------

/// Which build of `buri` this process is, asked **once**: the id the linker
/// wrote into the executable's header, or the hash of its bytes where it wrote
/// none ([`super::exe_identity`]). `None` when `current_exe` or the read of it
/// fails — nothing a build should die of, and the two callers each fall back
/// their own way.
///
/// One implementation, shared by the cache key and `buri version --verbose`,
/// because computing it two different ways would be a bug waiting to diverge.
pub fn running_exe_identity() -> Option<&'static str> {
    static IDENTITY: OnceLock<Option<String>> = OnceLock::new();
    IDENTITY
        .get_or_init(|| super::exe_identity::of(&std::env::current_exe().ok()?))
        .as_deref()
}

/// The toolchain's identity for a cache key: the running executable's
/// identity, or the version string when the binary can't be read.
///
/// The identity is what tells two builds of one version apart — the version
/// stays `0.3.0` across a rebuild, the linked bytes and the id the linker
/// derives from them do not — so it strictly subsumes the version, and folding
/// it is what keeps a rebuilt `buri` from being served the previous build's
/// entries. The fallback keeps a build that cannot read its own binary from
/// panicking; it degrades to the version-only key the cache used to have,
/// which is a hazard but not a crash.
pub fn toolchain_identity() -> &'static str {
    running_exe_identity().unwrap_or(crate::commands::arguments::VERSION)
}

// ---------------------------------------------------------------------------
// The cache
// ---------------------------------------------------------------------------

/// The kinds of action the build graph has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Running one rule's generators. Keyed on the platform, the rule's
    /// identity, the tool, and the contents of every declared input — which is
    /// the whole of what the modules a generator hands back depend on, because
    /// a tool's `generate` is handed an allocator and nothing else.
    ///
    /// The one action whose program this toolchain did not write. See
    /// [`crate::build::generators`].
    Generate,
    /// Checking one file a rule references against its language's rules — for
    /// JSON, its schema. Keyed on the file and on every schema the check
    /// reads, so editing either re-checks it.
    Check,
    /// Asking a tool to lay out one file. Keyed on the tool and the file.
    Format,
    Compile,
    /// Turning one codegen unit's lowered IR into object bytes. One action per
    /// unit, where a unit is the set of monomorphized functions whose
    /// declaration came from one source module.
    ///
    /// Its key is content-addressed **on the IR**, not on source files, and
    /// that is the decision the whole incremental story rests on. Keying a unit
    /// on the sources of the module it came from is wrong in both directions:
    /// *unsound*, because a monomorphized unit contains instantiations
    /// requested by other modules — `core/list`'s object for a program depends
    /// on which types that program maps over — and *imprecise*, because
    /// reformatting a comment changes a file's bytes and not one instruction of
    /// its IR.
    ///
    /// A native build stores one entry under it per unit, keyed by
    /// `actions::codegen_key`.
    Codegen,
    Link,
    Test,
    /// What building one test suite left behind: the `link` key of its binary
    /// and where its tests are in it, the key of its JavaScript bundle, or the
    /// errors that stopped it. Keyed on the suite's closure before anything is
    /// checked (`actions::test_build_key`), so a suite that failed runs its
    /// binary or bundle again without compiling. Never a verdict: those are
    /// [`Action::Test`]'s.
    Build,
    /// What the lint catalogue found for one target. Keyed on the build graph
    /// and on the bytes of the files the target's analysis read, which is the
    /// whole of what a finding depends on.
    Lint,
    /// Whether `buri gen` would rewrite one package's build file. Keyed on
    /// the build graph and the package's files; the record lists what else
    /// the answer read (`commands::generate`).
    Regenerate,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Action::Generate => "generate",
            Action::Check => "check",
            Action::Format => "format",
            Action::Compile => "compile",
            Action::Codegen => "codegen",
            Action::Link => "link",
            Action::Test => "test",
            Action::Build => "build",
            Action::Lint => "lint",
            Action::Regenerate => "gen",
        }
    }
}

/// What became of an action, for `--explain`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    /// The toolchain did the work.
    Run,
    /// The cache had the answer.
    Cached,
    /// The key was computed and folded into something else. Not a hit and not
    /// a miss: this toolchain caches a binary's whole closure under one `link`
    /// key, so a member's `compile` key exists without a cache entry of its
    /// own. Saying so is better than picking one of the other two and being
    /// wrong in a way a test would then enshrine.
    Keyed,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Run => "run",
            Status::Cached => "cached",
            Status::Keyed => "keyed",
        }
    }
}

/// One line per action, for `--explain`:
///
/// ```text
/// keyed  compile //lib/money js c40e19b7ad22
/// run    link //cmd/web js 3f9a1c2b8d4e
/// cached test //lib/money js 71c0aa38f5b1
/// cached lint //lib/money - 8b2e77c1904a
/// ```
///
/// The fourth column is the platform, or `-` for an action no platform decides
/// ([`explain_without_platform`]).
///
/// Deliberately boring — fixed fields, single spaces, no timings and no sizes —
/// so it is both greppable and recordable. Only the first twelve characters of
/// the key are printed: enough to compare two runs of one tree, and short
/// enough that nobody is tempted to check a whole key into a golden file, which
/// would break on every rebuild (the key includes the running binary's hash).
pub fn explain(
    on: bool,
    status: Status,
    action: Action,
    label: &str,
    platform: &str,
    key: &ActionKey,
) {
    line(on, status, action, label, platform, key);
}

/// The same line for an action no platform decides.
///
/// `buri lint` asks one question of a target's whole closure whatever that
/// target is built for, so the column reads `-` rather than naming a platform
/// the answer does not depend on. A field kept and left empty rather than a
/// second shape, so one `--explain` parser reads every line.
pub fn explain_without_platform(
    on: bool,
    status: Status,
    action: Action,
    label: &str,
    key: &ActionKey,
) {
    line(on, status, action, label, "-", key);
}

#[expect(
    clippy::print_stdout,
    reason = "this is `--explain`'s own output — the record of what the command did — rather \
              than a diagnostic, which still leaves through Session::emit"
)]
fn line(on: bool, status: Status, action: Action, label: &str, platform: &str, key: &ActionKey) {
    crate::build::counted::explained(status, action);
    if !on {
        return;
    }
    let text = format!(
        "{:<6} {} {label} {platform} {}",
        status.name(),
        action.name(),
        key.short()
    );
    let held = HELD.with(|held| match held.borrow_mut().as_mut() {
        Some(buffer) => {
            buffer.push_str(&text);
            buffer.push('\n');
            true
        }
        None => false,
    });
    if !held {
        println!("{text}");
    }
}

/// An extension no other writer is using: this process's id, and a count so two
/// threads of one `buri test` storing one key never write the same file.
fn temporary_extension() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("tmp{}.{n}", std::process::id())
}

thread_local! {
    static HELD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` with this thread's `--explain` lines kept rather than printed, and
/// hands them back. `buri test` prints them in suite order, whichever thread ran.
pub fn holding_explain<T>(f: impl FnOnce() -> T) -> (T, String) {
    let outer = HELD.with(|held| held.borrow_mut().replace(String::new()));
    let value = f();
    let lines = HELD.with(|held| std::mem::replace(&mut *held.borrow_mut(), outer));
    (value, lines.unwrap_or_default())
}

#[derive(Clone)]
pub struct Cache {
    dir: PathBuf,
}

/// Resolves the build cache directory for `root`: `cache_directory` in
/// `REPO.buri` (expanding a leading `~/` via `HOME` and resolving relative
/// paths from `root`), or `<root>/.buri/cache` when unset.
pub fn dir_for(root: &Path) -> PathBuf {
    let text = std::fs::read_to_string(root.join("REPO.buri")).unwrap_or_default();
    let Some(configured) = buildfile::read_repo_config(&text, crate::diagnostics::FileId(0))
        .value
        .cache_directory
    else {
        return root.join(".buri/cache");
    };
    let path = match configured
        .strip_prefix("~/")
        .and_then(|rest| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)))
    {
        Some(expanded) => expanded,
        None => PathBuf::from(configured),
    };
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

impl Cache {
    pub fn open(root: &Path) -> Cache {
        let dir = dir_for(root);
        reconcile_toolchain(root, &dir);
        Cache { dir }
    }

    pub(crate) fn path(&self, key: &ActionKey) -> PathBuf {
        // Two levels, so a large repository does not put a hundred thousand
        // entries in one directory. An `ActionKey` is a whole SHA-256 by
        // construction, so the split always has both halves.
        let (prefix, rest) = key.split();
        self.dir.join(prefix).join(rest)
    }

    /// Reads without the lock, on purpose, or `None` when the entry is shorter
    /// or longer than it was stored, as a crash, a full disk or a writer still
    /// at work can leave it. The caller then rebuilds it, as for a miss.
    ///
    /// A reader checks the entry against its tag rather than waiting for the
    /// writer. Taking the lock here would make every cache *hit* serialize
    /// behind every cache *write*, which is the opposite of what a cache is
    /// for.
    ///
    /// Read through one open file: the tag off the descriptor rather than the
    /// path, and exactly the length the file has, so a hit walks the path once
    /// and asks for no read past the end.
    pub fn get(&self, key: &ActionKey) -> Option<Vec<u8>> {
        let len = |tag: &[u8], bytes: &[u8]| {
            tag.get(..8) == Some(&(bytes.len() as u64).to_le_bytes()[..])
        };
        self.read_checked(&self.path(key), None, len)
            .map(|(bytes, _)| bytes)
    }

    /// The entry at `path` and its open file, while `intact` says its bytes
    /// match its tag. `opened` is counted once the file is open.
    ///
    /// An entry with no tag is taken as it is, as a filesystem without
    /// extended attributes leaves every entry, unless it's empty. That is
    /// what a crash leaves between making an entry and tagging it
    /// ([`Cache::put_in_place`]).
    ///
    /// An entry found is marked used ([`in_use`]), so no sweep removes it
    /// while this build may still read it.
    fn read_checked(
        &self,
        path: &Path,
        opened: Option<Count>,
        intact: impl Fn(&[u8], &[u8]) -> bool,
    ) -> Option<(Vec<u8>, open::Open)> {
        let file = std::fs::File::open(path).ok()?;
        opened.into_iter().for_each(crate::build::counted::add);
        let tag = tag::get_open(&file);
        let meta = file.metadata().ok()?;
        let file = open::Open::new(file, &meta)?;
        let bytes = file.read()?;
        let intact = match tag {
            Some(tag) => intact(&tag, &bytes),
            None => !bytes.is_empty(),
        };
        (intact && in_use(&self.dir, path, &meta)).then_some((bytes, file))
    }

    /// Whether an entry is stored under `key`, without reading it. One found
    /// is marked used ([`in_use`]).
    pub fn has(&self, key: &ActionKey) -> bool {
        let path = self.path(key);
        std::fs::metadata(&path).is_ok_and(|meta| in_use(&self.dir, &path, &meta))
    }

    /// [`Cache::get`] for an entry [`Cache::put_checked`] stored, checked
    /// against the hash in its tag too, which stays open ([`open`]), so reading the entry again this round, as each program
    /// built together reads the units they share, opens and checks nothing.
    /// Nothing writes into an entry once its bytes match its tag, so the file
    /// opened keeps them.
    pub fn get_checked(&self, key: &ActionKey) -> Option<Vec<u8>> {
        let path = self.path(key);
        if let Some(file) = open::held(&path) {
            return file.read();
        }
        let hash = |tag: &[u8], bytes: &[u8]| tag == tag::of(bytes);
        let (bytes, file) = self.read_checked(&path, Some(Count::EntriesOpened), hash)?;
        open::hold(path, file);
        Some(bytes)
    }

    /// Where an entry is, when there is one, for a reader that would rather
    /// stream it than hold it.
    ///
    /// [`Cache::get`] is the right answer for the entries that are small and
    /// are parsed as a whole — an object file, a lint record. It is the wrong
    /// answer for a linked artifact: a debug test binary for a real repository
    /// is about a hundred megabytes, and `get` allocates all of it in order to
    /// hand it to a comparison that then reads the *other* file into memory
    /// too. `build::link::place_from` takes this path instead and works in
    /// chunks.
    ///
    /// Reading through the returned path inherits `get`'s freedom from the
    /// lock, and for the same reason: entries arrive by `rename`, so a reader
    /// that has opened one holds that whole entry even if a concurrent writer
    /// renames another over the name.
    ///
    /// An entry that no longer has the length it was stored with is not there.
    /// Only the length, so the check is one call beside the `stat`, and an
    /// artifact of a hundred megabytes is not read. One found is marked used
    /// ([`in_use`]).
    pub fn entry(&self, key: &ActionKey) -> Option<PathBuf> {
        let path = self.path(key);
        let meta = std::fs::metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)?;
        match tag::get(&path) {
            Some(tag) if tag.get(..8) != Some(&meta.len().to_le_bytes()[..]) => None,
            _ => in_use(&self.dir, &path, &meta).then_some(path),
        }
    }

    /// Stores an entry, with no lock: any number of processes and threads may
    /// write at once.
    ///
    /// Tagged with its length, so that [`Cache::get`] and [`Cache::entry`]
    /// notice it cut short. Only [`Cache::put_checked`] hashes the bytes too,
    /// for [`Cache::get_checked`], the one reader that asks: a test image of a
    /// hundred megabytes is read only by [`Cache::entry`].
    ///
    /// Written in place, when the entry is new: a rename costs more than the
    /// write, and a build stores one entry per object. The tag goes on before
    /// the bytes ([`Cache::put_in_place`]), so an entry a crash cut short, or
    /// one another writer is still writing, reads as missing.
    ///
    /// An entry that is already there, damaged or another writer's, is written
    /// to a temporary and renamed over it, so a reader that has it open keeps
    /// the bytes it checked. The temporary is named for this process and a
    /// count ([`temporary_extension`]), so two writers never share a file; the
    /// rename is atomic, and two writers of one key write the same bytes
    /// because the key names them, so whichever rename lands last is right.
    pub fn put(&self, key: &ActionKey, data: &[u8]) {
        self.store(key, data, &(data.len() as u64).to_le_bytes());
    }

    /// [`Cache::put`], tagged with a hash of the bytes too, and the entry
    /// stays open for [`Cache::get_checked`], which then reads it back without
    /// opening or checking it.
    pub fn put_checked(&self, key: &ActionKey, data: &[u8]) {
        crate::build::counted::add(Count::EntriesHashed);
        let path = self.path(key);
        if let Some(file) = self.store(key, data, &tag::of(data)) {
            open::hold(
                path,
                open::Open {
                    file,
                    len: data.len(),
                },
            );
        }
    }

    /// [`Cache::put`], tagged with the entry's modification time too, so that
    /// [`Cache::entry_stamped`] notices an edit in place without reading the
    /// bytes. A write into the file moves its modification time; the `rename`
    /// that stores it and a hard link to it do not.
    pub fn put_stamped(&self, key: &ActionKey, data: &[u8]) {
        self.put_tagged(key, data, |file| {
            stamp(data.len() as u64, file.metadata().ok())
        });
    }

    /// Where an entry [`Cache::put_stamped`] stored is, while its length and
    /// modification time are still the stamped ones. An entry with no tag,
    /// which a filesystem without extended attributes leaves, is taken as it
    /// is, as [`Cache::entry`] takes one.
    pub fn entry_stamped(&self, key: &ActionKey) -> Option<PathBuf> {
        let path = self.path(key);
        let meta = std::fs::metadata(&path)
            .ok()
            .filter(std::fs::Metadata::is_file)?;
        match tag::get(&path) {
            Some(tag) if tag != stamp(meta.len(), Some(meta.clone())) => None,
            _ => in_use(&self.dir, &path, &meta).then_some(path),
        }
    }

    /// Stores an entry tagged with `tag`, answering it open for reading.
    fn store(&self, key: &ActionKey, data: &[u8], tag: &[u8]) -> Option<std::fs::File> {
        Self::put_in_place(&self.path(key), data, tag)
            .or_else(|| self.put_tagged(key, data, |_| tag.to_vec()))
    }

    /// Stores an entry at `path`, which must be new, by tagging it with `tag`
    /// and then writing `data` into it, and answers it open for reading.
    ///
    /// `None` when the entry is already there, or the file can't be made,
    /// tagged or written. A filesystem that keeps no tags gets no entry
    /// written in place, since nothing could tell one cut short. A write that
    /// fails leaves the entry shorter than its tag, which reads as missing,
    /// as one a crash cut short does, until [`Cache::store`] renames a whole
    /// one over it.
    fn put_in_place(path: &Path, data: &[u8], tag: &[u8]) -> Option<std::fs::File> {
        use std::io::Write as _;
        let create = || {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
        };
        // The entry's directory is made only when the file finds it missing.
        let mut file = create()
            .or_else(|e| {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(e);
                }
                crate::build::create_parent(path);
                create()
            })
            .ok()?;
        if !tag::set_open(&file, tag) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return None;
        }
        file.write_all(data).ok()?;
        crate::build::counted::add(Count::EntriesStored);
        Some(file)
    }

    /// Stores an entry and answers it open for reading, or `None` when it
    /// couldn't be stored.
    fn put_tagged(
        &self,
        key: &ActionKey,
        data: &[u8],
        tag: impl Fn(&std::fs::File) -> Vec<u8>,
    ) -> Option<std::fs::File> {
        use std::io::Write as _;
        let p = self.path(key);
        let tmp = p.with_extension(temporary_extension());
        // Tagged through the open file rather than by path, so a store walks
        // the path once to make the file and once to rename it.
        let write = || {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(true)
                .open(&tmp)?;
            file.write_all(data)?;
            tag::set_open(&file, &tag(&file));
            Ok::<std::fs::File, std::io::Error>(file)
        };
        // The entry's directory is made only when the write finds it missing.
        let stored = write()
            .or_else(|_| {
                crate::build::create_parent(&p);
                write()
            })
            .and_then(|file| std::fs::rename(&tmp, &p).map(|()| file));
        // The temporary is left only by a failure.
        stored
            .inspect(|_| renamed())
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
            .ok()
    }

    /// [`Cache::put`] for bytes that are already a file: stores the entry by
    /// **moving** `src` into it.
    ///
    /// The artifact this exists for is the linked executable, and a debug test
    /// binary for a real repository is about a hundred megabytes. It used to
    /// reach disk three times per link — the driver's output, the output path,
    /// and a cache entry written from a full read of that output — and two of
    /// those were the same bytes being copied through this process. The
    /// driver's output is now moved here directly, so the artifact is written
    /// once by the linker and copied once to where it runs from.
    ///
    /// **Nothing about the store's integrity moves with it.** The entry is
    /// still a file of its own that arrives whole, by the same
    /// write-then-`rename` this file's [`Cache::put`] uses, so a reader sees
    /// an entry or no entry and never a partial one. The file that gets
    /// *executed* is a separate inode written by `build::link::place_from` —
    /// not a hard link and not a clone of the entry — so an artifact that is
    /// running, being overwritten by the next build, or stripped by hand
    /// cannot reach the bytes the cache is keyed on. That is what makes moving
    /// the file in safe where hard-linking it out would not have been.
    ///
    /// `src` is a file this process owns (`build::link::Staged`), so the move
    /// is a rename within `.buri/` — one directory entry — and cannot take a
    /// file another process is still writing. A rename that fails anyway (a
    /// `.buri` split across two filesystems is the only way it can) falls back
    /// to a copy, which is the write this exists to avoid but is still a
    /// correct answer.
    pub fn put_file(&self, key: &ActionKey, src: &Path) {
        let p = self.path(key);
        let tmp = p.with_extension(temporary_extension());
        // Read before the move: `src` stops being there, and `tmp` is this
        // process's own file.
        let len = std::fs::metadata(src).map_or(0, |meta| meta.len());
        // The entry's directory is made only when the move finds it missing.
        let moved = std::fs::rename(src, &tmp).or_else(|_| {
            crate::build::create_parent(&p);
            std::fs::rename(src, &tmp)
        });
        let staged = moved.is_ok()
            || (std::fs::copy(src, &tmp).is_ok() && {
                let _ = std::fs::remove_file(src);
                true
            });
        if staged {
            tag::set(&tmp, &len.to_le_bytes());
            // The temporary is left only by a failure.
            match std::fs::rename(&tmp, &p) {
                Ok(()) => renamed(),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
            return;
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Counts an entry stored by renaming it into place.
fn renamed() {
    crate::build::counted::add(Count::EntriesStored);
    crate::build::counted::add(Count::EntriesRenamed);
}

/// A length and a modification time, in nanoseconds since the epoch: what
/// [`Cache::put_stamped`] tags an entry with. A file whose time can't be read
/// gets a stamp no file has.
fn stamp(len: u64, meta: Option<std::fs::Metadata>) -> Vec<u8> {
    let nanos = meta
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(u128::MAX, |since| since.as_nanos());
    [&len.to_le_bytes()[..], &nanos.to_le_bytes()[..]].concat()
}

/// The entries this process stored or found intact this round, held open, so
/// reading one again walks no path and checks nothing.
///
/// An entry is written once, by the process that made the file, and never
/// again once its bytes match its tag, so an open one keeps the bytes it was
/// checked to have, even after a later `rename` or a `buri clean` replaces or
/// removes its name. Opening an entry costs more than
/// reading one the size of an object file, and a build of many programs reads
/// each unit they share once per program.
mod open {
    use std::os::unix::fs::FileExt as _;
    use std::path::PathBuf;

    /// An entry and its length.
    pub struct Open {
        pub file: std::fs::File,
        pub len: usize,
    }

    impl Open {
        pub fn new(file: std::fs::File, meta: &std::fs::Metadata) -> Option<Open> {
            let len = usize::try_from(meta.len()).ok()?;
            Some(Open { file, len })
        }

        pub fn read(&self) -> Option<Vec<u8>> {
            let mut bytes = vec![0; self.len];
            self.file.read_exact_at(&mut bytes, 0).ok()?;
            Some(bytes)
        }
    }

    #[derive(Default)]
    struct Held {
        round: u64,
        /// By path bytes, hashed in one call rather than a component at a
        /// time, as `Path`'s hash does.
        files: crate::hash::Map<Vec<u8>, std::sync::Arc<Open>>,
    }

    /// This round's entries: a new round drops the last one's.
    fn table() -> std::sync::MutexGuard<'static, Held> {
        static HELD: std::sync::OnceLock<std::sync::Mutex<Held>> = std::sync::OnceLock::new();
        let mut held = HELD
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let round = crate::build::actions::round();
        if held.round != round {
            *held = Held {
                round,
                files: crate::hash::Map::default(),
            };
        }
        held
    }

    pub fn held(path: &std::path::Path) -> Option<std::sync::Arc<Open>> {
        table()
            .files
            .get(path.as_os_str().as_encoded_bytes())
            .cloned()
    }

    /// Holds `file` open as `path`'s entry, while this process may open a
    /// quarter of the files it is allowed to.
    pub fn hold(path: PathBuf, file: Open) {
        let mut held = table();
        if held.files.len() < most() {
            let path = path.into_os_string().into_encoded_bytes();
            held.files.insert(path, std::sync::Arc::new(file));
        }
    }

    /// A quarter of the open files this process is allowed, at most 4096.
    fn most() -> usize {
        static MOST: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *MOST.get_or_init(|| {
            // A call that fails leaves the limit 0, so nothing is held.
            let mut limit = Limit { soft: 0, hard: 0 };
            // SAFETY: a resource number and a struct of the kernel's layout.
            unsafe { getrlimit(NOFILE, &mut limit) };
            usize::try_from(limit.soft / 4)
                .unwrap_or(usize::MAX)
                .min(4096)
        })
    }

    #[repr(C)]
    struct Limit {
        soft: u64,
        hard: u64,
    }

    #[cfg(target_os = "macos")]
    const NOFILE: i32 = 8;
    #[cfg(not(target_os = "macos"))]
    const NOFILE: i32 = 7;

    unsafe extern "C" {
        fn getrlimit(resource: i32, limit: *mut Limit) -> i32;
    }
}

/// What an entry was when it was stored, kept beside its bytes as an extended
/// attribute: its length, then, from [`Cache::put_checked`], its hash, or, from
/// [`Cache::put_stamped`], its modification time.
///
/// An attribute rather than a header or a second file, because the linker reads
/// an object entry where it is (`build::link`), and a second file per entry is
/// a second write per entry. A filesystem without extended attributes keeps no
/// tag, and its entries are taken as they are, as they always were.
mod tag {
    use std::ffi::{c_char, CString};
    use std::hash::Hasher as _;
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;

    const NAME: &std::ffi::CStr = c"user.buri.entry";

    /// `bytes`' length and hash.
    pub fn of(bytes: &[u8]) -> [u8; 16] {
        let mut hasher = crate::hash::FxHasher::default();
        hasher.write(bytes);
        let mut tag = [0; 16];
        let (len, hash) = tag.split_at_mut(8);
        len.copy_from_slice(&(bytes.len() as u64).to_le_bytes());
        hash.copy_from_slice(&hasher.finish().to_le_bytes());
        tag
    }

    /// Tags the file at `path`, best effort.
    pub fn set(path: &Path, tag: &[u8]) {
        // A path with a NUL in it names no file, so there is nothing to tag.
        let _ = CString::new(path.as_os_str().as_bytes()).map(|path| {
            // SAFETY: two NUL-terminated strings and a buffer of the length given.
            unsafe { setxattr(path.as_ptr(), NAME.as_ptr(), tag.as_ptr(), tag.len(), 0, 0) }
        });
    }

    /// Tags an open file, best effort: whether the tag is on.
    pub fn set_open(file: &std::fs::File, tag: &[u8]) -> bool {
        // SAFETY: an open descriptor, a NUL-terminated string and a buffer of
        // the length given.
        let status = unsafe {
            fsetxattr(
                file.as_raw_fd(),
                NAME.as_ptr(),
                tag.as_ptr(),
                tag.len(),
                0,
                0,
            )
        };
        status == 0
    }

    /// The tag on an open file, if it has one.
    pub fn get_open(file: &std::fs::File) -> Option<Vec<u8>> {
        let mut tag = vec![0; 16];
        // SAFETY: an open descriptor, a NUL-terminated string and a buffer of
        // the length given.
        let n = unsafe {
            fgetxattr(
                file.as_raw_fd(),
                NAME.as_ptr(),
                tag.as_mut_ptr(),
                tag.len(),
                0,
                0,
            )
        };
        tag.truncate(usize::try_from(n).ok()?);
        Some(tag)
    }

    /// The tag on the file at `path`, if it has one.
    pub fn get(path: &Path) -> Option<Vec<u8>> {
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // Room for the longest tag, a stamp ([`super::stamp`]).
        let mut tag = vec![0; 24];
        // SAFETY: two NUL-terminated strings and a buffer of the length given.
        let n = unsafe {
            getxattr(
                path.as_ptr(),
                NAME.as_ptr(),
                tag.as_mut_ptr(),
                tag.len(),
                0,
                0,
            )
        };
        tag.truncate(usize::try_from(n).ok()?);
        Some(tag)
    }

    // `path`, `name`, `value`, `size`, then macOS's `position` and `options`.
    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        fn setxattr(
            path: *const c_char,
            name: *const c_char,
            value: *const u8,
            size: usize,
            at: u32,
            opt: i32,
        ) -> i32;
        fn getxattr(
            path: *const c_char,
            name: *const c_char,
            value: *mut u8,
            size: usize,
            at: u32,
            opt: i32,
        ) -> isize;
        fn fsetxattr(
            fd: i32,
            name: *const c_char,
            value: *const u8,
            size: usize,
            at: u32,
            opt: i32,
        ) -> i32;
        fn fgetxattr(
            fd: i32,
            name: *const c_char,
            value: *mut u8,
            size: usize,
            at: u32,
            opt: i32,
        ) -> isize;
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" {
        #[link_name = "setxattr"]
        fn linux_setxattr(
            path: *const c_char,
            name: *const c_char,
            value: *const u8,
            size: usize,
            flags: i32,
        ) -> i32;
        #[link_name = "getxattr"]
        fn linux_getxattr(
            path: *const c_char,
            name: *const c_char,
            value: *mut u8,
            size: usize,
        ) -> isize;
        #[link_name = "fsetxattr"]
        fn linux_fsetxattr(
            fd: i32,
            name: *const c_char,
            value: *const u8,
            size: usize,
            flags: i32,
        ) -> i32;
        #[link_name = "fgetxattr"]
        fn linux_fgetxattr(fd: i32, name: *const c_char, value: *mut u8, size: usize) -> isize;
    }

    /// Linux's, which take no position or options, called as macOS's are.
    #[cfg(target_os = "linux")]
    unsafe fn setxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const u8,
        size: usize,
        _: u32,
        _: i32,
    ) -> i32 {
        // SAFETY: the caller's arguments, passed on.
        unsafe { linux_setxattr(path, name, value, size, 0) }
    }

    #[cfg(target_os = "linux")]
    unsafe fn getxattr(
        path: *const c_char,
        name: *const c_char,
        value: *mut u8,
        size: usize,
        _: u32,
        _: i32,
    ) -> isize {
        // SAFETY: the caller's arguments, passed on.
        unsafe { linux_getxattr(path, name, value, size) }
    }

    #[cfg(target_os = "linux")]
    unsafe fn fsetxattr(
        fd: i32,
        name: *const c_char,
        value: *const u8,
        size: usize,
        _: u32,
        _: i32,
    ) -> i32 {
        // SAFETY: the caller's arguments, passed on.
        unsafe { linux_fsetxattr(fd, name, value, size, 0) }
    }

    #[cfg(target_os = "linux")]
    unsafe fn fgetxattr(
        fd: i32,
        name: *const c_char,
        value: *mut u8,
        size: usize,
        _: u32,
        _: i32,
    ) -> isize {
        // SAFETY: the caller's arguments, passed on.
        unsafe { linux_fgetxattr(fd, name, value, size) }
    }
}

// ---------------------------------------------------------------------------
// Removing what no build has used
// ---------------------------------------------------------------------------

/// How long an entry may go unused before a sweep removes it: long enough
/// that what was last built before a long weekend is still there after it.
const UNUSED: std::time::Duration = std::time::Duration::from_secs(4 * 24 * 60 * 60);

/// How old an entry's last use may be before a build that uses it marks it
/// again. Marking costs a write to the entry's metadata, so a build marks each
/// entry at most once an hour.
const MARK_AFTER: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// How often a cache is swept.
const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The file whose modification time is when the cache was last swept, kept
/// beside the entries like [`TOOLCHAIN_MARKER`]. The first sweep writes it, so
/// a build that never sweeps writes no file for it.
const SWEEP_MARKER: &str = ".sweep";

/// The caches this process has opened, in the order it opened them.
static OPENED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// When an entry was last used: the later of when it was last written and
/// when a build last marked it ([`in_use`]).
fn last_use(meta: &std::fs::Metadata) -> std::time::SystemTime {
    let written = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
    meta.accessed()
        .map_or(written, |marked| marked.max(written))
}

/// Whether an entry last used at `last` is older than `limit` at `now`. One
/// used in the future, as a clock set back leaves it, is not.
fn older_than(
    last: std::time::SystemTime,
    now: std::time::SystemTime,
    limit: std::time::Duration,
) -> bool {
    now.duration_since(last).is_ok_and(|age| age >= limit)
}

/// Whether the entry at `path` in the cache at `dir`, whose metadata is
/// `meta`, is still there, after marking it used.
///
/// An entry used within [`MARK_AFTER`] is left alone: a sweep removes only
/// entries unused for [`UNUSED`], so it is safe for days. An older one is
/// marked under the sweep's lock, held shared, by setting its access time to
/// now. A sweep checks each entry again under that lock, held exclusive,
/// before removing it ([`sweep`]), so the two never cross: either the mark
/// comes first and the sweep keeps the entry, or the sweep comes first and the
/// entry reads as missing here, and the build makes it again.
///
/// The access time, not the modification time: [`Cache::put_stamped`] tags an
/// entry with its modification time. The kernel moves the access time on its
/// own at times too, which only keeps an entry longer.
fn in_use(dir: &Path, path: &Path, meta: &std::fs::Metadata) -> bool {
    let now = std::time::SystemTime::now();
    if !older_than(last_use(meta), now, MARK_AFTER) {
        return true;
    }
    #[cfg(feature = "test-hooks")]
    {
        static MARKING: crate::hold::Point = crate::hold::Point::new("cache-marking");
        MARKING.held();
    }
    let _shared = SweepLock::take(dir, false);
    // Opened by name under the lock, so an entry a sweep removed isn't marked.
    let marked = std::fs::File::open(path)
        .and_then(|file| file.set_times(std::fs::FileTimes::new().set_accessed(now)));
    if marked.is_err() {
        return false;
    }
    crate::build::counted::add(Count::EntriesMarked);
    true
}

/// The sweep's lock on a cache: shared by builds marking entries, exclusive
/// for a sweep removing them. Released when dropped, as the file closes.
struct SweepLock {
    _file: std::fs::File,
}

impl SweepLock {
    /// Waits for the lock on `dir`, taken on its [`TOOLCHAIN_MARKER`], which
    /// every cache has from its first build on. `None` when the marker can't be
    /// opened or the filesystem can't lock it: a build then marks without it,
    /// and a sweep removes nothing.
    fn take(dir: &Path, exclusive: bool) -> Option<SweepLock> {
        use std::os::fd::AsRawFd as _;
        const LOCK_SH: i32 = 1;
        const LOCK_EX: i32 = 2;
        unsafe extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        let file = std::fs::File::open(dir.join(TOOLCHAIN_MARKER)).ok()?;
        let operation = if exclusive { LOCK_EX } else { LOCK_SH };
        // SAFETY: an open descriptor and an operation.
        (unsafe { flock(file.as_raw_fd(), operation) } == 0).then_some(SweepLock { _file: file })
    }
}

/// Sweeps each cache this process opened, once it is done with them.
///
/// A cache is swept at most once a [`SWEEP_EVERY`], by whichever build is
/// done first after that; a new cache's first sweep is a day after its first
/// build. A sweep removes each entry no build has used for [`UNUSED`]. Every
/// other build costs one `stat` of [`SWEEP_MARKER`].
pub fn sweep_opened() {
    let opened = OPENED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for dir in opened {
        sweep(&dir);
    }
}

/// How many entries a sweep removes under one hold of the lock, so a build
/// marking an entry waits for a few milliseconds at most.
const SWEEP_BATCH: usize = 256;

/// Sweeps the cache at `dir` if it is due.
fn sweep(dir: &Path) {
    let marker = dir.join(SWEEP_MARKER);
    let now = std::time::SystemTime::now();
    // Before its first sweep, a cache counts from when this toolchain first
    // wrote it.
    let swept = std::fs::metadata(&marker)
        .or_else(|_| std::fs::metadata(dir.join(TOOLCHAIN_MARKER)))
        .and_then(|meta| meta.modified())
        .unwrap_or(now);
    if !older_than(swept, now, SWEEP_EVERY) {
        return;
    }
    // Claimed before the scan, so builds finishing meanwhile don't sweep too.
    // Two that both claim it remove only what either would have alone.
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&marker)
        .and_then(|file| file.set_modified(now));
    let mut unused = Vec::new();
    for prefix in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        // Entries are `<prefix>/<rest>`; the markers and the lock are files
        // beside them.
        if !prefix.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for entry in std::fs::read_dir(prefix.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let old = entry
                .metadata()
                .is_ok_and(|meta| older_than(last_use(&meta), now, UNUSED));
            if old {
                unused.push(entry.path());
            }
        }
    }
    #[cfg(feature = "test-hooks")]
    {
        static SCANNED: crate::hold::Point = crate::hold::Point::new("cache-swept");
        SCANNED.held();
    }
    for batch in unused.chunks(SWEEP_BATCH) {
        let Some(_exclusive) = SweepLock::take(dir, true) else {
            return;
        };
        for path in batch {
            // Checked again under the lock: a build may have marked it since.
            let removed = std::fs::symlink_metadata(path)
                .is_ok_and(|meta| older_than(last_use(&meta), now, UNUSED))
                .then(|| std::fs::remove_file(path))
                .is_some_and(|removed| removed.is_ok());
            if removed {
                crate::build::counted::add(Count::EntriesRemoved);
            }
        }
    }
}

/// The current toolchain's name for the cache, kept beside the lock so it is
/// never mistaken for one of the `<prefix>/<rest>` entries.
const TOOLCHAIN_MARKER: &str = ".toolchain";

/// Drops what a different toolchain left behind, before the cache is used.
///
/// The key folds the running binary's identity ([`toolchain_identity`]), so a
/// rebuilt `buri` computes different keys and can never be *served* an old
/// build's entry — but those entries still sit on disk taking room, and reaching
/// for `rm -rf .buri` after every rebuild is what this replaces. The marker
/// records which toolchain last wrote here; when it is absent (a cache from
/// before this marker existed, or a fresh one) or names another toolchain, the
/// cache is emptied and re-marked, and `.buri/link` with it.
///
/// **Once per process, before this process uses the cache, and never again.**
/// The wipe is housekeeping and nothing more: no key of this toolchain can
/// name an entry another one wrote. So it is never worth removing what this
/// process is in the middle of using, and every open used to be a chance to.
/// A run opens the cache once per action, on every thread, and each open read
/// the marker. One that named another toolchain — rewritten by a language
/// server still running an older `buri` — or that could not be read emptied
/// the cache and removed `.buri/link` under the run's own links, which then
/// failed with "cannot write …/core_io.o" or "cannot run /usr/bin/cc" (#248).
/// Now the first open of a directory decides, and the process's other opens
/// wait for it and then read nothing.
///
/// What may wipe is narrow on purpose. A marker that cannot be read is not a
/// marker that names another toolchain, so it wipes nothing. Neither does an
/// open that could not take the lock: the process holding it is wiping
/// already, or is too slow to race without removing what it is using.
fn reconcile_toolchain(root: &Path, dir: &Path) {
    let set_aside = {
        let mut reconciled = OPENED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reconciled.iter().any(|d| d == dir) {
            return;
        }
        reconciled.push(dir.to_path_buf());
        let _ = std::fs::create_dir_all(dir);
        set_aside_another_toolchains(root, dir)
    };
    // Removed once nothing waits on it. What is in it was moved out from under
    // every name anything opens, so this process's other threads, and other
    // processes, go on while it goes.
    if let Some(trash) = set_aside {
        let _ = std::fs::remove_dir_all(trash);
    }
}

/// Whether the marker names another toolchain. A marker that cannot be read
/// says nothing either way, so it does not; a missing one does, because a
/// cache from before the marker existed has none.
fn names_another_toolchain(marker: &Path) -> bool {
    match std::fs::read_to_string(marker) {
        Ok(text) => text != toolchain_identity(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Moves another toolchain's entries, and `.buri/link`, out of the way and
/// marks the cache as this toolchain's, under the lock. Hands back where they
/// went, for the caller to remove once it has let go of everything.
///
/// Moved rather than removed, so the lock is held for one rename per entry
/// rather than for the deletion of every file a large repository's cache
/// holds. A deletion that outlasted [`PATIENCE`] used to be joined by a second
/// one, which went on removing after the first had marked the cache and its
/// process had started building in it.
fn set_aside_another_toolchains(root: &Path, dir: &Path) -> Option<PathBuf> {
    let marker = dir.join(TOOLCHAIN_MARKER);
    if !names_another_toolchain(&marker) {
        return None;
    }
    // Under the lock, so two processes that both see a new toolchain do not
    // empty the cache twice. The double-check covers another process
    // reconciling while this one waited.
    let LockOutcome::Held(_guard) = Lock::acquire(dir) else {
        return None;
    };
    if !names_another_toolchain(&marker) {
        return None;
    }
    let buri = root.join(".buri");
    let trash = buri.join("trash");
    let into = trash.join(temporary_extension());
    let _ = std::fs::create_dir_all(&into);
    let set_aside = |path: &Path, name: &std::ffi::OsStr| {
        if std::fs::rename(path, into.join(name)).is_err() {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
    };
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            // Everything but the lock this holds and the marker it is about to
            // rewrite.
            let name = entry.file_name();
            if name == TOOLCHAIN_MARKER || name == ".lock" {
                continue;
            }
            set_aside(&entry.path(), &name);
        }
    }
    // And the link directories, which are made of this cache's entries
    // (`build::link::stage_from`) and name links only this toolchain's keys can
    // ask for again. A hard link would otherwise keep a wiped entry's bytes on
    // disk, and a directory from before hard links holds copies: `.buri/link`
    // was never pruned, and reached 41 GB in a repository of 82 suites.
    let links = buri.join("link");
    if links.exists() {
        set_aside(&links, std::ffi::OsStr::new("link"));
    }
    // Written beside and renamed, so no reader sees half a marker and takes it
    // for another toolchain's.
    let partial = marker.with_extension(temporary_extension());
    let _ = std::fs::write(&partial, toolchain_identity());
    let _ = std::fs::rename(&partial, &marker);
    // Gone already unless the rename failed.
    let _ = std::fs::remove_file(&partial);
    // All of `trash` and not only this wipe's: a process killed while removing
    // its own left the rest.
    Some(trash)
}

/// The file lock a toolchain change empties the cache under
/// ([`reconcile_toolchain`]), so two processes do not wipe it at once. Entry
/// writes take no lock: see [`Cache::put`].
///
/// `create_new` on a lock file, which is one atomic operation on every
/// filesystem the toolchain runs on and needs nothing from libc.
///
/// Two ways out other than success, and both of them are deliberate:
///
/// - **A lock older than [`STALE`] is stolen.** A process killed mid-wipe
///   leaves its lock file behind, and a repository that can be wedged by one
///   `^C` is a repository nobody trusts. Stealing is safe because a second
///   wipe of a cache for the same toolchain removes nothing the first kept.
/// - **After [`PATIENCE`] the caller gives up and goes on.** A build that
///   hangs waiting for one would be a worse failure than a cache left
///   unemptied. Going on means *without* wiping: a wipe raced by a second one
///   went on removing after the first had marked the cache and its process
///   had started building in it (#248), and an old toolchain's entries cost
///   room, never correctness.
pub struct Lock {
    path: PathBuf,
}

/// What [`Lock::acquire`] came back with. The two are different values because
/// they are different situations: `ProceedUnlocked` carries nothing to drop and
/// nothing to release, and making the caller name it is what stops "the lock
/// timed out" from being a `Lock` whose type says it is held.
#[must_use]
pub enum LockOutcome {
    Held(Lock),
    ProceedUnlocked,
}

/// How long to wait for another process's write.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);
/// After this, a lock file is a crashed process's rather than a live one's.
const STALE: std::time::Duration = std::time::Duration::from_secs(30);

impl Lock {
    fn acquire(dir: &Path) -> LockOutcome {
        let path = dir.join(".lock");
        let deadline = std::time::Instant::now() + PATIENCE;
        loop {
            if std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&path)
                .is_ok()
            {
                return LockOutcome::Held(Lock { path });
            }
            let abandoned = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age > STALE);
            if abandoned {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if std::time::Instant::now() >= deadline {
                return LockOutcome::ProceedUnlocked;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Builds an action key. Everything that can affect the output goes in, and
/// nothing else does.
pub struct KeyBuilder {
    hasher: Sha256,
}

impl KeyBuilder {
    pub fn new(action: Action, mode: crate::commands::arguments::BuildMode) -> KeyBuilder {
        let mut hasher = Sha256::new();
        hasher.text(action.name());
        // `--release` and `--debug` are part of the cache key.
        hasher.text(mode.name());
        // The compiler's own identity: an artifact built by a different
        // compiler is a different artifact, so a rebuild moves every key in
        // every repository at once.
        //
        // It names the running executable, not the version.
        // The version stays `0.0.0-dev` across a rebuild, so two `buri` binaries
        // built from different source at the same version used to compute the
        // same keys and share a cache — behaviour changed under a key that did
        // not, and whoever rebuilt the toolchain had to `rm -rf .buri` by hand.
        // The linker's id for the binary catches it: a rebuild links different
        // bytes, gets a different id, and can never be served the old build's
        // entries. The header is read once per process ([`toolchain_identity`],
        // memoized), and it falls back to the version string when the binary
        // can't be read so a build never dies for want of its own identity. What a *user* can vary is caught
        // besides: `Backend::identity` carries the LLVM the binary was linked
        // against, and `Linker::version` the linker it found.
        hasher.text(toolchain_identity());
        KeyBuilder { hasher }
    }

    /// A builder for one piece of a key, which another key takes through
    /// [`KeyBuilder::dependency`]. It names no action, mode or toolchain: the
    /// key that takes it does.
    pub fn part() -> KeyBuilder {
        KeyBuilder {
            hasher: Sha256::new(),
        }
    }

    /// The platform is in the key. Tags are not, on purpose: a tag decides
    /// whether a build is allowed, never what it produces, so tagging a
    /// library differently invalidates no cache entry.
    pub fn platform(&mut self, platform: Platform, arch: Option<buildfile::Arch>) {
        self.hasher.text(platform.machine());
        self.hasher.text(arch.map(|a| a.slug()).unwrap_or("-"));
    }

    /// Everything about an output that decides its bytes beside its sources:
    /// the machine, the platform by label, the platform's entry it builds and
    /// the function filling it. Two entries of one repository platform filled
    /// by one function are two artifacts, each with its own `js` file, and
    /// keying on the function alone served one entry's module for the other.
    pub fn output(&mut self, output: &buildfile::Output) {
        self.platform(output.platform(), output.arch());
        self.hasher.text(&output.platform_label());
        self.hasher.text(output.entry_point());
        self.entry(output.entry_name());
    }

    /// The function an output enters through.
    ///
    /// In every key an `Output` reaches, beside the platform and for the same
    /// reason: two outputs of one binary compile the same sources to different
    /// bytes when they enter at different functions, because the entry is the
    /// root dead-code elimination walks from and the body the platform check is
    /// asked on behalf of. Leaving it out served one entry's artifact for the
    /// other's key.
    pub fn entry(&mut self, name: &str) {
        self.hasher.text(name);
    }

    /// The label, the rule kind, and the ordered source paths.
    pub fn rule_identity(&mut self, label: &str, kind: &str, sources: &[String]) {
        self.hasher.text(label);
        self.hasher.text(kind);
        for s in sources {
            self.hasher.text(s);
        }
    }

    /// Content, never timestamps. Touching a file rebuilds nothing; checking
    /// out a branch and back rebuilds nothing.
    pub fn input(&mut self, repo_relative_name: &str, contents: &[u8]) {
        self.hasher.text(repo_relative_name);
        self.hasher.field(contents);
    }

    /// A file the action reads, or the fact that it is not there.
    ///
    /// **Absent is not empty.** A declared file that is missing makes the
    /// action fail, and an empty one may not, so the two hash as different
    /// values rather than both as zero bytes.
    pub fn file(&mut self, repo_relative_name: &str, contents: Option<&[u8]>) {
        self.hasher.text(repo_relative_name);
        match contents {
            Some(bytes) => {
                self.hasher.text("present");
                self.hasher.field(bytes);
            }
            None => self.hasher.text("absent"),
        }
    }

    /// A dependency enters as its key, not its contents, so a body edit does
    /// not propagate past the interface it did not change.
    pub fn dependency(&mut self, key: &ActionKey) {
        self.hasher.text(key.as_str());
    }

    /// Which backend produced the bytes, and the identity of everything
    /// outside the program that they depend on.
    ///
    /// Two fields rather than one because they answer different questions.
    /// `name` is which of `js`/`stencil`/`llvm` ran, which a key that did not
    /// name it could not tell apart — and which is why a `.buri` written by a
    /// toolchain whose debug backend was a different one is not *stale*, it is
    /// unreachable: every one of its `codegen` keys names a backend this
    /// toolchain never asks for. `identity` is what neither the name nor
    /// the toolchain version catches: `llvm-sys` links against whatever
    /// `llvm-config` found at build time, so two `buri` binaries with
    /// identical Rust source and the same version can have
    /// different LLVM underneath, and `Profile::Release` on LLVM 20 must not
    /// share a cache entry with `Profile::Release` on LLVM 21. The build system
    /// has no way to ask, so the backend answers (`Backend::identity`).
    pub fn backend(&mut self, name: &str, identity: &str) {
        self.hasher.text(name);
        self.hasher.text(identity);
    }

    /// The linker's identity, for the same reason [`KeyBuilder::backend`]
    /// exists: `ld64` and `mold` do not produce the same bytes.
    pub fn linker(&mut self, name: &str, version: &str) {
        self.hasher.text(name);
        self.hasher.text(version);
    }

    pub fn finish(self) -> ActionKey {
        ActionKey::of_hasher(self.hasher)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::arguments::BuildMode;

    #[test]
    fn tags_are_not_in_the_key() {
        // The key builder has no method that takes one, which is the point:
        // there is nowhere for a tag to enter.
        let mut a = KeyBuilder::new(Action::Compile, BuildMode::Debug);
        a.rule_identity("//lib/money", "library", &["cents.buri".into()]);
        let mut b = KeyBuilder::new(Action::Compile, BuildMode::Debug);
        b.rule_identity("//lib/money", "library", &["cents.buri".into()]);
        assert_eq!(a.finish(), b.finish());
    }

    /// Every key starts from the name of the action it is for, so a lint
    /// record and a compile entry cannot be served for one another.
    #[test]
    fn the_action_is_in_the_key() {
        let of = |action| KeyBuilder::new(action, BuildMode::Debug).finish();
        assert_ne!(of(Action::Compile), of(Action::Lint));
        assert_ne!(of(Action::Test), of(Action::Lint));
    }

    #[test]
    fn the_build_mode_changes_the_key() {
        let debug = KeyBuilder::new(Action::Compile, BuildMode::Debug).finish();
        let release = KeyBuilder::new(Action::Compile, BuildMode::Release).finish();
        assert_ne!(debug, release);
    }

    /// The toolchain's identity is in every key, and it is the running
    /// executable's hash ([`toolchain_identity`]) and nothing else. A rebuild
    /// moves every key in every repository, which is the row
    /// `buri docs build/hermeticity` promises and what the version alone used
    /// to carry only across a release.
    ///
    /// It is asserted by rebuilding the key field by field rather than by
    /// varying the identity, because the identity is a fact about this process:
    /// the identity of the binary running the test, so varying it would take a
    /// second binary to compare against. What can be held is that it is in
    /// there, in a key that holds nothing else — an identity dropped from the
    /// key, or a fourth field slipped in beside it, fails here.
    #[test]
    fn the_toolchain_identity_is_in_every_key() {
        let mut expected = Sha256::new();
        expected.text("compile");
        expected.text("debug");
        expected.text(toolchain_identity());
        assert_eq!(
            KeyBuilder::new(Action::Compile, BuildMode::Debug).finish(),
            ActionKey::of_hasher(expected),
            "the key a build starts from is no longer the action, the mode and the toolchain identity"
        );

        // The negative twin: the same key with any other toolchain in it is a
        // different key, so a rebuilt binary cannot be served a cache entry the
        // previous one wrote.
        let mut other = Sha256::new();
        other.text("compile");
        other.text("debug");
        other.text("0.0.0-some-other-toolchain");
        assert_ne!(
            KeyBuilder::new(Action::Compile, BuildMode::Debug).finish(),
            ActionKey::of_hasher(other)
        );
    }

    /// A process's first open of a cache a different toolchain marked starts
    /// empty, and later opens with the same toolchain share their entries.
    /// This is the cleanup that keeps a rebuilt `buri` from being served — or
    /// crowded by — the previous build's work.
    #[test]
    fn a_changed_toolchain_wipes_the_cache() {
        let root = std::env::temp_dir().join(format!("buri-toolchain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let key = ActionKey::of(b"an entry");

        // What a different toolchain left: an entry, a link directory, and a
        // marker with its name. Written without an open, which is what a
        // process that has not opened this cache yet finds.
        let dir = root.join(".buri/cache");
        Cache { dir: dir.clone() }.put(&key, b"an entry");
        std::fs::write(dir.join(TOOLCHAIN_MARKER), "a-different-toolchain").unwrap();
        let link = root.join(".buri/link/a-link-key");
        std::fs::create_dir_all(&link).unwrap();
        std::fs::write(link.join("main.o"), b"an object").unwrap();

        let opened = Cache::open(&root);
        assert_eq!(
            opened.get(&key),
            None,
            "a changed toolchain did not wipe the cache"
        );
        assert!(
            !root.join(".buri/link").exists(),
            "a changed toolchain left its link directories"
        );
        assert!(
            !root.join(".buri/trash").exists(),
            "the wipe left what it set aside"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(TOOLCHAIN_MARKER))
                .ok()
                .as_deref(),
            Some(toolchain_identity())
        );

        // The marker now names this toolchain, so what this open writes
        // survives the next.
        opened.put(&key, b"an entry");
        assert_eq!(
            Cache::open(&root).get(&key).as_deref(),
            Some(&b"an entry"[..])
        );

        // And once this process has opened the cache, a marker rewritten under
        // it — by a language server still running another `buri` — empties
        // nothing this process is using (#248).
        std::fs::write(dir.join(TOOLCHAIN_MARKER), "a-different-toolchain").unwrap();
        assert_eq!(
            Cache::open(&root).get(&key).as_deref(),
            Some(&b"an entry"[..])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A marker that cannot be read names no toolchain, so the open that finds
    /// it removes nothing. Every read error used to read as "another
    /// toolchain", and one failed `open` under load emptied the cache (#248).
    #[test]
    fn a_marker_that_cannot_be_read_wipes_nothing() {
        let root = std::env::temp_dir().join(format!("buri-unread-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let key = ActionKey::of(b"an entry");
        let dir = root.join(".buri/cache");
        Cache { dir: dir.clone() }.put(&key, b"an entry");
        // A directory where the file should be: reading it fails, and not
        // with "not found".
        std::fs::create_dir_all(dir.join(TOOLCHAIN_MARKER)).unwrap();
        std::fs::create_dir_all(root.join(".buri/link/a-link-key")).unwrap();

        assert_eq!(
            Cache::open(&root).get(&key).as_deref(),
            Some(&b"an entry"[..])
        );
        assert!(
            root.join(".buri/link/a-link-key").exists(),
            "an unreadable marker removed a link directory"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------
    // Key composition
    // -----------------------------------------------------------------------
    //
    // The four properties `buri docs build/hermeticity` names, each asserted on
    // the builder rather than through a build, because "the platform is in the
    // key" is a claim about the key and a build can only show its shadow.

    /// The platform and the arch are the only things a build varies along, and
    /// both are in the key. The same library built for `linux/x86_64` and for
    /// `js` is two entries, and nothing is reused between them.
    #[test]
    fn the_platform_and_the_arch_are_in_the_key() {
        let key = |p: Platform, a: Option<buildfile::Arch>| {
            let mut k = KeyBuilder::new(Action::Compile, BuildMode::Debug);
            k.platform(p, a);
            k.rule_identity("//lib/money", "library", &["cents.buri".into()]);
            k.finish()
        };
        let js = key(Platform::Js, None);
        let linux = key(Platform::Linux, None);
        let macos = key(Platform::Macos, None);
        assert_ne!(js, linux, "js and linux share a key");
        assert_ne!(linux, macos, "linux and macos share a key");

        let x86 = key(Platform::Linux, Some(buildfile::Arch::X86_64));
        let arm = key(Platform::Linux, Some(buildfile::Arch::Arm64));
        assert_ne!(x86, arm, "two architectures share a key");
        assert_ne!(x86, linux, "naming an arch and leaving it out share a key");
    }

    /// Rule identity — the label, the rule kind, and the ordered source paths —
    /// is in the key independently of what the sources contain. Two rules whose
    /// files hold the same bytes are still two rules.
    #[test]
    fn rule_identity_is_in_the_key() {
        let key = |label: &str, kind: &str, sources: &[&str]| {
            let mut k = KeyBuilder::new(Action::Compile, BuildMode::Debug);
            let sources: Vec<String> = sources.iter().map(|s| (*s).to_string()).collect();
            k.rule_identity(label, kind, &sources);
            // The same bytes under every spelling, so nothing below can be
            // explained by the contents having moved.
            for s in &sources {
                k.input(s, b"the same bytes");
            }
            k.finish()
        };
        let base = key("//lib/money", "library", &["cents.buri"]);
        assert_ne!(
            base,
            key("//lib/ledger", "library", &["cents.buri"]),
            "the label is not in the key"
        );
        assert_ne!(
            base,
            key("//lib/money", "binary", &["cents.buri"]),
            "the rule kind is not in the key"
        );
        assert_ne!(
            base,
            key("//lib/money", "library", &["pence.buri"]),
            "a source's path is not in the key"
        );
        assert_ne!(
            base,
            key("//lib/money", "library", &["cents.buri", "extra.buri"]),
            "adding a source did not change the key"
        );
    }

    /// A file that is not there and a file that holds nothing are two keys. A
    /// missing generator input fails the rule and an empty one may not, so a
    /// key that read both as zero bytes would file one answer under the other.
    #[test]
    fn a_missing_file_is_not_an_empty_one() {
        let key = |contents: Option<&[u8]>| {
            let mut k = KeyBuilder::new(Action::Compile, BuildMode::Debug);
            k.file("lib/schemas/b.txt", contents);
            k.finish()
        };
        assert_ne!(key(None), key(Some(b"")), "absent and empty share a key");
        assert_ne!(
            key(Some(b"")),
            key(Some(b"x")),
            "the contents are not in the key"
        );
        assert_eq!(key(None), key(None));
    }

    /// A dependency enters as its key, never as its contents. What follows is
    /// the property that makes incrementality work at all: two dependencies
    /// that hash to one key are one dependency as far as a dependent is
    /// concerned, whatever they hold.
    #[test]
    fn a_dependency_enters_as_its_key_and_not_its_contents() {
        let dependent = |dep: &[u8]| {
            let mut k = KeyBuilder::new(Action::Link, BuildMode::Debug);
            k.rule_identity("//cmd/web", "binary", &["main.buri".into()]);
            k.input("cmd/web/main.buri", b"the binary's own source");
            k.dependency(&ActionKey::of(dep));
            k.finish()
        };
        // One dependency, two states of its source tree that hash the same
        // because nothing output-determining moved.
        assert_eq!(dependent(b"aaaa"), dependent(b"aaaa"));
        assert_ne!(
            dependent(b"aaaa"),
            dependent(b"bbbb"),
            "a dependency's key is not in the key"
        );

        // And the negative twin: the builder has no way to fold a dependency's
        // *contents* in, so there is nowhere for a body edit to enter except
        // through the key it did or did not change.
        let mut by_key = KeyBuilder::new(Action::Link, BuildMode::Debug);
        by_key.dependency(&ActionKey::of(b"aaaa"));
        let mut by_content = KeyBuilder::new(Action::Link, BuildMode::Debug);
        by_content.input("aaaa", b"");
        assert_ne!(by_key.finish(), by_content.finish());
    }

    /// The lock is released when dropped, so a second acquisition in the same
    /// process is immediate rather than a deadlock.
    #[test]
    fn the_lock_is_released_when_dropped() {
        let dir = std::env::temp_dir().join(format!("buri-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let held = Lock::acquire(&dir);
            assert!(
                matches!(held, LockOutcome::Held(_)),
                "the lock was not taken"
            );
            assert!(dir.join(".lock").exists(), "the lock file was not created");
        }
        assert!(!dir.join(".lock").exists(), "the lock outlived its guard");
        let started = std::time::Instant::now();
        drop(Lock::acquire(&dir));
        assert!(
            started.elapsed() < PATIENCE,
            "a released lock was waited for"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two writers of one key agree, because the key names the bytes.
    #[test]
    fn a_second_writer_of_one_key_leaves_the_entry_intact() {
        let root = std::env::temp_dir().join(format!("buri-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = Cache::open(&root);
        let key = ActionKey::of(b"an entry");
        cache.put(&key, b"an entry");
        cache.put(&key, b"an entry");
        assert_eq!(cache.get(&key).as_deref(), Some(&b"an entry"[..]));
        // Nothing half-written is left where a reader could find it.
        let (prefix, _) = key.split();
        let leftovers: Vec<String> = std::fs::read_dir(root.join(".buri/cache").join(prefix))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporaries left behind: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An entry a writer stopped partway through reads as missing: one cut
    /// short after its tag went on, and one made but not yet tagged.
    #[test]
    fn an_entry_a_writer_left_partway_is_missing() {
        let root = std::env::temp_dir().join(format!("buri-cache-partway-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = Cache::open(&root);
        let (cut, bare) = (ActionKey::of(b"cut short"), ActionKey::of(b"untagged"));
        cache.put(&cut, b"an entry cut short");
        cache.put(&bare, b"an untagged entry");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(cache.path(&cut))
            .expect("the entry");
        file.set_len(4).expect("cutting the entry short");
        std::fs::remove_file(cache.path(&bare)).expect("the entry");
        std::fs::write(cache.path(&bare), b"").expect("an empty entry");
        assert_eq!(cache.get(&cut), None);
        assert_eq!(cache.get(&bare), None);
        assert_eq!(cache.entry(&cut), None);
        cache.put(&cut, b"an entry cut short");
        assert_eq!(cache.get(&cut).as_deref(), Some(&b"an entry cut short"[..]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// [`Cache::put_file`] **moves** the file in, and what a later placement
    /// produces is a **different inode** from the entry.
    ///
    /// Both halves are the write-once arrangement's terms. The move is the
    /// saving: the linker's own output becomes the entry rather than being read
    /// back and written a third time, which for a hundred-megabyte test runner
    /// is the largest single write `buri test` used to make. The separate inode
    /// is what pays for it — the entry may not be reachable through the file
    /// that gets executed, or anything that opens the artifact could mutate the
    /// bytes the store is keyed on.
    #[cfg(unix)]
    #[test]
    fn an_entry_takes_the_file_and_is_not_the_artifact() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("buri-cache-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temporary directory");
        let cache = Cache::open(&root);
        let key = ActionKey::of(b"a linked artifact");
        let staged = root.join("staged");
        std::fs::write(&staged, b"an artifact").expect("writing the staged file");

        cache.put_file(&key, &staged);
        assert!(
            !staged.exists(),
            "put_file copied the file instead of moving it"
        );
        let entry = cache.entry(&key).expect("the entry the file became");
        assert_eq!(std::fs::read(&entry).expect("the entry"), b"an artifact");

        let out = root.join("artifact");
        crate::build::link::place_from(&entry, &out).expect("placing the entry");
        assert_eq!(std::fs::read(&out).expect("the output"), b"an artifact");
        let ino = |p: &std::path::Path| std::fs::metadata(p).expect("the file").ino();
        assert_ne!(
            ino(&out),
            ino(&entry),
            "the artifact is the cache entry's own inode"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
