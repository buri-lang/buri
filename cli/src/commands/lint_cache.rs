//! What the last lint pass found for a target, kept between invocations.
//!
//! `buri lint //...` re-reads every file and re-analyses every target, and on
//! a repository of any size that is most of what the command costs. Nothing
//! about a target's findings depends on when it was asked: they are a function
//! of the build graph and of the bytes of the files the analysis read. So the
//! answer is written down beside the build cache under a key over exactly
//! those two things, and a second run re-analyses only the targets whose
//! closure moved.
//!
//! Two things and no more are stored: the closure — each file the analysis
//! read, named repository-relatively, with a hash of its bytes — and the
//! findings. The closure is [`crate::build::sources::closure_of`]'s, so it
//! holds what a generated module was worked out from as well as the files a
//! module was read from: the inputs, present or not, the files a check or a
//! tool asked for, and the tool's own sources. Deliberately **not** the parse trees or the analysis tables: they
//! are large, and every release changes their shape, so a stale one would be a
//! wrong answer rather than a slow one. The parse reuse inside one run comes
//! from [`crate::build::sources`] instead.
//!
//! The package rules' findings are not kept either. `unused-source` reads the
//! package's directory, which no file in a closure stands for, so every run
//! asks them again (buri-lang/buri#281).
//!
//! A record holds what the **catalogue** found, and not what this repository
//! chose to hear about: `REPO.buri`'s `rules` block is applied on the way out
//! of [`crate::commands::lint::findings_for`], after a record has been read
//! back. A rule turned off after a record was written is dropped from what
//! that record replays. The one exception is `no-comments`, whose findings are
//! made only where the repository runs it: it is off by default and finds
//! every ordinary comment, so a record holding them would be mostly findings
//! nobody hears. That is safe because editing `REPO.buri` re-analyses every
//! target: its bytes are in the graph hash below, because a build file decides
//! what a closure is. So a record written while a rule was off never serves a
//! verdict once it is back on.
//!
//! Every record under one build graph, build mode and toolchain is in one
//! cache entry, the index, filed under an ordinary [`ActionKey`]. So the
//! toolchain version is in its key by construction, and an index another `buri`
//! wrote is unreachable rather than trusted. It lands in `.buri/cache`, which
//! `buri clean` drops and which [`Cache::put`] writes through a temporary and a
//! rename, so two `buri lint` runs on one repository cannot leave half an index
//! between them. The last one to write wins, and the records only the other
//! took down are analysed again next time. An index ends with a checksum of
//! its bytes, so one a crash cut short or garbled reads as no index at all.
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here walks a cursor forward through a byte buffer, and every step \
              is bounded by a length the step before it read out of that buffer"
)]

use crate::build::cache::{Action, ActionKey, Cache, KeyBuilder, Status};
use crate::build::session::Session;
use crate::build::sources::{Listing, Overlay, Sources};
use crate::build::workspace::TargetId;
use crate::commands::arguments::{BuildMode, Flags};
use crate::diagnostics::{Diagnostic, Edit, FileId, SecondarySpan, Severity, SourceMap, Span};
use std::path::{Path, PathBuf};

/// The shape of the index, so that a change to the encoding below is a miss
/// rather than a misreading. The toolchain is already in its key; this and the
/// checksum at the end are what make the decoder safe to point at a file a
/// crash cut short or left garbled.
const FORMAT: &[u8] = b"buri-lint-index-1\n";

/// What the per-target pass adds to the report, around the package rules.
///
/// Those are not kept: they read the package's directory, which nothing in a
/// closure stands for, so a replay asks them again
/// (`commands::lint::package_rules`).
pub struct Parts {
    pub analysis: Vec<Diagnostic>,
    pub target: Vec<Diagnostic>,
}

