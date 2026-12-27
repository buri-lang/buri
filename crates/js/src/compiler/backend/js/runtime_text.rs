//! The runtime's text work: splitting it into declarations, stripping it, and
//! listing the names it declares.
//!
//! `runtime.js` is a constant, so `build.rs` includes this file and does the
//! work once per build of `buri` rather than once per process. `buri` itself
//! never runs it: only tests compile it in beside `build.rs`.

#![allow(
    dead_code,
    reason = "`build.rs`, the crate's tests and the golden tests each call a different part"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "byte positions within the source being walked, every read of \
              which goes through a bounds check"
)]

use std::ops::Range;

#[path = "ident.rs"]
#[allow(
    dead_code,
    clippy::duplicate_mod,
    reason = "this file reads only `ident_byte`; the crate's tests load it beside the crate's own"
)]
mod ident;
use ident::is_js_ident_byte;

/// Splits the runtime into one byte range per top-level declaration, so dead
/// code elimination can drop the ones a program does not reach. Brace depth is
/// tracked with the same tokenizer `strip` uses, so a brace inside a string or
/// a comment does not end a declaration.
pub fn declaration_ranges(src: &str) -> Vec<(String, Range<usize>)> {
    let b = src.as_bytes();
    let mut out: Vec<(String, Range<usize>)> = Vec::new();
    let mut i = 0usize;
    let mut start = 0usize;
    let mut depth = 0i32;
    // The name, and whether it is a `function` — which ends at its closing
    // brace, where a `const` or `let` ends at its semicolon.
    let mut current: Option<(String, bool)> = None;

    loop {
        // Inside a declaration, or between braces, no keyword starts one: only
        // these bytes change what is being read, so the scan jumps to the next.
        if depth != 0 || current.is_some() {
            let rest = b.get(i..).unwrap_or_default();
            i += rest
                .iter()
                .position(|c| matches!(c, b'/' | b'"' | b'\'' | b'`' | b'{' | b'}' | b';'))
                .unwrap_or(rest.len());
        }
        let Some(&c) = b.get(i) else {
            break;
        };
        // Skip over anything whose contents must not be scanned for braces.
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while b.get(i).is_some_and(|c| *c != b'\n') {
                    i += 1;
                }
                continue;
            }
            b'"' | b'\'' | b'`' => {
                i = string_end(b, i, c);
                continue;
            }
            b'{' => depth += 1,
            b'}' | b';' => {
                if c == b'}' {
                    depth -= 1;
                }
                // A `function` ends at the brace that closes it, and a `const`
                // or `let` at its semicolon.
                let ends = |d: &mut (String, bool)| depth == 0 && d.1 == (c == b'}');
                if let Some((name, _)) = current.take_if(ends) {
                    i += 1;
                    out.push((name, start..i));
                    start = i;
                    continue;
                }
            }
            _ => {}
        }

        if depth == 0 && current.is_none() {
            // `async function $x` is scanned **before** `function $x`, so that
            // the declaration this cuts out begins at the `async` rather than
            // after it. A runtime function that awaits is one the emitter hands
            // out verbatim, and a body printed without its own `async` keyword
            // is a syntax error in the artifact rather than a wrong answer —
            // which is how this was found. The order of the list is therefore
            // load-bearing: the second pattern is a prefix of the first's tail.
            for (kw, is_fn) in [
                (b"async function $".as_slice(), true),
                (b"function $".as_slice(), true),
                (b"const $".as_slice(), false),
                (b"let $".as_slice(), false),
            ] {
                if b.get(i..).is_some_and(|rest| rest.starts_with(kw)) {
                    // The keyword ends with the `$` that begins the name.
                    let name: String = b
                        .iter()
                        .skip(i + kw.len() - 1)
                        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'$')
                        .map(|c| char::from(*c))
                        .collect();
                    current = Some((name, is_fn));
                    start = i;
                    break;
                }
            }
        }
        i += 1;
    }
    out
}

/// Removes comments and unnecessary whitespace from JavaScript source, with a
/// Removes comments and unnecessary whitespace from JavaScript source, with a
/// tokenizer that understands strings, template literals, regex literals,
/// `//` comments, and `/* */` comments.
pub fn strip(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        match c {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while b.get(i).is_some_and(|c| *c != b'\n') {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while let Some(&ch) = b.get(i) {
                    if ch == b'*' && b.get(i + 1) == Some(&b'/') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                let prev = out.as_bytes().last().copied().unwrap_or(0);
                let next = b.get(i).copied().unwrap_or(0);
                if needs_space_between(prev, next) {
                    out.push(' ');
                }
            }
            b'/' if can_start_regex(&out) => {
                let end = regex_end(b, i);
                out.push_str(src.get(i..end).unwrap_or_default());
                i = end;
            }
            b'"' | b'\'' => {
                // Copied whole: nothing inside a string is whitespace to strip.
                let end = string_end(b, i, c);
                out.push_str(src.get(i..end).unwrap_or_default());
                i = end;
            }
            b'`' => {
                let end = template_end(b, i);
                out.push_str(src.get(i..end).unwrap_or_default());
                i = end;
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                // Keep one space only where removing it would join two tokens.
                let prev = out.as_bytes().last().copied().unwrap_or(0);
                let mut j = i;
                while b
                    .get(j)
                    .is_some_and(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    j += 1;
                }
                let next = b.get(j).copied().unwrap_or(0);
                if needs_space_between(prev, next) {
                    out.push(' ');
                }
                i = j;
            }
            _ => i += copy_char(src, i, &mut out),
        }
    }
    out
}

