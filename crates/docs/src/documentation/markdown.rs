//! Just enough Markdown to serve the documentation from the binary.
//!
//! This is not a CommonMark implementation and does not want to be. The corpus
//! it reads is one we write, so it needs exactly three things and needs them to
//! be exact: where the fenced blocks are (the doctest harness compiles them),
//! where the headings are (assembly numbers them and search ranks on them), and
//! a terminal rendering a reader will accept. Where the links point is only
//! asked by the documents' tests, so it lives with them.
//!
//! The rules it deliberately does not implement — setext headings, reference
//! links, HTML blocks, `~~~` fences — are rejected or ignored rather than
//! half-supported, because a document that renders differently here than on
//! GitHub is a second source of truth, which is the thing this whole feature
//! exists to prevent.
//!
//! Nothing here may panic on the text it is handed. Most of the corpus ships
//! inside the binary, but `buri docs test` reads any markdown file in the
//! repository you are standing in, and the API reference renders `///`
//! comments out of somebody else's source — so a document with an emoji at an
//! awkward offset or a fence nobody closed is ordinary input, not an anomaly.
#![allow(
    clippy::arithmetic_side_effects,
    reason = "every operand is a byte offset into, or the length of, a `&str` already in memory, \
              so a sum is bounded by that string's length and cannot overflow; the subtractions, \
              which can underflow, are guarded or saturating at each site"
)]

use std::fmt::Write as _;

// ---------------------------------------------------------------------------
// Fences
// ---------------------------------------------------------------------------

/// Tracks whether a line walk is inside a fenced block.
///
/// Every scanner in this file shares it. They must agree on where the fences
/// are or they disagree about the document: if `headings` closed a block that
/// `fences` left open, a heading inside a quoted example would be numbered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Where {
    /// Ordinary prose.
    Outside,
    /// The ``` line that opens or closes a block.
    Delimiter,
    /// Inside a fenced block.
    Inside,
}

#[derive(Default)]
struct FenceState {
    open: bool,
}

impl FenceState {
    fn feed(&mut self, line: &str) -> Where {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("```") else {
            return if self.open {
                Where::Inside
            } else {
                Where::Outside
            };
        };
        if self.open {
            // Only a bare ``` closes, per CommonMark. That is what lets a
            // document quote a fenced block inside a ```text block.
            if rest.trim().is_empty() {
                self.open = false;
                return Where::Delimiter;
            }
            return Where::Inside;
        }
        self.open = true;
        Where::Delimiter
    }
}

/// A parsed fence info string: ```` ```buri run wrap=body ctx=alloc ````.
///
/// The first word is the language, and lives on the [`Fence`] rather than
/// here: it is readable from a fence whose info string does not parse, and a
/// fence with no language at all is a bare ```` ``` ````. At most one further
/// bare word is the mode. Everything else is `key=value`, with `"` around a
/// value that has spaces.
///
/// There is deliberately no `Default`: an `Info` only ever comes from
/// [`parse_info`], so there is no such thing as an info string that failed to
/// parse and yet produced one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub mode: Option<String>,
    pub keys: Vec<(String, String)>,
}

impl Info {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.keys
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// A `key=a,b,c` list, empty when the key is absent.
    pub fn list(&self, key: &str) -> Vec<String> {
        match self.get(key) {
            None => Vec::new(),
            Some(v) => v
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        }
    }
}

/// Splits an info string into words, keeping a double-quoted value in one
/// piece so `file="lib/a b/server.txtpb"` survives.
fn info_words(raw: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in raw.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if quoted {
        return Err(format!(
            "unterminated `\"` in the fence info string `{}`",
            raw.trim()
        ));
    }
    if any {
        words.push(cur);
    }
    Ok(words)
}

/// The language word of an info string: everything up to the first space.
///
/// Readable whether or not the rest of the info string parses, which is what
/// lets a malformed ```` ```buri ```` fence still be routed to the code that
/// knows how to complain about it.
fn info_lang(raw: &str) -> &str {
    raw.split_whitespace().next().unwrap_or("")
}

