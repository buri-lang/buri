//! `buri build` and `buri run`.
//!
//! Artifacts land in `.buri/out/<platform>/<package>/<artifact>`, where
//! `<artifact>` is the package's directory name unless the output overrides it
//! with `artifact_name`. Tags are not in the path, because they are not in the
//! cache key: a tag decides whether a build is permitted, never what it
//! produces.

use crate::build::buildfile::{Output, OutputPlatform, PlatformRule};
use crate::build::cache::{hash_bytes, Action, ActionKey, Cache, KeyBuilder};
use crate::build::link::{self, replace_with};
use crate::build::runtime_cross;
use crate::build::session::Session;
use crate::build::workspace::{PackageId, Rule, RuleKind, TargetId, Workspace};
use crate::commands::arguments::Flags;
use crate::compiler::backend::runtime_native;
use crate::compiler::backend::{
    self, Emitted, LinkOptions, Options as BackendOptions, Profile, Target, Units,
};
use crate::compiler::middle;
use crate::compiler::middle::monomorphize;
use crate::compiler::middle::{ir, layout, lower};
use crate::compiler::modules::Unit;
use crate::compiler::semantics::types::{FuncIdx, Tables};
use crate::diagnostics::{Diagnostic, Diagnostics, Span};
use std::path::{Path, PathBuf};

pub struct Artifact {
    pub target: TargetId,
    pub path: PathBuf,
    pub bytes: usize,
    pub cached: bool,
}

/// Builds one target for one output, returning the artifact's path.
///
/// A repository platform's `assets` land beside the artifact on every build,
/// cached or not: they are files the platform ships, copied as they are.
pub fn build_target(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
) -> Result<Artifact, Diagnostics> {
    let built = match prepare_output(session, target, output, flags) {
        Prepared::Done(done) => done,
        Prepared::Front(front) => {
            let analysis = crate::compiler::driver::analyze(
                Some(&session.workspace),
                &mut session.map,
                &mut session.parsed,
                &front.unit,
            );
            let share = analysis.whole();
            finish_output(session, target, output, flags, front, (&analysis, &share))
        }
    }?;
    link_out_symlink(session, output);
    with_assets(session, target, output, built)
}

/// An artifact with its platform's assets beside it ([`copy_assets`]), or the
/// copy that failed.
pub fn with_assets(
    session: &Session,
    target: TargetId,
    output: &Output,
    built: Artifact,
) -> Result<Artifact, Diagnostics> {
    let mut diagnostics = Diagnostics::new();
    if !copy_assets(session, target, output, &mut diagnostics) {
        return Err(diagnostics);
    }
    Ok(built)
}

/// One output's build as far as it goes without its program: the answer, when
/// the policy refuses it or the cache holds it, or what is left to do once the
/// entry is loaded.
///
/// Apart from [`finish_output`] because the two need different things. This reads
/// the session and the cache, loading mints file ids in the session's map, and
/// what follows the load needs neither, so `buri build` runs it on any thread
/// while one thread loads the next program. `build_target` is the three in a
/// row.
pub enum Prepared {
    Done(Result<Artifact, Diagnostics>),
    Front(Box<Front>),
}

/// An output whose program is still to be checked and compiled.
pub struct Front {
    /// What to load: the target, for the output's platform, at its entry.
    pub unit: Unit,
    diagnostics: Diagnostics,
    cache: Cache,
    path: PathBuf,
    rest: Rest,
}

impl Front {
    /// Whether its linker waits for a cross runtime still being built
    /// ([`runtime_cross::building`]).
    pub fn waits_for_cross(&self) -> bool {
        matches!(self.rest, Rest::Cross)
    }
}

/// What a [`Front`] does once it has its program.
#[expect(
    clippy::large_enum_variant,
    reason = "only ever inside a boxed `Front`, so the size is paid once per output"
)]
enum Rest {
    /// A JavaScript artifact, filed under `key` and under `located`, its
    /// second key ([`located_key`]), once worked out.
    Js {
        key: ActionKey,
        located: Option<ActionKey>,
    },
    /// A native one, with its linker.
    Native(Linker),
    /// A native one for a cross target whose runtime is still being built:
    /// its linker, and so its record's key, are worked out once that build
    /// is done, after the program is checked.
    Cross,
}

/// The program an output builds from: its target, for its platform, entered
/// where it names. `Some` platform: a build is the per-output check. See
/// `Unit::platform`.
fn entry_unit(target: TargetId, output: &Output) -> Unit {
    let entry = output
        .handler_pairs()
        .into_iter()
        .next()
        .map_or_else(|| output.entry_name().to_string(), |(_, f)| f);
    Unit {
        target: Some(target),
        platform: Some(output.platform()),
        entry: Some(entry),
        with_tests: false,
    }
}

/// Every `assets` file of the platform an output names, copied into the
/// output's directory at its own path. Answers whether every one landed.
///
/// A bundled platform's assets are embedded in the toolchain, as its build
/// file is; a repository platform's are read from its package.
fn copy_assets(
    session: &Session,
    target: TargetId,
    output: &Output,
    diagnostics: &mut Diagnostics,
) -> bool {
    let rule = platform_rule(output);
    let into = artifact_dir(session, target, output);
    for asset in &rule.assets {
        let destination = into.join(&asset.value);
        crate::build::create_parent(&destination);
        let copied = match &output.custom {
            Some(custom) => {
                let source = session
                    .workspace
                    .package(custom.platform.package)
                    .dir
                    .join(&asset.value);
                std::fs::read(source).and_then(|bytes| write_output(&destination, &bytes))
            }
            None => write_output(
                &destination,
                crate::build::platforms::file(output.platform().bundled(), &asset.value).as_bytes(),
            ),
        };
        if let Err(e) = copied {
            diagnostics.push(
                Diagnostic::templated("unknown-source", asset.span)
                    .with_bind("source", asset.value.as_str())
                    .with_bind("field", "assets")
                    .with_note(format!("copying it failed: {e}")),
            );
            return false;
        }
    }
    true
}

/// The rule of the platform an output names: a bundled one's, embedded in the
/// toolchain, or a repository platform's.
pub fn platform_rule(output: &Output) -> &PlatformRule {
    match &output.custom {
        Some(custom) => &custom.platform.rule,
        None => crate::build::platforms::bundled(output.platform().bundled()),
    }
}

/// Whether an output is a page: its platform ships an `index.html` beside
/// every entry, which `buri run` serves instead of starting the entry.
pub fn is_page(output: &Output) -> bool {
    platform_rule(output).assets.iter().any(|a| a.value == PAGE)
}

/// The document `buri run` serves an output's directory by.
pub const PAGE: &str = "index.html";

/// [`Prepared`]: the checks the graph answers, then the cache.
pub fn prepare_output(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
) -> Prepared {
    let mut diagnostics = Diagnostics::new();
    let platform = output.platform();

    // Every check the graph can answer before a line is compiled.
    check_policy(session, target, &output.output_platform(), &mut diagnostics);
    if diagnostics.has_errors() {
        return Prepared::Done(Err(diagnostics));
    }

    // "Is there a linker and an object file at the end of this?" — not "is
    // this the JavaScript platform". A WEB output is JavaScript, so it takes
    // the branch below with `Js` rather than this one.
    if platform.is_native() {
        // The native path is reachable exactly when there is something to
        // reach: a backend compiled in for this target and profile, a runtime
        // archive for this host, and a host that can link the platform asked
        // for. Until all three hold, [`native_gap`] is the refusal — and it
        // names *which* of the three, because the one sentence the three used
        // to share was false on two of them.
        match native_gap(target_of(output), profile_of(flags)) {
            None => return prepare_native(session, target, output, flags, diagnostics),
            Some(gap) => {
                diagnostics.push(no_native_artifact(&gap, output.span));
                return Prepared::Done(Err(diagnostics));
            }
        }
    }

    // The key covers everything that can affect the artifact, so a hit means
    // the compiler has nothing to do.
    let key = action_key(session, target, output, flags, Action::Link);
    let path = artifact_path(session, target, output);
    let cache = Cache::open(&session.root);
    explain_closure(session, target, output, flags);
    let explain_link = |status: crate::build::cache::Status| {
        crate::build::cache::explain(
            flags.explain,
            status,
            Action::Link,
            &session.workspace.label(target),
            &output.platform_label(),
            &key,
        )
    };
    // One entry holds the module, its stylesheet and its `core/lazy` chunks, so
    // a hit reproduces all of them or is not a hit. A stale `.css` beside a
    // fresh `.mjs` is exactly the failure a cache is supposed to be incapable
    // of, and the module *fetches* its chunks by name at run time: a hit that
    // reproduced the module and not its chunks would be a program that loads
    // and then cannot find half of itself.
    let hit = |record: Vec<u8>, diagnostics: &mut Diagnostics| {
        let parts = decode_parts(&record)?;
        // A module no rule lists that has changed since makes it a miss.
        let (reads, rest) = parts.split_first()?;
        let (module, rest) = rest.split_first()?;
        let (stylesheet, chunks) = rest.split_first()?;
        if !reads_hold(&session.root, reads) {
            return None;
        }
        crate::build::create_parent(&path);
        (write_output(&path, module.as_bytes()).is_ok()
            && write_companions(&path, stylesheet, chunks, diagnostics))
        .then_some(module.len())
    };
    // The second key, for an output on disk only, as [`native_record`] says.
    let mut located = None;
    if !flags.force {
        let mut found = cache.get(&key).and_then(|r| hit(r, &mut diagnostics));
        if found.is_none() && path.exists() {
            located = located_key(session, target, output, flags, Action::Link);
            if let Some(record) = located.as_ref().and_then(|l| cache.get(l)) {
                found = hit(record.clone(), &mut diagnostics);
                // Filed under these bytes too, so the next build skips this lookup.
                if found.is_some() {
                    cache.put(&key, &record);
                }
            }
        }
        if let Some(bytes) = found {
            explain_link(crate::build::cache::Status::Cached);
            return Prepared::Done(Ok(Artifact {
                target,
                path,
                bytes,
                cached: true,
            }));
        }
    }
    explain_link(crate::build::cache::Status::Run);
    Prepared::Front(Box::new(Front {
        unit: entry_unit(target, output),
        diagnostics,
        cache,
        path,
        rest: Rest::Js { key, located },
    }))
}

/// The rest of a [`Front`]'s build, from its program, checked.
pub fn finish_output(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    front: Box<Front>,
    program: Checked<'_>,
) -> Result<Artifact, Diagnostics> {
    let Front {
        mut diagnostics,
        cache,
        path,
        rest,
        ..
    } = *front;
    let (key, located) = match rest {
        Rest::Js { key, located } => (
            key,
            located.or_else(|| {
                located_after_check(program);
                located_key(session, target, output, flags, Action::Link)
            }),
        ),
        Rest::Native(linker) => {
            let native = Native {
                linker,
                cache,
                path,
            };
            return finish_native(session, target, output, flags, native, program, diagnostics);
        }
        // As `prepare_native` would have, had the runtime been there: a
        // refusal or a record hit is the whole answer, and the checked program
        // goes unused.
        Rest::Cross => {
            let found = native_record(
                session,
                target,
                output,
                flags,
                &cache,
                &path,
                &mut diagnostics,
            );
            let linker = match found {
                Err(()) => return Err(diagnostics),
                Ok(Recorded::Hit(artifact)) => return Ok(artifact),
                Ok(Recorded::Miss(linker)) => *linker,
            };
            let native = Native {
                linker,
                cache,
                path,
            };
            return finish_native(session, target, output, flags, native, program, diagnostics);
        }
    };
    let compiled = compile_analyzed(
        session,
        target,
        output,
        flags,
        program,
        Some((&cache, &key)),
        &mut diagnostics,
    )?;
    let reads = encode_reads(session, &compiled.unkeyed);
    let parts = [&reads, &compiled.module, &compiled.stylesheet]
        .into_iter()
        .chain(&compiled.chunks);
    let record = encode_parts(parts.map(String::as_str));
    for key in std::iter::once(&key).chain(&located) {
        cache.put(key, &record);
    }
    crate::build::create_parent(&path);
    if let Err(e) = write_output(&path, compiled.module.as_bytes()) {
        diagnostics.push(
            Diagnostic::error(Span::NONE, format!("cannot write {}: {e}", path.display()))
                .with_fix("check the directory exists and is writable"),
        );
        return Err(diagnostics);
    }
    if !write_companions(
        &path,
        &compiled.stylesheet,
        &compiled.chunks,
        &mut diagnostics,
    ) {
        return Err(diagnostics);
    }
    Ok(Artifact {
        target,
        path,
        bytes: compiled.module.len(),
        cached: false,
    })
}

/// One compiled JavaScript artifact: the module, and the stylesheet its static
/// styles extracted to.
///
/// Two fields rather than one string because a WEB output writes both, and the
/// sheet cannot be recovered from the module afterwards without parsing
/// generated JavaScript back into a string literal. `stylesheet` is empty for
/// every program that is not a user interface, which is nearly all of them.
pub struct Compiled {
    /// The `.mjs`. This is the byte string the cache stores, the one
    /// `--check-reproducible` compares, and the whole of what a JS output
    /// writes — the sheet is inside it either way, as the constant `mount`
    /// installs.
    pub module: String,
    /// The same rules, as CSS, for the companion `.css` a WEB output writes.
    pub stylesheet: String,
    /// What `core/lazy`'s `load` split out, in `$lazy`'s own numbering: chunk
    /// `n` is written as `<artifact>.<n>.mjs` beside the module and is fetched
    /// by the module at run time.
    ///
    /// Empty for nearly every program, and always empty for a native output.
    pub chunks: Vec<String>,
    /// The files the compilation read that its key does not hash
    /// ([`unkeyed_reads`]).
    pub unkeyed: Vec<PathBuf>,
}

/// The `link` action itself: sources in, artifact bytes out, and nothing on
/// disk touched either way.
///
/// Split out of `build_target` so that it can be run twice without the cache
/// and without an output directory, which is what `--check-reproducible` needs
/// and what makes "two builds of the same commit produce identical bytes"
/// something the toolchain can be asked rather than something a comment claims.
/// Analyse, find the entry this output names, and monomorphize from it.
///
/// The front end `compile_artifact` and `compile_objects` both run before they
/// part company over a backend. Two copies is two places for "a program is its
/// entry" to be spelled, and they had already drifted over how the missing-
/// entry diagnostic was laid out.
///
/// **Monomorphizing from the named entry is the whole of per-entry dead-code
/// elimination.** `Roots::Main` roots the program at one function, and
/// `middle::dce` walks from the root; so a binary whose page enters at `main`
/// and whose worker enters at `fetch` produces two artifacts, and neither holds
/// what only the other reaches.
///
/// `handed` is whether a `js` file calls the entry ([`entry_js`]), which only a
/// `JS` output's can: then the program hands the entry over rather than
/// starting it.
fn monomorphized_entry(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    handed: bool,
    sited: bool,
    diagnostics: &mut Diagnostics,
) -> Result<(crate::compiler::driver::Analysis, monomorphize::Program), Diagnostics> {
    let analysis = crate::compiler::driver::analyze(
        Some(&session.workspace),
        &mut session.map,
        &mut session.parsed,
        &entry_unit(target, output),
    );
    let share = analysis.whole();
    let program = monomorphized(
        session,
        (&analysis, &share),
        target,
        output,
        flags,
        handed,
        sited,
        diagnostics,
    )?;
    Ok((analysis, program))
}

/// One program, checked: a compilation, and the program's share of it.
pub type Checked<'a> = (
    &'a crate::compiler::driver::Analysis,
    &'a crate::compiler::driver::Share,
);

/// [`monomorphized_entry`] over the entry's program, loaded and checked
/// already. `sited` is whether its aborts name their places, which a native
/// binary and JavaScript outside a page print, and a test binary doesn't.
#[allow(clippy::too_many_arguments)]
fn monomorphized(
    session: &Session,
    (analysis, share): Checked<'_>,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    handed: bool,
    sited: bool,
    diagnostics: &mut Diagnostics,
) -> Result<monomorphize::Program, Diagnostics> {
    let name = output.entry_name();
    if share.reported.iter().any(Diagnostic::is_error) {
        let mut reported = Diagnostics::new();
        reported.extend(share.reported.iter().cloned());
        return Err(reported);
    }
    diagnostics.extend(share.reported.iter().cloned());

    let main = session
        .workspace
        .package(target.package)
        .module_path("main.buri");
    let started = analysis.started(&main, name);
    let pairs = output.handler_pairs();
    let mut handed_entries: Vec<(monomorphize::Handed<'_>, &str)> = Vec::new();
    let roots = if handed {
        let mut all_found = !pairs.is_empty();
        for (point, fn_name) in &pairs {
            let entry = match analysis.started(&main, fn_name) {
                Some(entry) => Some(monomorphize::Handed::Hosted(entry)),
                None => analysis
                    .entry(&main, fn_name)
                    .map(monomorphize::Handed::Bare),
            };
            match entry {
                Some(entry) => handed_entries.push((entry, point.as_str())),
                None => {
                    all_found = false;
                    break;
                }
            }
        }
        all_found.then(|| monomorphize::Roots::Handed(&handed_entries))
    } else {
        started.map(monomorphize::Roots::Main)
    };
    let Some(roots) = roots else {
        diagnostics.push(missing_main(session, target, output));
        return Err(std::mem::take(diagnostics));
    };

    let module_paths: Vec<String> = analysis
        .loaded
        .modules
        .iter()
        .map(|m| m.path.clone())
        .collect();
    let extracted = share
        .restyled
        .as_ref()
        .map_or_else(|| analysis.checked.extracted(), |r| r.extracted());
    let verified = if flags.mode.is_release() {
        let files: Vec<crate::diagnostics::FileId> = analysis
            .loaded
            .modules
            .iter()
            .filter(|m| *share.holds.get(m.id))
            .map(|m| m.file)
            .collect();
        let mut vdiags = Diagnostics::new();
        let vp = crate::compiler::verify::verify_files(&analysis.checked, &files, &mut vdiags);
        if !vdiags.has_errors() {
            crate::commands::verify::verify_lean_for_targets(
                &session.workspace,
                &[target],
                analysis,
                !flags.force,
                &mut vdiags,
            );
        }
        if vdiags.has_errors() {
            diagnostics.extend(vdiags.items);
            return Err(std::mem::take(diagnostics));
        }
        monomorphize::VerifiedSpans {
            active: true,
            unchecked_at: vp.unchecked_at_spans().into_iter().collect(),
            safe_divs: vp.safe_div_spans().into_iter().collect(),
            no_overflow: vp.no_overflow_spans().into_iter().collect(),
        }
    } else {
        monomorphize::VerifiedSpans::default()
    };
    let mut program = monomorphize::run_extracted_with_verified(
        &analysis.checked,
        extracted,
        module_paths,
        diagnostics,
        roots,
        true,
        // A program mostly runs at one context, so narrowing it would only
        // cost (`narrow.rs`).
        false,
        // A program that is not a test's marks no assertion sites.
        Vec::new(),
        verified,
    );
    if diagnostics.has_errors() {
        return Err(std::mem::take(diagnostics));
    }
    if sited {
        program.sites = abort_sites(analysis, &session.map);
    }
    Ok(program)
}

/// The files of `analysis`'s own source, the ones an abort raised there names
/// (`monomorphize::AbortSites`): ordinary source read from disk, which the
/// standard library, the bundled platforms and generated modules never are.
pub fn abort_sites(
    analysis: &crate::compiler::driver::Analysis,
    map: &crate::diagnostics::SourceMap,
) -> monomorphize::AbortSites {
    use crate::compiler::modules::Role;
    monomorphize::AbortSites::new(
        (analysis.loaded.modules.iter())
            .filter(|m| matches!(m.role, Role::Source | Role::Entry) && m.disk.is_some())
            .map(|m| {
                // Each program gets its own copy, so the line table is found
                // on the map's file first: every copy then shares the one
                // scan, rather than scanning the file again per program.
                let file = map.get(m.file);
                file.line_starts();
                (m.file, file.clone())
            }),
    )
}

/// `missing-main`: the binary doesn't export the function its output enters
/// through by default. An output that names its function in `entries` and
/// misses was refused by the checker already, as `unknown-entry-function`.
pub fn missing_main(session: &Session, target: TargetId, output: &Output) -> Diagnostic {
    Diagnostic::templated("missing-main", Span::NONE)
        .with_bind("package", session.workspace.package(target.package).label())
        .with_bind("entry", output.entry_name())
}

pub fn compile_artifact(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Result<Compiled, Diagnostics> {
    let analysis = crate::compiler::driver::analyze(
        Some(&session.workspace),
        &mut session.map,
        &mut session.parsed,
        &entry_unit(target, output),
    );
    let share = analysis.whole();
    compile_analyzed(
        session,
        target,
        output,
        flags,
        (&analysis, &share),
        None,
        diagnostics,
    )
}

/// [`compile_artifact`] over the entry's program, checked, taking what the
/// program renders to from the cache where it holds it ([`emit_reusing`]).
/// `link` is the cache and the key the caller stores the result under.
fn compile_analyzed(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    (analysis, share): Checked<'_>,
    link: Option<(&Cache, &ActionKey)>,
    diagnostics: &mut Diagnostics,
) -> Result<Compiled, Diagnostics> {
    let platform = output.platform();
    let (module, js) = entry_js(output);
    let handed = js.is_some();
    // A page names no place: a place in each body keeps two functions that
    // print the same apart, and the minifier merges those.
    let sited = platform != crate::build::buildfile::Platform::Web;
    let mut program = monomorphized(
        session,
        (analysis, share),
        target,
        output,
        flags,
        handed,
        sited,
        diagnostics,
    )?;
    let unkeyed = share_reads(session, target, (analysis, share));
    // An entry with a `js` file hands itself to the file, which is read and
    // checked here and bundled with the program below.
    let host_file = host_file(session, output, analysis, module, js, diagnostics)?;
    if let Some(file) = &host_file {
        program.hosted.ui = file.exports.ui;
        // A key is `<module>.<struct>.<method>`, as the backend splits it.
        let synchronous = file.exports.synchronous();
        let hosted = &mut program.hosted;
        hosted.synchronous = hosted
            .js_implemented
            .iter()
            .filter(|key| {
                let mut tail = key.rsplitn(3, '.');
                let method = tail.next().unwrap_or_default();
                let strukt = tail.next().unwrap_or_default();
                synchronous.contains(&format!("{strukt}.{method}"))
            })
            .cloned()
            .collect();
    }
    // Read before `emit`, which takes the program by `&mut`. It is the same
    // text the backend is about to write into the module as `$ui_sheet`, so
    // the `.css` a WEB output writes and the `<style>` `mount` installs are
    // one string produced once.
    let stylesheet = program.stylesheet.clone();
    let (module, chunks) = emit_reusing(
        &mut program,
        &analysis.checked.tables,
        flags,
        link.map(|(cache, key)| (cache, key, host_file.is_none())),
        diagnostics,
    )?;
    let module = match host_file {
        Some(file) => crate::build::hosted::bundle_with(
            &module,
            &file.text,
            &file.exports,
            &file.structs,
            flags.mode.is_release(),
        ),
        None => module,
    };
    Ok(Compiled {
        module,
        stylesheet,
        chunks,
        unkeyed,
    })
}

/// An entry's `js` file, read and held to the production structs it
/// implements.
struct HostFile {
    text: String,
    exports: crate::build::hosted::Exports,
    /// The names of the structs it implements.
    structs: Vec<String>,
}

/// The production structs a platform's entry is handed that its `js` file
/// implements: the platform's own, each with the methods it declares without
/// a body. `module` is the platform's `platform.buri`, as it loads.
fn needed_structs(
    analysis: &crate::compiler::driver::Analysis,
    module: &str,
    point: &str,
) -> Vec<crate::build::hosted::Needed> {
    use crate::build::hosted::{Method, Needed};
    use crate::compiler::semantics::resolve::{declared_host, js_structs, own_fn};
    let tables = &analysis.checked.tables;
    // An entry with no host, or a platform module nobody loaded, needs none.
    let decl = own_fn(&analysis.loaded, &analysis.checked.scopes, module, point);
    let Some((platform, host)) = analysis.loaded.find(module).zip(decl).and_then(|(p, d)| {
        declared_host(tables, p, &tables.fn_info(d).params).map(|host| (p, host))
    }) else {
        return Vec::new();
    };
    let structs = js_structs(tables, &analysis.checked.bodies, platform, host);
    let structs = structs.into_iter().filter(|(_, m)| !m.is_empty());
    // A method of no effect, as `web`'s `IndexedDb.get`, is its struct's to declare.
    let method = |owner: &str, f: &crate::compiler::semantics::types::FnInfo| Method {
        name: f.name.clone(),
        params: f.params.len(),
        effect: f
            .impl_of
            .map_or_else(|| owner.to_string(), |(t, _)| tables.trait_(t).name.clone()),
    };
    structs
        .map(|(con, methods)| {
            let name = tables.tycon(con).name.clone();
            let methods = methods
                .into_iter()
                .map(|f| method(&name, tables.fn_info(f)))
                .collect();
            Needed { name, methods }
        })
        .collect()
}

/// The `platform.buri` an output's entry is declared in, and the `js` file its
/// platform gives that entry, if any.
fn entry_js(output: &Output) -> (String, Option<String>) {
    let point = output.entry_point();
    match &output.custom {
        Some(custom) => (
            format!("//{}/platform.buri", custom.package_path()),
            custom.js.clone(),
        ),
        None => {
            let name = output.platform().bundled();
            let js = crate::build::platforms::bundled(name)
                .entries
                .iter()
                .find(|e| e.name.value == point)
                .and_then(|e| e.js.as_ref().map(|js| js.value.clone()));
            (name.name().to_string(), js)
        }
    }
}

/// Reads and checks an entry's `js` file: every production struct the entry's
/// host holds of the platform's own is exported with every method, at the
/// right number of parameters. `None` for an entry with no `js` file and no
/// such struct, which starts itself.
///
/// A bundled platform's file is embedded in the toolchain, as its build file
/// is; a repository platform's is read from its package.
///
/// `module` and `js` are [`entry_js`]'s.
fn host_file(
    session: &mut Session,
    output: &Output,
    analysis: &crate::compiler::driver::Analysis,
    module: String,
    js: Option<String>,
    diagnostics: &mut Diagnostics,
) -> Result<Option<HostFile>, Diagnostics> {
    let point = output.entry_point();
    let pairs = output.handler_pairs();
    let mut needed = Vec::new();
    for (handler, _) in &pairs {
        for item in needed_structs(analysis, &module, handler) {
            if !needed
                .iter()
                .any(|existing: &crate::build::hosted::Needed| existing.name == item.name)
            {
                needed.push(item);
            }
        }
    }
    let Some(js) = js else {
        if let Some(first) = needed.first() {
            diagnostics.push(
                Diagnostic::templated("missing-host-file", output.span)
                    .with_bind("entry", point)
                    .with_bind("name", first.name.as_str()),
            );
            return Err(std::mem::take(diagnostics));
        }
        return Ok(None);
    };
    let file = match &output.custom {
        Some(custom) => {
            let disk = session
                .workspace
                .package(custom.platform.package)
                .dir
                .join(&js);
            let rel = session.workspace.rel_of(&disk);
            match session.map.load(&rel, &disk) {
                Ok(file) => file,
                Err(e) => {
                    diagnostics.push(
                        Diagnostic::error(output.span, format!("cannot read {rel}: {e}"))
                            .with_fix("check the `js` file the platform's entry names exists"),
                    );
                    return Err(std::mem::take(diagnostics));
                }
            }
        }
        None => {
            let name = output.platform().bundled();
            let text = crate::build::platforms::file(name, &js);
            session.map.embedded(&format!("{}/{js}", name.name()), text)
        }
    };
    let text = session.map.text(file).to_string();
    let exports = crate::build::hosted::read(&text);
    // `buri:program` holds this artifact's handler(s) and nothing else, and
    // `buri:ui` its two functions. Any other name would arrive `undefined`.
    let program_exports: Vec<&str> = pairs.iter().map(|(h, _)| h.as_str()).collect();
    for (module, name, at) in &exports.named {
        let offered: &[&str] = if *module == "buri:program" {
            &program_exports
        } else {
            &["signal", "write"]
        };
        if !offered.contains(&name.as_str()) {
            diagnostics.push(
                Diagnostic::templated("unknown-export", Span::new(file, *at, *at))
                    .with_bind("path", *module)
                    .with_bind("name", name.as_str())
                    .with_note(format!(
                        "`{module}` exports {}",
                        offered
                            .iter()
                            .map(|o| format!("`{o}`"))
                            .collect::<Vec<_>>()
                            .join(" and ")
                    )),
            );
        }
    }
    if diagnostics.has_errors() {
        return Err(std::mem::take(diagnostics));
    }
    let gaps = crate::build::hosted::gaps(&exports, &needed);
    for gap in &gaps {
        let mut d =
            Diagnostic::templated("host-file-missing-method", Span::new(file, gap.at, gap.at))
                .with_bind("file", js.as_str())
                .with_bind("gap", gap.gap.as_str());
        if let Some(note) = &gap.note {
            d = d.with_note(note.clone());
        }
        diagnostics.push(d);
    }
    if !gaps.is_empty() {
        return Err(std::mem::take(diagnostics));
    }
    Ok(Some(HostFile {
        text,
        exports,
        structs: needed.into_iter().map(|n| n.name).collect(),
    }))
}

/// The first byte at which two artifacts differ, or `None` when they are the
/// same bytes.
///
/// A byte offset rather than a diff: the artifacts are machine output, so what
/// a reader needs is somewhere to look and the fact that there is somewhere to
/// look. A length difference reports the first byte past the shorter one, which
/// is where the two stop agreeing.
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    let common = a.len().min(b.len());
    if let Some((i, _)) = a.iter().zip(b).enumerate().find(|(_, (x, y))| x != y) {
        return Some(i);
    }
    (a.len() != b.len()).then_some(common)
}

/// The key for one action on one target, over every byte of its sources. Paths
/// are repository-relative, so two checkouts in different directories produce
/// identical keys.
pub fn action_key(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    action: Action,
) -> ActionKey {
    action_key_as(session, target, output, flags, action, Content::Bytes)
}

/// An artifact's second key: [`action_key`] over each source less what no
/// program reads ([`Content::Located`]).
///
/// An artifact names a place in its source by line and column, never by byte
/// offset, and reads no comment. So an edit to a comment, a `///` line or
/// trailing blanks finds it without lowering a body. None for a coverage build,
/// whose counters are named by byte offset.
fn located_key(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    action: Action,
) -> Option<ActionKey> {
    (!flags.coverage)
        .then(|| action_key_as(session, target, output, flags, action, Content::Located))
}

/// Each module `program` loaded from disk, read as [`Content::Located`]
/// reads its file, for the keys worked out next: from its parse, rather than
/// by lexing the file again. Nothing for a process that keeps no reads
/// ([`remember_reads`]).
fn located_after_check((analysis, _): Checked<'_>) {
    let mut memo = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(memo) = memo.as_mut() else { return };
    // A repository module: what a key reads is its rules' sources.
    for module in analysis.loaded.modules.iter().filter(|m| m.pkg.is_some()) {
        let Some(disk) = module
            .disk
            .as_ref()
            .filter(|d| d.extension() == Some("buri".as_ref()))
        else {
            continue;
        };
        let read = (path_bytes(disk.clone()), Content::Located);
        if memo.reads.contains_key(&read) {
            continue;
        }
        let mut out = vec![LOCATED];
        if module.ast.located_text(&mut out) {
            memo.reads.insert(read, Some(hash_bytes(&out).into()));
        }
    }
}

/// [`action_key`], with how the closure's sources are read named.
fn action_key_as(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    action: Action,
    content: Content,
) -> ActionKey {
    let mut k = KeyBuilder::new(action, flags.mode);
    k.output(output);
    // Which backend will produce the bytes, and the identity of everything
    // outside the program that they depend on. The toolchain version does not
    // catch the second: `llvm-sys` links against whatever `llvm-config` found
    // at build time, so `--release` on LLVM 20 and `--release` on LLVM 21 are
    // two `buri` binaries with identical Rust source and different output, and
    // they must not share a cache entry.
    //
    // A platform with no backend keys as `none`: it has no bytes, and the
    // refusal happens before anything is emitted.
    match backend::select(target_of(output), profile_of(flags)) {
        Ok(b) => k.backend(b.name(), &b.identity()),
        Err(_) => k.backend("none", ""),
    }
    // Every target in the closure contributes its identity and its sources,
    // in a deterministic order.
    let closure = session.workspace.closure(target);
    contribute_all(session, &closure, &mut k, content);
    // Every repository platform the binary's outputs name: its build file, its
    // `platform.buri` and sources, its `js` files and assets, and the
    // libraries it depends on. An edit to any of them is an edit to every
    // output built for it.
    for platform in session.workspace.custom_platforms(target) {
        contribute_platform(session, &platform, &closure, &mut k);
    }
    k.finish()
}

/// The files an analysis read that [`action_key`] does not hash, which is a
/// module of a closure member's package that no rule lists: the loader reads
/// one, and the key, built before anything is loaded, can't know to.
///
/// An entry under that key records these with their digests, and a hit holds
/// only while each still has them ([`reads_hold`]). Nearly always empty.
pub fn unkeyed_reads(
    session: &Session,
    target: TargetId,
    loaded: &crate::compiler::modules::Loaded,
    rule_paths: &mut RulePaths,
) -> Vec<PathBuf> {
    let modules: Vec<&crate::compiler::modules::ModuleData> = loaded.modules.iter().collect();
    unkeyed_reads_over(
        session,
        target,
        &loaded.generated_rules,
        &modules,
        rule_paths,
    )
}

/// [`unkeyed_reads`] for one program's share of a compilation, worked out
/// once for all its outputs.
fn share_reads(
    session: &Session,
    target: TargetId,
    (analysis, share): Checked<'_>,
) -> Vec<PathBuf> {
    let reads = share.reads.get_or_init(|| {
        let modules: Vec<&crate::compiler::modules::ModuleData> = share.modules(analysis).collect();
        unkeyed_reads_over(
            session,
            target,
            &share.generated_rules,
            &modules,
            &mut RulePaths::default(),
        )
    });
    reads.clone()
}

/// [`unkeyed_reads`] for one target's share of a compilation of several: the
/// rules whose generated code it loaded, and the modules it holds.
fn unkeyed_reads_over(
    session: &Session,
    target: TargetId,
    generated_rules: &[TargetId],
    modules: &[&crate::compiler::modules::ModuleData],
    rule_paths: &mut RulePaths,
) -> Vec<PathBuf> {
    let workspace = &session.workspace;
    let mut members: crate::hash::Set<TargetId> = workspace.closure(target).into_iter().collect();
    let mut extra: crate::hash::Set<PathBuf> = crate::hash::Set::default();
    for platform in workspace.custom_platforms(target) {
        let (files, platform_members) = platform_inputs(workspace, &platform);
        let dir = &workspace.package(platform.package).dir;
        extra.extend(files.iter().map(|rel| dir.join(rel)));
        members.extend(platform_members);
    }
    let files = modules
        .iter()
        .filter_map(|m| Some((m.disk.clone()?, m.pkg)));
    let worked = worked_out_over(session, generated_rules, modules.iter().copied(), |_| true);
    unlisted(session, &members, &extra, files, worked, rule_paths)
}

/// [`unkeyed_reads`] for a test suite, whose key ([`test_key`]) is its target's
/// closure, its test dependencies' and its own test sources.
///
/// A batch loads several suites as one program, so a suite's reads are the
/// modules its own package's modules reach by import, a library it doesn't
/// declare included: another member's are in that member's record.
pub fn suite_unkeyed_reads(
    session: &Session,
    target: TargetId,
    loaded: &crate::compiler::modules::Loaded,
    imports: &Imports,
    rule_paths: &mut RulePaths,
) -> Vec<PathBuf> {
    let workspace = &session.workspace;
    let mut members: crate::hash::Set<TargetId> = workspace.closure(target).into_iter().collect();
    for (dep, _) in workspace.test_dep_edges(target) {
        members.extend(workspace.closure(dep));
    }
    let package = workspace.package(target.package);
    let extra: crate::hash::Set<PathBuf> = package
        .test_suite(target.kind)
        .map(|suite| {
            suite
                .sources
                .iter()
                .map(|x| package.dir.join(&x.value))
                .collect()
        })
        .unwrap_or_default();
    let reached: Vec<&crate::compiler::modules::ModuleData> =
        imports.reached_from(loaded, target.package).collect();
    let files = reached
        .iter()
        .filter_map(|m| Some((m.disk.clone()?, m.pkg)));
    let owners: Vec<TargetId> = reached
        .iter()
        .filter(|m| m.disk.is_none())
        .filter_map(|m| workspace.generated.owner(&m.path))
        .collect();
    let worked = worked_out(session, loaded, |rule| {
        members.contains(&rule) || owners.contains(&rule)
    });
    unlisted(session, &members, &extra, files, worked, rule_paths)
}

/// Which loaded modules each loaded module imports or re-exports, by position
/// in `Loaded::modules`. Worked out once per load, since a batch asks it once
/// per member. The standard library is left out: it is part of the toolchain.
pub struct Imports {
    edges: Vec<Vec<usize>>,
}

impl Imports {
    pub fn of(loaded: &crate::compiler::modules::Loaded) -> Imports {
        use crate::parsing::tree::Item;
        let at: std::collections::HashMap<&str, usize> = loaded
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.path.as_str(), i))
            .collect();
        let edges = loaded
            .modules
            .iter()
            .map(|module| {
                let mut out = Vec::new();
                for item in &module.ast.items {
                    let written = match item {
                        Item::Import(import) => &import.path,
                        Item::ReExport(export) => &export.path,
                        _ => continue,
                    };
                    // The import was loaded, so its canonical path is here: the
                    // path itself, a file's extensionless spelling, or a
                    // package's surface. Taking every one there can only reach
                    // more.
                    if !written.starts_with("//") {
                        continue;
                    }
                    for suffix in ["", ".buri", "/lib.buri", "/platform.buri"] {
                        if let Some(&i) = at.get(format!("{written}{suffix}").as_str()) {
                            out.push(i);
                        }
                    }
                }
                out
            })
            .collect();
        Imports { edges }
    }

    /// The modules `package`'s own modules reach, themselves included.
    fn reached_from<'l>(
        &self,
        loaded: &'l crate::compiler::modules::Loaded,
        package: crate::build::workspace::PackageId,
    ) -> impl Iterator<Item = &'l crate::compiler::modules::ModuleData> {
        let mut seen = vec![false; self.edges.len()];
        let mut stack: Vec<usize> = loaded
            .modules
            .iter()
            .enumerate()
            .filter(|(_, m)| m.pkg == Some(package))
            .map(|(i, _)| i)
            .collect();
        while let Some(i) = stack.pop() {
            match seen.get_mut(i) {
                Some(s) if !*s => *s = true,
                _ => continue,
            }
            stack.extend(self.edges.get(i).into_iter().flatten());
        }
        loaded
            .modules
            .iter()
            .zip(seen)
            .filter(|(_, s)| *s)
            .map(|(m, _)| m)
    }
}

