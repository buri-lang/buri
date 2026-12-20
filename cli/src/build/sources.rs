//! One repository, opened once and kept.
//!
//! [`session::open_at`] reads `REPO.buri` and every `BUILD.buri`, and the
//! [`Session`] it hands back reads and parses each source the first time an
//! analysis asks for it. A command that opens the repository once and then
//! analyses every target in it therefore pays for a file once. A command that
//! opens it again — the language server, once per request; `buri test --watch`,
//! once per pass — pays again for every file, whether or not anything moved.
//! That was 19 % of a language-server pull at every repository size.
//!
//! What stopped a session from outliving one question is that a
//! [`parser::Cache`](crate::parsing::parser::Cache) is keyed on
//! [`FileId`], and a `FileId` used to stand for one revision of a file: nothing
//! could put new text under an old id, so a kept session would serve the text a
//! file held before the edit. So the id stands for the *file* now
//! ([`SourceMap::replace`]), and what says a revision moved lives here: a hash
//! of the bytes behind each id, compared before the session is handed out, and
//! the parse dropped for the ids that moved.
//!
//! Everything in this file is keyed on bytes rather than on a clock, which is
//! also what makes it storable: writing `held` and the parses beside the build
//! cache would make the first analysis of a fresh process a lookup. Nothing
//! here reads a modification time or a request counter.

use crate::build::session::{self, Session};
use crate::build::workspace::Workspace;
use crate::commands::arguments::Flags;
use crate::compiler::driver::Analysis;
use crate::diagnostics::FileId;
use std::collections::BTreeMap;
use std::hash::Hasher;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The editor's unsaved copies of files, layered over the disk.
///
/// Empty at the terminal, where the disk holds the only copy there is. The
/// language server's is the buffers the client has open.
pub type Overlay = BTreeMap<PathBuf, String>;

/// Every file an analysis of one root may read, and a hash of their names
/// alone.
///
/// The names are a key of their own: a file appearing or going away changes
/// what the build graph and the lint pass see without changing the bytes of
/// any file that already existed.
pub struct Listing {
    pub files: Vec<PathBuf>,
    pub names: u64,
    /// Each `target` and `node_modules` the walk passed over.
    pub skipped: Vec<PathBuf>,
    /// Each directory the walk could not list. Whether one is a package is
    /// asked of its `BUILD.buri` alone.
    pub unreadable: Vec<PathBuf>,
    /// The files of each package directory lint walked for what this listing
    /// does not hold (`lint::package_files`), so a build's graph errors and
    /// its lint pass walk it once between them.
    pub walked: std::cell::RefCell<crate::hash::Map<PathBuf, Vec<String>>>,
}

impl Listing {
    /// Every `.buri` and `.proto` file under `root`, sorted, from one
    /// directory walk.
    ///
    /// Sources, every `BUILD.buri` and `REPO.buri` — they all wear the one
    /// extension; a schema wears the other and is an input to analysis exactly
    /// as they are. `read_dir` order is the filesystem's and no key may be, so
    /// the list is sorted before anything hashes it.
    pub fn of(root: &Path) -> Listing {
        let mut files = Vec::new();
        let mut skipped = Vec::new();
        let mut unreadable = Vec::new();
        crate::commands::format::collect_skipping(root, &mut files, &mut skipped, &mut unreadable);
        files.sort();
        let mut hasher = crate::hash::FxHasher::default();
        hasher.write(root.as_os_str().as_encoded_bytes());
        for path in &files {
            hasher.write(path.as_os_str().as_encoded_bytes());
        }
        Listing {
            files,
            names: hasher.finish(),
            skipped,
            unreadable: unreadable.into_iter().map(|(dir, _)| dir).collect(),
            walked: std::cell::RefCell::default(),
        }
    }
}

/// What one question has already read off the disk.
///
/// A caller answers one question at a time and nothing under it writes to the
/// repository, so a file cannot change while one is being answered — which
/// makes reading it a second time waste rather than caution. Emptied by
/// [`Sources::begin_round`].
#[derive(Default)]
struct Round {
    listing: Option<Rc<Listing>>,
    /// Hashed rather than ordered: it is only ever looked up, and comparing
    /// two paths component by component was most of what a lookup cost.
    contents: crate::hash::Map<PathBuf, u64>,
    /// Whether the warm session has been brought up to date this round.
    ///
    /// Once is right and twice is waste, for the same reason the two above are
    /// memos: nothing writes to the repository while one question is being
    /// answered. Without this, a `workspace/diagnostic` asked which target owns
    /// each of a hundred files paid a walk of every file read so far, a hundred
    /// times.
    refreshed: bool,
}

