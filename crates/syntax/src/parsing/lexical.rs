//! What the linter's token rules read of a file, taken from the parse's own
//! tokens before they are dropped.
//!
//! Five lint rules read tokens rather than the tree. Lexing every file a
//! second time for them was a tenth of what linting cost, and keeping every
//! token for them would hold about twelve bytes a token for the whole build.
//! This keeps only what those rules ask: about a third of the tokens, at eight
//! bytes each, and a handful of rarer things.

use crate::parsing::flat::Location;
use crate::parsing::lexer::{Lexed, TokenKind, Tokens};

/// See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct Lexical {
    /// Every identifier token, in order.
    pub idents: Vec<Location>,
    /// Where each `ctx` keyword starts, in order.
    pub ctx: Vec<u32>,
    /// Every ordinary comment, in order.
    pub comments: Vec<Location>,
    /// The text of every `///` and `//!` line, by start.
    pub docs: Vec<Location>,
    /// The first token of each table of the sixteen hexadecimal digits: a
    /// string holding them in order, or a run of character literals spelling
    /// them, in order.
    pub hex_tables: Vec<Location>,
    /// The places a name can spell a conversion between units of time, in
    /// order.
    pub times: Vec<Time>,
}

/// One place `time-unit-conversion` asks a name about.
#[derive(Clone, Copy, Debug)]
pub enum Time {
    /// The identifier right after a `let`.
    Named(Location),
    /// An identifier multiplied by a thousand (`steps` 1) or a million
    /// (`steps` 2), either way round, each alone or in parentheses. `span`
    /// runs from the first operand to the second, parentheses and all.
    Product {
        count: Location,
        steps: u8,
        span: Location,
    },
}

/// The sixteen hexadecimal digits, in the order a table of them is written.
const HEX_DIGITS: [char; 16] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'a', 'b', 'c', 'd', 'e', 'f',
];

/// [`HEX_DIGITS`] as one string.
const HEX_TABLE: &str = "0123456789abcdef";

impl Lexical {
    /// Read off `lexed` while its literals are still its own.
    pub fn of(lexed: &Lexed<'_>) -> Lexical {
        let tokens = &lexed.tokens;
        let count = tokens.len();
        let mut found = Lexical {
            idents: Vec::with_capacity(count / 3),
            ..Lexical::default()
        };
        let mut at = 0usize;
        while at < count {
            match tokens.kind(at) {
                TokenKind::Ident => found.idents.push(tokens.loc(at)),
                TokenKind::KeywordCtx => found.ctx.push(tokens.loc(at).start),
                TokenKind::KeywordLet if tokens.kind(at.saturating_add(1)) == TokenKind::Ident => {
                    found
                        .times
                        .push(Time::Named(tokens.loc(at.saturating_add(1))));
                }
                TokenKind::Star => found.times.extend(product(tokens, at)),
                TokenKind::Str => {
                    let spelled = tokens.str_at(at);
                    // Too short to hold the table, and not copied to find out.
                    if spelled.len() >= HEX_TABLE.len()
                        && spelled.to_ascii_lowercase().contains(HEX_TABLE)
                    {
                        found.hex_tables.push(tokens.loc(at));
                    }
                }
                TokenKind::Char => {
                    if let Some(end) = hex_digit_run(tokens, at) {
                        found.hex_tables.push(tokens.loc(at));
                        // The run's own identifiers and keywords: none, as
                        // it is literals and commas.
                        at = end;
                        continue;
                    }
                }
                _ => {}
            }
            at = at.saturating_add(1);
        }
        found.idents.shrink_to_fit();
        found.comments = (lexed.trivia.iter())
            .flat_map(|(_, trivia)| trivia.comments.iter().map(|c| c.at))
            .collect();
        found.docs = (lexed.docs.iter().copied())
            .chain(lexed.module_docs.iter().map(|(at, _)| *at))
            .collect();
        found.docs.sort_unstable_by_key(|at| at.start);
        found
    }
}