/// [`unkeyed_reads`] for a tool's program ([`crate::build::tools::program_key`]),
/// from the files its compilation read.
pub fn tool_unkeyed_reads<'p>(
    session: &Session,
    tool: TargetId,
    read: impl Iterator<Item = &'p Path>,
) -> Vec<PathBuf> {
    let workspace = &session.workspace;
    let members: crate::hash::Set<TargetId> = workspace.closure(tool).into_iter().collect();
    let files = read.map(|p| (p.to_path_buf(), workspace.owning_package(p)));
    let none = crate::hash::Set::default();
    unlisted(
        session,
        &members,
        &none,
        files,
        Vec::new(),
        &mut RulePaths::default(),
    )
}

/// The rules whose generators a load read the files of: every rule whose
/// generators it reported on, and the owner of every generated module it
/// loaded, that `wanted` says.
fn worked_out(
    session: &Session,
    loaded: &crate::compiler::modules::Loaded,
    wanted: impl Fn(TargetId) -> bool,
) -> Vec<TargetId> {
    worked_out_over(
        session,
        &loaded.generated_rules,
        loaded.modules.iter(),
        wanted,
    )
}

/// [`worked_out`] over some of a compilation's modules.
fn worked_out_over<'m>(
    session: &Session,
    generated_rules: &[TargetId],
    modules: impl Iterator<Item = &'m crate::compiler::modules::ModuleData>,
    wanted: impl Fn(TargetId) -> bool,
) -> Vec<TargetId> {
    let workspace = &session.workspace;
    let owners = modules
        .filter(|m| m.disk.is_none())
        .filter_map(|m| workspace.generated.owner(&m.path));
    // Once each: a rule owns every module it generates.
    let mut worked: Vec<TargetId> = (generated_rules.iter().copied())
        .chain(owners)
        .filter(|r| wanted(*r))
        .collect();
    worked.sort();
    worked.dedup();
    worked
}

/// Of `files`, each with the package it is in, and of the files the rules in
/// `worked` generated their code from: those no rule among `members` lists and
/// `extra` doesn't name. A file names its package, so only that package's
/// rules are asked.
#[allow(
    clippy::too_many_arguments,
    reason = "the session, who keys, what else is keyed, the two kinds of read, the memo and the               scope: none derivable from another"
)]
fn unlisted(
    session: &Session,
    members: &crate::hash::Set<TargetId>,
    extra: &crate::hash::Set<PathBuf>,
    files: impl Iterator<Item = (PathBuf, Option<crate::build::workspace::PackageId>)>,
    worked: Vec<TargetId>,
    rule_paths: &mut RulePaths,
) -> Vec<PathBuf> {
    let workspace = &session.workspace;
    let keyed_by = |listers: &[TargetId], package: Option<PackageId>| {
        (listers.iter()).any(|m| members.contains(m) && package.is_none_or(|p| m.package == p))
    };
    // A path is hashed once, for the rules that list it, rather than once for
    // each rule that might.
    let listed = |rule_paths: &RulePaths, path: &Path, package: Option<PackageId>| {
        crate::profile::work(crate::profile::Work::ReadPathsLookedUp, 1);
        (rule_paths.listers_of(path)).is_some_and(|listers| keyed_by(listers, package))
    };
    let mut unkeyed = Vec::new();
    // The packages whose member rules are read: a package's files are many,
    // and its rules need reading once.
    let mut packages_read: crate::hash::Set<Option<PackageId>> = crate::hash::Set::default();
    for (path, package) in files {
        if extra.contains(&path) {
            continue;
        }
        if packages_read.insert(package) {
            crate::profile::work(crate::profile::Work::PackageRulesRead, 1);
            match package {
                Some(package) => rule_paths.read(
                    workspace,
                    workspace
                        .targets_of(package)
                        .filter(|m| members.contains(m)),
                ),
                None => rule_paths.read(workspace, members.iter().copied()),
            }
        }
        if !listed(rule_paths, &path, package) {
            unkeyed.push(path);
        }
    }
    if !worked.is_empty() {
        rule_paths.read(workspace, members.iter().copied());
    }
    for rule in worked {
        let files = crate::build::generators::worked_out_from(workspace, rule);
        let (found, lists) = rule_paths.worked(&files);
        for (path, at) in files.iter().zip(found) {
            let listed = (at.and_then(|at| lists.get(at as usize)))
                .is_some_and(|listers| keyed_by(&listers.rules, None));
            if !listed && !extra.contains(path) {
                unkeyed.push(path.clone());
            }
        }
    }
    unkeyed.sort();
    unkeyed.dedup();
    unkeyed
}

/// A record with the files it read and their digests ahead of `body`
/// ([`encode_reads`]).
pub fn with_reads(reads: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!("reads {}\n{reads}", reads.lines().count()).into_bytes();
    out.extend_from_slice(body);
    out
}

/// The reads and the body of a [`with_reads`] record, while every file it
/// lists holds the bytes it did. `None` for a record that doesn't start with
/// its reads.
pub fn held_record<'b>(root: &Path, record: &'b [u8]) -> Option<(String, &'b [u8])> {
    let mut rest = record;
    let mut line = || {
        let end = rest.iter().position(|b| *b == b'\n')?;
        let (head, tail) = rest.split_at(end);
        rest = tail.get(1..)?;
        std::str::from_utf8(head).ok()
    };
    let count: usize = line()?.strip_prefix("reads ")?.parse().ok()?;
    let mut reads = String::new();
    for _ in 0..count {
        reads.push_str(line()?);
        reads.push('\n');
    }
    reads_hold(root, &reads).then_some((reads, rest))
}

/// Each rule's files as paths, worked out once for the [`unkeyed_reads`] of
/// one command: the rules read so far, and the ones among them that list each
/// path.
#[derive(Default)]
pub struct RulePaths {
    read: crate::hash::Set<TargetId>,
    /// Where in `lists` the latest path with each [`path_hash`] is.
    listers: crate::hash::Map<u64, u32>,
    /// The rules that list each path, in the order the paths were found.
    lists: Vec<Listers>,
    /// Where each generating rule's files ([`crate::build::generators::worked_out_from`])
    /// are in `listers`, so the many loads that read one rule's code look its
    /// files up once. By the list's address: a recorded outcome gives a rule a
    /// new list, and the list held here keeps its address from being reused.
    worked: crate::hash::Map<usize, Worked>,
}

/// The rules read so far that list one path, the path, and its hash.
struct Listers {
    hash: u64,
    path: PathBuf,
    /// The path before this one with the same hash.
    next: Option<u32>,
    rules: Vec<TargetId>,
}

/// Where each of a generating rule's files is in [`RulePaths`]' `listers`.
///
/// A file found stays where it is, since a rule read later only joins its
/// list. A file not found can be found only as a path new to `listers`, so it
/// is looked for again when a path found since has its hash.
struct Worked {
    _files: std::sync::Arc<[PathBuf]>,
    found: Vec<Option<u32>>,
    /// The files not found, by hash.
    missing: crate::hash::Map<u64, Vec<usize>>,
    /// How many paths `lists` had when this was last brought up to date.
    seen: usize,
}

/// A path's hash, as [`RulePaths`]' tables take it: its last three
/// components. Paths equal as paths have equal components, so they hash the
/// same however they are spelled. `Path`'s own hash reads every byte, a
/// component at a time, and each loaded module's path is looked up once per
/// program that holds it.
fn path_hash(path: &Path) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = crate::hash::FxHasher::default();
    for part in path.components().rev().take(3) {
        hasher.write(part.as_os_str().as_encoded_bytes());
    }
    hasher.finish()
}

/// Where `path`, whose [`path_hash`] is `hash`, is in `lists`.
fn listed_at(
    listers: &crate::hash::Map<u64, u32>,
    lists: &[Listers],
    path: &Path,
    hash: u64,
) -> Option<u32> {
    let mut at = listers.get(&hash).copied();
    while let Some(l) = at.and_then(|at| lists.get(at as usize)) {
        if l.path == path {
            return at;
        }
        at = l.next;
    }
    None
}

impl RulePaths {
    pub fn clear(&mut self) {
        *self = RulePaths::default();
    }

    /// The rules read so far that list `path`.
    fn listers_of(&self, path: &Path) -> Option<&[TargetId]> {
        let at = listed_at(&self.listers, &self.lists, path, path_hash(path))?;
        self.lists.get(at as usize).map(|l| l.rules.as_slice())
    }

    /// Adds the files of each of `rules` not read before.
    fn read(&mut self, workspace: &Workspace, rules: impl Iterator<Item = TargetId>) {
        for rule in rules {
            if self.read.insert(rule) {
                let dir = &workspace.package(rule.package).dir;
                for rel in rule_files(workspace, rule) {
                    let path = dir.join(rel);
                    let hash = path_hash(&path);
                    let lists = &mut self.lists;
                    let at = listed_at(&self.listers, lists, &path, hash).unwrap_or_else(|| {
                        let at = lists.len() as u32;
                        let next = self.listers.insert(hash, at);
                        lists.push(Listers {
                            hash,
                            path,
                            next,
                            rules: Vec::new(),
                        });
                        at
                    });
                    let listers = lists.get_mut(at as usize);
                    listers.into_iter().for_each(|l| l.rules.push(rule));
                }
            }
        }
    }

    /// Where in `lists` the listers of each of `files`, a generating rule's
    /// files, are, with the lists.
    fn worked(&mut self, files: &std::sync::Arc<[PathBuf]>) -> (&[Option<u32>], &[Listers]) {
        let Self {
            listers,
            lists,
            worked,
            ..
        } = self;
        let look_up = |path: &PathBuf| {
            crate::profile::work(crate::profile::Work::GeneratedReadsLookedUp, 1);
            listed_at(listers, lists, path, path_hash(path))
        };
        let address = std::sync::Arc::as_ptr(files).cast::<PathBuf>() as usize;
        let known = worked.entry(address).or_insert_with(|| {
            let found: Vec<Option<u32>> = files.iter().map(look_up).collect();
            let mut missing: crate::hash::Map<u64, Vec<usize>> = crate::hash::Map::default();
            for (i, (path, at)) in files.iter().zip(&found).enumerate() {
                if at.is_none() {
                    missing.entry(path_hash(path)).or_default().push(i);
                }
            }
            Worked {
                _files: std::sync::Arc::clone(files),
                found,
                missing,
                seen: lists.len(),
            }
        });
        for new in lists.get(known.seen..).into_iter().flatten() {
            for &i in known.missing.get(&new.hash).into_iter().flatten() {
                let slot = known.found.get_mut(i).zip(files.get(i));
                slot.into_iter().for_each(|(at, path)| *at = look_up(path));
            }
        }
        known.seen = lists.len();
        (&known.found, lists)
    }
}

/// [`unkeyed_reads`] as an entry records them: each file's repository-relative
/// path and the digest of its bytes, one per line.
pub fn encode_reads(session: &Session, files: &[PathBuf]) -> String {
    let root = session.workspace.root.as_path();
    let rels: Vec<String> = files.iter().map(|p| session.workspace.rel_of(p)).collect();
    let at: Vec<(&Path, &str)> = rels.iter().map(|rel| (root, rel.as_str())).collect();
    let mut out = String::new();
    for (rel, digest) in rels.iter().zip(recorded_digests(&at)) {
        out.push_str(rel);
        out.push('\t');
        out.push_str(digest.as_deref().unwrap_or("absent"));
        out.push('\n');
    }
    out
}

/// Whether every file [`encode_reads`] recorded still holds the bytes it did.
pub fn reads_hold(root: &Path, record: &str) -> bool {
    record.lines().all(|line| {
        let Some((rel, digest)) = line.split_once('\t') else {
            return false;
        };
        recorded_digests(&[(root, rel)])
            .pop()
            .flatten()
            .as_deref()
            .unwrap_or("absent")
            == digest
    })
}

/// The [`digests`] of every byte of files an entry records: read once a run
/// where [`remember_reads`] was called, since suites and artifacts over one
/// closure record the same files.
fn recorded_digests(files: &[(&Path, &str)]) -> Vec<Option<std::sync::Arc<str>>> {
    digests(
        files,
        Content::Bytes,
        crate::profile::Work::RecordedReadsDigested,
    )
}

/// The key a library's clean check is recorded under: the build graph and its
/// closure's sources, as [`action_key`] reads them.
///
/// `buri build` checks every library it is asked about. A check that found
/// nothing finds nothing again while these stand still, so the record lets a
/// warm build skip it. A module no rule lists is in the record
/// ([`unkeyed_reads`]), as it is in an artifact's entry.
///
/// Each target's closure is folded once per command into `members`: its own
/// contribution and its dependencies' folds, so a chain of a hundred libraries
/// hashes each once rather than once per dependent. The fold names every
/// member's contribution through its dependencies', exactly as the closure
/// does. A cycle never gets here: it stops the build first.
pub fn library_check_key(
    session: &Session,
    target: TargetId,
    flags: &Flags,
    members: &mut std::collections::HashMap<TargetId, ActionKey>,
) -> ActionKey {
    let mut k = KeyBuilder::new(Action::Check, flags.mode);
    k.input("library-check", b"");
    k.dependency(&graph_key(session, flags));
    k.dependency(&closure_fold(session, target, flags, members));
    k.finish()
}

/// A target's contribution and its dependencies' folds, in edge order.
fn closure_fold(
    session: &Session,
    target: TargetId,
    flags: &Flags,
    members: &mut std::collections::HashMap<TargetId, ActionKey>,
) -> ActionKey {
    if let Some(known) = members.get(&target) {
        return known.clone();
    }
    crate::build::workspace::count_graph_work(1);
    let mut k = KeyBuilder::new(Action::Check, flags.mode);
    k.input("closure", b"");
    contribute(session, target, &mut k);
    let mut deps: Vec<TargetId> = session
        .workspace
        .shared_dep_edges(target)
        .iter()
        .map(|&(d, _)| d)
        .collect();
    deps.sort();
    deps.dedup();
    for dep in deps {
        k.dependency(&closure_fold(session, dep, flags, members));
    }
    let fold = k.finish();
    members.insert(target, fold.clone());
    fold
}

/// Whether a check recorded under `key` found nothing, and every module no
/// rule lists that it read still holds the bytes it did.
pub fn clean_check_holds(session: &Session, key: &ActionKey) -> bool {
    let Some(record) = Cache::open(&session.root).get(key) else {
        return false;
    };
    let record = std::str::from_utf8(&record)
        .ok()
        .and_then(|r| r.strip_prefix(CLEAN));
    record.is_some_and(|reads| reads_hold(&session.root, reads))
}

/// What a clean check's record starts with, so that no entry is empty.
const CLEAN: &str = "clean\n";

/// Records that a library's check found nothing ([`library_check_key`]).
pub fn record_clean_check(
    session: &Session,
    target: TargetId,
    key: &ActionKey,
    analysis: &crate::compiler::driver::Analysis,
    rule_paths: &mut RulePaths,
) {
    let reads = encode_reads(
        session,
        &unkeyed_reads(session, target, &analysis.loaded, rule_paths),
    );
    Cache::open(&session.root).put(key, format!("{CLEAN}{reads}").as_bytes());
}

/// [`record_clean_check`] for one library's share of a shared check
/// ([`crate::compiler::driver::shared`]).
pub fn record_clean_share(
    session: &Session,
    target: TargetId,
    key: &ActionKey,
    analysis: &crate::compiler::driver::Analysis,
    share: &crate::compiler::driver::Share,
    rule_paths: &mut RulePaths,
) {
    let modules: Vec<&crate::compiler::modules::ModuleData> = share.modules(analysis).collect();
    let reads = encode_reads(
        session,
        &unkeyed_reads_over(
            session,
            target,
            &share.generated_rules,
            &modules,
            rule_paths,
        ),
    );
    Cache::open(&session.root).put(key, format!("{CLEAN}{reads}").as_bytes());
}

/// One repository platform's contribution to a key. See [`action_key`].
fn contribute_platform(
    session: &Session,
    platform: &crate::build::buildfile::RepoPlatform,
    closure: &[TargetId],
    k: &mut KeyBuilder,
) {
    let workspace = &session.workspace;
    let (files, members) = platform_inputs(workspace, platform);
    let package = workspace.package(platform.package);
    k.rule_identity(&package.label(), "platform", &files);
    for rel in &files {
        let disk = package.dir.join(rel);
        k.file(
            &workspace.rel_of(&disk),
            crate::build::read_source(&disk, <[u8]>::to_vec)
                .ok()
                .as_deref(),
        );
    }
    for member in members.into_iter().filter(|m| !closure.contains(m)) {
        contribute(session, member, k);
    }
}

/// What a repository platform's outputs are built from beside the binary: its
/// package, its own files package-relative and sorted (`BUILD.buri`,
/// `platform.buri`, sources, `js` files and assets), and every library in its
/// dependencies' closures. One enumeration, so the key and `--watch`'s input
/// set can't disagree.
pub fn platform_inputs(
    workspace: &crate::build::workspace::Workspace,
    platform: &crate::build::buildfile::RepoPlatform,
) -> (Vec<String>, Vec<TargetId>) {
    let rule = &platform.rule;
    let mut files: Vec<String> = vec![String::from("BUILD.buri"), String::from("platform.buri")];
    files.extend(rule.sources.iter().map(|s| s.value.clone()));
    files.extend(
        rule.entries
            .iter()
            .filter_map(|e| e.js.as_ref().map(|j| j.value.clone())),
    );
    files.extend(rule.assets.iter().map(|a| a.value.clone()));
    files.sort();
    files.dedup();
    let mut members: Vec<TargetId> = Vec::new();
    for dep in &rule.dependencies {
        if let Some(t) = workspace.dep_target(&dep.value) {
            members.extend(workspace.closure(t));
        }
    }
    members.sort();
    members.dedup();
    (files, members)
}

/// One target's own contribution to a key: its rule identity, and the contents
/// of the sources that rule names. Factored out of `action_key` so it can also
/// be taken alone — which is what `--explain` reports per closure member, and
/// what makes "editing this file changed this target's key and not that one"
/// something a test can watch rather than something a comment asserts.
fn contribute(session: &Session, member: TargetId, k: &mut KeyBuilder) {
    contribute_as(session, member, k, Content::Bytes);
}

/// How a key reads a source file.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Content {
    /// Every byte. An artifact's key, where a comment edit may move a debug location.
    Bytes,
    /// What the compiler sees ([`crate::parsing::lexer::program_text`]). A test
    /// verdict's key, so a comment or whitespace edit reuses the cached pass.
    Program,
    /// The file less its line comments, `///` lines and trailing blanks
    /// ([`crate::parsing::lexer::located_text`]). An artifact's second key
    /// ([`located_key`], [`located_front_key`]).
    Located,
}

/// What a `.buri` file's [`Content::Located`] reading starts with.
const LOCATED: u8 = b'l';

/// A file's contents as [`Content::Program`] reads them: a `.buri` file's
/// program text, any other file's bytes, tagged so the two readings never meet.
pub fn read_as(rel: &str, bytes: &[u8]) -> Vec<u8> {
    read_with(rel, bytes, b'p', crate::parsing::lexer::program_text)
}

/// [`read_as`] with how a `.buri` file is read, and the tag that reading is
/// told apart by.
fn read_with(rel: &str, bytes: &[u8], tag: u8, text_of: fn(&str, &mut Vec<u8>) -> bool) -> Vec<u8> {
    if rel.ends_with(".buri") {
        let mut out = vec![tag];
        if std::str::from_utf8(bytes).is_ok_and(|text| text_of(text, &mut out)) {
            crate::profile::work(crate::profile::Work::ProgramBytesKeyed, out.len());
            return out;
        }
    }
    let mut out = Vec::with_capacity(bytes.len().saturating_add(1));
    out.push(b'b');
    out.extend_from_slice(bytes);
    out
}

fn contribute_as(session: &Session, member: TargetId, k: &mut KeyBuilder, content: Content) {
    contribute_all(session, &[member], k, content);
}

/// [`contribute_as`] for each of `members` in turn.
fn contribute_all(session: &Session, members: &[TargetId], k: &mut KeyBuilder, content: Content) {
    let workspace = &session.workspace;
    for (member, part) in members.iter().zip(parts(session, members, content)) {
        k.dependency(&part);
        // What a generator produced, rather than only what it was given. The
        // inputs in the part catch an edit to a declared file; this catches
        // everything else that decides the modules this rule is compiled from
        // — the tool's own sources above all, which are in no list here and
        // are what a generator *is*. Without it, editing the tool left every
        // dependent's `link` key where it was and the cache served the old
        // artifact. Outside the part, because a rule has no modules until its
        // generators have run.
        let package = workspace.package(member.package);
        for module in crate::build::generators::modules_of(workspace, *member) {
            k.input(
                &format!("{}/{}", package.label(), module.name),
                module.digest().as_bytes(),
            );
        }
    }
}

