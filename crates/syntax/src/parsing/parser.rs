//! The parser.
//!
//! Recursive descent over the LR(1) grammar in `grammar.ebnf`. No production
//! consults name resolution or types, so this is one pass with no feedback and
//! files parse independently (guides/compile-speed.md).
//!
//! The three places the grammar earns its unambiguity, and where that shows up
//! here:
//!
//! * `unary` handles block-like expressions separately from postfix chains, so
//!   `match (x) { ... }.field` does not parse.
//! * A `{` following a postfix expression is always a struct literal. A bare
//!   `{` is a block unless the two tokens after it cannot open one — `..`,
//!   `name :` or `name ,` — in which case it is an anonymous struct literal,
//!   whose type comes from what the expression is checked against. `{ }` and
//!   `{ name }` are the only strings both readings accept, and both stay
//!   blocks, so the choice is two tokens of lookahead and the grammar stays
//!   LR(1).
//! * `pattern_primary` decides binding-versus-variant on the token *after* an
//!   identifier, never on what the identifier means.

use crate::diagnostics::{Diagnostic, FileId, SourceText, Span};
use crate::parsing::flat::{
    ArmData, BlockData, BlockId, CtxBindData, CtxBodyData, CtxBodyId, Docs, ExprId, FieldPatData,
    InitData, Kind, LambdaParamData, List, Location, PartData, PatId, PatPayloadData, PatternKind,
    StmtData, StmtKind, Tree, TypeId, TypeKind, TypeList, NONE,
};
use crate::parsing::lexer::{lex, Keyword, Punctuation, TokenKind, Tokens, Trivia};
use crate::parsing::lexical::Lexical;
use crate::parsing::tree::*;

pub struct Parsed {
    pub module: Module,
    pub errors: Vec<Diagnostic>,
}

/// Every file parsed so far in this process, by the [`FileId`] it was read as.
///
/// One command analyses one *target* at a time, and every target pulls in the
/// standard library and its own transitive imports — so a repository with a
/// hundred targets used to lex and parse `core/list` a hundred times, and
/// `buri lint //...` spent more than a quarter of its life re-reading files it
/// had already read. Parsing is a function of the text and nothing else, so
/// the second answer is the first one.
///
/// This is keyed on `FileId` rather than on a path or a hash of the contents
/// because [`SourceMap`](crate::diagnostics::SourceMap) already decides when a
/// file's text is re-read: it caches text under the same assumption, that
/// within one process a file is read once. Deriving the parse cache from the
/// same identity means the two cannot disagree about which revision of a file
/// is in play. A `SourceMap` that learns to reload a file has to hand out a
/// new `FileId` for the new text, and this follows for free.
///
/// The syntax tree is shared rather than copied — nothing mutates a tree after
/// parsing — and the diagnostics travel with it, because a cache that dropped
/// them would make a file's syntax errors appear only for whichever target
/// happened to reach it first.
///
/// Cheap to clone — every entry is a pair of pointers — which is what lets a
/// command hand one analysis its own copy and keep the parses afterwards
/// (`build::sources`).
#[derive(Default, Clone)]
pub struct Cache {
    entries: crate::hash::Map<FileId, (std::sync::Arc<Module>, std::sync::Arc<Vec<Diagnostic>>)>,
    /// Whether a parse keeps [`Module::lexical`]: set where the files read
    /// will be linted, so a build that lints nothing pays nothing for it.
    pub lexical: bool,
}

impl Cache {
    pub fn new() -> Cache {
        Cache::default()
    }

    /// The parse of `file`, computed once. `allow_bodyless` is a property of
    /// the file's role, which does not change between calls for one file.
    pub fn parse(
        &mut self,
        text: &SourceText,
        file: FileId,
        allow_bodyless: bool,
    ) -> (std::sync::Arc<Module>, std::sync::Arc<Vec<Diagnostic>>) {
        if let Some(hit) = self.entries.get(&file) {
            return hit.clone();
        }
        let (parsed, kept) = parse_inner(
            text,
            text.clone(),
            file,
            allow_bodyless,
            Pass::First,
            self.lexical,
        );
        // A bodyless file is mostly the standard library's, which no build
        // keys by its comments.
        let parsed = if allow_bodyless {
            parsed
        } else {
            keeping_trivia((parsed, kept))
        };
        let entry = (
            std::sync::Arc::new(parsed.module),
            std::sync::Arc::new(parsed.errors),
        );
        self.entries.insert(file, entry.clone());
        entry
    }

    /// The parse of `file`, given one made elsewhere. `file` is new to the
    /// source map, so nothing is kept for it yet.
    pub fn adopt(
        &mut self,
        file: FileId,
        parsed: Parsed,
    ) -> (std::sync::Arc<Module>, std::sync::Arc<Vec<Diagnostic>>) {
        let entry = (
            std::sync::Arc::new(parsed.module),
            std::sync::Arc::new(parsed.errors),
        );
        self.entries.insert(file, entry.clone());
        entry
    }

    /// Drops the parse of one file, because its text has been replaced.
    ///
    /// The pair with [`SourceMap::replace`](crate::diagnostics::SourceMap::replace):
    /// an id that stands for a file rather than for a revision of one needs
    /// somewhere to say that the revision moved.
    pub fn forget(&mut self, file: FileId) {
        self.entries.remove(&file);
    }
}

/// Parse one source file.
pub fn parse(text: &str, file: FileId) -> Parsed {
    parse_with(text, file, false)
}

/// Parse an embedded standard library module, where a `fn` may be declared
/// without a body: the operations the backend supplies are declared for their
/// signatures and implemented in the runtime (see `compiler::standard_library`).
pub fn parse_stdlib(text: &str, file: FileId) -> Parsed {
    parse_with(text, file, true)
}

/// What the lexer said about a file beyond its tree: the tokens, and what was
/// written above each one. The formatter reads both, and a second lex of the
/// same text would only say them again.
///
/// A trivia run's doc lines index the tree's doc list, which begins with the
/// lexer's: read them through [`Tree::doc_lines`](crate::parsing::flat::Tree::doc_lines).
pub struct Kept<'a> {
    pub tokens: Tokens<'a>,
    pub trivia: Vec<(u32, Trivia)>,
    pub module_docs: Vec<(Location, Span)>,
    /// What each closed delimiter opened, by its offset: only on a
    /// [`Pass::Recording`] read.
    constructs: Vec<(u32, String)>,
}

/// Which read of a file this is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    /// The read whose errors are reported: a broken file is read again to
    /// find out what the mistake was.
    First,
    /// A read of a repaired copy, for its errors.
    Again,
    /// The same, also noting what each delimiter it closes opened.
    Recording,
    /// A read of a file some doc line of which no declaration took, noting
    /// which tokens' doc lines were taken.
    Documenting,
}

/// [`parse`] or [`parse_stdlib`], keeping what the lexer said. The errors are
/// the ones the tree was recovered with, which is what the formatter places
/// its broken regions by, so a broken file is not read again here.
pub fn parse_kept(text: &str, file: FileId, allow_bodyless: bool) -> (Parsed, Kept<'_>) {
    parse_inner(
        text,
        SourceText::from(text.to_owned()),
        file,
        allow_bodyless,
        Pass::Again,
        false,
    )
}

/// [`parse`] of text held elsewhere, which the tree shares rather than copies,
/// keeping [`Module::lexical`] where `lexical` says to, as [`Cache::lexical`].
pub fn parse_shared(text: &SourceText, file: FileId, lexical: bool) -> Parsed {
    keeping_trivia(parse_inner(
        text,
        text.clone(),
        file,
        false,
        Pass::First,
        lexical,
    ))
}

/// [`parse_stdlib`] of text held elsewhere, which the tree shares rather than
/// copies.
pub fn parse_stdlib_shared(text: &SourceText, file: FileId, lexical: bool) -> Parsed {
    parse_inner(text, text.clone(), file, true, Pass::First, lexical).0
}

/// A parse with [`Module::trivia`] kept when it found no error, for a build
/// to key its artifacts by.
fn keeping_trivia((mut parsed, kept): (Parsed, Kept<'_>)) -> Parsed {
    if parsed.errors.is_empty() {
        parsed.module.trivia = Some(kept.trivia);
    }
    parsed
}

fn parse_with(text: &str, file: FileId, allow_bodyless: bool) -> Parsed {
    parse_inner(
        text,
        SourceText::from(text.to_owned()),
        file,
        allow_bodyless,
        Pass::First,
        false,
    )
    .0
}

/// `shared` holds `text`, for the tree.
fn parse_inner(
    text: &str,
    shared: SourceText,
    file: FileId,
    allow_bodyless: bool,
    pass: Pass,
    lexical: bool,
) -> (Parsed, Kept<'_>) {
    let mut lexed = lex(text, file);
    if buri_diagnostics::profile::enabled() {
        buri_diagnostics::profile::lexed(text, lexed.code_lines);
    }
    // The linter's work, done while the tokens are in hand: it is counted
    // with the linter's, not with the parse's.
    let lexical = lexical.then(|| {
        let _linting = buri_diagnostics::profile::enter(buri_diagnostics::profile::Phase::Other);
        Box::new(Lexical::of(&lexed))
    });
    let first_item = lexed.tokens.span(0).start;
    let doc_lines = lexed.docs.len();
    let mut p = Parser {
        src: text,
        tree: {
            let mut tree = Tree::new(file, shared, lexed.tokens.len());
            tree.adopt_docs(lexed.docs);
            tree.adopt_literals(lexed.tokens.take_literals());
            tree
        },
        scratch: Scratch::sized(),
        last: lexed.tokens.len().saturating_sub(1),
        cur: lexed.tokens.kind(0),
        here: lexed.tokens.loc(0),
        file,
        tokens: lexed.tokens,
        trivia: lexed.trivia,
        trivia_seen: 0,
        documented: (pass == Pass::Documenting).then(Vec::new),
        handed: 0,
        pos: 0,
        reported: lexed
            .errors
            .iter()
            .map(|e| (e.span.start, e.span.end))
            .collect(),
        errors: lexed.errors,
        discarded: Diagnostic::error(Span::NONE, String::new()),
        sealed: None,
        allow_bodyless,
        depth: 0,
        trial: 0,
        early: None,
        chain: 0,
        arm_body: 0,
        closed: Closed::Read,
        constructs: (pass == Pass::Recording).then(Vec::new),
        renamed: Vec::new(),
        unclosed_braces: std::cell::OnceCell::new(),
        guessed_at: None,
    };
    let mut module = p.module();
    if p.handed < doc_lines {
        module.stranded_docs = match p.documented.take() {
            Some(documented) => p.stranded_docs(text, &module.tree, documented),
            None => stranded(text, file, allow_bodyless),
        };
    }
    // `//!` documents the module, so it belongs above everything. One that
    // appears later is almost always a mistyped `///`, and silently attaching
    // it to the module would publish a comment somebody wrote about a
    // declaration.
    let kept = lexed
        .module_docs
        .iter()
        .take_while(|(_, span)| span.start <= first_item)
        .count();
    let (kept, late) = lexed.module_docs.split_at(kept);
    let lines: Vec<Location> = kept.iter().map(|(at, _)| *at).collect();
    module.docs = module.tree.push_docs(&lines);
    for (_, span) in late {
        p.errors
            .push(Diagnostic::templated("module-doc-not-first", *span));
    }
    let errors = if p.errors.is_empty() {
        p.errors
    } else {
        repair(
            text,
            &p.tokens,
            p.errors,
            file,
            allow_bodyless,
            pass,
            &mut module,
        )
    };
    // After the repair, which can hand the module a tree read from other text.
    module.lexical = lexical;
    let kept = Kept {
        tokens: p.tokens,
        trivia: p.trivia,
        module_docs: lexed.module_docs,
        constructs: p.constructs.unwrap_or_default(),
    };
    (Parsed { module, errors }, kept)
}

/// The `///` of each doc line of `text` no declaration took, from a read that
/// notes which ones were: out of line, so a file whose every doc line
/// documents something costs no more than a count.
#[cold]
#[inline(never)]
fn stranded(text: &str, file: FileId, allow_bodyless: bool) -> Vec<Span> {
    let shared = SourceText::from(text.to_owned());
    parse_inner(text, shared, file, allow_bodyless, Pass::Documenting, false)
        .0
        .module
        .stranded_docs
}

/// The errors of a file that didn't read, each marked a syntax error. On the
/// [`Pass::First`] read they are narrowed to the one mistake a repair finds,
/// and when the repair kept every offset `module` becomes the repaired copy's
/// tree: what the rest of the toolchain checks is then the program with the
/// one mistake undone, so nothing downstream reports a cascade of it.
///
/// Out of line and cold, so the read of a file that does read stays as small
/// as it was before there was a repair.
#[cold]
#[inline(never)]
fn repair(
    text: &str,
    tokens: &Tokens<'_>,
    errors: Vec<Diagnostic>,
    file: FileId,
    allow_bodyless: bool,
    pass: Pass,
    module: &mut Module,
) -> Vec<Diagnostic> {
    let (mut errors, repaired, closer) = if pass != Pass::First {
        (errors, None, None)
    } else {
        match missing_closer(text, tokens, &errors, file, allow_bodyless) {
            Some((found, kept)) => {
                let (repaired, closer) = kept.unzip();
                (found, repaired, closer)
            }
            None => {
                let (found, repaired) =
                    match early_semicolon(text, tokens, &errors, file, allow_bodyless) {
                        Some(found) => found,
                        None => deleted_strays(text, tokens, errors, file, allow_bodyless),
                    };
                (found, repaired, None)
            }
        }
    };
    for e in &mut errors {
        e.mark_syntax();
    }
    if let Some(repaired) = repaired.filter(|r| r.len() == text.len()) {
        let shared = SourceText::from(repaired.clone());
        *module = parse_inner(&repaired, shared, file, allow_bodyless, Pass::Again, false)
            .0
            .module;
        if let Some(closer) = closer {
            mark_cut_short(module, closer);
        }
    }
    errors
}

/// A `;` missing where the next line reads as a continuation.
///
/// `let value = parsed?` followed by a line starting `.Ok(…)` reads as one
/// method chain, so the parser asks for the `;` a line too late, and the
/// checker then reports the chain. A line that starts with `.`, `-`, `(` or
/// `[` could start a statement of its own, so the `;` is tried at the end of
/// the line before each such line in the statement, nearest first, in a copy
/// read again. If that leaves no error near it, the `;` is reported there,
/// and the copy is what the rest of the toolchain checks.
fn early_semicolon(
    text: &str,
    tokens: &Tokens<'_>,
    errors: &[Diagnostic],
    file: FileId,
    allow_bodyless: bool,
) -> Option<(Vec<Diagnostic>, Option<String>)> {
    let first = errors.iter().min_by_key(|e| e.span.start)?;
    if first.code.as_deref() != Some("missing-semicolon") {
        return None;
    }
    let at = first.span.start;
    // The token right after the `;` the parser asked for.
    let next = (0..tokens.len()).find(|&t| tokens.span(t).start >= at)?;
    let clear_to = tokens.span(next).end;
    let mut depth = 0usize;
    let mut t = next.checked_sub(1)?;
    while t > 0 {
        match tokens.kind(t) {
            TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                depth = depth.saturating_add(1);
            }
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                if depth == 0 {
                    break;
                }
                depth = depth.saturating_sub(1);
            }
            TokenKind::Semi if depth == 0 => break,
            _ => {}
        }
        let continues = matches!(
            tokens.kind(t),
            TokenKind::Dot | TokenKind::Minus | TokenKind::LParen | TokenKind::LBracket
        );
        let prev = t.checked_sub(1)?;
        let (before, here) = (tokens.span(prev).end, tokens.span(t).start);
        let gap = text.get(before as usize..here as usize).unwrap_or("");
        if depth == 0 && continues && gap.contains('\n') {
            // The copy's `;` takes the place of the space or line break right
            // before the line, so every later offset stays where it was; a
            // break that ends a comment leaves the `;` in it, and errors.
            let head = text.get(..here.checked_sub(1)? as usize)?;
            let tail = text.get(here as usize..)?;
            let trial = format!("{head};{tail}");
            let shared = SourceText::from(trial.clone());
            let again = parse_inner(&trial, shared, file, allow_bodyless, Pass::Again, false)
                .0
                .errors;
            let near = again.iter().any(|e| e.span.start <= clear_to);
            if !near {
                let point = Span::point(file, before as usize);
                let mut d = first.clone();
                d.span = point;
                d.edits.clear();
                d.bind("written", "`;`").edit(point, ";");
                let i = again.partition_point(|e| e.span.start < before);
                let mut found = again;
                found.insert(i, d);
                return Some((found, Some(trial)));
            }
        }
        t = prev;
    }
    None
}

/// Marks the struct, enum, trait or impl that holds the closer [`repair`]
/// wrote at `closer`, its own or one inside it, as cut short: its members are
/// a guess, so nothing is reported about the names it lacks.
#[cold]
fn mark_cut_short(module: &mut Module, closer: u32) {
    for item in &mut module.items {
        let (span, recovered) = match item {
            Item::Struct(d) => (d.span, &mut d.recovered),
            Item::Trait(d) => (d.span, &mut d.recovered),
            Item::Impl(d) => (d.span, &mut d.recovered),
            Item::Enum(d) => (d.span, &mut d.recovered),
            _ => continue,
        };
        // `&` rather than `&&`: neither side needs guarding by the other.
        *recovered |= (span.start < closer) & (closer < span.end);
    }
}

/// A copy of the source with a missing closer written in, and the offset the
/// closer landed at.
type Closing = (String, u32);

/// A closing delimiter the indentation says is missing.
///
/// A missing `}` or `)` is rarely noticed where it belongs: the parser reads
/// on into the next line and complains about whatever it finds there, a `;`,
/// a name or a `:`. The indentation still shows where the construct ended —
/// at the first line back at its opening line's depth that doesn't start with
/// its closer, or before the block that opens at the end of its own line. So
/// the closer is written there, the copy read again, and if that clears errors
/// with none left near it, the missing closer is the one error reported.
///
/// A copy whose one error left is the `;` or `,` that belongs straight after
/// the closer — a `let` whose value never closed — is read again with that
/// written too, since the one edit has to leave code that reads. The closer
/// goes ahead of a `,` that ends its line, and after it when that is what
/// reads: the `,` can be the last element's, as in a `match` whose last arm
/// ends the line.
fn missing_closer(
    text: &str,
    tokens: &Tokens<'_>,
    errors: &[Diagnostic],
    file: FileId,
    allow_bodyless: bool,
) -> Option<(Vec<Diagnostic>, Option<Closing>)> {
    let (opener, at) = unclosed_by_indentation(text, tokens)?;
    closed_by(text, tokens, errors, file, allow_bodyless, opener, at).or_else(|| {
        let after = at.saturating_add(1);
        (text.get(at as usize..after as usize)? == ",")
            .then(|| closed_by(text, tokens, errors, file, allow_bodyless, opener, after))?
    })
}

/// [`missing_closer`] with the closer for token `opener` written at `at`.
fn closed_by(
    text: &str,
    tokens: &Tokens<'_>,
    errors: &[Diagnostic],
    file: FileId,
    allow_bodyless: bool,
    opener: usize,
    at: u32,
) -> Option<(Vec<Diagnostic>, Option<Closing>)> {
    let token = match tokens.kind(opener) {
        TokenKind::LBrace => "}",
        TokenKind::LParen => ")",
        _ => "]",
    };
    let mut close = token.to_string();
    let next = (0..tokens.len()).find(|&t| tokens.span(t).start >= at)?;
    let clear_to = tokens.span(next).end;
    let opened = tokens.span(opener);
    let point = Span::point(file, at as usize);
    let near = |found: &[Diagnostic]| -> usize {
        found
            .iter()
            .filter(|e| e.span.start >= opened.start && e.span.start <= clear_to)
            .count()
    };
    let (mut again, mut construct) =
        closed_at(text, &close, at, opened.start, file, allow_bodyless)?;
    // The one error left can be the `;` or `,` that belongs straight after
    // the closer, and then the closer's edit writes it too.
    let after: Option<String> = match again.as_slice() {
        found if near(found) == 1 => found
            .iter()
            .find(|e| e.span == point)
            .map(|e| e.edits.iter().map(|e| e.replacement.as_str()).collect()),
        _ => None,
    };
    if let Some(after) = after {
        close.push_str(&after);
        (again, construct) = closed_at(text, &close, at, opened.start, file, allow_bodyless)?;
    }
    if near(&again) > 0 {
        return None;
    }
    if again.len() >= errors.len() {
        return None;
    }
    let mut d = Diagnostic::templated("unclosed-delimiter", point);
    d.bind("construct", construct)
        .bind("token", format!("`{token}`"))
        .bind("written", format!("`{close}`"))
        .secondary_span(opened, "opened here")
        .edit(point, &close);
    let i = again.partition_point(|e| e.span.start < at);
    again.insert(i, d);
    let reread = |trial: &str| {
        let shared = SourceText::from(trial.to_owned());
        parse_inner(trial, shared, file, allow_bodyless, Pass::Again, false)
            .0
            .errors
    };
    let kept = in_place(text, at, &close)
        .filter(|(kept, _)| reread(kept).len() <= again.len().saturating_sub(1));
    Some((again, kept))
}

/// `text` read again with `close` written at `at`: its errors, at their
/// offsets in `text`, and what the delimiter at offset `opened` opens.
fn closed_at(
    text: &str,
    close: &str,
    at: u32,
    opened: u32,
    file: FileId,
    allow_bodyless: bool,
) -> Option<(Vec<Diagnostic>, String)> {
    let head = text.get(..at as usize)?;
    let tail = text.get(at as usize..)?;
    let trial = format!("{head}{close}{tail}");
    let shared = SourceText::from(trial.clone());
    let (parsed, kept) = parse_inner(&trial, shared, file, allow_bodyless, Pass::Recording, false);
    let construct = kept
        .constructs
        .iter()
        .find(|(start, _)| *start == opened)
        .map(|(_, construct)| construct.clone())?;
    // Offsets past the written closer, back in the source's terms.
    let width = close.len() as u32;
    let back = |n: u32| if n > at { n.saturating_sub(width) } else { n };
    let mut again: Vec<Diagnostic> = parsed.errors;
    for d in &mut again {
        d.span = Span::new(
            d.span.file,
            back(d.span.start) as usize,
            back(d.span.end) as usize,
        );
        for e in &mut d.edits {
            e.at = Span::new(
                e.at.file,
                back(e.at.start) as usize,
                back(e.at.end) as usize,
            );
        }
        for s in &mut d.secondary_spans {
            s.span = Span::new(
                s.span.file,
                back(s.span.start) as usize,
                back(s.span.end) as usize,
            );
        }
    }
    Some((again, construct))
}

/// `text` with `close` written at `at`, and as many blanks beside it dropped,
/// so that every offset stays where it was — all but those of a `,` or `;`
/// between the two, which no part of the tree points at. With the offset the
/// closer landed at.
fn in_place(text: &str, at: u32, close: &str) -> Option<(String, u32)> {
    // `at` is never 0: the closer goes after its opener.
    let before = at.saturating_sub(1);
    let (at, i) = (at as usize, before as usize);
    if close.len() == 1 && text.as_bytes().get(i) == Some(&b' ') {
        let head = text.get(..i)?;
        return Some((format!("{head}{close}{}", text.get(at..)?), before));
    }
    let rest = text.get(at..)?;
    let spot = rest.find(&" ".repeat(close.len()))?;
    let between = rest.get(..spot)?;
    if !between.chars().all(|c| matches!(c, ',' | ';' | '\n')) {
        return None;
    }
    let head = text.get(..at)?;
    let tail = rest.get(spot.checked_add(close.len())?..)?;
    Some((format!("{head}{close}{between}{tail}"), at as u32))
}

/// The first delimiter the indentation says was never closed: its token, and
/// the offset its closer belongs at.
fn unclosed_by_indentation(text: &str, tokens: &Tokens<'_>) -> Option<(usize, u32)> {
    // Each open delimiter: its token, and its line's indentation. One opened
    // on an earlier line is the only kind there can be when a line starts.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let (mut line, mut indent) = (0_usize, 0_usize);
    let mut line_of: Vec<usize> = Vec::with_capacity(tokens.len());
    for t in 0..tokens.len() {
        let span = tokens.span(t);
        let before = text.get(..span.start as usize)?;
        let first = t == 0 || {
            let prev = tokens.span(t.saturating_sub(1)).end as usize;
            text.get(prev..span.start as usize)?.contains('\n')
        };
        if first {
            line = line.saturating_add(1);
            indent = before
                .len()
                .saturating_sub(before.rfind('\n').map_or(0, |n| n.saturating_add(1)));
        }
        line_of.push(line);
        let kind = tokens.kind(t);
        let closer = match kind {
            TokenKind::RBrace => Some(TokenKind::LBrace),
            TokenKind::RParen => Some(TokenKind::LParen),
            TokenKind::RBracket => Some(TokenKind::LBracket),
            _ => None,
        };
        if let Some(opens) = closer {
            let &(top, _) = open.last()?;
            if tokens.kind(top) != opens {
                return Some((top, closer_point(tokens, &line_of, top, t)?));
            }
            open.pop();
        }
        if first && kind != TokenKind::Eof {
            if let Some(&(top, top_indent)) = open.last() {
                if top_indent >= indent {
                    return Some((top, closer_point(tokens, &line_of, top, t)?));
                }
            }
        }
        if matches!(
            kind,
            TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket
        ) {
            open.push((t, indent));
        }
    }
    None
}

/// Where the closer for the delimiter at token `open` belongs, found missing
/// at token `found`.
fn closer_point(tokens: &Tokens<'_>, line_of: &[usize], open: usize, found: usize) -> Option<u32> {
    let opened_on = *line_of.get(open)?;
    // `if (n > 0 {`: a block opening at the end of the same line is what the
    // parenthesis was meant to end before.
    let last = (open..found)
        .take_while(|&t| line_of.get(t) == Some(&opened_on))
        .last()?;
    if last != open && tokens.kind(last) == TokenKind::LBrace {
        return Some(tokens.span(last.checked_sub(1)?).end);
    }
    // `  ;` back at the construct's depth: the closer goes in front of it.
    if matches!(tokens.kind(found), TokenKind::Semi | TokenKind::Comma) {
        return Some(tokens.span(found).start);
    }
    // Otherwise at the end of the line before, ahead of a trailing `,` or `;`.
    let mut end = found.checked_sub(1)?;
    if matches!(tokens.kind(end), TokenKind::Semi | TokenKind::Comma)
        && end > open.saturating_add(1)
    {
        end = end.checked_sub(1)?;
    }
    Some(tokens.span(end).end)
}

/// The errors whose fix writes missing tokens, as `{written}`: one of these
/// takes on each token found missing at the same point after it.
const WRITTEN: &[&str] = &["unclosed-delimiter", "missing-semicolon", "missing-comma"];

/// The most strays one file is re-read for.
const MAX_STRAYS: usize = 8;

/// The errors a stray token's own error can be: each says what the grammar
/// wanted and nothing about why.
const GENERIC: &[&str] = &[
    "unexpected-token",
    "unclosed-delimiter",
    "missing-arrow",
    "missing-else",
    "missing-semicolon",
];

/// Errors a token nobody meant to write caused, said as the stray itself.
///
/// An `@`, `?` or `export` that the grammar has no use for in its spot is
/// usually read as the start of whatever was expected there, and the error
/// asks for the token that already follows it. So when the file's first error
/// lands on such a token, or right after one, the file is read again without
/// it — and, for an `export`, with it exchanged with either neighbour. A repair
/// that clears errors, with none left near it, is the mistake: it is reported
/// once, with the edit that makes it. Every repair keeps the offsets outside
/// it, so the second read's errors stand as they are. Only the first error is
/// a reliable place to look, since later ones may be cascades of it.
fn deleted_strays(
    text: &str,
    tokens: &Tokens<'_>,
    mut errors: Vec<Diagnostic>,
    file: FileId,
    allow_bodyless: bool,
) -> (Vec<Diagnostic>, Option<String>) {
    let mut repaired = text.to_owned();
    let mut found: Vec<Diagnostic> = Vec::new();
    let reread = |trial: &str| {
        let shared = SourceText::from(trial.to_owned());
        parse_inner(trial, shared, file, allow_bodyless, Pass::Again, false)
            .0
            .errors
    };
    while found.len() < MAX_STRAYS {
        let Some(first) = errors.iter().min_by_key(|e| e.span.start) else {
            break;
        };
        // An error with its own code, or its own edit, already names the
        // mistake more precisely than "delete it" could. A missing `=>`'s or
        // closer's edit is only a guess at where the arm or construct ended.
        let code = first.code.as_deref().unwrap_or("");
        if !GENERIC.contains(&code)
            || (!first.edits.is_empty() && !matches!(code, "missing-arrow" | "unclosed-delimiter"))
        {
            break;
        }
        let at = first.span.start;
        // The first token at or after the error. Every error lies inside the
        // file, so there is one: the `Eof` at the very end, if nothing else.
        let here = (0..tokens.len())
            .take_while(|&t| tokens.span(t).start < at)
            .count();
        let mut best: Option<(Repair, String, Vec<Diagnostic>)> = None;
        for t in [here, here.saturating_sub(1)] {
            let kind = tokens.kind(t);
            // A stray already found is behind this error: a repair stands
            // only with no error left up to the token after it.
            if !matches!(
                kind,
                TokenKind::At
                    | TokenKind::Question
                    | TokenKind::KeywordExport
                    | TokenKind::RBrace
                    | TokenKind::RParen
                    | TokenKind::RBracket
            ) {
                continue;
            }
            let mut repairs = vec![Repair::Delete(t)];
            if kind == TokenKind::KeywordExport {
                repairs.extend([Repair::After(t), Repair::Before(t)]);
            }
            for repair in repairs {
                let Some((trial, clear_to)) = repair.apply(&repaired, tokens) else {
                    continue;
                };
                let again = reread(&trial);
                let near = again.iter().any(|e| e.span.start <= clear_to);
                let closer_unbalanced = matches!(
                    kind,
                    TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket
                ) && again
                    .iter()
                    .any(|e| e.code.as_deref() == Some("unclosed-delimiter"));
                let fewer = best.as_ref().map_or(errors.len(), |b| b.2.len());
                // A tie goes to the exchange, which keeps what was written.
                let better = again.len() < fewer
                    || (again.len() == fewer && best.is_some() && repair.keeps());
                if !near && !closer_unbalanced && better {
                    best = Some((repair, trial, again));
                }
            }
            if best.is_some() {
                break;
            }
        }
        let Some((repair, trial, again)) = best else {
            break;
        };
        found.push(repair.diagnostic(text, tokens));
        repaired = trial;
        errors = again;
    }
    let any = !found.is_empty();
    for d in found {
        let at = errors.partition_point(|e| e.span.start < d.span.start);
        errors.insert(at, d);
    }
    (errors, any.then_some(repaired))
}

