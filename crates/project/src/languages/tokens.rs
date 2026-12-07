//! The tokens the `proto` and `textproto` formatters read: words, numbers,
//! strings, symbols and comments, each with the line breaks before it.

#![allow(
    clippy::arithmetic_side_effects,
    reason = "every operand is an index into, or a count of, the characters of a file already in \
              memory, so a sum is bounded by that length; `i - 1` follows a step past the first \
              character"
)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    Number,
    Str,
    Symbol,
    LineComment,
    BlockComment,
}

#[derive(Clone, Debug)]
pub(super) struct Token {
    pub(super) kind: Kind,
    pub(super) text: String,
    /// Line breaks between the previous token and this one.
    pub(super) newlines: usize,
}

impl Token {
    pub(super) fn is(&self, symbol: &str) -> bool {
        self.kind == Kind::Symbol && self.text == symbol
    }

    pub(super) fn is_comment(&self) -> bool {
        matches!(self.kind, Kind::LineComment | Kind::BlockComment)
    }
}

/// The two dialects: `.proto` comments are `//` and `/* */` and its words may
/// hold or start with a `.`; textproto comments are `#` and its words do not.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Syntax {
    Proto,
    Textproto,
}

/// Splits `text` into tokens, comments included. `None` for a string or a
/// block comment that does not close.
pub(super) fn lex(text: &str, syntax: Syntax) -> Option<Vec<Token>> {
    let proto = syntax == Syntax::Proto;
    let cs: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut newlines = 0;
    let at = |k: usize| cs.get(k).copied().unwrap_or('\0');
    let word_start = |c: char| c.is_ascii_alphabetic() || c == '_';
    let word_part = |c: char| c.is_ascii_alphanumeric() || c == '_' || (proto && c == '.');
    while i < cs.len() {
        let c = at(i);
        let start = i;
        let kind = if c == '\n' {
            newlines += 1;
            i += 1;
            continue;
        } else if c.is_whitespace() || c == '\u{feff}' {
            i += 1;
            continue;
        } else if if proto {
            c == '/' && at(i + 1) == '/'
        } else {
            c == '#'
        } {
            while i < cs.len() && at(i) != '\n' {
                i += 1;
            }
            Kind::LineComment
        } else if proto && c == '/' && at(i + 1) == '*' {
            i += 2;
            while !(at(i) == '*' && at(i + 1) == '/') {
                if i >= cs.len() {
                    return None;
                }
                i += 1;
            }
            i += 2;
            Kind::BlockComment
        } else if word_start(c) || (proto && c == '.' && word_start(at(i + 1))) {
            i += 1;
            while word_part(at(i)) {
                i += 1;
            }
            Kind::Word
        } else if c.is_ascii_digit() || (c == '.' && at(i + 1).is_ascii_digit()) {
            let hex = c == '0' && matches!(at(i + 1), 'x' | 'X');
            i += 1;
            loop {
                let d = at(i);
                let exponent = matches!(d, '+' | '-') && !hex && matches!(at(i - 1), 'e' | 'E');
                if !(d.is_ascii_alphanumeric() || d == '_' || d == '.' || exponent) {
                    break;
                }
                i += 1;
            }
            Kind::Number
        } else if c == '"' || c == '\'' {
            i += 1;
            loop {
                if i >= cs.len() || at(i) == '\n' {
                    return None;
                }
                match at(i) {
                    '\\' => i += 2,
                    d if d == c => break,
                    _ => i += 1,
                }
            }
            i += 1;
            Kind::Str
        } else {
            i += 1;
            Kind::Symbol
        };
        let mut text: String = cs.get(start..i.min(cs.len()))?.iter().collect();
        if kind == Kind::LineComment {
            text.truncate(text.trim_end().len());
        }
        out.push(Token {
            kind,
            text,
            newlines,
        });
        newlines = 0;
    }
    Some(out)
}