/// Each of `members`' rule identity and the digests of the sources it names
/// ([`rule_files`]), read as `content`, as one key apiece, with every
/// member's sources read in one batch.
///
/// A member is in the closure of every suite and artifact that reaches it, so
/// once [`remember_reads`] has been called each is worked out once a run.
/// Before, each key listed and sorted every member's files and looked up each
/// file's digest again, twice per suite.
fn parts(session: &Session, members: &[TargetId], content: Content) -> Vec<ActionKey> {
    let workspace = &session.workspace;
    let id = |m: &TargetId| {
        let dir = workspace.package(m.package).dir.as_os_str();
        (dir.as_encoded_bytes().to_vec(), m.kind.name(), content)
    };
    let mut parts: Vec<Option<ActionKey>> = {
        let memo = READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        members
            .iter()
            .map(|m| {
                memo.as_ref()
                    .and_then(|memo| memo.parts.get(&id(m)).cloned())
            })
            .collect()
    };
    let rules: Vec<(TargetId, Vec<String>)> = (members.iter().zip(&parts))
        .filter(|(_, known)| known.is_none())
        .map(|(&member, _)| (member, rule_files(workspace, member)))
        .collect();
    crate::profile::work(crate::profile::Work::RulesKeyed, rules.len());
    let files: Vec<(&std::path::Path, &str)> = rules
        .iter()
        .flat_map(|(member, sources)| {
            let dir = workspace.package(member.package).dir.as_path();
            sources.iter().map(move |rel| (dir, rel.as_str()))
        })
        .collect();
    let digests = digests(&files, content, crate::profile::Work::SourcesHashedForKeys);
    let mut digests = digests.iter();
    let fresh: Vec<ActionKey> = rules
        .iter()
        .map(|(member, sources)| {
            let package = workspace.package(member.package);
            let mut k = KeyBuilder::part();
            k.rule_identity(&package.label(), member.kind.name(), sources);
            for (rel, digest) in sources.iter().zip(digests.by_ref()) {
                k.file(
                    &workspace.rel_of(&package.dir.join(rel)),
                    digest.as_deref().map(str::as_bytes),
                );
            }
            if let Rule::Library(lib) = workspace.rule(*member) {
                if let Some(proofs) = &lib.proofs {
                    for g in &proofs.guarantees {
                        k.input("proof-guarantee", g.value.as_bytes());
                    }
                }
            }
            k.finish()
        })
        .collect();
    let mut memo = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(memo) = memo.as_mut() {
        for ((member, _), part) in rules.iter().zip(&fresh) {
            memo.parts.insert(id(member), part.clone());
        }
    }
    let unknown = parts.iter_mut().filter(|known| known.is_none());
    for (known, part) in unknown.zip(fresh) {
        *known = Some(part);
    }
    parts.into_iter().flatten().collect()
}

/// The digest of each of `files`, a directory and a path in it, read as
/// `content`, or `None` for one that can't be read.
///
/// A key takes a source's digest rather than its bytes. A source is in the
/// closure of every suite and artifact that reaches it, and hashing its bytes
/// into each of their keys cost a test run more than reading them did; with
/// [`remember_reads`], each is hashed once.
fn digests(
    files: &[(&std::path::Path, &str)],
    content: Content,
    work: crate::profile::Work,
) -> Vec<Option<std::sync::Arc<str>>> {
    let read = |&(dir, rel): &(&std::path::Path, &str)| -> Option<std::sync::Arc<str>> {
        let digest = crate::build::read_source(&dir.join(rel), |bytes| match content {
            Content::Bytes => hash_bytes(bytes),
            Content::Program => hash_bytes(&read_as(rel, bytes)),
            Content::Located => hash_bytes(&read_with(
                rel,
                bytes,
                LOCATED,
                crate::parsing::lexer::located_text,
            )),
        })
        .ok()?;
        crate::profile::work(work, 1);
        Some(digest.into())
    };
    let path = |(dir, rel): &(&std::path::Path, &str)| (path_bytes(dir.join(rel)), content);
    let mut digests: Vec<Option<Option<std::sync::Arc<str>>>> = {
        let memo = READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        files
            .iter()
            .map(|file| {
                memo.as_ref()
                    .and_then(|m| m.reads.get(&path(file)).cloned())
            })
            .collect()
    };
    let missing: Vec<&(&std::path::Path, &str)> = files
        .iter()
        .zip(&digests)
        .filter(|(_, known)| known.is_none())
        .map(|(file, _)| file)
        .collect();
    // Read and hashed in parallel. A library of three hundred and sixty files
    // is three hundred and sixty `open`/`read`/`close` round trips, and those
    // are what the cores are idle for. `parallel::map` returns in index order,
    // so the digests reach the key in the order `files` is in. A few files
    // cost less to read than the threads would to start.
    let fresh: Vec<Option<std::sync::Arc<str>>> = if missing.len() < SERIAL_READS {
        missing.iter().map(|file| read(file)).collect()
    } else {
        crate::parallel::map_items(&missing, |_, file| read(file))
    };
    let mut memo = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(memo) = memo.as_mut() {
        for (file, digest) in missing.iter().zip(&fresh) {
            memo.reads.insert(path(file), digest.clone());
        }
    }
    let unknown = digests.iter_mut().filter(|known| known.is_none());
    for (known, digest) in unknown.zip(fresh) {
        *known = Some(digest);
    }
    digests.into_iter().map(Option::flatten).collect()
}

/// Works out the [`parts`] of every rule the test keys of `targets` read, in
/// one batch, ahead of the keys themselves.
///
/// The keys are taken side by side, and their closures overlap: left to
/// themselves, two keys reaching one rule at once would each read and hash it.
/// A no-op on a process that didn't call [`remember_reads`], which has nowhere
/// to keep them.
pub fn prepare_test_keys(session: &Session, targets: &[TargetId]) {
    let remembering = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_some();
    if !remembering {
        return;
    }
    let workspace = &session.workspace;
    let mut members: Vec<TargetId> = Vec::new();
    for &target in targets {
        members.extend(workspace.closure(target));
        for (dep, _) in workspace.test_dep_edges(target) {
            members.extend(workspace.closure(dep));
        }
    }
    members.sort();
    members.dedup();
    parts(session, &members, Content::Program);
}

/// Below this many files a key reads them on its own thread.
const SERIAL_READS: usize = 32;

/// What keys have worked out, once [`remember_reads`] has been called.
#[derive(Default)]
struct Reads {
    /// The digest of every source a key has read, by path and reading.
    reads: crate::hash::Map<(PathBytes, Content), Option<std::sync::Arc<str>>>,
    /// Every rule's [`parts`], by package directory, kind and reading.
    parts: crate::hash::Map<(PathBytes, &'static str, Content), ActionKey>,
}

/// A path as a map key: its bytes, hashed in one call. `Path`'s own hash
/// reads it a byte at a time for its separators and hashes each component on
/// its own, and looking up a key's sources and the units a build claims that
/// way was a tenth of a large build's `other`. Every path such a map holds is
/// spelled one way, so two spellings of one file never meet in it.
type PathBytes = Vec<u8>;

/// `path` as a [`PathBytes`] key.
fn path_bytes(path: PathBuf) -> PathBytes {
    path.into_os_string().into_encoded_bytes()
}

static READS: std::sync::Mutex<Option<Reads>> = std::sync::Mutex::new(None);

/// From here to the end of the process, a key reads each source once.
///
/// For a command that answers once and exits, `buri build` and `buri test`
/// without `--watch`: it computes a key per suite and per artifact, over
/// closures that overlap, and nothing it does writes a source. A process that
/// answers again after the disk may have moved never calls this.
pub fn remember_reads() {
    let mut memo = READS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    memo.get_or_insert_with(Reads::default);
    crate::diagnostics::SourceMap::keep_reads();
}

/// Every file one rule names, package-relative and sorted: its entry module,
/// its `sources`, its `testing` sources, and its generators' inputs.
///
/// One enumeration, because two answers are built from it and must agree: a
/// build's action key, and the closure a remembered lint answer or a kept
/// language-server analysis is checked against
/// ([`crate::build::sources::closure_of`]). A file in one list and not the
/// other is a file whose edit one of them does not see.
///
/// A generator's input is in it like any other source: the modules it
/// becomes are a function of its bytes, so editing one moves the key exactly
/// as editing a source does.
pub fn rule_files(workspace: &crate::build::workspace::Workspace, member: TargetId) -> Vec<String> {
    let entry = match member.kind {
        RuleKind::Library => "lib.buri",
        RuleKind::Binary => "main.buri",
        RuleKind::Tool => "tool.buri",
    };
    let mut files: Vec<String> = vec![entry.to_string()];
    match workspace.rule(member) {
        Rule::Library(lib) => {
            files.extend(lib.sources.iter().map(|x| x.value.clone()));
            if let Some(testing) = &lib.testing {
                files.push("testing/lib.buri".into());
                files.extend(testing.sources.iter().map(|x| x.value.clone()));
            }
            if let Some(proofs) = &lib.proofs {
                files.extend(proofs.sources.iter().map(|x| x.value.clone()));
            }
        }
        Rule::Binary(bin) => {
            files.extend(bin.sources.iter().map(|x| x.value.clone()));
        }
        Rule::Tool(tool) => {
            files.extend(tool.sources.iter().map(|x| x.value.clone()));
        }
    }
    files.extend(crate::build::generators::inputs(workspace, member));
    files.sort();
    files
}

/// The key for one target's own compilation: its identity and its own sources'
/// contents, and nothing from its dependencies.
///
/// This is not (yet) a cache key — no `compile` action is stored separately —
/// but it is the quantity the incrementality table in
/// `buri docs build/hermeticity` is written in terms of, so `--explain` reports
/// it and the tests compare it between two states of one tree.
fn compile_key(session: &Session, target: TargetId, output: &Output, flags: &Flags) -> ActionKey {
    let mut k = KeyBuilder::new(Action::Compile, flags.mode);
    k.output(output);
    contribute(session, target, &mut k);
    k.finish()
}

/// Reports every action a build of `target` involves, deepest first: one
/// `generate` line per rule that declares a generator, one `compile` line per
/// closure member, then the `link` that consumed them.
fn explain_closure(session: &Session, target: TargetId, output: &Output, flags: &Flags) {
    if !flags.explain {
        return;
    }
    for member in session.workspace.closure(target) {
        if !crate::build::generators::declared(&session.workspace, member).is_empty() {
            crate::build::cache::explain(
                true,
                crate::build::cache::Status::Keyed,
                Action::Generate,
                &session.workspace.label(member),
                &output.platform_label(),
                &crate::build::generators::rule_key(session, member, output, flags),
            );
        }
        let key = compile_key(session, member, output, flags);
        crate::build::cache::explain(
            true,
            crate::build::cache::Status::Keyed,
            Action::Compile,
            &session.workspace.label(member),
            &output.platform_label(),
            &key,
        );
    }
}

/// The key for a test suite: its own sources and data on top of the target's,
/// and the closure of every library its *test* code depends on.
///
/// The last of those was missing, and its absence was a stale-verdict bug
/// rather than a gap in coverage. `test { dependencies }` and a library's
/// `testing { dependencies }` are compiled *into* the suite — `Unit::with_tests`
/// loads the suite's sources, and their imports pull the helper's modules in —
/// but they are deliberately not in [`Workspace::closure`](crate::build::workspace::Workspace::closure),
/// because a test dependency is not a dependency of the thing being shipped. So
/// the base key, which walks the production closure, could not see them: editing
/// a test-only helper left every key unchanged and `buri test` served the
/// previous verdict for a suite whose code had changed.
///
/// Each test dependency contributes its own production closure, because that is
/// what compiling it involves — the helper's own `dependencies` are as much part
/// of the suite as the helper is.
pub fn test_key(
    session: &Session,
    target: TargetId,
    suite: &crate::build::buildfile::TestSuite,
    output: &Output,
    flags: &Flags,
) -> ActionKey {
    let mut k = suite_key(session, target, suite, output, flags, Action::Test);
    goldens(&session.workspace.package(target.package).dir, &mut k);
    // A recording run and a comparing run are two kinds of result and must not
    // share a cache entry. `--update` paints goldens and never compares, so its
    // verdict is always "passed" — it proves a file was written, never that the
    // golden on disk is what a comparing run would paint now. Folding the flag in
    // gives the two runs separate keys, so a recording run neither is served a
    // comparing run's verdict nor writes one a later comparing run is served in
    // place of actually comparing. The `served` gate already keeps `--update`
    // from *reading* the cache at all; this is what keeps what it *writes* from
    // standing in for a comparison (buri-lang/buri#174).
    if flags.update {
        k.input("update", b"1");
    }
    k.finish()
}

/// The key a suite's build is filed under: the test binary it linked, the
/// JavaScript bundle it emitted, the errors that stopped it, or the fact that
/// it had no test to run.
///
/// Known before the front end runs, so a warm run of a failing suite starts its
/// binary or bundle again without checking, monomorphizing, emitting or
/// linking anything. It is [`test_key`]'s closure, read as the program text
/// too, so a comment or whitespace edit finds the record and builds nothing.
/// Such an edit can move the lines a recorded error or a failing test is
/// reported at, so the record writes its spans relative to the tokens around
/// them and reads them back against the edited files (`commands/test.rs`'s
/// `Anchors`). The binary or bundle it names is the one the old bytes built:
/// it differs from what the new bytes would build only in debug locations,
/// which no test prints.
///
/// It differs from [`test_key`] in two ways, each a difference between what a
/// binary depends on and what a verdict does:
///
/// - **No goldens and no `--update`.** They decide what the run does, and a
///   failing suite is run every time. The binary is the same either way.
/// - **The build graph, the `--filter` and the linker.** The graph is every
///   build file's bytes ([`graph_key`]), so a recorded error can't outlive an
///   edit to one. A filtered binary holds only the tests the filter selects.
///   And a binary is what one particular linker produced.
pub fn test_build_key(
    session: &Session,
    target: TargetId,
    suite: &crate::build::buildfile::TestSuite,
    output: &Output,
    flags: &Flags,
    linkers: &mut Linkers,
) -> ActionKey {
    let mut k = suite_key(session, target, suite, output, flags, Action::Build);
    k.dependency(&graph_key(session, flags));
    if let Some(filter) = &flags.filter {
        k.input("filter", filter.as_bytes());
    }
    if target_of(output).platform.is_native() {
        let identity = linkers.identity(target_of(output), profile_of(flags));
        k.linker(&identity.name, &identity.version);
        k.input("libc", identity.link.as_bytes());
    }
    k.finish()
}

/// The linker each target links with, as [`test_build_key`] names it, asked
/// of [`link::select`] once a run rather than once a suite.
///
/// Choosing searches `PATH` and reads the libc's files, and every native suite
/// of a run links with the same linker. A run is short enough that nothing is
/// installed under it; a watch loop starts each pass with a new one. A target
/// no linker can link is named by empty terms: its link reports the refusal.
#[derive(Default)]
pub struct Linkers(crate::hash::Map<String, link::LinkerIdentity>);

impl Linkers {
    fn identity(&mut self, target: Target, profile: Profile) -> &link::LinkerIdentity {
        self.0
            .entry(format!("{target:?} {profile:?}"))
            .or_insert_with(|| {
                crate::profile::work(crate::profile::Work::LinkersSelectedForKeys, 1);
                link::select(target, profile).map_or_else(
                    |_| link::LinkerIdentity {
                        name: String::new(),
                        version: String::new(),
                        link: String::new(),
                    },
                    |linker| linker.identity(),
                )
            })
    }
}

/// Every build file's bytes: `REPO.buri`, then each package's `BUILD.buri` in
/// the graph's order. See [`test_build_key`].
pub fn graph_key(session: &Session, flags: &Flags) -> ActionKey {
    let workspace = &session.workspace;
    let mut known = workspace
        .graph_keys
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, key)) = known.iter().find(|(mode, _)| *mode == flags.mode) {
        return key.clone();
    }
    // The text the graph was loaded from, which the session holds: reading
    // the files again would only cost a second read of each.
    let mut k = KeyBuilder::new(Action::Build, flags.mode);
    let text = |id| session.map.text(id).as_bytes();
    k.file("REPO.buri", session.map.find("REPO.buri").map(text));
    for package in &workspace.packages {
        let file = package.dir.join("BUILD.buri");
        k.file(&workspace.rel_of(&file), Some(text(package.build_file_id)));
    }
    let key = k.finish();
    known.push((flags.mode, key.clone()));
    key
}

/// The closure [`test_key`] and [`test_build_key`] share: the target's, each
/// test dependency's, and the suite's own sources, read as [`Content::Program`].
fn suite_key(
    session: &Session,
    target: TargetId,
    suite: &crate::build::buildfile::TestSuite,
    output: &Output,
    flags: &Flags,
    action: Action,
) -> KeyBuilder {
    let content = Content::Program;
    let base = action_key_as(session, target, output, flags, action, content);
    let mut k = KeyBuilder::new(action, flags.mode);
    k.dependency(&base);
    // An instrumented build and its verdicts are never a plain run's, or the
    // reverse (`.notes/COVERAGE.md`). Absent from a plain key, which keeps it.
    if flags.coverage {
        k.input("coverage", if flags.mcdc { b"mcdc" } else { b"1" });
    }
    // Sorted and deduplicated: `test_dep_edges` yields declaration order, and a
    // key must not depend on the order two `dependencies` entries were written
    // in — nor count a helper twice because two of them reach it.
    let production = session.workspace.closure(target);
    let mut test_closure: Vec<TargetId> = Vec::new();
    for (dep, _) in session.workspace.test_dep_edges(target) {
        test_closure.extend(session.workspace.closure(dep));
    }
    test_closure.sort();
    test_closure.dedup();
    for member in test_closure {
        // A helper that is also a production dependency is already in the base
        // key. Contributing it again would be harmless but would make the key
        // depend on how a target reached it, which is not a fact about the
        // suite.
        if production.contains(&member) {
            continue;
        }
        contribute_as(session, member, &mut k, content);
    }
    let package = session.workspace.package(target.package);
    let mut files: Vec<String> = suite.sources.iter().map(|x| x.value.clone()).collect();
    files.sort();
    k.rule_identity(&package.label(), "test", &files);
    let own: Vec<(&std::path::Path, &str)> = (files.iter())
        .map(|rel| (package.dir.as_path(), rel.as_str()))
        .collect();
    for (rel, digest) in files.iter().zip(digests(
        &own,
        Content::Program,
        crate::profile::Work::SourcesHashedForKeys,
    )) {
        k.file(rel, digest.as_deref().map(str::as_bytes));
    }
    k
}

/// Every golden in the package's `test/__snapshots__`, which a snapshot
/// compares against (`cli/runtime/snapshot.rs`), so a suite's verdict depends
/// on them as much as on its sources.
///
/// The whole directory rather than the goldens this suite reads: which names a
/// suite snapshots is known only once it runs. A golden is `<name>.png`. A
/// `<name>.diff.png` is not one: the runtime writes it beside a changed
/// snapshot and removes it on a pass, so keying it would move the key under
/// the run that stores it. Sorted, so the key does not depend on the order the
/// directory lists in. Its being absent adds nothing, which is what a package
/// with no goldens has always keyed.
fn goldens(package_dir: &std::path::Path, k: &mut KeyBuilder) {
    for rel in golden_files(package_dir) {
        k.file(&rel, std::fs::read(package_dir.join(&rel)).ok().as_deref());
    }
}

/// The goldens [`goldens`] keys, package-relative and sorted. `--watch`
/// watches the same list.
pub fn golden_files(package_dir: &std::path::Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(package_dir.join("test").join("__snapshots__")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".png") && !n.ends_with(".diff.png"))
        .map(|n| format!("test/__snapshots__/{n}"))
        .collect();
    names.sort();
    names
}

/// The middle end and then the JavaScript backend, over one monomorphized
/// program, for a JS or WEB `target`.
///
/// A JavaScript artifact is text, so the answer is a `String`. A native
/// artifact is objects and then a link, which [`compile_objects`] and the
/// `link` step produce.
pub fn emit(
    program: &mut monomorphize::Program,
    tables: &crate::compiler::semantics::types::Tables,
    target: Target,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Result<String, Diagnostics> {
    emit_all(program, tables, target, flags, diagnostics).map(|(module, _)| module)
}

/// The middle end and then the JavaScript backend, for a test suite run on
/// JavaScript: the module as text, because `buri test` appends its driver to
/// it before running it.
///
/// Unminified ([`Js::emit_unminified`](crate::compiler::backend::js::Js::emit_unminified)):
/// the bundle is run once and thrown away, so the minifier's passes are
/// seconds spent on bytes nobody keeps.
pub fn emit_test_bundle(
    program: &mut monomorphize::Program,
    tables: &crate::compiler::semantics::types::Tables,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Result<String, Diagnostics> {
    prepare_for_js(program);
    let emitting = crate::profile::enter(crate::profile::Phase::Emit);
    let units = match crate::compiler::backend::js::Js.emit_unminified(
        program,
        tables,
        profile_of(flags),
    ) {
        Ok(units) => units,
        Err(errors) => {
            diagnostics.extend(errors.items);
            return Err(std::mem::take(diagnostics));
        }
    };
    drop(emitting);
    match units
        .into_iter()
        .next()
        .map(|unit| String::from_utf8(unit.bytes))
    {
        Some(Ok(module)) if flags.coverage => Ok(module + crate::build::coverage::JS),
        Some(Ok(module)) => Ok(module),
        _ => {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                String::from("internal error: the backend emitted no text module"),
            ));
            Err(std::mem::take(diagnostics))
        }
    }
}

/// [`emit`], and the chunks `core/lazy` split out beside the module.
///
/// Two functions rather than one because the chunks are a build-system
/// concern — they are files, written and cached beside the artifact — and every
/// caller that only wants a program to run wants [`emit`].
///
/// The JavaScript backend reads nothing of `_target` but the platform it is
/// for, which only a native build varies.
pub fn emit_all(
    program: &mut monomorphize::Program,
    tables: &crate::compiler::semantics::types::Tables,
    _target: Target,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Result<(String, Vec<String>), Diagnostics> {
    emit_reusing(program, tables, flags, None, diagnostics)
}

/// [`emit_all`], taking what the program renders to from `cache` when an
/// earlier build rendered the same generated code ([`Generated::key`]).
///
/// An edit moves the `link` key of every program whose closure holds the
/// edited file, and most of those programs reach nothing the edit changed:
/// their generated code is the code they had, and the minifier is most of
/// what emitting it costs.
///
/// `link` is the cache, the `link` key the module goes in under, and whether
/// it goes in as emitted: then the entry here names that one rather than
/// holding a second copy of the text.
///
/// [`Generated::key`]: crate::compiler::backend::js::Generated::key
fn emit_reusing(
    program: &mut monomorphize::Program,
    tables: &crate::compiler::semantics::types::Tables,
    flags: &Flags,
    link: Option<(&Cache, &ActionKey, bool)>,
    diagnostics: &mut Diagnostics,
) -> Result<(String, Vec<String>), Diagnostics> {
    let profile = profile_of(flags);
    prepare_for_js(program);
    let emitting = crate::profile::enter(crate::profile::Phase::Emit);
    let mut generated =
        match crate::compiler::backend::js::Js.generate(program, tables, profile, true) {
            Ok(generated) => generated,
            Err(errors) => {
                diagnostics.extend(errors.items);
                return Err(std::mem::take(diagnostics));
            }
        };
    let key = link.map(|_| {
        let mut k = KeyBuilder::new(Action::Codegen, flags.mode);
        k.input("javascript", &generated.key().to_le_bytes());
        k.finish()
    });
    if let Some(((cache, ..), key)) = link.zip(key.as_ref()) {
        if let Some((module, chunks)) = emitted_before(cache, key) {
            crate::profile::work(crate::profile::Work::JsProgramsReused, 1);
            return Ok((module, chunks));
        }
    }
    crate::profile::work(crate::profile::Work::JsProgramsRendered, 1);
    let units = generated.render();
    drop(emitting);
    // Unit zero is the module; anything after it is a `core/lazy` chunk, in
    // `$lazy`'s own numbering. The vector is the shape because a native build
    // emits one object per codegen unit; taking element zero here is the
    // JavaScript artifact's whole link step.
    let mut text = Vec::new();
    for unit in units {
        match String::from_utf8(unit.bytes) {
            Ok(source) => text.push(source),
            Err(_) => {
                diagnostics.push(Diagnostic::error(
                    Span::NONE,
                    String::from("internal error: the backend emitted bytes that are not text"),
                ));
                return Err(std::mem::take(diagnostics));
            }
        }
    }
    if let Some(((cache, link, as_emitted), key)) = link.zip(key.as_ref()) {
        if as_emitted {
            cache.put(key, &encode_parts(["link", link.as_str()].into_iter()));
        } else {
            let parts = std::iter::once("text").chain(text.iter().map(String::as_str));
            cache.put(key, &encode_parts(parts));
        }
    }
    let mut text = text.into_iter();
    match text.next() {
        Some(module) => Ok((module, text.collect())),
        None => {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                String::from("internal error: the backend emitted no codegen unit"),
            ));
            Err(std::mem::take(diagnostics))
        }
    }
}

/// The module and chunks [`emit_reusing`] stored under `key`: as text, or as
/// the `link` entry that holds them as emitted, which [`finish_output`] lays
/// out as reads, module, stylesheet and chunks.
fn emitted_before(cache: &Cache, key: &ActionKey) -> Option<(String, Vec<String>)> {
    let parts = decode_parts(&cache.get(key)?)?;
    match parts.split_first()? {
        (tag, [link]) if tag == "link" => {
            let parts = decode_parts(&cache.get(&ActionKey::parse(link)?)?)?;
            match parts.as_slice() {
                [_reads, module, _stylesheet, chunks @ ..] => {
                    Some((module.clone(), chunks.to_vec()))
                }
                _ => None,
            }
        }
        (_text, [module, chunks @ ..]) => Some((module.clone(), chunks.to_vec())),
        _ => None,
    }
}

/// The middle end, composed for JavaScript, which a WEB artifact is too.
///
/// **This and [`prepare_for_native`] are the one place a pipeline is chosen.**
/// `middle::run` is layer A, and every backend consumes it; `middle::native` is
/// the native branch — `derives`, `closures`, `rc` — and JavaScript must not
/// run it: closure conversion is a pessimisation in a language with closures, a
/// run-time descriptor walk is what the JS runtime wants, and reference
/// counting is pointless in front of a garbage collector (`middle/mod.rs`, "Two
/// layers").
///
/// They live here rather than behind [`Backend::emit`](backend::Backend::emit)
/// because `middle::native` needs the program by `&mut` and a backend is handed
/// it by `&` — which is the type saying that a backend transforms nothing. So
/// the composition is the build system's: [`emit`] and [`emit_test_bundle`]
/// call this, [`compile_objects`] calls [`prepare_for_native`], and none of
/// them decides anything else about the middle end.
///
/// Both profiles run the same passes, so that `release_and_debug_agree` keeps
/// covering the middle end rather than only the part of it release turns on.
pub fn prepare_for_js(program: &mut monomorphize::Program) {
    let _phase = crate::profile::enter(crate::profile::Phase::Middle);
    // A chunk is a second file beside the artifact, so only a target that
    // writes files can have one. `middle::chunks` takes `core/lazy`'s `load`
    // back out everywhere else, which is the identity the module promises.
    middle::use_engine(program);
    middle::run(program, &middle::Options { split_lazy: true });
}

/// The middle end, composed for a native target ([`prepare_for_js`]), as a
/// release build composes it.
///
/// The reference-counting analysis comes back out, because the native branch's
/// last pass is the analysis [`lower::run`] would otherwise redo.
pub fn prepare_for_native(program: &mut monomorphize::Program) -> middle::Planned {
    derive_for_native(program, Profile::Release);
    let _phase = crate::profile::enter(crate::profile::Phase::Middle);
    middle::native_except(
        program,
        &mut middle::rc::Fixed::default(),
        middle::Replays::default(),
        &[],
        false,
    )
}

/// [`prepare_for_native`] up to [`middle::derive`], where each function's
/// [key](middle::keys) is taken.
fn derive_for_native(program: &mut monomorphize::Program, profile: Profile) {
    let _phase = crate::profile::enter(crate::profile::Phase::Middle);
    middle::use_runtime_seeks(program, profile == Profile::Release);
    middle::run(program, &middle::Options { split_lazy: false });
    middle::derive(program, profile == Profile::Release);
}

/// The profile a set of flags names. One place, because `--release` decides
/// three things — inlining budget, defensive aborts, and name mangling — and
/// they must not be able to disagree about which build this is.
pub fn profile_of(flags: &Flags) -> Profile {
    mode_profile(flags.mode)
}

/// What an `Output` names, in the form a backend wants it.
pub fn target_of(output: &Output) -> Target {
    Target {
        platform: output.platform(),
        arch: output.arch(),
    }
}

/// The key for one codegen unit.
///
/// ```text
/// codegen_key(unit) = H(Codegen, toolchain_version, mode, platform, arch,
///                       backend.name(), backend.identity(),
///                       H(the unit's lowered IR),
///                       H(the layout of every type the unit names))
/// ```
///
/// Content-addressed **on the IR**, not on source files, and that is the
/// decision the whole incremental story rests on. Keying a unit on the sources
/// of the module it came from — the way [`contribute`] keys a target — is wrong
/// in both directions. It is *unsound*, because a monomorphized unit contains
/// instantiations requested by other modules, so `core/list`'s object for a
/// program depends on which types that program maps over; and it is
/// *imprecise*, because reformatting a comment changes a file's bytes and not
/// one instruction of its IR.
///
/// The cost is that computing the key requires running the front end and the
/// whole middle end, so a `codegen` action can never be skipped without doing
/// the analysis. That is acceptable and nearly free here: the expensive half of
/// a native build is the half the key is protecting.
///
/// # Why no program is in it
///
/// One unit's object is the same in every program whose IR and layouts for it
/// are the same, so the key names neither the program nor its package. The
/// first program to emit a unit files it and every other program of the build
/// restores it, through the cache and `Flights`. On the `full` goals workspace
/// that's 2,481 of 3,231 units, 18% of a cold dev build's CPU and 72% of a
/// release build's.
///
/// It holds because nothing a backend reads names the program. `Options` is
/// the profile and the target, both in the key. The LLVM backend names each
/// module by its unit alone, which matters on ELF, where the module name is an
/// `STT_FILE` symbol in the object. Lifted closures are numbered within their
/// parent function (`middle::closures`), so their symbols, and the IR of every
/// caller, don't move with the rest of the program. If a backend ever writes a
/// path into an object, such as debug info's `DW_AT_comp_dir`, that path goes
/// back into the keys of the units that carry it.
///
/// The native object path is what calls this: it runs the front end and the
/// middle end, asks `unit_hashes` for a unit's IR and layout hashes, and gets
/// one key per unit back.
pub fn codegen_key(
    output: &Output,
    flags: &Flags,
    backend_name: &str,
    backend_identity: &str,
    ir_hash: &str,
    layout_hash: &str,
) -> ActionKey {
    let mut k = KeyBuilder::new(Action::Codegen, flags.mode);
    k.output(output);
    k.backend(backend_name, backend_identity);
    k.input("ir", ir_hash.as_bytes());
    k.input("layout", layout_hash.as_bytes());
    k.finish()
}

