//! The JavaScript backend, and the first implementor of [`Backend`].
//!
//! `generate` turns the middle end's tree into the JavaScript AST that
//! `javascript` prints and minifies, and `intrinsics` supplies the bodies of
//! the operations the standard library declares without one. `runtime.js` is
//! the hand-written half, next to the code that emits calls into it.
//!
//! There is no `backend-js` cargo feature. This backend is always compiled in:
//! it needs nothing, it is what `driver::host_platform` still returns, and a
//! feature whose only possible value is "on" is a flag nobody should have to
//! read.

pub mod crossing;
pub mod generate;
mod ident;
pub mod intrinsics;
pub mod javascript;
pub mod park;
#[cfg(test)]
mod runtime_text;

use crate::compiler::backend::{Backend, Emitted, Options, Profile};
use crate::compiler::middle::monomorphize::Program;
use crate::compiler::semantics::types::Tables;
use crate::diagnostics::{Diagnostic, Diagnostics};

/// The hand-written half of the JavaScript backend. Every global in it is
/// `$`-prefixed so the minifier can rename it and drop what a program does not
/// reach.
pub fn runtime_source() -> &'static str {
    include_str!("runtime.js")
}

/// Emits one ES module per program.
///
/// Stateless — the `&mut self` on [`Backend::emit`] is there for the backend
/// that needs it (an LLVM `Context` is not `Sync` and owns everything built
/// inside it), and a signature that fits the hardest implementor is cheaper
/// than one the hardest implementor has to work around.
#[derive(Default)]
pub struct Js;

impl Backend for Js {
    fn name(&self) -> &'static str {
        "js"
    }

    /// A constant, and this is the one backend for which that is honest. The
    /// bytes depend on the emitter, the minifier and `runtime.js`, all three of
    /// which are inside this executable and move only when its version does. An
    /// LLVM backend cannot say this: `llvm-sys` links against whatever
    /// `llvm-config` found at build time, so two `buri` binaries with identical
    /// Rust source can have different LLVM underneath.
    fn identity(&self) -> String {
        String::from("runtime+minifier in-tree")
    }

    /// JavaScript has one thread and no count.
    fn forks_read_shared_mask(&self) -> bool {
        false
    }

    /// One bundle, and no units to share anything between.
    fn shared_unit(&self) -> Option<&'static str> {
        None
    }

    /// One bundle, so nothing is named from another unit.
    fn reads_linkage(&self) -> bool {
        false
    }

    /// One bundle, emitted from the monomorphized tree.
    fn declared(
        &self,
        _: &crate::compiler::middle::ir::Program,
        _: &Tables,
    ) -> Option<
        crate::compiler::semantics::layered::Dense<
            crate::compiler::semantics::types::FuncIdx,
            String,
        >,
    > {
        None
    }

    /// Which intrinsics this backend has no body for, asked of the program
    /// rather than accumulated as a side effect of a failed emission.
    ///
    /// The distinction is what makes the answer useful: a program can be told
    /// what is missing *before* a backend spends time on it, rather than only
    /// after it has tried.
    ///
    /// A key a platform's `js` file implements counts when this build hands
    /// its entry to no such file, which a call through `$buri$host` would
    /// otherwise find undefined at run time.
    fn missing_intrinsics(&self, program: &Program, tables: &Tables) -> Vec<String> {
        let mut missing =
            generate::check_intrinsics(&generate::unimplemented_intrinsics(program, tables));
        missing.extend(crate::compiler::backend::unsupplied(program));
        missing.sort();
        missing.dedup();
        missing
    }

    fn emit(
        &mut self,
        program: &Program,
        tables: &Tables,
        opts: &Options,
    ) -> Result<Vec<Emitted>, Diagnostics> {
        self.emit_with(program, tables, opts.profile, true)
    }
}