/// One repository's lint records, for the length of one command.
///
/// Every record under one build graph, mode and toolchain is in one cache
/// entry, the index: read once when the store opens, and written once by
/// [`Store::flush`] when this run took something down. A record per file cost
/// a temporary, a write, a tag and a rename for each target and each closure
/// node, and those were most of what a cold lint spent outside the analysis.
pub struct Store {
    cache: Cache,
    root: PathBuf,
    /// The file hashing every record is checked with — the same machinery the
    /// language server keys its per-closure answers on.
    sources: Sources,
    /// Empty: at the terminal the disk holds the only copy there is.
    overlay: Overlay,
    /// Which `.buri` files exist and what the build files say, hashed once.
    graph: u64,
    mode: BuildMode,
    explain: bool,
    /// Every file named this run, by repository-relative name, as a number.
    ids: crate::hash::Map<String, u32>,
    names: Vec<String>,
    paths: crate::hash::Map<std::ffi::OsString, u32>,
    /// Each named file's hash now, by number.
    hashes: Vec<Option<u64>>,
    /// The closure nodes: the index's, then the ones this run wrote. A node's
    /// children come before it.
    nodes: Vec<Node>,
    /// Each target's record, by [`Store::name`]: its closure node and its
    /// findings, encoded.
    records: crate::hash::Map<String, (u32, Vec<u8>)>,
    /// The node each target's record named or was written with, this run.
    held: crate::hash::Map<TargetId, u32>,
    /// Records [`Store::remember`] took, written by [`Store::flush`].
    pending: Vec<Pending>,
}

/// A closure node: the files it lists, each with the hash of its bytes when
/// the node was written, and the nodes it shares the rest with, so a chain of
/// targets lists each file once.
struct Node {
    own: Vec<(u32, u64)>,
    children: Vec<u32>,
    /// Whether every file it covers still holds those bytes, once asked.
    holds: Option<bool>,
    /// Every file it covers, sorted, once a new node needs them.
    set: std::cell::OnceCell<std::rc::Rc<Vec<u32>>>,
}

/// A record waiting for [`Store::flush`]: its closure, as file numbers, sorted,
/// and its findings, encoded.
struct Pending {
    target: TargetId,
    closure: Vec<u32>,
    findings: Vec<u8>,
}

impl Store {
    /// The records of the repository at `root`, whose walk is `listing`.
    pub fn open(root: &Path, flags: &Flags, listing: std::rc::Rc<Listing>) -> Store {
        let mut sources = Sources::at(root, flags.clone());
        sources.seed(listing);
        let overlay = Overlay::new();
        let graph = sources.graph_key(&overlay);
        let mut store = Store {
            cache: Cache::open(root),
            root: root.to_path_buf(),
            sources,
            overlay,
            graph,
            mode: flags.mode,
            explain: flags.explain,
            ids: crate::hash::Map::default(),
            names: Vec::new(),
            paths: crate::hash::Map::default(),
            hashes: Vec::new(),
            nodes: Vec::new(),
            records: crate::hash::Map::default(),
            held: crate::hash::Map::default(),
            pending: Vec::new(),
        };
        if let Some(bytes) = store.cache.get(&store.index_key()) {
            // Read whole or not at all: a half-read index leaves nothing.
            if store.read_index(&bytes).is_none() {
                store.nodes.clear();
                store.records.clear();
            }
        }
        store
    }

    /// Every `.buri` and `.proto` in the repository, from the walk the graph
    /// was hashed over.
    pub fn listing(&mut self) -> std::rc::Rc<crate::build::sources::Listing> {
        self.sources.listing()
    }

    /// The key the index is filed under: the action, the build mode, this
    /// toolchain's version and the build graph.
    ///
    /// The graph is in the key because it decides what a closure *is*: a
    /// `BUILD.buri` edit can add a dependency, and a file appearing can turn a
    /// finding on, neither of which shows in the bytes of any file already in
    /// a closure.
    fn index_key(&self) -> ActionKey {
        let mut builder = KeyBuilder::new(Action::Lint, self.mode);
        builder.input("index", FORMAT);
        builder.input("graph", &self.graph.to_le_bytes());
        builder.finish()
    }