/// The `link` key for a native artifact.
///
/// ```text
/// link_key = H(Link, toolchain_version, mode, platform, arch,
///              linker.name(), linker.version(), linker.link_identity(),
///              [codegen_key(u) for u in units],   // ordered
///              runtime_archive_hash)
/// ```
///
/// Ordered, because link order determines symbol resolution order and therefore
/// determines the bytes. The runtime archive is in it because editing the
/// runtime relinks every artifact and recompiles none, and nothing else in
/// this key would notice.
///
/// This is a *different function* from `action_key(.., Action::Link)`, which
/// stays exactly what it was and is what a JavaScript artifact is keyed on. The
/// two do not meet: a native artifact is the ordered product of its objects,
/// and a JavaScript one is the product of its closure's sources.
pub fn link_key(
    output: &Output,
    flags: &Flags,
    linker: &link::CDriver,
    unit_keys: &[ActionKey],
) -> ActionKey {
    link_key_of(flags.mode, target_of(output), &linker.identity(), unit_keys)
}

/// [`link_key`] without a repository, which is what makes the three claims it
/// rests on testable as claims rather than as the shadow of a build: that the
/// unit keys enter **in order**, that the linker's identity enters at all, and
/// that the runtime archive's digest enters it.
pub fn link_key_of(
    mode: crate::commands::arguments::BuildMode,
    target: Target,
    linker: &link::LinkerIdentity,
    unit_keys: &[ActionKey],
) -> ActionKey {
    let mut k = KeyBuilder::new(Action::Link, mode);
    k.platform(target.platform, target.arch);
    k.linker(&linker.name, &linker.version);
    // *How* the link runs, beside *who* runs it. The linker's banner does not
    // move when a toolchain gains a musl sysroot and starts linking
    // `-static-pie` against it, and the artifact is a different file — so
    // without this term the rebuilt toolchain is served the old one's
    // executable. See [`link::CDriver::link_identity`].
    k.input("libc", linker.link.as_bytes());
    for key in unit_keys {
        k.dependency(key);
    }
    k.input("runtime", runtime_archive_hash().as_bytes());
    // A written program is another file than lld's link of the same units.
    if crate::build::direct::wanted(target, mode_profile(mode)) {
        k.input("direct", b"1");
    }
    k.finish()
}

fn mode_profile(mode: crate::commands::arguments::BuildMode) -> Profile {
    if mode.is_release() {
        Profile::Release
    } else {
        Profile::Debug
    }
}

/// The runtime archive's hash, computed once for this process.
///
/// SHA-256 over six megabytes of embedded archive, and the archive is a
/// *constant of this binary* — `include_bytes!` at `runtime_native::ARCHIVE`. A
/// `buri test //...` builds a `link` key per suite, so a five-suite repository
/// hashed the same six megabytes five times and spent longer on it than on its
/// own front end. The term in the key is unchanged; only the number of times it
/// is computed is.
pub(crate) fn runtime_archive_hash() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(runtime_native::archive_hash)
}

/// The `net`/`crypto` a link for `target` can answer, which is the archive it
/// will link against: the baked host archive for a host target, and the cross
/// archive `runtime_cross` builds for a cross one.
///
/// This is what makes a cross `net` program refuse *by name* at compile time
/// rather than at the system linker: the first cross archive is net-off and
/// crypto-off (`ring` cannot cross from a bare macOS host), so a cross build of
/// a program that reaches networking is told which operations its target's
/// runtime has no body for. A pure function of the toolchain and the target — it
/// reads the feature *decision*, not a built archive, so it costs nothing during
/// codegen.
fn runtime_features_for(target: Target) -> (bool, bool) {
    if link::is_host_target(target) {
        (runtime_native::net(), runtime_native::crypto())
    } else {
        crate::build::runtime_cross::features_for(target)
    }
}

/// Whether this toolchain can produce and link a native artifact for `target`.
///
/// Three questions, and a `false` from any of them means the build refuses with
/// the diagnostic it refused with before any of this existed. That is the gate
/// every native build passes through: nothing here changes what a
/// `--output=linux/x86_64` build does on a toolchain with no native backend
/// compiled in.
///
/// `backend::select` answers the *target* question and not merely the platform
/// one, which is what this relies on: the development backend has a triple it
/// has no stencil library for, and without that a host of that kind would be
/// told the build is ready and then refused inside the emission. A JavaScript
/// target is never ready, because no host links one ([`link::can_link`]).
pub fn native_ready(target: Target, profile: Profile) -> bool {
    native_gap(target, profile).is_none()
}

/// One reason this toolchain cannot produce a native artifact, in the three
/// pieces every refusal site prints: what was asked for, what is missing, and
/// what to do. [`native_gap`] is what fills it in.
pub struct NativeGap {
    /// The output, spelled the way a build file and `--output` spell it —
    /// `linux/x86_64`, or `macos` where the output named no architecture.
    ///
    /// **Not the target triple**, which is what this said first and what the
    /// goldens caught: a triple is `aarch64-unknown-linux-musl` on one host and
    /// `x86_64-apple-darwin` on another for the same *declared* output, so a
    /// recorded diagnostic holding one pins the runner. This is the spelling
    /// the reader wrote, `tests/harness/case.rs` already has a placeholder for
    /// each half of it, and the triple is `backend::triple_text`'s business
    /// rather than a diagnostic's.
    pub output: String,
    /// Which of the three is missing.
    pub reason: String,
    /// What the reader can do about it.
    pub fix: String,
}

/// Why this toolchain cannot produce a native artifact for `target` under
/// `profile` — the same three questions [`native_ready`] asks, answered as a
/// sentence instead of as a `false` — or `None` where it can.
///
/// The `bool` came first and it threw the answer away, which is the whole of
/// what two reports were about. `backend::select` already computed a reason and
/// `native_ready` discarded it, so a `--release` build on a toolchain without
/// `backend-llvm` and a `linux/x86_64` output on a mac were refused with the
/// same sentence — *"the macos backend is not implemented"*, *"this toolchain
/// emits JavaScript"* — and neither half was true on a host whose debug native
/// build of the same output had just succeeded (buri-lang/buri#25,
/// buri-lang/buri#26).
///
/// The order is structural rather than arbitrary: the **host** questions come
/// first, because a cross target is refused whatever the profile and saying
/// "install `backend-llvm`" to somebody on a mac asking for Linux would be
/// advice that does not help. The profile question is last, and it is the only
/// one whose fix is about the *invocation* rather than about the machine.
pub fn native_gap(target: Target, profile: Profile) -> Option<NativeGap> {
    let output = match target.arch {
        Some(arch) => format!("{}-{}", target.platform.machine(), arch.slug()),
        None => target.platform.machine().to_string(),
    };
    let js = "add `{ platform: \"node\" }` to `outputs`";
    // The host, first: a cross target is refused on every profile and by a
    // constant this file cannot change.
    if !link::can_link(target) {
        return Some(NativeGap {
            // **Neither the host nor the target is named in this sentence**,
            // and that is the harness's constraint rather than a shortage of
            // words: `tests/harness/case.rs` has no `HOST_ARCH` placeholder,
            // because a runner's architecture is a property of the machine
            // rather than of the toolchain, and a golden holding one would pin
            // the machine. The target's own triple carries the host's
            // architecture whenever the output declared none, so naming either
            // makes this text move from runner to runner. Both are in the
            // diagnostic anyway — the target in the headline, the machine that
            // could build it in the fix — and `commands/test.rs` reuses this
            // reason under a headline of its own.
            reason: "a macOS output links against Apple's libSystem, so only a macOS host \
                     of the same architecture builds one"
                .to_string(),
            fix: format!("build this output on a {output} host, or {js}"),
            output,
        });
    }
    // The backend last, because it is the only one of the three whose answer
    // depends on the profile and the only one a different invocation can change.
    let no_runtime = (!runtime_native::AVAILABLE).then(|| {
        (
            "this toolchain carries no native runtime archive: `cli/build.rs` builds one for \
             a macOS or Linux host, and writes nothing on any other"
                .to_string(),
            format!("{js}, or install a toolchain built on macOS or Linux"),
        )
    });
    let (reason, fix) = no_runtime.or_else(|| {
        let reason = backend::select(target, profile).err()?;
        Some((reason, backend::refusal_fix(target, profile, &output, js)))
    })?;
    Some(NativeGap {
        output,
        reason,
        fix,
    })
}

/// [`NativeGap`] as the diagnostic every refusal site prints.
///
/// One function so that `buri build`, `buri test` and `--check-reproducible`
/// cannot describe the same gap three ways.
pub fn no_native_artifact(gap: &NativeGap, span: Span) -> Diagnostic {
    Diagnostic::templated("native-artifact-unavailable", span)
        .with_bind("output", gap.output.clone())
        .with_bind("reason", gap.reason.clone())
        .with_bind("fix", gap.fix.clone())
}

/// One unit's two hashes: the lowered IR it is made of, and the layout of every
/// type it names.
///
/// The IR hash covers bytes a [`Keyer`](super::unit_key::Keyer) writes from
/// each function's structure: every field emission reads, with callees and
/// types named by content, never by `FuncIdx` or `TypeId`. The layout hash is
/// made of the closure digest of each type the unit names ([`Shapes::closure`]).
///
/// The types a unit "names" are the aggregates in its functions' signatures, in
/// their values' types, and in the structural operations that take one. But the
/// set a backend can ask `Layouts::of` about is **larger** than that, and the
/// difference is what buri-lang/buri#196 was: a generic intrinsic's body reads
/// the layout of a type its lowered signature has *erased*. `alloc.copyOut`'s
/// signature is `[Carried<T>]`, a list whose shallow `Layout` is `{ ptr, len }`
/// whatever `T` is — so a change to `T`'s shape moved neither the IR
/// (the body is `= runtime`) nor a one-level layout of the type the unit names.
/// The backend recovers `T` from the signature and emits a copy walk sized to
/// it, so the *bytes* moved while the *key* did not, and the incremental build
/// served a copy stencil for the old shape — a heap corruption a cold build
/// never produced.
///
/// So the layout term is the **transitive closure** of every type a named type
/// reaches: its type arguments, an array's element, a tuple's or a closure's
/// parts, and a struct's or enum's field types. That is the whole set a unit's
/// glue can be sized from, reached across the pointers and erased carriers a
/// one-level `Layout` stops at. An inlined field was already caught by the
/// owner's own computed layout; a field behind a pointer, a list element, or an
/// erased carrier's element is caught now. See [`Shapes::closure_signature`].
///
/// The digests are sorted by value, not by `TypeId`. A `TypeId` is a
/// program-global interning index, so ordering by it makes an unrelated unit's
/// term depend on which types some other module happened to name first — the
/// same defect the IR hash would have if it named callees by `FuncIdx`. A
/// digest is derived from content, so the term moves only when a layout this
/// unit names moves.
///
/// A unit `known` has hashes for is not keyed again: they are its hashes, from
/// another program's lowering of it ([`lower_unbuilt`]). Who names a function
/// from another unit, and which bodies from other units the unit takes
/// ([`linkage::copied_into`]), are in the hash only where `linkage` says the
/// backend reads them.
///
/// [`linkage::copied_into`]: crate::compiler::backend::linkage::copied_into
///
/// With `symbols`, each unit's hashes hold its functions' prints too
/// ([`super::test_prints`]), taken from the same bytes.
fn unit_hashes(
    program: &ir::Program,
    tables: &Tables,
    linkage: bool,
    declared: Option<&crate::compiler::semantics::layered::Dense<FuncIdx, String>>,
    known: &[Option<UnitHashes>],
    symbols: Option<&super::test_prints::Symbols>,
) -> Vec<UnitHashes> {
    let printing = symbols.is_some();
    let elsewhere = linkage.then(|| crate::compiler::backend::linkage::named_elsewhere(program));
    // First each unit's IR bytes and the aggregates it names, a unit at a
    // time over the cores this machine has. Both are a pure function of the
    // unit's members, and nothing here writes to the program, so the only
    // per-worker state is a `Keyer`. `parallel::map_items_with` returns in
    // index order, which is what keeps `keys` in unit order for
    // `codegen_units_for` and in link order for `link_key`.
    let units: Vec<_> = program.units.iter().zip(known).collect();
    let owned = owned_rows(program);
    let named = crate::parallel::map_items_with(
        &units,
        || {
            let mut keyer = super::unit_key::Keyer::new(program, tables);
            keyer.names = printing.then(Default::default);
            (keyer, super::test_prints::Scratch::default())
        },
        |(keyer, scratch), _, &(unit, known)| {
            if known.is_some() {
                return (String::new(), Vec::new(), Vec::new(), None);
            }
            keyer.begin();
            let mut compared = Vec::new();
            let mut copied = Vec::new();
            let mut prints = super::test_prints::UnitPrints::default();
            // The types each function's print names, in the order it first
            // names them, one function after another, and how many each.
            let mut named = Vec::new();
            let mut counts = Vec::new();
            for &at in &unit.funcs {
                let start = keyer.function(program.funcs.get(at), at);
                let end = keyer.bytes.len();
                let compares = compared.len();
                beyond_rendering(program, &owned, at, declared, keyer, &mut compared);
                if let (Some(names), Some(symbols)) = (&keyer.names, symbols) {
                    let compares = (compared.get(compares..).unwrap_or_default().iter())
                        .filter_map(|ty| program.cell_equal.get(ty))
                        .map(|&f| *symbols.get(f));
                    // What `beyond_rendering` wrote is how the object reaches
                    // other units, which differ from binary to binary, so a
                    // print stops at the function's own bytes.
                    let refs = names
                        .funcs
                        .get(..names.funcs.partition_point(|r| r.end <= end));
                    prints.push(
                        scratch,
                        symbols,
                        at,
                        keyer.bytes.get(..end).unwrap_or_default(),
                        (start, refs.unwrap_or_default()),
                        compares,
                    );
                    named.extend_from_slice(&names.types);
                    counts.push(names.types.len());
                }
                // The LLVM backend drops a function no other unit names
                // (`backend::linkage`), so who names it is part of the object.
                // Not of a print: which other units there are is the binary's.
                let elsewhere = elsewhere.as_ref().is_some_and(|named| *named.get(at));
                keyer.tag(u8::from(elsewhere));
                if linkage {
                    crate::compiler::backend::linkage::copied_into(
                        program,
                        program.funcs.get(at),
                        &mut copied,
                    );
                }
            }
            // The backend copies these bodies from other units into this one's
            // object, so each is in the bytes, and the types it names in the
            // layout term.
            if linkage {
                keyer.tag(5);
                keyer.len(copied.len());
                for (at, _) in copied {
                    let _ = keyer.function(program.funcs.get(at), at);
                    beyond_rendering(program, &owned, at, declared, keyer, &mut compared);
                }
            }
            let types = std::mem::take(&mut keyer.named);
            compared
                .sort_unstable_by_key(|ty: &crate::compiler::semantics::types::Ty| ty.identity());
            compared.dedup();
            (
                hash_bytes(&keyer.bytes),
                types,
                compared,
                printing.then_some((prints, named, counts)),
            )
        },
    );
    // Then each unit's layout term, on this thread, against the one
    // [`ShapeMemo`] every program over these tables shares, so that each type
    // is rendered and closed over once per build. The units of a program reach
    // mostly the same types, and a memo per core did each of them once per
    // core.
    let mut memo = tables
        .later::<UnitMemo>()
        .shapes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut shapes = Shapes::new(tables, &mut memo);
    // Each type's print, by its index, once a print names it.
    let mut type_prints = vec![None; if printing { program.types.len() } else { 0 }];
    known
        .iter()
        .zip(named)
        .map(|(known, (ir, types, compared, prints))| match known {
            Some(known) => known.clone(),
            None => UnitHashes {
                ir,
                layout: shapes.closure_signature(types.iter().map(|id| program.types.get(*id).ty)),
                compared,
                // Each function's print with the types it names, rather than
                // its unit's: an edit that adds a type to a unit moves only
                // the functions that name it.
                prints: prints.map(|(mut prints, named, counts)| {
                    let mut named = named.into_iter();
                    for (print, count) in prints.funcs.iter_mut().zip(counts) {
                        let types = (named.by_ref().take(count))
                            .map(|id| type_print(program, &mut shapes, &mut type_prints, id));
                        print.with_types(types);
                    }
                    std::sync::Arc::new(prints)
                }),
            },
        })
        .collect()
}

/// The print of type `id`: its name and its layout, closed over the types it
/// reaches ([`Shapes::closure`]), taken once per program into `memo`, which
/// has a place for each of the program's types.
fn type_print(
    program: &ir::Program,
    shapes: &mut Shapes,
    memo: &mut [Option<u128>],
    id: ir::TypeId,
) -> u128 {
    #[expect(
        clippy::indexing_slicing,
        reason = "`memo` has a place for each of the program's types"
    )]
    let at = &mut memo[id.index()];
    *at.get_or_insert_with(|| {
        let info = program.types.get(id);
        let closure = shapes.closures(std::iter::once(info.ty));
        super::test_prints::type_print(&info.name, closure.as_flattened())
    })
}

/// Appends to the unit's bytes what function `at`'s object reads that the
/// function itself doesn't hold, and to `compared` the types whose comparison
/// it may hand a row that keeps what it's given ([`Extra::Owned`]).
///
/// - A closure's thunk passes each argument the way the target takes it
///   (`ir::Facts::params`), which rc decides from the target's body.
/// - The backend's [`declared`](backend::Backend::declared) term, for `at`
///   and for each function it names from another unit.
/// - Such a row carries the type of an argument, of the answer, or of a list
///   element of either, called here or as `at`'s own body.
///
/// [`Extra::Owned`]: crate::compiler::backend::runtime_table::Extra::Owned
fn beyond_rendering(
    program: &ir::Program,
    owned: &Owned,
    at: FuncIdx,
    declared: Option<&crate::compiler::semantics::layered::Dense<FuncIdx, String>>,
    keyer: &mut super::unit_key::Keyer<'_>,
    compared: &mut Vec<crate::compiler::semantics::types::Ty>,
) {
    use crate::compiler::semantics::types::TyKind;
    let runtime = |f: &ir::Func| f.runtime().is_some_and(|r| *owned.runtimes.get(r.key));
    let mut carried = |types: &mut dyn Iterator<Item = ir::Type>| {
        for t in types {
            let ir::Type::Agg(agg) = t else { continue };
            let ty = program.types.get(agg.id()).ty;
            compared.push(ty);
            if let TyKind::Array(element) = ty.kind() {
                compared.push(*element);
            }
        }
    };
    let func = program.funcs.get(at);
    if runtime(func) {
        carried(&mut func.sig.params.iter().copied().chain([func.sig.ret]));
    }
    if let Some(declared) = declared {
        keyer.str(declared.get(at));
    }
    let Some(code) = func.code() else { return };
    for inst in code.blocks().iter().flat_map(|b| &b.insts) {
        let named = match inst {
            ir::Inst::Call {
                dest,
                func: callee,
                args,
            } => {
                if runtime(program.funcs.get(*callee)) {
                    carried(&mut std::iter::once(dest).chain(args).map(|v| code.ty_of(*v)));
                }
                *callee
            }
            // A backend calls an intrinsic's row as it calls a runtime
            // function's, so a row that keeps what it's given compares it.
            ir::Inst::CallIntrinsic {
                dest, key, args, ..
            } => {
                if *owned.intrinsics.get(*key) {
                    carried(&mut std::iter::once(dest).chain(args).map(|v| code.ty_of(*v)));
                }
                continue;
            }
            ir::Inst::MakeClosure { func: target, .. } => {
                // A closure's parameter passing, one tag each, after the
                // count: the bytes stay injective however many there are.
                let params = &program.funcs.get(*target).facts.params;
                keyer.tag(2);
                keyer.len(params.len());
                for passing in params {
                    keyer.tag(match passing {
                        ir::Passing::Own => b'o',
                        ir::Passing::Borrow(_) => b'b',
                    });
                }
                *target
            }
            _ => continue,
        };
        let callee = program.funcs.get(named);
        if let Some(declared) = declared.filter(|_| callee.unit != func.unit) {
            keyer.tag(3);
            keyer.func(named);
            keyer.str(declared.get(named));
        }
    }
    keyer.tag(4);
}

/// Whether each runtime and intrinsic key a program names is a row that keeps
/// what it's given ([`Extra::Owned`]), asked once per key rather than once per
/// call. No `ir::Inst::Parallel` or `ir::Inst::Handover` row keeps what it's
/// given.
///
/// [`Extra::Owned`]: crate::compiler::backend::runtime_table::Extra::Owned
struct Owned {
    runtimes: crate::compiler::semantics::layered::Dense<ir::RuntimeId, bool>,
    intrinsics: crate::compiler::semantics::layered::Dense<ir::IntrinsicId, bool>,
}

fn owned_rows(program: &ir::Program) -> Owned {
    use crate::compiler::backend::runtime_table::{entry, Extra};
    let owned = |key: &str| entry(key).is_some_and(|e| e.extra() == Extra::Owned);
    Owned {
        runtimes: program.runtimes.map(|key| owned(key)),
        intrinsics: program.intrinsics.map(|key| owned(key)),
    }
}

/// A unit's [`unit_hashes`]: its IR hash, its layout term, and the types
/// whose equality its object may hold.
#[derive(Clone, PartialEq, Eq, Debug)]
struct UnitHashes {
    ir: String,
    layout: String,
    /// Every type the unit's calls to a runtime row that compares what it
    /// keeps can carry ([`beyond_rendering`]). The row gets
    /// `ir::Program::cell_equal`'s comparison for the value's type, which is
    /// the whole program's choice: a derived one is named after the first
    /// type that reached its shape. So [`UnitKeys::key`] folds in this
    /// program's comparison for each, memo hit or not.
    compared: Vec<crate::compiler::semantics::types::Ty>,
    /// Each member's print, in order, where the unit was keyed for a test
    /// binary ([`super::test_prints`]). Kept with the rest, so a program that
    /// takes the unit from the memo has them too.
    prints: Option<std::sync::Arc<super::test_prints::UnitPrints>>,
}

/// What the native programs over one `Tables` have made: the [`UnitHashes`]
/// of every unit one has lowered, and its members' `rc` answers, by the
/// unit's [key](middle::keys).
///
/// Kept with the `Tables` ([`Tables::later`]), because a key means nothing
/// against other tables, and dropped with them, so it lasts one process's
/// build of one analysis. A unit another program made is not made again: its
/// members skip the native middle end, its codegen key is the one that program
/// computed, and its object is the one that program's build stored.
///
/// Used only where [`share_units`] said several programs will be built from
/// the tables, because keying a program costs about 3% of its dev codegen,
/// and a lone program has nobody to share with.
#[derive(Default)]
struct UnitMemo {
    shared: std::sync::atomic::AtomicBool,
    made: std::sync::Mutex<Made>,
    /// Woken when a program gives up the units it claimed ([`Claims`]).
    given_up: std::sync::Condvar,
    /// Every program's layout terms read it ([`Shapes`]), shared or not.
    shapes: std::sync::Mutex<ShapeMemo>,
}

/// What [`UnitMemo`] keeps of each unit and each function, by its key.
///
/// A function is kept once a second program makes it, so a key one program
/// alone has costs its 16 bytes in `seen`, not its code. A function in a unit
/// another program lowered under another key is kept the first time it's
/// made: a unit that differs between programs, such as a library's that each
/// reaches a different part of, is one later programs are likely to make
/// again.
#[derive(Default)]
struct Made {
    units: crate::hash::Map<u128, MadeUnit>,
    funcs: crate::hash::Map<u128, MadeFunc>,
    /// The code of each function in `funcs`, and of each it minted.
    store: lower::packed::Store,
    /// The key of each function a program has made.
    seen: crate::hash::Set<u128>,
    /// The name of each unit a program has lowered.
    lowered: crate::hash::Set<String>,
    /// The [`UnitKeys::equals`] term of each comparison a program has
    /// lowered, by its symbol.
    equals: crate::hash::Map<String, String>,
    /// The units programs are lowering and haven't remembered yet, by key,
    /// each with the id of the [`Claims`] that holds it, for each
    /// [`KeyBase`]'s key ([`Claims::tag`]).
    claimed: Vec<(ActionKey, crate::hash::Map<u128, u64>)>,
    /// The id of the last [`Claims`].
    claims: u64,
}

/// The units one program claimed to lower, which programs built beside it
/// wait for rather than lower too. Given up when dropped: once the program
/// has remembered them, or when it stops short of that.
///
/// A program waits only before it claims anything, and claims every unit
/// nobody else holds in the step that ends its wait, so a program holding
/// claims never waits on another's, and no two programs wait on each other.
struct Claims<'t> {
    memo: &'t UnitMemo,
    /// The codegen key of the program's output with no unit in it: a program
    /// built for another output can't restore the unit, so it doesn't wait.
    tag: ActionKey,
    id: u64,
}

impl Drop for Claims<'_> {
    fn drop(&mut self) {
        let mut made = self.memo.lock();
        for (tag, claimed) in &mut made.claimed {
            if *tag == self.tag {
                claimed.retain(|_, id| *id != self.id);
            }
        }
        drop(made);
        self.memo.given_up.notify_all();
    }
}

/// One function a program made: its `rc` answers, its lowered code, and what
/// fusing and lifting its lambdas minted from it. A program that gives a
/// function the same key takes all of it ([`lower_unbuilt`]).
struct MadeFunc {
    summary: middle::rc::Summary,
    made: lower::packed::At,
    minted: Vec<MadeChild>,
}

/// A function minted from a [`MadeFunc`]'s body: the function as it was
/// minted, less its body, its answers, its code, and whether `closures`
/// minted it rather than `fuse`.
struct MadeChild {
    func: monomorphize::Func,
    summary: middle::rc::Summary,
    made: lower::packed::At,
    lifted: bool,
}

/// One unit a program made: its hashes, its members' `rc` answers in order,
/// and each codegen key its object was stored under in this build.
struct MadeUnit {
    hashes: UnitHashes,
    summaries: Vec<middle::rc::Summary>,
    keys: Vec<ActionKey>,
}

impl UnitMemo {
    fn lock(&self) -> std::sync::MutexGuard<'_, Made> {
        self.made
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Says several native programs will be built from `tables`, so each unit one
/// of them lowers is remembered for the others ([`UnitMemo`]).
pub fn share_units(tables: &Tables) {
    let memo = tables.later::<UnitMemo>();
    memo.shared
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// What every unit's `codegen` key of one native build shares.
#[derive(Clone, Copy)]
struct KeyBase<'a> {
    output: &'a Output,
    flags: &'a Flags,
    /// The backend's name and [`identity`](backend::Backend::identity).
    name: &'a str,
    identity: &'a str,
}

/// The `codegen` key of each unit of one lowered native program.
struct UnitKeys<'a> {
    base: KeyBase<'a>,
    /// The one unit whose object depends on the set of tests rather than on
    /// the functions it renders — the entry point the backend synthesises.
    /// Folding the set into its `ir` term is what relinks a test binary from
    /// scratch when a test is added or removed, instead of serving a stale
    /// entry that names a `test$N` no longer defined ([`test_entry_signature`],
    /// buri-lang/buri#175).
    entry: Option<(usize, String)>,
    /// Every unit's forks read `buri_rt_shared_mask` in a program that can fan
    /// out, on both native backends, so the answer is in every unit's key
    /// (buri-lang/buri#243).
    shares: bool,
    /// `ir::Program::cell_equal`'s comparison for each type: its symbol and
    /// how it takes its parameters, which the glue calling it reads. Folded
    /// into the key of each unit that compares the type
    /// ([`UnitHashes::compared`]).
    equals: crate::hash::Map<crate::compiler::semantics::types::Ty, Equal>,
}

/// A comparison's symbol, and the rest of its [`UnitKeys::equals`] term.
type Equal = (String, String);

impl UnitKeys<'_> {
    fn key(&self, u: usize, hashes: &UnitHashes) -> ActionKey {
        let ir_hash = match &self.entry {
            Some((entry_unit, sig)) if *entry_unit == u => {
                hash_bytes(format!("{}\n{sig}", hashes.ir).as_bytes())
            }
            _ => hashes.ir.clone(),
        };
        let mut equals: Vec<&Equal> = hashes
            .compared
            .iter()
            .filter_map(|ty| self.equals.get(ty))
            .collect();
        let ir_hash = if equals.is_empty() {
            ir_hash
        } else {
            use std::fmt::Write as _;
            equals.sort_unstable();
            let mut text = format!("{ir_hash}\nequal");
            for (symbol, term) in equals {
                let _ = write!(text, "\n{symbol} {term}");
            }
            hash_bytes(text.as_bytes())
        };
        let ir_hash = if self.shares {
            hash_bytes(format!("{ir_hash}\nshares-counts").as_bytes())
        } else {
            ir_hash
        };
        let KeyBase {
            output,
            flags,
            name,
            identity,
        } = self.base;
        codegen_key(output, flags, name, identity, &ir_hash, &hashes.layout)
    }
}

/// One native program, lowered but for the units another program lowered.
struct Lowered<'a> {
    lowered: ir::Program,
    planned: middle::Planned,
    keys: UnitKeys<'a>,
    /// Each unit's key and its members as [`middle::derive`] left the
    /// program, by name, or none where the memo isn't used.
    prints: crate::hash::Map<String, (u128, Vec<FuncIdx>)>,
    /// The functions another program made, which this one skipped.
    fixed: middle::rc::Fixed,
    /// The hashes of each unit restored before lowering, from the memo.
    known: Vec<Option<UnitHashes>>,
    /// The codegen key of each unit restored before lowering.
    known_keys: Vec<Option<ActionKey>>,
    /// The object of each unit restored before lowering, from the cache.
    restored: Vec<Option<Vec<u8>>>,
    /// The units this program lowers that programs beside it wait for.
    claims: Option<Claims<'a>>,
}

/// Where a test holds a program that has claimed its units, outside the
/// memo's lock ([`crate::hold`]).
#[cfg(feature = "test-hooks")]
static UNITS_CLAIMED: crate::hold::Point = crate::hold::Point::new("units-claimed");

