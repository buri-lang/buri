//! What a file is made of, token by token and comment by comment: what the
//! suites compare to say formatting lost or invented nothing.

use buri::diagnostics::FileId;
use buri::parsing::lexer::{lex, TokenKind};

/// One element of a file, as far as the formatter is concerned.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Shape {
    Token(String),
    /// `//` and `/* */`, with each line trimmed: re-indenting a block comment
    /// is a layout change, not a loss.
    Comment(String),
    /// `///`, where a declaration, field or variant takes it. One nothing
    /// takes documents nothing, and is counted as the `//` comment it prints as.
    Doc(String),
    /// `//!`
    ModuleDoc(String),
}

/// The tokens and the comments of a file, in source order.
pub fn token_shape(text: &str) -> Vec<Shape> {
    shapes(text, true)
}

/// The comments alone, in source order: the half of the shape formatting must
/// keep exactly.
pub fn comment_shape(text: &str) -> Vec<Shape> {
    shapes(text, false)
}

fn shapes(text: &str, tokens: bool) -> Vec<Shape> {
    let lexed = lex(text, FileId(0));
    let slice = |start: u32, end: u32| text.get(start as usize..end as usize).unwrap_or("");
    let mut out: Vec<Shape> = Vec::new();
    for (at, _) in &lexed.module_docs {
        out.push(Shape::ModuleDoc(slice(at.start, at.end).trim().to_string()));
    }
    let stranded: Vec<usize> = buri::parsing::parser::parse(text, FileId(0))
        .module
        .stranded_docs
        .iter()
        .map(|s| s.start as usize)
        .collect();
    let mut trivia = lexed.trivia.iter().peekable();
    for i in 0..lexed.tokens.len() {
        if let Some((_, tv)) = trivia.next_if(|(at, _)| *at as usize == i) {
            for c in &tv.comments {
                let lines: Vec<&str> = c.text(text).lines().map(str::trim).collect();
                out.push(Shape::Comment(lines.join("\n")));
            }
            let (from, len) = (tv.docs.start as usize, tv.docs.len as usize);
            for at in lexed.docs.get(from..from + len).unwrap_or(&[]) {
                let line = slice(at.start, at.end);
                let marker = text.get(..at.start as usize).and_then(|b| b.rfind("///"));
                out.push(match marker.is_some_and(|m| stranded.contains(&m)) {
                    true => Shape::Comment(format!("// {line}").trim_end().to_string()),
                    false => Shape::Doc(line.trim().to_string()),
                });
            }
        }
        if tokens && lexed.tokens.kind(i) != TokenKind::Eof {
            out.push(Shape::Token(lexed.tokens.describe(i)));
        }
    }
    out
}

/// A described number token without the zeros before its first digit, and
/// any other token as it is: "`007`" is "`7`", "`00.5`" is "`0.5`".
pub fn unpadded(token: &str) -> String {
    let Some(raw) = token.strip_prefix('`').and_then(|t| t.strip_suffix('`')) else {
        return token.to_string();
    };
    let prefixed = raw.len() > 1 && raw.starts_with('0') && raw.as_bytes()[1].is_ascii_alphabetic();
    if !raw.starts_with(|c: char| c.is_ascii_digit()) || prefixed {
        return token.to_string();
    }
    let whole = raw
        .find(|c: char| !(c.is_ascii_digit() || c == '_'))
        .unwrap_or(raw.len());
    let digits = raw[..whole].trim_start_matches(['0', '_']);
    let digits = if digits.is_empty() { "0" } else { digits };
    format!("`{digits}{}`", &raw[whole..])
}