    /// Takes in the index's nodes and records, or `None` when its bytes are
    /// not an index this version wrote whole.
    fn read_index(&mut self, bytes: &[u8]) -> Option<()> {
        let (body, sum) = bytes.split_at_checked(bytes.len().checked_sub(8)?)?;
        if checksum(body).to_le_bytes() != sum {
            return None;
        }
        let mut reader = Reader::after(FORMAT, body)?;
        let mut files = Vec::new();
        for _ in 0..reader.u32()? {
            let name = reader.text()?;
            files.push((self.id(&name), reader.u64()?));
        }
        for _ in 0..reader.u32()? {
            let mut own = Vec::new();
            for _ in 0..reader.u32()? {
                own.push(*files.get(reader.u32()? as usize)?);
            }
            let mut children = Vec::new();
            for _ in 0..reader.u32()? {
                // A child comes before its parent, which is also what keeps a
                // garbled index from naming a cycle.
                let child = reader.u32()?;
                (child < self.nodes.len() as u32).then_some(())?;
                children.push(child);
            }
            self.nodes.push(Node::of(own, children, None));
        }
        for _ in 0..reader.u32()? {
            let name = reader.text()?;
            let node = reader.u32()?;
            (node < self.nodes.len() as u32).then_some(())?;
            let length = reader.u32()? as usize;
            let findings = reader.take(length)?.to_vec();
            self.records.insert(name, (node, findings));
        }
        reader.at_end().then_some(())
    }

    /// The number a file's repository-relative name goes by this run.
    fn id(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
        self.ids.insert(name.to_string(), id);
        self.names.push(name.to_string());
        self.hashes.push(None);
        id
    }

    /// [`Store::id`] for a path, named repository-relatively once a run.
    fn id_of_path(&mut self, session: &Session, path: &Path) -> u32 {
        if let Some(&id) = self.paths.get(path.as_os_str()) {
            return id;
        }
        let id = self.id(&session.workspace.rel_of(path));
        self.paths.insert(path.as_os_str().to_os_string(), id);
        id
    }

    /// The hash of a file's bytes now, read once a run.
    fn hash(&mut self, id: u32) -> u64 {
        self.hash_in(id, None)
    }

    /// [`Store::hash`], taken from `map` where the analysis loaded the file:
    /// those are the bytes it read, already in memory, and hashed once for
    /// every rule that asks. Only a file the map lacks is read again.
    fn hash_in(&mut self, id: u32, map: Option<&SourceMap>) -> u64 {
        let at = id as usize;
        if let Some(Some(known)) = self.hashes.get(at) {
            return *known;
        }
        let name = self.names.get(at).map_or("", String::as_str);
        let path = self.root.join(name);
        let loaded = map
            .filter(|_| !self.overlay.contains_key(&path))
            .and_then(|map| Some(map.get(map.find(name)?)))
            .filter(|file| file.abs_path == path);
        let hash = match loaded {
            Some(file) => file.content_hash(),
            None => {
                crate::profile::work(crate::profile::Work::SourcesReadForLint, 1);
                self.sources.content_hash(&path, &self.overlay)
            }
        };
        // `id` mints a hash slot beside every name.
        self.hashes
            .get_mut(at)
            .into_iter()
            .for_each(|slot| *slot = Some(hash));
        hash
    }

    /// Whether every file a closure node covers still holds the bytes it did.
    /// Each node is asked once a run.
    fn holds(&mut self, node: u32) -> Option<bool> {
        let at = self.nodes.get(node as usize)?;
        if let Some(known) = at.holds {
            return Some(known);
        }
        let own = at.own.clone();
        let children = at.children.clone();
        let holds = own.iter().all(|&(id, was)| self.hash(id) == was)
            && children
                .iter()
                .all(|&child| self.holds(child) == Some(true));
        self.nodes.get_mut(node as usize)?.holds = Some(holds);
        Some(holds)
    }

    /// Every file a node covers, as sorted numbers.
    fn set(&self, node: u32) -> std::rc::Rc<Vec<u32>> {
        self.nodes
            .get(node as usize)
            .map_or_else(std::rc::Rc::default, |at| {
                std::rc::Rc::clone(at.set.get_or_init(|| {
                    let mut set: Vec<u32> = at.own.iter().map(|&(id, _)| id).collect();
                    for &child in &at.children {
                        set.extend(self.set(child).iter().copied());
                    }
                    set.sort_unstable();
                    set.dedup();
                    std::rc::Rc::new(set)
                }))
            })
    }