/// Where a test holds a program about to wait for another's claimed units,
/// inside the memo's lock, so the program that claimed them can't give them up
/// before it waits.
#[cfg(feature = "test-hooks")]
static UNITS_WAITING: crate::hold::Point = crate::hold::Point::new("units-waiting");

/// Runs the rest of the native middle end on `program`, after
/// [`derive_for_native`], and lowers it, but for each unit with a key in the
/// memo whose object another program stored under the codegen key this
/// program will give it: its members skip the passes
/// ([`middle::native_except`]) and `rc`'s scan, and keep their signatures for
/// their callers and lose their bodies ([`lower::Make::Stub`]).
///
/// Whether such a unit's codegen key is the one the memo's program composed
/// depends on this program's test entry and whether it shares counts, which
/// lowering decides, so they're guessed before lowering and composed again
/// after it. Every unit
/// lowered to a stub keeps both answers: they come from the intrinsics, which
/// are always lowered, and from the program's roots. A unit whose object turns
/// out to be missing after all goes through the passes it skipped and is
/// lowered with the rest on a second pass.
///
/// A unit a program beside this one claimed for the same output ([`Claims`])
/// is waited for first, so a unit is lowered once per build at any thread
/// count. This program claims the rest until its objects are stored.
///
/// Each other function with a key in the memo skips the passes and `rc`'s
/// scan too, and takes its code from the memo rather than being lowered,
/// along with what its body minted. Each function this program lowers that
/// the memo doesn't have yet goes in it, for the programs after.
fn lower_unbuilt<'a>(
    program: &mut monomorphize::Program,
    tables: &'a Tables,
    cache: &Cache,
    reuse: bool,
    base: KeyBase<'a>,
) -> Lowered<'a> {
    // Lowering is the middle end's last step, so `BURI_PROFILE` bills it there
    // rather than to `other`.
    let _phase = crate::profile::enter(crate::profile::Phase::Middle);
    let shared = tables
        .later::<UnitMemo>()
        .shared
        .load(std::sync::atomic::Ordering::Relaxed);
    let units = if reuse && shared {
        lower::units(program)
    } else {
        Vec::new()
    };
    let (func_keys, valued) = match units.is_empty() {
        true => (None, Vec::new()),
        false => {
            let (keys, valued) = middle::keys::functions(program);
            (Some(keys), valued)
        }
    };
    let shared = func_keys.is_some();
    let unit_prints = match &func_keys {
        Some(keys) => middle::keys::units(program, keys, &units),
        None => Vec::new(),
    };
    let mut fixed = middle::rc::Fixed::default();
    let mut known: crate::hash::Map<String, UnitHashes> = crate::hash::Map::default();
    // The code of each function taken from the memo, and of each it minted.
    let mut taken: crate::hash::Map<FuncIdx, (lower::Restorable, Vec<lower::Restorable>)> =
        crate::hash::Map::default();
    let mut replay = middle::Replays::default();
    // The functions to keep for the memo: each this program makes, with a
    // key the memo doesn't have, that another program made or that is in a
    // unit another program lowered ([`Made`]), and what each minted.
    let mut keep: crate::hash::Set<FuncIdx> = crate::hash::Set::default();
    let mut claims = None;
    // A unit is restored only where its object is stored under the key this
    // program will give it. Another program may have stored it for another
    // output, or for a program that shares counts where this one doesn't, and
    // finding that out after lowering means lowering again.
    if let Some(func_keys) = &func_keys {
        let unit_memo = tables.later::<UnitMemo>();
        let tag = codegen_key(base.output, base.flags, base.name, base.identity, "", "");
        let mut memo = unit_memo.lock();
        // A unit a program beside this one is lowering for the same output is
        // waited for, then restored, rather than lowered twice at once.
        let held = |made: &Made| {
            made.claimed.iter().any(|(t, claimed)| {
                *t == tag && unit_prints.iter().any(|p| claimed.contains_key(p))
            })
        };
        while held(&memo) {
            #[cfg(feature = "test-hooks")]
            UNITS_WAITING.held();
            memo = unit_memo
                .given_up
                .wait(memo)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let memo = &mut *memo;
        memo.claims = memo.claims.wrapping_add(1);
        let id = memo.claims;
        if !memo.claimed.iter().any(|(t, _)| *t == tag) {
            memo.claimed
                .push((tag.clone(), crate::hash::Map::default()));
        }
        for (t, claimed) in &mut memo.claimed {
            if *t == tag {
                for print in unit_prints.iter().filter(|p| !memo.units.contains_key(p)) {
                    claimed.insert(*print, id);
                }
            }
        }
        claims = Some(Claims {
            memo: unit_memo,
            tag,
            id,
        });
        let guess = UnitKeys {
            base,
            entry: test_entry_signature(program, &units, middle::rc::reaches_a_crossing(program)),
            shares: crate::compiler::backend::runtime_table::fans_out(program),
            equals: guessed_equals(program, memo),
        };
        // The members of each unit another program lowered under another
        // key, whose functions are kept the first time they're made.
        let mut eager: crate::hash::Set<FuncIdx> = crate::hash::Set::default();
        for (u, (unit, print)) in units.iter().zip(&unit_prints).enumerate() {
            let Some(made) = memo.units.get(print) else {
                if memo.lowered.contains(&unit.name) {
                    eager.extend(unit.funcs.iter().copied());
                } else {
                    memo.lowered.insert(unit.name.clone());
                }
                continue;
            };
            let key = guess.key(u, &made.hashes);
            // The memo lists the keys this build stored; an earlier build may
            // have stored the object under another.
            if !made.keys.contains(&key) && !cache.has(&key) {
                continue;
            }
            // The key counts the members, so there are as many answers.
            fixed.extend(
                unit.funcs
                    .iter()
                    .copied()
                    .zip(made.summaries.iter().cloned()),
            );
            known.insert(unit.name.clone(), made.hashes.clone());
        }
        let is_fixed = fixed_table(program, &fixed);
        for (f, key) in func_keys.entries() {
            if *is_fixed.get(f) || program.funcs.get(f).body().is_none() {
                continue;
            }
            let Some(made) = memo.funcs.get(key) else {
                if !memo.seen.insert(*key) || eager.contains(&f) {
                    keep.insert(f);
                }
                continue;
            };
            fixed.insert(f, made.summary.clone());
            if !made.minted.is_empty() {
                let mut minted = middle::Replay::default();
                for child in &made.minted {
                    let to = if child.lifted {
                        &mut minted.lifted
                    } else {
                        &mut minted.fused
                    };
                    to.push((child.func.clone(), child.summary.clone()));
                }
                replay.insert(f, minted);
            }
            let children = made.minted.iter().map(|c| memo.store.get(c.made));
            taken.insert(f, (memo.store.get(made.made), children.collect()));
        }
    }
    #[cfg(feature = "test-hooks")]
    if claims.is_some() {
        UNITS_CLAIMED.held();
    }
    let prints: crate::hash::Map<String, (u128, Vec<FuncIdx>)> = units
        .into_iter()
        .zip(unit_prints)
        .map(|(unit, print)| (unit.name, (print, unit.funcs)))
        .collect();
    #[cfg(debug_assertions)]
    let derived = (!fixed.is_empty()).then(|| program.funcs.clone());
    let mut planned = middle::native_except(program, &mut fixed, replay, &valued, shared);
    // What the passes minted, which a second pass below doesn't mint again.
    let minted = std::mem::take(&mut planned.minted);
    // Each function taken from the memo, and each it minted, with the code
    // the memo has for it.
    let mut restore: crate::hash::Map<FuncIdx, &lower::Restorable> = crate::hash::Map::default();
    let mut children: crate::hash::Map<FuncIdx, usize> = crate::hash::Map::default();
    for (f, (made, _)) in &taken {
        restore.insert(*f, made);
    }
    for &(from, f, _) in &minted {
        if let Some((_, minted)) = taken.get(&from) {
            use crate::diagnostics::Invariant as _;
            let n = children.entry(from).or_insert(0);
            let child = minted
                .get(*n)
                .or_ice("a function mints what it minted before");
            restore.insert(f, child);
            *n = n.wrapping_add(1);
        }
    }
    // Counted as `FunctionsLowered` counts: each with a body, which a fused
    // child hasn't.
    crate::build::counted::add_n(
        crate::build::counted::Count::FunctionsRestored,
        taken.len().wrapping_add(
            minted
                .iter()
                .filter(|(from, _, lifted)| *lifted && taken.contains_key(from))
                .count(),
        ) as u64,
    );
    for &(from, f, _) in &minted {
        if keep.contains(&from) {
            keep.insert(f);
        }
    }
    loop {
        let units = lower::units(program);
        let unit_known: Vec<Option<UnitHashes>> =
            units.iter().map(|u| known.get(&u.name).cloned()).collect();
        let is_fixed = fixed_table(program, &fixed);
        let built = |f: FuncIdx| !*is_fixed.get(f);
        if crate::profile::enabled() {
            let bodies = program.funcs.entries();
            crate::build::counted::add_n(
                crate::build::counted::Count::FunctionsLowered,
                bodies
                    .filter(|(f, func)| func.body().is_some() && built(*f))
                    .count() as u64,
            );
        }
        let plan = planned.plan(program, &built);
        // Each function restored is one `fixed` has.
        let make = |f: FuncIdx| {
            if !built(f) {
                restore
                    .get(&f)
                    .map_or(lower::Make::Stub, |made| lower::Make::Restore(made))
            } else if keep.contains(&f) {
                lower::Make::Keep
            } else {
                lower::Make::Build
            }
        };
        let (lowered, kept) = lower::run_making(program, tables, &plan, units.clone(), &make);
        let keys = UnitKeys {
            base,
            entry: test_entry_signature(program, &lowered.units, lowered.crosses_tasks),
            shares: crate::compiler::backend::runtime_table::shares_counts(&lowered),
            equals: equals(&lowered, None),
        };
        let known_keys: Vec<Option<ActionKey>> = unit_known
            .iter()
            .enumerate()
            .map(|(u, hashes)| Some(keys.key(u, hashes.as_ref()?)))
            .collect();
        let restored: Vec<Option<Vec<u8>>> = known_keys
            .iter()
            .map(|key| cache.get_checked(key.as_ref()?))
            .collect();
        let missing: Vec<&ir::Unit> = units
            .iter()
            .zip(unit_known.iter().zip(&restored))
            .filter(|(_, (k, r))| k.is_some() && r.is_none())
            .map(|(u, _)| u)
            .collect();
        if missing.is_empty() {
            #[cfg(debug_assertions)]
            if let Some(derived) = derived {
                crate::profile::uncounted(|| {
                    agrees_with_full_making(
                        program,
                        derived,
                        tables,
                        &fixed,
                        &lowered,
                        &keys,
                        &unit_known,
                    );
                });
            }
            if let Some(func_keys) = &func_keys {
                remember_funcs(program, tables, func_keys, &planned, &minted, kept);
                let mut memo = tables.later::<UnitMemo>().lock();
                for (symbol, term) in keys.equals.values() {
                    memo.equals
                        .entry(symbol.clone())
                        .or_insert_with(|| term.clone());
                }
            }
            return Lowered {
                lowered,
                planned,
                keys,
                prints,
                fixed,
                known: unit_known,
                known_keys,
                restored,
                claims,
            };
        }
        // The missing units' members go through the passes they skipped,
        // against every other function's answers as they stand.
        let mut redo = crate::hash::Set::default();
        for unit in missing {
            known.remove(&unit.name);
            for f in &unit.funcs {
                fixed.remove(f);
                redo.insert(*f);
            }
        }
        let mut again: middle::rc::Fixed = program
            .funcs
            .ids()
            .filter(|f| !redo.contains(f))
            .map(|f| (f, planned.answers.summary(f)))
            .collect();
        planned = middle::native_except(
            program,
            &mut again,
            middle::Replays::default(),
            &valued,
            shared,
        );
    }
}

/// [`UnitKeys::equals`] for a lowered program, with the backend's
/// [`declared`](backend::Backend::declared) term for each comparison where it
/// has one.
fn equals(
    program: &ir::Program,
    declared: Option<&crate::compiler::semantics::layered::Dense<FuncIdx, String>>,
) -> crate::hash::Map<crate::compiler::semantics::types::Ty, Equal> {
    program
        .cell_equal
        .iter()
        .map(|(ty, at)| {
            let f = program.funcs.get(*at);
            let mut term = format!("{:?}", f.facts.params);
            if let Some(declared) = declared {
                term.push(' ');
                term.push_str(declared.get(*at));
            }
            (*ty, (f.symbol.clone(), term))
        })
        .collect()
}

/// [`UnitKeys::equals`] before lowering: each comparison's term as the first
/// program to lower it found it ([`Made::equals`]). One nobody has lowered
/// gets a term no lowered program gives, so no unit comparing its type is
/// restored before lowering.
fn guessed_equals(
    program: &monomorphize::Program,
    made: &Made,
) -> crate::hash::Map<crate::compiler::semantics::types::Ty, Equal> {
    program
        .cell_equal
        .iter()
        .map(|(ty, f)| {
            let symbol = &program.funcs.get(*f).symbol;
            let term = made.equals.get(symbol).cloned();
            (
                *ty,
                (symbol.clone(), term.unwrap_or_else(|| "unlowered".into())),
            )
        })
        .collect()
}

/// Whether each function is in `fixed`: a table, because it is asked of every
/// function, and reading one is cheaper than a lookup in `fixed`.
fn fixed_table(
    program: &monomorphize::Program,
    fixed: &middle::rc::Fixed,
) -> crate::compiler::semantics::layered::Dense<FuncIdx, bool> {
    let mut table = program.funcs.map(|_| false);
    for &f in fixed.keys() {
        *table.get_mut(f) = true;
    }
    table
}

/// Puts each function `kept` holds with a key in the memo, with its answers
/// and what it minted (`minted`, as [`middle::Planned::minted`] has it),
/// unless another program put it there first.
fn remember_funcs(
    program: &monomorphize::Program,
    tables: &Tables,
    func_keys: &crate::compiler::semantics::layered::Dense<FuncIdx, u128>,
    planned: &middle::Planned,
    minted: &[(FuncIdx, FuncIdx, bool)],
    kept: Vec<(FuncIdx, lower::Packed)>,
) {
    let mut kept: crate::hash::Map<FuncIdx, lower::Packed> = kept.into_iter().collect();
    let mut children: crate::hash::Map<FuncIdx, Vec<(FuncIdx, lower::Packed, bool)>> =
        crate::hash::Map::default();
    for &(from, f, lifted) in minted {
        if let Some(made) = kept.remove(&f) {
            children.entry(from).or_default().push((f, made, lifted));
        }
    }
    let mut kept: Vec<(FuncIdx, lower::Packed)> = kept.into_iter().collect();
    kept.sort_unstable_by_key(|(f, _)| *f);
    let mut memo = tables.later::<UnitMemo>().lock();
    let memo = &mut *memo;
    for (f, made) in kept {
        memo.funcs.entry(*func_keys.get(f)).or_insert_with(|| {
            crate::build::counted::add_n(crate::build::counted::Count::FunctionsKept, 1);
            let minted = children.remove(&f).unwrap_or_default();
            MadeFunc {
                summary: planned.answers.summary(f),
                made: memo.store.put(made),
                minted: minted
                    .into_iter()
                    .map(|(child, made, lifted)| MadeChild {
                        func: program.funcs.get(child).without_body(),
                        summary: planned.answers.summary(child),
                        made: memo.store.put(made),
                        lifted,
                    })
                    .collect(),
            }
        });
    }
}

/// That running the rest of the native middle end on every function, and
/// lowering every unit, gives the answers, the hashes and the keys
/// [`lower_unbuilt`] gave, where it skipped the functions in `fixed`.
///
/// `derived` is the program's functions as [`middle::derive`] left them.
#[cfg(debug_assertions)]
fn agrees_with_full_making(
    program: &mut monomorphize::Program,
    mut derived: crate::compiler::semantics::layered::Dense<FuncIdx, monomorphize::Func>,
    tables: &Tables,
    fixed: &middle::rc::Fixed,
    lowered: &ir::Program,
    keys: &UnitKeys<'_>,
    known: &[Option<UnitHashes>],
) {
    std::mem::swap(&mut program.funcs, &mut derived);
    let planned = middle::native_except(
        program,
        &mut middle::rc::Fixed::default(),
        middle::Replays::default(),
        &[],
        true,
    );
    let plan = planned.plan(program, &|_| true);
    let full = lower::run_with(program, tables, &plan, lower::units(program));
    // By symbol: a function minted here can sit elsewhere in the table than
    // where the program put it, behind what the program's skipped functions
    // didn't mint.
    let full_funcs: crate::hash::Map<&str, FuncIdx> = program
        .funcs
        .entries()
        .map(|(i, f)| (f.symbol.as_str(), i))
        .collect();
    for (f, summary) in fixed {
        use crate::diagnostics::Invariant as _;
        let symbol = derived.get(*f).symbol.as_str();
        let full_f = *full_funcs
            .get(symbol)
            .or_ice("a function a program took is one the full making made");
        assert_eq!(
            planned.answers.summary(full_f),
            *summary,
            "a function's key matched another program's, but its `rc` answers did not"
        );
    }
    // Less the prints, which a unit from the memo has where the program that
    // made it took them.
    let named = |p: &ir::Program, hashes: Vec<UnitHashes>| -> Vec<(String, UnitHashes)> {
        let hashes = hashes.into_iter().map(|h| UnitHashes { prints: None, ..h });
        p.units.iter().map(|u| u.name.clone()).zip(hashes).collect()
    };
    let none = vec![None; full.units.len()];
    assert_eq!(
        named(
            lowered,
            unit_hashes(lowered, tables, false, None, known, None)
        ),
        named(&full, unit_hashes(&full, tables, false, None, &none, None)),
        "a unit's key matched another program's, but its code did not"
    );
    assert_eq!(
        keys.entry,
        test_entry_signature(program, &full.units, full.crosses_tasks)
    );
    assert_eq!(
        keys.shares,
        crate::compiler::backend::runtime_table::shares_counts(&full)
    );
    std::mem::swap(&mut program.funcs, &mut derived);
}

/// One type's line in a unit's layout term, and the types it reaches.
struct Shape {
    /// The digest of the type's name and computed layout ([`layout_bytes`]).
    line: [u8; 32],
    /// Its type arguments and constituent parts, then — for a nominal type —
    /// the types of its fields or its variants' fields, which is where a shape
    /// reached only across a pointer lives. Only types with a layout ([`shaped`]).
    reaches: Vec<crate::compiler::semantics::types::Ty>,
    /// The digest of every line this type reaches, itself included, once
    /// [`Shapes::closure`] has walked it.
    closure: Option<[u8; 32]>,
}

/// The [`Shape`] of each type any program over one `Tables` has keyed.
///
/// A line, its reaches and its closure are functions of the type and the
/// tables alone, so the memo changes no key. The programs of one build name
/// mostly the same types — strings, lists, the prelude's options — so each
/// type is rendered, walked and closed over once per build rather than once
/// per program, or once per unit that reaches it.
#[derive(Default)]
struct ShapeMemo {
    shapes: crate::hash::Map<crate::compiler::semantics::types::Ty, Shape>,
    /// The recursion analysis a layout is computed over, by how many
    /// constructors the tables held when it was made: tables only grow, and an
    /// analysis made before they grew doesn't know the new constructors.
    cycles: crate::hash::Map<usize, std::sync::Arc<layout::Cycles>>,
}

/// One program's walk over a [`ShapeMemo`].
struct Shapes<'a, 'm> {
    tables: &'a Tables,
    /// Made the first time a type the memo lacks needs its layout.
    layouts: Option<layout::Layouts<'a>>,
    memo: &'m mut ShapeMemo,
    /// A line's bytes, kept between types so it is allocated once.
    bytes: Vec<u8>,
}

/// Whether a type has a layout worth folding in. A bare parameter or an
/// inference variable has none, and cannot be reached in a monomorphized
/// program anyway.
fn shaped(ty: crate::compiler::semantics::types::Ty) -> bool {
    use crate::compiler::semantics::types::TyKind;
    !matches!(
        ty.kind(),
        TyKind::Var(_) | TyKind::Param(_) | TyKind::SelfTy | TyKind::Error
    )
}

/// Appends type `ty`'s line to `out`: its name, then every field of its
/// computed `layout`, each behind a tag or a count, so two different lines
/// never write the same bytes.
///
/// A type is written by its name, `types::show`, never by an interning index.
fn layout_bytes(
    tables: &Tables,
    ty: crate::compiler::semantics::types::Ty,
    layout: &layout::Layout,
    out: &mut Vec<u8>,
) {
    use crate::compiler::semantics::types;
    use layout::{At, EnumRepr, Repr};
    fn word(out: &mut Vec<u8>, n: u32) {
        out.extend_from_slice(&n.to_le_bytes());
    }
    fn name(out: &mut Vec<u8>, name: &str) {
        word(out, name.len() as u32);
        out.extend_from_slice(name.as_bytes());
    }
    fn at(out: &mut Vec<u8>, a: &At) {
        match a {
            At::Word(_) => out.push(0),
            At::Byte(_) => out.push(1),
        }
        word(out, a.bytes());
    }
    fn ats<'x>(out: &mut Vec<u8>, all: impl ExactSizeIterator<Item = &'x At>) {
        word(out, all.len() as u32);
        for a in all {
            at(out, a);
        }
    }
    name(out, &types::show(tables, None, &[], &ty));
    word(out, layout.size);
    word(out, layout.align);
    word(out, layout.stride);
    ats(out, layout.fields.iter());
    match &layout.repr {
        Repr::Zero => out.push(0),
        Repr::Scalar(s) => {
            out.push(1);
            out.push(*s as u8);
        }
        Repr::Str => out.push(2),
        Repr::List => out.push(3),
        Repr::Closure => out.push(4),
        Repr::Aggregate => out.push(5),
        Repr::Enum { repr, variants } => {
            out.push(6);
            match repr {
                EnumRepr::Bare { tag } => {
                    out.push(0);
                    out.push(*tag as u8);
                }
                EnumRepr::Niche { null_at, payload } => {
                    out.push(1);
                    word(out, null_at.bytes());
                    name(out, &types::show(tables, None, &[], payload));
                }
                EnumRepr::Tagged { tag, payload, head } => {
                    out.push(2);
                    out.push(*tag as u8);
                    word(out, *payload);
                    word(out, *head);
                }
                EnumRepr::PointerNiche {
                    empty_variant,
                    box_variant,
                    payload_size,
                    payload_align,
                } => {
                    out.push(3);
                    word(out, empty_variant.index() as u32);
                    word(out, box_variant.index() as u32);
                    word(out, *payload_size);
                    word(out, *payload_align);
                }
            }
            word(out, variants.len() as u32);
            for fields in variants {
                ats(out, fields.iter());
            }
        }
    }
}

impl<'a, 'm> Shapes<'a, 'm> {
    fn new(tables: &'a Tables, memo: &'m mut ShapeMemo) -> Self {
        Shapes {
            tables,
            layouts: None,
            memo,
            bytes: Vec::new(),
        }
    }

    /// The layout term for one unit: the closure digest ([`Shapes::closure`])
    /// of each aggregate the unit's functions name ([`Keyer`](super::unit_key::Keyer)),
    /// sorted.
    ///
    /// A one-level `Layout` stops at a pointer, a list's `{ ptr, len }`, or an
    /// erased carrier, so a type whose shape a unit's glue is sized from — but
    /// which the unit reaches only across one of those boundaries — would
    /// otherwise be absent from the key (buri-lang/buri#196). A closure digest
    /// covers every line its type reaches, so a change to any of those shapes
    /// moves the layout hash and the unit is rebuilt rather than served stale.
    ///
    /// Each digest is derived from content, never from an interning index, so
    /// — like the sort being on the digests — the term moves only when a
    /// layout it names moves.
    fn closure_signature(
        &mut self,
        seeds: impl Iterator<Item = crate::compiler::semantics::types::Ty>,
    ) -> String {
        let mut h = crate::build::cache::Sha256::new();
        h.update(self.closures(seeds).as_flattened());
        h.finish()
    }

    /// The [`Self::closure`] digests of `seeds`, sorted, each once.
    fn closures(
        &mut self,
        seeds: impl Iterator<Item = crate::compiler::semantics::types::Ty>,
    ) -> Vec<[u8; 32]> {
        let mut digests: Vec<[u8; 32]> = seeds
            .filter(|ty| shaped(*ty))
            .map(|ty| self.closure(ty))
            .collect();
        digests.sort_unstable();
        digests.dedup();
        digests
    }

    /// The digest of every line `root` reaches, itself included: type
    /// arguments, an array's element, a tuple's or a closure's parts, and a
    /// struct's fields or an enum's variants' fields, transitively.
    ///
    /// Types that reach each other — a `Tree` whose `Node` holds a `Tree` —
    /// share one digest: the strongly connected components of the reach graph
    /// are found with Tarjan's algorithm, and a component's digest is its
    /// members' lines, sorted, then the digests of the components it reaches,
    /// sorted. Every line a type reaches is in its own component or behind a
    /// component it reaches, so a change to any of them moves the digest. Each
    /// component is digested once per build, however many units reach it.
    fn closure(&mut self, root: crate::compiler::semantics::types::Ty) -> [u8; 32] {
        use crate::compiler::semantics::types::Ty;
        use crate::diagnostics::Invariant as _;

        if let Some(done) = self.shape(root).closure {
            return done;
        }
        // Tarjan's visit order and low link per type this walk entered.
        let mut order: crate::hash::Map<Ty, (u32, u32)> = crate::hash::Map::default();
        let mut component: Vec<Ty> = Vec::new();
        let mut calls: Vec<(Ty, usize)> = vec![(root, 0)];
        order.insert(root, (0, 0));
        component.push(root);
        while let Some(&mut (v, ref mut next)) = calls.last_mut() {
            let reaches = &self
                .memo
                .shapes
                .get(&v)
                .or_ice("an entered type is shaped")
                .reaches;
            if let Some(&w) = reaches.get(*next) {
                *next = next.saturating_add(1);
                if self.shape(w).closure.is_some() {
                    continue;
                }
                match order.get(&w) {
                    // Still on the component stack: every type this walk
                    // entered and didn't close is.
                    Some(&(seen, _)) => {
                        let low = &mut order.get_mut(&v).or_ice("a type on the walk was entered").1;
                        *low = (*low).min(seen);
                    }
                    None => {
                        let n = order.len() as u32;
                        order.insert(w, (n, n));
                        component.push(w);
                        calls.push((w, 0));
                    }
                }
                continue;
            }
            calls.pop();
            let (seen, low) = *order.get(&v).or_ice("a type on the walk was entered");
            if let Some(&(parent, _)) = calls.last() {
                let up = &mut order
                    .get_mut(&parent)
                    .or_ice("a type on the walk was entered")
                    .1;
                *up = (*up).min(low);
            }
            if seen != low {
                continue;
            }
            let at = component
                .iter()
                .rposition(|t| *t == v)
                .or_ice("a component's root is on the stack");
            let members = component.split_off(at);
            let shapes = &mut self.memo.shapes;
            let of = |t: &Ty| shapes.get(t).or_ice("an entered type is shaped");
            let mut lines: Vec<[u8; 32]> = members.iter().map(|t| of(t).line).collect();
            lines.sort_unstable();
            // Every type a member reaches outside the component was closed
            // before it, and no member is closed yet.
            let mut beyond: Vec<[u8; 32]> = members
                .iter()
                .flat_map(|t| &of(t).reaches)
                .filter_map(|w| shapes.get(w).and_then(|s| s.closure))
                .collect();
            beyond.sort_unstable();
            beyond.dedup();
            let mut h = crate::build::cache::Sha256::new();
            h.update(&(lines.len() as u32).to_le_bytes());
            for line in lines.iter().chain(&beyond) {
                h.update(line);
            }
            let digest = h.finish_bytes();
            for t in &members {
                shapes
                    .get_mut(t)
                    .or_ice("an entered type is shaped")
                    .closure = Some(digest);
            }
        }
        self.memo
            .shapes
            .get(&root)
            .and_then(|s| s.closure)
            .or_ice("the walk closed its root")
    }

    fn shape(&mut self, ty: crate::compiler::semantics::types::Ty) -> &Shape {
        use crate::compiler::semantics::types::{self, TyKind};
        use crate::diagnostics::Invariant as _;

        if !self.memo.shapes.contains_key(&ty) {
            crate::profile::work(crate::profile::Work::TypeLayoutsKeyed, 1);
            let tables = self.tables;
            let memo = &mut *self.memo;
            let layouts = self.layouts.get_or_insert_with(|| {
                let cycles = memo
                    .cycles
                    .entry(tables.tycons.len())
                    .or_insert_with(|| std::sync::Arc::new(layout::Cycles::new(tables)))
                    .clone();
                layout::Layouts::with_cycles(tables, cycles)
            });
            self.bytes.clear();
            layout_bytes(tables, ty, &layouts.shared(&ty), &mut self.bytes);
            let mut line = crate::build::cache::Sha256::new();
            line.update(&self.bytes);
            let mut reaches = Vec::new();
            match ty.kind() {
                TyKind::Con(id, args) => {
                    reaches.extend(args.iter().cloned());
                    reaches.extend(types::field_types(tables, &ty));
                    let variants = tables.tycon(*id).variants().len();
                    for v in 0..variants {
                        reaches.extend(types::variant_types(tables, &ty, v));
                    }
                }
                TyKind::Array(el) => reaches.push(*el),
                TyKind::Tuple(els) => reaches.extend(els.iter().cloned()),
                TyKind::Fn(ps, r) => {
                    reaches.extend(ps.iter().cloned());
                    reaches.push(*r);
                }
                TyKind::Ctx(..) => reaches.extend(types::field_types(tables, &ty)),
                _ => {}
            }
            reaches.retain(|t| shaped(*t));
            let shape = Shape {
                line: line.finish_bytes(),
                reaches,
                closure: None,
            };
            memo.shapes.insert(ty, shape);
        }
        self.memo
            .shapes
            .get(&ty)
            .or_ice("a type just shaped is in the memo")
    }
}

