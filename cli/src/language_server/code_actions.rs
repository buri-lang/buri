//! The fixes for the findings the client is asking about, in two halves.
//!
//! Two sources, and they are the same two `buri lint --fix` has: a finding that
//! carries byte edits becomes a text edit, and one about a build file is handed
//! to `buri gen`, which writes the whole file. Nothing here invents an answer —
//! a `circular-dependency` has no action, because which edge to cut is a decision.
//!
//! **Why there are two halves.** The list arrives on every cursor move onto a
//! squiggle, and an edit is bytes to send that the reader may never accept. So
//! the list is titles and the association with the squiggle, and the edit is
//! sent once, for the one action a reader accepted. That is what
//! `resolveProvider: true` claims.
//!
//! The second source is expensive in a way the first is not: `buri gen` opens
//! a writable session of its own and re-analyses the package to derive its
//! dependencies. The list still needs its answer, because a build file gen
//! would leave as it is has no fix to offer, so the answer is kept per package
//! and state of the repository ([`State::build_file_edit`]).
//!
//! A client that cannot resolve gets the edit in the list, as before. The claim
//! is read from its own `initialize`: a server that deferred an edit to a
//! request the client will never send would be offering a fix that does
//! nothing.

use super::convert::{self, Position};
use super::state::State;
use crate::build::regenerate;
use crate::build::session::Session;
use crate::json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The one `CodeActionKind` this server produces, advertised in
/// `codeActionKinds` so a client knows in advance that it is all there is.
pub const QUICKFIX: &str = "quickfix";

/// One offered fix, before it is written as protocol.
struct Action {
    title: String,
    /// The lint the fix is for, which is what associates it with a squiggle.
    code: String,
    /// `None` when the edit was left for `codeAction/resolve`.
    edit: Option<Value>,
}

/// `textDocument/codeAction`.
///
/// **The range is the primary parameter**, which is the protocol's own sentence
/// about it: `context.diagnostics` is a client's echo of what it happens to be
/// showing, and a client whose findings came from `textDocument/diagnostic`, or
/// that invokes actions from a palette rather than from a lightbulb, echoes
/// nothing. So an empty context is answered from the server's own findings that
/// intersect the range instead of with an empty list.
pub fn list(state: &mut State, params: &Value) -> Value {
    let Some(path) = super::uri_param(params) else {
        return Value::Array(Vec::new());
    };
    if !kinds_wanted(params) {
        return Value::Array(Vec::new());
    }
    let mut asked: Vec<Value> = params
        .at("context.diagnostics")
        .and_then(|d| d.as_array())
        .map(<[Value]>::to_vec)
        .unwrap_or_default();
    if asked.is_empty() {
        asked = in_range(state, &path, params);
    }
    let wanted: Vec<String> = asked
        .iter()
        .filter_map(|d| d.get("code").and_then(|c| c.as_str()).map(String::from))
        .collect();
    if wanted.is_empty() {
        return Value::Array(Vec::new());
    }
    let with_edits = !state.code_action_resolve;
    let uri = convert::uri_of(&path);
    Value::Array(
        found(state, &path, &wanted, with_edits)
            .iter()
            .map(|action| rendered(action, &uri, &asked))
            .collect(),
    )
}

/// Whether `context.only` leaves anything this server offers.
///
/// Every action here is a `quickfix`, which is what `codeActionKinds`
/// advertises, so a client that asked for some other family is told so with an
/// empty list rather than handed fixes it will filter out anyway.
fn kinds_wanted(params: &Value) -> bool {
    let Some(only) = params.at("context.only").and_then(|o| o.as_array()) else {
        return true;
    };
    only.iter()
        .any(|kind| matches!(kind.as_str(), Some("" | QUICKFIX)))
}