pub fn parse_info(raw: &str) -> Result<Info, String> {
    let words = info_words(raw)?;
    let mut info = Info {
        mode: None,
        keys: Vec::new(),
    };
    for (i, w) in words.iter().enumerate() {
        if i == 0 {
            continue;
        }
        match w.split_once('=') {
            Some((k, v)) => {
                if k.is_empty() {
                    return Err(format!("`{w}` has no key before its `=`"));
                }
                if info.keys.iter().any(|(existing, _)| existing == k) {
                    return Err(format!("`{k}` is given twice"));
                }
                info.keys.push((k.to_string(), v.to_string()));
            }
            None => {
                if let Some(first) = &info.mode {
                    return Err(format!(
                        "`{first}` and `{w}` are both modes; a fence takes at most one"
                    ));
                }
                info.mode = Some(w.clone());
            }
        }
    }
    Ok(info)
}

#[derive(Clone, Debug)]
pub struct Fence<'a> {
    /// The fence's language, or `""` for a bare ```` ``` ````.
    pub lang: &'a str,
    /// The rest of the info string, or the reason it does not parse.
    ///
    /// A `Result` rather than a best effort: a fence whose info string is
    /// malformed used to fall back to an empty `Info`, which read as "a fence
    /// in no language" and so was neither compiled nor reported.
    pub info: Result<Info, String>,
    /// The info string exactly as written, for error messages.
    pub raw_info: &'a str,
    /// The block's contents, with the opener's indentation removed and a
    /// trailing newline if non-empty.
    pub body: String,
    /// 1-based line of the ``` that opens the block.
    pub line: usize,
    /// 1-based line of the block's first content line.
    pub body_line: usize,
    pub indent: usize,
}

/// Every fenced block, in order.
///
/// A ``` inside a block is content, not an opener — which is why this is a
/// state machine over lines rather than a search. Blocks indented inside a
/// list item are found, and their indentation is stripped, so an example does
/// not have to be flush-left to be compiled.
pub fn fences(text: &str) -> Vec<Fence<'_>> {
    let mut out = Vec::new();
    let mut state = FenceState::default();
    let mut open: Option<(usize, usize, &str, usize)> = None; // line, indent, info, body_start
    for (line_no, offset, line) in lines(text) {
        let trimmed = line.trim_start();
        let indent = line.len().saturating_sub(trimmed.len());
        if state.feed(line) != Where::Delimiter {
            continue;
        }
        match open.take() {
            None => {
                let rest = trimmed.strip_prefix("```").unwrap_or("");
                open = Some((line_no, indent, rest, offset + line.len() + 1));
            }
            Some((open_line, open_indent, raw_info, body_start)) => {
                let raw = text.get(body_start..offset.max(body_start)).unwrap_or("");
                out.push(Fence {
                    lang: info_lang(raw_info),
                    info: parse_info(raw_info),
                    raw_info,
                    body: strip_indent(raw, open_indent),
                    line: open_line,
                    body_line: open_line + 1,
                    indent: open_indent,
                });
            }
        }
    }
    // An unterminated fence runs to the end of the document. Reporting it is
    // the caller's job; losing its contents would be worse.
    if let Some((line, indent, raw_info, body_start)) = open {
        // A fence opened on the last line of a document that does not end in a
        // newline has a body that starts one byte past the end of the text.
        let raw = text.get(body_start..).unwrap_or("");
        out.push(Fence {
            lang: info_lang(raw_info),
            info: parse_info(raw_info),
            raw_info,
            body: strip_indent(raw, indent),
            line,
            body_line: line + 1,
            indent,
        });
    }
    out
}