/// `count * factor` or `factor * count` around the `*` at `star`, with
/// `count` an identifier and `factor` a thousand or a million, either one
/// alone or in any number of parentheses of its own.
fn product(tokens: &Tokens<'_>, star: usize) -> Option<Time> {
    let (first, before) = operand_before(tokens, star)?;
    let (after, last) = operand_after(tokens, star)?;
    let steps = |factor: usize| match tokens.int(factor) {
        1_000 => Some(1),
        1_000_000 => Some(2),
        _ => None,
    };
    let (count, steps) = match (tokens.kind(before), tokens.kind(after)) {
        (TokenKind::Ident, TokenKind::Int) => (before, steps(after)?),
        (TokenKind::Int, TokenKind::Ident) => (after, steps(before)?),
        _ => return None,
    };
    Some(Time::Product {
        count: tokens.loc(count),
        steps,
        span: Location {
            start: tokens.loc(first).start,
            end: tokens.loc(last).end,
        },
    })
}

/// The operand that ends just before `star`: the index of its first token and
/// of the one identifier or integer inside it. `(x)` and `((x))` are `x`, and
/// `f(x)` is a call, not `x`.
fn operand_before(tokens: &Tokens<'_>, star: usize) -> Option<(usize, usize)> {
    let mut at = star.checked_sub(1)?;
    let mut depth = 0usize;
    while tokens.kind(at) == TokenKind::RParen {
        depth = depth.saturating_add(1);
        at = at.checked_sub(1)?;
    }
    let inner = at;
    let mut first = inner;
    for _ in 0..depth {
        first = first.checked_sub(1)?;
        if tokens.kind(first) != TokenKind::LParen {
            return None;
        }
    }
    let called = depth > 0
        && first.checked_sub(1).is_some_and(|callee| {
            matches!(
                tokens.kind(callee),
                TokenKind::Ident
                    | TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::Gt
                    | TokenKind::Question
                    | TokenKind::KeywordSelfValue
                    | TokenKind::KeywordSelfType
                    | TokenKind::KeywordFn
            )
        });
    (!called).then_some((first, inner))
}

/// The operand that starts just after `star`: the index of the one identifier
/// or integer inside it and of its last token. `(x)` and `((x))` are `x`, and
/// `(x).y` is not.
fn operand_after(tokens: &Tokens<'_>, star: usize) -> Option<(usize, usize)> {
    let mut at = star.saturating_add(1);
    let mut depth = 0usize;
    while tokens.kind(at) == TokenKind::LParen {
        depth = depth.saturating_add(1);
        at = at.saturating_add(1);
    }
    let inner = at;
    let mut last = inner;
    for _ in 0..depth {
        last = last.saturating_add(1);
        if tokens.kind(last) != TokenKind::RParen {
            return None;
        }
    }
    let followed = depth > 0
        && matches!(
            tokens.kind(last.saturating_add(1)),
            TokenKind::LParen | TokenKind::LBracket | TokenKind::Dot | TokenKind::Question
        );
    (!followed).then_some((inner, last))
}

/// The index just past a run of the sixteen digits as character literals, or
/// `None` where the run beginning here is not one.
fn hex_digit_run(tokens: &Tokens<'_>, from: usize) -> Option<usize> {
    let mut at = from;
    for want in HEX_DIGITS {
        // Past the end is `Eof`, which is not a `Char`.
        if tokens.kind(at) != TokenKind::Char {
            return None;
        }
        if tokens.ch(at).to_ascii_lowercase() != want {
            return None;
        }
        at = at.saturating_add(1);
        // A list separator, and nothing else: `['0', '1']` and `['0' '1']` are
        // not the same run of tokens, and only one of them is a table.
        if tokens.kind(at) == TokenKind::Comma {
            at = at.saturating_add(1);
        }
    }
    Some(at)
}