    /// Adds the node covering exactly `closure`, and answers its number.
    ///
    /// The node names every node of `target`'s dependencies whose files are
    /// all in `closure`, and lists the rest.
    fn node_of(&mut self, session: &Session, target: TargetId, closure: &[u32]) -> u32 {
        let mut covered = vec![false; closure.len()];
        let mut children: Vec<u32> = Vec::new();
        for (dep, _) in session.workspace.dep_edges(target) {
            let Some(&node) = self.held.get(&dep) else {
                continue;
            };
            let set = self.set(node);
            // Both sorted: one pass says whether `set` is inside `closure`,
            // and where.
            let mut at = Vec::with_capacity(set.len());
            let mut i = 0;
            let inside = set.iter().all(|f| {
                while closure.get(i).is_some_and(|c| c < f) {
                    i += 1;
                }
                let found = closure.get(i) == Some(f);
                if found {
                    at.push(i);
                }
                found
            });
            if inside && !children.contains(&node) {
                // `at` holds indices into `closure`, and so into `covered`.
                for i in at {
                    covered.get_mut(i).into_iter().for_each(|c| *c = true);
                }
                children.push(node);
            }
        }
        let mut own = Vec::new();
        for (&f, _) in closure.iter().zip(&covered).filter(|(_, c)| !**c) {
            own.push((f, self.hash_in(f, Some(&session.map))));
        }
        let node = Node::of(own, children, Some(true));
        // Its files are the closure, so no walk works them out again.
        let _ = node.set.set(std::rc::Rc::new(closure.to_vec()));
        self.nodes.push(node);
        u32::try_from(self.nodes.len() - 1).unwrap_or(u32::MAX)
    }

    /// The name a target's record goes by in the index: its label and kind.
    fn name(session: &Session, target: TargetId) -> String {
        format!("{} {}", session.workspace.label(target), target.kind.name())
    }

    /// The key `--explain` prints for a target: the action, the build mode,
    /// this toolchain's version, the target, and the build graph. It names the
    /// record, and one target keeps one key however its sources move.
    fn key(&self, session: &Session, target: TargetId) -> ActionKey {
        let kind = target.kind.name();
        let mut builder = KeyBuilder::new(Action::Lint, self.mode);
        builder.rule_identity(&session.workspace.label(target), kind, &[]);
        builder.input("graph", &self.graph.to_le_bytes());
        builder.finish()
    }

    /// What the last run said about this target, if every file it read still
    /// holds the bytes it read.
    ///
    /// The spans come back pointing into this run's source map: a file the
    /// record names is found by name, or read into the map under it. A name
    /// with no file behind it makes the whole record unusable, and the target
    /// is analysed instead.
    ///
    /// Says nothing: [`Store::reused`] says so when the caller replays it, so
    /// `--explain` lists the targets in the order the report reads them.
    pub fn recall(&mut self, session: &mut Session, target: TargetId) -> Option<Parts> {
        let name = Store::name(session, target);
        let node = self.records.get(&name)?.0;
        self.holds(node)?.then_some(())?;
        let findings = &self.records.get(&name)?.1;
        let mut reader = Reader::after(b"", findings)?;
        let parts = Parts {
            analysis: read_findings(&mut reader, &mut session.map, &self.root)?,
            target: read_findings(&mut reader, &mut session.map, &self.root)?,
        };
        self.held.insert(target, node);
        Some(parts)
    }

    /// `--explain`'s line for a target [`Store::recall`] answered.
    pub fn reused(&self, session: &Session, target: TargetId) {
        self.say(Status::Cached, session, target);
    }

    /// Takes down what this run found, under the closure it read
    /// ([`crate::build::sources::closure_of`]). Written by [`Store::flush`].
    pub fn remember(
        &mut self,
        session: &Session,
        target: TargetId,
        closure: &[PathBuf],
        parts: &Parts,
    ) {
        self.say(Status::Run, session, target);
        let ids: Vec<u32> = closure
            .iter()
            .map(|path| self.id_of_path(session, path))
            .collect();
        let ids = in_order(&ids, self.names.len());
        let mut findings = Vec::new();
        for list in [&parts.analysis, &parts.target] {
            put_u32(&mut findings, list.len() as u32);
            for d in list {
                put_diagnostic(&mut findings, &session.map, d);
            }
        }
        self.pending.push(Pending {
            target,
            closure: ids,
            findings,
        });
    }