/// The findings this server itself has in `path` that the request's range
/// touches, as diagnostics.
///
/// A zero-width range — the cursor, which is what a palette invocation sends —
/// counts as touching the finding it sits in.
fn in_range(state: &mut State, path: &Path, params: &Value) -> Vec<Value> {
    let Some(text) = state.text_of(path) else {
        return Vec::new();
    };
    let Some(range) = params.get("range") else {
        return Vec::new();
    };
    let Some(start) = range.get("start").and_then(Position::from_json) else {
        return Vec::new();
    };
    let Some(end) = range.get("end").and_then(Position::from_json) else {
        return Vec::new();
    };
    let (from, to) = (
        convert::offset_of(&text, start),
        convert::offset_of(&text, end),
    );
    let uri = convert::uri_of(path);
    let Some(linted) = state.lint(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in &linted.diagnostics.items {
        if d.span.start > to || d.span.end < from {
            continue;
        }
        let file = linted.analyzed.session.map.get(d.span.file);
        if file.abs_path != path {
            continue;
        }
        out.push(convert::diagnostic(&convert::Lines::of(file), d, &uri));
    }
    out
}

/// `codeAction/resolve`. The action comes back as it went out and is computed
/// again from the `data` it carries — the same round trip an inlay hint and a
/// code lens make, and for the same reason: a server that remembered every
/// action it had offered would hold a table nothing removes an entry from.
pub fn resolve(state: &mut State, action: &Value) -> Value {
    let mut resolved = action.clone();
    let edit = (|| {
        let path = action
            .at("data.uri")
            .and_then(|u| u.as_str())
            .and_then(convert::path_of)?;
        let code = action.at("data.code")?.as_str()?.to_string();
        let title = action.at("data.title")?.as_str()?;
        // Two findings of one lint are two actions with two titles, so the
        // title is what tells them apart.
        found(state, &path, &[code], true)
            .into_iter()
            .find(|candidate| candidate.title == title)?
            .edit
    })();
    // An action with nothing to resolve is still a legal answer to this
    // request, and it is the action itself.
    let (Some(edit), Value::Object(fields)) = (edit, &mut resolved) else {
        return resolved;
    };
    fields.insert("edit".to_string(), edit);
    resolved
}

/// A finding's edits as bytes: file, start, end and the replacement.
type Edits = Vec<(u32, u32, u32, String)>;

/// The protocol's shape for one action.
///
/// `diagnostics` is what associates the fix with the squiggle it is under —
/// this used to be a `diagnosticCode` string, which is not a field the protocol
/// has and which no client could read.
fn rendered(action: &Action, uri: &str, asked: &[Value]) -> Value {
    let mut fields = vec![
        ("title", Value::str(action.title.clone())),
        // "quickfix" — the kind a client offers without being asked twice.
        ("kind", Value::str(QUICKFIX)),
        (
            "diagnostics",
            Value::Array(
                asked
                    .iter()
                    .filter(|d| {
                        d.get("code").and_then(|c| c.as_str()) == Some(action.code.as_str())
                    })
                    .cloned()
                    .collect(),
            ),
        ),
    ];
    match &action.edit {
        Some(edit) => fields.push(("edit", edit.clone())),
        None => fields.push((
            "data",
            Value::object(vec![
                ("uri", Value::str(uri)),
                ("code", Value::str(action.code.clone())),
                ("title", Value::str(action.title.clone())),
            ]),
        )),
    }
    Value::object(fields)
}

/// Every fix the lint pass offers for the codes asked about.
///
/// `with_edits` is the whole difference between the two halves: without it an
/// action carries its title and not its edit.
fn found(state: &mut State, path: &Path, wanted: &[String], with_edits: bool) -> Vec<Action> {
    let Some(linted) = state.lint(path) else {
        return Vec::new();
    };
    let session = &linted.analyzed.session;
    let mut out: Vec<Action> = Vec::new();
    let mut regenerated: BTreeSet<String> = BTreeSet::new();
    // Two findings answered by one rewrite are one action, not two identical
    // entries in the menu. `unused-context-bound` is where that happens: a
    // bound list is one piece of text with shared separators, so every finding
    // about one type parameter carries the same edit. Keyed on the bytes
    // rather than on the title, because two findings of most lints share a
    // title and differ in what they would write.
    let mut offered: Vec<(Edits, usize)> = Vec::new();

    for d in &linted.diagnostics.items {
        // A finding with no code is one nobody asked about.
        let Some(code) = wanted.iter().find(|w| d.code.as_ref() == Some(*w)) else {
            continue;
        };
        let code = code.as_str();

        // A finding that already knows its bytes.
        if !d.edits.is_empty() {
            // In *this* file. The analysis behind `lint` is the whole closure,
            // so a second file with a finding of the same code would otherwise
            // be offered here — an action titled for one file carrying an edit
            // to another, under a cursor in neither. The code alone was enough
            // to tell two actions apart only while no closure had two.
            if session.map.get(d.span.file).abs_path != path {
                continue;
            }
            let bytes: Vec<(u32, u32, u32, String)> = d
                .edits
                .iter()
                .map(|e| (e.at.file.0, e.at.start, e.at.end, e.replacement.clone()))
                .collect();
            if let Some((_, at)) = offered.iter().find(|(b, _)| *b == bytes) {
                // One rewrite answering two findings removes both. Only
                // `unused-context-bound` findings share one: `buri lint` hands
                // the rewrite of a bound list to every finding about that list.
                out.iter_mut()
                    .skip(*at)
                    .take(1)
                    .for_each(|action| action.title = "remove the unused bounds".to_string());
                continue;
            }
            offered.push((bytes, out.len()));
            out.push(Action {
                title: d.fix.as_deref().unwrap_or(code).to_string(),
                code: code.to_string(),
                edit: with_edits.then(|| byte_edits(session, d)),
            });
            continue;
        }

        // A finding whose answer is a build file `buri gen` already writes.
        if !matches!(
            code,
            "missing-dependency" | "unused-source" | "duplicate-source"
        ) {
            continue;
        }
        // These findings are about the linted target's own package: its build
        // file, or an import in one of its modules, generated ones included.
        let package = linted.target.package;
        // `buri gen` leaves a tool's build file as written, so a title
        // offered here would resolve to no edit.
        if session.workspace.package(package).has_tool() {
            continue;
        }
        let where_it_is = session.workspace.file_in(package, "BUILD.buri");
        if !regenerated.insert(where_it_is.clone()) {
            continue;
        }
        // A title whose resolve would come back without an edit is a fix that
        // does nothing — a file gen cannot place, or one already as gen writes
        // it — so both halves ask for the edit. It is kept per state of the
        // repository, which is what keeps listing cheap: a cursor that moves
        // across squiggles in one state runs `buri gen` once, and the resolve
        // that follows reads the same answer.
        let regenerated = regenerated_build_file(state, path, package);
        let (Some(title), Some(edit)) = (
            regenerated
                .as_ref()
                .and_then(|r| r.get("title"))
                .and_then(|t| t.as_str()),
            regenerated.as_ref().and_then(|r| r.get("edit")),
        ) else {
            continue;
        };
        out.push(Action {
            title: title.to_string(),
            code: code.to_string(),
            edit: with_edits.then(|| edit.clone()),
        });
    }
    out
}

/// A finding's own bytes, as a `WorkspaceEdit`.
///
/// Every file these name has a path: the lint rules that edit step around
/// generated modules, and the finding they edit for is in the file asked
/// about.
fn byte_edits(session: &Session, d: &crate::diagnostics::Diagnostic) -> Value {
    let mut by_file: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for e in &d.edits {
        let f = session.map.get(e.at.file);
        let range = Value::object(vec![
            ("start", convert::position_of(&f.text, e.at.start).to_json()),
            ("end", convert::position_of(&f.text, e.at.end).to_json()),
        ]);
        by_file
            .entry(convert::uri_of(&f.abs_path))
            .or_default()
            .push(Value::object(vec![
                ("range", range),
                ("newText", Value::str(&e.replacement)),
            ]));
    }
    changes(by_file)
}

/// The whole `BUILD.buri` `buri gen` would write for a package, as an `edit`
/// and the `title` saying what it changes, or `None` when gen would leave it
/// as it is.
///
/// `buri gen` re-analyses the package to derive its dependencies and writes
/// through the session it is handed, so it gets one of its own: the lint
/// session is shared with everything else holding that answer.
fn regenerated_build_file(
    state: &mut State,
    path: &Path,
    package: crate::build::workspace::PackageId,
) -> Option<Value> {
    let root = state.root_of(path)?;
    state.build_file_edit(&root, package, |state| {
        let mut writable = state.overlaid_session(&root)?;
        let update = regenerate::regenerate(&mut writable, package).ok()??;
        let build = writable.workspace.package(package).build_path.clone();
        let id = writable.map.find(&writable.workspace.rel_of(&build))?;
        let text = writable.map.get(id).text.clone();
        let mut by_file = BTreeMap::new();
        by_file.insert(
            convert::uri_of(&build),
            vec![Value::object(vec![
                ("range", super::whole(&text)),
                ("newText", Value::str(&update.text)),
            ])],
        );
        Some(Value::object(vec![
            ("title", Value::str(effect(&update.summary))),
            ("edit", changes(by_file)),
        ]))
    })
}

/// What a regenerated build file changes, from `buri gen`'s summary lines:
/// `+ dependencies: //lib/money` is "add //lib/money to dependencies".
fn effect(summary: &[String]) -> String {
    let said: Vec<String> = summary
        .iter()
        .filter_map(|line| {
            let (sign, rest) = line.split_at_checked(2)?;
            let (label, names) = rest.split_once(": ")?;
            match sign {
                "+ " => Some(format!("add {names} to {label}")),
                "- " => Some(format!("remove {names} from {label}")),
                _ => None,
            }
        })
        .collect();
    if said.is_empty() {
        "write BUILD.buri as `buri gen` would".to_string()
    } else {
        said.join(", and ")
    }
}

fn changes(by_file: BTreeMap<String, Vec<Value>>) -> Value {
    Value::object(vec![(
        "changes",
        Value::Object(
            by_file
                .into_iter()
                .map(|(k, v)| (k, Value::Array(v)))
                .collect(),
        ),
    )])
}