/// One way a stray token, at a token index, can be undone.
#[derive(Clone, Copy)]
enum Repair {
    Delete(usize),
    /// The `export` belongs after the token that follows it.
    After(usize),
    /// The `export` belongs before the token in front of it.
    Before(usize),
}

impl Repair {
    fn keeps(self) -> bool {
        !matches!(self, Repair::Delete(_))
    }

    /// The two tokens an exchange swaps, in source order.
    fn pair(self) -> Option<(usize, usize)> {
        match self {
            Repair::Delete(_) => None,
            Repair::After(t) => Some((t, t.checked_add(1)?)),
            Repair::Before(t) => Some((t.checked_sub(1)?, t)),
        }
    }

    /// `text` repaired, and the offset up to which the repaired text must read
    /// without an error: the end of the token after the repair.
    fn apply(self, text: &str, tokens: &Tokens<'_>) -> Option<(String, u32)> {
        let last = match self {
            Repair::Delete(t) => t,
            _ => self.pair()?.1,
        };
        let next = last.checked_add(1).filter(|&n| n < tokens.len())?;
        let clear_to = tokens.span(next).end;
        let Some((a, b)) = self.pair() else {
            return Some((blank(text, tokens.span(last))?, clear_to));
        };
        if matches!(tokens.kind(a), TokenKind::Eof) || matches!(tokens.kind(b), TokenKind::Eof) {
            return None;
        }
        let (a, b) = (tokens.span(a), tokens.span(b));
        let head = text.get(..a.start as usize)?;
        let gap = text.get(a.end as usize..b.start as usize)?;
        let tail = text.get(b.end as usize..)?;
        if gap.contains('\n') {
            return None;
        }
        let swapped = format!("{head}{}{gap}{}{tail}", slice(text, b), slice(text, a));
        Some((swapped, clear_to))
    }

    fn diagnostic(self, text: &str, tokens: &Tokens<'_>) -> Diagnostic {
        let stray = match self {
            Repair::Delete(t) | Repair::After(t) | Repair::Before(t) => tokens.span(t),
        };
        let mut d = Diagnostic::templated("stray-token", stray);
        d.bind("found", format!("`{}`", slice(text, stray)));
        match self.pair() {
            None => {
                d.edit(deletion(text, stray), "");
            }
            Some((a, b)) => {
                let (a, b) = (tokens.span(a), tokens.span(b));
                let gap = text.get(a.end as usize..b.start as usize).unwrap_or(" ");
                let (first, second) = (slice(text, a), slice(text, b));
                let neighbour = if a == stray { second } else { first };
                let side = if a == stray { "after" } else { "before" };
                d.fix(format!("write `export` {side} `{neighbour}`"));
                d.edit(a.to(b), &format!("{second}{gap}{first}"));
            }
        }
        d
    }
}

/// Notes what the delimiter at `opened` opened, on a [`Pass::Recording`]
/// read: out of line, so the closer every other read steps over costs what it
/// did before there was a recording read.
#[cold]
#[inline(never)]
fn record_construct(seen: &mut Vec<(u32, String)>, construct: &str, opened: Span) {
    seen.push((opened.start, construct.to_owned()));
}

fn slice(text: &str, span: Span) -> &str {
    text.get(span.start as usize..span.end as usize)
        .unwrap_or("")
}

/// `text` with `span` overwritten by spaces, which keeps every offset.
fn blank(text: &str, span: Span) -> Option<String> {
    let (s, e) = (span.start as usize, span.end as usize);
    let head = text.get(..s)?;
    let tail = text.get(e..)?;
    Some(format!("{head}{}{tail}", " ".repeat(e.saturating_sub(s))))
}

/// What deleting a stray token removes: the token and the blanks on one side
/// of it, so `from @ "core/list"` becomes `from "core/list"` and `add @(1)`
/// becomes `add(1)`.
fn deletion(text: &str, span: Span) -> Span {
    let (s, e) = (span.start as usize, span.end as usize);
    let is_blank = |c: char| c == ' ' || c == '\t';
    let head = text.get(..s).unwrap_or("");
    let tail = text.get(e..).unwrap_or("");
    let rest = tail.trim_start_matches(is_blank);
    let line = head.trim_end_matches(is_blank);
    let line_start = line.is_empty() || line.ends_with('\n');
    let blank_after = tail.len().saturating_sub(rest.len());
    if (blank_after > 0 && !rest.starts_with('\n')) || line_start {
        Span::new(span.file, s, e.saturating_add(blank_after))
    } else {
        Span::new(span.file, line.len(), e)
    }
}

/// Whether a token can begin an expression.
///
/// The one caller is [`Parser::commits_to_type_args`], and what it needs to
/// know is whether the comparison reading of `… > HERE` has a right operand at
/// all. That is a question about the *first* token of `Expr`, so this is the
/// first set of `primary_expr` and the prefixes that reach it — kept beside
/// them rather than derived, because a new way to begin an expression is a new
/// arm there and a new line here, and the parser's own tests cover the pair.
fn starts_expr(t: TokenKind) -> bool {
    match t {
        TokenKind::Ident
        | TokenKind::Int
        | TokenKind::Float
        | TokenKind::Str
        | TokenKind::Char
        | TokenKind::TemplateHead
        | TokenKind::KeywordTrue
        | TokenKind::KeywordFalse
        | TokenKind::KeywordSelfValue
        | TokenKind::KeywordReturn
        | TokenKind::KeywordForall
        | TokenKind::KeywordCtx
        | TokenKind::KeywordIf
        | TokenKind::KeywordMatch
        | TokenKind::KeywordContext
        | TokenKind::KeywordFn
        // `.Variant`, an array, a tuple or grouping, a block, and the three
        // prefix operators.
        | TokenKind::Dot
        | TokenKind::LBracket
        | TokenKind::LParen
        | TokenKind::LBrace
        | TokenKind::Minus
        | TokenKind::Bang
        | TokenKind::Tilde => true,
        TokenKind::TemplateSpan
        | TokenKind::TemplateTail
        | TokenKind::Eof
        | TokenKind::KeywordAs
        | TokenKind::KeywordConst
        | TokenKind::KeywordDerive
        | TokenKind::KeywordEffect
        | TokenKind::KeywordElse
        | TokenKind::KeywordEnsures
        | TokenKind::KeywordEnum
        | TokenKind::KeywordExport
        | TokenKind::KeywordFor
        | TokenKind::KeywordFrom
        | TokenKind::KeywordImpl
        | TokenKind::KeywordImport
        | TokenKind::KeywordInvariant
        | TokenKind::KeywordLemma
        | TokenKind::KeywordLet
        | TokenKind::KeywordRecurses
        | TokenKind::KeywordRefinement
        | TokenKind::KeywordRequires
        | TokenKind::KeywordSelfType
        | TokenKind::KeywordStruct
        | TokenKind::KeywordTerminates
        | TokenKind::KeywordTest
        | TokenKind::KeywordTrait
        | TokenKind::KeywordType
        | TokenKind::RBrace
        | TokenKind::RParen
        | TokenKind::RBracket
        | TokenKind::Comma
        | TokenKind::Semi
        | TokenKind::Colon
        | TokenKind::ColonColon
        | TokenKind::DotDot
        | TokenKind::At
        | TokenKind::Underscore
        | TokenKind::Eq
        | TokenKind::FatArrow
        | TokenKind::EqEq
        | TokenKind::BangEq
        | TokenKind::Lt
        | TokenKind::LtEq
        | TokenKind::Gt
        | TokenKind::GtEq
        | TokenKind::Plus
        | TokenKind::Star
        | TokenKind::Slash
        | TokenKind::Percent
        | TokenKind::AndAnd
        | TokenKind::OrOr
        | TokenKind::QuestionQuestion
        | TokenKind::And
        | TokenKind::Or
        | TokenKind::Caret
        | TokenKind::Question => false,
    }
}

/// Whether a token can begin a pattern.
///
/// The first set of [`Parser::pattern_primary`], kept beside it the way
/// [`starts_expr`] is kept beside `primary_expr`: a new way to begin a pattern
/// is a new arm there and a new line here.
fn starts_pattern(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::Underscore
            | TokenKind::Minus
            | TokenKind::Int
            | TokenKind::Float
            | TokenKind::Str
            | TokenKind::Char
            | TokenKind::KeywordTrue
            | TokenKind::KeywordFalse
            | TokenKind::Dot
            | TokenKind::LBracket
            | TokenKind::LParen
            | TokenKind::Ident
    )
}

/// Whether a token can begin a type. The first set of [`Parser::ty_inner`].
fn starts_type(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::KeywordFn
            | TokenKind::KeywordSelfType
            | TokenKind::LBracket
            | TokenKind::LParen
            | TokenKind::Ident
    )
}

/// Whether a token can begin a name — an import spec, a generic parameter, a
/// struct-literal field, a field pattern, a context binding, an enum variant.
fn starts_name(t: TokenKind) -> bool {
    matches!(t, TokenKind::Ident)
}

/// Whether a token can begin an entry of a struct or variant pattern's
/// fields: a name, or the `..` that ends them.
fn starts_field_pattern(t: TokenKind) -> bool {
    matches!(t, TokenKind::Ident | TokenKind::DotDot)
}

/// Whether a token can begin an array pattern's element: a pattern, or the
/// `..` rest.
fn starts_element_pattern(t: TokenKind) -> bool {
    starts_pattern(t) || matches!(t, TokenKind::DotDot)
}

/// Whether a token can begin a declared struct member: a field (`export` or
/// name) or an `invariant (...)` clause.
fn starts_struct_member(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::Ident | TokenKind::KeywordExport | TokenKind::KeywordInvariant
    )
}

/// Whether a token can begin a declared field: a name, or the `export` that
/// may precede one.
fn starts_field(t: TokenKind) -> bool {
    matches!(t, TokenKind::Ident | TokenKind::KeywordExport)
}

/// Whether a token can begin a function parameter, `self` and `ctx` included.
fn starts_param(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::Ident | TokenKind::KeywordSelfValue | TokenKind::KeywordCtx
    )
}

/// Whether a token can begin a *statement*.
///
/// [`starts_expr`] less the three tokens that continue the expression before
/// them. A `.`, a `(` or a `[` after a block-like expression is the postfix
/// chain the grammar refuses, and reading it as the next statement would report
/// the chain rather than the refusal.
fn starts_statement(t: TokenKind) -> bool {
    starts_expr(t) && !matches!(t, TokenKind::Dot | TokenKind::LParen | TokenKind::LBracket)
}

/// What to call a statement whose `;` is missing.
///
/// A brace-terminated expression looks finished at its `}`, so the message
/// names the form that was written rather than "a statement" — that this
/// `match` needs a `;` is the fact being missed, not that statements do.
fn statement_kind(k: Kind) -> &'static str {
    match k {
        Kind::Match => "a `match` used as a statement",
        Kind::If => "an `if` used as a statement",
        Kind::Block => "a block used as a statement",
        Kind::ContextExpr => "a `context` used as a statement",
        _ => "a statement",
    }
}

/// Whether a token can begin a declaration.
///
/// The keywords a *statement* can never start with, so that a block missing
/// its `}` is read as a block missing its `}` rather than as a block with a
/// declaration in it. `fn`, `let`, `if`, `match` and `context` are absent
/// deliberately: each of them begins an expression too.
fn starts_declaration(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::KeywordFrom
            | TokenKind::KeywordExport
            | TokenKind::KeywordStruct
            | TokenKind::KeywordEnum
            | TokenKind::KeywordType
            | TokenKind::KeywordTrait
            | TokenKind::KeywordEffect
            | TokenKind::KeywordImpl
            | TokenKind::KeywordDerive
            | TokenKind::KeywordTest
            | TokenKind::KeywordLemma
            | TokenKind::KeywordRefinement
            | TokenKind::KeywordConst
    )
}

/// What a declaration's keyword is followed by, where that is one token of one
/// kind: a path, a name, or nothing this can say.
///
/// The whole of what [`Parser::exchanged_head`] needs to know. `export` is not
/// here because it is a modifier rather than an opener — what follows it is
/// another keyword — and `let` is not because the binding keyword and its name
/// have a repair of their own.
fn head_takes(keyword: TokenKind, token: TokenKind) -> bool {
    match keyword {
        // `from "core/list" import …`, `test "it works" { … }`.
        TokenKind::KeywordFrom | TokenKind::KeywordTest => token == TokenKind::Str,
        // A keyword and a name: the type an `impl` is about, the first trait a
        // `derive` names, and the name every other declaration declares.
        TokenKind::KeywordImpl
        | TokenKind::KeywordDerive
        | TokenKind::KeywordStruct
        | TokenKind::KeywordEnum
        | TokenKind::KeywordType
        | TokenKind::KeywordTrait
        | TokenKind::KeywordEffect
        | TokenKind::KeywordContext
        | TokenKind::KeywordConst
        | TokenKind::KeywordLemma
        | TokenKind::KeywordFn => token == TokenKind::Ident,
        _ => false,
    }
}

/// Whether a token can begin a tuple-struct field: a type, or its `export`.
fn starts_tuple_field(t: TokenKind) -> bool {
    starts_type(t) || matches!(t, TokenKind::KeywordExport)
}

/// The rung comparison sits on, which is the one rung that is neither left-
/// nor right-associative and so cannot be expressed as a binding power alone.
const CMP_LEVEL: usize = 3;

/// Where a binary operator sits in the grammar's precedence order, as the
/// rung it is on and the `(left, right)` binding powers a precedence-climbing
/// loop compares against.
///
/// A rung is two binding powers apart from its neighbours, so associativity is
/// which of the pair is the larger: a left-associative rung is `(2n, 2n+1)`,
/// which stops its own operator from being re-consumed by the right-hand side.
/// Every rung is left-associative — the one right-associative rung was `??`,
/// and it retired with the operator. Comparison is neither, and
/// [`Parser::binary_expr`] rejects a second one rather than grouping it
/// (SPEC 6.1).
///
/// This is the whole of the operator table. `starts_expr` and the postfix
/// chain are the other two places a new operator would have to be named.
fn binding_power(t: TokenKind) -> Option<(BinOp, u8, u8, usize)> {
    let (op, level) = match t {
        TokenKind::OrOr => (BinOp::Or, 1),
        TokenKind::AndAnd => (BinOp::And, 2),
        TokenKind::EqEq => (BinOp::Eq, CMP_LEVEL),
        TokenKind::BangEq => (BinOp::Ne, CMP_LEVEL),
        TokenKind::Lt => (BinOp::Lt, CMP_LEVEL),
        TokenKind::LtEq => (BinOp::Le, CMP_LEVEL),
        TokenKind::Gt => (BinOp::Gt, CMP_LEVEL),
        TokenKind::GtEq => (BinOp::Ge, CMP_LEVEL),
        TokenKind::Or => (BinOp::BitOr, 4),
        TokenKind::Caret => (BinOp::BitXor, 5),
        TokenKind::And => (BinOp::BitAnd, 6),
        TokenKind::Plus => (BinOp::Add, 7),
        TokenKind::Minus => (BinOp::Sub, 7),
        TokenKind::Star => (BinOp::Mul, 8),
        TokenKind::Slash => (BinOp::Div, 8),
        TokenKind::Percent => (BinOp::Rem, 8),
        _ => return None,
    };
    let base = (level as u8).saturating_mul(2);
    Some((op, base, base.saturating_add(1), level))
}

/// Whether a token continues a postfix chain: the set [`Parser::postfix_ops`]
/// looks at before anything else.
fn starts_postfix(t: TokenKind) -> bool {
    matches!(
        t,
        TokenKind::Dot
            | TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::Question
            | TokenKind::Lt
            | TokenKind::ColonColon
            | TokenKind::LBrace
    )
}

/// Bail-out for error recovery: unwinds to the nearest item or statement.
struct Bail;
type PResult<T> = Result<T, Bail>;

/// Proof that the parser moved past a token.
///
/// Only [`Parser::take`] makes one, and the parser takes a token only once it
/// knows what kind of token it is, so never the end of the file, which is the
/// one token the cursor stays on. A trial that reads ahead and goes back never
/// goes back past a token it was handed one for.
///
/// The loops over declarations, statements and match arms read one of these
/// for every turn they take, so none of them can turn without reading.
#[must_use]
struct Consumed(());

/// A production's result, with the proof that it read a token.
type Read<T> = (T, Consumed);

/// Where the recovery from a match arm stopped.
enum ArmEnd {
    /// At the comma before the next arm.
    Comma,
    /// At the `}` that closes the arms, or at the end of the file.
    Close,
}

/// What reading one declaration came to.
enum Declared {
    /// The declaration, or the mistake in it, after reading a token at least.
    Read(PResult<Item>, Consumed),
    /// A token no declaration starts with: reported, and not read.
    Stray,
}

impl Declared {
    /// A declaration that went wrong, after reading `read` if anything.
    fn failed(read: Option<Consumed>) -> Declared {
        match read {
            Some(read) => Declared::Read(Err(Bail), read),
            None => Declared::Stray,
        }
    }
}

/// Where a child list is accumulated before it is copied into the tree.
///
/// A variadic list — a call's arguments, a block's statements, a match's arms
/// — is contiguous in the tree, but its elements are parsed one at a time and
/// each of them may itself contain a list, so the elements cannot be appended
/// to the arena as they arrive. They go on a stack instead, and the enclosing
/// production copies its own tail of it into the arena and truncates.
///
/// One stack per kind, owned by the parser and reused for the whole file, so a
/// nested list costs a `push` rather than the `Vec` per child list the owned
/// tree allocated — about a thousand allocations per thousand lines.
struct Scratch {
    exprs: Vec<ExprId>,
    pats: Vec<PatId>,
    stmts: Vec<StmtData>,
    arms: Vec<ArmData>,
    inits: Vec<InitData>,
    fpats: Vec<FieldPatData>,
    lparams: Vec<LambdaParamData>,
    parts: Vec<PartData>,
    binds: Vec<CtxBindData>,
    names: Vec<Location>,
    tys: Vec<TypeId>,
}

impl Scratch {
    /// Stacks with room for what a typical file nests, so they don't grow
    /// from nothing through a reallocation per doubling in every file. The
    /// two left empty are rarely used.
    fn sized() -> Scratch {
        Scratch {
            exprs: Vec::with_capacity(32),
            pats: Vec::with_capacity(16),
            stmts: Vec::with_capacity(32),
            arms: Vec::with_capacity(16),
            inits: Vec::with_capacity(16),
            fpats: Vec::new(),
            lparams: Vec::with_capacity(8),
            parts: Vec::with_capacity(8),
            binds: Vec::new(),
            names: Vec::with_capacity(16),
            tys: Vec::with_capacity(16),
        }
    }
}

/// What a production pushed onto a scratch stack: everything from `base` on.
///
/// A total accessor rather than `&v[base..]`, because `base` is a length this
/// file recorded and the slice is therefore always in range — and because the
/// panic-free lint set in the workspace manifest is a promise about the
/// toolchain rather than a style rule, so "in range by construction" has to be
/// spelled rather than argued.
fn since<T>(v: &[T], base: usize) -> &[T] {
    v.get(base..).unwrap_or(&[])
}

/// The node arenas' lengths and every scratch depth at one point in time.
///
/// A production that fails leaves both partly written, and the six sites that
/// catch [`Bail`] and carry on — `module`, `read_block` twice, `match_expr`,
/// `trait_decl` and `impl_decl` — restore both rather than stepping over the
/// wreckage. Nothing abandoned is reachable, so a rollback is always safe;
/// what it buys is that `subtree` stays exact on a file with a syntax error in
/// it, and that a half-built argument list cannot be adopted by whichever list
/// is still open outside it.
#[derive(Clone, Copy)]
struct Save {
    /// The token the production started at. Not rewound — the tokens already
    /// diagnosed are not read twice — but subtracted from the failure point to
    /// get the delimiter depth the sync has to start at.
    pos: usize,
    tree: crate::parsing::flat::Mark,
    exprs: usize,
    pats: usize,
    stmts: usize,
    arms: usize,
    inits: usize,
    fpats: usize,
    lparams: usize,
    parts: usize,
    binds: usize,
    names: usize,
    tys: usize,
}

struct Parser<'a> {
    /// The source the tokens were read from. A token records where it is, not
    /// what was written there, so this is where a literal's spelling and the
    /// text a message quotes come from.
    src: &'a str,
    /// The flat tree being built. Everything below the declaration level goes
    /// in here as it is parsed; a declaration holds the id of its body — see
    /// [`Parser::block`] and [`crate::parsing::flat`].
    tree: Tree,
    scratch: Scratch,
    tokens: Tokens<'a>,
    /// What was written above a token, by token index, ascending — see
    /// [`Trivia`]. Only declarations read it, so it is walked rather than
    /// indexed.
    trivia: Vec<(u32, Trivia)>,
    /// How many of those are behind every declaration read so far — see
    /// [`Parser::docs`].
    trivia_seen: usize,
    /// The tokens whose `///` lines [`Parser::docs`] handed to a declaration,
    /// kept only on a [`Pass::Documenting`] read.
    documented: Option<Vec<u32>>,
    /// How many doc lines those tokens' runs hold: when it is every line the
    /// lexer read, no doc line is stranded.
    handed: usize,
    /// The index of the `Eof` every stream ends with, so that clamping a read
    /// to the end of the stream is one comparison rather than a length
    /// lookup and a subtraction on every token access.
    last: usize,
    pos: usize,
    /// The kind and location of the token at `pos`. The parser asks these
    /// several times a token, and [`Parser::bump`] and [`Parser::seek`], the
    /// only two places that move `pos`, keep them.
    cur: TokenKind,
    here: Location,
    file: FileId,
    errors: Vec<Diagnostic>,
    /// The spans already reported, so that "one syntax error per location" is
    /// a lookup rather than a scan of everything reported so far. Scanning
    /// made a file that produces `n` errors cost `n²`: forty thousand of them
    /// — one bad token repeated, which is what a generated or truncated file
    /// looks like — took half a minute, almost all of it comparing spans.
    reported: crate::hash::Set<(u32, u32)>,
    /// What a suppressed error is written into, so that a caller adding a
    /// binding or an edit has a diagnostic to add it to and need not ask
    /// whether its own was kept. Nothing reads it.
    discarded: Diagnostic,
    /// The last span a second error was suppressed at. Tokens found missing
    /// there join no edit: the suppressed error was a mistake of another
    /// kind in between, so writing them would not make the code read.
    sealed: Option<(u32, u32)>,
    allow_bodyless: bool,
    depth: u32,
    /// Non-zero while a speculative parse is running — see
    /// [`Parser::type_args_in_expr`]. A trial that fails must leave no trace,
    /// so while this is set nothing is reported and nothing is recorded as
    /// reported: the tokens it walked will be walked again, by whichever
    /// reading wins, and that reading is the one entitled to complain. A trial
    /// reads only types, so no statement or expression is read under one.
    trial: u32,
    /// A token the source wrote one place too early, held until the
    /// production that wants it asks.
    ///
    /// `total let = 1;` is `let total = 1;` with two adjacent tokens
    /// exchanged, and the name is what the `let` should have been followed by.
    /// Recovery reports the exchange once and hands the name on rather than
    /// throwing the binding away, so the name is still declared and nothing
    /// downstream reports a name nobody misspelled. It is cleared at every
    /// declaration and statement boundary, so a token nothing asked for cannot
    /// reach a production that had no mistake in it.
    early: Option<usize>,
    /// Links in the chain currently being built. Only the constructs that
    /// recurse to build one — `else if` is the one left — keep a count here;
    /// a loop passes its own count to [`Parser::link`] instead, so there is
    /// nothing for it to leak.
    chain: u32,
    /// How many match-arm bodies the parser is inside. Non-zero is the one
    /// place a `.` may belong to the *next* arm rather than to the expression
    /// under the cursor — see [`Parser::arm_pattern_follows`].
    arm_body: u32,
    /// How the construct that just finished got its closing delimiter — see
    /// [`Closed`]. Written by [`Parser::expect_close`] and read the moment it
    /// returns: by [`Parser::if_expr`], because `missing-else` behind a
    /// branch whose `}` was already reported missing is one mistake said
    /// twice, and by [`Parser::read_block`], because a block that never
    /// closed is a region rather than a body.
    closed: Closed,
    /// Every delimiter closed so far, by where it opened, and what it opened:
    /// kept only on a [`Pass::Recording`] read, which is how a missing closer
    /// is named after the copy with it written in has been read.
    constructs: Option<Vec<(u32, String)>>,
    /// The keywords this file has declared something under, each already
    /// reported as a reserved word. A later use of one is read as the name,
    /// so `match(2, 2)` after `fn match(...)` is a call rather than a second
    /// error about a `match` with no arms.
    renamed: Vec<TokenKind>,
    /// Whether the file opens more `{` than it closes: see
    /// [`Parser::braces_unclosed`].
    unclosed_braces: std::cell::OnceCell<bool>,
    /// Where a `;` went missing in a place the parser could only guess at,
    /// until the block holding it is built: see [`Parser::took_guess`].
    guessed_at: Option<u32>,
}

/// How a construct's closing delimiter was come by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Closed {
    /// It was written, where it belongs.
    Read,
    /// It was written late: recovery skipped to it and read on from there.
    Late,
    /// It was never written. Where the construct ends is the parser's guess.
    Absent,
}

/// How deep the grammar may nest a production inside itself: an expression
/// inside parentheses, a block inside a block, a type argument inside a type.
///
/// One level is one thing a reader sees open: an expression, type or pattern,
/// and each bracket, brace, parenthesis, prefix operator and lambda inside it.
/// So `((1))`, `[[Int]]` and `--1` are all three deep, whichever path the
/// parser takes through them. Nesting this deep is a thing a person wrote
/// rather than a thing a generator emitted, so the budget is small.
const MAX_DEPTH: u32 = 256;

/// How long a chain the parser may build while looping.
///
/// `a + b + c`, `x.f().g()`, and `if … else if … else if …` are flat to a
/// reader and *nested* in the tree: one node per link. The parser builds them
/// without recursing, but every stage after it walks the tree by recursion, so
/// the length of the chain is the depth of a later stage's stack.
///
/// The budget is much larger than [`MAX_DEPTH`] because the code that reaches
/// it is generated rather than written: a protobuf decoder is one `else if`
/// per field, and a schema with a thousand fields is nobody's mistake. It is
/// still an order of magnitude under what the toolchain's stack — see `STACK`
/// in `main.rs` — has been measured to survive.
const MAX_CHAIN: u32 = 2048;

/// How many tokens past a `<` in expression position the parser will look for
/// the `>` that would close a type-argument list.
///
/// `f<A>(x)` and `(f < A) > (x)` are the same tokens, and the only way to tell
/// them apart is to look for the `>`. The bound is what keeps that from being
/// quadratic: a file of nothing but `<` costs this many token reads per `<`
/// rather than a scan to the end of the file, and a type-argument list longer
/// than this is not one anybody wrote — [`MAX_DEPTH`] already refuses the
/// nesting long before the length becomes reachable.
const MAX_TYPE_ARG_LOOKAHEAD: usize = 256;

/// How far recovery looks for a closing delimiter that is late rather than
/// absent. Bounded for the same reason the type-argument scan is: a file of
/// unclosed delimiters must still be read in time proportional to its size.
const MAX_CLOSE_LOOKAHEAD: usize = 256;

impl<'a> Parser<'a> {
    // -- token access -------------------------------------------------------

    /// The index of the token at `i`, or of the last one.
    ///
    /// Clamping rather than returning an `Option` is what lets every `peek` in
    /// the parser below be unconditional: the stream always ends with `Eof`,
    /// which every production already has a case for, so running off the end
    /// reads as end-of-file rather than as a missing token. `lex` finishes by
    /// pushing that `Eof` on every path, which is what makes the stream
    /// non-empty and this the only place that has to know it.
    fn at(&self, i: usize) -> usize {
        i.min(self.last)
    }

    /// What the parser is standing on, as the byte the kind column holds.
    ///
    /// One load and one comparison per question asked of it, against a
    /// forty-eight-byte record's discriminant and payload — which is the
    /// reason the token buffer is columns. See [`crate::parsing::lexer::Tokens`].
    fn peek(&self) -> TokenKind {
        self.cur
    }

    /// The kind `i` tokens along: past the end, the `Eof` that ends the
    /// stream, which [`Tokens::kind`] already reads there.
    fn kind_at(&self, i: usize) -> TokenKind {
        self.tokens.kind(i)
    }

    fn span(&self) -> Span {
        Span {
            file: self.file,
            start: self.here.start,
            end: self.here.end,
        }
    }

    /// The span of the token before the cursor, read from the buffer rather
    /// than kept beside `here`: a token is read once a step and this is asked
    /// far less often, so copying it on every [`Parser::take`] cost more than
    /// the lookup. On the first token it is that token's own.
    fn prev_span(&self) -> Span {
        self.tokens.span(self.pos.saturating_sub(1))
    }

    /// The doc lines attached to the token about to be read, taken out of the
    /// trivia table. The run indexes the lexer's doc lines, which the tree
    /// adopted whole, so nothing is copied.
    ///
    /// The table is read, not taken from, so the formatter can read it again
    /// after the parse ([`Kept`]).
    ///
    /// A walk forward from where the last one stopped rather than a search,
    /// because declarations are read in order: every entry is stepped over
    /// once in the whole file, where a binary search paid a dozen probes per
    /// declaration. The only reads that move the cursor back are the trials
    /// inside a type or a `self` annotation, and no declaration is read there.
    /// Every list of declarations moves past a token before it asks again, so
    /// no run is handed out twice and `handed` counts each once.
    fn docs(&mut self) -> Docs {
        let at = self.pos as u32;
        let rest = self.trivia.get(self.trivia_seen..).unwrap_or(&[]);
        let behind = rest.iter().take_while(|(a, _)| *a < at).count();
        self.trivia_seen = self.trivia_seen.wrapping_add(behind);
        match rest.get(behind) {
            Some((a, t)) if *a == at => {
                if !t.docs.is_empty() {
                    self.handed = self.handed.saturating_add(t.docs.len as usize);
                    if let Some(documented) = &mut self.documented {
                        documented.push(at);
                    }
                }
                t.docs
            }
            _ => Docs::default(),
        }
    }

    /// The `///` of each doc line [`Parser::docs`] never handed out, given
    /// the tokens it handed doc lines to.
    fn stranded_docs(&self, text: &str, tree: &Tree, mut documented: Vec<u32>) -> Vec<Span> {
        documented.sort_unstable();
        let mut out = Vec::new();
        for (at, t) in &self.trivia {
            if t.docs.is_empty() || documented.binary_search(at).is_ok() {
                continue;
            }
            for line in tree.doc_locations(t.docs) {
                let before = text.get(..line.start as usize).unwrap_or("");
                // A doc line's text starts after its `///`.
                out.extend(
                    before
                        .rfind("///")
                        .map(|marker| Span::new(self.file, marker, marker.saturating_add(3))),
                );
            }
        }
        out
    }