    /// Writes what [`Store::remember`] took, into the index beside the records
    /// this run did not replace. A target's node can name its dependencies'
    /// only once theirs exist, so the smallest closures go first: a
    /// dependency's closure is inside its dependent's.
    pub fn flush(&mut self, session: &Session) {
        if self.pending.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_by_key(|p| p.closure.len());
        for p in pending {
            let node = self.node_of(session, p.target, &p.closure);
            self.held.insert(p.target, node);
            self.records
                .insert(Store::name(session, p.target), (node, p.findings));
        }
        let index = self.index();
        crate::profile::work(crate::profile::Work::LintIndexesWritten, 1);
        self.cache.put(&self.index_key(), &index);
    }

    /// The index's bytes: every record whose node is not known to have moved,
    /// and the nodes and files those reach, and no others.
    fn index(&self) -> Vec<u8> {
        let mut records: Vec<(&String, &(u32, Vec<u8>))> = self
            .records
            .iter()
            .filter(|(_, (node, _))| {
                self.nodes
                    .get(*node as usize)
                    .is_some_and(|n| n.holds != Some(false))
            })
            .collect();
        records.sort_by(|a, b| a.0.cmp(b.0));
        // Reached from a record. A child comes before its parent, so one walk
        // down from the last node marks them all.
        let mut reached = vec![false; self.nodes.len()];
        for (_, (node, _)) in &records {
            reached
                .get_mut(*node as usize)
                .into_iter()
                .for_each(|r| *r = true);
        }
        let mut number = vec![u32::MAX; self.nodes.len()];
        for at in (0..self.nodes.len()).rev() {
            if reached.get(at) != Some(&true) {
                continue;
            }
            for &child in self.nodes.get(at).map_or(&[][..], |n| &n.children[..]) {
                reached
                    .get_mut(child as usize)
                    .into_iter()
                    .for_each(|r| *r = true);
            }
        }
        let mut files: crate::hash::Map<(u32, u64), u32> = crate::hash::Map::default();
        let mut file_list = Vec::new();
        let mut nodes = Vec::new();
        let mut count = 0u32;
        for (at, node) in self.nodes.iter().enumerate() {
            if reached.get(at) != Some(&true) {
                continue;
            }
            number.get_mut(at).into_iter().for_each(|n| *n = count);
            count += 1;
            put_u32(&mut nodes, node.own.len() as u32);
            for file in &node.own {
                let next = files.len() as u32;
                let file_number = *files.entry(*file).or_insert_with(|| {
                    file_list.push(*file);
                    next
                });
                put_u32(&mut nodes, file_number);
            }
            put_u32(&mut nodes, node.children.len() as u32);
            for &child in &node.children {
                put_u32(
                    &mut nodes,
                    number.get(child as usize).copied().unwrap_or(u32::MAX),
                );
            }
        }
        let mut out = FORMAT.to_vec();
        put_u32(&mut out, file_list.len() as u32);
        for (id, hash) in file_list {
            put_text(
                &mut out,
                self.names.get(id as usize).map_or("", String::as_str),
            );
            put_u64(&mut out, hash);
        }
        put_u32(&mut out, count);
        out.extend_from_slice(&nodes);
        put_u32(&mut out, records.len() as u32);
        for (name, (node, findings)) in records {
            put_text(&mut out, name);
            put_u32(
                &mut out,
                number.get(*node as usize).copied().unwrap_or(u32::MAX),
            );
            put_u32(&mut out, findings.len() as u32);
            out.extend_from_slice(findings);
        }
        let sum = checksum(&out);
        put_u64(&mut out, sum);
        out
    }

    /// `--explain`'s line for one target: what became of it, and the key.
    ///
    /// The same fields the build's transcript uses, with `-` where a build
    /// writes the platform: a lint asks one question of a target's whole
    /// closure whatever that target is built for.
    fn say(&self, status: Status, session: &Session, target: TargetId) {
        if !self.explain {
            return;
        }
        crate::build::cache::explain_without_platform(
            true,
            status,
            Action::Lint,
            &session.workspace.label(target),
            &self.key(session, target),
        );
    }
}