/// The unit that carries a test binary's entry point, and a signature of the
/// test set that entry enumerates.
///
/// A test binary has no `main`. The backend synthesises an entry — the program
/// entry, the `test$N` thread doors, and the calls between them — from the
/// ordered set of test roots, and emits the whole of it into the unit that
/// holds the *first* test's function (`backend::stencil`'s `Root::Tests` arm).
/// None of that is an `ir::Func`, so [`unit_hashes`] — which renders a unit's
/// functions — cannot see it: the entry unit's object depends on which tests
/// exist, and its key did not. Adding or removing a test whose function lives
/// in *another* unit left this unit's key unchanged, so the cache served its
/// stale object — an entry still calling a `test$N` that no longer exists — and
/// the link failed on the undefined symbol until `buri clean` cleared it, which
/// `--force` did not (buri-lang/buri#175).
///
/// The remedy is to fold this signature into that one unit's `codegen` key: the
/// ordered `(module, name)` of every test root — which is what the entry's
/// calls are mangled from — and whether values cross tasks, which decides the
/// entry shim's marking. Only the entry unit depends on the set, so only its
/// key carries the term; every other unit keeps the membership-independent key
/// that lets a batch reuse it (`native_test_batch`).
///
/// `None` for a `main` program, whose entry *is* a rendered function and moves
/// with it, and for a test program the middle end rooted at nothing.
fn test_entry_signature(
    program: &monomorphize::Program,
    units: &[ir::Unit],
    crosses_tasks: bool,
) -> Option<(usize, String)> {
    let monomorphize::ProgramRoots::Tests(tests) = &program.roots else {
        return None;
    };
    let first = tests.first()?.func.func();
    let unit = units.iter().position(|u| u.funcs.contains(&first))?;
    let mut sig = String::new();
    for t in tests {
        sig.push_str(&t.module);
        sig.push('\0');
        sig.push_str(&t.name);
        sig.push('\n');
    }
    if crosses_tasks {
        sig.push_str("crosses-tasks\n");
    }
    Some((unit, sig))
}

/// The objects for one program, from the cache where the cache has them.
///
/// `emit` is a closure rather than a `&mut dyn Backend` for two reasons. It is
/// what makes "the backend was never asked" a *fact this function establishes*
/// rather than a claim about a call it happened not to make — a test can pass a
/// closure that panics and watch nothing happen. And it is what lets the whole
/// of this be tested before either native backend exists, which is what
/// `tests/native/link.rs` does.
///
/// What is honest about the result, and what is not yet:
///
/// - A unit whose key hits is served **from the cache**. Its bytes are the
///   previous build's bytes, not this one's, which is what makes an unchanged
///   object an unchanged object.
/// - When *every* unit hits, `emit` is never called at all. That is the case a
///   watch loop hits on every keystroke inside a comment, and it is where the
///   seconds are.
/// - When a unit misses, `emit` is called **once, with the units that missed**,
///   and the units that hit are served from the cache and report `cached`. That
///   parameter is [`Units`](crate::compiler::backend::Units): without it,
///   invalidating one unit of several hundred cost exactly what `--force`
///   costs, because the backend re-emitted every unit and every object but one
///   was thrown away.
/// - `emit` answers one object for each unit it is asked for, in unit order,
///   as `Native::emit_units` does. So each object is paired with its unit by
///   position.
///
/// The `Emitted::key` a backend attaches, if it attaches one, is *replaced* by
/// the one the build system computed. That is not a slight: the cache is the build system's, and
/// an entry is only useful if its key can be computed **before** the work that
/// would fill it — which a key the emitter produces cannot be, because
/// producing it is the work. The backend's own key stays what its doc comment
/// says it is, a statement about which of the backend's inputs the bytes depend
/// on, and that statement enters here through `Backend::identity`, which is in
/// every `codegen` key.
///
/// - A unit another build in this process is emitting, such as another test
///   runner's copy of the standard library, is waited for and served from the
///   cache, rather than emitted twice ([`Flights`]). So each unit is emitted
///   once a process, whichever build asks first. `emit` is called again only
///   for a unit whose other build failed.
/// - Every build reports a unit this round emitted as `run`, and only one an
///   earlier round left as `cached`, so the report doesn't depend on which
///   build got there first ([`begin_round`]).
pub fn codegen_units_for<F>(
    cache: &Cache,
    keys: &[(String, ActionKey)],
    force: bool,
    emit: F,
) -> Result<Vec<(Emitted, bool)>, Diagnostics>
where
    F: FnMut(&[usize]) -> Result<Vec<Emitted>, Diagnostics>,
{
    let hits: Vec<Option<Vec<u8>>> = keys
        .iter()
        .map(|(_, k)| if force { None } else { cache.get_checked(k) })
        .collect();
    codegen_units_with(cache, keys, hits, emit)
}

/// [`codegen_units_for`], with each unit's cached bytes already read: `hits`
/// is one entry per key, `None` for a unit to emit.
fn codegen_units_with<F>(
    cache: &Cache,
    keys: &[(String, ActionKey)],
    hits: Vec<Option<Vec<u8>>>,
    mut emit: F,
) -> Result<Vec<(Emitted, bool)>, Diagnostics>
where
    F: FnMut(&[usize]) -> Result<Vec<Emitted>, Diagnostics>,
{
    // `keys` is in unit order, because `unit_hashes` walks `Program::units`, so
    // a position in it is the `Func::unit` the backend selects on.
    let missing: Vec<Coded<'_>> = keys
        .iter()
        .enumerate()
        .zip(&hits)
        .filter(|(_, hit)| hit.is_none())
        .map(|((i, (_, key)), _)| (i, key))
        .collect();
    // Each missing unit's bytes, and whether this build emitted them.
    let mut got: std::collections::HashMap<usize, (Vec<u8>, bool)> =
        std::collections::HashMap::new();
    let (mine, theirs) = Flights::claim(cache, &missing);
    emit_into(cache, &mine.units, &mut emit, &mut got)?;
    drop(mine);
    let mut failed = Vec::new();
    for ((i, key), flight) in theirs {
        flight.wait();
        match cache.get_checked(key) {
            Some(bytes) => {
                got.insert(i, (bytes, false));
            }
            None => failed.push((i, key)),
        }
    }
    emit_into(cache, &failed, &mut emit, &mut got)?;
    let mut out = Vec::with_capacity(keys.len());
    for (i, ((name, key), hit)) in keys.iter().zip(hits).enumerate() {
        let (bytes, mine) = match hit {
            Some(bytes) => (bytes, false),
            None => got.remove(&i).unwrap_or_default(),
        };
        // A unit another build emitted this round reports `run`, but this
        // build restored it, and the profile counts it so.
        let fresh = Flights::landed(cache, key);
        if fresh && !mine {
            crate::build::counted::add(crate::build::counted::Count::ObjectsRestored);
        }
        out.push((
            Emitted {
                name: object_name(name),
                key: Some(key.clone()),
                bytes,
            },
            !fresh,
        ));
    }
    Ok(out)
}

/// A unit: its position in the program's units, and its key.
type Coded<'a> = (usize, &'a ActionKey);

/// Emits the `wanted` units and puts each in the cache and in `got`, marked
/// emitted here and noted as landed this round. Asks `emit` nothing when `wanted` is empty.
///
/// `wanted` is in unit order, and `emit` answers one object per unit in that
/// order, so each unit's object is the one at its position.
fn emit_into<F>(
    cache: &Cache,
    wanted: &[Coded<'_>],
    emit: &mut F,
    got: &mut std::collections::HashMap<usize, (Vec<u8>, bool)>,
) -> Result<(), Diagnostics>
where
    F: FnMut(&[usize]) -> Result<Vec<Emitted>, Diagnostics>,
{
    if wanted.is_empty() {
        return Ok(());
    }
    let units: Vec<usize> = wanted.iter().map(|&(i, _)| i).collect();
    let emitted = emit(&units)?;
    for (&(i, key), unit) in wanted.iter().zip(emitted) {
        // Noted before it is stored, so a build that finds it stored also
        // finds it landed.
        Flights::land(cache, key);
        cache.put_checked(key, &unit.bytes);
        crate::build::counted::add(crate::build::counted::Count::ObjectsCompiled);
        got.insert(i, (unit.bytes, true));
    }
    Ok(())
}

/// The units this process is emitting, by cache and key, so two builds that
/// want one unit at once emit it once.
///
/// A build claims every unit it misses that nobody holds, all at once, then
/// emits them before it waits for anyone else's. So a build only ever waits on
/// one that claimed before it, and none waits in a circle.
struct Flights;

/// One unit being emitted, done when its build releases it.
struct Flight {
    done: std::sync::Mutex<bool>,
    ended: std::sync::Condvar,
}

impl Flight {
    fn new(done: bool) -> Flight {
        Flight {
            done: std::sync::Mutex::new(done),
            ended: std::sync::Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut done = self
            .done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            done = self
                .ended
                .wait(done)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// The units one build claimed. Dropping it releases them, emitted or not.
struct Claimed<'a> {
    units: Vec<Coded<'a>>,
    names: Vec<PathBytes>,
    flights: Vec<std::sync::Arc<Flight>>,
}

type FlightMap = crate::hash::Map<PathBytes, std::sync::Arc<Flight>>;

/// The round each unit was last emitted in, by cache path.
type LandedMap = crate::hash::Map<PathBytes, u64>;

/// The round this process is building in. A watch loop's pass, or a language
/// server's test run, starts a new one.
static ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Starts a new round: a unit emitted before it reads as `cached` from here on.
pub fn begin_round() {
    ROUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The round [`begin_round`] last started.
pub fn round() -> u64 {
    ROUND.load(std::sync::atomic::Ordering::Relaxed)
}

impl Flights {
    fn landed_map() -> std::sync::MutexGuard<'static, LandedMap> {
        static LANDED: std::sync::OnceLock<std::sync::Mutex<LandedMap>> =
            std::sync::OnceLock::new();
        LANDED
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes that this round emitted the unit at `key`.
    fn land(cache: &Cache, key: &ActionKey) {
        let round = ROUND.load(std::sync::atomic::Ordering::Relaxed);
        Flights::landed_map().insert(path_bytes(cache.path(key)), round);
    }

    /// Whether this round emitted the unit at `key`, for whichever program.
    ///
    /// Programs built together race to a unit they share, so which of them
    /// emits it is chance. Each reports `run` for a unit this round emitted,
    /// and `cached` only for one an earlier round or process left.
    fn landed(cache: &Cache, key: &ActionKey) -> bool {
        let round = ROUND.load(std::sync::atomic::Ordering::Relaxed);
        Flights::landed_map().get(&path_bytes(cache.path(key))) == Some(&round)
    }

    fn map() -> std::sync::MutexGuard<'static, FlightMap> {
        static FLIGHTS: std::sync::OnceLock<std::sync::Mutex<FlightMap>> =
            std::sync::OnceLock::new();
        FLIGHTS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The units of `missing` this build emits, and the ones it waits for.
    ///
    /// A unit this round already emitted is waited for too, as one already
    /// done. `missing` was read from the cache before the claim, and another
    /// build may have stored the unit and released it in between: then no
    /// flight holds it, and claiming it would emit it a second time.
    fn claim<'a>(
        cache: &Cache,
        missing: &[Coded<'a>],
    ) -> (Claimed<'a>, Vec<(Coded<'a>, std::sync::Arc<Flight>)>) {
        let mut mine = Claimed {
            units: Vec::new(),
            names: Vec::new(),
            flights: Vec::new(),
        };
        let mut theirs = Vec::new();
        let mut flights = Flights::map();
        for &unit in missing {
            let (_, key) = unit;
            let name = path_bytes(cache.path(key));
            let held = flights.get(&name).map(std::sync::Arc::clone).or_else(|| {
                Flights::landed(cache, key).then(|| std::sync::Arc::new(Flight::new(true)))
            });
            match held {
                Some(flight) => theirs.push((unit, flight)),
                None => {
                    let flight = std::sync::Arc::new(Flight::new(false));
                    flights.insert(name.clone(), std::sync::Arc::clone(&flight));
                    mine.units.push(unit);
                    mine.names.push(name);
                    mine.flights.push(flight);
                }
            }
        }
        (mine, theirs)
    }
}

impl Drop for Claimed<'_> {
    fn drop(&mut self) {
        let mut flights = Flights::map();
        for name in &self.names {
            flights.remove(name);
        }
        drop(flights);
        for flight in &self.flights {
            *flight
                .done
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            flight.ended.notify_all();
        }
    }
}

/// `core_list` -> `core_list.o`. One rule, because the manifest names the unit
/// and the linker names the file, and they have to agree.
pub fn object_name(unit: &str) -> String {
    format!("{unit}.o")
}

/// Everything a native build produces before the link: the objects, and the
/// record of where each came from.
pub struct Objects {
    pub units: Vec<Emitted>,
    pub rows: Vec<link::Row>,
    pub keys: Vec<ActionKey>,
    /// A test binary's prints, by root, each with the backend and output
    /// folded in ([`super::test_prints`]). Empty for any other program.
    pub tests: Vec<Option<u128>>,
}

/// The front end, the middle end, the codegen keys, and the objects.
///
/// The native twin of [`compile_artifact`], and split out for the same reason:
/// `--check-reproducible` needs to run it twice with the cache off and compare
/// the objects it produced, and a function that also wrote an executable could
/// not be asked that.
/// The linker for an output, or the diagnostic that says why there is none.
///
/// One function because the refusal is one refusal: `cc` is how a native link
/// is driven, so a host without one cannot link, and saying so twice in two
/// wordings would be two answers to one question.
fn linker_for(
    output: &Output,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Option<link::CDriver> {
    match link::select(target_of(output), profile_of(flags)) {
        Ok(l) => Some(l),
        Err(refusal) => {
            // The wording is `link::select`'s and not this function's. There
            // are two refusals — no `cc`, and a toolchain that cannot link
            // hermetically — and only the module that told them apart can say
            // which remedy belongs to which. This site's job is the span.
            diagnostics.push(refusal.diagnostic(output.span));
            None
        }
    }
}

pub fn compile_objects(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    diagnostics: &mut Diagnostics,
) -> Result<Objects, Diagnostics> {
    let (analysis, mut program) =
        monomorphized_entry(session, target, output, flags, false, true, diagnostics)?;
    objects_of(
        session,
        target,
        output,
        flags,
        &mut program,
        &analysis.checked.tables,
        diagnostics,
    )
}

/// The middle end, the codegen keys and the objects, over a program somebody
/// else monomorphized.
///
/// The half of [`compile_objects`] below the front end, and it is split out for
/// the same reason that function was split out of `build_native`: a **test**
/// binary is a program with `ProgramRoots::Tests` rather than a `main`, and
/// everything from here down is the same. Two callers, one composition — which
/// is what stops `buri test --platform=macos` from being a second pipeline that
/// drifts from the one `buri build` uses.
pub fn objects_of(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    program: &mut monomorphize::Program,
    tables: &Tables,
    diagnostics: &mut Diagnostics,
) -> Result<Objects, Diagnostics> {
    let label = session.workspace.label(target);
    objects_named(
        &session.root,
        &label,
        output,
        flags,
        program,
        tables,
        diagnostics,
    )
}

/// [`objects_of`] with the label `--explain` reports each unit under named
/// directly, rather than read off a target.
///
/// Split out because a **batched** test binary is one program built from several
/// suites, so it has no single target to come from. Everything else — the
/// middle end, the keys, the per-unit cache — is a function of the program, and
/// this is the seam that says so.
fn objects_named(
    root: &std::path::Path,
    label: &str,
    output: &Output,
    flags: &Flags,
    program: &mut monomorphize::Program,
    tables: &Tables,
    diagnostics: &mut Diagnostics,
) -> Result<Objects, Diagnostics> {
    let profile = profile_of(flags);
    let back_target = target_of(output);
    let backend = match backend::native(back_target, profile) {
        Ok(b) => b,
        Err(message) => {
            diagnostics.push(Diagnostic::error(output.span, message));
            return Err(std::mem::take(diagnostics));
        }
    };
    let name = backend.backend().name().to_string();
    let identity = backend.backend().identity();
    let linkage = backend.backend().reads_linkage();
    // The same composition `emit` runs, from the same function: this path
    // reaches a native backend and that one reaches JavaScript, and which
    // passes a target gets must not be a fact stated twice.
    // Named before the middle end inlines the library into the program's own
    // calls, after which no call reads `actor.start` any more.
    let cross_calls = cross_calls(program, back_target);
    derive_for_native(program, profile);
    // The **target's** runtime capabilities, which are the host's for a host
    // build and the cross archive's for a cross one. The host's own gaps are
    // the seam `WithRuntime` has always had, and a cross target is against an
    // archive with fewer features — net-off and crypto-off on the first one
    // (`runtime_cross`) — so its gaps are folded in here, where the target is
    // known. On a host build `net`/`crypto` are the host's and the two halves
    // are the same keys. Refused before lowering, which a refused program
    // would only waste.
    let (net, crypto) = runtime_features_for(back_target);
    let cross = (!link::is_host_target(back_target)).then(|| variant_of(back_target));
    let mut gaps = backend::networking_gap(program);
    gaps.extend(backend::cryptography_gap(program));
    gaps.extend(backend::networking_gap_when(program, net));
    gaps.extend(backend::cryptography_gap_when(program, crypto));
    if !gaps.is_empty() {
        return Err(refuse_missing(
            &name,
            gaps,
            program,
            (net, crypto),
            cross.as_deref().map(|output| (output, &cross_calls)),
            diagnostics,
        ));
    }
    let cache = Cache::open(root);
    // Lowered once, here: for the unit *keys*, for the backend to resolve its
    // intrinsic keys against, and for the bytes. Lowering it a second time was
    // one second of an eight-second `buri test //...` on a real repository:
    // `middle::rc::analyze` twice over the whole program and
    // `middle::lower::run_with` twice.
    //
    // A unit another program over these `Tables` already lowered, and whose
    // object is in the cache, is not lowered at all ([`lower_unbuilt`]).
    // `--force` builds everything, and an object the LLVM backend emits
    // depends on which of its functions other units name, which is a fact
    // about every unit of the program, so the memo is for the stencil backend.
    let base = KeyBase {
        output,
        flags,
        name: &name,
        identity: &identity,
    };
    let reuse = !linkage && !flags.force;
    let Lowered {
        lowered,
        planned,
        keys: mut unit_keys,
        prints,
        fixed,
        known,
        known_keys,
        restored,
        claims,
    } = lower_unbuilt(program, tables, &cache, reuse, base);
    crate::build::counted::add_n(
        crate::build::counted::Count::UnitsRestoredUnlowered,
        restored.iter().flatten().count() as u64,
    );
    crate::build::counted::add_n(
        crate::build::counted::Count::FunctionsReused,
        fixed.len() as u64,
    );
    let mut backend = match backend.resolve(&lowered) {
        Ok(ready) => ready,
        Err((name, keys)) => {
            return Err(refuse_missing(
                name,
                keys,
                program,
                (net, crypto),
                cross.as_deref().map(|output| (output, &cross_calls)),
                diagnostics,
            ));
        }
    };

    // Rendering and hashing every unit is codegen's work whether or not a unit
    // turns out to be cached, so `BURI_PROFILE` bills it to `emit`.
    let keying = crate::profile::enter(crate::profile::Phase::Emit);
    let declared = backend.backend().declared(&lowered, tables);
    if declared.is_some() {
        unit_keys.equals = equals(&lowered, declared.as_ref());
    }
    // A test binary's units are keyed with each function's print, for its
    // tests' ([`super::test_prints`]). An instrumented build's verdicts are
    // never kept per test.
    let roots = match &lowered.roots {
        ir::Roots::Tests(roots) if !flags.coverage => Some(roots),
        _ => None,
    };
    let printed = roots.map(|roots| (roots, super::test_prints::symbols(&lowered)));
    let hashes = unit_hashes(
        &lowered,
        tables,
        linkage,
        declared.as_ref(),
        &known,
        printed.as_ref().map(|(_, symbols)| symbols),
    );
    let tests = printed.as_ref().map_or_else(Vec::new, |(roots, symbols)| {
        let units: Vec<Option<&super::test_prints::UnitPrints>> =
            hashes.iter().map(|h| h.prints.as_deref()).collect();
        // The output, the mode, the backend and the toolchain.
        let tag = codegen_key(output, flags, &name, &identity, "", "");
        let shared = super::test_prints::wide(tag.as_str().as_bytes());
        super::test_prints::tests(symbols, roots, &units, shared)
    });
    let mut keys: Vec<(String, ActionKey)> = lowered
        .units
        .iter()
        .zip(&hashes)
        .zip(known_keys.iter().chain(std::iter::repeat(&None)))
        .enumerate()
        .map(|(u, ((unit, hashes), known))| {
            let key = known.clone().unwrap_or_else(|| unit_keys.key(u, hashes));
            (unit.name.clone(), key)
        })
        .collect();
    // What the units share, such as the LLVM backend's glue, is a function of
    // all of them, so its key is every unit's key in unit order.
    if let Some(shared) = backend.backend().shared_unit() {
        let every: Vec<&str> = keys.iter().map(|(_, k)| k.as_str()).collect();
        let ir_hash = hash_bytes(format!("{shared}\n{}", every.join("\n")).as_bytes());
        let key = codegen_key(output, flags, &name, &identity, &ir_hash, "");
        keys.push((shared.to_string(), key));
    }
    drop(keying);

    // The units restored before lowering, then every other unit the cache has.
    let hits: Vec<Option<Vec<u8>>> = keys
        .iter()
        .zip(restored.into_iter().chain(std::iter::repeat(None)))
        .map(|((_, key), restored)| {
            restored.or_else(|| (!flags.force).then(|| cache.get_checked(key)).flatten())
        })
        .collect();
    let emitted = codegen_units_with(&cache, &keys, hits, |wanted| {
        let opts = BackendOptions {
            profile,
            target: back_target,
        };
        // `Units::Only` is a membership test per unit, so a build that wants
        // every unit — a first build, or `--force` — says so rather than
        // scanning a list of every unit once per unit.
        let selection = if wanted.len() == keys.len() {
            Units::All
        } else {
            Units::Only(wanted)
        };
        let _phase = crate::profile::enter(crate::profile::Phase::Emit);
        backend.emit_units(program, tables, &opts, selection)
    })?;
    // Remembered once the objects are stored, so a program that finds a unit
    // here finds its object in the cache.
    if !prints.is_empty() {
        let mut memo = tables.later::<UnitMemo>().lock();
        for (((unit, hashes), known), (_, key)) in
            lowered.units.iter().zip(hashes).zip(&known).zip(&keys)
        {
            if let (None, Some((print, members))) = (known, prints.get(&unit.name)) {
                let made = memo.units.entry(*print).or_insert_with(|| MadeUnit {
                    hashes,
                    summaries: members
                        .iter()
                        .map(|&f| planned.answers.summary(f))
                        .collect(),
                    keys: Vec::new(),
                });
                // Listed once. A program finds the unit already listed under
                // its key only when its guess at that key missed, or when a
                // program built for another output stored it meanwhile, which
                // depends on how the threads ran; `retain` rather than an `if`
                // keeps that out of which branches a build takes.
                made.keys.retain(|k| k != key);
                made.keys.push(key.clone());
            }
        }
    }
    drop(claims);

    let mut units = Vec::with_capacity(emitted.len());
    let mut rows = Vec::with_capacity(emitted.len());
    for (u, ((unit, key), (object, cached))) in keys.iter().zip(emitted).enumerate() {
        if !cached {
            let funcs = lowered.units.get(u).map_or(0, |unit| unit.funcs.len());
            crate::build::counted::add_n(
                crate::build::counted::Count::FunctionsCompiled,
                funcs as u64,
            );
        }
        crate::build::cache::explain(
            flags.explain,
            if cached {
                crate::build::cache::Status::Cached
            } else {
                crate::build::cache::Status::Run
            },
            Action::Codegen,
            &format!("{label}:{unit}"),
            &output.platform_label(),
            key,
        );
        rows.push(link::Row {
            unit: unit.clone(),
            key: key.as_str().to_string(),
            cached,
        });
        units.push(object);
    }
    Ok(Objects {
        units,
        rows,
        keys: keys.into_iter().map(|(_, k)| k).collect(),
        tests,
    })
}

/// The refusal of a program naming keys the backend or the target's runtime
/// archive has nothing for: [`backend::refusals`], after what the build has
/// already said.
///
/// The features are the target's own, not the baked ones, so a cross `net`
/// program is named here rather than at the system linker.
///
/// `cross` is the variant of a target that is not this host's. Its runtime is
/// one this host builds for it, so an operation that runtime leaves out is
/// refused as the cross build's gap rather than the toolchain's.
/// The program's own first call into what a cross target's runtime lacks,
/// networking then cryptography, for [`refuse_missing`] to name. Nothing on a
/// host build, whose runtime has what this toolchain has.
fn cross_calls(program: &monomorphize::Program, target: Target) -> CrossCalls {
    if link::is_host_target(target) {
        return [None, None];
    }
    let (net, crypto) = runtime_features_for(target);
    [
        backend::first_call(program, &backend::networking_gap_when(program, net)),
        backend::first_call(program, &backend::cryptography_gap_when(program, crypto)),
    ]
}

/// [`cross_calls`]: a span and a name per family, networking first.
type CrossCalls = [Option<(Span, String)>; 2];

fn refuse_missing(
    backend_name: &str,
    missing: Vec<String>,
    program: &monomorphize::Program,
    (net, crypto): (bool, bool),
    cross: Option<(&str, &CrossCalls)>,
    diagnostics: &mut Diagnostics,
) -> Diagnostics {
    let mut missing = missing;
    if let Some((output, calls)) = cross {
        missing.sort();
        missing.dedup();
        let (networking, rest) = backend::split_networking_when(&missing, net);
        let (cryptography, rest) = backend::split_cryptography_when(&rest, crypto);
        for ((keys, code), call) in [
            (networking, "cross-networking-unavailable"),
            (cryptography, "cross-cryptography-unavailable"),
        ]
        .into_iter()
        .zip(calls)
        {
            if !keys.is_empty() {
                // The program's own call, not the runtime's keys behind it:
                // `actor.mailboxOpen` is nothing the reader wrote.
                let (span, call) = call
                    .as_ref()
                    .map_or((Span::NONE, "the program".to_string()), |(span, call)| {
                        (*span, format!("`{call}`"))
                    });
                diagnostics.push(
                    Diagnostic::templated(code, span)
                        .with_bind("output", output)
                        .with_bind("host", host_name())
                        .with_bind("call", call),
                );
            }
        }
        missing = rest;
    }
    let features = if cross.is_some() {
        (true, true)
    } else {
        (net, crypto)
    };
    let refused = backend::refusals(&missing, program, features, &|keys| {
        backend::no_implementation(backend_name, keys)
    });
    diagnostics.extend(refused.items);
    std::mem::take(diagnostics)
}

/// `linux-x86_64`: a native target as an output's variant spells it.
fn variant_of(target: Target) -> String {
    match target.arch.or_else(crate::build::buildfile::host_arch) {
        Some(arch) => format!("{}-{}", target.platform.machine(), arch.slug()),
        None => target.platform.machine().to_string(),
    }
}

/// This host's system, as a sentence names it.
fn host_name() -> &'static str {
    match crate::build::buildfile::host_platform() {
        Some(crate::build::buildfile::Platform::Macos) => "macOS",
        Some(crate::build::buildfile::Platform::Linux) => "Linux",
        _ => "this host",
    }
}

/// A native build: codegen per unit, then one full link. This is the half
/// before the front end: the linker, and the record of a build of these
/// sources.
fn prepare_native(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    mut diagnostics: Diagnostics,
) -> Prepared {
    let path = artifact_path(session, target, output);
    let cache = Cache::open(&session.root);
    if runtime_cross::building(target_of(output)) {
        return Prepared::Front(Box::new(Front {
            unit: entry_unit(target, output),
            diagnostics,
            cache,
            path,
            rest: Rest::Cross,
        }));
    }
    match native_record(
        session,
        target,
        output,
        flags,
        &cache,
        &path,
        &mut diagnostics,
    ) {
        Err(()) => Prepared::Done(Err(diagnostics)),
        Ok(Recorded::Hit(artifact)) => Prepared::Done(Ok(artifact)),
        Ok(Recorded::Miss(linker)) => Prepared::Front(Box::new(Front {
            unit: entry_unit(target, output),
            diagnostics,
            cache,
            path,
            rest: Rest::Native(*linker),
        })),
    }
}

/// A native output's record of a build of these sources, found by its
/// linker: the artifact it names, or what a build needs to file a new one.
enum Recorded {
    Hit(Artifact),
    Miss(Box<Linker>),
}

/// A native output's linker, with the keys its record is filed under and its
/// label.
struct Linker {
    driver: link::CDriver,
    front: ActionKey,
    /// The record's second key, over each source less what no program reads
    /// ([`located_front_key`]), when worked out before the check.
    located: Option<ActionKey>,
    label: String,
}

/// The linker for a native output, then its [`Recorded`] record. `Err` when
/// there is no linker, said in `diagnostics`.
fn native_record(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    cache: &Cache,
    path: &std::path::Path,
    diagnostics: &mut Diagnostics,
) -> Result<Recorded, ()> {
    let linker = linker_for(output, flags, diagnostics).ok_or(())?;
    explain_closure(session, target, output, flags);
    let label = session.workspace.label(target);
    let front = native_front_key(session, target, output, flags, &linker, Content::Bytes);
    let hit =
        |record: &[u8]| native_from_record(session, cache, record, &label, output, flags, path);
    if !flags.force {
        if let Some(bytes) = cache.get(&front).and_then(|record| hit(&record)) {
            return Ok(Recorded::Hit(Artifact {
                target,
                path: path.to_path_buf(),
                bytes,
                cached: true,
            }));
        }
    }
    // An output on disk may have been made from sources that differ only
    // where no program reads, and is found by its second key. One that was
    // never made has nothing filed there, and the key is worked out after the
    // check without lexing a source again ([`located_after_check`]).
    let mut located = None;
    if !flags.force && path.exists() {
        located = located_front_key(session, target, output, flags, &linker);
        let found = (located.as_ref())
            .and_then(|located| cache.get(located))
            .and_then(|record| Some((hit(&record)?, record)));
        if let Some((bytes, record)) = found {
            // Filed under these bytes too, so the next build skips this lookup.
            cache.put(&front, &record);
            return Ok(Recorded::Hit(Artifact {
                target,
                path: path.to_path_buf(),
                bytes,
                cached: true,
            }));
        }
    }
    // A cross program this host's runtime for it can't build, refused before:
    // a build that only skips the output needs no more than the refusal.
    if flags.output.is_none() && !flags.force {
        if let Some(codes) = refusals_from_record(session, cache, &front) {
            let at = target_of(output);
            for code in codes {
                diagnostics.push(
                    Diagnostic::templated(&code, Span::NONE)
                        .with_bind("output", variant_of(at))
                        .with_bind("host", host_name())
                        .with_bind("call", "the program"),
                );
            }
            return Err(());
        }
    }
    Ok(Recorded::Miss(Box::new(Linker {
        driver: linker,
        front,
        located,
        label,
    })))
}

/// The refusals a cross build is filed with, when they are all it said: only
/// the cross runtime, not the program, can change them.
const CROSS_REFUSALS: [&str; 2] = [
    "cross-networking-unavailable",
    "cross-cryptography-unavailable",
];

/// The record of a cross build refused for what its runtime lacks: each
/// refusal's code, then the reads [`native_from_record`] checks. None when the
/// build said anything else.
fn refusal_record(target: Target, refused: &Diagnostics, reads: &str) -> Option<Vec<u8>> {
    if link::is_host_target(target) {
        return None;
    }
    let codes: Option<Vec<&str>> = refused
        .items
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.as_deref().filter(|c| CROSS_REFUSALS.contains(c)))
        .collect();
    let codes = codes.filter(|codes| !codes.is_empty())?.join("\n");
    Some(encode_parts(["refused", &codes, reads].into_iter()))
}

/// The codes a [`refusal_record`] under `key` holds, when every read it lists
/// is unchanged.
fn refusals_from_record(session: &Session, cache: &Cache, key: &ActionKey) -> Option<Vec<String>> {
    let [refused, codes, reads] = decode_parts(&cache.get(key)?)?.try_into().ok()?;
    (refused == "refused" && reads_hold(&session.root, &reads))
        .then(|| codes.lines().map(str::to_string).collect())
}

/// A native artifact's record's second key: [`native_front_key`] over each
/// source less what no program reads, as [`located_key`] is. A unit's key
/// holds everything a function holds but its span, and its aborts' places as
/// line and column ([`unit_hashes`]).
fn located_front_key(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    linker: &link::CDriver,
) -> Option<ActionKey> {
    (!flags.coverage)
        .then(|| native_front_key(session, target, output, flags, linker, Content::Located))
}

/// What [`finish_native`] links with and files under.
struct Native {
    linker: Linker,
    cache: Cache,
    path: PathBuf,
}

/// The native build from its program's `analysis`: codegen, then the link.
fn finish_native(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    native: Native,
    (analysis, share): Checked<'_>,
    mut diagnostics: Diagnostics,
) -> Result<Artifact, Diagnostics> {
    let Native {
        linker:
            Linker {
                driver: linker,
                front,
                located,
                label,
            },
        cache,
        path,
    } = native;
    let mut program = monomorphized(
        session,
        (analysis, share),
        target,
        output,
        flags,
        false,
        true,
        &mut diagnostics,
    )?;
    let reads = encode_reads(session, &share_reads(session, target, (analysis, share)));
    let tables = &analysis.checked.tables;
    let objects = objects_of(
        session,
        target,
        output,
        flags,
        &mut program,
        tables,
        &mut diagnostics,
    )
    .inspect_err(|refused| {
        if let Some(record) = refusal_record(target_of(output), refused, &reads) {
            cache.put(&front, &record);
        }
    })?;
    let located = located.or_else(|| {
        located_after_check((analysis, share));
        located_front_key(session, target, output, flags, &linker)
    });
    let prefix = session.workspace.package(target.package).path.clone();
    let hit = match link_cached(
        &session.root,
        &label,
        output,
        flags,
        linker,
        &objects,
        &path,
        &prefix,
    ) {
        Ok((key, hit)) => {
            let record = encode_native_record(&key, &objects.rows, &reads);
            for front in std::iter::once(&front).chain(&located) {
                cache.put(front, &record);
            }
            hit
        }
        Err(errors) => {
            diagnostics.extend(errors.items);
            return Err(diagnostics);
        }
    };
    let size = match hit.map_or_else(|| std::fs::metadata(&path).map(|m| m.len()), Ok) {
        Ok(size) => size,
        Err(e) => {
            diagnostics.push(Diagnostic::error(
                Span::NONE,
                format!("the link produced no {}: {e}", path.display()),
            ));
            return Err(diagnostics);
        }
    };
    Ok(Artifact {
        target,
        path,
        bytes: usize::try_from(size).unwrap_or(usize::MAX),
        cached: hit.is_some(),
    })
}

/// The key a native artifact's record is filed under: the closure's sources,
/// as a JavaScript artifact is keyed ([`action_key`]), the build graph
/// ([`graph_key`]) and the linker.
///
/// Known before the front end runs, so a warm build reads the `link` key its
/// last build of these sources produced and places that executable without
/// checking, lowering or hashing a unit. Everything the `codegen` keys depend
/// on is in it: the output, the mode, the backend and its identity, the
/// package, and every source the rules list. A module no rule lists is checked
/// by the record ([`unkeyed_reads`]), and the graph decides which package
/// such a path belongs to. The `link` key adds the linker, so this does too.
fn native_front_key(
    session: &Session,
    target: TargetId,
    output: &Output,
    flags: &Flags,
    linker: &link::CDriver,
    content: Content,
) -> ActionKey {
    let sources = action_key_as(session, target, output, flags, Action::Link, content);
    let mut k = KeyBuilder::new(Action::Build, flags.mode);
    k.input("native-artifact", b"");
    k.dependency(&sources);
    k.dependency(&graph_key(session, flags));
    let identity = linker.identity();
    k.linker(&identity.name, &identity.version);
    k.input("libc", identity.link.as_bytes());
    if crate::build::direct::wanted(target_of(output), profile_of(flags)) {
        k.input("direct", b"1");
    }
    k.finish()
}

/// A native build's record: its `link` key, each unit with its `codegen` key
/// one per line, and the files the build read that the key does not hash
/// ([`encode_reads`]).
fn encode_native_record(link: &ActionKey, rows: &[link::Row], reads: &str) -> Vec<u8> {
    let units: String = rows
        .iter()
        .map(|row| format!("{}\t{}\n", row.unit, row.key))
        .collect();
    encode_parts([link.as_str(), &units, reads].into_iter())
}

/// The executable a record names, placed at `path`, with the `--explain` lines
/// a build that found every unit and the link in the cache prints. Its size,
/// or `None` when the record or the executable it names is gone, or a file
/// the record lists has changed.
fn native_from_record(
    session: &Session,
    cache: &Cache,
    record: &[u8],
    label: &str,
    output: &Output,
    flags: &Flags,
    path: &std::path::Path,
) -> Option<usize> {
    let [link, units, reads] = decode_parts(record)?.try_into().ok()?;
    let link = ActionKey::parse(&link)?;
    let mut keys = Vec::new();
    for line in units.lines() {
        let (unit, key) = line.split_once('\t')?;
        keys.push((unit, ActionKey::parse(key)?));
    }
    if !reads_hold(&session.root, &reads) {
        return None;
    }
    let entry = cache.entry(&link)?;
    crate::build::create_parent(path);
    let size = write_executable(&entry, path).ok()?;
    let platform = output.platform_label();
    let cached = crate::build::cache::Status::Cached;
    for (unit, key) in &keys {
        crate::build::cache::explain(
            flags.explain,
            cached,
            Action::Codegen,
            &format!("{label}:{unit}"),
            &platform,
            key,
        );
    }
    crate::build::cache::explain(flags.explain, cached, Action::Link, label, &platform, &link);
    Some(usize::try_from(size).unwrap_or(usize::MAX))
}

/// The link step with the cache in front of it: the executable `objects` link
/// into, at `path`, and the `link` key it is filed under. `Some(size)` when the
/// cache had it and `None` when the link ran; `Err` holds the linker's errors
/// alone.
#[allow(
    clippy::too_many_arguments,
    reason = "where the cache is, the label, the output, the flags, the linker, the objects, \
              where the executable goes and the directory prefix: none derivable from another"
)]
fn link_cached(
    root: &std::path::Path,
    label: &str,
    output: &Output,
    flags: &Flags,
    linker: link::CDriver,
    objects: &Objects,
    path: &std::path::Path,
    prefix: &str,
) -> Result<(ActionKey, Option<u64>), Diagnostics> {
    let key = link_key(output, flags, &linker, &objects.keys);
    let cache = Cache::open(root);
    // Named for what is linked, not for the key: the next link of this output
    // takes the directory over, and every object it still uses is already
    // there ([`link::run`]).
    let place = ActionKey::of(
        format!(
            "{label}\n{}\n{}\n{prefix}",
            output.platform_label(),
            flags.mode.name()
        )
        .as_bytes(),
    );
    let linker = linker
        .in_dir(link::dir(root, place.as_str()))
        .from_cache(cache.clone());
    let explain_link = |status: crate::build::cache::Status| {
        crate::build::cache::explain(
            flags.explain,
            status,
            Action::Link,
            label,
            &output.platform_label(),
            &key,
        );
    };
    // "The fastest link is the one that does not run": every unit's key
    // unchanged means the ordered list in `key` is unchanged, so the executable
    // in the cache is the executable this link would produce.
    if !flags.force {
        if let Some(entry) = cache.entry(&key) {
            crate::build::create_parent(path);
            if let Ok(size) = write_executable(&entry, path) {
                explain_link(crate::build::cache::Status::Cached);
                return Ok((key, Some(size)));
            }
        }
    }
    explain_link(crate::build::cache::Status::Run);
    let opts = LinkOptions {
        profile: profile_of(flags),
        target: target_of(output),
    };
    // Two outputs of one binary for the same platform link in the one
    // directory, and `buri build` builds them side by side: one waits.
    let dir = dir_lock(place.as_str());
    let _linking = dir
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let staged = link::run(&objects.units, &objects.rows, &linker, path, &opts)?;
    // The linker's own output, moved into the entry rather than a second copy
    // of it written from a full read of the artifact just placed. See
    // `Cache::put_file`. The copy at `path` is the one that runs.
    cache.put_file(&key, staged.path());
    Ok((key, None))
}