fn strip_indent(raw: &str, indent: usize) -> String {
    if indent == 0 {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        // A space is one byte, so a count of leading spaces is also the byte
        // offset just past them.
        let keep = line.bytes().take(indent).take_while(|b| *b == b' ').count();
        out.push_str(line.get(keep..).unwrap_or(line));
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Headings
// ---------------------------------------------------------------------------

/// An ATX heading's level and title, or `None` if the line is not one.
///
/// One definition because the dense and terminal renderings both ask, and two
/// renderings that disagree about what a heading is would show one document
/// two ways. Takes a line already trimmed of its indentation.
fn atx(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|b| *b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    // `#hashtag` is not a heading; ATX requires a space.
    let rest = trimmed.get(hashes..)?.strip_prefix(' ')?;
    Some((hashes, rest.trim()))
}

/// The offset of the `close` that matches the `open` at `from`, if there is
/// one. A `\` escapes whatever follows it.
fn find_balanced(b: &[u8], from: usize, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, c) in b.iter().enumerate().skip(from) {
        if escaped {
            escaped = false;
            continue;
        }
        match *c {
            b'\\' => escaped = true,
            c if c == open => depth += 1,
            c if c == close => {
                // Saturating because a caller that pointed `from` at something
                // other than an `open` would otherwise underflow; the answer it
                // gets, "the close is right here", is the same one the balanced
                // count would give.
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Summaries and density
// ---------------------------------------------------------------------------

/// How a line that isn't prose begins: a heading, a block quote, a list item, a
/// table row, or a comment.
const NOT_PROSE: &[&str] = &["#", ">", "-", "|", "<!--"];

/// The first sentence of the first paragraph, for index listings and search
/// results. Headings, fences, lists, and block quotes are skipped, so the
/// summary is prose or nothing.
pub fn summary(text: &str) -> String {
    let mut state = FenceState::default();
    for line in text.lines() {
        if state.feed(line) != Where::Outside {
            continue;
        }
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if NOT_PROSE.iter().any(|p| t.starts_with(p)) {
            continue;
        }
        return first_sentence(t);
    }
    String::new()
}

/// Splits on the first `. ` that is not inside a code span and not part of an
/// abbreviation we use (`e.g.`, `i.e.`, `SPEC 5.1.`).
fn first_sentence(line: &str) -> String {
    let b = line.as_bytes();
    let mut in_code = false;
    // `wrapping_sub` rather than a bounds test: at the start of the line the
    // index wraps to something no slice contains, and "there is no byte before
    // this one" is exactly what each of these questions wants to hear.
    for (i, c) in b.iter().enumerate() {
        match *c {
            b'`' => in_code = !in_code,
            b'.' if !in_code => {
                let next = b.get(i + 1);
                if next.is_some() && next != Some(&b' ') {
                    continue;
                }
                // A digit on either side means a version or a section number.
                let prev_digit = b.get(i.wrapping_sub(1)).is_some_and(u8::is_ascii_digit);
                let next_digit = b.get(i + 2).is_some_and(u8::is_ascii_digit);
                if prev_digit && next_digit {
                    continue;
                }
                // A single letter before the dot is an initial or `e.g`.
                if b.get(i.wrapping_sub(1))
                    .is_some_and(u8::is_ascii_alphabetic)
                    && b.get(i.wrapping_sub(2))
                        .is_some_and(|c| !c.is_ascii_alphanumeric())
                {
                    continue;
                }
                return line.get(..=i).unwrap_or(line).to_string();
            }
            _ => {}
        }
    }
    line.to_string()
}

/// Sections whose prose is background rather than reference. Dense mode keeps
/// their headings so the reader knows they exist and can ask for them, and
/// drops their bodies.
const BACKGROUND_HEADINGS: &[&str] = &[
    "why ",
    "rationale",
    "considered and cut",
    "background",
    "history",
    "non-goals",
];

fn is_background(title: &str) -> bool {
    let t = title.trim().to_lowercase();
    let t = t.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ' ');
    BACKGROUND_HEADINGS.iter().any(|h| t.starts_with(h))
}

/// The token-frugal rendering, for agents.
///
/// Keeps every heading, **every fenced block verbatim**, every table, and the
/// first sentence of each paragraph. Drops block quotes and the bodies of
/// background sections. Code is what a caller most needs and is never
/// abridged — a dense doc that dropped its examples would be worse than no
/// doc, because it would look complete.
pub fn dense(text: &str) -> String {
    let mut out = String::with_capacity(text.len() / 2);
    let mut state = FenceState::default();
    let mut skipping_at: Option<usize> = None;
    let mut paragraph = String::new();

    let flush = |out: &mut String, paragraph: &mut String| {
        if !paragraph.is_empty() {
            let _ = writeln!(out, "{}\n", first_sentence(paragraph.trim()));
            paragraph.clear();
        }
    };

    for line in text.lines() {
        let t = line.trim();

        // A fenced block is reproduced whole, delimiters and all, even inside
        // a section dense would otherwise skip.
        match state.feed(line) {
            Where::Delimiter => {
                flush(&mut out, &mut paragraph);
                out.push_str(line);
                out.push('\n');
                continue;
            }
            Where::Inside => {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            Where::Outside => {}
        }

        if let Some((hashes, title)) = atx(t) {
            flush(&mut out, &mut paragraph);
            skipping_at = match skipping_at {
                // A heading at or above the level that started the skip ends it.
                Some(level) if hashes <= level => {
                    if is_background(title) {
                        Some(hashes)
                    } else {
                        None
                    }
                }
                Some(level) => Some(level),
                None if is_background(title) => Some(hashes),
                None => None,
            };
            let _ = writeln!(out, "{line}\n");
            continue;
        }

        if skipping_at.is_some() {
            continue;
        }
        if t.is_empty() {
            flush(&mut out, &mut paragraph);
            // A table or list ends at the blank line; without it, the next
            // paragraph would read as one more row or a lazy continuation.
            if out.len().saturating_sub(out.trim_end_matches('\n').len()) == 1 {
                out.push('\n');
            }
            continue;
        }
        if t.starts_with('>') {
            continue;
        }
        // Tables and lists are already dense; pass them through whole.
        if t.starts_with('|')
            || t.starts_with("- ")
            || t.starts_with("* ")
            || t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains(". ")
        {
            flush(&mut out, &mut paragraph);
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(t);
    }
    flush(&mut out, &mut paragraph);
    collapse_blank_runs(&out, true)
}

/// Squeezes runs of empty lines to one. With `fenced`, the text is markdown
/// and a fenced block's own blank lines are kept: they are part of the code.
fn collapse_blank_runs(text: &str, fenced: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0;
    let mut state = FenceState::default();
    for line in text.lines() {
        let inside = fenced && matches!(state.feed(line), Where::Inside);
        if line.is_empty() && !inside {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    while out.ends_with("\n\n") {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// Terminal rendering
// ---------------------------------------------------------------------------

pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
const BLUE: &str = "\x1b[1;34m";
const ITALIC: &str = "\x1b[3m";
pub const RESET: &str = "\x1b[0m";

/// The escape triple every listing in `documentation/mod.rs` opens with, or
/// three empty strings when colour is off.
///
/// One function because "bold, dim, reset — unless `--color=never`" was
/// written out at five places, and an escape sequence spelled by hand at five
/// places is five chances to spell it wrong once.
pub fn emphasis(color: bool) -> (&'static str, &'static str, &'static str) {
    if color {
        (BOLD, DIM, RESET)
    } else {
        ("", "", "")
    }
}

/// Markdown as a terminal reader wants it: headings bold, code indented and
/// dim, paragraphs wrapped, tables and lists left alone.
///
/// Wrapping stops at `width` columns but never inside a fenced block — a
/// wrapped program is not a program, and somebody will copy it.
pub fn to_terminal(text: &str, width: super::Width, color: bool) -> String {
    let (bold, dim, blue, reset) = if color {
        (BOLD, DIM, BLUE, RESET)
    } else {
        ("", "", "", "")
    };
    // Already clamped: `Width` has no other constructor.
    let width = width.get();
    let mut out = String::with_capacity(text.len());
    let mut state = FenceState::default();
    let mut paragraph = String::new();
    let mut table: Vec<String> = Vec::new();

    // A list item is a paragraph that hangs under its marker: `marker` is
    // what the item's first line starts with, its indent included.
    let mut marker = String::new();
    let flush = |out: &mut String, paragraph: &mut String, marker: &mut String| {
        if !paragraph.is_empty() {
            let hang = " ".repeat(marker.chars().count());
            let mut wrapped = String::new();
            wrap_into(&mut wrapped, paragraph.trim(), width, &hang);
            out.push_str(marker);
            out.push_str(wrapped.get(hang.len()..).unwrap_or(""));
            if marker.is_empty() {
                out.push('\n');
            }
            paragraph.clear();
        }
        marker.clear();
    };

    for line in text.lines() {
        let t = line.trim_end();
        let trimmed = t.trim_start();

        // The delimiters are dropped and the body is indented instead, which
        // is how a terminal shows a block. The body is never wrapped: a
        // wrapped program is not a program, and somebody will copy it.
        match state.feed(line) {
            Where::Delimiter => {
                flush(&mut out, &mut paragraph, &mut marker);
                continue;
            }
            Where::Inside => {
                let _ = writeln!(out, "  {dim}{t}{reset}");
                continue;
            }
            Where::Outside => {}
        }
        if t.trim().is_empty() {
            flush(&mut out, &mut paragraph, &mut marker);
            out.push('\n');
            continue;
        }
        if t.starts_with("<!--") {
            continue;
        }

        if let Some((hashes, heading)) = atx(trimmed) {
            flush(&mut out, &mut paragraph, &mut marker);
            let title = inline(heading, color);
            if hashes <= 2 {
                let _ = writeln!(out, "{bold}{title}{reset}");
                let plain = inline(heading, false).chars().count();
                let _ = writeln!(out, "{blue}{}{reset}", "─".repeat(plain.min(width)));
            } else {
                let _ = writeln!(out, "{bold}{title}{reset}");
            }
            continue;
        }
        // A table is gathered whole so its columns can be aligned; a raw
        // `|---|---|` row is noise a reader has to look past.
        if trimmed.starts_with('|') {
            flush(&mut out, &mut paragraph, &mut marker);
            table.push(trimmed.to_string());
            continue;
        }
        if !table.is_empty() {
            render_table(&mut out, &table, width, color);
            table.clear();
        }
        // Lists and block quotes keep their shape; only their inline markup is
        // rendered.
        if trimmed.starts_with('>') {
            flush(&mut out, &mut paragraph, &mut marker);
            let indent = t.strip_suffix(trimmed).unwrap_or("");
            let _ = writeln!(out, "{indent}{}", inline(trimmed, color));
            continue;
        }
        if let Some(item) = list_marker(trimmed) {
            flush(&mut out, &mut paragraph, &mut marker);
            let indent = t.strip_suffix(trimmed).unwrap_or("");
            marker = format!("{indent}{}", trimmed.get(..item).unwrap_or(""));
            paragraph.push_str(trimmed.get(item..).unwrap_or(""));
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(trimmed);
    }
    flush(&mut out, &mut paragraph, &mut marker);
    if !table.is_empty() {
        render_table(&mut out, &table, width, color);
    }
    collapse_blank_runs(&out, false)
}

/// The length of the marker a list item starts with, its space included:
/// `- `, `* `, or a number and `. `.
fn list_marker(trimmed: &str) -> Option<usize> {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        return Some(2);
    }
    let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && trimmed.get(digits..).is_some_and(|r| r.starts_with(". "))).then_some(digits + 2)
}

/// A pipe table as aligned columns, with the alignment row dropped and the
/// header underlined. The last column absorbs the remaining width and wraps
/// inside it, because that is nearly always the description.
fn render_table(out: &mut String, rows: &[String], width: usize, color: bool) {
    // A table is a header and the delimiter row under it; anything else that
    // starts with `|` is a paragraph, as GitHub reads it.
    if !rows.get(1).is_some_and(|r| is_alignment_row(r)) {
        wrap_into(out, &inline(&rows.join(" "), color), width, "");
        out.push_str("\n\n");
        return;
    }
    let (bold, reset) = if color { (BOLD, RESET) } else { ("", "") };
    let cells: Vec<Vec<String>> = rows
        .iter()
        .enumerate()
        .filter(|(n, _)| *n != 1)
        .map(|(_, r)| {
            r.trim()
                .trim_matches('|')
                .split('|')
                .map(|c| inline(c.trim(), false))
                .collect()
        })
        .collect();
    let columns = cells.iter().map(|r| r.len()).max().unwrap_or(0);
    // Every column but the last is sized to its widest cell; the last takes
    // what is left.
    let mut widths = vec![0usize; columns];
    for row in &cells {
        // `widths` is as long as the widest row, so the zip covers every cell.
        for (w, c) in widths.iter_mut().zip(row) {
            *w = (*w).max(c.chars().count());
        }
    }
    // `split_last` rather than `columns - 1`: it is the same "all but the last
    // column", and it can't underflow. Every row has a cell, so there is one.
    let leading = widths.split_last().map_or(&[][..], |(_, leading)| leading);
    let fixed: usize = leading.iter().map(|w| w + 2).sum();
    let last = width.saturating_sub(fixed + 2).max(20);

    for (n, row) in cells.iter().enumerate() {
        let mut lead = String::from("  ");
        for (i, w) in leading.iter().enumerate() {
            let cell = row.get(i).map(String::as_str).unwrap_or("");
            let _ = write!(lead, "{cell:<w$}  ", w = *w);
        }
        let tail = row.get(leading.len()).map(String::as_str).unwrap_or("");
        let mut wrapped = String::new();
        wrap_into(&mut wrapped, tail, last, "");
        for (k, line) in wrapped.lines().enumerate() {
            if k == 0 {
                if n == 0 {
                    let _ = writeln!(out, "{bold}{lead}{line}{reset}");
                } else {
                    let _ = writeln!(out, "{lead}{line}");
                }
            } else {
                let _ = writeln!(out, "{:w$}{line}", "", w = lead.chars().count());
            }
        }
    }
    out.push('\n');
}

/// The `|---|:--:|` row a table puts under its header.
fn is_alignment_row(row: &str) -> bool {
    row.trim().trim_matches('|').split('|').all(|c| {
        let c = c.trim();
        !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')
    })
}

/// Inline markup: `code` dim, **bold** bold, and `[text](target)` shown as the
/// text followed by the target, since a terminal cannot be clicked.
fn inline(s: &str, color: bool) -> String {
    let (bold, dim, reset) = if color {
        (BOLD, DIM, RESET)
    } else {
        ("", "", "")
    };
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    // Every jump below lands just past an ASCII delimiter, and the fall-through
    // advances by one whole character, so `i` is always on a character
    // boundary — but each slice is taken with `get` anyway, because the cost of
    // being wrong about that is a panic in the middle of somebody's `///`
    // comment.
    while let Some(ch) = s.get(i..).and_then(|rest| rest.chars().next()) {
        // A `\` before ASCII punctuation shows the punctuation alone.
        if ch == '\\' {
            if let Some(next) = escaped(s.get(i + 1..).unwrap_or("")) {
                out.push(next);
                i += 2;
                continue;
            }
        }
        if ch == '`' {
            if let Some(end) = s.get(i + 1..).and_then(|rest| rest.find('`')) {
                let _ = write!(
                    out,
                    "{dim}{}{reset}",
                    s.get(i + 1..i + 1 + end).unwrap_or("")
                );
                i += end + 2;
                continue;
            }
        }
        if ch == '*' && b.get(i + 1) == Some(&b'*') {
            if let Some(end) = s.get(i + 2..).and_then(|rest| rest.find("**")) {
                let _ = write!(
                    out,
                    "{bold}{}{reset}",
                    s.get(i + 2..i + 2 + end).unwrap_or("")
                );
                i += end + 4;
                continue;
            }
        }
        if ch == '*' || ch == '_' {
            if let Some(end) = emphasized(s, i) {
                let (italic, reset) = if color { (ITALIC, RESET) } else { ("", "") };
                let body = inline(s.get(i + 1..end).unwrap_or(""), color);
                let _ = write!(out, "{italic}{body}{reset}");
                i = end + 1;
                continue;
            }
        }
        if ch == '[' {
            if let Some(close) = find_balanced(b, i, b'[', b']') {
                if b.get(close + 1) == Some(&b'(') {
                    if let Some(paren) = find_balanced(b, close + 1, b'(', b')') {
                        let label = unescape(s.get(i + 1..close).unwrap_or(""));
                        let destination = s.get(close + 2..paren).unwrap_or("");
                        let _ = write!(out, "{label} {dim}({destination}){reset}");
                        i = paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Where the `*` or `_` closing an emphasis opened at `open` is, as GitHub
/// reads one: the opener is followed by text, the closer follows text, and an
/// `_` inside a word, as in `snake_case`, is a letter. A closer is never half
/// of a `**`, so a strong span nests inside.
fn emphasized(s: &str, open: usize) -> Option<usize> {
    let mark = s.get(open..)?.chars().next()?;
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let before = s.get(..open)?.chars().next_back();
    let rest = s.get(open + 1..)?;
    let first = rest.chars().next()?;
    if first.is_whitespace() || first == mark || (mark == '_' && word(before)) {
        return None;
    }
    rest.char_indices().skip(1).find_map(|(k, c)| {
        let at = open + 1 + k;
        let prior = s.get(..at)?.chars().next_back()?;
        let after = s.get(at + 1..)?.chars().next();
        (c == mark
            && !prior.is_whitespace()
            && prior != '\\'
            && prior != mark
            && after != Some(mark)
            && !(mark == '_' && word(after)))
        .then_some(at)
    })
}

/// The punctuation character a `\` escapes, given the text after the `\`.
fn escaped(rest: &str) -> Option<char> {
    rest.chars().next().filter(char::is_ascii_punctuation)
}

/// `s` with each `\` before ASCII punctuation dropped.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            if let Some(next) = escaped(s.get(i + 1..).unwrap_or("")) {
                chars.next();
                out.push(next);
                continue;
            }
        }
        out.push(c);
    }
    out
}

fn wrap_into(out: &mut String, text: &str, width: usize, indent: &str) {
    let rendered = inline(text, false);
    let mut col = indent.len();
    out.push_str(indent);
    for word in rendered.split_whitespace() {
        let w = word.chars().count();
        if col > indent.len() && col + 1 + w > width {
            out.push('\n');
            out.push_str(indent);
            col = indent.len();
        } else if col > indent.len() {
            out.push(' ');
            col += 1;
        }
        out.push_str(word);
        col += w;
    }
    out.push('\n');
}

// ---------------------------------------------------------------------------
// Shared line walk
// ---------------------------------------------------------------------------

/// `(1-based line number, byte offset of the line, the line without its
/// newline)` for every line, including a trailing empty one only if the text
/// does not end in a newline.
fn lines(text: &str) -> impl Iterator<Item = (usize, usize, &str)> {
    let mut offset = 0;
    text.lines().enumerate().map(move |(i, line)| {
        let at = offset;
        offset += line.len() + 1;
        (i + 1, at, line)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = include_str!("../docs/SPEC.md");

    #[test]
    fn fences_are_found_and_dedented() {
        let text = "intro\n\n```buri run wrap=body\nlet a = 1;\n```\n\nafter\n";
        let f = fences(text);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].lang, "buri");
        let info = f[0].info.as_ref().unwrap();
        assert_eq!(info.mode.as_deref(), Some("run"));
        assert_eq!(info.get("wrap"), Some("body"));
        assert_eq!(f[0].body, "let a = 1;\n");
        assert_eq!(f[0].line, 3);
        assert_eq!(f[0].body_line, 4);
    }

    #[test]
    fn a_fence_indented_in_a_list_is_found() {
        let text = "- a step:\n\n  ```buri\n  let a = 1;\n  ```\n";
        let f = fences(text);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].indent, 2);
        assert_eq!(f[0].body, "let a = 1;\n");
    }

    #[test]
    fn backticks_inside_a_fence_are_content() {
        let text = "```text\n```buri\n```\n";
        let f = fences(text);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].lang, "text");
        assert_eq!(f[0].body, "```buri\n");
    }

    /// A document is text somebody else wrote. These are the shapes that used
    /// to index past the end of one, or into the middle of a character.
    #[test]
    fn a_malformed_document_is_read_rather_than_indexed_past() {
        // A fence opened on the last line, with no newline after it: the body
        // begins one byte past the end of the document.
        assert_eq!(fences("```buri").len(), 1);
        assert_eq!(fences("```buri")[0].body, "");

        // Multi-byte characters wherever a byte walk might stop between them.
        for text in [
            "# 🎈\n\n[é](ü.md#ñ)\n\n| á | é |\n|---|---|\n| ü | ñ |\n",
            "`é",
            "**é",
            "[é",
        ] {
            let _ = fences(text);
            let _ = summary(text);
            let _ = dense(text);
            let _ = to_terminal(text, super::super::Width::default(), true);
        }
    }

    #[test]
    fn info_strings_parse() {
        let i = parse_info("textproto fail code=textproto-syntax file=\"lib/a b/server.txtpb\"")
            .unwrap();
        assert_eq!(i.mode.as_deref(), Some("fail"));
        assert_eq!(i.get("file"), Some("lib/a b/server.txtpb"));

        let i = parse_info("buri check ctx=alloc,stdout").unwrap();
        assert_eq!(i.list("ctx"), vec!["alloc", "stdout"]);

        assert!(
            parse_info("buri run check").is_err(),
            "two modes is an error"
        );
        assert!(parse_info("buri file=\"unclosed").is_err());
    }

    #[test]
    fn the_spec_is_scannable() {
        // A guard on the scanner, not on the document: if these collapse to
        // zero the scanner broke, and every downstream test would pass
        // vacuously.
        let f = fences(SPEC);
        assert!(f.len() > 50, "found only {} fences in SPEC.md", f.len());
        assert!(f.iter().any(|f| f.lang == "buri"));
    }

    #[test]
    fn summaries_are_one_sentence() {
        let text = "# T\n\nEffects travel as a `ctx` parameter. The rest follows.\n";
        assert_eq!(summary(text), "Effects travel as a `ctx` parameter.");
    }

    #[test]
    fn dense_keeps_every_example() {
        let text = "# T\n\nA long paragraph. With a second sentence that dense drops.\n\n\
                    ```buri\nlet a = 1;\n```\n\n## Why this is so\n\nBackground prose.\n";
        let d = dense(text);
        assert!(d.contains("let a = 1;"), "dense dropped a fence:\n{d}");
        assert!(!d.contains("second sentence"));
        assert!(
            d.contains("## Why this is so"),
            "dense should keep the heading"
        );
        assert!(
            !d.contains("Background prose"),
            "dense should drop a background body"
        );
    }

    #[test]
    fn dense_is_shorter_than_the_original() {
        // A quarter is the floor, not the target — the observed saving on
        // SPEC.md is over 40%. The floor is set well below it so the test
        // fails when dense stops working, not when a document gains prose.
        let d = dense(SPEC);
        assert!(
            d.len() * 4 < SPEC.len() * 3,
            "dense SPEC is {} of {}",
            d.len(),
            SPEC.len()
        );
        // Every fence body survives verbatim.
        for f in fences(SPEC) {
            if f.body.trim().is_empty() {
                continue;
            }
            assert!(
                d.contains(f.body.trim()),
                "dense dropped the fence at SPEC.md:{}",
                f.line
            );
        }
    }
}