impl Js {
    /// [`Backend::emit`] for a test bundle: the same program, printed without
    /// the minifier's passes. A test bundle is written, run once and thrown
    /// away, so folding, dead-code elimination and mangling buy it nothing and
    /// cost seconds on a large repository. Every artifact a build writes still
    /// goes through [`Backend::emit`].
    pub fn emit_unminified(
        &self,
        program: &Program,
        tables: &Tables,
        profile: Profile,
    ) -> Result<Vec<Emitted>, Diagnostics> {
        self.emit_with(program, tables, profile, false)
    }

    fn emit_with(
        &self,
        program: &Program,
        tables: &Tables,
        profile: Profile,
        minify: bool,
    ) -> Result<Vec<Emitted>, Diagnostics> {
        Ok(self.generate(program, tables, profile, minify)?.render())
    }

    /// The program's JavaScript, generated and not yet minified or printed:
    /// [`Backend::emit`] up to the step a build can take from its cache
    /// ([`Generated::key`]). `minify` is false for a test bundle
    /// ([`Js::emit_unminified`]).
    pub fn generate(
        &self,
        program: &Program,
        tables: &Tables,
        profile: Profile,
        minify: bool,
    ) -> Result<Generated, Diagnostics> {
        let missing = self.missing_intrinsics(program, tables);
        if !missing.is_empty() {
            // JavaScript has every runtime feature, so the networking and
            // cryptography causes never claim a key here.
            return Err(crate::compiler::backend::refusals(
                &missing,
                program,
                (true, true),
                &|keys| crate::compiler::backend::no_implementation(self.name(), keys),
            ));
        }
        let out = generate::generate_with(program, tables, profile, minify && profile.pretty());
        if !out.waits.is_empty() {
            let mut diags = Diagnostics::new();
            for span in out.waits {
                diags.push(Diagnostic::templated("answer-waits", span));
            }
            return Err(diags);
        }
        let generate::Output {
            stmts,
            roots,
            chunks,
            places,
            ..
        } = out;
        let places = javascript::Places {
            of: places,
            sites: program.sites.clone(),
        };
        // Dead code goes here rather than in `render`, so that the key hashes
        // only what survives it: most of the functions a program declares
        // don't. Test bundles (`!minify`) skip DCE to keep `buri test` compile
        // cost minimal while still using the pre-stripped runtime and compact
        // line-per-declaration printing.
        let live = |stmts: Vec<javascript::Stmt>, roots: &[String]| {
            if minify {
                javascript::eliminate_dead(stmts, roots)
            } else {
                stmts
            }
        };
        let stmts = live(stmts, &roots);
        let chunks = chunks
            .into_iter()
            .map(|c| (live(c.stmts, &c.roots), c.roots))
            .collect();
        Ok(Generated {
            stmts,
            roots,
            chunks,
            places,
            hashes: None,
            release: profile == Profile::Release,
            minify,
        })
    }
}

/// A program's JavaScript as [`Js::generate`] leaves it: the statements of the
/// module and of each `core/lazy` chunk, the dead ones dropped
/// ([`javascript::eliminate_dead`]) when they're to be minified, and everything
/// else [`Generated::render`] reads to minify and print them.
///
/// Rendering reads nothing beyond these fields and this executable, so two
/// with the same [`Generated::key`] render the same bytes. A build keeps what
/// it rendered under that key, and an edit that leaves a program's generated
/// code as it was renders it no more.
pub struct Generated {
    stmts: Vec<javascript::Stmt>,
    /// Names the minifier must not rename.
    roots: Vec<String>,
    chunks: Vec<(Vec<javascript::Stmt>, Vec<String>)>,
    places: javascript::Places,
    /// Each function's hash, by position in the module and then in each
    /// chunk, once [`Generated::key`] has taken them: the minifier groups
    /// twins by them rather than walking each body again.
    hashes: Option<Vec<Vec<u64>>>,
    release: bool,
    minify: bool,
}