impl Node {
    fn of(own: Vec<(u32, u64)>, children: Vec<u32>, holds: Option<bool>) -> Node {
        Node {
            own,
            children,
            holds,
            set: std::cell::OnceCell::new(),
        }
    }
}

/// `ids`, each a name's number and so below `names`, in order and each once.
///
/// Marked in a bitset of every name and read back in order. A closure names a
/// large share of the files the store knows, so one pass over a bit per name
/// costs less than sorting the closure.
fn in_order(ids: &[u32], names: usize) -> Vec<u32> {
    let mut words = vec![0u64; names.div_ceil(64)];
    for &id in ids {
        let word = words.get_mut(id as usize / 64);
        word.into_iter().for_each(|w| *w |= 1 << (id % 64));
    }
    let mut out = Vec::with_capacity(ids.len());
    for (base, mut word) in (0u32..).step_by(64).zip(words) {
        while word != 0 {
            out.push(base | word.trailing_zeros());
            word &= word - 1;
        }
    }
    out
}

/// The hash the index ends with, over every byte before it, so that an index
/// a crash cut short or a disk garbled reads as no index at all.
fn checksum(bytes: &[u8]) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = crate::hash::FxHasher::default();
    hasher.write(bytes);
    hasher.finish()
}

// ---------------------------------------------------------------------------
// The encoding
// ---------------------------------------------------------------------------

pub(crate) fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

/// Length-prefixed rather than delimited: a message, a note and a fix are all
/// prose a diagnostic wrote, and any delimiter one of them may hold is one an
/// escape rule would then have to be right about.
pub(crate) fn put_text(out: &mut Vec<u8>, text: &str) {
    put_u32(out, text.len() as u32);
    out.extend_from_slice(text.as_bytes());
}

fn put_optional(out: &mut Vec<u8>, text: Option<&String>) {
    match text {
        Some(text) => {
            out.push(1);
            put_text(out, text);
        }
        None => out.push(0),
    }
}

/// A span, with its file named rather than numbered: a [`FileId`] is an index
/// into one process's source map and means nothing in the next one.
pub(crate) fn put_span(out: &mut Vec<u8>, map: &SourceMap, span: Span) {
    put_text(
        out,
        if span.is_none() {
            ""
        } else {
            map.name(span.file)
        },
    );
    put_u32(out, span.start);
    put_u32(out, span.end);
}

pub(crate) fn put_diagnostic(out: &mut Vec<u8>, map: &SourceMap, d: &Diagnostic) {
    put_diagnostic_with(out, d, &mut |out, span| put_span(out, map, span));
}

/// [`put_diagnostic`], with each span written by `put_span`. `buri test`'s
/// build records write theirs relative to the tokens around them.
pub(crate) fn put_diagnostic_with(
    out: &mut Vec<u8>,
    d: &Diagnostic,
    put_span: &mut dyn FnMut(&mut Vec<u8>, Span),
) {
    out.push(match d.severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    });
    put_text(out, &d.message);
    put_span(out, d.span);
    put_optional(out, d.label.as_ref());
    put_optional(out, d.expected.as_ref());
    put_optional(out, d.actual.as_ref());
    put_u32(out, d.notes.len() as u32);
    for note in &d.notes {
        put_text(out, note);
    }
    put_optional(out, d.fix.as_ref());
    put_u32(out, d.secondary_spans.len() as u32);
    for secondary in &d.secondary_spans {
        put_span(out, secondary.span);
        put_text(out, &secondary.label);
    }
    put_optional(out, d.code.as_ref());
    put_u32(out, d.edits.len() as u32);
    for edit in &d.edits {
        put_span(out, edit.at);
        put_text(out, &edit.replacement);
    }
}

/// A cursor over a record. Every read is fallible and none of them panics: the
/// bytes came off a disk, and a truncated file has to read as a miss.
///
/// `buri test` reads its build records with it too (`commands/test.rs`).
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    /// A cursor past `format`, for a record that starts with it.
    pub(crate) fn after(format: &[u8], bytes: &'a [u8]) -> Option<Reader<'a>> {
        (bytes.get(..format.len()) == Some(format)).then_some(Reader {
            bytes,
            at: format.len(),
        })
    }

    /// Whether every byte has been read.
    fn at_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(count)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    pub(crate) fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    pub(crate) fn text(&mut self) -> Option<String> {
        let length = self.u32()? as usize;
        String::from_utf8(self.take(length)?.to_vec()).ok()
    }

    fn optional(&mut self) -> Option<Option<String>> {
        match self.byte()? {
            0 => Some(None),
            1 => Some(Some(self.text()?)),
            _ => None,
        }
    }
}