fn needs_space_between(prev: u8, next: u8) -> bool {
    (is_js_ident_byte(prev) && is_js_ident_byte(next))
        || (prev == b'+' && next == b'+')
        || (prev == b'-' && next == b'-')
        || (prev == b'/' && next == b'/')
}

/// Whether a `/` following `out` begins a regex literal rather than division.
fn can_start_regex(out: &str) -> bool {
    let trimmed = out.trim_end_matches([' ', '\t', '\r', '\n']);
    let Some(&last) = trimmed.as_bytes().last() else {
        return true;
    };
    if matches!(
        last,
        b'(' | b','
            | b'='
            | b':'
            | b'['
            | b'!'
            | b'&'
            | b'|'
            | b'?'
            | b'{'
            | b'}'
            | b';'
            | b'^'
            | b'~'
            | b'+'
            | b'-'
            | b'*'
            | b'%'
            | b'<'
            | b'>'
    ) {
        return true;
    }
    if is_js_ident_byte(last) {
        let bytes = trimmed.as_bytes();
        let mut start = bytes.len();
        while start > 0 && bytes.get(start - 1).is_some_and(|&ch| is_js_ident_byte(ch)) {
            start -= 1;
        }
        let word = trimmed.get(start..).unwrap_or_default();
        return matches!(
            word,
            "return"
                | "throw"
                | "case"
                | "in"
                | "of"
                | "typeof"
                | "void"
                | "delete"
                | "await"
                | "yield"
                | "else"
                | "do"
                | "new"
        );
    }
    false
}

/// Byte offset just past a `/regex/flags` literal starting at `start`.
fn regex_end(b: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut in_class = false;
    let mut escaped = false;
    while let Some(&c) = b.get(i) {
        i += 1;
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            b'\\' => escaped = true,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => {
                while b.get(i).is_some_and(|ch| ch.is_ascii_alphabetic()) {
                    i += 1;
                }
                return i;
            }
            b'\n' => return i,
            _ => {}
        }
    }
    b.len()
}

/// Byte offset just past a template literal `` `...` `` starting at `start`,
/// tracking `${ ... }` interpolation nesting.
fn template_end(b: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    let mut escaped = false;
    while let Some(&c) = b.get(i) {
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        match c {
            b'\\' => {
                escaped = true;
                i += 1;
            }
            b'`' => return i + 1,
            b'$' if b.get(i + 1) == Some(&b'{') => {
                i += 2;
                let mut depth = 1usize;
                while let Some(&ch) = b.get(i) {
                    match ch {
                        b'"' | b'\'' => i = string_end(b, i, ch),
                        b'`' => i = template_end(b, i),
                        b'/' if b.get(i + 1) == Some(&b'/') => {
                            while b.get(i).is_some_and(|x| *x != b'\n') {
                                i += 1;
                            }
                        }
                        b'/' if b.get(i + 1) == Some(&b'*') => {
                            i += 2;
                            while let Some(&x) = b.get(i) {
                                if x == b'*' && b.get(i + 1) == Some(&b'/') {
                                    i += 2;
                                    break;
                                }
                                i += 1;
                            }
                        }
                        b'{' => {
                            depth += 1;
                            i += 1;
                        }
                        b'}' => {
                            depth -= 1;
                            i += 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => i += 1,
                    }
                }
            }
            _ => i += 1,
        }
    }
    b.len()
}

/// Where the string literal opening with `quote` at `start` ends: just past its
/// closing quote, or at the end of the source when nothing closes it. A
/// backslash escapes the byte after it, which is all a quote needs.
pub fn string_end(b: &[u8], start: usize, quote: u8) -> usize {
    let mut escaped = false;
    b.iter()
        .skip(start + 1)
        .position(|&c| {
            let closes = !escaped && c == quote;
            escaped = !escaped && c == b'\\';
            closes
        })
        .map_or(b.len(), |k| start + 2 + k)
}

/// Copies the character at `i` to `out` and answers its width in bytes.
///
/// The tokenizer above decides everything from ASCII bytes, so outside a
/// string, which is copied as a slice, this is the only place a multi-byte
/// character is reached — and it is reached whole, rather than a byte at a
/// time, which is what keeps a `·` a `·`.
fn copy_char(src: &str, i: usize, out: &mut String) -> usize {
    match src.get(i..).and_then(|rest| rest.chars().next()) {
        Some(c) => {
            out.push(c);
            c.len_utf8()
        }
        // `i` is past the end, or inside a character whose start the caller
        // has already stepped over.
        None => 1,
    }
}

/// Every `$` name the runtime declares with `function`, `const` or `let`,
/// nested ones included, sorted and without repeats.
pub fn declared_names(src: &str) -> Vec<String> {
    let mut names: Vec<String> = src
        .match_indices('$')
        .filter_map(|(at, _)| {
            let (before, from) = src.split_at(at);
            ["function ", "const ", "let "]
                .iter()
                .any(|kw| before.ends_with(kw))
                .then_some(from)
        })
        .map(|from| {
            let name = from
                .bytes()
                .skip(1)
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'$')
                .count();
            String::from(from.split_at(1 + name).0)
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// The runtime's top-level declarations, each with its source.
/// See [`declaration_ranges`].
pub fn split_declarations(src: &str) -> Vec<(String, String)> {
    declaration_ranges(src)
        .into_iter()
        .map(|(name, at)| (name, src.get(at).unwrap_or_default().to_string()))
        .collect()
}