impl Generated {
    /// A hash of everything [`Generated::render`] reads, for a key in a
    /// cache that outlives the process: what this executable makes of it is
    /// the rest of the key, and the caller adds that.
    ///
    /// Every field goes in, with two spelled out:
    ///
    /// - a runtime declaration ([`javascript::Stmt::RawDecl`]) by its name,
    ///   since its text is this executable's and the profile, in the key,
    ///   chooses between the pretty and the compact copy.
    /// - each place as the file, line and column an abort names, beside
    ///   which of the others it is the same span as. The minifier merges two
    ///   twins only when their spans are equal, and prints only the place. A
    ///   span's file number and offsets are this process's, and an edit above
    ///   a function moves them without moving the place when the file isn't
    ///   sited. Only the places of functions the statements declare go in:
    ///   rendering looks up no others.
    ///
    /// A function goes in as its name and a hash of the rest, which
    /// [`Generated::render`] reads back for the minifier.
    pub fn key(&mut self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let mut h = KeyHasher::default();
        (self.release, self.minify).hash(&mut h);
        // The rest of a function, as a word. Taken on the crate's workers
        // when there are enough functions: it walks every body.
        let digest = |s: &javascript::Stmt| match s {
            javascript::Stmt::Func {
                params,
                body,
                is_async,
                ..
            } => {
                let mut f = KeyHasher::default();
                (params, body, is_async).hash(&mut f);
                f.finish()
            }
            _ => 0,
        };
        let digests = |stmts: &[javascript::Stmt]| -> Vec<u64> {
            let functions = stmts
                .iter()
                .filter(|s| matches!(s, javascript::Stmt::Func { .. }))
                .count();
            if javascript::worth_workers(functions) {
                crate::parallel::map(stmts.len(), |i| stmts.get(i).map_or(0, digest))
            } else {
                stmts.iter().map(digest).collect()
            }
        };
        let mut hashes = Vec::with_capacity(self.chunks.len().saturating_add(1));
        let mut stmts = |h: &mut KeyHasher, stmts: &[javascript::Stmt]| {
            let digests = digests(stmts);
            stmts.len().hash(h);
            for (s, &digest) in stmts.iter().zip(&digests) {
                match s {
                    javascript::Stmt::RawDecl(decl) => {
                        h.write_u8(0);
                        decl.name.hash(h);
                    }
                    javascript::Stmt::Func { name, .. } => {
                        h.write_u8(2);
                        name.hash(h);
                        h.word(digest);
                    }
                    other => {
                        h.write_u8(1);
                        other.hash(h);
                    }
                }
            }
            hashes.push(digests);
        };
        stmts(&mut h, &self.stmts);
        self.roots.hash(&mut h);
        self.chunks.len().hash(&mut h);
        for (chunk, roots) in &self.chunks {
            stmts(&mut h, chunk);
            roots.hash(&mut h);
        }
        self.hashes = Some(hashes);
        let mut named: Vec<(&String, &Vec<crate::diagnostics::Span>)> =
            std::iter::once(&self.stmts)
                .chain(self.chunks.iter().map(|(chunk, _)| chunk))
                .flatten()
                .filter_map(|s| match s {
                    javascript::Stmt::Func { name, .. } => self.places.of.get_key_value(name),
                    _ => None,
                })
                .collect();
        named.sort_unstable_by_key(|(name, _)| *name);
        named.dedup_by_key(|(name, _)| *name);
        let mut seen: crate::hash::Map<crate::diagnostics::Span, usize> =
            crate::hash::Map::default();
        named.len().hash(&mut h);
        for (name, spans) in named {
            name.hash(&mut h);
            spans.len().hash(&mut h);
            for span in spans {
                let next = seen.len();
                let same = *seen.entry(*span).or_insert(next);
                same.hash(&mut h);
                self.places.sites.line_col(*span).hash(&mut h);
            }
        }
        h.finish()
    }