/// Links `program` into an executable for this machine at `path`: the codegen
/// and the link a native binary's build runs, each cached under its own key,
/// with `label` naming what is linked.
///
/// For a program the build runs itself, such as a tool. It runs here whatever
/// the build's own outputs are for, so its target is the host's.
pub fn link_for_host(
    root: &std::path::Path,
    label: &str,
    flags: &Flags,
    program: &mut monomorphize::Program,
    tables: &Tables,
    path: &std::path::Path,
) -> Result<(), Diagnostics> {
    let output = Output::for_platform(crate::build::buildfile::host_native_platform(), Span::NONE);
    let mut diagnostics = Diagnostics::new();
    let objects = objects_named(
        root,
        label,
        &output,
        flags,
        program,
        tables,
        &mut diagnostics,
    )?;
    let Some(linker) = linker_for(&output, flags, &mut diagnostics) else {
        return Err(diagnostics);
    };
    link_cached(root, label, &output, flags, linker, &objects, path, "tool").map(|_| ())
}

/// The lock a link in the directory named `place` holds.
fn dir_lock(place: &str) -> std::sync::Arc<std::sync::Mutex<()>> {
    type Locks = std::collections::BTreeMap<String, std::sync::Arc<std::sync::Mutex<()>>>;
    static LOCKS: std::sync::Mutex<Locks> = std::sync::Mutex::new(Locks::new());
    let mut locks = LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    std::sync::Arc::clone(locks.entry(place.to_string()).or_default())
}

/// Where a native test binary was put, for as long as it is the one to run.
///
/// A value rather than a path because the shared runner file below is *claimed*,
/// and the claim is released when the suite that took it has finished with it.
/// Holding this is what says "this file is mine until I drop it".
pub struct TestBinary {
    path: PathBuf,
    claim: Option<std::sync::Arc<Claim>>,
    /// For a suite the test host maps: the host, and the image.
    loaded: Option<(PathBuf, PathBuf)>,
}

impl TestBinary {
    /// The runner, or where a loaded suite's companion files go.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The executable a test process starts as.
    pub fn program(&self) -> &std::path::Path {
        self.loaded.as_ref().map_or(&self.path, |(host, _)| host)
    }

    /// What the test process is told to map, for a loaded suite.
    pub fn environment(&self) -> Option<(&'static str, String)> {
        let (_, image) = self.loaded.as_ref()?;
        Some(("BURI_TEST_IMAGE", image.display().to_string()))
    }

    /// Asks for it to stay where it is for a later run, which will start it
    /// again ([`kept_test_binary`]). At the shared runner file, no link writes
    /// over it until a run takes it back without asking this.
    pub fn keep(&self) {
        if let Some(claim) = &self.claim {
            claim.keep.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Its hold on the shared runner file, for a caller that keeps the file
    /// past the binary's last process.
    pub fn claim(&self) -> Option<std::sync::Arc<Claim>> {
        self.claim.clone()
    }
}

/// One process's hold on the shared runner file.
pub struct Claim {
    lock: PathBuf,
    /// [`TestBinary::keep`].
    keep: std::sync::atomic::AtomicBool,
    /// Says the file is kept: only a run that starts it again takes it.
    kept: PathBuf,
}

impl Drop for Claim {
    fn drop(&mut self) {
        // Settled before the lock goes, so no link claims the file in between.
        if self.keep.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&self.kept);
        } else {
            let _ = std::fs::remove_file(&self.kept);
        }
        let _ = std::fs::remove_file(&self.lock);
    }
}

/// How long a claim may be held before it is read as a crashed process's.
///
/// Generous, because what is under it is a suite running to completion and a
/// suite may declare a `timeout_seconds` of its own. Stealing early would cost
/// exactly the thing the claim exists to prevent, and stealing late costs a
/// slower run — so the asymmetry is resolved in the direction of the answer
/// being right.
const CLAIM_STALE: std::time::Duration = std::time::Duration::from_secs(900);

/// The file a suite's native test binary is written to and executed from.
///
/// **One file per platform for the whole repository, not one per package.**
/// macOS charges about 200 ms the first time a newly created file is executed.
/// `link::place_from` leaves a file whose bytes already match alone, so a rerun
/// whose binary did not change skips that charge. New bytes always get a new
/// file, because rewriting an executable in place can get it killed by code
/// signing (see `link::place_from`). `programs::settle` then points the file at
/// the first one to hold those bytes, which skips the charge in a fresh
/// repository too.
///
/// The file is shared, so it is claimed: a lock file beside it, taken with
/// `create_new`, held for as long as the caller holds the [`TestBinary`], and
/// **never waited on**. A suite that cannot take it writes to the per-package
/// path instead and pays the charge, which is what every suite used to do. That
/// is what keeps "all commands are safe to run concurrently" (CLI.md) true:
/// two `buri test` processes in one repository do not share a file, they take
/// turns at one and the loser is merely slower.
///
/// Within one run, only one link asks for it: the binary holding the run's
/// first suite to build ([`link_test_binary`]'s `shares`). Taken first come,
/// first served, which binary landed there, and which per-package files a run
/// left behind, changed with the schedule from run to run.
///
/// A failing suite's binary there is kept ([`TestBinary::keep`]): its verdict
/// isn't cached, so the next run starts it again, and rewritten it would be a
/// new file. Only that run takes the file back ([`kept_test_binary`]).
///
/// The shared file in `dir` where this process can take it, and `private` where
/// it cannot. `private` is the caller's because a batched run has no one package
/// to derive it from (see [`native_test_batch`]).
fn claim_runner(dir: &std::path::Path, private: PathBuf) -> TestBinary {
    if dir.join(KEPT).exists() {
        return private_runner(private);
    }
    claim_runner_after(dir, private, CLAIM_STALE)
}

/// A binary at `private`, which no other binary of this run is using.
fn private_runner(private: PathBuf) -> TestBinary {
    crate::build::create_parent(&private);
    TestBinary {
        path: private,
        claim: None,
        loaded: None,
    }
}

/// Beside the shared runner file while it holds a kept binary.
const KEPT: &str = ".test-runner.kept";

/// The same, with the staleness bound named, so that "a claim this old is a
/// crashed process's" is a rule a test can state rather than one it has to wait
/// out.
fn claim_runner_after(
    dir: &std::path::Path,
    private: PathBuf,
    stale: std::time::Duration,
) -> TestBinary {
    let _ = std::fs::create_dir_all(dir);
    let lock = dir.join(".test-runner.lock");
    // A claim older than `stale` belongs to a process that is not running any
    // more, and a repository that one `^C` can slow down for good is a
    // repository nobody trusts. `cache::Lock` steals on the same argument.
    let abandoned = std::fs::metadata(&lock)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age >= stale);
    if abandoned {
        let _ = std::fs::remove_file(&lock);
    }
    match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&lock)
    {
        Ok(_) => {
            let keep = std::sync::atomic::AtomicBool::new(false);
            let claim = Claim {
                lock,
                keep,
                kept: dir.join(KEPT),
            };
            TestBinary {
                path: dir.join("test-runner"),
                claim: Some(std::sync::Arc::new(claim)),
                loaded: None,
            }
        }
        Err(_) => private_runner(private),
    }
}

/// A native **test** binary: the same codegen and the same link, over a program
/// rooted at tests rather than at a `main`. One suite's or a batch's, alike.
///
/// Written to the file [`claim_runner`] names when `shares`, or to `private`
/// when it doesn't or another binary holds that file. The link is cached on the ordered `codegen` keys, so
/// an edit the front end erases relinks nothing.
///
/// The link directory's prefix is always empty, because a batch spans packages.
///
/// The `link` key comes back with the binary, so the next run can start the
/// same binary again without compiling it ([`place_test_binary`]).
#[allow(
    clippy::too_many_arguments,
    reason = "where the cache is, the label, the fallback file, whether it may take the \
              shared one, the output, the flags, the program, its tables and the \
              diagnostics: none derivable from another"
)]
pub fn link_test_binary(
    root: &std::path::Path,
    label: &str,
    private: PathBuf,
    shares: bool,
    output: &Output,
    flags: &Flags,
    program: &mut monomorphize::Program,
    tables: &Tables,
    diagnostics: &mut Diagnostics,
) -> Result<LinkedTests, Diagnostics> {
    let prefix = "";
    let Some(linker) = linker_for(output, flags, diagnostics) else {
        return Err(std::mem::take(diagnostics));
    };
    let objects = objects_named(root, label, output, flags, program, tables, diagnostics)?;
    // The linker is in each print too: `ld64` and `mold` don't link alike.
    let prints = {
        let identity = linker.identity();
        let mut h = super::test_prints::Wide::new();
        for part in [&identity.name, &identity.version, &identity.link] {
            h.bytes(part.as_bytes());
        }
        let linked = h.finish();
        (objects.tests.iter())
            .map(|print| {
                print.map(|print| {
                    let mut h = super::test_prints::Wide::new();
                    h.u128(linked);
                    h.u128(print);
                    h.finish()
                })
            })
            .collect()
    };
    // Why the host couldn't load these objects, for a runner that can't link
    // them either: the objects themselves, maybe damaged in the cache.
    let mut refused = None;
    if super::test_host::wanted(target_of(output), profile_of(flags)) {
        let loaded = super::test_host::get(&linker).and_then(|host| {
            image_cached(root, label, output, flags, &host, &objects)
                .map(|got| (host, got))
                .inspect_err(|why| refused = Some(why.clone()))
        });
        match loaded {
            Ok((host, (key, image))) => {
                crate::build::create_parent(&private);
                let binary = TestBinary {
                    path: private,
                    claim: None,
                    loaded: Some((host.path.clone(), image)),
                };
                return Ok(LinkedTests {
                    binary,
                    link: key,
                    prints,
                });
            }
            Err(why) => super::fell_back::note(super::fell_back::Way::Runners, &why),
        }
    }
    // Each link names itself by its package, so a test can decide which one
    // reaches the shared file first.
    #[cfg(feature = "test-hooks")]
    let who = private
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    #[cfg(feature = "test-hooks")]
    CLAIMING.held_as(&who);
    // Claimed after the objects exist and before anything is written, so a run
    // that fails to compile never takes the shared file at all.
    let binary = if shares {
        claim_runner(&root.join(".buri/out").join(output.dir()), private)
    } else {
        private_runner(private)
    };
    #[cfg(feature = "test-hooks")]
    CLAIMED.held_as(&who);
    match link_cached(
        root,
        label,
        output,
        flags,
        linker,
        &objects,
        binary.path(),
        prefix,
    ) {
        Ok((key, _)) => {
            super::programs::settle(binary.path());
            Ok(LinkedTests {
                binary,
                link: key,
                prints,
            })
        }
        Err(mut errors) => {
            // A `for`, so a runner the host never refused isn't a branch.
            for why in refused.iter() {
                for d in &mut errors.items {
                    d.note(format!(
                        "the test host couldn't load these objects either ({why}), so the \
                         cache may hold a damaged one: `buri clean` empties it"
                    ));
                }
            }
            diagnostics.extend(errors.items);
            Err(std::mem::take(diagnostics))
        }
    }
}

/// A test binary [`link_test_binary`] made: where it runs from, its `link`
/// key, and each test's print, by root, or none where the program's tests
/// aren't printed ([`super::test_prints`]).
pub struct LinkedTests {
    pub binary: TestBinary,
    pub link: ActionKey,
    pub prints: Vec<Option<u128>>,
}

/// Where a test link stands just before it asks for the shared runner file, and
/// just after, held by its package's name ([`crate::hold::Point::held_as`]).
#[cfg(feature = "test-hooks")]
static CLAIMING: crate::hold::Point = crate::hold::Point::new("runner-claim");
#[cfg(feature = "test-hooks")]
static CLAIMED: crate::hold::Point = crate::hold::Point::new("runner-claimed");

/// Where the test binary a run before this one linked under `link` will run
/// from when it isn't kept ([`kept_test_binary`]): the shared runner file where
/// this process can take it, and `private` where it can't ([`claim_runner`]).
///
/// Asked before any of this run's links claim the shared file, so which binary
/// gets it doesn't depend on which thread is first. `None` when the cache no
/// longer holds it, after `buri clean` or a toolchain change, and the suite is
/// then compiled again.
pub fn restored_test_binary(
    root: &std::path::Path,
    output: &Output,
    private: PathBuf,
    link: &ActionKey,
) -> Option<TestBinary> {
    let entry = Cache::open(root).entry(link)?;
    if let Some(key) = image_host(&entry) {
        // Only into the host it was linked against.
        let host = super::test_host::for_target(target_of(output))
            .ok()
            .filter(|h| h.key == key)?;
        crate::build::create_parent(&private);
        return Some(TestBinary {
            path: private,
            claim: None,
            loaded: Some((host.path.clone(), entry)),
        });
    }
    Some(claim_runner(
        &root.join(".buri/out").join(output.dir()),
        private,
    ))
}

/// The test binary a run before this one linked under `link`, still at `at`,
/// where it ran. Starting it there again isn't a new file. The shared runner
/// file is claimed, kept or not. `None` when `at` holds something else, or
/// another process holds the shared file.
pub fn kept_test_binary(
    root: &std::path::Path,
    output: &Output,
    at: &std::path::Path,
    link: &ActionKey,
) -> Option<TestBinary> {
    let dir = root.join(".buri/out").join(output.dir());
    if !at.starts_with(&dir) || !link::holds_same(&Cache::open(root).entry(link)?, at) {
        return None;
    }
    if at != dir.join("test-runner") {
        return Some(TestBinary {
            path: at.to_path_buf(),
            claim: None,
            loaded: None,
        });
    }
    let binary = claim_runner_after(&dir, PathBuf::new(), CLAIM_STALE);
    binary.claim.is_some().then_some(binary)
}

/// Lets links write over the shared runner file again, for a run of every
/// suite that starts no binary there: none is failing in it any more.
pub fn release_kept_runner(root: &std::path::Path, output: &Output) {
    let dir = root.join(".buri/out").join(output.dir());
    if dir.join(KEPT).exists() {
        // Released at once, unkept.
        drop(claim_runner_after(&dir, PathBuf::new(), CLAIM_STALE));
    }
}

/// Puts the test binary a run before this one linked under `link` at
/// `binary`, from [`restored_test_binary`]. `None` when the cache no longer
/// holds it.
pub fn place_test_binary(
    root: &std::path::Path,
    link: &ActionKey,
    binary: TestBinary,
) -> Option<TestBinary> {
    let entry = Cache::open(root).entry(link)?;
    if binary.loaded.is_some() {
        // Mapped from the cache where it is.
        return Some(binary);
    }
    write_executable(&entry, binary.path()).ok()?;
    super::programs::settle(binary.path());
    Some(binary)
}

/// The key of the host the cache entry at `entry` was linked against, when it
/// is an image rather than an executable.
fn image_host(entry: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    let mut head = [0u8; super::image::HEAD];
    std::fs::File::open(entry)
        .ok()?
        .read_exact(&mut head)
        .ok()?;
    super::image::host_of(&head).map(str::to_string)
}

/// The image `objects` link into for `host`, from the cache when it holds
/// one: its key, and the entry the host maps it from. `Err` says why the
/// suite links a runner instead.
fn image_cached(
    root: &std::path::Path,
    label: &str,
    output: &Output,
    flags: &Flags,
    host: &super::test_host::Host,
    objects: &Objects,
) -> Result<(ActionKey, PathBuf), String> {
    let key = image_key(flags.mode, target_of(output), &host.key, &objects.keys);
    let cache = Cache::open(root);
    let explain = |status| {
        crate::build::cache::explain(
            flags.explain,
            status,
            Action::Link,
            label,
            &output.platform_label(),
            &key,
        )
    };
    // Only `buri test` links an image, and its `--force` keeps the build cache.
    if let Some(entry) = cache.entry(&key) {
        explain(crate::build::cache::Status::Cached);
        return Ok((key, entry));
    }
    let bytes = {
        let _phase = crate::profile::enter(crate::profile::Phase::Link);
        let units: Vec<&[u8]> = objects.units.iter().map(|u| u.bytes.as_slice()).collect();
        super::image::link(&units, &host.symbols, &host.key)?
    };
    crate::build::counted::add(crate::build::counted::Count::ImagesLinked);
    cache.put(&key, &bytes);
    let entry = cache.entry(&key).ok_or("the cache didn't keep the image")?;
    explain(crate::build::cache::Status::Run);
    Ok((key, entry))
}

/// An image's key: the host it's for and its objects in order, as a runner's
/// `link` key is its objects and its linker ([`link_key_of`]).
fn image_key(
    mode: crate::commands::arguments::BuildMode,
    target: Target,
    host: &str,
    unit_keys: &[ActionKey],
) -> ActionKey {
    let mut k = KeyBuilder::new(Action::Link, mode);
    k.platform(target.platform, target.arch);
    k.input("test-host", host.as_bytes());
    for key in unit_keys {
        k.dependency(key);
    }
    k.finish()
}

/// Where a test binary whose first suite is `target` runs from when the shared
/// file is taken. One per target, so binaries built at the same time never share one.
pub fn private_test_binary(session: &Session, target: TargetId, output: &Output) -> PathBuf {
    session
        .root
        .join(".buri/out")
        .join(output.dir())
        .join(&session.workspace.package(target.package).path)
        .join(format!("test-{}", target.kind.name()))
}

/// Writes an executable, and makes it one.
///
/// A cached artifact is bytes out of a content-addressed store, and bytes out
/// of a store have no mode. Restoring the execute bit is what makes a cache hit
/// and a fresh link produce the same thing rather than a file that differs from
/// it in the one way `ls` shows and `cmp` does not.
fn write_executable(entry: &std::path::Path, path: &std::path::Path) -> std::io::Result<u64> {
    // Through `link::place_from`, which is where the rule about *not*
    // rewriting an artifact whose bytes are already there is stated, and which
    // is what a fresh link reaches its output through as well. Two ways of
    // putting an executable on disk would be two places for that rule to hold
    // in one of them.
    //
    // A path rather than the bytes since the entry became a file to stream:
    // the artifact is not read into this process at all, on either path
    // through here, and the comparison that decides whether to write is a
    // chunk of each file rather than two copies of a hundred megabytes.
    link::place_from(entry, path)
}

pub fn artifact_path(session: &Session, target: TargetId, output: &Output) -> PathBuf {
    let package = session.workspace.package(target.package);
    session
        .root
        .join(artifact_relative(&session.root, &package.path, output))
}

/// The directory an output's artifact lands in, beside its platform's assets.
fn artifact_dir(session: &Session, target: TargetId, output: &Output) -> PathBuf {
    let package = session.workspace.package(target.package);
    session.root.join(out_dir(&package.path, output))
}

/// [`artifact_dir`], relative to the repository root.
fn out_dir(package_path: &str, output: &Output) -> PathBuf {
    Path::new(".buri/out").join(output.dir()).join(package_path)
}

/// Where an output's artifact lands, relative to the repository `root`, for
/// the binary in the package at `package_path`.
pub fn artifact_relative(root: &Path, package_path: &str, output: &Output) -> PathBuf {
    let dir_name = if package_path.is_empty() {
        root.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or("main".into())
    } else {
        // `rsplit` yields the whole string when there is no separator, so the
        // last segment is there for any non-empty path — and the branch above
        // is the empty one.
        package_path
            .rsplit('/')
            .next()
            .unwrap_or(package_path)
            .to_string()
    };
    // An output that enters somewhere other than `main` is named after the
    // function it enters through, because two outputs of one binary otherwise
    // write one path. One entering through `main` keeps the directory's name.
    // A repository platform's entry is named after the platform's entry,
    // whichever function fills it: `fetch.mjs`.
    // So is a bundled platform's entry with a `js` file of its own, such as
    // `web`'s `main.mjs`: the files the platform ships beside it name it.
    let adapted = output.custom.is_none()
        && crate::build::platforms::bundled(output.platform().bundled())
            .entries
            .iter()
            .any(|e| e.js.is_some());
    let default = match (&output.custom, output.entry_name()) {
        (Some(custom), _) => custom.point.clone(),
        (None, _) if adapted => output.entry_point().to_string(),
        (None, "main") => dir_name,
        (None, entry) => entry.to_string(),
    };
    let base = output
        .artifact_name
        .as_ref()
        .map_or(default, |a| a.value.clone());
    // The catch-all this used to end in would have given a WEB artifact no
    // extension at all. Every JavaScript platform writes an `.mjs`, and a
    // native one writes the bare name, so the match is over the two answers
    // rather than over one platform and everything else.
    let name = if output.platform().is_javascript() {
        format!("{base}.mjs")
    } else {
        base
    };
    out_dir(package_path, output).join(name)
}