/// The file a recorded name stands for in this run's source map, reading it in
/// if nothing has yet.
///
/// `None` for a name with no file behind it — an embedded standard library
/// module, or one generated from a schema — which is what makes such a record
/// unusable rather than silently misplaced.
pub(crate) fn place(map: &mut SourceMap, root: &Path, name: &str) -> Option<FileId> {
    if name.is_empty() {
        return Some(FileId::NONE);
    }
    if let Some(id) = map.find(name) {
        return Some(id);
    }
    map.load(name, &root.join(name)).ok()
}

pub(crate) fn read_span(reader: &mut Reader, map: &mut SourceMap, root: &Path) -> Option<Span> {
    let name = reader.text()?;
    let file = place(map, root, &name)?;
    let start = reader.u32()?;
    let end = reader.u32()?;
    Some(Span { file, start, end })
}

fn read_findings(reader: &mut Reader, map: &mut SourceMap, root: &Path) -> Option<Vec<Diagnostic>> {
    let count = reader.u32()?;
    let mut out = Vec::new();
    for _ in 0..count {
        out.push(read_diagnostic(reader, map, root)?);
    }
    Some(out)
}

pub(crate) fn read_diagnostic(
    reader: &mut Reader,
    map: &mut SourceMap,
    root: &Path,
) -> Option<Diagnostic> {
    read_diagnostic_with(reader, &mut |reader| read_span(reader, map, root))
}