    /// Minifies and prints the module and its chunks: unit zero is the
    /// artifact and the rest are its `core/lazy` chunks, in the order
    /// `middle::chunks` numbered them — which is the order `$lazy(n)` asks
    /// for them in and the order the build system names the files by. Nearly
    /// every program has exactly the one.
    pub fn render(self) -> Vec<Emitted> {
        let Generated {
            stmts,
            roots,
            chunks,
            places,
            hashes,
            release,
            minify,
        } = self;
        // Debug builds stay readable: the names are what make a stack trace
        // useful, and `--release` is where size matters.
        let render = |mut stmts: Vec<javascript::Stmt>, roots: &[String], unit: usize| {
            if !minify {
                javascript::lower_places(&mut stmts, &places);
                return javascript::print_module_lines(stmts).into_bytes();
            }
            let hashes = hashes.as_ref().and_then(|h| h.get(unit)).map(Vec::as_slice);
            let stmts = javascript::minify_live(stmts, roots, release, &places, hashes);
            javascript::print_module(stmts, !release).into_bytes()
        };
        // No unit carries a key: the build keys a JavaScript program by its
        // generated code ([`Generated::key`]) and never reads one here, so
        // hashing every byte printed was work nothing used.
        let mut emitted = Vec::with_capacity(chunks.len().saturating_add(1));
        emitted.push(Emitted {
            name: String::from("main.mjs"),
            key: None,
            bytes: render(stmts, &roots, 0),
        });
        for (n, (chunk, roots)) in chunks.into_iter().enumerate() {
            emitted.push(Emitted {
                name: format!("chunk.{n}.mjs"),
                key: None,
                bytes: render(chunk, &roots, n.saturating_add(1)),
            });
        }
        emitted
    }
}

/// [`Generated::key`]'s hasher: a folded multiply, a word at a time.
///
/// Not cryptographic, and it needn't be: nobody chooses generated code to
/// collide, and a chance collision is about 2^-64 per pair of programs. SHA-256
/// over the tree cost a cold build more than half a billion instructions.
///
/// Each call is one word, or a slice's length and then its bytes a word at a
/// time, so the words decode back to the calls `Hash` made, and those to the
/// value: two values that hash alike made the same calls. Only this executable
/// reads the encoding, so `Hash`'s, which one compiler keeps the same, is
/// encoding enough. Packing the small calls into fewer words cost more than
/// it saved.
struct KeyHasher(u64);

const K0: u64 = 0x9e37_79b9_7f4a_7c15;
const K1: u64 = 0x94d0_49bb_1331_11eb;

impl Default for KeyHasher {
    fn default() -> KeyHasher {
        KeyHasher(K0)
    }
}

impl KeyHasher {
    /// Folds the high and low halves of the product in.
    #[inline]
    fn word(&mut self, w: u64) {
        let p = u128::from(self.0 ^ w).wrapping_mul(u128::from(K1));
        self.0 = (p as u64) ^ ((p >> 64) as u64);
    }
}

impl std::hash::Hasher for KeyHasher {
    fn write(&mut self, bytes: &[u8]) {
        self.word(bytes.len() as u64);
        let (words, tail) = bytes.as_chunks::<8>();
        for w in words {
            self.word(u64::from_le_bytes(*w));
        }
        // Overlapping loads rather than a copy into a padded word: the length
        // is already in, so they still tell every tail apart.
        if let (Some(lo), Some(hi)) = (tail.first_chunk::<4>(), tail.last_chunk::<4>()) {
            let (lo, hi) = (u32::from_le_bytes(*lo), u32::from_le_bytes(*hi));
            self.word(u64::from(lo) | (u64::from(hi) << 32));
        } else if let (Some(&first), Some(&last)) = (tail.first(), tail.last()) {
            let middle = tail.get(tail.len() >> 1).copied().unwrap_or(0);
            self.word(u64::from(first) | (u64::from(middle) << 8) | (u64::from(last) << 16));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.word(u64::from(n));
    }

    fn write_u16(&mut self, n: u16) {
        self.word(u64::from(n));
    }

    fn write_u32(&mut self, n: u32) {
        self.word(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.word(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.word(n as u64);
    }

    fn write_isize(&mut self, n: isize) {
        self.word(n as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}