/// Where chunk `n` of a module sits: `<artifact>.<n>.mjs`, beside it.
///
/// The module derives the same name from `import.meta.url` at run time
/// (`runtime.js`'s `$lazy`), so this and that are one convention written twice
/// and the file name is the whole of the agreement between them.
pub fn chunk_path(module: &Path, n: usize) -> PathBuf {
    let base = module
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| String::from("main"));
    module.with_file_name(format!("{base}.{n}.mjs"))
}

/// Every chunk of a module, with the path each is written to.
pub fn chunk_paths(module: &Path, chunks: &[String]) -> Vec<(PathBuf, String)> {
    chunks
        .iter()
        .enumerate()
        .map(|(n, text)| (chunk_path(module, n), text.clone()))
        .collect()
}

/// A JavaScript artifact as the single blob the cache stores it under: the
/// module, the stylesheet, then each chunk.
///
/// A count, then each part's byte length and its bytes. Length-prefixed rather
/// than joined by a separator, because a part is generated JavaScript or CSS and
/// there is no byte sequence it cannot contain.
fn encode_parts<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<u8> {
    let parts: Vec<&str> = parts.collect();
    let mut out = format!("{}\n", parts.len()).into_bytes();
    for part in parts {
        out.extend_from_slice(format!("{}\n", part.len()).as_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// Stores a test suite's JavaScript bundle ([`emit_test_bundle`]) in the cache,
/// and answers the key it is under, which is the hash of the record.
///
/// For a suite that is to run again without being built: its build record
/// names this key (`commands/test.rs`). The record is the artifact's own
/// shape with one part, because a test bundle is never split into chunks.
pub fn put_test_bundle(root: &Path, module: &str) -> ActionKey {
    let bytes = encode_parts(std::iter::once(module));
    let key = ActionKey::of(&bytes);
    Cache::open(root).put(&key, &bytes);
    key
}

/// The bundle [`put_test_bundle`] stored under `key`, if the cache still
/// holds it.
pub fn get_test_bundle(root: &Path, key: &ActionKey) -> Option<String> {
    match decode_parts(&Cache::open(root).get(key)?)?.as_mut_slice() {
        [module] => Some(std::mem::take(module)),
        _ => None,
    }
}

/// The inverse. `None` for a blob this toolchain did not write, which a caller
/// reads as a cache miss.
fn decode_parts(bytes: &[u8]) -> Option<Vec<String>> {
    let (count, mut rest) = frame(bytes)?;
    let count: usize = count.parse().ok()?;
    let mut out = Vec::new();
    for _ in 0..count {
        let (len, body) = frame(rest)?;
        let len: usize = len.parse().ok()?;
        out.push(String::from_utf8(body.get(..len)?.to_vec()).ok()?);
        rest = body.get(len..)?;
    }
    Some(out)
}

/// One newline-terminated number, and everything after it.
fn frame(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let end = bytes.iter().position(|b| *b == b'\n')?;
    let head = std::str::from_utf8(bytes.get(..end)?).ok()?;
    Some((head, bytes.get(end.checked_add(1)?..)?))
}

/// Where an entry's stylesheet sits: `<artifact>.css`, beside its module.
///
/// Written only when the entry uses styles: an empty file would be a request a
/// browser makes for nothing. The module carries the same rules either way,
/// and `mount` installs them when the document does not already link a sheet
/// with `id="buri-styles"`.
pub fn stylesheet_path(module: &Path) -> PathBuf {
    module.with_extension("css")
}

/// Writes `bytes` to `path` unless it already holds them: a run of a program
/// another run is starting never has its module replaced under it, and a
/// changed module is renamed into place whole.
fn write_output(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|held| held == bytes) {
        return Ok(());
    }
    replace_with(path, bytes)
}

/// Writes them, answering whether every one landed. A failure is reported the
/// same way a failure to write the module is, because from a reader's side it
/// is the same mistake about the same directory.
fn write_companions(
    module: &Path,
    stylesheet: &str,
    chunks: &[String],
    diagnostics: &mut Diagnostics,
) -> bool {
    // A chunk left over from a build that had more of them is a file the
    // module no longer fetches and a reader would have to guess about.
    let mut stale = chunks.len();
    while std::fs::remove_file(chunk_path(module, stale)).is_ok() {
        stale = stale.saturating_add(1);
    }
    let sheet = (!stylesheet.is_empty()).then(|| (stylesheet_path(module), stylesheet.to_string()));
    let companions = sheet.into_iter().chain(chunk_paths(module, chunks));
    for (path, text) in companions {
        if let Err(e) = write_output(&path, text.as_bytes()) {
            diagnostics.push(
                Diagnostic::error(Span::NONE, format!("cannot write {}: {e}", path.display()))
                    .with_fix("check the directory exists and is writable"),
            );
            return false;
        }
    }
    true
}

/// A convenience symlink pointing at the most recent output directory.
pub fn link_out_symlink(session: &Session, output: &Output) {
    let link = session.root.join("out");
    let target = PathBuf::from(".buri/out").join(output.dir());
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(&link);
        let _ = std::os::unix::fs::symlink(&target, &link);
    }
    #[cfg(not(unix))]
    {
        let _ = (link, target);
    }
}

/// The build-graph rules that do not need the compiler: visibility, tags, and
/// platforms.
pub fn check_policy(
    session: &Session,
    target: TargetId,
    platform: &OutputPlatform,
    diagnostics: &mut Diagnostics,
) {
    check_visibility(session, target, diagnostics);
    check_platform_visibility(session, platform, diagnostics);
    check_tags_of(
        session,
        target,
        &session.workspace.policy_members(target, platform),
        diagnostics,
    );
    check_platform(session, target, platform, diagnostics);
}

/// [`check_policy`] for a test suite's run on `backend`: a platform the target
/// does not admit is reported on the suite's `backends` entry, which is what
/// asked for it.
pub fn check_suite_policy(
    session: &Session,
    target: TargetId,
    platform: &OutputPlatform,
    backend: &crate::build::buildfile::Spanned<crate::build::buildfile::Backend>,
    diagnostics: &mut Diagnostics,
) {
    check_visibility(session, target, diagnostics);
    check_platform_visibility(session, platform, diagnostics);
    check_tags_of(
        session,
        target,
        &session.workspace.policy_members(target, platform),
        diagnostics,
    );
    platform_violation(session, target, platform, Some(backend), diagnostics);
}

/// A repository platform's dependencies, held to visibility like a binary's:
/// each is visible to the platform's package, and so is every edge below it.
fn check_platform_visibility(
    session: &Session,
    platform: &OutputPlatform,
    diagnostics: &mut Diagnostics,
) {
    let OutputPlatform::Repository { platform, .. } = platform else {
        return;
    };
    let ws = &session.workspace;
    let (pid, rule) = (platform.package, &platform.rule);
    let mut edges: Vec<(crate::build::workspace::PackageId, TargetId, Span)> = Vec::new();
    let mut members: Vec<TargetId> = Vec::new();
    for dep in &rule.dependencies {
        if let Some(t) = ws.dep_target(&dep.value) {
            edges.push((pid, t, dep.span));
            members.extend(ws.closure(t));
        }
    }
    members.sort();
    members.dedup();
    // An edge with no span is a target's own library, which its package always
    // sees.
    for member in members {
        let declared = ws.dep_edges(member).into_iter();
        edges.extend(declared.filter_map(|(dep, span)| Some((member.package, dep, span?))));
    }
    for (from, dep, span) in edges {
        // A library the platform brings in is shared code, and reaches no
        // app. The platform's own edges were refused with the graph.
        if from != pid {
            let refusal = crate::build::workspace::reach_refusal(
                ws.package(from),
                ws.package(dep.package),
                "depends on",
                span,
            );
            diagnostics.extend(refusal);
        }
        if ws.visible(from, dep) {
            continue;
        }
        diagnostics.push(
            Diagnostic::templated("visibility-violation", span)
                .with_bind("from_target", ws.package(from).label())
                .with_bind("to_target", ws.label(dep))
                .with_bind("visible_to", ws.visibility_list(dep))
                .with_bind("build_file", ws.file_in(dep.package, "BUILD.buri")),
        );
    }
}

pub fn check_visibility(session: &Session, target: TargetId, diagnostics: &mut Diagnostics) {
    // Production edges are checked across the whole closure: a violation
    // anywhere in it is a reason this target may not be linked. Test edges are
    // checked on the target itself only — a suite is not linked into anything
    // downstream, so a consumer neither depends on that edge nor could fix it,
    // and `//...` reaches every target's own suite anyway.
    let closure = session.workspace.shared_closure(target);
    let edges = closure
        .iter()
        .map(|&m| (m, session.workspace.shared_dep_edges(m)))
        .chain(std::iter::once((
            target,
            session.workspace.test_dep_edges(target).into(),
        )));
    for (member, member_edges) in edges {
        for &(dep, span) in member_edges.iter() {
            let Some(span) = span else { continue };
            if session.workspace.visible(member.package, dep) {
                continue;
            }
            let from = session.workspace.package(member.package).label();
            let to = session.workspace.label(dep);
            let build_file = session.workspace.file_in(dep.package, "BUILD.buri");
            diagnostics.push(
                Diagnostic::templated("visibility-violation", span)
                    .with_bind("from_target", from)
                    .with_bind("to_target", to)
                    .with_bind("visible_to", session.workspace.visibility_list(dep))
                    .with_bind("build_file", build_file),
            );
        }
    }
    check_apps(session, target, diagnostics);
}

/// A package under `apps/<a>/` reaches its own app and shared packages, and a
/// shared package reaches no app. Every edge is checked across the closure and
/// on the target's own suite, exactly as visibility is, so a path that crosses
/// is refused at the edge that crosses.
pub fn check_apps(session: &Session, target: TargetId, diagnostics: &mut Diagnostics) {
    let ws = &session.workspace;
    let closure = ws.shared_closure(target);
    let edges = closure
        .iter()
        .map(|&m| (m, ws.shared_dep_edges(m)))
        .chain(std::iter::once((target, ws.test_dep_edges(target).into())));
    for (member, member_edges) in edges {
        for &(dep, span) in member_edges.iter() {
            let Some(span) = span else { continue };
            let from = ws.package(member.package);
            let to = ws.package(dep.package);
            diagnostics.extend(crate::build::workspace::reach_refusal(
                from,
                to,
                "depends on",
                span,
            ));
        }
    }
}

/// Two tags that forbid each other may not appear anywhere in the same
/// dependency closure. The path is printed because in a repository of any size
/// the interesting question is never "which library is tagged `server`" but
/// "who dragged it in".
pub fn check_tags(session: &Session, target: TargetId, diagnostics: &mut Diagnostics) {
    check_tags_of(
        session,
        target,
        &session.workspace.closure(target),
        diagnostics,
    );
}

/// [`check_tags`] over `members`: the target's closure, and for an output of
/// a repository platform, the platform's dependencies too.
fn check_tags_of(
    session: &Session,
    target: TargetId,
    members: &[TargetId],
    diagnostics: &mut Diagnostics,
) {
    // A tag `REPO.buri` does not declare is an error, not a no-op.
    for &member in members {
        for tag in session.workspace.tags(member) {
            if session.workspace.repo.tag(&tag.value).is_none() {
                let known: Vec<&str> = session
                    .workspace
                    .repo
                    .tags
                    .iter()
                    .map(|t| t.name.value.as_str())
                    .collect();
                let mut d = Diagnostic::templated("unknown-tag", tag.span)
                    .with_bind("tag", tag.value.as_str());
                // A near miss is a guess about which of the two fixes is meant,
                // not a replacement for saying what to do. Both go in the one
                // `fix`, because a diagnostic carries only one — so the near
                // miss replaces the page's fix rather than joining it.
                if let Some(near) = crate::build::buildfile::nearest(&tag.value, &known) {
                    d = d.with_fix(format!(
                        "did you mean \"{near}\"? — or declare \"{}\" with a `tag` block in REPO.buri",
                        tag.value
                    ));
                }
                diagnostics.push(d);
            }
        }
    }

    let Some((a, a_by, b, b_by)) = session.workspace.forbidden_pair_of(members) else {
        return;
    };
    let label = session.workspace.label(target);
    let a_label = session.workspace.label(a_by);
    let b_label = session.workspace.label(b_by);
    let span = session
        .workspace
        .tags(target)
        .iter()
        .map(|t| t.span)
        .next()
        .unwrap_or(Span::point(
            session.workspace.package(target.package).build_file_id,
            0,
        ));

    let mut d = Diagnostic::templated("tag-conflict", span)
        .with_bind("target", label.as_str())
        .with_bind("first_tag", a.as_str())
        .with_bind("second_tag", b.as_str());
    // Both tags get the same treatment. The introducing edge is what makes
    // this diagnostic useful (TAGS.md:191-203), and printing it for only one
    // of the two leaves the reader to go and find the other by hand — which is
    // exactly the work the note exists to save. A tag the target carries
    // itself has no path to print, and that is the only asymmetry.
    let note_for = |tag: &str, by: TargetId, by_label: &str| -> String {
        let mut note = if by == target {
            format!("\"{tag}\" is carried by {label} itself")
        } else {
            format!("\"{tag}\" is carried by {by_label}")
        };
        if let Some(path) = session.workspace.dep_path(target, by) {
            if path.len() > 1 {
                let names: Vec<String> = path
                    .iter()
                    .map(|(t, _)| session.workspace.label(*t))
                    .collect();
                note.push_str(&format!("\n    reached by: {}", names.join(" -> ")));
            }
        }
        note
    };
    let first = note_for(&a, a_by, &a_label);
    let second = note_for(&b, b_by, &b_label);
    d = d.with_note(first);
    d = d.with_note(second);
    // The doc strings are printed because the tag is a policy, and the policy
    // should say why.
    for name in [&a, &b] {
        let doc = session.workspace.tag_doc(name);
        if !doc.is_empty() {
            d = d.with_note(format!("\"{name}\": {doc}"));
        }
    }
    diagnostics.push(d);
}

pub fn check_platform(
    session: &Session,
    target: TargetId,
    platform: &OutputPlatform,
    diagnostics: &mut Diagnostics,
) {
    platform_violation(session, target, platform, None, diagnostics);
}

/// `platform-violation` for `target` on `platform`, asked for by an output,
/// or by a test suite's `backend` entry when there is one.
fn platform_violation(
    session: &Session,
    target: TargetId,
    platform: &OutputPlatform,
    backend: Option<&crate::build::buildfile::Spanned<crate::build::buildfile::Backend>>,
    diagnostics: &mut Diagnostics,
) {
    let members = session.workspace.policy_members(target, platform);
    // A member that rules the platform out, read off the rules
    // [`Workspace::platforms_of`] reads.
    let Some(found) = session.workspace.platform_blocker_of(&members, platform) else {
        return;
    };
    let label = session.workspace.label(target);
    // The suite's `backends` entry that asked for the platform, else the
    // output that names it, else the rule's keyword.
    let rule = session.workspace.rule(target);
    let output = match rule {
        Rule::Binary(b) => (b.outputs.iter())
            .find(|o| &o.output_platform() == platform)
            .map(|o| o.span),
        _ => None,
    };
    let span = match backend {
        Some(backend) => backend.span,
        None => output.unwrap_or(rule.keyword()),
    };

    let mut d = match backend {
        Some(backend) => Diagnostic::templated("platform-violation", span)
            .with_bind("target", format!("{label}'s test suite"))
            .with_bind("platform", backend.value.proto()),
        None => Diagnostic::templated("platform-violation", span)
            .with_bind("target", label.as_str())
            .with_bind("platform", platform.name()),
    };
    let blocker = found.member;
    d = d.with_note(found.why);
    let drop = match backend {
        Some(backend) => format!("take {} out of `test.backends`", backend.value.proto()),
        None => format!("drop the {} output", platform.name()),
    };
    match found.forbidden {
        Some(word) => {
            d = d.with_fix(format!(
                "{drop}, or take {word} out of the tag's `forbids` in REPO.buri"
            ));
        }
        None if backend.is_some() => d = d.with_fix(drop),
        None => {}
    }
    if let Some(path) = session.workspace.dep_path(target, blocker) {
        if path.len() > 1 {
            let names: Vec<String> = path
                .iter()
                .map(|(t, _)| session.workspace.label(*t))
                .collect();
            d = d.with_note(format!("reached by: {}", names.join(" -> ")));
        }
    }
    for tag in session.workspace.tags(blocker) {
        let doc = session.workspace.tag_doc(&tag.value);
        if !doc.is_empty() {
            d = d.with_note(format!("\"{}\": {doc}", tag.value));
        }
    }
    diagnostics.push(d);
}

/// The outputs a `build` invocation should produce for one binary. A library
/// or a tool has none.
/// A binary's outputs, first and the rest: those it declares, or the host's
/// own JavaScript output where it declares none.
pub fn outputs_of(bin: &crate::build::buildfile::Binary) -> (Output, Vec<Output>) {
    match bin.outputs.split_first() {
        Some((first, rest)) => (first.clone(), rest.to_vec()),
        None => (Output::js(Span::NONE), Vec::new()),
    }
}

pub fn selected_outputs(session: &Session, target: TargetId, flags: &Flags) -> Vec<Output> {
    let binary = session.workspace.package(target.package).build.binary();
    let outputs: Vec<Output> = binary
        .iter()
        .filter(|_| target.kind == RuleKind::Binary)
        .flat_map(|bin| {
            let mut outputs = bin.outputs.clone();
            if outputs.is_empty() {
                // A binary with no declared output still builds for the host,
                // which is what `buri run` needs.
                outputs.push(Output::js(Span::NONE));
            }
            outputs
        })
        .collect();
    match &flags.output {
        Some(selector) => outputs
            .into_iter()
            .filter(|o| o.matches_selector(selector))
            .collect(),
        None => outputs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::buildfile::Arch;
    use crate::build::buildfile::Platform;

    /// `--check-reproducible`'s red path. A build that is genuinely
    /// irreproducible is hard to arrange in a hermetic system — which is the
    /// point of the system — so what the flag reports when two artifacts
    /// disagree is asserted on the comparison rather than on a build.
    #[test]
    fn two_artifacts_that_disagree_report_where() {
        assert_eq!(first_difference(b"same", b"same"), None);
        assert_eq!(first_difference(b"", b""), None);
        // A byte that moved.
        assert_eq!(first_difference(b"const x=1;", b"const x=2;"), Some(8));
        assert_eq!(first_difference(b"abc", b"xbc"), Some(0));
        // A length that moved: the first byte past the shorter one is where
        // the two stop agreeing, whichever side is shorter.
        assert_eq!(first_difference(b"abc", b"abcd"), Some(3));
        assert_eq!(first_difference(b"abcd", b"abc"), Some(3));
        assert_eq!(first_difference(b"", b"a"), Some(0));
    }

    /// A `.buri` filled by a toolchain whose debug backend was a different one
    /// is not reused: the backend's name is a term of the key, so the old
    /// entries are unreachable rather than stale.
    ///
    /// This is what replaces a scheme-version bump. A bump would have to be
    /// remembered on the next swap; the name is in the key on every build.
    #[test]
    fn a_codegen_key_names_the_backend_that_made_it() {
        let output = Output::for_platform(Platform::Macos, Span::NONE);
        let flags = Flags::default();
        let key = |name: &str, identity: &str| {
            codegen_key(&output, &flags, name, identity, "ir", "layout")
        };
        assert_ne!(key("stencil", "id"), key("cranelift", "id"));
        assert_ne!(key("stencil", "id"), key("llvm", "id"));
        assert_ne!(key("stencil", "id"), key("none", "id"));
        // And the identity beside it, so two toolchains with different stencil
        // libraries under one name do not share an entry either.
        assert_ne!(key("stencil", "one"), key("stencil", "two"));
    }

    /// The shared runner file is one file, so two holders of it at once would be
    /// two suites writing one executable and one of them running the other's.
    ///
    /// The claim is what stops that, and the fallback is what stops it from
    /// costing anything: a caller that cannot take the shared file gets the
    /// per-package path every suite used to have, which is correct and slower
    /// rather than refused. Both halves are asserted, and so is the release —
    /// a claim that outlived its holder would turn the fallback into the only
    /// path.
    #[test]
    fn a_unit_another_build_stored_after_this_one_looked_is_not_emitted_again() {
        let root = std::env::temp_dir().join(format!("buri-flights-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let cache = Cache::open(&root);
        let key = crate::build::cache::ActionKey::of(b"a shared unit");
        let keys = vec![("shared".to_string(), key.clone())];
        let object = |bytes: &[u8]| Emitted {
            name: "shared.o".to_string(),
            key: Some(key.clone()),
            bytes: bytes.to_vec(),
        };
        // This build looked in the cache and missed. Another then emitted the
        // unit, stored it and released its claim, before this one claimed.
        let first = codegen_units_with(&cache, &keys, vec![None], |_| Ok(vec![object(b"theirs")]));
        assert!(first.is_ok());
        let mut asked = 0;
        let second = codegen_units_with(&cache, &keys, vec![None], |_| {
            asked += 1;
            Ok(vec![object(b"mine")])
        });
        let second = second.unwrap_or_default();
        assert_eq!(asked, 0, "the unit was emitted twice");
        assert_eq!(
            second.first().map(|(e, _)| e.bytes.as_slice()),
            Some(&b"theirs"[..])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_shared_runner_is_held_by_one_suite_at_a_time() {
        let dir = std::env::temp_dir().join(format!("buri-runner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let private = |n: &str| dir.join(n).join("test");

        let first = claim_runner(&dir, private("a"));
        assert_eq!(first.path(), dir.join("test-runner"));
        // A second claim while the first is held is the concurrent case, and it
        // gets its own file rather than the shared one.
        let second = claim_runner(&dir, private("b"));
        assert_eq!(second.path(), private("b"));
        // And a third, so that "the loser falls back" is not "the loser takes
        // the loser's file".
        let third = claim_runner(&dir, private("c"));
        assert_eq!(third.path(), private("c"));

        drop(second);
        drop(third);
        // Released only by the holder: dropping the two that fell back releases
        // nothing, because they took nothing.
        assert_eq!(claim_runner(&dir, private("d")).path(), private("d"));

        drop(first);
        let after = claim_runner(&dir, private("e"));
        assert_eq!(after.path(), dir.join("test-runner"));
        drop(after);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A kept binary holds the shared file against links until a claim on it
    /// is released unkept.
    #[test]
    fn a_kept_runner_is_left_to_the_run_that_starts_it_again() {
        let dir = std::env::temp_dir().join(format!("buri-runner-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let failing = claim_runner(&dir, dir.join("a/test"));
        failing.keep();
        drop(failing);
        assert_eq!(
            claim_runner(&dir, dir.join("b/test")).path(),
            dir.join("b/test")
        );
        drop(claim_runner_after(&dir, PathBuf::new(), CLAIM_STALE));
        assert_eq!(
            claim_runner(&dir, dir.join("b/test")).path(),
            dir.join("test-runner")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A claim left behind by a process that is not running any more is stolen
    /// rather than waited for, on `cache::Lock`'s argument: one `^C` must not
    /// slow a repository down for good.
    ///
    /// Stated as "how old is old enough" rather than by backdating a file,
    /// because the rule is the comparison and the comparison is what a wrong
    /// bound would get wrong. A bound of zero makes every claim abandoned, which
    /// is the same question asked with a clock this test controls.
    #[test]
    fn an_abandoned_claim_is_taken_back() {
        let dir = std::env::temp_dir().join(format!("buri-runner-stale-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let held = claim_runner(&dir, dir.join("own/test"));
        assert_eq!(held.path(), dir.join("test-runner"));
        // Fresh, so it is somebody's, and this suite gets its own file.
        assert_eq!(
            claim_runner(&dir, dir.join("other/test")).path(),
            dir.join("other/test")
        );
        // Old enough, so it is nobody's and it is taken back.
        let taken = claim_runner_after(&dir, dir.join("other/test"), std::time::Duration::ZERO);
        assert_eq!(taken.path(), dir.join("test-runner"));
        drop(held);
        drop(taken);
        let _ = std::fs::remove_dir_all(&dir);
    }
    // -- what a native refusal says -----------------------------------------
    //
    // buri-lang/buri#25 and buri-lang/buri#26 were one sentence serving three
    // causes: "the {platform} backend is not implemented", with a fix reading
    // "this toolchain emits JavaScript; build with `--output=js`". It was false
    // on the two that reach it most — a cross output on a host whose own native
    // build had just succeeded, and `--release` on a toolchain whose debug
    // build of the same output works. These rows are per cause, because the
    // point of the change is that the causes are told apart.

    /// A target this toolchain refuses on this host, whatever the host.
    ///
    /// **Not a Linux target**, which now links from every host. The refused
    /// direction is macOS: a Linux host cannot build a macOS artifact at all,
    /// and a macOS host has no cross-arch macOS runtime — so a macOS target of
    /// the non-host architecture is refused on every machine the suite runs on.
    fn cross_target() -> Target {
        let arch = match link::host_arch() {
            Some(Arch::X86_64) => Arch::Arm64,
            _ => Arch::X86_64,
        };
        Target {
            platform: Platform::Macos,
            arch: Some(arch),
        }
    }

    /// A cross output is refused by the **host**, and the sentence says so —
    /// on every profile, and without claiming anything about backends or about
    /// JavaScript (buri-lang/buri#25).
    #[test]
    fn a_cross_output_is_refused_by_the_host_and_not_by_a_backend() {
        let target = cross_target();
        let arch = target.arch.expect("the cross target names an architecture");
        for profile in [Profile::Debug, Profile::Release] {
            let gap = native_gap(target, profile)
                .unwrap_or_else(|| panic!("{target:?} was not refused in {profile:?}"));
            assert_eq!(
                gap.output,
                format!("{}-{}", target.platform.machine(), arch.slug())
            );
            assert!(gap.reason.contains("only a macOS host"), "{}", gap.reason);
            assert!(
                gap.fix.contains(&format!("on a {} host", gap.output)),
                "the fix does not name the machine that could build it: {}",
                gap.fix
            );
            assert!(
                !gap.reason.contains("backend"),
                "a host gap blamed a backend: {}",
                gap.reason
            );
        }
    }

    /// The capability lift: a Linux target is *ready* from any host with the
    /// native backend and archive compiled in, where it used to be refused as a
    /// cross output. The runtime and sysroot are cross-built at link time, so
    /// readiness is not a claim that the cross build has happened — only that
    /// nothing structural forbids it.
    #[test]
    fn a_linux_output_is_ready_from_any_host() {
        // The same precondition the host's own output has: a native backend
        // and a runtime archive, which every default build carries.
        if !runtime_native::AVAILABLE
            || backend::select(
                Target {
                    platform: Platform::Linux,
                    arch: Some(Arch::X86_64),
                },
                Profile::Debug,
            )
            .is_err()
        {
            panic!("this toolchain has no native backend or no runtime archive");
        }
        for arch in [Arch::X86_64, Arch::Arm64] {
            let target = Target {
                platform: Platform::Linux,
                arch: Some(arch),
            };
            assert!(
                native_gap(target, Profile::Debug).is_none(),
                "a Linux output should be ready from this host: {target:?}"
            );
        }
    }

    /// The sentence a *recorded* diagnostic holds names no triple and no host,
    /// because both carry the runner's own architecture and a golden that held
    /// one would pin the machine rather than the product.
    ///
    /// `tests/harness/case.rs` says the same thing from the other side, in the
    /// paragraph explaining why there is no `HOST_ARCH` placeholder. This is
    /// the assertion that keeps a future edit from putting one back.
    #[test]
    fn a_recorded_refusal_names_no_triple_and_no_host() {
        for target in [
            cross_target(),
            Target {
                platform: Platform::Macos,
                arch: None,
            },
        ] {
            for profile in [Profile::Debug, Profile::Release] {
                let Some(gap) = native_gap(target, profile) else {
                    continue;
                };
                for text in [&gap.output, &gap.reason, &gap.fix] {
                    for spelling in ["aarch64", "unknown-linux", "apple-darwin", "-musl"] {
                        assert!(
                            !text.contains(spelling),
                            "a refusal names `{spelling}`, which moves from runner to \
                             runner: {text}"
                        );
                    }
                }
            }
        }
    }

    /// The refusal every site prints is the templated one, so the three sites
    /// cannot word the same gap three ways.
    #[test]
    fn the_refusal_is_one_page_with_the_gap_bound_into_it() {
        let gap = native_gap(cross_target(), Profile::Debug).expect("a cross target is refused");
        let d = no_native_artifact(&gap, Span::NONE);
        assert_eq!(d.code.as_deref(), Some("native-artifact-unavailable"));
        assert!(d.message.contains(&gap.output), "{}", d.message);
        assert_eq!(
            d.notes.first().map(String::as_str),
            Some(gap.reason.as_str())
        );
        assert_eq!(d.fix.as_deref(), Some(gap.fix.as_str()));
    }

    /// The `bool` and the sentence are one answer, at every target and both
    /// profiles: a `native_ready` that disagreed with `native_gap` would let a
    /// build start and then refuse it, or refuse one that would have worked.
    #[test]
    fn readiness_is_the_absence_of_a_gap() {
        for platform in [Platform::Macos, Platform::Linux] {
            for arch in [Arch::Arm64, Arch::X86_64] {
                for profile in [Profile::Debug, Profile::Release] {
                    let target = Target {
                        platform,
                        arch: Some(arch),
                    };
                    assert_eq!(
                        native_ready(target, profile),
                        native_gap(target, profile).is_none(),
                        "{platform:?}/{arch:?}/{profile:?}"
                    );
                }
            }
        }
    }

    /// Every JavaScript platform writes an `.mjs`. The catch-all this replaced
    /// would have given a WEB artifact no extension at all.
    #[test]
    fn every_javascript_platform_is_emitted_by_the_js_backend() {
        for platform in Platform::ALL {
            let chosen = backend::select(
                Target {
                    platform,
                    arch: None,
                },
                Profile::Debug,
            );
            assert_eq!(
                chosen.is_ok() && chosen.map(|b| b.name() == "js").unwrap_or(false),
                platform.is_javascript(),
                "`{}` and the js backend disagree about each other",
                platform.slug()
            );
        }
    }
}