/// The inverse of [`put_diagnostic_with`], with each span read by `read_span`.
pub(crate) fn read_diagnostic_with(
    reader: &mut Reader,
    read_span: &mut dyn FnMut(&mut Reader) -> Option<Span>,
) -> Option<Diagnostic> {
    let severity = match reader.byte()? {
        0 => Severity::Error,
        1 => Severity::Warning,
        2 => Severity::Note,
        _ => return None,
    };
    let message = reader.text()?;
    let span = read_span(reader)?;
    let label = reader.optional()?;
    let expected = reader.optional()?;
    let actual = reader.optional()?;
    let mut notes = Vec::new();
    for _ in 0..reader.u32()? {
        notes.push(reader.text()?);
    }
    let fix = reader.optional()?;
    let mut secondary_spans = Vec::new();
    for _ in 0..reader.u32()? {
        let span = read_span(reader)?;
        secondary_spans.push(SecondarySpan {
            span,
            label: reader.text()?,
        });
    }
    let code = reader.optional()?;
    let mut edits = Vec::new();
    for _ in 0..reader.u32()? {
        let at = read_span(reader)?;
        edits.push(Edit {
            at,
            replacement: reader.text()?,
        });
    }
    Some(Diagnostic {
        severity,
        message,
        span,
        label,
        expected,
        actual,
        notes,
        fix,
        secondary_spans,
        code,
        edits,
        // Not stored: the rendered fields are ordinary strings by now, and the
        // template is read only by a debug invariant about the emission site.
        template: None,
        syntax: false,
        sections: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_order_sorts_and_drops_repeats() {
        let cases: [(&[u32], usize); 5] = [
            (&[], 0),
            (&[0], 1),
            (&[63, 64, 0, 64, 1], 65),
            (&[200, 7, 7, 128, 127, 3], 201),
            (&[5, 4, 3, 2, 1, 0, 0], 6),
        ];
        for (ids, names) in cases {
            let mut sorted = ids.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(in_order(ids, names), sorted, "{ids:?}");
        }
    }

    /// A map with one file, and a scratch directory holding that file, so that
    /// `place` can find it by name the way a second run would.
    fn one_file() -> (SourceMap, PathBuf, FileId) {
        let root = std::env::temp_dir().join(format!("buri-lint-record-{}", std::process::id()));
        let _ = std::fs::create_dir_all(root.join("lib/money"));
        let text = "export fn cents(): I64 { 1 }\n";
        let _ = std::fs::write(root.join("lib/money/unit.buri"), text);
        let mut map = SourceMap::new();
        let id = map.add(
            "lib/money/unit.buri",
            root.join("lib/money/unit.buri"),
            text.to_string(),
        );
        (map, root, id)
    }

    /// Every field of a diagnostic survives the round trip, including the ones
    /// a rule fills in only sometimes.
    ///
    /// The claim the whole file rests on is that a cached finding prints what a
    /// fresh one prints, and what a finding prints is these fields — so a field
    /// added above and forgotten here fails on the next line.
    #[test]
    fn a_finding_survives_the_round_trip() {
        let (mut map, root, id) = one_file();
        let d = Diagnostic {
            severity: Severity::Warning,
            message: "`cents` is imported but not used".to_string(),
            span: Span::new(id, 7, 12),
            label: Some("this import".to_string()),
            expected: Some("`Str`".to_string()),
            actual: Some("`Cents`".to_string()),
            notes: vec![
                "one note".to_string(),
                "a note\nwith a newline in it".to_string(),
            ],
            fix: Some("remove the import".to_string()),
            secondary_spans: vec![SecondarySpan {
                span: Span::new(id, 0, 4),
                label: "declared here".to_string(),
            }],
            code: Some("unused-import".to_string()),
            edits: vec![Edit {
                at: Span::new(id, 0, 29),
                replacement: String::new(),
            }],
            template: None,
            syntax: false,
            sections: None,
        };

        let mut bytes = Vec::new();
        put_u32(&mut bytes, 1);
        put_diagnostic(&mut bytes, &map, &d);
        let mut reader = Reader::after(b"", &bytes).expect("a reader");
        let back = read_findings(&mut reader, &mut map, &root).expect("the record reads");

        let one = back.first().expect("one finding");
        assert_eq!(one.severity, d.severity);
        assert_eq!(one.message, d.message);
        assert_eq!(one.span, d.span);
        assert_eq!(one.label, d.label);
        assert_eq!(one.expected, d.expected);
        assert_eq!(one.actual, d.actual);
        assert_eq!(one.notes, d.notes);
        assert_eq!(one.fix, d.fix);
        assert_eq!(one.code, d.code);
        assert_eq!(one.edits.len(), 1);
        assert_eq!(one.edits.first().map(|e| e.at), Some(Span::new(id, 0, 29)));
        assert_eq!(one.secondary_spans.len(), 1);
        assert_eq!(
            one.secondary_spans.first().map(|s| s.label.clone()),
            Some("declared here".to_string())
        );
        // The renderings are the same string, which is the claim the fields
        // above are only evidence for.
        assert_eq!(map.render(one, false), map.render(&d, false));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A span with no location keeps having none: its file is written as the
    /// empty name rather than as an index nothing in the next run minted.
    #[test]
    fn a_span_with_no_location_survives() {
        let (mut map, root, _) = one_file();
        let d = Diagnostic::error(Span::NONE, "in no file at all");
        let mut bytes = Vec::new();
        put_u32(&mut bytes, 1);
        put_diagnostic(&mut bytes, &map, &d);
        let mut reader = Reader::after(b"", &bytes).expect("a reader");
        let back = read_findings(&mut reader, &mut map, &root).expect("the record reads");
        assert!(back.first().is_some_and(|d| d.span.is_none()));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A record cut short reads as a miss, at any length. The decoder is
    /// pointed at every prefix of a real record.
    #[test]
    fn a_truncated_record_reads_as_a_miss() {
        let (mut map, root, id) = one_file();
        let d = Diagnostic::error(Span::new(id, 0, 4), "something");
        let mut bytes = Vec::new();
        put_u32(&mut bytes, 1);
        put_diagnostic(&mut bytes, &map, &d);

        for length in 0..bytes.len() {
            let Some(prefix) = bytes.get(..length) else {
                continue;
            };
            let read =
                Reader::after(b"", prefix).and_then(|mut r| read_findings(&mut r, &mut map, &root));
            assert!(
                read.is_none(),
                "a record truncated to {length} bytes was read"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}