/// What answering cost in reading, as counters a test can pin.
#[derive(Default, Clone, Copy)]
pub struct Reads {
    /// `session::open_at` calls. Each reads `REPO.buri` and every `BUILD.buri`.
    pub opened: u64,
    /// Files whose bytes were read to answer "has anything moved".
    pub hashed: u64,
}

/// One repository's loaded state, kept between the questions asked of it.
pub struct Sources {
    root: PathBuf,
    flags: Flags,
    /// The graph and every file read so far, copied for each analysis.
    warm: Option<Rc<Session>>,
    /// What decided the graph the warm session holds.
    graph: u64,
    /// Per file in that session: the id its text is under, and a hash of that
    /// text. This is the whole of what says a revision moved.
    held: BTreeMap<PathBuf, (FileId, u64)>,
    round: Round,
    pub reads: Reads,
}

/// The repository the process is standing in, ready to be asked for sessions.
pub fn open(flags: Flags) -> Result<Sources, String> {
    Ok(Sources::at(&session::root_of_cwd()?, flags))
}

impl Sources {
    pub fn at(root: &Path, flags: Flags) -> Sources {
        Sources {
            root: root.to_path_buf(),
            flags,
            warm: None,
            graph: 0,
            held: BTreeMap::new(),
            round: Round::default(),
            reads: Reads::default(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A new question has arrived, so nothing read for the last one may be
    /// reused. Between two questions anything may have been written.
    pub fn begin_round(&mut self) {
        self.round = Round::default();
    }

    /// One file's bytes moved in the editor: its hash is stale, and the warm
    /// session has to be brought up to date again. Nothing else read this
    /// round is.
    pub fn forget(&mut self, path: &Path) {
        self.round.contents.remove(path);
        self.round.refreshed = false;
    }

    /// The root's [`Listing`], walked once a round.
    pub fn listing(&mut self) -> Rc<Listing> {
        let root = &self.root;
        Rc::clone(
            self.round
                .listing
                .get_or_insert_with(|| Rc::new(Listing::of(root))),
        )
    }

    /// Takes `listing` as this round's, for a caller that walked the root
    /// already: opening the graph lists the same directories.
    pub fn seed(&mut self, listing: Rc<Listing>) {
        self.round.listing = Some(listing);
    }

    /// A hash of the bytes an analysis would read for one file.
    ///
    /// The overlay's if there is one, because that is what the analysis
    /// actually reads; the disk's otherwise. A file that cannot be read at all
    /// still has to move the hash when it appears or goes away, so it hashes as
    /// one byte rather than as nothing.
    pub fn content_hash(&mut self, path: &Path, overlay: &Overlay) -> u64 {
        if let Some(known) = self.round.contents.get(path) {
            return *known;
        }
        let mut hasher = crate::hash::FxHasher::default();
        match overlay.get(path) {
            Some(text) => hasher.write(text.as_bytes()),
            None => {
                if crate::diagnostics::SourceMap::with_bytes(path, |bytes| hasher.write(bytes))
                    .is_err()
                {
                    hasher.write_u8(0);
                }
            }
        }
        let hash = hasher.finish();
        self.reads.hashed = self.reads.hashed.saturating_add(1);
        self.round.contents.insert(path.to_path_buf(), hash);
        hash
    }

    /// A hash of everything that decides the build graph: which files exist,
    /// and the bytes of `REPO.buri` and every `BUILD.buri`.
    pub fn graph_key(&mut self, overlay: &Overlay) -> u64 {
        let listing = self.listing();
        let mut hasher = crate::hash::FxHasher::default();
        hasher.write_u64(listing.names);
        for path in &listing.files {
            if !is_graph_file(path) {
                continue;
            }
            hasher.write(path.as_os_str().as_encoded_bytes());
            hasher.write_u64(self.content_hash(path, overlay));
        }
        hasher.finish()
    }

    /// A hash of every byte that feeds an analysis of this repository.
    ///
    /// The standard library is not in it: it is compiled into this binary and
    /// cannot change while the process runs. The root itself is hashed, so two
    /// open repositories key their answers separately.
    pub fn fingerprint(&mut self, overlay: &Overlay) -> u64 {
        let listing = self.listing();
        let mut hasher = crate::hash::FxHasher::default();
        hasher.write_u64(listing.names);
        for path in &listing.files {
            hasher.write_u64(self.content_hash(path, overlay));
        }
        hasher.finish()
    }

    /// A hash of the files named in `closure`, under the graph they were
    /// resolved through.
    ///
    /// Two halves, and both are needed. The closure's own bytes are what the
    /// analysis read. The graph is what decided the closure *is* that set: a
    /// `BUILD.buri` edit can add a dependency, and a file appearing can turn a
    /// lint finding on, neither of which shows up in the bytes of any file
    /// already in the closure.
    pub fn closure_key(&mut self, closure: &[PathBuf], overlay: &Overlay) -> u64 {
        let graph = self.graph_key(overlay);
        let mut hasher = crate::hash::FxHasher::default();
        hasher.write_u64(graph);
        for path in closure {
            hasher.write(path.as_os_str().as_encoded_bytes());
            hasher.write_u64(self.content_hash(path, overlay));
        }
        hasher.finish()
    }

    /// The repository, loaded once and kept for as long as its files stand.
    ///
    /// Shared, and therefore read-only: the questions answered off it are
    /// about the graph — which target owns a file, what a label names — and
    /// the front end has nothing to add to those.
    pub fn shared(&mut self, overlay: &Overlay) -> Result<Rc<Session>, String> {
        self.refresh(overlay)?;
        match &self.warm {
            Some(session) => Ok(Rc::clone(session)),
            // `refresh` either fills it or returns the reason it could not.
            None => Err("this repository will not open".to_string()),
        }
    }

    /// A copy of it to analyse in, with every file read so far already in it.
    ///
    /// Cheap: the text and the parses are shared, so what is copied is a
    /// vector of pointers. The copy is the caller's to write to, and what it
    /// goes on to read is offered back through [`Sources::keep`].
    /// The one door every command opens a repository through, which is why
    /// this is where the generators run.
    ///
    /// A `generators` entry names a program, and running it needs a session to
    /// build the tool with — so it cannot happen while the graph is loading,
    /// and it must happen before anything analyses a module a generator
    /// produced. Doing it here is what makes `buri build`, `buri test`,
    /// `buri lint` and the language server read one answer. What it produced is
    /// recorded on the workspace, which is shared by every copy of the session,
    /// so a rule whose inputs and tool have not moved is a lookup.
    pub fn session(&mut self, overlay: &Overlay) -> Result<Session, String> {
        let mut session = (*self.shared(overlay)?).clone();
        let flags = self.flags.clone();
        crate::build::generators::prepare(&mut session, &flags, overlay);
        Ok(session)
    }

    /// The files an analysis went on to read, kept for the next one.
    ///
    /// The session handed in must be one [`Sources::session`] produced and only
    /// analyses have been run in: what it holds is a superset of the warm copy,
    /// so keeping it is how a file read for one target is already read for the
    /// next.
    pub fn keep(&mut self, session: &Session) {
        self.take_stock(session);
        // The two read caches and nothing else: the diagnostics loading the
        // repository collected belong to the warm copy, and a caller that has
        // reported and cleared its own must not clear them here.
        for warm in self.warm.iter_mut() {
            let kept = Rc::make_mut(warm);
            kept.map = session.map.clone();
            kept.parsed = session.parsed.clone();
        }
    }

    /// Reopens the repository if the graph moved, and re-reads the files whose
    /// bytes did.
    fn refresh(&mut self, overlay: &Overlay) -> Result<(), String> {
        if self.round.refreshed {
            return Ok(());
        }
        let outcome = self.refresh_now(overlay);
        // A round that failed to open the repository has not refreshed
        // anything, and the next question in it deserves the same reason.
        self.round.refreshed = outcome.is_ok();
        outcome
    }

    fn refresh_now(&mut self, overlay: &Overlay) -> Result<(), String> {
        let key = self.graph_key(overlay);
        if self.warm.is_none() || self.graph != key {
            self.open(key)?;
        }
        let moved = match self.moved(overlay) {
            Some(moved) => moved,
            // Rather than guess what the loader would have made of a file
            // nothing can read, throw the warm copy away and open again. The
            // copy just opened read every file it holds, so nothing in it has
            // moved; a file that moves while it opens is read next round.
            None => {
                let key = self.graph_key(overlay);
                self.open(key)?;
                Vec::new()
            }
        };

        // Overlaid files nothing has read yet. Seeding one under the name the
        // loader will ask for is the whole of the overlay trick: the loader
        // never reaches the disk, and `compiler::modules` needs no notion of an
        // editor at all.
        let fresh: Vec<(PathBuf, String)> = overlay
            .iter()
            .filter(|(path, _)| path.starts_with(&self.root) && !self.held.contains_key(*path))
            .map(|(path, text)| (path.clone(), text.clone()))
            .collect();

        if moved.is_empty() && fresh.is_empty() {
            return Ok(());
        }
        // The copy just opened, or the one kept from the round before.
        self.warm = self.warm.take().map(|mut warm| {
            self.read_into(Rc::make_mut(&mut warm), moved, fresh);
            warm
        });
        Ok(())
    }

    /// Puts the files that moved and the overlaid ones nothing has read yet
    /// into the warm copy.
    ///
    /// The copy `Rc::make_mut` makes of it when the session is shared is what
    /// leaves every analysis already in hand reading the text it was built on.
    fn read_into(
        &mut self,
        session: &mut Session,
        moved: Vec<(PathBuf, FileId, String)>,
        fresh: Vec<(PathBuf, String)>,
    ) {
        let mut texts = std::collections::HashMap::new();
        for (path, file, text) in moved {
            self.held.insert(path, (file, hash_of(&text)));
            session.parsed.forget(file);
            texts.insert(file, text);
        }
        session.map.replace(texts);
        for (path, text) in fresh {
            let hash = hash_of(&text);
            let name = session.workspace.rel_of(&path);
            let file = session.map.add(name, path.clone(), text);
            self.held.insert(path, (file, hash));
        }
    }

    /// Opens the repository afresh as the warm copy, its graph at `key`.
    fn open(&mut self, key: u64) -> Result<(), String> {
        self.reads.opened = self.reads.opened.saturating_add(1);
        let listing = self.listing();
        let session = session::open_with(&self.root, &self.flags, &listing)?;
        self.graph = key;
        self.held = BTreeMap::new();
        self.take_stock(&session);
        self.warm = Some(Rc::new(session));
        Ok(())
    }

    /// Each held file whose bytes moved, with the text it moved to, or `None`
    /// when one of them can't be read now.
    fn moved(&mut self, overlay: &Overlay) -> Option<Vec<(PathBuf, FileId, String)>> {
        let known: Vec<(PathBuf, FileId, u64)> = self
            .held
            .iter()
            .map(|(p, (f, h))| (p.clone(), *f, *h))
            .collect();
        let mut moved = Vec::new();
        for (path, file, was) in known {
            if self.content_hash(&path, overlay) == was {
                continue;
            }
            let text = match overlay.get(&path) {
                Some(text) => Some(text.clone()),
                None => std::fs::read_to_string(&path).ok(),
            };
            moved.push((path, file, text?));
        }
        Some(moved)
    }

    /// Records the id and the bytes behind every file a session has read.
    fn take_stock(&mut self, session: &Session) {
        for (id, file) in session.map.entries() {
            // The embedded standard library has no path: it is compiled into
            // this binary and cannot move while the process runs.
            if file.abs_path.as_os_str().is_empty() || self.held.contains_key(&file.abs_path) {
                continue;
            }
            self.held
                .insert(file.abs_path.clone(), (id, hash_of(&file.text)));
        }
    }
}

/// The files on disk one analysis read, which is what its answer depends on.
///
/// The modules' own files, and — for every rule whose generated code the
/// analysis loaded — everything [`generators::worked_out_from`] names: the
/// rule's inputs, the schemas its checks and its tools asked for, and the
/// files its tools are built from. A generated module carries no path of its
/// own, so stopping at the modules would leave all of those out of every key
/// built from this list. The standard library is not among them — it is
/// compiled into this binary, and its identity is the toolchain version.
///
/// By rule rather than by module, because a rule that failed produced no
/// module to find it by: a missing input is exactly the file whose return
/// has to move the key (buri-lang/buri#219).
///
/// [`generators::worked_out_from`]: crate::build::generators::worked_out_from
pub fn closure_of(workspace: &Workspace, analysis: &Analysis) -> Vec<PathBuf> {
    closure_over(
        workspace,
        &analysis.loaded.generated_rules,
        analysis.loaded.modules.iter(),
    )
}

/// [`closure_of`], for one target's share of a compilation of several: the
/// rules whose generated code it loaded, and the modules it holds.
pub fn closure_over<'m>(
    workspace: &Workspace,
    generated_rules: &[crate::build::workspace::TargetId],
    modules: impl Iterator<Item = &'m crate::compiler::modules::ModuleData>,
) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for rule in generated_rules {
        files.extend(
            crate::build::generators::worked_out_from(workspace, *rule)
                .iter()
                .cloned(),
        );
    }
    for module in modules {
        if let Some(disk) = &module.disk {
            files.push(disk.clone());
            continue;
        }
        if let Some(owner) = workspace.generated.owner(&module.path) {
            files.extend(
                crate::build::generators::worked_out_from(workspace, owner)
                    .iter()
                    .cloned(),
            );
        }
    }
    files.sort();
    files.dedup();
    files
}

/// The hash [`Sources::content_hash`] would give the same bytes.
fn hash_of(text: &str) -> u64 {
    let mut hasher = crate::hash::FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// Whether a path is one of the build graph's own files rather than a source.
fn is_graph_file(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("BUILD.buri" | "REPO.buri")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buri-sources-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("lib/shop"));
        let _ = std::fs::write(dir.join("REPO.buri"), "name: \"scratch\"\n");
        let _ = std::fs::write(
            dir.join("lib/shop/BUILD.buri"),
            "library {\n  name: \"shop\"\n  srcs: [\"lib.buri\", \"cart.buri\"]\n}\n",
        );
        let _ = std::fs::write(
            dir.join("lib/shop/lib.buri"),
            "from \"//lib/shop/cart.buri\" export { two };\n\npub fn one(): I64 {\n  1\n}\n",
        );
        let _ = std::fs::write(
            dir.join("lib/shop/cart.buri"),
            "pub fn two(): I64 {\n  2\n}\n",
        );
        dir
    }