    /// The source under a span, empty if it does not describe one.
    ///
    /// Every offset here came from the lexer, so in a correct front end this
    /// is `&self.src[..]` — but that spelling panics on the one arrangement of
    /// bytes where it is wrong, and a total accessor makes that a short
    /// message rather than a crash.
    fn slice(&self, span: Span) -> &'a str {
        self.src
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    /// What was written where the parser is standing.
    ///
    /// This is where a numeric literal's spelling comes from: `0xFF` and `255`
    /// are one value and two literals, and the token carries only the value.
    fn raw(&self) -> &'a str {
        self.tokens.text(self.pos)
    }

    /// The same, as a message names it — see
    /// [`crate::parsing::lexer::Token::describe`]. Every "expected …, found …"
    /// goes through this.
    fn found(&self) -> String {
        self.tokens.describe(self.pos)
    }

    fn at_eof(&self) -> bool {
        self.peek() == TokenKind::Eof
    }

    /// The value of the literal the parser is standing on.
    ///
    /// A literal's value is in a side table beside the token columns rather
    /// than in the token, because fewer than one token in ten has one and a
    /// column wide enough for a `u128` would have been paid for by all of
    /// them. Each of these is reached only from the arm that has already read
    /// the kind, so a token that is not a literal of that kind cannot get here.
    ///
    /// The tree holds the lexer's literal tables (see [`Tree::adopt_literals`]),
    /// so a literal node's payload is the token's own [`Parser::literal`].
    fn int_value(&self) -> u128 {
        self.tree.int_at(self.literal())
    }

    /// Where the literal under the cursor sits in the tree's tables.
    fn literal(&self) -> u32 {
        self.tokens.literal(self.pos)
    }

    fn char_value(&self) -> u32 {
        self.tokens.ch(self.pos) as u32
    }

    /// Consume the current token and hand back its span.
    ///
    /// A `Span` rather than the `Token`, because a `Token` carries a `String`
    /// and two `Vec`s and every caller wants the span: returning the token
    /// deep-copied a hundred and twenty-eight bytes, and allocated, for every
    /// token the parser read.
    ///
    /// The cursor stays on the end of the file: past it is more of it.
    fn bump(&mut self) -> Span {
        self.take().0
    }

    /// [`Parser::bump`], with the proof that the cursor moved.
    ///
    /// The `Eof` is the last record, so there being no next one is what keeps
    /// the cursor on it: one bounds check, with nothing to clamp.
    #[inline(always)]
    fn take(&mut self) -> (Span, Consumed) {
        let span = self.span();
        let next = self.pos.wrapping_add(1);
        self.pos = self.tokens.record(next).map_or(self.pos, |record| {
            (self.cur, self.here) = record;
            next
        });
        (span, Consumed(()))
    }

    /// Put the cursor back where a trial parse began, a place it has been.
    fn seek(&mut self, pos: usize) {
        self.pos = pos;
        (self.cur, self.here) = (self.tokens.kind(self.pos), self.tokens.loc(self.pos));
    }

    /// The cooked text of the string or template piece under the cursor. Every
    /// caller has checked that the cursor is on one.
    ///
    /// An identifier is not one of these: its text is the source under its
    /// span, so it is borrowed rather than owned and there is nothing to copy.
    /// See [`Parser::expect_name`].
    fn text_here(&self) -> &str {
        self.tree.str_at(self.literal())
    }

    /// The index the tree keeps the text under the cursor at: the lexer's
    /// own, for a string or template piece, and an empty text otherwise.
    fn text_into_tree(&mut self) -> u32 {
        match self.cur {
            TokenKind::Str
            | TokenKind::TemplateHead
            | TokenKind::TemplateSpan
            | TokenKind::TemplateTail => self.literal(),
            _ => self.tree.push_str(""),
        }
    }

    /// Whether the cursor is on a string whose closing `"` was never written.
    ///
    /// The lexer ends such a string at the line break and reports it there, so
    /// the token holds the rest of the line rather than a literal. A construct
    /// read out of that is a construct read out of the quote's leftovers — a
    /// `,` that is now inside a string, a `)` that is no longer anywhere — and
    /// every diagnostic it draws is about text nobody wrote. So the production
    /// abandons the construct and the one syntax error stands.
    fn on_an_unterminated_string(&self) -> bool {
        self.tokens.is_unterminated(self.pos)
    }

    /// Whether the token just read was one of those strings.
    ///
    /// The separator, terminator or closing delimiter the parser wants next
    /// may be sitting inside it, so asking for one here is asking for a token
    /// that was written. The construct is closed as though it were there, and
    /// the unterminated string stays the whole of what went wrong.
    fn after_an_unterminated_string(&self) -> bool {
        self.pos
            .checked_sub(1)
            .is_some_and(|p| self.tokens.is_unterminated(p))
    }

    fn is(&self, p: Punctuation) -> bool {
        self.peek() == TokenKind::of_punctuation(p)
    }

    fn is_keyword(&self, k: Keyword) -> bool {
        self.peek() == TokenKind::of_keyword(k)
    }

    fn eat(&mut self, p: Punctuation) -> bool {
        if self.is(p) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn eat_keyword(&mut self, k: Keyword) -> bool {
        self.take_keyword(k).is_some()
    }

    /// [`Parser::eat_keyword`], with the proof that it read the keyword.
    fn take_keyword(&mut self, k: Keyword) -> Option<Consumed> {
        if self.is_keyword(k) {
            Some(self.take().1)
        } else {
            None
        }
    }

    /// Every parser error's wording lives on its page. What follows is
    /// `.bind(…)` for each `{placeholder}` the page names.
    fn templated(&mut self, code: &str, span: Span) -> &mut Diagnostic {
        // One syntax error usually causes several; the first is the useful one.
        if self.trial > 0 || !self.first_at(span) {
            return self.discard();
        }
        self.keep(Diagnostic::templated(code, span))
    }

    /// Whether no error has been reported at `span` yet, recording that one
    /// now is.
    fn first_at(&mut self, span: Span) -> bool {
        let first = self.reported.insert((span.start, span.end));
        if !first {
            self.sealed = Some((span.start, span.end));
        }
        first
    }

    /// The diagnostic a suppressed error is built in: see `discarded`.
    fn discard(&mut self) -> &mut Diagnostic {
        self.discarded = Diagnostic::error(Span::NONE, String::new());
        &mut self.discarded
    }

    fn keep(&mut self, d: Diagnostic) -> &mut Diagnostic {
        super::pushed(&mut self.errors, d)
    }

    /// A syntax error is always a mismatch: the grammar admits one thing here
    /// and the source has another.
    /// A suppressed duplicate hands back the discarded diagnostic, so that a
    /// caller adding a note adds it to the diagnostic it just made or to
    /// nothing at all. Reaching for `errors.last_mut()` instead attached the
    /// note to whatever error happened to be last, which for a suppressed
    /// duplicate is a different error entirely.
    fn expected(
        &mut self,
        span: Span,
        want: impl std::fmt::Display,
        found: impl std::fmt::Display,
        fix: impl Into<String>,
    ) -> &mut Diagnostic {
        // A string with no closing quote is the mistake, and the lexer said so.
        // What it stands in place of is hidden in the rest of its line.
        if span == self.span() && self.tokens.is_unterminated(self.pos) {
            return self.discard();
        }
        if self.trial > 0 || !self.first_at(span) {
            return self.discard();
        }
        let (want, found) = (want.to_string(), found.to_string());
        self.keep(
            Diagnostic::templated("unexpected-token", span)
                .with_bind("expected", want.clone())
                .with_bind("found", found.clone())
                .with_mismatch(want, found)
                .with_fix(fix),
        )
    }

    // The `expect` family below is a test and a `bump` when the source is
    // right, which is every call on a file that parses, and a diagnostic when
    // it is not. Each is split along that line: the right path is inlined into
    // its caller and the wrong one is a cold call, so the hundreds of call
    // sites carry a compare and a branch rather than a call into a function
    // big enough to format a message.

    #[inline]
    fn expect(&mut self, p: Punctuation) -> PResult<Span> {
        Ok(self.expect_read(p)?.0)
    }

    /// [`Parser::expect`], with the proof that it read the token.
    fn expect_read(&mut self, p: Punctuation) -> PResult<Read<Span>> {
        if self.is(p) {
            Ok(self.take())
        } else {
            Err(self.missing(p.text()))
        }
    }

    #[inline]
    fn expect_keyword(&mut self, k: Keyword) -> PResult<Span> {
        Ok(self.expect_keyword_read(k)?.0)
    }

    /// [`Parser::expect_keyword`], with the proof that it read the keyword.
    #[inline]
    fn expect_keyword_read(&mut self, k: Keyword) -> PResult<Read<Span>> {
        if self.is_keyword(k) {
            Ok(self.take())
        } else {
            Err(self.missing(k.text()))
        }
    }

    /// What [`Parser::expect`] and [`Parser::expect_keyword`] report.
    #[cold]
    #[inline(never)]
    fn missing(&mut self, text: &str) -> Bail {
        let found = self.found();
        let span = self.span();
        let want = format!("`{text}`");
        self.expected(span, &want, &found, format!("write {want} here"));
        Bail
    }

    /// Whether the list the parser is reading has ended, closer or no closer.
    ///
    /// A delimiter this list did not open, or a `;`, belongs to something
    /// outside it. Reading an element from one of those reports the element
    /// and hides the truth, which is that this list's own closer is missing —
    /// so the loop stops and the closing delimiter is asked for instead.
    fn list_ended(&self, close: Punctuation) -> bool {
        self.is(close)
            || matches!(
                self.peek(),
                TokenKind::Eof
                    | TokenKind::Semi
                    | TokenKind::RBrace
                    | TokenKind::RParen
                    | TokenKind::RBracket
            )
    }

    /// Whether the next token starts a declaration the body opened at `open`
    /// cannot hold, so that the body was never closed: one other than the kind
    /// it holds, `member`, back at the body's own indentation or in a file
    /// short of a `}`, or one of its own kind at the start of a line in such a
    /// file. One indented further, in a file whose braces all close, is a
    /// mistake inside the body.
    #[inline]
    fn declaration_follows(&self, member: TokenKind, open: Span) -> bool {
        if self.peek() == member {
            return member == TokenKind::KeywordFn && self.member_back_out();
        }
        self.declaration_next(member, open)
    }

    /// [`Parser::declaration_follows`] past a token that isn't a member's.
    #[cold]
    #[inline(never)]
    fn declaration_next(&self, member: TokenKind, open: Span) -> bool {
        let next = match self.peek() {
            TokenKind::KeywordExport => self.kind_at(self.pos.saturating_add(1)),
            t => t,
        };
        // `export fn` starting a line backs out of the body as `fn` does.
        if next == member {
            return member == TokenKind::KeywordFn && self.member_back_out();
        }
        (matches!(next, TokenKind::KeywordFn | TokenKind::KeywordLet) || starts_declaration(next))
            && (self.indent_at(self.span().start) <= self.indent_at(open.start)
                || self.braces_unclosed())
    }

    /// Whether the member under the cursor starts its line, as a declaration
    /// does, in a file short of a `}`: the declaration after a body that was
    /// never closed. A member is indented, so the one byte before it is
    /// nearly always all this reads.
    #[inline]
    fn member_back_out(&self) -> bool {
        let at = self.here.start as usize;
        let before = self.src.as_bytes().get(..at).unwrap_or_default();
        before.last() == Some(&b'\n') && self.braces_unclosed()
    }

    /// Whether the file opens more `{` than it closes. Read once, by the first
    /// body that asks.
    fn braces_unclosed(&self) -> bool {
        *self.unclosed_braces.get_or_init(|| {
            let mut depth = 0i64;
            for t in 0..self.tokens.len() {
                match self.kind_at(t) {
                    TokenKind::LBrace => depth = depth.saturating_add(1),
                    TokenKind::RBrace => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            depth > 0
        })
    }

    /// How far the line holding offset `at` is indented.
    fn indent_at(&self, at: u32) -> usize {
        let line = self.src.get(..at as usize).unwrap_or("");
        let start = line.rfind('\n').map_or(0, |n| n.saturating_add(1));
        line.get(start..)
            .unwrap_or("")
            .bytes()
            .take_while(|&b| b == b' ')
            .count()
    }

    /// One list element ended: whether another one follows.
    ///
    /// A separator that is missing with the next element already under the
    /// cursor is one mistake worth one diagnostic. It is reported at the point
    /// the comma belongs, carrying the edit that writes it, and the list goes
    /// on — so the rest of the construct is read for what it says rather than
    /// abandoned. Where the list genuinely ended this is `false`, and asking
    /// for the closing delimiter is right.
    fn more_elements(
        &mut self,
        close: Punctuation,
        construct: &str,
        starts: fn(TokenKind) -> bool,
    ) -> bool {
        if self.eat(Punctuation::Comma) {
            return true;
        }
        if self.is(close) || self.at_eof() || !starts(self.peek()) {
            return false;
        }
        if !self.after_an_unterminated_string() {
            self.separator_missing(construct);
        }
        true
    }

    /// The diagnostic itself, at the point the separator belongs, with the
    /// edit that writes it — which is what makes it an editor quick fix.
    #[cold]
    #[inline(never)]
    fn separator_missing(&mut self, construct: &str) {
        let prev = self.prev_span();
        self.missing_token("missing-comma", prev, ",")
            .bind("construct", construct);
    }

    /// `.5`: a number straight after the `.` the caller has read, which is a
    /// float literal missing its leading zero rather than a variant. Reported
    /// with the literal it means, and read through.
    fn leading_dot_number(&mut self, dot: Span) -> Option<Span> {
        if !matches!(self.peek(), TokenKind::Int | TokenKind::Float) || self.span().start != dot.end
        {
            return None;
        }
        let digits = self.raw();
        let span = dot.to(self.span());
        self.bump();
        let literal = format!("0.{digits}");
        self.templated("leading-dot-float", span)
            .bind("literal", literal.clone())
            .edit(span, &literal);
        Some(span)
    }

    /// A leaf standing for a region that did not parse.
    ///
    /// The checker gives it `Ty::Error`, which unifies with everything, so a
    /// syntax error stays a syntax error instead of becoming a type error
    /// about a construct nobody wrote.
    fn error_expr(&mut self, span: Span) -> ExprId {
        let at = self.tree.next_node();
        self.tree.push(Kind::Error, [0; 4], span, at)
    }

    /// The same leaf, in pattern position.
    ///
    /// An arm whose pattern did not parse is kept rather than dropped: a
    /// `match` the parser could not read whole is not a `match` with fewer
    /// arms, and a checker handed the arms that happened to parse will say the
    /// scrutinee is not covered — a type error invented downstream of a syntax
    /// error.
    fn error_pattern(&mut self, span: Span) -> PatId {
        let at = self.tree.next_pat();
        self.tree.ppush(PatternKind::Error, [0; 4], span, at)
    }

    /// The chain the grammar refuses, named where a reader would otherwise be
    /// told the enclosing block is missing its `}`.
    ///
    /// Only in statement position: a block-like *arm body* followed by `.` is
    /// the next arm's pattern with its comma missing, and that is a different
    /// mistake with a different message.
    fn refuse_postfix(&mut self, construct: TokenKind) {
        let token = match self.peek() {
            TokenKind::Dot => ".",
            TokenKind::LParen => "(",
            TokenKind::LBracket => "[",
            TokenKind::Question => "?",
            _ => return,
        };
        let what = match construct {
            TokenKind::LBrace => "a block",
            TokenKind::KeywordIf => "an `if`",
            TokenKind::KeywordMatch => "a `match`",
            TokenKind::KeywordContext => "a `context`",
            _ => return,
        };
        let span = self.span();
        self.templated("postfix-on-block", span)
            .bind("construct", what)
            .bind("token", token);
    }

    /// Whether what the parser is standing on could begin the next declaration,
    /// the next statement, or the end of the block it is in.
    fn starts_something(&self) -> bool {
        self.is(Punctuation::RBrace)
            || self.at_eof()
            || self.is_keyword(Keyword::Let)
            || self.is_keyword(Keyword::Context)
            || starts_declaration(self.peek())
            || starts_statement(self.peek())
    }

    /// A construct's closing delimiter, or the diagnostic that names what it
    /// was that never closed.
    ///
    /// The caret goes on the token that is not the closer and the secondary
    /// span on the opener, so the message is one a reader can act on rather
    /// than one they have to decode. Recovery then reads on as though the
    /// closer had been written, which is what keeps the delimiter count true
    /// for the rest of the file. A trial bails instead: a speculative reading
    /// that repaired itself would always win.
    #[inline]
    fn expect_close(&mut self, close: Punctuation, construct: &str, opened: Span) -> PResult<Span> {
        if self.is(close) {
            self.closed = Closed::Read;
            if let Some(seen) = &mut self.constructs {
                record_construct(seen, construct, opened);
            }
            return Ok(self.bump());
        }
        self.unclosed(close, construct, opened)
    }

    /// [`Parser::expect_close`] when the closer is not where it belongs.
    #[cold]
    #[inline(never)]
    fn unclosed(&mut self, close: Punctuation, construct: &str, opened: Span) -> PResult<Span> {
        if self.trial > 0 {
            return Err(Bail);
        }
        // The closer is late rather than absent when it is still there at this
        // construct's own depth. Skipping to it is what stops the cursor from
        // stalling on a token nothing consumes, and stalling is what turns one
        // stray token into an error on every line after it.
        let late = self.find_close(close, construct.ends_with("pattern"));
        if !self.after_an_unterminated_string() {
            self.report_unclosed(late.is_some(), close, construct, opened);
        }
        let prev = self.prev_span();
        match late {
            Some(steps) => {
                self.closed = Closed::Late;
                for _ in 0..steps {
                    self.bump();
                }
                Ok(self.bump())
            }
            None => {
                self.closed = Closed::Absent;
                Ok(prev)
            }
        }
    }

    /// The error [`Parser::unclosed`] reports: on the token in the late
    /// closer's way, or with the edit that writes an absent one.
    ///
    /// An absent closer belongs straight after the last token the construct
    /// holds, not on whatever comes next, which is often a line below. An
    /// error already on that next token is the mistake: the file stops after
    /// `==`, say, and no closer would make it read. And an error the next
    /// token causes after this one is its cascade.
    fn report_unclosed(&mut self, late: bool, close: Punctuation, construct: &str, opened: Span) {
        let token = format!("`{}`", close.text());
        let here = self.span();
        if late {
            self.templated("unclosed-delimiter", here)
                .bind("construct", construct)
                .bind("token", token.clone())
                .bind("written", token)
                .secondary_span(opened, "opened here");
            return;
        }
        let prev = self.prev_span();
        let next = (here.start, here.end);
        if self.extendable(prev).is_some() || !self.reported.contains(&next) {
            self.missing_token("unclosed-delimiter", prev, close.text())
                .bind("construct", construct)
                .bind("token", token)
                .secondary_span(opened, "opened here");
            self.reported.insert(next);
        }
    }

    /// A token missing straight after `prev`, reported there with the edit
    /// that writes it.
    ///
    /// A second token missing at the same point is part of the same mistake:
    /// `let xs = [1, 2` before the next statement lacks its `]` and then its
    /// `;`, and a file that stops short lacks every closer still open. Each
    /// adds its token to the first one's edit rather than making an error of
    /// its own, so the one fix writes all of them and the code it leaves reads.
    #[cold]
    #[inline(never)]
    fn missing_token(&mut self, code: &str, prev: Span, token: &str) -> &mut Diagnostic {
        let at = Span::point(prev.file, prev.end as usize);
        if let Some(first) = self.extendable(prev) {
            for edit in &mut first.edits {
                edit.replacement.push_str(token);
            }
            let written: String = first.edits.iter().map(|e| e.replacement.as_str()).collect();
            first.bind("written", format!("`{written}`"));
            return self.discard();
        }
        self.templated(code, at)
            .bind("written", format!("`{token}`"))
            .edit(at, token)
    }

    /// The last error, when it writes tokens straight after `prev`: a token
    /// found missing there too joins its edit. See `missing_token`.
    fn extendable(&mut self, prev: Span) -> Option<&mut Diagnostic> {
        let at = Span::point(prev.file, prev.end as usize);
        let open = self.sealed != Some((at.start, at.end));
        self.errors.last_mut().filter(|d| {
            open && d.span == at
                && d.edits.len() == 1
                && matches!(d.code.as_deref(), Some(c) if WRITTEN.contains(&c))
        })
    }

    /// How many tokens away this construct's closer is, if it is still ahead.
    ///
    /// `None` where the list really is truncated: a delimiter that closes
    /// something outside this construct, a `;` that ends the statement it is
    /// in, or end of file. Each of those means the closer was never written,
    /// and skipping past one would swallow a declaration that parses.
    fn find_close(&self, close: Punctuation, stop_at_arrow: bool) -> Option<usize> {
        let want = TokenKind::of_punctuation(close);
        let mut depth = 0i32;
        for steps in 0..MAX_CLOSE_LOOKAHEAD {
            let t = self.kind_at(self.pos.saturating_add(steps));
            if depth == 0 && t == want {
                return Some(steps);
            }
            if starts_declaration(t) && depth == 0 {
                return None;
            }
            // A template's text after a hole is the hole's `}`, so it closes
            // the hole this construct sits in, as any outer closer would.
            match t {
                TokenKind::Eof => return None,
                TokenKind::FatArrow if depth == 0 && stop_at_arrow => return None,
                TokenKind::LBrace
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::TemplateHead => {
                    depth = depth.saturating_add(1);
                }
                TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::Semi
                | TokenKind::TemplateSpan
                | TokenKind::TemplateTail
                    if depth == 0 =>
                {
                    return None;
                }
                TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::TemplateTail => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        None
    }

    /// Whether the `.` under the cursor opens the *next* match arm's pattern.
    ///
    /// A match arm ends with `,` even after a brace-terminated body, and when
    /// that comma is missing the arm before it reads on: `.Circle => 1`
    /// followed by `.Square => 4` is the field access `1.Square`, and the
    /// checker is then asked what field `Square` of `Int` is — a type error
    /// invented downstream of a syntax error, with the `match` losing an arm as
    /// well.
    ///
    /// What tells the two readings apart is the `=>`, and it has to be *this*
    /// `.`'s own arrow: `assert.isTrue(true)` followed by `.Some(x) => …` has
    /// one two tokens further on, and stopping the chain at `assert` would
    /// report a comma before a field access somebody wrote. So the shape asked
    /// for is a whole variant pattern — `.Name`, with a payload or a field list
    /// if it has one, and a guard or another alternative if it has one — and
    /// then the arrow. No expression the grammar has ends in `=>`, so nothing
    /// a person wrote can match it. A guard alone is enough too: no expression
    /// continues with `if`.
    fn arm_pattern_follows(&self) -> bool {
        let mut i = self.pos;
        // Each alternative is a variant pattern of its own, `.Name` with its
        // payload or field list, so `.A | .B(x) =>` is checked one at a time.
        loop {
            i = i.saturating_add(1);
            if self.kind_at(i) != TokenKind::Ident {
                return false;
            }
            i = i.saturating_add(1);
            match self.kind_at(i) {
                TokenKind::LParen => {
                    i = match self.past_group(i, TokenKind::RParen) {
                        Some(j) => j,
                        None => return false,
                    }
                }
                TokenKind::LBrace => {
                    i = match self.past_group(i, TokenKind::RBrace) {
                        Some(j) => j,
                        None => return false,
                    }
                }
                _ => {}
            }
            match self.kind_at(i) {
                // No expression continues with `if`, so a guard is enough to
                // say this is an arm, even one whose arrow is missing.
                TokenKind::FatArrow | TokenKind::KeywordIf => return true,
                TokenKind::Or => {}
                _ => return false,
            }
            i = i.saturating_add(1);
            match self.kind_at(i) {
                TokenKind::Dot => {}
                // `_` starts no expression, so `| _` is an alternative.
                TokenKind::Underscore => return true,
                _ => return false,
            }
        }
    }

    /// The index just past the group opening at `i`, or `None` if it does not
    /// close with `close` within the lookahead bound.
    ///
    /// `None` where the group is unclosed rather than merely long, which is
    /// the answer the caller wants: a payload without its `)` is not a payload
    /// the parser can read as one, so the `.` before it is not an arm's.
    fn past_group(&self, i: usize, close: TokenKind) -> Option<usize> {
        let mut depth = 0i32;
        for steps in 0..MAX_CLOSE_LOOKAHEAD {
            let at = i.saturating_add(steps);
            let t = self.kind_at(at);
            match t {
                TokenKind::Eof => return None,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                    depth = depth.saturating_add(1);
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                    if depth <= 0 {
                        return (t == close && depth == 0).then(|| at.saturating_add(1));
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Whether the `[` under the cursor opens a group with a `,` directly in
    /// it.
    ///
    /// `f(xs, [1, 2])` with its comma deleted is `f(xs [1, 2])`, which reads on
    /// as the index `xs[1` and then reports the index's missing `]` at the
    /// comma. The call is left with one argument, so the checker counts them
    /// and says so: a type error invented downstream of a syntax error. No
    /// index has a `,` in it, so a group that does is the array literal the
    /// author wrote, and stopping the chain before it lets `more_elements`
    /// report the one comma that is missing. Every valid index still reads as
    /// one: its `,`s are all inside a delimiter or after a `<`.
    fn opens_an_array(&self) -> bool {
        let mut depth = 0i32;
        for steps in 0..MAX_CLOSE_LOOKAHEAD {
            match self.kind_at(self.pos.saturating_add(steps)) {
                TokenKind::Comma if depth == 1 => return true,
                // Type arguments are the one place an index's own expression
                // has a `,` outside a delimiter — `xs [pick<A, B>(x)]` — and a
                // `<` can't be told from a comparison here, so it isn't an
                // array.
                TokenKind::Lt if depth == 1 => return false,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                    depth = depth.saturating_add(1);
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    if depth <= 1 {
                        return false;
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        false
    }

    /// Whether the statement the parser is in the middle of still ends with a
    /// `;` inside this block.
    ///
    /// The question a stray token raises: `assert @.equal(1, 1);` is a mistake
    /// inside a block that closes on the next line, and reading it as the
    /// block's own `}` going missing puts the caret on the `@` and the message
    /// somewhere else entirely. The `;` is what tells the two apart. A block
    /// whose next delimiter at this depth is its own `}` really may have lost
    /// one — a deleted `}` leaves `},` where a `;` never comes — and that is
    /// the reading the caller keeps.
    fn statement_ends_ahead(&self) -> bool {
        let mut depth = 0i32;
        for steps in 0..MAX_CLOSE_LOOKAHEAD {
            let t = self.kind_at(self.pos.saturating_add(steps));
            if depth == 0 && (t == TokenKind::Semi || starts_declaration(t)) {
                return t == TokenKind::Semi;
            }
            match t {
                TokenKind::Eof => return false,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                    depth = depth.saturating_add(1);
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket if depth == 0 => {
                    return false;
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        false
    }

    /// A `;` that ends a declaration or a statement, named for what it ends.
    ///
    /// Only where something that could follow a `;` is actually there. A token
    /// that could not start anything is a mistake about the token rather than
    /// about the terminator, and the catch-all names it better — `5 as U8` is
    /// a cast that does not exist, not a `let` missing its `;`.
    #[inline]
    fn expect_terminator(&mut self, construct: &str) -> PResult<Span> {
        if self.is(Punctuation::Semi) {
            return Ok(self.bump());
        }
        self.unterminated(construct)
    }

    /// [`Parser::expect_terminator`] when the `;` is not there.
    #[cold]
    #[inline(never)]
    fn unterminated(&mut self, construct: &str) -> PResult<Span> {
        if self.after_an_unterminated_string() {
            return Ok(self.prev_span());
        }
        if !self.starts_something() {
            let found = self.found();
            let span = self.span();
            self.expected(span, "`;`", &found, "write `;` here");
            return Err(Bail);
        }
        let prev = self.prev_span();
        let guessed = self.semicolon_guessed(prev);
        if guessed {
            self.guessed_at = Some(prev.end);
        }
        let d = self
            .missing_token("missing-semicolon", prev, ";")
            .bind("construct", construct);
        // After the bind, which renders the page's own fix over this one.
        if guessed {
            d.edits.clear();
            d.fix("write `;` where it ends, or delete what does not belong in it");
        }
        Ok(prev)
    }

    /// Whether where the `;` missing after `prev` goes is the parser's guess:
    /// the next statement starts on the same line. In `let x = n.foo bar` a
    /// word is as likely out of place as a `;` left out, and a `;` written
    /// there can leave code that still does not read. So the block holding it
    /// reports nothing more (see `read_block`), and the error says where a `;`
    /// goes without writing one. A `}` or the end of the file is no statement.
    fn semicolon_guessed(&self, prev: Span) -> bool {
        !self.is(Punctuation::RBrace)
            && !self.at_eof()
            && !self
                .src
                .get(prev.end as usize..self.here.start as usize)
                .unwrap_or("")
                .contains('\n')
    }

    /// The `=>` between a match arm's pattern and its body.
    ///
    /// Recovery reads the body anyway: the arrow is the only thing that was
    /// missing, and an arm whose body was thrown away costs the reader a
    /// second error about a type nobody wrote.
    fn expect_arrow(&mut self) -> PResult<()> {
        if self.eat(Punctuation::FatArrow) {
            return Ok(());
        }
        if self.after_an_unterminated_string() {
            return Err(Bail);
        }
        let prev = self.prev_span();
        let at = Span::point(prev.file, prev.end as usize);
        self.templated("missing-arrow", at).edit(at, " =>");
        if starts_expr(self.peek()) {
            Ok(())
        } else {
            Err(Bail)
        }
    }

    /// An identifier, as the span it was written at.
    ///
    /// Inside the flat tree a name *is* its span: the text is `src[span]` for
    /// every identifier the parser has ever built, so storing it costs
    /// nothing and reading it allocates nothing. This is what deletes the
    /// largest single line of the allocation budget — one `String` per
    /// identifier token, about thirty-five percent of all tokens — without
    /// interning and without hashing.
    #[inline]
    fn expect_name(&mut self) -> PResult<Span> {
        if self.peek() == TokenKind::Ident {
            return Ok(self.bump());
        }
        self.name_missing()
    }

    /// [`Parser::expect_name`] when the cursor is not on an identifier.
    #[cold]
    #[inline(never)]
    fn name_missing(&mut self) -> PResult<Span> {
        if let Some(span) = self.take_early(TokenKind::Ident) {
            return Ok(span);
        }
        if self.renamed.contains(&self.cur) {
            return Ok(self.bump());
        }
        // `fn test(...)` and `let match = ...`: a keyword where a declaration
        // names what it declares is the reserved-word mistake, and is read as
        // the name so that nothing after it is read as what the keyword opens.
        let next = self.kind_at(self.pos.saturating_add(1));
        let named = match self.kind_at(self.pos.saturating_sub(1)) {
            TokenKind::KeywordFn => matches!(next, TokenKind::LParen | TokenKind::Lt),
            TokenKind::KeywordLet => matches!(next, TokenKind::Colon | TokenKind::Eq),
            TokenKind::KeywordStruct => matches!(
                next,
                TokenKind::LParen | TokenKind::LBrace | TokenKind::Lt | TokenKind::Semi
            ),
            TokenKind::KeywordEnum | TokenKind::KeywordTrait | TokenKind::KeywordEffect => {
                matches!(next, TokenKind::LBrace | TokenKind::Lt)
            }
            TokenKind::KeywordType => matches!(next, TokenKind::Eq | TokenKind::Lt),
            // `fn f(export: Int)` and `fn(match) => ...`: a parameter, and
            // `fn f<type>`: a type parameter.
            TokenKind::LParen | TokenKind::Comma | TokenKind::Lt => matches!(
                next,
                TokenKind::Colon | TokenKind::Comma | TokenKind::RParen | TokenKind::Gt
            ),
            _ => false,
        };
        // `named` says a token came before this one.
        if named && self.at_bindable_keyword() {
            return Ok(self.reserved_name());
        }
        let found = self.found();
        let span = self.span();
        self.expected(
            span,
            "an identifier",
            &found,
            "name it: a lowerCamelCase binding, or an UpperCamelCase type",
        );
        // A stray token in front of the name is stepped over, so what the
        // declaration declares is still read. One error names the mistake, and
        // the name it hid stays in scope for the rest of the file.
        if self.stray_token() && self.kind_at(self.pos.saturating_add(1)) == TokenKind::Ident {
            self.bump();
            return Ok(self.bump());
        }
        Err(Bail)
    }

    /// The same, as the [`Name`] a declaration holds.
    fn expect_ident(&mut self) -> PResult<Name> {
        Ok(Name::new(self.expect_name()?))
    }

    /// Whether the token under the cursor is a keyword that a name can be
    /// mistaken for. `true` and `false` are values wherever they are written,
    /// so neither is taken as a name.
    fn at_bindable_keyword(&self) -> bool {
        self.peek()
            .as_keyword()
            .is_some_and(|k| !matches!(k, Keyword::True | Keyword::False))
    }

    /// The keyword under the cursor, read as the name a declaration gives it:
    /// reported once as the reserved word it is, and remembered so the file's
    /// later uses of it read as that name too.
    fn reserved_name(&mut self) -> Span {
        let span = self.span();
        let word = self.peek().as_keyword().map_or("", |w| w.text());
        self.templated("reserved-word", span)
            .bind("word", word)
            .bind("why", "it is a keyword of the language");
        if !self.renamed.contains(&self.cur) {
            self.renamed.push(self.cur);
        }
        self.bump()
    }

    /// Whether the keyword under the cursor is one this file declared a name
    /// under, used here as that name rather than opening its construct.
    ///
    /// `match (x) {` still opens a `match`, and `fn(a) => a` a lambda: only a
    /// keyword whose construct can't start here is read as the name.
    #[inline]
    fn at_renamed(&self) -> bool {
        !self.renamed.is_empty() && self.renamed_here()
    }

    /// [`Parser::at_renamed`] in a file that has renamed a keyword.
    #[cold]
    #[inline(never)]
    fn renamed_here(&self) -> bool {
        if !self.renamed.contains(&self.cur) {
            return false;
        }
        let after_parens = || {
            if self.kind_at(self.pos.saturating_add(1)) != TokenKind::LParen {
                return None;
            }
            let mut depth = 0usize;
            for i in self.pos.saturating_add(1)..self.tokens.len() {
                match self.kind_at(i) {
                    TokenKind::LParen => depth = depth.saturating_add(1),
                    TokenKind::RParen => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(self.kind_at(i.saturating_add(1)));
                        }
                    }
                    _ => {}
                }
            }
            None
        };
        let opens = match self.cur {
            TokenKind::KeywordIf | TokenKind::KeywordMatch | TokenKind::KeywordFor => {
                after_parens() == Some(TokenKind::LBrace)
            }
            TokenKind::KeywordFn => {
                matches!(after_parens(), Some(TokenKind::FatArrow | TokenKind::Colon))
            }
            TokenKind::KeywordContext => {
                self.kind_at(self.pos.saturating_add(1)) == TokenKind::LBrace
            }
            TokenKind::KeywordLet => {
                let next = self.kind_at(self.pos.saturating_add(1));
                matches!(
                    next,
                    TokenKind::Ident
                        | TokenKind::Underscore
                        | TokenKind::LParen
                        | TokenKind::LBracket
                ) || next.as_keyword().is_some()
            }
            // `export fn`, `struct Point {` and `test "name"`: what follows a
            // declaration's keyword is a keyword, a name or a string, and
            // none of those continues an expression.
            kind if starts_declaration(kind) => {
                let next = self.kind_at(self.pos.saturating_add(1));
                matches!(next, TokenKind::Ident | TokenKind::Str) || next.as_keyword().is_some()
            }
            _ => false,
        };
        !opens
    }

    /// Whether the token under the cursor is one written in front of what the
    /// production wants, rather than part of what it is reading.
    ///
    /// Three tokens, and every one of them means nothing where a name or a
    /// pattern goes. `@` and `?` are operators of other constructs; `export`
    /// modifies a declaration, and every list that admits one eats it before
    /// asking for the name — so an `export` that reaches here is misplaced.
    ///
    /// Everything else is left alone. A `:`, a `,` or a delimiter is part of
    /// the shape the construct is read against, and a keyword that opens one is
    /// the construct *ending* — stepping over either turns a mistake about the
    /// shape into a mistake about the token behind it.
    fn stray_token(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::At | TokenKind::Question | TokenKind::KeywordExport
        )
    }

    /// The token [`Parser::early`] holds, if it is the kind this production
    /// wants. Reading it consumes it: a token written one place too early is
    /// used once, where it belongs.
    fn take_early(&mut self, kind: TokenKind) -> Option<Span> {
        let i = self.take_early_at(kind)?;
        Some(self.tokens.span(i))
    }

    /// The same, as the token's index — what a literal's text is read from.
    fn take_early_at(&mut self, kind: TokenKind) -> Option<usize> {
        let i = self.early?;
        if self.tokens.kind(i) != kind {
            return None;
        }
        self.early = None;
        Some(i)
    }

    /// Whether the token held is of the kind asked for, without consuming it.
    fn early_is(&self, kind: TokenKind) -> bool {
        self.early.is_some_and(|i| self.tokens.kind(i) == kind)
    }

    /// Where that token was written, without consuming it.
    ///
    /// What a construct repaired this way starts at: an item's span has to
    /// cover the mistake reported inside it, because that is how the formatter
    /// decides which region to reproduce byte for byte.
    fn early_span(&self) -> Option<Span> {
        self.early.map(|i| self.tokens.span(i))
    }

    /// `total let = 1;`: the binding keyword and the name it binds, exchanged.
    ///
    /// The token after the `let` is what tells the two readings apart. A `let`
    /// that begins a statement of its own is followed by a pattern; this one is
    /// followed by the `:` or the `=` of the binding whose name was written in
    /// front of it, and a pattern is exactly what that is missing. So the
    /// exchange is reported once, with the edit that undoes it, and the name is
    /// held for the binding to ask for — which is what keeps it in scope for
    /// the rest of the file instead of turning every later use of it into a
    /// name nobody misspelled.
    fn exchanged_binding(&mut self) -> bool {
        if !matches!(self.peek(), TokenKind::Ident | TokenKind::KeywordCtx)
            || self.kind_at(self.pos.saturating_add(1)) != TokenKind::of_keyword(Keyword::Let)
            || !matches!(
                self.kind_at(self.pos.saturating_add(2)),
                TokenKind::Colon | TokenKind::Eq
            )
        {
            return false;
        }
        let name = self.span();
        let keyword = self.tokens.span(self.at(self.pos.saturating_add(1)));
        let written = self.slice(name);
        let found = self.found();
        let fix = format!("write `let` first: `let {written}`");
        let repaired = format!("let {written}");
        self.expected(name, "`let`", &found, fix)
            .edit(name.to(keyword), &repaired);
        self.early = Some(self.pos);
        self.bump();
        true
    }

    /// The node arenas' lengths and every scratch depth, for a rollback.
    fn save(&self) -> Save {
        Save {
            pos: self.pos,
            tree: self.tree.mark(),
            exprs: self.scratch.exprs.len(),
            pats: self.scratch.pats.len(),
            stmts: self.scratch.stmts.len(),
            arms: self.scratch.arms.len(),
            inits: self.scratch.inits.len(),
            fpats: self.scratch.fpats.len(),
            lparams: self.scratch.lparams.len(),
            parts: self.scratch.parts.len(),
            binds: self.scratch.binds.len(),
            names: self.scratch.names.len(),
            tys: self.scratch.tys.len(),
        }
    }

    fn restore(&mut self, s: Save) {
        self.tree.rewind(s.tree);
        self.scratch.exprs.truncate(s.exprs);
        self.scratch.pats.truncate(s.pats);
        self.scratch.stmts.truncate(s.stmts);
        self.scratch.arms.truncate(s.arms);
        self.scratch.inits.truncate(s.inits);
        self.scratch.fpats.truncate(s.fpats);
        self.scratch.lparams.truncate(s.lparams);
        self.scratch.parts.truncate(s.parts);
        self.scratch.binds.truncate(s.binds);
        self.scratch.tys.truncate(s.tys);
        self.scratch.names.truncate(s.names);
    }

    fn expect_string(&mut self) -> PResult<(String, Span)> {
        if self.on_an_unterminated_string() {
            return Err(Bail);
        }
        if matches!(self.peek(), TokenKind::Str) {
            let s = self.text_here().to_string();
            let span = self.bump();
            return Ok((s, span));
        }
        if let Some(i) = self.take_early_at(TokenKind::Str) {
            let text = self.tree.str_at(self.tokens.literal(i));
            return Ok((text.to_string(), self.tokens.span(i)));
        }
        let found = self.found();
        let span = self.span();
        self.expected(
            span,
            "a string literal",
            &found,
            "quote it, as in `\"core/list\"`",
        );
        // A stray token in front of the path, stepped over: the import still
        // names what it imports, so the names it binds stay in scope. Not onto
        // a string with no closing quote, which holds the rest of its line
        // rather than a path.
        if self.stray_token()
            && self.kind_at(self.pos.saturating_add(1)) == TokenKind::Str
            && !self
                .tokens
                .is_unterminated(self.at(self.pos.saturating_add(1)))
        {
            self.bump();
            let s = self.text_here().to_string();
            let span = self.bump();
            return Ok((s, span));
        }
        Err(Bail)
    }

    /// One level deeper. Inlined with its refusal out of line, for the reason
    /// the `expect` family is: it runs on every expression, type, pattern and
    /// block, and refuses almost never.
    #[inline]
    fn enter(&mut self) -> PResult<()> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH {
            return self.refuse("expression-too-deep");
        }
        Ok(())
    }

    #[inline]
    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// One more link in a chain being built without recursion, `links` being
    /// how many this loop has taken so far. See [`MAX_CHAIN`].
    #[inline]
    fn link(&mut self, links: u32) -> PResult<()> {
        if self.chain.saturating_add(links) > MAX_CHAIN {
            return self.refuse("chain-too-long");
        }
        Ok(())
    }

    /// A budget ran out: `code` at the cursor, and bail.
    #[cold]
    #[inline(never)]
    fn refuse(&mut self, code: &str) -> PResult<()> {
        let span = self.span();
        self.templated(code, span);
        Err(Bail)
    }

    /// The same budget, for the two chains that are built by recursing.
    fn chain_in(&mut self) -> PResult<()> {
        self.chain = self.chain.saturating_add(1);
        self.link(0)
    }

    fn chain_out(&mut self) {
        self.chain = self.chain.saturating_sub(1);
    }

    // -- recovery -----------------------------------------------------------

    /// How many delimiters the tokens from `from` to here left open.
    ///
    /// A production that bailed stopped inside the delimiters it had opened,
    /// so a sync that started at depth zero would read their closers as an
    /// outer construct's and be off by one for the rest of the file. This is
    /// walked once per recovery, which is rare, over the tokens of one
    /// construct.
    fn open_delimiters_since(&self, from: usize) -> i32 {
        self.open_since(from, false)
    }

    /// The same, counting braces only — what [`Parser::sync_item`] tracks. A
    /// declaration's parentheses do not survive it, so counting them would
    /// send the sync past the body and swallow the next declaration.
    fn open_braces_since(&self, from: usize) -> i32 {
        self.open_since(from, true)
    }

    fn open_since(&self, from: usize, braces_only: bool) -> i32 {
        let mut depth = 0i32;
        for i in from..self.pos {
            match self.kind_at(i) {
                TokenKind::LBrace => depth = depth.saturating_add(1),
                TokenKind::RBrace => depth = depth.saturating_sub(1),
                TokenKind::LParen | TokenKind::LBracket if !braces_only => {
                    depth = depth.saturating_add(1);
                }
                TokenKind::RParen | TokenKind::RBracket if !braces_only => {
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }
        depth.max(0)
    }

    /// Skip to the start of something that could begin a new item.
    fn sync_item(&mut self, mut depth: i32) {
        loop {
            match self.peek() {
                TokenKind::Eof => return,
                TokenKind::LBrace => {
                    depth = depth.saturating_add(1);
                    self.bump();
                }
                TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                    if depth <= 0 {
                        return;
                    }
                }
                TokenKind::Semi if depth <= 0 => {
                    self.bump();
                    return;
                }
                TokenKind::KeywordFrom
                | TokenKind::KeywordExport
                | TokenKind::KeywordFn
                | TokenKind::KeywordLemma
                | TokenKind::KeywordStruct
                | TokenKind::KeywordEnum
                | TokenKind::KeywordType
                | TokenKind::KeywordConst
                | TokenKind::KeywordTrait
                | TokenKind::KeywordEffect
                | TokenKind::KeywordImpl
                | TokenKind::KeywordDerive
                | TokenKind::KeywordTest
                | TokenKind::KeywordRefinement
                    if depth <= 0 =>
                {
                    return;
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// Skip to the end of the current statement: past its `;`, with the proof
    /// of reading it, or to the `}` or the end of the file it stops at.
    fn sync_stmt(&mut self, mut depth: i32) -> Option<Consumed> {
        loop {
            match self.peek() {
                TokenKind::Eof => return None,
                TokenKind::Semi if depth <= 0 => return Some(self.take().1),
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                    depth = depth.saturating_add(1);
                    self.bump();
                }
                TokenKind::RBrace if depth <= 0 => return None,
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    // -- module -------------------------------------------------------------

    fn module(&mut self) -> Module {
        // A declaration is about forty tokens in every corpus measured — 41 in
        // `mixed` — so this is one allocation for the list, a tenth over,
        // rather than a doubling per power of two. An item is a whole
        // declaration now, not a pointer to one, so a doubling copies it.
        let mut items = Vec::with_capacity(self.last / 37);
        while !self.at_eof() {
            let save = self.save();
            let _read: Consumed = match self.item() {
                Declared::Read(Ok(item), read) => {
                    items.push(item);
                    read
                }
                Declared::Read(Err(Bail), read) => {
                    let from = self.tokens.span(save.pos);
                    let depth = self.open_braces_since(save.pos);
                    self.restore(save);
                    self.sync_item(depth);
                    items.push(Item::Error(from.to(self.prev_span())));
                    read
                }
                Declared::Stray => {
                    let from = self.tokens.span(save.pos);
                    self.restore(save);
                    let read = self.skip_stray();
                    items.push(Item::Error(from.to(self.prev_span())));
                    read
                }
            };
            // A token held for a production that never asked for it belongs to
            // the declaration it was written in and to nothing after it.
            self.early = None;
        }
        Module {
            items,
            docs: Docs::default(),
            tree: std::mem::take(&mut self.tree),
            stranded_docs: Vec::new(),
            lexical: None,
            trivia: None,
        }
    }

    /// One declaration, read from its keyword on.
    ///
    /// The keyword is read here rather than by the production it opens, so the
    /// token this declaration reads first is in hand whether the rest of it
    /// reads or not.
    fn item(&mut self) -> Declared {
        let docs = self.docs();
        let start = self.span();
        let exchanged = self.exchanged_head();

        if self.is_keyword(Keyword::From) {
            return self.declared(|p, keyword| p.import_or_reexport(keyword));
        }
        if self.is_keyword(Keyword::Impl) {
            return self.declared(|p, keyword| Ok(Item::Impl(p.impl_decl(docs, keyword)?)));
        }
        if self.is_keyword(Keyword::Derive) {
            return self.declared(|p, keyword| Ok(Item::Derive(p.derive_decl(keyword)?)));
        }
        if self.is_keyword(Keyword::Test) {
            return self.declared(|p, keyword| Ok(Item::Test(p.test_decl(docs, keyword)?)));
        }
        if self.is_keyword(Keyword::Refinement) {
            return self
                .declared(|p, keyword| Ok(Item::Refinement(p.refinement_decl(docs, keyword)?)));
        }

        let export_at = self.is_keyword(Keyword::Export).then(|| self.span());
        let export = self.take_keyword(Keyword::Export);
        let exported = export.is_some() || self.export_after_the_keyword();
        // `SEED let: Int = 7;` — the binding keyword and its name, exchanged.
        // The declaration is read as what it says, so it declares `SEED`.
        if self.exchanged_binding() {
            return self.declared(|p, _| Ok(Item::Let(p.let_decl(exported, docs, start)?)));
        }
        let read = exchanged.or(export);
        let keyword = self.peek().as_keyword();
        match keyword {
            Some(Keyword::Fn) => {
                self.declared(|p, _| Ok(Item::Fn(p.fn_decl(exported, docs, start)?)))
            }
            Some(Keyword::Lemma) => {
                self.declared(|p, _| Ok(Item::Fn(p.lemma_decl(exported, docs, start)?)))
            }
            Some(Keyword::Struct) => {
                self.declared(|p, _| Ok(Item::Struct(p.struct_decl(exported, docs, start)?)))
            }
            Some(Keyword::Enum) => {
                self.declared(|p, _| Ok(Item::Enum(p.enum_decl(exported, docs, start)?)))
            }
            Some(Keyword::Type) => {
                self.declared(|p, _| Ok(Item::TypeAlias(p.type_alias(exported, docs, start)?)))
            }
            Some(Keyword::Let) => {
                self.declared(|p, _| Ok(Item::Let(p.let_decl(exported, docs, start)?)))
            }
            // The old spelling: reported at the keyword with the edit that
            // replaces it, then read on, so one error names the whole mistake.
            Some(Keyword::Const) => self.declared(|p, keyword| {
                p.templated("const-declaration", keyword)
                    .edit(keyword, "let");
                Ok(Item::Let(p.let_decl(exported, docs, start)?))
            }),
            Some(Keyword::Trait) => {
                self.declared(|p, _| Ok(Item::Trait(p.trait_decl(exported, docs, start, false)?)))
            }
            Some(Keyword::Effect) => {
                self.declared(|p, _| Ok(Item::Trait(p.trait_decl(exported, docs, start, true)?)))
            }
            Some(Keyword::Context) => {
                self.declared(|p, _| Ok(Item::Context(p.context_decl(exported, docs, start)?)))
            }
            // `from "..." export { ... }` after a stray `export`: an unexported
            // `from` was read as an import before the `export` was looked for.
            Some(Keyword::From) => {
                let span = self.span();
                self.templated("leading-export", span);
                Declared::failed(read)
            }
            // `export impl` and `export derive`: neither is exported, so the
            // `export` is reported and the declaration read as if it weren't
            // there.
            // Only after an `export`: without one, both returned above.
            Some(word @ (Keyword::Impl | Keyword::Derive)) => {
                let keyword = self.span();
                let at = export_at.unwrap_or(keyword);
                let through_the_gap = Span {
                    file: at.file,
                    start: at.start,
                    end: keyword.start,
                };
                let (name, article) = match word {
                    Keyword::Impl => ("impl", "an"),
                    _ => ("derive", "a"),
                };
                self.templated("exported-impl", at)
                    .bind("keyword", name)
                    .bind("article", article)
                    .edit(through_the_gap, "");
                match word {
                    Keyword::Impl => {
                        self.declared(|p, keyword| Ok(Item::Impl(p.impl_decl(docs, keyword)?)))
                    }
                    _ => self.declared(|p, keyword| Ok(Item::Derive(p.derive_decl(keyword)?))),
                }
            }
            _ => {
                let found = self.found();
                let span = self.span();
                self.expected(
                    span,
                    "a declaration",
                    &found,
                    "start it with one of `from` `export` `fn` `struct` `enum` `type` `let` \
                     `trait` `effect` `impl` `derive` `context` `test` — a module is a list of \
                     declarations, with no statements between them",
                );
                Declared::failed(read)
            }
        }
    }

    /// The declaration `read` reads, from the keyword under the cursor on.
    fn declared(&mut self, read: impl FnOnce(&mut Self, Span) -> PResult<Item>) -> Declared {
        let (keyword, consumed) = self.take();
        Declared::Read(read(self, keyword), consumed)
    }

    /// Past a token no declaration starts with, and on to the next one.
    ///
    /// What [`Parser::sync_item`] does from a token it never stops at, with
    /// that token read first.
    fn skip_stray(&mut self) -> Consumed {
        let kind = self.peek();
        let (_, read) = self.take();
        match kind {
            TokenKind::LBrace => self.sync_item(1),
            TokenKind::RBrace | TokenKind::Semi => {}
            _ => self.sync_item(0),
        }
        read
    }

    /// `fn export one()`: a declaration's keyword and the `export` it carries,
    /// exchanged.
    ///
    /// `export` modifies the declaration it is written on, so a keyword with an
    /// `export` and a name behind it is that pair the wrong way round. It is
    /// reported once, at the `export`, with the edit that swaps them; the
    /// declaration is then read as an exported one, and [`Parser::expect_name`]
    /// steps over the `export` when it asks for the name.
    /// `"core/list" from import * as list;`: the keyword that opens a
    /// declaration, written one token late.
    ///
    /// A declaration begins with its keyword, so a token that cannot start one
    /// with a keyword that can right behind it is that pair exchanged. The
    /// exchange is reported once, with the edit that undoes it, and the token
    /// is held for the declaration to ask for — an import's path, a `test`'s
    /// name, an `impl`'s type, a `derive`'s first trait. What the declaration
    /// binds is then read from what was written, rather than lost with it.
    ///
    /// `let` is not in this list: the binding keyword and its name have a
    /// repair of their own, which names the keyword the fix asks for.
    ///
    /// Three things keep this off an ordinary stray token. The token has to be
    /// the one that keyword's head opens with, that head has to be *missing*
    /// it — `extra fn g()` is a stray word in front of a `fn` whose name is
    /// right where it belongs — and the two have to be written side by side. A
    /// `@` on a line of its own with a `fn` under it is a stray token between
    /// declarations, and calling it an exchange would repair something nobody
    /// wrote.
    fn exchanged_head(&mut self) -> Option<Consumed> {
        let keyword = self.kind_at(self.pos.saturating_add(1));
        if !head_takes(keyword, self.peek())
            || head_takes(keyword, self.kind_at(self.pos.saturating_add(2)))
        {
            return None;
        }
        let early = self.span();
        let at = self.tokens.span(self.at(self.pos.saturating_add(1)));
        if self
            .src
            .get(early.end as usize..at.start as usize)
            .is_none_or(|gap| gap.contains('\n'))
        {
            return None;
        }
        let written = self.slice(at);
        let found = self.found();
        let want = format!("`{written}`");
        let fix = format!("write {want} first: `{written} {}`", self.slice(early));
        let repaired = format!("{written} {}", self.slice(early));
        self.expected(early, &want, &found, fix)
            .edit(early.to(at), &repaired);
        self.early = Some(self.pos);
        Some(self.take().1)
    }

    fn export_after_the_keyword(&mut self) -> bool {
        if self.peek().as_keyword().is_none()
            || self.kind_at(self.pos.saturating_add(1)) != TokenKind::KeywordExport
            || self.kind_at(self.pos.saturating_add(2)) != TokenKind::Ident
        {
            return false;
        }
        let keyword = self.span();
        let export = self.tokens.span(self.at(self.pos.saturating_add(1)));
        let written = self.slice(keyword);
        let found = self.tokens.describe(self.at(self.pos.saturating_add(1)));
        let fix = format!("write `export` before `{written}`");
        let repaired = format!("export {written}");
        self.expected(export, "an identifier", &found, fix)
            .edit(keyword.to(export), &repaired);
        true
    }

    fn import_or_reexport(&mut self, keyword: Span) -> PResult<Item> {
        // The token written before the keyword is where this declaration
        // starts: an item's span has to cover the mistake reported inside it.
        let early = self.early_span();
        let start = early.unwrap_or(keyword);
        let (path, path_span) = self.expect_string()?;

        if self.eat_keyword(Keyword::Export) {
            let open = self.expect(Punctuation::LBrace)?;
            let specs = self.import_specs(Punctuation::RBrace)?;
            self.expect_close(Punctuation::RBrace, "re-export list", open)?;
            let end = self.expect_terminator("a re-export declaration")?;
            return Ok(Item::ReExport(ReExport {
                path,
                path_span,
                specs,
                span: start.to(end),
            }));
        }

        self.expect_keyword(Keyword::Import)?;
        let clause = if self.eat(Punctuation::Star) {
            // A namespace import must be named. Bare `import *` is not
            // derivable from the grammar, and the diagnostic says so.
            if !self.is_keyword(Keyword::As) {
                let span = self.prev_span();
                self.templated("unnamed-namespace-import", span);
                return Err(Bail);
            }
            self.bump();
            ImportClause::Namespace(self.expect_ident()?)
        } else {
            let open = self.expect(Punctuation::LBrace)?;
            let specs = self.import_specs(Punctuation::RBrace)?;
            self.expect_close(Punctuation::RBrace, "import list", open)?;
            ImportClause::Named(specs)
        };
        let end = self.expect_terminator("an import declaration")?;
        Ok(Item::Import(Import {
            path,
            path_span,
            clause,
            span: start.to(end),
        }))
    }

    fn import_specs(&mut self, close: Punctuation) -> PResult<List<ImportSpec>> {
        let start = self.tree.len_of::<ImportSpec>();
        while !self.list_ended(close) {
            let name = self.expect_ident()?;
            let alias = if self.eat_keyword(Keyword::As) {
                Some(self.expect_ident()?)
            } else {
                None
            };
            let span = name
                .span
                .to(alias.as_ref().map(|a| a.span).unwrap_or(name.span));
            self.tree.add(ImportSpec { name, alias, span });
            if !self.more_elements(close, "an import name", starts_name) {
                break;
            }
        }
        Ok(self.tree.since(start))
    }

    // -- declarations -------------------------------------------------------

    fn generic_params(&mut self) -> PResult<List<GenericParam>> {
        if !self.is(Punctuation::Lt) {
            return Ok(List::default());
        }
        let open = self.bump();
        let start = self.tree.len_of::<GenericParam>();
        if self.empty_angles(open, "generic parameter list") {
            return Ok(self.tree.since(start));
        }
        while !self.list_ended(Punctuation::Gt) {
            let name = self.expect_ident()?;
            let base = self.scratch.tys.len();
            if self.eat(Punctuation::Colon) {
                loop {
                    let b = self.named_type()?;
                    self.scratch.tys.push(b);
                    if !self.eat(Punctuation::Plus) {
                        break;
                    }
                }
            }
            let bounds = self.tree.push_tkids(since(&self.scratch.tys, base));
            self.scratch.tys.truncate(base);
            let span = name.span.to(self.prev_span());
            self.tree.add(GenericParam { name, bounds, span });
            if !self.more_elements(Punctuation::Gt, "a generic parameter", starts_name) {
                break;
            }
        }
        self.expect_close(Punctuation::Gt, "generic parameter list", open)?;
        Ok(self.tree.since(start))
    }

    fn params(&mut self) -> PResult<List<Param>> {
        let at = self.tree.len_of::<Param>();
        let mut first = true;
        while !self.list_ended(Punctuation::RParen) {
            // `fn one(: Int`: no parameter starts with `:`, so this is the
            // return type's, and the list's `)` is what went missing.
            if first && self.is(Punctuation::Colon) {
                break;
            }
            let start = self.span();
            let (kind, name) = if self.is_keyword(Keyword::SelfValue) {
                let span = self.bump();
                (ParamKind::SelfParam, Name::new(span))
            } else if self.is_keyword(Keyword::Ctx) {
                let span = self.bump();
                (ParamKind::CtxParam, Name::new(span))
            } else {
                (ParamKind::Normal, self.expect_ident()?)
            };
            if kind == ParamKind::SelfParam && !first {
                self.templated("self-not-first", name.span)
                    .bind("position", "a function's first parameter");
            }
            // `self` writes no type: the `impl` head, or the trait's
            // implementing type, is the one it could have.
            let (ty, span) = if kind == ParamKind::SelfParam {
                (NONE, start.to(self.self_annotation()?))
            } else {
                self.expect(Punctuation::Colon)?;
                let ty = self.ty()?;
                (ty.0, start.to(self.tree.type_span(ty)))
            };
            self.tree.add(Param {
                kind,
                name,
                ty,
                span,
            });
            first = false;
            if !self.more_elements(Punctuation::RParen, "a function parameter", starts_param) {
                break;
            }
        }
        Ok(self.tree.since(at))
    }

    /// The old `self: Type` form. It is read and discarded, so that one error
    /// names the whole mistake and the rest of the signature is read for what
    /// it says. Returns the span the parameter ends at.
    fn self_annotation(&mut self) -> PResult<Span> {
        let keyword = self.prev_span();
        if !self.is(Punctuation::Colon) {
            return Ok(keyword);
        }
        // Read on trial first. `fn area(self: Int;` is a signature whose `)`
        // is missing, and its `: Int` is the *return* type — so committing to
        // the old form there would report a mistake nobody made and offer an
        // edit that deletes an annotation that is right. The form is the old
        // one only where the parameter list goes on or ends after it.
        let pos = self.pos;
        let depth = self.depth;
        let save = self.save();
        self.trial = self.trial.saturating_add(1);
        self.bump();
        let parsed = self.ty();
        self.trial = self.trial.saturating_sub(1);
        self.depth = depth;
        let annotated =
            parsed.is_ok() && (self.is(Punctuation::Comma) || self.is(Punctuation::RParen));
        self.restore(save);
        self.seek(pos);
        if !annotated {
            // `fn area(self: 1): Int` has a `)` ahead: the `: ...` is an
            // invalid annotation on `self`, not a missing `)` before a return type.
            if let Some(steps) = self.find_close(Punctuation::RParen, false) {
                let colon = self.bump();
                let mut end = colon;
                for _ in 1..steps {
                    if self.is(Punctuation::Comma) {
                        break;
                    }
                    end = self.bump();
                }
                self.templated("typed-self", colon.to(end))
                    .edit(keyword.to(end), "self");
                return Ok(end);
            }
            return Ok(keyword);
        }
        let colon = self.bump();
        // The trial read this type with every closer required, and the real
        // reading only repairs more, so it reads it too.
        let ty = self.ty()?;
        let end = self.tree.type_span(ty);
        self.templated("typed-self", colon.to(end))
            .edit(keyword.to(end), "self");
        Ok(end)
    }

    /// The old per-variant `export`. The edit reaches from the keyword to the
    /// name, so the space after `export` goes with it however wide it was.
    fn variant_export(&mut self, keyword: Span, name: Span) {
        let through_the_gap = Span {
            file: keyword.file,
            start: keyword.start,
            end: name.start,
        };
        self.templated("variant-export", keyword)
            .edit(through_the_gap, "");
    }

    /// True when the next token begins a function contract clause.
    fn starts_fn_contract(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::KeywordRequires
                | TokenKind::KeywordEnsures
                | TokenKind::KeywordRecurses
                | TokenKind::KeywordTerminates
        ) || (self.peek() == TokenKind::Ident
            && matches!(self.slice(self.span()), "decreases" | "onCrash"))
    }

    /// Parse zero or more function contract clauses (`requires`, `ensures`,
    /// `decreases`, `recurses`, `terminates`) after the return type and before `{` or `;`.
    #[cold]
    #[inline(never)]
    fn fn_contracts(&mut self) -> PResult<u32> {
        let at = self.tree.len_of::<Contract>();
        loop {
            let start = self.span();
            let mut name = None;
            let kind = match self.peek() {
                TokenKind::KeywordRequires => {
                    self.bump();
                    if self.peek() == TokenKind::Ident {
                        name = Some(self.expect_ident()?);
                    }
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    self.expect_close(Punctuation::RParen, "`requires` clause", open)?;
                    ContractKind::Requires(expr)
                }
                TokenKind::KeywordEnsures => {
                    self.bump();
                    if self.peek() == TokenKind::Ident {
                        name = Some(self.expect_ident()?);
                    }
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    self.expect_close(Punctuation::RParen, "`ensures` clause", open)?;
                    ContractKind::Ensures(expr)
                }
                TokenKind::Ident if self.slice(self.span()) == "decreases" => {
                    self.bump();
                    if self.peek() == TokenKind::Ident {
                        name = Some(self.expect_ident()?);
                    }
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    self.expect_close(Punctuation::RParen, "`decreases` clause", open)?;
                    ContractKind::Decreases(expr)
                }
                TokenKind::Ident if self.slice(self.span()) == "onCrash" => {
                    self.bump();
                    if self.peek() == TokenKind::Ident {
                        name = Some(self.expect_ident()?);
                    }
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    self.expect_close(Punctuation::RParen, "`onCrash` clause", open)?;
                    ContractKind::OnCrash(expr)
                }
                TokenKind::KeywordRecurses => {
                    self.bump();
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    let dir_span = self.span();
                    let dir_name = self.expect_ident()?;
                    let dir = match self.slice(dir_name.span) {
                        "increases" => RecurseDir::Increases,
                        "decreases" => RecurseDir::Decreases,
                        found => {
                            let found = found.to_string();
                            self.expected(
                                dir_span,
                                "`increases` or `decreases`",
                                format!("`{found}`"),
                                "write `increases` or `decreases` after the expression in `recurses (...)`",
                            );
                            return Err(Bail);
                        }
                    };
                    self.expect_close(Punctuation::RParen, "`recurses` clause", open)?;
                    ContractKind::Recurses { expr, dir }
                }
                TokenKind::KeywordTerminates => {
                    self.bump();
                    let open = self.expect(Punctuation::LParen)?;
                    let expr = self.expr()?;
                    self.expect_close(Punctuation::RParen, "`terminates` clause", open)?;
                    ContractKind::Terminates(expr)
                }
                _ => break,
            };
            let span = start.to(self.prev_span());
            self.tree.add(Contract { kind, name, span });
        }
        let list = self.tree.since::<Contract>(at);
        Ok(self.tree.push_contract_list(list))
    }

    /// From after the `fn`, which the caller has read.
    fn fn_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<FnDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LParen)?;
        let params = self.params()?;
        self.expect_close(Punctuation::RParen, "parameter list", open)?;
        // The return type annotation is required on every top-level `fn`
        // (SPEC 9), which is what keeps inference local to a body.
        self.expect(Punctuation::Colon)?;
        let ret = self.ty()?;
        let contracts = if self.is(Punctuation::LBrace) || self.is(Punctuation::Semi) {
            NONE
        } else if self.starts_fn_contract() {
            self.fn_contracts()?
        } else {
            NONE
        };

        let body = if self.is(Punctuation::LBrace) {
            Some(self.block("function body")?)
        } else if self.is(Punctuation::Semi) {
            if !self.allow_bodyless {
                let span = self.span();
                let n = self.slice(name.span).to_string();
                self.templated("missing-body", span).bind("name", n);
            }
            self.bump();
            None
        } else {
            let found = self.found();
            let span = self.span();
            self.expected(
                span,
                "a function body",
                &found,
                "write `{ ... }` after the return type",
            );
            return Err(Bail);
        };
        let span = start.to(self.prev_span());
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            contracts,
            body,
            exported,
            is_lemma: false,
            span,
            docs,
        })
    }

    /// From after `lemma`, which the caller has read.
    fn lemma_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<FnDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LParen)?;
        let params = self.params()?;
        self.expect_close(Punctuation::RParen, "parameter list", open)?;
        let ret = self
            .tree
            .push_type(TypeKind::Unit, [0; 4], self.prev_span());
        let contracts = if self.is(Punctuation::LBrace) {
            NONE
        } else if self.starts_fn_contract() {
            self.fn_contracts()?
        } else {
            NONE
        };
        let body = if self.is(Punctuation::LBrace) {
            Some(self.block("lemma body")?)
        } else {
            let found = self.found();
            let span = self.span();
            self.expected(
                span,
                "a lemma body",
                &found,
                "write `{ ... }` after the lemma header",
            );
            return Err(Bail);
        };
        let span = start.to(self.prev_span());
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            contracts,
            body,
            exported,
            is_lemma: true,
            span,
            docs,
        })
    }

    /// `MethodSig` inside a trait or effect: no body, terminated with `;`.
    fn method_sig(&mut self) -> PResult<FnDecl> {
        let docs = self.docs();
        let start = self.span();
        self.expect_keyword(Keyword::Fn)?;
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LParen)?;
        let params = self.params()?;
        self.expect_close(Punctuation::RParen, "parameter list", open)?;
        self.expect(Punctuation::Colon)?;
        let ret = self.ty()?;
        let end = self.expect_terminator("a method signature")?;
        Ok(FnDecl {
            name,
            generics,
            params,
            ret,
            contracts: NONE,
            body: None,
            exported: false,
            is_lemma: false,
            span: start.to(end),
            docs,
        })
    }

    fn struct_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<StructDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;

        let (body, invariants) = if self.is(Punctuation::LParen) {
            let open = self.bump();
            // Tuple struct. Fields carry the same `export` marker.
            let at = self.tree.len_of::<TupleField>();
            while !self.list_ended(Punctuation::RParen) {
                let fstart = self.span();
                let fexported = self.eat_keyword(Keyword::Export);
                let ty = self.ty()?;
                self.tree.add(TupleField {
                    exported: fexported,
                    ty,
                    span: fstart.to(self.prev_span()),
                });
                if !self.more_elements(
                    Punctuation::RParen,
                    "a tuple-struct field",
                    starts_tuple_field,
                ) {
                    break;
                }
            }
            self.expect_close(Punctuation::RParen, "tuple-struct field list", open)?;
            // Tuple-struct declarations are terminated with `;`; record-struct
            // declarations are not.
            self.expect_terminator("a `struct` declaration")?;
            (StructBody::Tuple(self.tree.since(at)), List::default())
        } else {
            let open = self.expect(Punctuation::LBrace)?;
            let (fields, invariants) = self.struct_members(Punctuation::RBrace, open)?;
            self.expect_close(Punctuation::RBrace, "`struct` body", open)?;
            (StructBody::Record(fields), invariants)
        };
        let span = start.to(self.prev_span());
        Ok(StructDecl {
            name,
            generics,
            body,
            invariants,
            exported,
            span,
            docs,
            recovered: self.closed == Closed::Absent,
        })
    }

    /// A record struct's members: fields and optional `invariant (...)` clauses.
    fn struct_members(
        &mut self,
        close: Punctuation,
        open: Span,
    ) -> PResult<(List<FieldDecl>, List<Invariant>)> {
        let fields_at = self.tree.len_of::<FieldDecl>();
        let mut invs_at: Option<u32> = None;
        while !self.list_ended(close) && !self.declaration_follows(TokenKind::Ident, open) {
            let docs = self.docs();
            let start = self.span();
            let what = if self.peek() == TokenKind::KeywordInvariant {
                self.parse_struct_invariant(start, false, &mut invs_at)?;
                "a struct invariant"
            } else if self.peek() == TokenKind::Ident
                && self.slice(self.span()) == "transition"
                && self.kind_at(self.pos.saturating_add(1)) == TokenKind::LParen
            {
                self.parse_struct_invariant(start, true, &mut invs_at)?;
                "a struct transition"
            } else {
                let exported = self.eat_keyword(Keyword::Export);
                let ghost = if self.tree.text(self.here) == "ghost"
                    && self.kind_at(self.pos.saturating_add(1)) == TokenKind::Ident
                {
                    self.bump();
                    true
                } else {
                    false
                };
                let name = self.expect_ident()?;
                self.expect(Punctuation::Colon)?;
                let ty = self.ty()?;
                self.tree.add(FieldDecl {
                    exported,
                    ghost,
                    name,
                    ty,
                    span: start.to(self.prev_span()),
                    docs,
                });
                "a record field"
            };
            if !self.more_elements(close, what, starts_struct_member) {
                break;
            }
        }
        let invs = match invs_at {
            Some(at) => self.tree.since(at),
            None => List::default(),
        };
        Ok((self.tree.since(fields_at), invs))
    }

    #[cold]
    #[inline(never)]
    fn parse_struct_invariant(
        &mut self,
        start: Span,
        is_transition: bool,
        invs_at: &mut Option<u32>,
    ) -> PResult<()> {
        self.bump();
        let _ = invs_at.get_or_insert_with(|| self.tree.len_of::<Invariant>());
        let lparen = self.expect(Punctuation::LParen)?;
        let expr = self.expr()?;
        let what = if is_transition {
            "`transition` clause"
        } else {
            "`invariant` clause"
        };
        self.expect_close(Punctuation::RParen, what, lparen)?;
        self.tree.add(Invariant {
            is_transition,
            expr,
            span: start.to(self.prev_span()),
        });
        Ok(())
    }

    /// A variant's record payload fields take the enum's visibility, so writing
    /// `export` on one is the `variant-export` error.
    fn field_decls(&mut self, close: Punctuation, open: Span) -> PResult<List<FieldDecl>> {
        let at = self.tree.len_of::<FieldDecl>();
        while !self.list_ended(close) && !self.declaration_follows(TokenKind::Ident, open) {
            let docs = self.docs();
            let start = self.span();
            let keyword = if self.is_keyword(Keyword::Export) {
                Some(self.bump())
            } else {
                None
            };
            let name_start = self.span();
            let name = self.expect_ident()?;
            if let Some(keyword) = keyword {
                self.variant_export(keyword, name_start);
            }
            self.expect(Punctuation::Colon)?;
            let ty = self.ty()?;
            self.tree.add(FieldDecl {
                exported: false,
                ghost: false,
                name,
                ty,
                span: start.to(self.prev_span()),
                docs,
            });
            if !self.more_elements(close, "a variant payload field", starts_field) {
                break;
            }
        }
        Ok(self.tree.since(at))
    }

    fn enum_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<EnumDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LBrace)?;
        let at = self.tree.len_of::<Variant>();
        let mut recovered = false;
        while !self.list_ended(Punctuation::RBrace)
            && !self.declaration_follows(TokenKind::Ident, open)
        {
            let before = self.pos;
            let save = self.save();
            match self.variant() {
                Ok(v) => self.tree.add(v),
                // A variant that did not read is skipped to the next one, and
                // the `enum` still declares its name and the variants around
                // it. Abandoning the declaration at its first mistake lost the
                // type for the whole file, so one mistake in one variant
                // became an error at every use of the type.
                Err(Bail) => {
                    recovered = true;
                    let depth = self.open_delimiters_since(save.pos);
                    self.restore(save);
                    // The same walk an arm makes: to the `,` before the next
                    // element, or to the closer, consuming neither.
                    self.sync_match_arm(depth);
                }
            }
            if self.pos == before {
                self.bump();
            }
            if !self.more_elements(Punctuation::RBrace, "an enum variant", starts_field) {
                break;
            }
        }
        // A body that lost a variant to recovery has already said what went
        // wrong. A `}` missing after that is the same mistake reaching the end
        // of the list — the variant that did not read is usually the one that
        // took the brace — so it is taken as read rather than reported as a
        // second thing to fix.
        if !recovered || self.is(Punctuation::RBrace) {
            self.expect_close(Punctuation::RBrace, "`enum`", open)?;
            recovered |= self.closed == Closed::Absent;
        }
        let span = start.to(self.prev_span());
        let variants = self.tree.since(at);
        Ok(EnumDecl {
            name,
            generics,
            variants,
            exported,
            span,
            docs,
            recovered,
        })
    }

    /// One variant: its name, and the payload it carries.
    fn variant(&mut self) -> PResult<Variant> {
        let vdocs = self.docs();
        let vstart = self.span();
        let keyword = if self.is_keyword(Keyword::Export) {
            Some(self.bump())
        } else {
            None
        };
        let name_start = self.span();
        let vname = self.expect_ident()?;
        if let Some(keyword) = keyword {
            self.variant_export(keyword, name_start);
        }
        let payload = if self.is(Punctuation::LParen) {
            let open = self.bump();
            let base = self.scratch.tys.len();
            while !self.list_ended(Punctuation::RParen) {
                let t = self.ty()?;
                self.scratch.tys.push(t);
                if !self.more_elements(Punctuation::RParen, "a variant payload field", starts_type)
                {
                    break;
                }
            }
            self.expect_close(Punctuation::RParen, "variant payload", open)?;
            let tys = self.tree.push_tkids(since(&self.scratch.tys, base));
            self.scratch.tys.truncate(base);
            VariantPayload::Tuple(tys)
        } else if self.is(Punctuation::LBrace) {
            let open = self.bump();
            let fields = self.field_decls(Punctuation::RBrace, open)?;
            self.expect_close(Punctuation::RBrace, "variant field list", open)?;
            VariantPayload::Record(fields)
        } else {
            VariantPayload::None
        };
        Ok(Variant {
            name: vname,
            payload,
            span: vstart.to(self.prev_span()),
            docs: vdocs,
        })
    }

    fn type_alias(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<TypeAliasDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        self.expect(Punctuation::Eq)?;
        let ty = self.ty()?;
        let end = self.expect_terminator("a type alias")?;
        Ok(TypeAliasDecl {
            name,
            generics,
            ty,
            exported,
            span: start.to(end),
            docs,
        })
    }

    /// Everything after the binding keyword, so that the `const` spelling can
    /// be reported and then read as what it means.
    fn let_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<LetDecl> {
        let name = self.expect_ident()?;
        self.expect(Punctuation::Colon)?;
        let ty = self.ty()?;
        self.expect(Punctuation::Eq)?;
        let value = self.expr()?;
        let end = self.expect_terminator("a `let` declaration")?;
        Ok(LetDecl {
            name,
            ty,
            value,
            exported,
            span: start.to(end),
            docs,
        })
    }

    fn trait_decl(
        &mut self,
        exported: bool,
        docs: Docs,
        start: Span,
        is_effect: bool,
    ) -> PResult<TraitDecl> {
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LBrace)?;
        let at = self.tree.len_of::<FnDecl>();
        while !self.is(Punctuation::RBrace)
            && !self.at_eof()
            && !self.declaration_follows(TokenKind::KeywordFn, open)
        {
            let save = self.save();
            match self.method_sig() {
                Ok(m) => self.tree.add(m),
                Err(Bail) => {
                    let depth = self.open_delimiters_since(save.pos);
                    self.restore(save);
                    self.sync_stmt(depth);
                    if self.is(Punctuation::RBrace) {
                        break;
                    }
                }
            }
        }
        let what = if is_effect {
            "`effect` body"
        } else {
            "`trait` body"
        };
        self.expect_close(Punctuation::RBrace, what, open)?;
        let span = start.to(self.prev_span());
        let methods = self.tree.since(at);
        Ok(TraitDecl {
            name,
            generics,
            methods,
            is_effect,
            exported,
            span,
            docs,
            recovered: self.closed == Closed::Absent,
        })
    }

    fn impl_decl(&mut self, docs: Docs, keyword: Span) -> PResult<ImplDecl> {
        // The token written before the keyword is where this declaration
        // starts: an item's span has to cover the mistake reported inside it.
        let early = self.early_span();
        let start = early.unwrap_or(keyword);
        let generics = self.generic_params()?;
        // A full type either side: `[T]` has methods of its own, so the self
        // position is not restricted to a named type. The trait position is,
        // but the check that names the rule belongs with the other trait
        // resolution rather than here.
        let first = self.ty()?;
        // One token of lookahead: `for` makes this a conformance declaration,
        // and its absence makes it the type's own methods.
        let (trait_ty, self_ty) = if self.eat_keyword(Keyword::For) {
            (Some(first), self.ty()?)
        } else {
            (None, first)
        };
        let open = self.expect(Punctuation::LBrace)?;
        let at = self.tree.len_of::<FnDecl>();
        while !self.is(Punctuation::RBrace)
            && !self.at_eof()
            && !self.declaration_follows(TokenKind::KeywordFn, open)
        {
            let save = self.save();
            let docs = self.docs();
            let mstart = self.span();
            // A method of the type's own is exported on its own terms. A
            // method that satisfies a trait is not: conformance belongs to
            // the type, so it is visible wherever the type is.
            let exported = if self.is_keyword(Keyword::Export) {
                if trait_ty.is_some() {
                    let span = self.span();
                    self.templated("impl-method-export", span);
                }
                self.bump();
                trait_ty.is_none()
            } else {
                false
            };
            let method = self
                .expect_keyword(Keyword::Fn)
                .and_then(|_| self.fn_decl(exported, docs, mstart));
            match method {
                Ok(f) => self.tree.add(f),
                Err(Bail) => {
                    // `sync_stmt`, not `sync_item`: it stops *at* the closing
                    // brace without consuming it, which keeps recovery inside
                    // the body it was recovering in. `sync_item` consumed the
                    // brace, so whatever followed the `impl` was swallowed as
                    // a method — and when that was an item keyword it could
                    // not be, so the loop resynchronized to the same token
                    // forever. `impl V { ... }` followed by any declaration
                    // used to hang the compiler outright. `sync_stmt` always
                    // moves here: the loop stands on neither `}` nor the end.
                    let depth = self.open_delimiters_since(save.pos);
                    self.restore(save);
                    self.sync_stmt(depth);
                    if self.is(Punctuation::RBrace) {
                        break;
                    }
                }
            }
        }
        self.expect_close(Punctuation::RBrace, "`impl` body", open)?;
        let methods = self.tree.since(at);
        Ok(ImplDecl {
            docs,
            generics,
            trait_ty,
            self_ty,
            methods,
            span: start.to(self.prev_span()),
            recovered: self.closed == Closed::Absent,
        })
    }

    fn derive_decl(&mut self, keyword: Span) -> PResult<DeriveDecl> {
        // The token written before the keyword is where this declaration
        // starts: an item's span has to cover the mistake reported inside it.
        let early = self.early_span();
        let start = early.unwrap_or(keyword);
        // `derive for Meters;` reaches the type-name parser at `for`, which
        // reports "expected an identifier" and offers to name a binding. The
        // grammar is not what is confusing here: the clause is empty, and a
        // clause naming no traits would generate nothing.
        if self.is_keyword(Keyword::For) {
            let span = self.span();
            self.templated("derive-missing-traits", span);
            return Err(Bail);
        }
        let base = self.scratch.tys.len();
        let first = self.named_type()?;
        self.scratch.tys.push(first);
        loop {
            if !self.eat(Punctuation::Comma) {
                // `for` closes this list, so what says another trait follows
                // is a name where the keyword should be.
                if self.is_keyword(Keyword::For) || self.peek() != TokenKind::Ident {
                    break;
                }
                self.separator_missing("a derived trait");
            }
            let t = self.named_type()?;
            self.scratch.tys.push(t);
        }
        let traits = self.tree.push_tkids(since(&self.scratch.tys, base));
        self.scratch.tys.truncate(base);
        self.expect_keyword(Keyword::For)?;
        let self_ty = self.named_type()?;
        let end = self.expect_terminator("a `derive` declaration")?;
        Ok(DeriveDecl {
            traits,
            self_ty,
            span: start.to(end),
        })
    }

    fn context_decl(&mut self, exported: bool, docs: Docs, start: Span) -> PResult<ContextDecl> {
        let name = self.expect_ident()?;
        let body = self.context_body()?;
        let span = start.to(self.prev_span());
        Ok(ContextDecl {
            name,
            body,
            exported,
            span,
            docs,
        })
    }

    fn context_body(&mut self) -> PResult<CtxBodyId> {
        let start = self.expect(Punctuation::LBrace)?;
        let spread = if self.is(Punctuation::DotDot) {
            self.bump();
            let e = self.expr()?;
            self.eat(Punctuation::Comma);
            e.0
        } else {
            NONE
        };
        let base = self.scratch.binds.len();
        while !self.list_ended(Punctuation::RBrace) {
            let bstart = self.span();
            let effect = self.named_type()?;
            self.expect(Punctuation::Colon)?;
            let value = self.expr()?;
            let span = Location::of(bstart.to(self.prev_span()));
            self.scratch.binds.push(CtxBindData {
                effect: effect.0,
                value: value.0,
                span,
            });
            if !self.more_elements(Punctuation::RBrace, "a context binding", starts_name) {
                break;
            }
        }
        let end = self.expect_close(Punctuation::RBrace, "context", start)?;
        let (bs, bl) = self.tree.append(since(&self.scratch.binds, base));
        self.scratch.binds.truncate(base);
        Ok(self.tree.push_ctx_body(CtxBodyData {
            spread,
            bind_start: bs,
            bind_len: bl,
            span: Location::of(start.to(end)),
        }))
    }

    fn test_decl(&mut self, docs: Docs, keyword: Span) -> PResult<TestDecl> {
        // The token written before the keyword is where this declaration
        // starts: an item's span has to cover the mistake reported inside it.
        let early = self.early_span();
        let start = early.unwrap_or(keyword);
        let (name, name_span) = self.expect_string()?;
        let body = self.block("`test` body")?;
        Ok(TestDecl {
            name,
            name_span,
            body,
            span: start.to(self.prev_span()),
            docs,
        })
    }

    fn refinement_decl(&mut self, docs: Docs, keyword: Span) -> PResult<RefinementDecl> {
        let early = self.early_span();
        let start = early.unwrap_or(keyword);
        let name = self.expect_ident()?;
        let generics = self.generic_params()?;
        let open = self.expect(Punctuation::LBrace)?;
        let mut parsed_clauses = Vec::new();
        while !self.is(Punctuation::RBrace) && !self.at_eof() {
            let clause_start = self.span();
            let kw = self.expect_ident()?;
            let kind = match self.slice(kw.span) {
                "project" => {
                    let po = self.expect(Punctuation::LParen)?;
                    let params = self.params()?;
                    self.expect_close(Punctuation::RParen, "`project` parameter list", po)?;
                    self.expect(Punctuation::Colon)?;
                    let ret = self.ty()?;
                    let body = self.block("`project` body")?;
                    RefinementClauseKind::Project { params, ret, body }
                }
                "init" | "step" => {
                    let is_init = self.slice(kw.span) == "init";
                    let cname = self.expect_ident()?;
                    let po = self.expect(Punctuation::LParen)?;
                    let params = self.params()?;
                    self.expect_close(Punctuation::RParen, "refinement clause parameter list", po)?;
                    let requires = self.refinement_requires()?;
                    let goal = if self.take_keyword(Keyword::Ensures).is_some() {
                        let eo = self.expect(Punctuation::LParen)?;
                        let pred = self.expr()?;
                        self.expect_close(Punctuation::RParen, "`ensures` clause", eo)?;
                        self.expect(Punctuation::Semi)?;
                        RefinementGoal::Ensures(pred)
                    } else {
                        self.expect(Punctuation::Colon)?;
                        let concrete = self.expr()?;
                        self.expect(Punctuation::FatArrow)?;
                        let abstract_ = self.expr()?;
                        self.expect(Punctuation::Semi)?;
                        RefinementGoal::MapsTo {
                            concrete,
                            abstract_,
                        }
                    };
                    if is_init {
                        RefinementClauseKind::Init {
                            name: cname,
                            params,
                            requires,
                            goal,
                        }
                    } else {
                        RefinementClauseKind::Step {
                            name: cname,
                            params,
                            requires,
                            goal,
                        }
                    }
                }
                "internal" => {
                    let cname = self.expect_ident()?;
                    let po = self.expect(Punctuation::LParen)?;
                    let params = self.params()?;
                    self.expect_close(Punctuation::RParen, "`internal` parameter list", po)?;
                    let requires = self.refinement_requires()?;
                    let decreases = if self.peek() == TokenKind::Ident
                        && self.slice(self.span()) == "decreases"
                    {
                        self.bump();
                        let dm = self.expect(Punctuation::LParen)?;
                        let measure = self.expr()?;
                        self.expect_close(Punctuation::RParen, "`decreases` clause", dm)?;
                        Some(measure)
                    } else {
                        None
                    };
                    self.expect(Punctuation::Colon)?;
                    let concrete = self.expr()?;
                    self.expect(Punctuation::Semi)?;
                    RefinementClauseKind::Internal {
                        name: cname,
                        params,
                        requires,
                        decreases,
                        concrete,
                    }
                }
                found => {
                    let found = found.to_string();
                    self.expected(
                        kw.span,
                        "`project`, `init`, `step`, or `internal`",
                        format!("`{found}`"),
                        "write a `project`, `init`, `step`, or `internal` clause inside `refinement`",
                    );
                    return Err(Bail);
                }
            };
            let clause_span = clause_start.to(self.prev_span());
            parsed_clauses.push(RefinementClause {
                kind,
                span: clause_span,
            });
        }
        self.expect_close(Punctuation::RBrace, "`refinement` declaration", open)?;
        let at = self.tree.len_of::<RefinementClause>();
        for c in parsed_clauses {
            self.tree.add(c);
        }
        let clauses = self.tree.since::<RefinementClause>(at);
        Ok(RefinementDecl {
            name,
            generics,
            clauses,
            span: start.to(self.prev_span()),
            docs,
        })
    }

    fn refinement_requires(&mut self) -> PResult<List<ExprId>> {
        let mut reqs = Vec::new();
        while self.take_keyword(Keyword::Requires).is_some() {
            let ro = self.expect(Punctuation::LParen)?;
            let e = self.expr()?;
            self.expect_close(Punctuation::RParen, "`requires` clause", ro)?;
            reqs.push(e);
        }
        let at = self.tree.len_of::<ExprId>();
        for e in reqs {
            self.tree.add(e);
        }
        Ok(self.tree.since::<ExprId>(at))
    }

    // -- types --------------------------------------------------------------

    fn named_type(&mut self) -> PResult<TypeId> {
        let start = self.span();
        // `Self` is a legal bound position spelling in an impl's type list.
        if self.is_keyword(Keyword::SelfType) {
            let span = self.bump();
            return Ok(self.tree.push_type(TypeKind::SelfType, [0; 4], span));
        }
        let nbase = self.scratch.names.len();
        let first = self.expect_name()?;
        self.scratch.names.push(Location::of(first));
        while self.is(Punctuation::Dot) {
            self.bump();
            let seg = self.expect_name()?;
            self.scratch.names.push(Location::of(seg));
        }
        let (ps, pl) = self.tree.append(since(&self.scratch.names, nbase));
        self.scratch.names.truncate(nbase);
        let args = self.type_args()?;
        let span = start.to(self.prev_span());
        Ok(self
            .tree
            .push_type(TypeKind::Named, [ps, pl, args.start, args.len], span))
    }

    /// A type-argument list, appended to the tree. No `<` is the empty list,
    /// which occupies nothing.
    fn type_args(&mut self) -> PResult<TypeList> {
        if !self.is(Punctuation::Lt) {
            return Ok(TypeList::default());
        }
        let open = self.bump();
        let base = self.scratch.tys.len();
        if self.empty_angles(open, "type argument list") {
            return Ok(TypeList::default());
        }
        while !self.list_ended(Punctuation::Gt) {
            let t = self.ty()?;
            self.scratch.tys.push(t);
            if !self.more_elements(Punctuation::Gt, "a type argument", starts_type) {
                break;
            }
        }
        self.expect_close(Punctuation::Gt, "type argument list", open)?;
        let args = self.tree.push_tkids(since(&self.scratch.tys, base));
        self.scratch.tys.truncate(base);
        Ok(args)
    }

    /// Whether the `<` just read, at `open`, is closed by the very next token.
    /// The grammar has no empty list there, so `<>` is reported once, with an
    /// edit that drops it, and read as no list at all.
    #[inline]
    fn empty_angles(&mut self, open: Span, list: &str) -> bool {
        if !self.is(Punctuation::Gt) {
            return false;
        }
        self.empty_angles_found(open, list);
        true
    }

    /// [`Parser::empty_angles`] when the list is empty.
    #[cold]
    #[inline(never)]
    fn empty_angles_found(&mut self, open: Span, list: &str) {
        let pair = open.to(self.bump());
        self.templated("empty-type-list", pair)
            .bind("list", list)
            .edit(pair, "");
    }

    /// Type arguments in *expression* position — `list.empty<Int>()` — or
    /// `None` when this `<` is the comparison operator it also spells.
    ///
    /// Buri rejects chained comparisons outright (`chained-comparison`), so
    /// `a < b > c` has no legal reading as comparison whatever this decides.
    /// That is what makes a decision possible at all: there is no program the
    /// two readings both accept and disagree about the meaning of. What is
    /// left is choosing the reading that produces the better error, in three
    /// steps, cheapest first:
    ///
    /// 1. a token scan for the `>` that would close the list, over the tokens
    ///    a type may be built from and no others. `a < b` has no `>` at all
    ///    and `x < y && y > z` has a `&&` in the way, so neither reaches the
    ///    parser below. The scan is bounded — see [`MAX_TYPE_ARG_LOOKAHEAD`] —
    ///    which is what keeps a `<`-per-token file linear;
    /// 2. the real type-argument parser, speculatively, with reporting off.
    ///    A scan is approximate and this is exact: `f() < g() > h()` gets past
    ///    the scan and fails here, at the `(` that no type may contain;
    /// 3. the token *after* the closing `>`, which is what settles the cases
    ///    both readings parse. See [`Parser::commits_to_type_args`].
    ///
    /// A trial that fails costs the tokens it walked and nothing else: the
    /// position is restored, and `trial` kept every diagnostic it would have
    /// reported from being reported.
    fn type_args_in_expr(&mut self) -> Option<TypeList> {
        // Called at a `<`. `same<>(1)` has no comparison reading at all.
        if self.kind_at(self.pos.saturating_add(1)) == TokenKind::Gt {
            return self.type_args().ok();
        }
        if !self.scan_for_type_args() {
            return None;
        }
        let pos = self.pos;
        let depth = self.depth;
        // A trial appends type nodes. The reading that loses must leave none
        // of them behind, or every `a < b` in the file costs an arena entry.
        let save = self.save();
        self.trial = self.trial.saturating_add(1);
        let parsed = self.type_args();
        self.trial = self.trial.saturating_sub(1);
        // `ty` unwinds through `leave` on every path, so this is belt and
        // braces — and it is what lets a future production bail out of a trial
        // without leaving the budget spent.
        self.depth = depth;
        // `<>` returned above, so a list that read holds a type.
        let commits = parsed.is_ok() && self.commits_to_type_args();
        self.restore(save);
        self.seek(pos);
        // The trial reported nothing it read, so the list is read again for
        // real: `f<(Int,)>(x)` has a mistake in it to report.
        commits.then(|| self.type_args().ok()).flatten()
    }

    /// Whether a `>` that closes a plausible type-argument list is followed by
    /// something that settles the reading.
    ///
    /// Both readings parse `a < b > (c)` and `a < b > c`. Neither is a legal
    /// program — the comparison reading of each is a chained comparison — so
    /// the choice is which diagnostic the writer of the mistake should get:
    ///
    /// * `(` and `{` are what type arguments are *for*: a call and a struct
    ///   literal. `a<b>(c)` is the new spelling of `a::<b>(c)` and reads as a
    ///   call to everyone who writes one, so it is one;
    /// * anything that cannot begin an expression — `;`, `,`, `)`, `+`, end of
    ///   file — leaves the comparison reading with no right operand, so type
    ///   arguments are the only reading that is a program at all. This is what
    ///   carries `let f = identity<Int>;`, the generic function reference;
    /// * anything else — `a < b > c` — keeps the comparison reading, so that
    ///   what comes back is `chained-comparison`, which names the mistake,
    ///   rather than a type error about `a` not being generic.
    fn commits_to_type_args(&self) -> bool {
        match self.peek() {
            TokenKind::LParen | TokenKind::LBrace => true,
            other => !starts_expr(other),
        }
    }

    /// A bounded look for the `>` that would close a type-argument list.
    ///
    /// Approximate on purpose: it tracks angle-bracket depth and refuses any
    /// token a type cannot be built from, which is enough to answer "is it
    /// worth parsing this as types" without parsing it. Parentheses and
    /// brackets are counted as *tokens*, not nesting, because `fn(A) => B` and
    /// `[T]` put them inside a type and a scan that balanced them would be the
    /// type parser again.
    fn scan_for_type_args(&self) -> bool {
        let mut depth = 0u32;
        for i in 0..MAX_TYPE_ARG_LOOKAHEAD {
            match self.kind_at(self.pos.saturating_add(i)) {
                TokenKind::Lt => depth = depth.saturating_add(1),
                TokenKind::Gt => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return true;
                    }
                }
                TokenKind::Ident
                | TokenKind::KeywordSelfType
                | TokenKind::KeywordFn
                | TokenKind::Dot
                | TokenKind::Comma
                | TokenKind::LParen
                | TokenKind::RParen
                | TokenKind::LBracket
                | TokenKind::RBracket
                | TokenKind::FatArrow => {}
                _ => return false,
            }
        }
        false
    }

    fn ty(&mut self) -> PResult<TypeId> {
        // A bare name, `Int`, with no path after it and no arguments: the type
        // `named_type` would build, without the two calls down to it. Taken only
        // where `enter` would not refuse.
        if self.cur == TokenKind::Ident
            && self.depth < MAX_DEPTH
            && !matches!(
                self.kind_at(self.pos.saturating_add(1)),
                TokenKind::Dot | TokenKind::Lt
            )
        {
            let span = self.bump();
            let name = self.tree.push_name(Location::of(span));
            return Ok(self.tree.push_type(TypeKind::Named, [name, 1, 0, 0], span));
        }
        self.enter()?;
        let r = self.ty_inner();
        self.leave();
        r
    }

    fn ty_inner(&mut self) -> PResult<TypeId> {
        let start = self.span();
        // Function types are written with `fn` for the same reason lambdas are:
        // it makes `(A, B)` unambiguously a tuple everywhere.
        if self.is_keyword(Keyword::Fn) {
            self.bump();
            let open = self.expect(Punctuation::LParen)?;
            let base = self.scratch.tys.len();
            while !self.list_ended(Punctuation::RParen) {
                let t = self.ty()?;
                self.scratch.tys.push(t);
                if !self.more_elements(
                    Punctuation::RParen,
                    "a function-type parameter",
                    starts_type,
                ) {
                    break;
                }
            }
            let params = self.tree.push_tkids(since(&self.scratch.tys, base));
            self.scratch.tys.truncate(base);
            self.expect_close(Punctuation::RParen, "function type", open)?;
            self.expect(Punctuation::FatArrow)?;
            let ret = self.ty()?;
            let span = start.to(self.prev_span());
            let payload = [params.start, params.len, ret.0, 0];
            return Ok(self.tree.push_type(TypeKind::Fn, payload, span));
        }

        if self.is_keyword(Keyword::SelfType) {
            let span = self.bump();
            return Ok(self.tree.push_type(TypeKind::SelfType, [0; 4], span));
        }

        if self.is(Punctuation::LBracket) {
            let open = self.bump();
            let elem = self.ty()?;
            self.expect_close(Punctuation::RBracket, "array type", open)?;
            let span = start.to(self.prev_span());
            return Ok(self
                .tree
                .push_type(TypeKind::Array, [elem.0, 0, 0, 0], span));
        }

        if self.is(Punctuation::LParen) {
            self.bump();
            // `()` is unit, `(T)` is grouping, `(T, U)` is a tuple.
            if self.is(Punctuation::RParen) {
                let end = self.bump();
                return Ok(self.tree.push_type(TypeKind::Unit, [0; 4], start.to(end)));
            }
            let first = self.ty()?;
            if self.is(Punctuation::RParen) {
                self.bump();
                return Ok(first);
            }
            let base = self.scratch.tys.len();
            self.scratch.tys.push(first);
            while self.more_elements(Punctuation::RParen, "a tuple type element", starts_type) {
                if self.is(Punctuation::RParen) {
                    break;
                }
                let t = self.ty()?;
                self.scratch.tys.push(t);
            }
            self.expect_close(Punctuation::RParen, "tuple type", start)?;
            let n = self.scratch.tys.len().saturating_sub(base);
            let elems = self.tree.push_tkids(since(&self.scratch.tys, base));
            self.scratch.tys.truncate(base);
            if n < 2 {
                let span = start.to(self.prev_span());
                self.templated("tuple-element-count", span)
                    .bind("tuple", "tuple type");
            }
            let span = start.to(self.prev_span());
            return Ok(self
                .tree
                .push_type(TypeKind::Tuple, [elems.start, elems.len, 0, 0], span));
        }

        match self.peek() {
            TokenKind::Ident => self.named_type(),
            kind if self.renamed.contains(&kind) => self.named_type(),
            // The name written before the keyword that opened this
            // declaration: `Point impl { ... }` names the type `Point`.
            _ if self.early_is(TokenKind::Ident) => self.named_type(),
            _ => {
                let found = self.found();
                let span = self.span();
                self.expected(
                    span,
                    "a type",
                    &found,
                    "name a type here, as in `Int` or `[Str]`",
                );
                Err(Bail)
            }
        }
    }

    // -- blocks and statements ---------------------------------------------

    fn block(&mut self, construct: &'static str) -> PResult<BlockId> {
        Ok(self.read_block(construct)?.0)
    }

    /// [`Parser::block`], with the proof that it read the `{`.
    ///
    /// A block costs no level of its own: every way into a nested one is
    /// through an expression, which has already spent it.
    fn read_block(&mut self, construct: &'static str) -> PResult<Read<BlockId>> {
        let (start, read) = self.expect_read(Punctuation::LBrace)?;
        let base = self.scratch.stmts.len();
        let mut tail = NONE;
        let mut broken = NONE;

        while !self.is(Punctuation::RBrace) && !self.at_eof() {
            // A declaration cannot be a statement, so one here means the block
            // ended and its `}` is what is missing.
            if starts_declaration(self.peek()) && !self.at_renamed() {
                break;
            }
            let Some(_read) = self.statement(&mut tail, &mut broken)? else {
                break;
            };
        }

        let end = self.expect_close(Punctuation::RBrace, construct, start)?;
        // A block that recovered and has nothing to return is not an empty
        // block: its value is the error node, so the return type it is checked
        // against reports nothing.
        if tail == NONE {
            tail = broken;
        }
        let broken = self.closed == Closed::Absent || self.took_guess(start);
        let (ss, sl) = self.tree.append(since(&self.scratch.stmts, base));
        self.scratch.stmts.truncate(base);
        let block = self.tree.push_block(BlockData {
            stmts_start: ss,
            stmts_len: sl,
            tail,
            span: Location::of(start.to(end)),
            // Where a block with no `}` ends is a guess, and the statements it
            // read are whatever the missing brace let it swallow — an inner
            // block that took this one's closer for its own has taken the rest
            // of the file with it. The formatter still lays them out, because
            // they are the tokens somebody wrote; the checker does not, because
            // they are not the program somebody wrote.
            broken,
        });
        Ok((block, read))
    }

    /// Whether a `;` the parser had to guess at (see `semicolon_guessed`) lies
    /// in the block opened at `start`, the innermost one to ask taking it.
    #[inline]
    fn took_guess(&mut self, start: Span) -> bool {
        self.guessed_at.is_some_and(|at| at >= start.start) && self.guessed_at.take().is_some()
    }

    /// One statement of a block, or the recovery from one, with the token it
    /// read. `None` where the block ends with it.
    fn statement(&mut self, tail: &mut u32, broken: &mut u32) -> PResult<Option<Consumed>> {
        let save = self.save();
        let binds = self.is_keyword(Keyword::Let) && !self.at_renamed();
        let read = if binds || self.exchanged_binding() {
            match self.let_stmt() {
                Ok((s, read)) => {
                    // A `let` that recovered stands for a value nobody
                    // wrote, so the block has nothing to return and its
                    // result is that error rather than `()`.
                    if self.tree.kind(ExprId(s.value)) == Kind::Error {
                        *broken = s.value;
                    }
                    self.scratch.stmts.push(s);
                    Some(read)
                }
                Err(Bail) => {
                    let depth = self.open_delimiters_since(save.pos);
                    let from = self.tokens.span(save.pos);
                    self.restore(save);
                    let synced = self.sync_stmt(depth);
                    *broken = self.error_expr(from.to(self.prev_span())).0;
                    synced
                }
            }
        } else {
            let estart = self.span();
            let opened_with = self.peek();
            match self.read_expr() {
                Ok((e, read)) => {
                    if self.is(Punctuation::Semi) {
                        let end = self.bump();
                        // An expression statement is legal only in a test
                        // source and only when its type is `()`; both are
                        // static rules, so the grammar admits it here.
                        self.scratch.stmts.push(StmtData {
                            kind: StmtKind::Expr,
                            is_ctx: false,
                            pattern: NONE,
                            ty: NONE,
                            value: e.0,
                            span: Location::of(estart.to(end)),
                        });
                    } else if self.is(Punctuation::Eq) {
                        // Every binding is final, so `=` after a name is
                        // not a statement the grammar is missing. The
                        // right-hand side is read and thrown away, so one
                        // error names the whole mistake and the rest of
                        // the block is read for what it says.
                        let eq = self.span();
                        self.templated("reassignment", eq);
                        self.bump();
                        let _ = self.expr();
                        self.eat(Punctuation::Semi);
                        let span = estart.to(self.prev_span());
                        self.restore(save);
                        *broken = self.error_expr(span).0;
                    } else if !self.is_keyword(Keyword::Let) && !starts_statement(self.peek()) {
                        if self.is(Punctuation::RBrace) || self.at_eof() {
                            // The block ends here, so this expression is
                            // its value.
                            *tail = e.0;
                        } else if self.statement_ends_ahead() {
                            // A stray token inside a statement that still
                            // ends where it should. The statement is
                            // poisoned and the block reads on, so one
                            // mistake stays one mistake instead of
                            // becoming a `}` the reader is told to write
                            // in the middle of a line.
                            self.refuse_postfix(opened_with);
                            let found = self.found();
                            let span = self.span();
                            self.expected(span, "`;`", &found, "write `;` here");
                            self.sync_stmt(0);
                            *broken = self.error_expr(estart.to(self.prev_span())).0;
                            return Ok(Some(read));
                        } else {
                            // Nothing may follow, and this block has no
                            // `}` left. Either the chain SPEC 12.13
                            // refuses, or the block's `}` is missing — and
                            // either way the value is poisoned, because
                            // what parsed is not what was written.
                            self.refuse_postfix(opened_with);
                            *broken = self.error_expr(estart.to(self.prev_span())).0;
                            return Ok(None);
                        }
                    } else {
                        // Something follows, so this was a statement and
                        // its `;` is missing rather than the block's `}`.
                        let end = self.expect_terminator(statement_kind(self.tree.kind(e)))?;
                        self.scratch.stmts.push(StmtData {
                            kind: StmtKind::Expr,
                            is_ctx: false,
                            pattern: NONE,
                            ty: NONE,
                            value: e.0,
                            span: Location::of(estart.to(end)),
                        });
                    }
                    Some(read)
                }
                Err(Bail) => {
                    let depth = self.open_delimiters_since(save.pos);
                    let from = self.tokens.span(save.pos);
                    self.restore(save);
                    let synced = self.sync_stmt(depth);
                    *broken = self.error_expr(from.to(self.prev_span())).0;
                    synced
                }
            }
        };
        self.early = None;
        Ok(read)
    }

    fn let_stmt(&mut self) -> PResult<Read<StmtData>> {
        // A name the source wrote in front of the `let` is where the statement
        // starts: the span has to cover the mistake reported at it, because
        // that is what the formatter reproduces byte for byte.
        let early = self.early_span();
        let (keyword, read) = self.expect_keyword_read(Keyword::Let)?;
        let start = early.unwrap_or(keyword);
        // `let @ x = 1;` — a stray token in front of the binding, stepped over
        // for the reason one in front of a name is: the binding is still
        // declared, so one mistake stays one mistake. Only here, where what
        // follows the pattern is the `:` or `=` of a binding — a match arm's
        // pattern is followed by another pattern, and a token in front of one
        // there is as likely to be the arm before it running on.
        let next = self.kind_at(self.pos.saturating_add(1));
        if self.stray_token() && (starts_pattern(next) || next == TokenKind::KeywordCtx) {
            let found = self.found();
            let span = self.span();
            self.expected(
                span,
                "a pattern",
                &found,
                "write a pattern: a binding, a literal, `.Variant`, or `_`",
            );
            self.bump();
        }
        // After `let`, one token of lookahead decides which form this is: the
        // `ctx` keyword takes no pattern and no annotation, because a context's
        // type is generated and never written.
        let early_ctx = self.take_early(TokenKind::KeywordCtx);
        if early_ctx.is_some() || self.is_keyword(Keyword::Ctx) {
            let name_span = match early_ctx {
                Some(span) => span,
                None => self.bump(),
            };
            // The binding is spelled `ctx` at the keyword's own span, so the
            // source under the span *is* the name — as it is for every other
            // name in the flat tree.
            let at = self.tree.next_pat();
            let payload = [name_span.start, name_span.end, NONE, 0];
            let pattern = self.tree.ppush(PatternKind::Bind, payload, name_span, at);
            return Ok((self.let_value(start, pattern.0, NONE, true), read));
        }
        // `let match = 1;`: a keyword where the binding goes, reported as the
        // reserved word it is and bound under it, as a declaration's is.
        let keyword_named = self.peek().as_keyword().filter(|k| {
            !matches!(k, Keyword::True | Keyword::False)
                && matches!(
                    self.kind_at(self.pos.saturating_add(1)),
                    TokenKind::Colon | TokenKind::Eq
                )
        });
        let pattern = match keyword_named {
            Some(_) => {
                let name_span = self.reserved_name();
                let at = self.tree.next_pat();
                let payload = [name_span.start, name_span.end, NONE, 0];
                self.tree.ppush(PatternKind::Bind, payload, name_span, at)
            }
            None => self.pattern()?,
        };
        let ty = if self.eat(Punctuation::Colon) {
            self.ty()?.0
        } else {
            NONE
        };
        Ok((self.let_value(start, pattern.0, ty, false), read))
    }

    /// `= value;`, and what the statement is when that does not read.
    ///
    /// The pattern is behind us, so the names this statement binds are already
    /// known. A mistake in the value is reported where it is and the statement
    /// is kept, with the error node for its value — the checker gives that
    /// `Ty::Error`, which unifies with everything, so the binding is in scope
    /// and nothing downstream reports a name the source did bind. A `let`
    /// thrown away whole took its names with it, and every later use of one
    /// became a second error about the same mistake.
    fn let_value(&mut self, start: Span, pattern: u32, ty: u32, is_ctx: bool) -> StmtData {
        let save = self.save();
        let (value, end) = match self.assigned_value() {
            Ok((value, end)) => (value.0, end),
            Err(Bail) => {
                let from = self.tokens.span(save.pos);
                let depth = self.open_delimiters_since(save.pos);
                self.restore(save);
                self.sync_stmt(depth);
                let end = self.prev_span();
                (self.error_expr(from.to(end)).0, end)
            }
        };
        StmtData {
            kind: StmtKind::Let,
            is_ctx,
            pattern,
            ty,
            value,
            span: Location::of(start.to(end)),
        }
    }

    fn assigned_value(&mut self) -> PResult<(ExprId, Span)> {
        self.expect(Punctuation::Eq)?;
        let value = self.expr()?;
        let end = self.expect_terminator("a statement")?;
        Ok((value, end))
    }

    // -- expressions --------------------------------------------------------

    fn expr(&mut self) -> PResult<ExprId> {
        Ok(self.read_expr()?.0)
    }

    /// [`Parser::expr`], with the proof that it read a token.
    fn read_expr(&mut self) -> PResult<Read<ExprId>> {
        self.enter()?;
        let r = self.expr_inner();
        self.leave();
        r
    }

    fn expr_inner(&mut self) -> PResult<Read<ExprId>> {
        // A lambda is top-level-only: its body extends as far right as
        // possible, so allowing it as an operand would make
        // `2 * fn(x) => x + 1` ambiguous.
        if self.is_keyword(Keyword::Fn) {
            return self.lambda();
        }
        self.binary_expr(0)
    }

    fn lambda(&mut self) -> PResult<Read<ExprId>> {
        // `fn + 1` after `fn` was declared as a name: that name, not a lambda.
        if self.at_renamed() {
            return self.binary_expr(0);
        }
        let at = self.tree.next_node();
        let (start, read) = self.expect_keyword_read(Keyword::Fn)?;
        let open = self.expect(Punctuation::LParen)?;
        let base = self.scratch.lparams.len();
        while !self.list_ended(Punctuation::RParen) {
            let name = self.expect_name()?;
            let ty = if self.eat(Punctuation::Colon) {
                self.ty()?.0
            } else {
                NONE
            };
            let span = name.to(self.prev_span());
            self.scratch.lparams.push(LambdaParamData {
                name: Location::of(name),
                ty,
                span: Location::of(span),
            });
            if !self.more_elements(Punctuation::RParen, "a lambda parameter", starts_name) {
                break;
            }
        }
        self.expect_close(Punctuation::RParen, "lambda parameter list", open)?;
        let ret = if self.eat(Punctuation::Colon) {
            self.ty()?.0
        } else {
            NONE
        };
        self.expect(Punctuation::FatArrow)?;
        let body = self.expr()?;
        let span = start.to(self.tree.span(body));
        let (ps, pl) = self.tree.append(since(&self.scratch.lparams, base));
        self.scratch.lparams.truncate(base);
        let lambda = self
            .tree
            .push(Kind::Lambda, [ps, pl, ret, body.0], span, at);
        Ok((lambda, read))
    }

    /// Precedence climbing over the binary operators.
    ///
    /// `min_bp` is the loosest operator this call may consume; anything looser
    /// belongs to the caller's loop. See [`binding_power`] for the rungs and
    /// what the two halves of a binding power mean.
    ///
    /// One loop rather than the eight functions the ladder used to be. The
    /// functions held nothing but the order of the rungs, and charged every
    /// expression — `1` included — eight calls down and eight moves of a
    /// hundred-and-twenty-eight-byte `Expr` back up for it.
    fn binary_expr(&mut self, min_bp: u8) -> PResult<Read<ExprId>> {
        // Recorded before the left operand, so every node this call appends —
        // the whole left-leaning chain — has the same subtree start.
        let at = self.tree.next_node();
        let (mut lhs, read) = match self.leaf(None) {
            Some(leaf) => leaf?,
            None => self.unary_expr()?,
        };
        // The chain budget is counted per rung, as it was when each rung was
        // its own function: a run of `+` and a run of `||` in one expression
        // are two chains. Tracking the current rung is enough to do that with
        // one counter, because each right-hand side consumes everything that
        // binds tighter than the operator above it — so within one call the
        // rungs only ever loosen, and a rung never comes back.
        let mut links = 0u32;
        let mut rung = usize::MAX;
        loop {
            let Some((op, lbp, rbp, level)) = binding_power(self.peek()) else {
                if self.peek() == TokenKind::KeywordAs {
                    self.cast_operator()?;
                    continue;
                }
                return Ok((lhs, read));
            };
            if lbp < min_bp {
                return Ok((lhs, read));
            }

            if level == CMP_LEVEL {
                let op_span = self.bump();
                let rhs = self.binary_expr(rbp)?.0;
                let span = self.tree.span(lhs).to(self.tree.span(rhs));
                lhs = self.tree.push(
                    Kind::of_binop(op),
                    [lhs.0, rhs.0, op_span.start, op_span.end],
                    span,
                    at,
                );
                // Comparison is non-associative: `a < b < c` is a parse error,
                // not a bug waiting to happen (SPEC 6.1).
                if self.at_cmp_op() {
                    let span = self.span();
                    self.templated("chained-comparison", span);
                    // Consume the rest of the chain and hand back what was
                    // parsed, so this one diagnostic is not followed by a
                    // cascade of type errors about the recovered shape.
                    // What the recovery parses is thrown away, so the arena is
                    // wound back over it: an abandoned operand nothing
                    // references would otherwise sit inside the `subtree`
                    // count of every node still open above it.
                    while self.at_cmp_op() {
                        self.bump();
                        let mark = self.tree.mark();
                        let _ = self.binary_expr(rbp)?;
                        self.tree.rewind(mark);
                    }
                }
                continue;
            }

            if rung != level {
                rung = level;
                links = 0;
            }
            links = links.saturating_add(1);
            self.link(links)?;
            let op_span = self.bump();
            let rhs = match self.leaf(Some(rbp)) {
                Some(leaf) => leaf?.0,
                None => self.binary_expr(rbp)?.0,
            };
            let span = self.tree.span(lhs).to(self.tree.span(rhs));
            lhs = self.tree.push(
                Kind::of_binop(op),
                [lhs.0, rhs.0, op_span.start, op_span.end],
                span,
                at,
            );
        }
    }

    /// `x as U8`: there is no cast operator. The `as` and its type are read
    /// and dropped, so the expression before them stands as written.
    #[cold]
    #[inline(never)]
    fn cast_operator(&mut self) -> PResult<()> {
        let keyword = self.bump();
        let named = (self.peek() == TokenKind::Ident).then(|| self.raw());
        let mark = self.tree.mark();
        let ty = self.ty()?;
        let end = self.tree.type_span(ty);
        self.tree.rewind(mark);
        let fix = match named {
            Some(name) => format!(
                "convert with a method instead, as in `.to{name}()`, or `.to{name}()?` where not \
                 every value fits"
            ),
            None => "convert with a method of the value's type instead".to_string(),
        };
        self.templated("cast-operator", keyword.to(end)).fix(fix);
        Ok(())
    }

    /// The commonest operand, a name or a literal, read here rather than
    /// three calls down in [`Parser::primary_expr`], and handed to
    /// [`Parser::postfix_ops`] directly when a postfix operator follows it.
    ///
    /// It appends the nodes those calls would, and is taken only where they
    /// would spend their budget without refusing: the first link
    /// [`Parser::postfix_ops`] counts. `rhs` is the binding power a
    /// right-hand side is read at; then it is taken only where
    /// [`Parser::binary_expr`] would hand the operand straight back, because
    /// no operator after it binds that tightly.
    #[inline(always)]
    fn leaf(&mut self, rhs: Option<u8>) -> Option<PResult<Read<ExprId>>> {
        if self.chain >= MAX_CHAIN {
            return None;
        }
        let kind = match self.cur {
            TokenKind::Ident => Kind::Ident,
            TokenKind::Int => Kind::Int,
            TokenKind::KeywordTrue => Kind::True,
            TokenKind::KeywordFalse => Kind::False,
            TokenKind::KeywordSelfValue => Kind::SelfValue,
            TokenKind::KeywordCtx => Kind::Ctx,
            _ => return None,
        };
        let next = self.kind_at(self.pos.saturating_add(1));
        let postfix = starts_postfix(next);
        match rhs {
            Some(_) if postfix => return None,
            Some(min_bp) if binding_power(next).is_some_and(|(_, lbp, _, _)| lbp >= min_bp) => {
                return None;
            }
            _ => {}
        }
        let at = self.tree.next_node();
        let payload = if kind == Kind::Int {
            let span = self.span();
            [self.literal(), span.start, span.end, 0]
        } else {
            [0; 4]
        };
        let (span, read) = self.take();
        let leaf = self.tree.push(kind, payload, span, at);
        if !postfix {
            return Some(Ok((leaf, read)));
        }
        let chain = self.postfix_ops(leaf);
        Some(chain.map(|chain| (chain, read)))
    }

    fn at_cmp_op(&self) -> bool {
        matches!(
            self.peek(),
            TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
        )
    }

    /// A prefix operator's operand is another unary expression, so this is the
    /// second place in the grammar that recurses without passing through
    /// [`Parser::expr`]. Each prefix operator costs one level of the budget
    /// the other productions spend, so `----…1` is refused where `((((…1` is.
    fn unary_expr(&mut self) -> PResult<Read<ExprId>> {
        let at = self.tree.next_node();
        let op = match self.peek() {
            TokenKind::Minus => Some(UnOp::Neg),
            TokenKind::Bang => Some(UnOp::Not),
            TokenKind::Tilde => Some(UnOp::BitNot),
            _ => None,
        };
        if let Some(op) = op {
            let (start, read) = self.take();
            self.enter()?;
            let operand = self.unary_expr();
            self.leave();
            let operand = operand?.0;
            let span = start.to(self.tree.span(operand));
            let unary = self
                .tree
                .push(Kind::of_unop(op), [operand.0, 0, 0, 0], span, at);
            return Ok((unary, read));
        }

        if self.at_renamed() {
            let (span, read) = self.take();
            let name = self.tree.push(Kind::Ident, [0; 4], span, at);
            return Ok((self.postfix_ops(name)?, read));
        }

        // Block-like expressions are operands but never postfix-chain heads,
        // which is what stops `if (c) { a } else { b } { x: 1 }` from having
        // two parses. They are returned without entering `postfix_ops`.
        if self.is(Punctuation::LBrace) {
            if self.at_anonymous_struct_lit() {
                let start = self.span();
                let (open, read) = self.take();
                return Ok((self.struct_lit_fields(NONE, start, at, open)?, read));
            }
            // The type name written inside the brace it belongs in front of.
            // Reported once, with the edit that undoes the exchange, and then
            // read as the literal it says it is — so the fields are checked
            // against the type that was named rather than against a block.
            if self.at_exchanged_struct_lit() {
                let brace = self.span();
                let written = self.slice(self.tokens.span(self.at(self.pos.saturating_add(1))));
                let found = self.found();
                let fix = format!("write the type before the brace: `{written} {{`");
                let repaired = format!("{written} {{");
                let (open, read) = self.take();
                let name = self.bump();
                self.expected(brace, "a struct literal's type", &found, fix)
                    .edit(brace.to(name), &repaired);
                let head = self.tree.push(Kind::Ident, [0; 4], name, at);
                return Ok((self.struct_lit_fields(head.0, open, at, open)?, read));
            }
            let (b, read) = self.read_block("block")?;
            let span = self.tree.span_of(self.tree.block(b).span);
            return Ok((self.tree.push(Kind::Block, [b.0, 0, 0, 0], span, at), read));
        }
        if self.is_keyword(Keyword::If) {
            return self.if_expr();
        }
        if self.is_keyword(Keyword::Match) {
            return self.match_expr();
        }
        if self.is_keyword(Keyword::Context) {
            let (start, read) = self.take();
            let body = self.context_body()?;
            let span = start.to(self.tree.span_of(self.tree.ctx_body(body).span));
            let context = self
                .tree
                .push(Kind::ContextExpr, [body.0, 0, 0, 0], span, at);
            return Ok((context, read));
        }

        let (primary, read) = self.primary_expr()?;
        Ok((self.postfix_ops(primary)?, read))
    }

    fn if_expr(&mut self) -> PResult<Read<ExprId>> {
        let at = self.tree.next_node();
        let (start, read) = self.expect_keyword_read(Keyword::If)?;
        // The condition is parenthesized, so the `{` that follows is always a
        // block.
        let open = self.expect(Punctuation::LParen)?;
        let cond = self.expr()?;
        self.expect_close(Punctuation::RParen, "`if` condition", open)?;
        let then = self.block("`if` branch")?;
        let branch_recovered = self.closed != Closed::Read;
        // `else` is mandatory. There is nothing sensible for a missing branch
        // to produce in a language where `if` is an expression.
        if !self.is_keyword(Keyword::Else) {
            // …but a branch is not missing when the `else` is right there
            // behind one token nobody meant to write. The stray token is the
            // whole mistake, so that is what the caret lands on, rather than a
            // branch the reader can see they wrote.
            if self.kind_at(self.pos.saturating_add(1)) == TokenKind::KeywordElse {
                let found = self.found();
                let span = self.span();
                self.expected(
                    span,
                    "`else`",
                    &found,
                    "delete it — the `else` branch follows",
                );
            } else if !branch_recovered {
                // A branch whose own `}` was reported missing has already said
                // what went wrong. Its `else` was consumed by that recovery or
                // never reached, and naming a branch nobody omitted on top of
                // it is the same mistake twice.
                let span = self.tree.span_of(self.tree.block(then).span);
                self.templated("missing-else", span);
                // A file that stops here is short of the `else` and of every
                // closer around it. No `}` makes it read, so the `else` is the
                // one error: see `report_unclosed`.
                if self.at_eof() {
                    let eof = self.span();
                    self.reported.insert((eof.start, eof.end));
                }
            }
            return Err(Bail);
        }
        self.bump();
        let else_ = if self.is_keyword(Keyword::If) {
            // `else if` builds the chain by recursing, so it is the chain
            // budget it spends rather than the nesting one: a generated
            // decoder is one of these per field.
            self.chain_in()?;
            let nested = self.if_expr();
            self.chain_out();
            nested?.0
        } else {
            let bat = self.tree.next_node();
            let b = self.block("`else` branch")?;
            let span = self.tree.span_of(self.tree.block(b).span);
            self.tree.push(Kind::Block, [b.0, 0, 0, 0], span, bat)
        };
        let span = start.to(self.tree.span(else_));
        let if_ = self
            .tree
            .push(Kind::If, [cond.0, then.0, else_.0, 0], span, at);
        Ok((if_, read))
    }

    fn match_expr(&mut self) -> PResult<Read<ExprId>> {
        let at = self.tree.next_node();
        let (start, read) = self.expect_keyword_read(Keyword::Match)?;
        let paren = self.expect(Punctuation::LParen)?;
        let scrutinee = self.expr()?;
        self.expect_close(Punctuation::RParen, "`match` scrutinee", paren)?;
        let open = self.expect(Punctuation::LBrace)?;
        let base = self.scratch.arms.len();
        while !self.list_ended(Punctuation::RBrace) {
            let Some(_read) = self.arm() else {
                break;
            };
        }
        let end = self.expect_close(Punctuation::RBrace, "`match`", open)?;
        let (as_, al) = self.tree.append(since(&self.scratch.arms, base));
        self.scratch.arms.truncate(base);
        let match_ = self
            .tree
            .push(Kind::Match, [scrutinee.0, as_, al, 0], start.to(end), at);
        Ok((match_, read))
    }

    /// One arm and the comma after it, or the recovery from one, with the
    /// token it read. `None` where the arms end with it.
    fn arm(&mut self) -> Option<Consumed> {
        let astart = self.span();
        let save = self.save();
        match self.match_arm(astart) {
            Ok((a, read)) => {
                self.scratch.arms.push(a);
                // Arms are comma-separated, always — the comma is required even
                // after a brace-terminated body, because without it `A => x`
                // followed by `-1 =>` would greedily parse as `x - 1`.
                if !self.more_elements(Punctuation::RBrace, "a match arm", starts_pattern) {
                    return None;
                }
                Some(read)
            }
            Err(Bail) => {
                let depth = self.open_delimiters_since(save.pos);
                let from = self.tokens.span(save.pos);
                self.restore(save);
                let end = self.sync_match_arm(depth);
                // The arm stays, as the leaf that says a mistake was here.
                let span = from.to(self.prev_span());
                let pattern = self.error_pattern(span);
                let body = self.error_expr(span);
                self.scratch.arms.push(ArmData {
                    pattern: pattern.0,
                    guard: NONE,
                    body: body.0,
                    span: Location::of(span),
                });
                match end {
                    ArmEnd::Comma => Some(self.take().1),
                    ArmEnd::Close => None,
                }
            }
        }
    }

    /// One arm. A method rather than the closure it used to be, because the
    /// closure would have to borrow the parser mutably while the loop around
    /// it holds the arm stack.
    fn match_arm(&mut self, astart: Span) -> PResult<Read<ArmData>> {
        let pattern = self.pattern()?;
        // A guard comes before this arm's own `=>`, so a `.` in it is never the
        // next arm's: `if written.isSome() =>` inside an outer arm's body is a
        // method call, not a missing comma.
        let guard = if self.eat_keyword(Keyword::If) {
            let outer = std::mem::replace(&mut self.arm_body, 0);
            let guard = self.expr();
            self.arm_body = outer;
            guard?.0
        } else {
            NONE
        };
        self.expect_arrow()?;
        self.arm_body = self.arm_body.saturating_add(1);
        let body = self.read_expr();
        self.arm_body = self.arm_body.saturating_sub(1);
        let (body, read) = body?;
        let arm = ArmData {
            pattern: pattern.0,
            guard,
            body: body.0,
            span: Location::of(astart.to(self.prev_span())),
        };
        Ok((arm, read))
    }

    /// Skip to the end of the current arm: to the comma after it, or to the
    /// `}` or the end of the file.
    fn sync_match_arm(&mut self, mut depth: i32) -> ArmEnd {
        loop {
            match self.peek() {
                TokenKind::Eof => return ArmEnd::Close,
                TokenKind::Comma if depth <= 0 => return ArmEnd::Comma,
                TokenKind::RBrace if depth <= 0 => return ArmEnd::Close,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => {
                    depth = depth.saturating_add(1);
                    self.bump();
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn parse_forall(&mut self, start: Span, at: u32) -> PResult<Read<ExprId>> {
        let (_, read) = self.take();
        let open_bind = self.expect(Punctuation::LParen)?;
        let name = self.expect_ident()?;
        self.expect(Punctuation::Colon)?;
        let ty = self.ty()?;
        self.expect_close(Punctuation::RParen, "`forall` binder", open_bind)?;
        let open_body = self.expect(Punctuation::LParen)?;
        // Inside `forall`'s parenthesised body, `.method(...) =>` is an
        // implication condition, never a missing-comma match arm.
        let outer_arm_body = std::mem::replace(&mut self.arm_body, 0);
        let parsed = (|| -> PResult<(u32, ExprId)> {
            let first = self.expr()?;
            if self.eat(Punctuation::FatArrow) {
                let second = self.expr()?;
                Ok((first.0, second))
            } else {
                Ok((NONE, first))
            }
        })();
        self.arm_body = outer_arm_body;
        let (cond, body) = parsed?;
        let end = self.expect_close(Punctuation::RParen, "`forall` body", open_body)?;
        let idx = self.tree.push_forall(crate::parsing::flat::ForallData {
            name: Location::of(name.span),
            ty,
            cond,
            body,
        });
        Ok((
            self.tree
                .push(Kind::Forall, [idx, 0, 0, 0], start.to(end), at),
            read,
        ))
    }

    fn primary_expr(&mut self) -> PResult<Read<ExprId>> {
        let at = self.tree.next_node();
        let start = self.span();
        match self.peek() {
            // A numeric literal's spelling is the source under the literal
            // token, which is *not* always the source under the node's span —
            // see `pattern_primary`, where `-1` spans the `-` as well. The two
            // are carried separately for that reason, here as well as there,
            // so that there is one rule rather than two.
            TokenKind::Int => {
                let ix = self.literal();
                let (span, read) = self.take();
                Ok((
                    self.tree
                        .push(Kind::Int, [ix, span.start, span.end, 0], span, at),
                    read,
                ))
            }
            TokenKind::Float => {
                let ix = self.literal();
                let (span, read) = self.take();
                Ok((
                    self.tree
                        .push(Kind::Float, [ix, span.start, span.end, 0], span, at),
                    read,
                ))
            }
            // A string with no closing quote holds the rest of the line rather
            // than a value, so it stands as the region it is. The checker gives
            // it `Ty::Error`, and the block around it is read on from the next
            // line, which is where the lexer left the cursor.
            TokenKind::Str if self.on_an_unterminated_string() => {
                let (span, read) = self.take();
                Ok((self.error_expr(span), read))
            }
            TokenKind::Str => {
                let ix = self.text_into_tree();
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::Str, [ix, 0, 0, 0], span, at), read))
            }
            TokenKind::Char => {
                let value = self.char_value();
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::Char, [value, 0, 0, 0], span, at), read))
            }
            TokenKind::KeywordTrue => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::True, [0; 4], span, at), read))
            }
            TokenKind::KeywordFalse => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::False, [0; 4], span, at), read))
            }
            TokenKind::TemplateHead => {
                let head = (!self.text_here().is_empty()).then(|| self.text_into_tree());
                self.template(head, start)
            }
            TokenKind::Ident => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::Ident, [0; 4], span, at), read))
            }
            TokenKind::KeywordSelfValue => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::SelfValue, [0; 4], span, at), read))
            }
            TokenKind::KeywordReturn => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::ReturnValue, [0; 4], span, at), read))
            }
            TokenKind::KeywordForall => self.parse_forall(start, at),
            TokenKind::KeywordCtx => {
                let (span, read) = self.take();
                Ok((self.tree.push(Kind::Ctx, [0; 4], span, at), read))
            }
            // `.Variant` — the inferred-type dot form.
            TokenKind::Dot => {
                let (_, read) = self.take();
                if let Some(span) = self.leading_dot_number(start) {
                    return Ok((self.tree.push(Kind::Error, [0; 4], span, at), read));
                }
                let name = self.expect_name()?;
                let span = start.to(name);
                let variant =
                    self.tree
                        .push(Kind::DotVariant, [name.start, name.end, 0, 0], span, at);
                Ok((variant, read))
            }
            TokenKind::LBracket => {
                let (_, read) = self.take();
                let base = self.scratch.exprs.len();
                while !self.list_ended(Punctuation::RBracket) {
                    let e = self.expr()?;
                    self.scratch.exprs.push(e);
                    if !self.more_elements(Punctuation::RBracket, "an array element", starts_expr) {
                        break;
                    }
                }
                let end = self.expect_close(Punctuation::RBracket, "array", start)?;
                let (ks, kl) = self.tree.append(since(&self.scratch.exprs, base));
                self.scratch.exprs.truncate(base);
                let array = self
                    .tree
                    .push(Kind::Array, [ks, kl, 0, 0], start.to(end), at);
                Ok((array, read))
            }
            TokenKind::LParen => {
                let (_, read) = self.take();
                if self.is(Punctuation::RParen) {
                    let end = self.bump();
                    return Ok((self.tree.push(Kind::Unit, [0; 4], start.to(end), at), read));
                }
                let first = self.expr()?;
                // Grouping hands back the inner expression, so `(e)` keeps
                // `e`'s span and not the parentheses'. Several golden
                // diagnostics are pinned to that.
                if self.is(Punctuation::RParen) {
                    self.bump();
                    return Ok((first, read));
                }
                let base = self.scratch.exprs.len();
                self.scratch.exprs.push(first);
                while self.more_elements(Punctuation::RParen, "a tuple element", starts_expr) {
                    if self.is(Punctuation::RParen) {
                        break;
                    }
                    let e = self.expr()?;
                    self.scratch.exprs.push(e);
                }
                let closed = self.is(Punctuation::RParen);
                let what = if self.scratch.exprs.len().saturating_sub(base) < 2 {
                    "parenthesized expression"
                } else {
                    "tuple"
                };
                let end = self.expect_close(Punctuation::RParen, what, start)?;
                if !closed {
                    // What is inside a group that never closed is whatever the
                    // recovery stopped at, not what was written — so it is an
                    // error node, and neither the arity of the tuple it is not
                    // nor the type of the one element it happens to hold is a
                    // thing to report.
                    self.scratch.exprs.truncate(base);
                    return Ok((self.error_expr(start.to(end)), read));
                }
                if self.scratch.exprs.len().saturating_sub(base) < 2 {
                    self.templated("tuple-element-count", start.to(end))
                        .bind("tuple", "tuple");
                }
                let (ks, kl) = self.tree.append(since(&self.scratch.exprs, base));
                self.scratch.exprs.truncate(base);
                let tuple = self
                    .tree
                    .push(Kind::Tuple, [ks, kl, 0, 0], start.to(end), at);
                Ok((tuple, read))
            }
            _ => {
                let found = self.found();
                let span = self.span();
                self.expected(span, "an expression", &found, "write a value here");
                Err(Bail)
            }
        }
    }

    /// The missing `}` of the hole whose expression starts at token `at`, with
    /// the edit writing `written` straight after the hole's last token.
    #[cold]
    #[inline(never)]
    fn hole_unclosed(&mut self, at: usize, written: &str) {
        // The `${` the hole opens with: the end of the text before it.
        let text = self.tokens.span(at.saturating_sub(1));
        let opened = Span::new(
            text.file,
            text.end.saturating_sub(2) as usize,
            text.end as usize,
        );
        let prev = self.prev_span();
        self.missing_token("unclosed-delimiter", prev, written)
            .bind("construct", "interpolation")
            .bind("token", "`}`")
            .secondary_span(opened, "opened here");
    }

    /// `head` is where the tree keeps the text before the first hole, when
    /// there is any.
    fn template(&mut self, head: Option<u32>, start: Span) -> PResult<Read<ExprId>> {
        let at = self.tree.next_node();
        let (_, read) = self.take();
        let base = self.scratch.parts.len();
        if let Some(ix) = head {
            self.scratch.parts.push(PartData {
                text: ix,
                hole: NONE,
            });
        }
        loop {
            let hole_at = self.pos;
            let hole = self.expr()?;
            self.scratch.parts.push(PartData {
                text: NONE,
                hole: hole.0,
            });
            match self.peek() {
                TokenKind::TemplateSpan => {
                    if !self.text_here().is_empty() {
                        let ix = self.text_into_tree();
                        self.scratch.parts.push(PartData {
                            text: ix,
                            hole: NONE,
                        });
                    }
                    self.bump();
                }
                // The quote that would have ended the template is missing, so
                // its last run of text is the rest of the line. The whole
                // template is the region that did not parse.
                TokenKind::TemplateTail if self.on_an_unterminated_string() => {
                    let end = self.bump();
                    self.scratch.parts.truncate(base);
                    return Ok((self.error_expr(start.to(end)), read));
                }
                // `"${name` at the end of the file: the hole's `}` and the
                // string's quote are both missing, and the one edit writes
                // them ahead of every closer still open around it.
                TokenKind::Eof => {
                    self.hole_unclosed(hole_at, "}\"");
                    let end = self.prev_span();
                    return Ok((self.template_node(base, start.to(end), at), read));
                }
                TokenKind::TemplateTail => {
                    // `"${name"`: the lexer ended the template at a quote that
                    // came where the hole's `}` belongs.
                    if self.src.as_bytes().get(self.span().start as usize) == Some(&b'"') {
                        self.hole_unclosed(hole_at, "}");
                    }
                    if !self.text_here().is_empty() {
                        let ix = self.text_into_tree();
                        self.scratch.parts.push(PartData {
                            text: ix,
                            hole: NONE,
                        });
                    }
                    let end = self.bump();
                    return Ok((self.template_node(base, start.to(end), at), read));
                }
                _ => {
                    let found = self.found();
                    let span = self.span();
                    self.expected(
                        span,
                        "the rest of the string",
                        &found,
                        "close the template: every `${` needs a `}` and the string needs a \
                         closing quote",
                    );
                    return Err(Bail);
                }
            }
        }
    }

    /// The template whose parts are `scratch.parts` from `base` on.
    fn template_node(&mut self, base: usize, span: Span, at: u32) -> ExprId {
        let (ps, pl) = self.tree.append(since(&self.scratch.parts, base));
        self.scratch.parts.truncate(base);
        self.tree.push(Kind::Template, [ps, pl, 0, 0], span, at)
    }

    fn postfix_ops(&mut self, mut base: ExprId) -> PResult<ExprId> {
        // Every link of the chain replaces `base` with a node whose subtree
        // covers everything from here, so the start is read once from the head
        // rather than threaded down from `unary_expr`.
        let at = self.tree.subtree_start(base);
        let mut links = 0u32;
        loop {
            links = links.saturating_add(1);
            self.link(links)?;
            // Most expressions take no postfix operator at all, so the answer
            // to "is there one" comes before the span that only a link needs.
            if !starts_postfix(self.peek()) {
                return Ok(base);
            }
            let start = self.tree.span(base);
            match self.peek() {
                TokenKind::Dot => {
                    // Inside a match arm's body, a `.` that leads to `=>` is
                    // the next arm's pattern with the comma between them
                    // missing — see `arm_pattern_follows`. Stopping here is
                    // what lets `more_elements` report that one comma.
                    if self.arm_body > 0 && self.arm_pattern_follows() {
                        return Ok(base);
                    }
                    self.bump();
                    match self.peek() {
                        // Tuple element access. `t.0.1` lexes as `t` `.` `0.1`,
                        // a known wart; write `(t.0).1`.
                        TokenKind::Int => {
                            let value = self.int_value();
                            let index_span = self.span();
                            // A node holds the index in a `u32`; truncating a
                            // wider literal let the checker refuse an element
                            // nobody wrote. This refusal is the whole answer,
                            // so what stands here after it did not parse.
                            let Ok(index) = u32::try_from(value) else {
                                let raw = self.raw();
                                self.templated("invalid-tuple-index", index_span)
                                    .bind("literal", raw);
                                self.bump();
                                base =
                                    self.tree
                                        .push(Kind::Error, [0; 4], start.to(index_span), at);
                                continue;
                            };
                            self.bump();
                            base = self.tree.push(
                                Kind::TupleIndex,
                                [base.0, index, index_span.start, index_span.end],
                                start.to(index_span),
                                at,
                            );
                        }
                        TokenKind::Float => {
                            let raw = self.raw();
                            let span = self.span();
                            self.templated("float-tuple-index", span)
                                .bind("literal", raw);
                            return Err(Bail);
                        }
                        _ => {
                            let name = self.expect_name()?;
                            let span = start.to(name);
                            base = self.tree.push(
                                Kind::Field,
                                [base.0, name.start, name.end, 0],
                                span,
                                at,
                            );
                        }
                    }
                }
                TokenKind::LParen => {
                    let open = self.bump();
                    let abase = self.scratch.exprs.len();
                    while !self.list_ended(Punctuation::RParen) {
                        let e = self.expr()?;
                        self.scratch.exprs.push(e);
                        if !self.more_elements(Punctuation::RParen, "a call argument", starts_expr)
                        {
                            break;
                        }
                    }
                    let end = self.expect_close(Punctuation::RParen, "call", open)?;
                    let (ks, kl) = self.tree.append(since(&self.scratch.exprs, abase));
                    self.scratch.exprs.truncate(abase);
                    base = self
                        .tree
                        .push(Kind::Call, [base.0, ks, kl, 0], start.to(end), at);
                }
                TokenKind::LBracket => {
                    // An index holds one expression, so a spaced `[` whose
                    // group has a `,` of its own is an array literal: the next
                    // element of the list this expression is in, with the
                    // comma before it missing. See `opens_an_array`.
                    if self.prev_span().end < self.span().start && self.opens_an_array() {
                        return Ok(base);
                    }
                    let open = self.bump();
                    let index = self.expr()?;
                    let end = self.expect_close(Punctuation::RBracket, "index", open)?;
                    base = self
                        .tree
                        .push(Kind::Index, [base.0, index.0, 0, 0], start.to(end), at);
                }
                TokenKind::Question => {
                    let end = self.bump();
                    base = self
                        .tree
                        .push(Kind::Try, [base.0, 0, 0, 0], start.to(end), at);
                }
                // Type arguments, or the comparison operator that is spelled
                // the same. `type_args_in_expr` decides and rewinds if it is
                // the latter, leaving the `<` for the binary parser above.
                TokenKind::Lt => match self.type_args_in_expr() {
                    // `same<>`, reported already, reads as `same`.
                    Some(args) if args.is_empty() => {}
                    Some(args) => {
                        base = self.tree.push(
                            Kind::Generic,
                            [base.0, args.start, args.len, 0],
                            start.to(self.prev_span()),
                            at,
                        );
                    }
                    None => return Ok(base),
                },
                // The turbofish, which this language had until it did not.
                // Reported rather than accepted, because two spellings of one
                // thing is the thing itself plus a decision nobody wants to
                // make — and reported *here*, with the `::` under the caret
                // and an edit that deletes it, so that `lint --fix` and an
                // editor's quick fix migrate a file that still has it.
                //
                // Parsing continues as though the `::` had not been written:
                // one error names the whole mistake, and everything after it
                // in the file is read for what it says rather than through a
                // recovery.
                TokenKind::ColonColon => {
                    let colons = self.bump();
                    if !self.is(Punctuation::Lt) {
                        // `::` is not an operator at all any more.
                        self.templated("double-colon", colons);
                        return Err(Bail);
                    }
                    self.templated("turbofish", colons).edit(colons, "");
                    let args = self.type_args()?;
                    base = self.tree.push(
                        Kind::Generic,
                        [base.0, args.start, args.len, 0],
                        start.to(self.prev_span()),
                        at,
                    );
                }
                // With records gone, a `{` following a path is always a struct
                // literal. Nothing competes, so field shorthand is unambiguous.
                TokenKind::LBrace => {
                    base = self.struct_lit_body(base.0, start, at)?;
                }
                _ => return Ok(base),
            }
        }
    }

    /// The `{ ..base, name: value, name }` half of a struct literal, from the
    /// `{` the caller is standing on to the `}`.
    ///
    /// Shared by the two literals that have one. `head` is the type path for
    /// `World { ... }` and [`NONE`] for the anonymous `{ ... }`, whose type
    /// comes from what the expression is checked against instead. `start` is
    /// where the whole literal begins, which is the head's own start where
    /// there is a head and the `{` where there is not.
    fn struct_lit_body(&mut self, head: u32, start: Span, at: u32) -> PResult<ExprId> {
        let open = self.expect(Punctuation::LBrace)?;
        self.struct_lit_fields(head, start, at, open)
    }

    /// The same, from inside the brace — what the repair below needs, because
    /// the token it puts back was written after the `{`.
    fn struct_lit_fields(
        &mut self,
        head: u32,
        start: Span,
        at: u32,
        open: Span,
    ) -> PResult<ExprId> {
        let spread = if self.is(Punctuation::DotDot) {
            self.bump();
            let e = self.expr()?;
            self.eat(Punctuation::Comma);
            e.0
        } else {
            NONE
        };
        let fbase = self.scratch.inits.len();
        while !self.list_ended(Punctuation::RBrace) {
            let fname = self.expect_name()?;
            let value = if self.eat(Punctuation::Colon) {
                self.expr()?.0
            } else {
                NONE
            };
            let fspan = fname.to(self.prev_span());
            self.scratch.inits.push(InitData {
                name: Location::of(fname),
                value,
                span: Location::of(fspan),
            });
            if !self.more_elements(Punctuation::RBrace, "a struct-literal field", starts_name) {
                break;
            }
        }
        let end = self.expect_close(Punctuation::RBrace, "struct literal", open)?;
        let (is, il) = self.tree.append(since(&self.scratch.inits, fbase));
        self.scratch.inits.truncate(fbase);
        Ok(self
            .tree
            .push(Kind::StructLit, [head, spread, is, il], start.to(end), at))
    }

    /// Whether the `{` the parser is standing on opens an anonymous struct
    /// literal rather than a block.
    ///
    /// Two tokens, and the whole rule: a `..` spread, or a `name :` field. Both
    /// are things no statement and no expression can begin with, so a `{`
    /// followed by either is a literal and every other `{` is a block. No
    /// backtracking, no lookahead past the second token, and nothing that
    /// consults a name or a type.
    ///
    /// Shorthand *after* the first field is unaffected — `{ hi: hi, hello }` is
    /// a literal — because by then the `{` has already been decided. What the
    /// rule declines is a literal whose first field is shorthand, which is what
    /// keeps `{ name }` and `{ name, }` from being two different things.
    fn at_anonymous_struct_lit(&self) -> bool {
        self.opens_fields(self.pos)
    }

    /// Whether what follows the token at `i` is a field list by that rule.
    fn opens_fields(&self, i: usize) -> bool {
        // `at` clamps to the last token, so reading past the end reads the
        // `Eof` that is always there. Saturating rather than `+`, because the
        // repository denies arithmetic that could wrap.
        match self.kind_at(i.saturating_add(1)) {
            TokenKind::DotDot => true,
            TokenKind::Ident => self.kind_at(i.saturating_add(2)) == TokenKind::Colon,
            _ => false,
        }
    }

    /// `{ Point x: 1 }`: a struct literal's type name and the brace it belongs
    /// in front of, exchanged.
    ///
    /// One token past the rule above, and no more ambiguous than it: a block
    /// cannot begin with a name followed by a field, so a `{` whose first token
    /// is a name and whose *second* opens a field list is a literal whose type
    /// was written inside it. Nothing else in the grammar reads that way.
    fn at_exchanged_struct_lit(&self) -> bool {
        self.kind_at(self.pos.saturating_add(1)) == TokenKind::Ident
            && self.opens_fields(self.pos.saturating_add(1))
    }

    // -- patterns -----------------------------------------------------------

    fn pattern(&mut self) -> PResult<PatId> {
        // A bare name, which is always a binding: what `pattern_primary` reads
        // when nothing after the name makes it a path, a payload, an `@` or an
        // alternative. Taken only where `enter` would not refuse.
        if self.cur == TokenKind::Ident
            && self.depth < MAX_DEPTH
            && !matches!(
                self.kind_at(self.pos.saturating_add(1)),
                TokenKind::Dot
                    | TokenKind::LParen
                    | TokenKind::LBrace
                    | TokenKind::At
                    | TokenKind::Or
            )
        {
            let at = self.tree.next_pat();
            let span = self.bump();
            return Ok(self.tree.ppush(
                PatternKind::Bind,
                [span.start, span.end, NONE, 0],
                span,
                at,
            ));
        }
        self.enter()?;
        let r = self.pattern_or();
        self.leave();
        r
    }

    fn pattern_or(&mut self) -> PResult<PatId> {
        let at = self.tree.next_pat();
        let first = self.pattern_primary()?;
        if !self.is(Punctuation::Or) {
            return Ok(first);
        }
        let start = self.tree.pspan(first);
        let base = self.scratch.pats.len();
        self.scratch.pats.push(first);
        while self.eat(Punctuation::Or) {
            let p = self.pattern_primary()?;
            self.scratch.pats.push(p);
        }
        let last = self.scratch.pats.last().copied();
        let end = last.map_or(start, |p| self.tree.pspan(p));
        let (ks, kl) = self.tree.append(since(&self.scratch.pats, base));
        self.scratch.pats.truncate(base);
        Ok(self
            .tree
            .ppush(PatternKind::Or, [ks, kl, 0, 0], start.to(end), at))
    }

    fn pattern_primary(&mut self) -> PResult<PatId> {
        let at = self.tree.next_pat();
        let start = self.span();
        match self.peek() {
            TokenKind::Underscore => {
                let span = self.bump();
                Ok(self.tree.ppush(PatternKind::Wild, [0; 4], span, at))
            }
            // The trap this whole layout exists for: a negative literal's
            // *span* starts at the `-` and its *spelling* does not. `-1` has
            // `raw == "1"`, and a formatter that derived the spelling from the
            // span would print `--1`. So the literal's own extent is carried
            // in the payload, separately from the node's span.
            TokenKind::Minus => {
                self.bump();
                match self.peek() {
                    TokenKind::Int => {
                        let ix = self.literal();
                        let end = self.bump();
                        Ok(self.tree.ppush(
                            PatternKind::LitInt,
                            [ix, end.start, end.end, 1],
                            start.to(end),
                            at,
                        ))
                    }
                    TokenKind::Float => {
                        let ix = self.literal();
                        let end = self.bump();
                        Ok(self.tree.ppush(
                            PatternKind::LitFloat,
                            [ix, end.start, end.end, 1],
                            start.to(end),
                            at,
                        ))
                    }
                    _ => {
                        let found = self.found();
                        let span = self.span();
                        self.expected(
                            span,
                            "a number after `-`",
                            &found,
                            "negation applies to a numeric literal here",
                        );
                        Err(Bail)
                    }
                }
            }
            TokenKind::Int => {
                let ix = self.literal();
                let span = self.bump();
                Ok(self
                    .tree
                    .ppush(PatternKind::LitInt, [ix, span.start, span.end, 0], span, at))
            }
            TokenKind::Float => {
                let ix = self.literal();
                let span = self.bump();
                Ok(self.tree.ppush(
                    PatternKind::LitFloat,
                    [ix, span.start, span.end, 0],
                    span,
                    at,
                ))
            }
            TokenKind::Str => {
                let ix = self.text_into_tree();
                let span = self.bump();
                Ok(self
                    .tree
                    .ppush(PatternKind::LitStr, [ix, 0, 0, 0], span, at))
            }
            TokenKind::Char => {
                let value = self.char_value();
                let span = self.bump();
                Ok(self
                    .tree
                    .ppush(PatternKind::LitChar, [value, 0, 0, 0], span, at))
            }
            TokenKind::KeywordTrue => {
                let span = self.bump();
                Ok(self.tree.ppush(PatternKind::LitTrue, [0; 4], span, at))
            }
            TokenKind::KeywordFalse => {
                let span = self.bump();
                Ok(self.tree.ppush(PatternKind::LitFalse, [0; 4], span, at))
            }
            // `.Variant`, with or without a payload.
            TokenKind::Dot => {
                self.bump();
                if let Some(span) = self.leading_dot_number(start) {
                    return Ok(self.tree.ppush(PatternKind::Error, [0; 4], span, at));
                }
                let name = self.expect_name()?;
                let payload = self.pattern_payload("variant pattern")?;
                let (ns, nl) = self.tree.append(&[Location::of(name)]);
                Ok(self.tree.ppush(
                    PatternKind::Path,
                    [ns, nl, payload, 1],
                    start.to(self.prev_span()),
                    at,
                ))
            }
            TokenKind::LBracket => self.array_pattern(),
            TokenKind::LParen => {
                self.bump();
                if self.is(Punctuation::RParen) {
                    let end = self.bump();
                    return Ok(self
                        .tree
                        .ppush(PatternKind::Unit, [0; 4], start.to(end), at));
                }
                let first = self.pattern()?;
                if self.is(Punctuation::RParen) {
                    self.bump();
                    return Ok(first);
                }
                let base = self.scratch.pats.len();
                self.scratch.pats.push(first);
                while self.more_elements(
                    Punctuation::RParen,
                    "a tuple-pattern element",
                    starts_pattern,
                ) {
                    if self.is(Punctuation::RParen) {
                        break;
                    }
                    let p = self.pattern()?;
                    self.scratch.pats.push(p);
                }
                let end = self.expect_close(Punctuation::RParen, "tuple pattern", start)?;
                let (ks, kl) = self.tree.append(since(&self.scratch.pats, base));
                self.scratch.pats.truncate(base);
                Ok(self
                    .tree
                    .ppush(PatternKind::Tuple, [ks, kl, 0, 0], start.to(end), at))
            }
            kind if kind == TokenKind::Ident || self.renamed.contains(&kind) => {
                let first = self.expect_name()?;
                // The token *after* the identifier decides what this is, never
                // what the identifier means.
                if self.is(Punctuation::Dot) {
                    let nbase = self.scratch.names.len();
                    self.scratch.names.push(Location::of(first));
                    while self.eat(Punctuation::Dot) {
                        let n = self.expect_name()?;
                        self.scratch.names.push(Location::of(n));
                    }
                    let payload = self.pattern_payload("variant pattern")?;
                    let (ns, nl) = self.tree.append(since(&self.scratch.names, nbase));
                    self.scratch.names.truncate(nbase);
                    return Ok(self.tree.ppush(
                        PatternKind::Path,
                        [ns, nl, payload, 0],
                        start.to(self.prev_span()),
                        at,
                    ));
                }
                if self.is(Punctuation::LParen) || self.is(Punctuation::LBrace) {
                    let payload = self.pattern_payload("struct pattern")?;
                    let (ns, nl) = self.tree.append(&[Location::of(first)]);
                    return Ok(self.tree.ppush(
                        PatternKind::Path,
                        [ns, nl, payload, 0],
                        start.to(self.prev_span()),
                        at,
                    ));
                }
                // A bare identifier is ALWAYS a binding.
                let sub = if self.eat(Punctuation::At) {
                    self.pattern_primary()?.0
                } else {
                    NONE
                };
                let span = start.to(self.prev_span());
                Ok(self.tree.ppush(
                    PatternKind::Bind,
                    [first.start, first.end, sub, 0],
                    span,
                    at,
                ))
            }
            _ => {
                // The name written in front of the `let` that binds it. A bare
                // identifier is always a binding, wherever it was written.
                if let Some(span) = self.take_early(TokenKind::Ident) {
                    return Ok(self.tree.ppush(
                        PatternKind::Bind,
                        [span.start, span.end, NONE, 0],
                        span,
                        at,
                    ));
                }
                if let Some(bound) = self.keyword_binding(start, at) {
                    return bound;
                }
                let found = self.found();
                let span = self.span();
                self.expected(
                    span,
                    "a pattern",
                    &found,
                    "write a pattern: a binding, a literal, `.Variant`, or `_`",
                );
                Err(Bail)
            }
        }
    }

    /// `let (match, b) = ...` and `match @ 1 =>`: a keyword where a binding
    /// goes, reported once and bound under it. `None` where the keyword is
    /// not followed by what ends a binding.
    #[cold]
    #[inline(never)]
    fn keyword_binding(&mut self, start: Span, at: u32) -> Option<PResult<PatId>> {
        let ends = matches!(
            self.kind_at(self.pos.saturating_add(1)),
            TokenKind::Comma
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RBrace
                | TokenKind::At
                | TokenKind::FatArrow
                | TokenKind::Eq
                | TokenKind::Colon
        );
        if !ends || !self.at_bindable_keyword() {
            return None;
        }
        let first = self.reserved_name();
        let sub = if self.eat(Punctuation::At) {
            match self.pattern_primary() {
                Ok(p) => p.0,
                Err(e) => return Some(Err(e)),
            }
        } else {
            NONE
        };
        let span = start.to(self.prev_span());
        Some(Ok(self.tree.ppush(
            PatternKind::Bind,
            [first.start, first.end, sub, 0],
            span,
            at,
        )))
    }

    /// A variant or struct pattern's payload, as an index into the payload
    /// table or [`NONE`]. `braced` names the construct a `{` opens, for the
    /// message when its `}` is missing.
    fn pattern_payload(&mut self, braced: &str) -> PResult<u32> {
        if self.is(Punctuation::LParen) {
            let open = self.bump();
            let base = self.scratch.pats.len();
            while !self.list_ended(Punctuation::RParen) {
                let p = self.pattern()?;
                self.scratch.pats.push(p);
                if !self.more_elements(
                    Punctuation::RParen,
                    "a variant-pattern field",
                    starts_pattern,
                ) {
                    break;
                }
            }
            self.expect_close(Punctuation::RParen, "variant payload pattern", open)?;
            let (s, l) = self.tree.append(since(&self.scratch.pats, base));
            self.scratch.pats.truncate(base);
            return Ok(self.tree.push_payload(PatPayloadData {
                record: false,
                rest: false,
                start: s,
                len: l,
            }));
        }
        if self.is(Punctuation::LBrace) {
            let open = self.bump();
            let base = self.scratch.fpats.len();
            let mut rest = false;
            while !self.list_ended(Punctuation::RBrace) {
                if self.is(Punctuation::DotDot) {
                    self.bump();
                    rest = true;
                    self.eat(Punctuation::Comma);
                    break;
                }
                let name = self.expect_name()?;
                let pattern = if self.eat(Punctuation::Colon) {
                    self.pattern()?.0
                } else {
                    NONE
                };
                let span = name.to(self.prev_span());
                self.scratch.fpats.push(FieldPatData {
                    name: Location::of(name),
                    pattern,
                    span: Location::of(span),
                });
                if !self.more_elements(Punctuation::RBrace, "a field pattern", starts_field_pattern)
                {
                    break;
                }
            }
            self.expect_close(Punctuation::RBrace, braced, open)?;
            let (s, l) = self.tree.append(since(&self.scratch.fpats, base));
            self.scratch.fpats.truncate(base);
            return Ok(self.tree.push_payload(PatPayloadData {
                record: true,
                rest,
                start: s,
                len: l,
            }));
        }
        Ok(NONE)
    }

    fn array_pattern(&mut self) -> PResult<PatId> {
        let at = self.tree.next_pat();
        let start = self.expect(Punctuation::LBracket)?;
        let base = self.scratch.pats.len();
        // `Option<Option<Ident>>` in three states: absent, present and
        // anonymous, present and named.
        let mut rest_kind = 0u32;
        let mut rest_name = 0u32;
        while !self.list_ended(Punctuation::RBracket) {
            // A rest ends the list, so a second `..` is never read as one: it
            // is a pattern after the rest, which is what is reported.
            if self.is(Punctuation::DotDot) {
                self.bump();
                let name = if matches!(self.peek(), TokenKind::Ident) {
                    Some(self.expect_name()?)
                } else {
                    None
                };
                match name {
                    Some(n) => {
                        rest_kind = 2;
                        rest_name = self.tree.push_name(Location::of(n));
                    }
                    None => rest_kind = 1,
                }
                self.eat(Punctuation::Comma);
                // Rest patterns bind only at the end: `[first, ..rest]` is
                // legal, `[..init, last]` is not.
                if !self.is(Punctuation::RBracket) {
                    let span = self.span();
                    self.templated("rest-pattern-not-last", span);
                    return Err(Bail);
                }
                break;
            }
            let p = self.pattern()?;
            self.scratch.pats.push(p);
            if !self.more_elements(
                Punctuation::RBracket,
                "an array-pattern element",
                starts_element_pattern,
            ) {
                break;
            }
        }
        let end = self.expect_close(Punctuation::RBracket, "array pattern", start)?;
        let (ks, kl) = self.tree.append(since(&self.scratch.pats, base));
        self.scratch.pats.truncate(base);
        Ok(self.tree.ppush(
            PatternKind::Array,
            [ks, kl, rest_kind, rest_name],
            start.to(end),
            at,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) -> Module {
        let p = parse(src, FileId(0));
        assert!(
            p.errors.is_empty(),
            "unexpected errors in {src:?}: {:#?}",
            p.errors
        );
        p.module
    }

    fn bad(src: &str) -> Vec<Diagnostic> {
        let p = parse(src, FileId(0));
        assert!(!p.errors.is_empty(), "expected an error in {src:?}");
        p.errors
    }

    /// Runs `f` with the stack the toolchain gives itself.
    ///
    /// Parsing to [`MAX_DEPTH`] costs about a megabyte and a half of frames,
    /// which the `buri` binary has room for — it reserves `STACK` in `main.rs`
    /// precisely so that anything the parser accepts is something every later
    /// stage can walk — and a test thread, at two megabytes, does not. The
    /// limits below are what the *product* promises, so they are checked
    /// against the product's stack rather than the harness's.
    fn on_the_toolchain_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(f)
            .expect("a thread")
            .join()
            .expect("the case does not panic");
    }

    #[test]
    fn imports() {
        ok(r#"from "core/list" import { map, filter };"#);
        ok(r#"from "core/list" import { map as listMap };"#);
        ok(r#"from "core/list" import * as list;"#);
        ok(r#"from "//lib/money/cents.buri" export { Cents, fromCents };"#);
    }

    #[test]
    fn bare_namespace_import_is_not_derivable() {
        let e = bad(r#"from "core/list" import *;"#);
        assert!(e[0].message.contains("must be named"));
    }

    #[test]
    fn declarations() {
        ok("export fn area(self): Int { self.height * self.width }");
        ok("struct Meters(export F64);");
        ok("struct User { export id: UserId, name: Str }");
        ok("enum Shape { Empty, Circle(Float), Rect { width: Float, height: Float } }");
        ok("type Handler<T> = fn(T) => Result<(), Str>;");
        ok("let MAX: Int = 5;");
        ok("export let MAX: Int = 5;");
        ok("trait Ordered { fn compare(self, other: Self): Order; }");
        ok("effect Fs { fn readFile(self, path: Str): Result<Str, IoError>; }");
        ok("impl Ordered for Version { fn compare(self, other: Version): Order { .Equal } }");
        ok("derive Equal, Ordered, Show for Playlist;");
        ok("context Fixture { Allocator: alloc(), Fs: fs() }");
        ok(r#"test "pads the cents place" { let x = 1; }"#);
    }

    #[test]
    fn comparison_is_non_associative() {
        let e = bad("fn f(): Bool { a < b < c }");
        assert!(e[0].message.contains("non-associative"));
    }

    #[test]
    fn else_is_mandatory() {
        let e = bad("fn f(): Int { if (c) { 1 } }");
        assert!(e[0].message.contains("`else`"));
    }

    #[test]
    fn block_like_cannot_head_a_postfix_chain() {
        // `match (x) { ... }.field` must not parse: the `.field` is left over.
        let e = bad("fn f(): Int { match (x) { _ => 1 }.field }");
        assert!(!e.is_empty());
    }

    #[test]
    fn struct_literal_after_a_path() {
        ok("fn f(): Point { Point { x: 1, y: 2 } }");
        // Shorthand works, because nothing competes with it.
        ok("fn f(): Point { Point { x, y } }");
        ok("fn f(): Point { Point { ..p, x: 1 } }");
    }

    #[test]
    fn a_bare_brace_is_a_block() {
        let m = ok("fn f(): Int { { let n = 1; n } }");
        assert_eq!(m.items.len(), 1);
    }

    #[test]
    fn lambda_is_not_a_bare_operand() {
        bad("fn f(): Int { 2 * fn(x) => x }");
        ok("fn f(): Int { 2 * (fn(x: Int) => x)(3) }");
    }

    #[test]
    fn type_arguments_in_an_expression() {
        ok("fn f(): Int { identity<Int>(7) }");
        ok("fn f(): [Int] { list.empty<Int>() }");
        ok("fn f(): Int { map.new<Str, Int>() }");
        ok("fn f(): Int { list.empty<[Int]>() }");
        ok("fn f(): Int { list.empty<fn(Int) => Int>() }");
        ok("fn f(): Int { list.empty<(Str, Int)>() }");
        // A generic function used as a value, with no call to pin it.
        ok("fn f(): Int { let g = identity<Int>; g(7) }");
        // Not the head of the chain: type arguments in the middle of one.
        ok("fn f(): Int { s.parse<Int>().unwrap<Int>(0) }");
        ok("fn f(): Int { list.empty<Int>()? }");
    }

    /// The other reading of the same tokens. None of these is a call.
    #[test]
    fn a_less_than_is_still_a_comparison() {
        ok("fn f(): Bool { a < b }");
        ok("fn f(): Bool { a<b }");
        ok("fn f(): Bool { f() < g() }");
        ok("fn f(): Bool { x < y && y > z }");
        ok("fn f(): Bool { h(a < b, c) }");
        ok("fn f(): Bool { [a < b, c > d] }");
        ok("fn f(): Bool { match (x) { n if n < 1 => true, _ => false } }");
        ok("fn f(): Int { if (a < b) { 1 } else { 2 } }");
        ok("fn f(): Bool { P { flag: a < b } }");
        // `>` closes a plausible list, but what follows can begin an operand,
        // so the comparison reading stands — and it is a chained one.
        let e = bad("fn f(): Bool { a < b > c }");
        assert!(
            e[0].message.contains("non-associative"),
            "{:?}",
            e[0].message
        );
        // The same, one argument list deeper: `f(a < b, c > d)` is two
        // comparisons, not `f<a, c>` applied to `d`.
        ok("fn f(): Bool { h(a < b, c > d) }");
    }

    /// `a < b > (c)` is the one shape both readings parse. The comparison
    /// reading of it is a chained comparison, which is not a program, so the
    /// call reading wins — that is the whole point of the new spelling.
    #[test]
    fn type_arguments_win_when_a_call_follows() {
        let m = ok("fn f(): Bool { a < b > (c) }");
        assert_eq!(m.items.len(), 1);
    }

    #[test]
    fn the_turbofish_is_gone() {
        let e = bad("fn f(): [Int] { list.empty::<Int>() }");
        assert_eq!(e.len(), 1, "one error names the whole mistake: {e:#?}");
        assert!(e[0].message.contains("without `::`"), "{:?}", e[0].message);
        assert_eq!(e[0].code.as_deref(), Some("turbofish"));
        // The fix is mechanical, so it travels as bytes: delete the `::`.
        assert_eq!(e[0].edits.len(), 1);
        assert_eq!(e[0].edits[0].replacement, "");
        let at = e[0].edits[0].at;
        let src = "fn f(): [Int] { list.empty::<Int>() }";
        assert_eq!(src.get(at.start as usize..at.end as usize), Some("::"));
    }

    #[test]
    fn const_is_the_old_spelling_of_a_module_level_let() {
        let src = "const MAX: Int = 5;";
        let e = bad(src);
        assert_eq!(e.len(), 1, "one error names the whole mistake: {e:#?}");
        assert_eq!(e[0].code.as_deref(), Some("const-declaration"));
        // The fix is mechanical, so it travels as bytes: `const` becomes `let`.
        assert_eq!(e[0].edits.len(), 1);
        assert_eq!(e[0].edits[0].replacement, "let");
        let at = e[0].edits[0].at;
        assert_eq!(src.get(at.start as usize..at.end as usize), Some("const"));
    }

    #[test]
    fn self_is_written_without_a_type() {
        let src = "impl Square { fn area(self: Square): Int { 1 } }";
        let e = bad(src);
        assert_eq!(e.len(), 1, "one error names the whole mistake: {e:#?}");
        assert_eq!(e[0].code.as_deref(), Some("typed-self"));
        // The fix is mechanical, so it travels as bytes: the whole parameter
        // is replaced, which is what makes `self : Square` come out right too.
        assert_eq!(e[0].edits.len(), 1);
        assert_eq!(e[0].edits[0].replacement, "self");
        let at = e[0].edits[0].at;
        assert_eq!(
            src.get(at.start as usize..at.end as usize),
            Some("self: Square")
        );
    }

    #[test]
    fn a_variant_carries_no_export_of_its_own() {
        let src = "export enum Shape { export Circle(Float), Square(Float) }";
        let e = bad(src);
        assert_eq!(e.len(), 1, "one error names the whole mistake: {e:#?}");
        assert_eq!(e[0].code.as_deref(), Some("variant-export"));
        // The fix is mechanical, so it travels as bytes: the keyword and the
        // space after it go together, however wide the space was.
        assert_eq!(e[0].edits.len(), 1);
        assert_eq!(e[0].edits[0].replacement, "");
        let at = e[0].edits[0].at;
        assert_eq!(src.get(at.start as usize..at.end as usize), Some("export "));
    }

    /// A payload field has the enum's visibility too, so `export` there is the
    /// same mistake and gets the same code.
    #[test]
    fn a_variants_payload_field_carries_no_export_either() {
        let e = bad("export enum Shape { Rect { export width: Float } }");
        assert_eq!(e.len(), 1, "{e:#?}");
        assert_eq!(e[0].code.as_deref(), Some("variant-export"));
    }

    /// The variant is read past the keyword, so the enum is still an enum and
    /// nothing after it is reported through a recovery.
    #[test]
    fn an_exported_variant_is_still_read_as_a_variant() {
        let e = bad("export enum Shape { export Circle(Float), Square(Float), Empty }");
        assert_eq!(e.len(), 1, "{e:#?}");
    }

    /// The annotation is read and discarded, so the rest of the signature is
    /// read for what it says.
    #[test]
    fn an_annotated_self_is_still_read_as_a_method() {
        let e = bad("impl Square { fn scaled(self: Square, factor: Int): Int { factor } }");
        assert_eq!(e.len(), 1, "{e:#?}");
    }

    /// The declaration is read past the keyword, so nothing after it in the
    /// file is reported through a recovery.
    #[test]
    fn a_const_declaration_is_still_read_as_a_declaration() {
        let e = bad("const MAX: Int = 5;\nfn f(): Int { MAX }");
        assert_eq!(e.len(), 1, "{e:#?}");
    }

    #[test]
    fn colon_colon_is_not_an_operator() {
        let e = bad("fn f(): Int { list::empty() }");
        assert!(
            e[0].message.contains("`::` is not an operator"),
            "{:?}",
            e[0].message
        );
    }

    #[test]
    fn patterns() {
        ok("fn f(): Int { match (x) { .Some(n) if n > 0 => 1, .None => 2, _ => 3 } }");
        ok("fn f(): Int { match (x) { Point { x: 0, y } => y, anything => anything.x } }");
        ok("fn f(): Int { match (xs) { [] => 0, [x, ..rest] => x } }");
        ok("fn f(): Int { match (x) { whole @ .Circle(r) => 1, _ => 0 } }");
        ok("fn f(): Int { match (x) { .Circle(_) | .Empty => 1, _ => 0 } }");
        ok("fn f(): Int { match (u) { User { id, .. } => 1 } }");
    }

    #[test]
    fn rest_pattern_must_come_last() {
        let e = bad("fn f(): Int { match (xs) { [..init, last] => 1 } }");
        assert!(e.iter().any(|d| d.message.contains("must come last")));
    }

    #[test]
    fn templates_nest_blocks() {
        ok(r#"fn f(): Int { let s = "n = ${ { let x = 1; x } }"; 0 }"#);
    }

    #[test]
    fn tuple_index_chain_needs_parens() {
        let e = bad("fn f(): Int { t.0.1 }");
        assert!(e.iter().any(|d| d.message.contains("lexes as a float")));
        ok("fn f(): Int { (t.0).1 }");
    }

    #[test]
    fn let_ctx_takes_no_annotation() {
        ok("fn f(): Int { let ctx = context { Allocator: host.alloc }; 0 }");
    }

    #[test]
    fn expression_statements_parse_and_are_checked_later() {
        // The grammar admits `Expr ";"`; restricting it to test sources and to
        // type `()` is a static rule, not a grammar one.
        let m = ok(r#"test "t" { assert.equal(a, b); }"#);
        assert_eq!(m.items.len(), 1);
    }

    #[test]
    fn recovery_reports_more_than_one_error() {
        let p = parse("fn a(: Int { } \n fn b(): Int { 1 }", FileId(0));
        assert!(!p.errors.is_empty());
        // The good declaration after the bad one is still parsed.
        assert!(p
            .module
            .items
            .iter()
            .any(|i| matches!(i, Item::Fn(f) if p.module.tree.name(f.name) == "b")));
    }

    /// An `impl` body that holds something other than a method, followed by
    /// another item, used to hang: `fn_decl` bailed without consuming and
    /// `sync_item` stopped at the next keyword without consuming, so the
    /// method loop spun. `{ ... }` is how documentation elides a body, which
    /// is how this was found.
    #[test]
    fn a_malformed_impl_body_does_not_hang() {
        for src in [
            "struct V(Int);\nimpl V { ... }\nderive Equal for V;",
            "impl Ordered for V { ... }\nfn after(): Int { 1 }",
            "trait T { ... }\nstruct W(Int);",
            "impl V { ... }",
        ] {
            let p = parse(src, FileId(0));
            assert!(!p.errors.is_empty(), "expected a diagnostic for `{src}`");
        }
        // Recovery still reaches the item after the malformed body.
        let p = parse("impl V { ... }\nfn after(): Int { 1 }", FileId(0));
        assert!(
            p.module
                .items
                .iter()
                .any(|i| matches!(i, Item::Fn(f) if p.module.tree.name(f.name) == "after")),
            "the declaration after a malformed `impl` should still parse"
        );
    }

    /// Everything the parser walks is walked again by every stage after it, so
    /// the depth of what it hands on is the depth of a later stage's stack.
    /// Each of these overflowed one of those stacks.
    #[test]
    fn nesting_past_the_limit_is_a_diagnostic() {
        on_the_toolchain_stack(|| {
            let n = 10_000;
            for (what, src) in [
                (
                    "parentheses",
                    format!("fn f(): I32 {{ {}1{} }}", "(".repeat(n), ")".repeat(n)),
                ),
                (
                    "arrays",
                    format!("fn f(): I32 {{ {}1{} }}", "[".repeat(n), "]".repeat(n)),
                ),
                (
                    "blocks",
                    format!("fn f(): I32 {{ {}1{} }}", "{".repeat(n), "}".repeat(n)),
                ),
                (
                    "types",
                    format!("fn f(): {}I32{} {{ 1 }}", "List<".repeat(n), ">".repeat(n)),
                ),
                (
                    "patterns",
                    format!(
                        "fn f(): I32 {{ match (1) {{ {}a{} => 1, _ => 0 }} }}",
                        "[".repeat(n),
                        "]".repeat(n)
                    ),
                ),
            ] {
                let errors = bad(&src);
                assert!(
                    errors
                        .iter()
                        .any(|e| e.message.contains("nests too deeply")),
                    "{what}: {:?}",
                    errors.iter().map(|e| &e.message).collect::<Vec<_>>()
                );
            }
        });
    }

    /// A prefix operator recurses into itself, and used to do it without
    /// spending the budget: a hundred thousand `!`s overflowed the stack while
    /// parsing rather than producing a diagnostic.
    #[test]
    fn a_prefix_operator_chain_spends_the_nesting_budget() {
        on_the_toolchain_stack(|| {
            for op in ["!", "-", "~"] {
                let errors = bad(&format!("fn f(): I32 {{ {}1 }}", op.repeat(100_000)));
                assert!(
                    errors
                        .iter()
                        .any(|e| e.message.contains("nests too deeply")),
                    "a chain of `{op}` was accepted"
                );
            }
        });
    }

    /// `a + b + c`, `x.f().g()` and `if … else if …` are built by looping, so
    /// the parser's own stack was never the problem — but each link is a node,
    /// and the tree is as deep as the chain is long.
    #[test]
    fn a_chain_past_the_limit_is_a_diagnostic() {
        on_the_toolchain_stack(|| {
            let n = MAX_CHAIN as usize + 10;
            for (what, src) in [
                (
                    "addition",
                    format!("fn f(): I32 {{ 1{} }}", " + 1".repeat(n)),
                ),
                (
                    "conjunction",
                    format!("fn f(): Bool {{ true{} }}", " && true".repeat(n)),
                ),
                (
                    "method calls",
                    format!("fn f(): I32 {{ 1{} }}", ".abs()".repeat(n)),
                ),
                (
                    "else-if",
                    format!(
                        "fn f(x: I32): I32 {{ {}{{ -1 }} }}",
                        "if (x == 1) { 1 } else ".repeat(n)
                    ),
                ),
            ] {
                let errors = bad(&src);
                assert!(
                    errors
                        .iter()
                        .any(|e| e.message.contains("chain is too long")),
                    "{what}: {:?}",
                    errors.iter().map(|e| &e.message).collect::<Vec<_>>()
                );
            }
        });
    }

    /// The budget is large because the code that reaches it is generated: a
    /// protobuf decoder is one `else if` per field. A schema with a thousand
    /// fields is nobody's mistake, so a thousand links parse.
    #[test]
    fn a_chain_the_length_generated_code_reaches_parses() {
        on_the_toolchain_stack(|| {
            let chain: String = (0..1_000)
                .map(|i| format!("if (x == {i}) {{ {i} }} else "))
                .collect();
            ok(&format!("fn f(x: I32): I32 {{ {chain}{{ -1 }} }}"));
            ok(&format!("fn g(): I32 {{ 1{} }}", " + 1".repeat(1_000)));
        });
    }

    /// One syntax error per location used to be a scan of every error reported
    /// so far, which is quadratic in a file that produces a lot of them — and a
    /// truncated or generated file produces a lot of them.
    ///
    /// Counted in this thread's instructions, the fewest of three parses after
    /// one that warms up, so load can't move it: forty thousand errors cost 2.0
    /// times twenty thousand, and the scan made it 3.6. Off macOS hardware
    /// nothing counts, and this checks only that the errors are reported.
    #[test]
    fn a_file_full_of_errors_is_read_in_time_proportional_to_its_size() {
        let cost = |n: usize| {
            let src: String = (0..n).map(|_| "fn ;\n").collect();
            buri_diagnostics::profile::fewest(3, |steps| {
                let p = steps.step(|| parse(&src, FileId(0)));
                assert!(
                    p.errors.len() >= n,
                    "{n} broken declarations reported {} errors",
                    p.errors.len()
                );
            })
            .iter()
            .sum::<u64>()
        };
        let (small, large) = (cost(20_000), cost(40_000));
        if small == 0 {
            return;
        }
        let ratio = large as f64 / small as f64;
        assert!(
            ratio <= 2.5,
            "forty thousand errors cost {large} instructions, {ratio:.2} times the {small} \
             twenty thousand did"
        );
    }

    #[test]
    fn contracts_and_invariants_parse_and_format() {
        let src = "\
export struct Span {
    export start: Int,
    export end: Int,
    invariant (self.start >= 0),
    invariant (self.start <= self.end),
}

export fn clamp(x: Int, lo: Int, hi: Int): Int
    requires (lo <= hi)
    ensures (lo <= return && return <= hi)
{
    if (x < lo) { lo } else if (x > hi) { hi } else { x }
}

fn scan(xs: [Int], i: Int): Bool
    requires (0 <= i && i <= xs.length())
    recurses (i increases)
    terminates (i == xs.length())
    ensures (forall (k: Int) (0 <= k && k < xs.length() => xs.at(k) >= 0))
{
    true
}

export lemma preserved(n: Int)
    requires (n >= 0)
    ensures (n + 1 > 0)
    recurses (n decreases)
{
    if (n > 0) {
        preserved(n - 1)
    } else {
        ()
    }
}
";
        let p = parse(src, FileId(0));
        assert!(p.errors.is_empty(), "unexpected errors: {:?}", p.errors);
        assert_eq!(p.module.items.len(), 4);
        let Item::Struct(s) = &p.module.items[0] else {
            panic!("expected struct");
        };
        assert_eq!(p.module.tree.list(s.invariants).len(), 2);
        let Item::Fn(clamp) = &p.module.items[1] else {
            panic!("expected fn clamp");
        };
        assert!(!clamp.is_lemma);
        assert_eq!(p.module.tree.fn_contracts(clamp.contracts).len(), 2);
        let Item::Fn(scan) = &p.module.items[2] else {
            panic!("expected fn scan");
        };
        assert_eq!(p.module.tree.fn_contracts(scan.contracts).len(), 4);
        let Item::Fn(lem) = &p.module.items[3] else {
            panic!("expected lemma preserved");
        };
        assert!(lem.is_lemma);
        assert!(lem.exported);
        assert_eq!(p.module.tree.fn_contracts(lem.contracts).len(), 3);

        let formatted = crate::formatting::source(src).expect("formatted");
        let reparsed = parse(&formatted, FileId(0));
        assert!(
            reparsed.errors.is_empty(),
            "formatted code failed to reparse:\n{formatted}\nerrors: {:?}",
            reparsed.errors
        );
        let formatted2 = crate::formatting::source(&formatted).expect("idempotent");
        assert_eq!(formatted, formatted2, "formatter is not idempotent");
    }

    #[test]
    fn ghost_fields_and_old_parse_and_format() {
        let src = "\
export struct Dispenser {
    export next: Int,
    export ghost issued: Set<Int>,
    ghost note: Int,
    invariant (self.next >= 0),
}

struct Plain {
    ghost: Int,
}

export fn issue(d: Dispenser): Int
    ensures (!old(d.issued).has(return))
{
    d.next
}
";
        let p = parse(src, FileId(0));
        assert!(p.errors.is_empty(), "unexpected errors: {:?}", p.errors);
        let Item::Struct(disp) = &p.module.items[0] else {
            panic!("expected Dispenser struct");
        };
        let StructBody::Record(fields) = disp.body else {
            panic!("expected record struct");
        };
        let fs = p.module.tree.list(fields);
        assert_eq!(fs.len(), 3);
        assert!(!fs[0].ghost);
        assert!(fs[1].exported && fs[1].ghost);
        assert!(!fs[2].exported && fs[2].ghost);

        let Item::Struct(plain) = &p.module.items[1] else {
            panic!("expected Plain struct");
        };
        let StructBody::Record(pfields) = plain.body else {
            panic!("expected record struct");
        };
        let pfs = p.module.tree.list(pfields);
        assert_eq!(pfs.len(), 1);
        assert!(!pfs[0].ghost);
        assert_eq!(p.module.tree.name(pfs[0].name), "ghost");

        let formatted = crate::formatting::source(src).expect("formatted");
        assert!(formatted.contains("export ghost issued: Set<Int>,"));
        assert!(formatted.contains("ghost note: Int,"));
        assert!(formatted.contains("ghost: Int,"));
        assert!(formatted.contains("ensures (!old(d.issued).has(return))"));
        let formatted2 = crate::formatting::source(&formatted).expect("idempotent");
        assert_eq!(formatted, formatted2, "formatter is not idempotent");
    }

    #[test]
    fn refinement_parses_and_formats() {
        let src = "\
refinement TwoListQueueRefinement<C: Allocator> {
    project(ctx: C, q: TwoListQueue): [Int] {
        q.front.reverse(ctx).concat(ctx, q.back)
    }

    init empty(ctx: C): concreteEmpty() => [];

    step enqueue(ctx: C, q: TwoListQueue, x: Int):
        concreteEnqueue(ctx, q, x) => project(ctx, q).push(ctx, x);

    internal rebalance(ctx: C, q: TwoListQueue)
        requires (q.front.length() == 0 && q.back.length() > 0)
        decreases (q.back.length()):
        rebalance(ctx, q);

    step dequeue(ctx: C, q: TwoListQueue)
        ensures (project(ctx, q).length() >= 0);
}
";
        let p = parse(src, FileId(0));
        assert!(p.errors.is_empty(), "unexpected errors: {:?}", p.errors);
        assert_eq!(p.module.items.len(), 1);
        let Item::Refinement(r) = &p.module.items[0] else {
            panic!("expected refinement");
        };
        assert_eq!(p.module.tree.list(r.clauses).len(), 5);

        let formatted = crate::formatting::source(src).expect("formatted");
        let reparsed = parse(&formatted, FileId(0));
        assert!(
            reparsed.errors.is_empty(),
            "formatted refinement failed to reparse:\n{formatted}\nerrors: {:?}",
            reparsed.errors
        );
        let formatted2 = crate::formatting::source(&formatted).expect("idempotent");
        assert_eq!(formatted, formatted2, "formatter is not idempotent");
    }
}