    /// A session, every target in it analysed, and what that read kept.
    fn analysed(sources: &mut Sources, overlay: &Overlay) -> Session {
        let mut session = sources.session(overlay).expect("the repository opens");
        for target in session.workspace.targets() {
            let unit = crate::compiler::modules::Unit {
                target: Some(target),
                platform: None,
                entry: None,
                with_tests: true,
            };
            let _ = crate::compiler::driver::analyze(
                Some(&session.workspace),
                &mut session.map,
                &mut session.parsed,
                &unit,
            );
        }
        sources.keep(&session);
        session
    }

    /// The point of the whole file: a second question about a repository where
    /// one file moved reads that file and keeps everything else.
    ///
    /// The ids are what the claim rests on. A file's parse is filed under its
    /// [`FileId`], so an id that survives an edit elsewhere is a parse that
    /// survives it — and the edited file's id surviving with new text under it
    /// is what makes keeping the parse cache safe at all.
    #[test]
    fn a_second_session_re_reads_only_what_moved() {
        let dir = scratch("reuse");
        let mut sources = Sources::at(&dir, Flags::default());
        let overlay = Overlay::new();

        let first = analysed(&mut sources, &overlay);
        let unchanged = first
            .map
            .find("lib/shop/lib.buri")
            .expect("lib.buri was read");
        let edited = first
            .map
            .find("lib/shop/cart.buri")
            .expect("cart.buri was read");

        let _ = std::fs::write(
            dir.join("lib/shop/cart.buri"),
            "pub fn two(): I64 {\n  3\n}\n",
        );
        sources.begin_round();
        let second = sources
            .session(&overlay)
            .expect("the repository opens again");

        assert_eq!(second.map.find("lib/shop/lib.buri"), Some(unchanged));
        assert_eq!(second.map.find("lib/shop/cart.buri"), Some(edited));
        assert!(
            second.map.text(edited).contains('3'),
            "the edited file was re-read"
        );
        assert!(
            first.map.text(edited).contains('2'),
            "the first session kept its own text"
        );
        assert_eq!(sources.reads.opened, 1, "the repository was opened once");
    }

    /// A `BUILD.buri` edit is a different build graph, so it is read again.
    #[test]
    fn a_build_file_edit_reads_the_repository_again() {
        let dir = scratch("graph");
        let mut sources = Sources::at(&dir, Flags::default());
        let overlay = Overlay::new();
        let first = sources.session(&overlay).expect("the repository opens");
        sources.keep(&first);

        let _ = std::fs::write(
            dir.join("lib/shop/BUILD.buri"),
            "library {\n  name: \"shop\"\n  srcs: [\"lib.buri\"]\n}\n",
        );
        sources.begin_round();
        let _ = sources
            .session(&overlay)
            .expect("the repository opens again");
        assert_eq!(
            sources.reads.opened, 2,
            "the graph moved, so it was read again"
        );
    }

    /// A repository whose one library is a `.proto` schema and the module that
    /// re-exports what it becomes.
    fn schema_scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buri-schema-{name}-{}", std::process::id()));
        let _ = std::fs::create_dir_all(dir.join("lib/wire"));
        let _ = std::fs::write(dir.join("REPO.buri"), "");
        let _ = std::fs::write(
            dir.join("lib/wire/BUILD.buri"),
            "library {\n    generators: [{ tool: \"proto\", inputs: [\"point.proto\"] }]\n}\n",
        );
        let _ = std::fs::write(
            dir.join("lib/wire/lib.buri"),
            "from \"//lib/wire/point.proto\" export { Point };\n",
        );
        let _ = std::fs::write(dir.join("lib/wire/point.proto"), SCHEMA);
        dir
    }

    const SCHEMA: &str =
        "edition = \"2026\";\n\npackage wire.v1;\n\nmessage Point {\n  int32 x = 1;\n}\n";

    /// A schema is an input to the analysis of the module it becomes, so it is
    /// in that closure and editing it moves the key over it.
    ///
    /// The module a schema becomes is generated and has no path of its own,
    /// which is what a closure taken from the modules alone would stop at.
    #[test]
    fn a_schema_is_in_the_closure_it_feeds() {
        let dir = schema_scratch("closure");
        let mut sources = Sources::at(&dir, Flags::default());
        let overlay = Overlay::new();
        let mut session = sources.session(&overlay).expect("the repository opens");
        let target = *session
            .workspace
            .targets()
            .first()
            .expect("the library is a target");
        let unit = crate::compiler::modules::Unit {
            target: Some(target),
            platform: None,
            entry: None,
            with_tests: true,
        };
        let analysis = crate::compiler::driver::analyze(
            Some(&session.workspace),
            &mut session.map,
            &mut session.parsed,
            &unit,
        );

        let schema = dir.join("lib/wire/point.proto");
        let closure = closure_of(&session.workspace, &analysis);
        assert!(
            closure.contains(&schema),
            "the schema is in the closure it feeds"
        );

        let before = sources.closure_key(&closure, &overlay);
        let _ = std::fs::write(&schema, SCHEMA.replace("int32 x = 1;", "int32 y = 2;"));
        sources.begin_round();
        assert_ne!(
            before,
            sources.closure_key(&closure, &overlay),
            "the edit moved the key"
        );
    }

    /// An overlaid buffer is what an analysis reads, whether or not anything
    /// has read the file from disk yet.
    #[test]
    fn a_buffer_wins_over_the_disk() {
        let dir = scratch("overlay");
        let mut sources = Sources::at(&dir, Flags::default());
        let mut overlay = Overlay::new();
        overlay.insert(
            dir.join("lib/shop/lib.buri"),
            "pub fn one(): I64 {\n  99\n}\n".to_string(),
        );

        let session = sources.session(&overlay).expect("the repository opens");
        let file = session
            .map
            .find("lib/shop/lib.buri")
            .expect("the buffer is in the map");
        assert!(session.map.text(file).contains("99"), "the buffer won");
    }
}
