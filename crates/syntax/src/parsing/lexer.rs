//! The lexer.
//!
//! Follows the LEXICAL GRAMMAR section of `grammar.ebnf`. Two things about it
//! are worth knowing:
//!
//! * There is no `<<`, `>>`, or `?.` token. Their absence is what keeps
//!   `Wrapper<Wrapper<Int>>` from mis-lexing and `x?.field` from needing a
//!   token splitter.
//! * Template interpolation is the only mode-dependent part. The lexer keeps
//!   one stack of what is currently open — a brace or an interpolation hole —
//!   so a `}` closing a block inside a hole is told apart from the `}` that
//!   resumes template text by which of the two is on top.

use std::cell::Cell;

use crate::diagnostics::{Diagnostic, FileId, Span};
use crate::parsing::flat::{Docs, Location};

/// The keyword and punctuator tables, written once and expanded in both
/// directions.
///
/// A token's kind has to become a `Keyword` or a `Punctuation` again — the
/// formatter's tables and every "expected `,`" message are written against
/// those — so the mapping is needed forwards and backwards. Written as two
/// hand-kept matches they could disagree, and a disagreement is a keyword that
/// lexes as another keyword: not a compile error, not obviously a bug in a
/// diff. One list generating both makes that unrepresentable, and the forward
/// arm is exhaustive over the source enum, so a new keyword or punctuator is a
/// build error here rather than a token nothing produces.
macro_rules! token_tables {
    (
        keyword: $($k:ident $ktext:literal $kt:ident),* $(,)?;
        long_keyword: $($lk:ident $lktext:literal $lkt:ident),* $(,)?;
        punctuation: $($p:ident $ptext:literal),* $(,)?;
        reserved: $($r:literal),* $(,)?
    ) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Keyword { $($k,)* $($lk),* }

        impl Keyword {
            /// Every keyword, so a test can hold the hand-written grammar and
            /// the lexer to the same list.
            pub const ALL: &'static [Keyword] = &[$(Keyword::$k,)* $(Keyword::$lk),*];

            pub fn text(self) -> &'static str {
                match self { $(Keyword::$k => $ktext,)* $(Keyword::$lk => $lktext),* }
            }
        }

        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Punctuation { $($p),* }

        impl Punctuation {
            pub fn text(self) -> &'static str {
                match self { $(Punctuation::$p => $ptext),* }
            }
        }

        /// What a token is, with the keyword and the punctuator folded into the byte.
        ///
        /// The parser asks "is this a `,`" several times per token, and against a
        /// tagged union each question was a load of the discriminant followed by a
        /// load of the payload beside it. Here it is one byte against a constant, and
        /// the kind column is a dense `u8` stream the parser walks in order — which is
        /// the whole reason the token buffer is columns rather than records.
        ///
        /// `Keyword` and `Punctuation` survive as public enums, and
        /// [`TokenKind::as_keyword`] and [`TokenKind::as_punctuation`] hand one back,
        /// so the formatter's tables and every diagnostic that spells a token are
        /// untouched.
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u8)]
        pub enum TokenKind {
            Ident,
            Int,
            Float,
            Str,
            Char,
            TemplateHead,
            TemplateSpan,
            TemplateTail,
            Eof,
            $($kt,)*
            $($lkt,)*
            $($p,)*
        }

        impl TokenKind {
            /// The kind a keyword lexes to.
            pub fn of_keyword(k: Keyword) -> TokenKind {
                match k { $(Keyword::$k => TokenKind::$kt,)* $(Keyword::$lk => TokenKind::$lkt),* }
            }

            /// The kind a punctuator lexes to.
            pub fn of_punctuation(p: Punctuation) -> TokenKind {
                match p { $(Punctuation::$p => TokenKind::$p),* }
            }

            /// The keyword this kind is, if it is one.
            pub fn as_keyword(self) -> Option<Keyword> {
                Some(match self { $(TokenKind::$kt => Keyword::$k,)* $(TokenKind::$lkt => Keyword::$lk,)* _ => return None })
            }

            /// The punctuator this kind is, if it is one.
            pub fn as_punctuation(self) -> Option<Punctuation> {
                Some(match self { $(TokenKind::$p => Punctuation::$p,)* _ => return None })
            }
        }

        /// The words [`Word::of`] knows, written once.
        ///
        /// Words longer than eight bytes (`invariant`, `terminates`,
        /// `unreachable`) do not fit in a `u64` key and are matched by name in
        /// [`Word::of`].
        const WORDS: &[(&[u8], Word)] = &[
            (b"_", Word::Kind(TokenKind::Underscore)),
            $(($ktext.as_bytes(), Word::Kind(TokenKind::$kt)),)*
            $(($r.as_bytes(), Word::Reserved),)*
        ];
    };
}

token_tables! {
    keyword:
    As "as" KeywordAs,
    Const "const" KeywordConst,
    Context "context" KeywordContext,
    Ctx "ctx" KeywordCtx,
    Derive "derive" KeywordDerive,
    Effect "effect" KeywordEffect,
    Else "else" KeywordElse,
    Ensures "ensures" KeywordEnsures,
    Enum "enum" KeywordEnum,
    Export "export" KeywordExport,
    False "false" KeywordFalse,
    Fn "fn" KeywordFn,
    For "for" KeywordFor,
    Forall "forall" KeywordForall,
    From "from" KeywordFrom,
    If "if" KeywordIf,
    Impl "impl" KeywordImpl,
    Import "import" KeywordImport,
    Lemma "lemma" KeywordLemma,
    Let "let" KeywordLet,
    Match "match" KeywordMatch,
    Recurses "recurses" KeywordRecurses,
    Requires "requires" KeywordRequires,
    Return "return" KeywordReturn,
    SelfValue "self" KeywordSelfValue,
    SelfType "Self" KeywordSelfType,
    Struct "struct" KeywordStruct,
    Test "test" KeywordTest,
    Trait "trait" KeywordTrait,
    True "true" KeywordTrue,
    Type "type" KeywordType;
    long_keyword:
    Invariant "invariant" KeywordInvariant,
    Refinement "refinement" KeywordRefinement,
    Terminates "terminates" KeywordTerminates;
    punctuation:
    LBrace "{",
    RBrace "}",
    LParen "(",
    RParen ")",
    LBracket "[",
    RBracket "]",
    Comma ",",
    Semi ";",
    Colon ":",
    ColonColon "::",
    Dot ".",
    DotDot "..",
    At "@",
    Underscore "_",
    Eq "=",
    FatArrow "=>",
    EqEq "==",
    BangEq "!=",
    Lt "<",
    LtEq "<=",
    Gt ">",
    GtEq ">=",
    Plus "+",
    Minus "-",
    Star "*",
    Slash "/",
    Percent "%",
    AndAnd "&&",
    OrOr "||",
    Bang "!",
    QuestionQuestion "??",
    And "&",
    Or "|",
    Caret "^",
    Tilde "~",
    Question "?";
    reserved:
    "async",
    "await",
    "break",
    "continue",
    "do",
    "in",
    "is",
    "loop",
    "module",
    "mut",
    "opaque",
    "panic",
    "pub",
    "use",
    "when",
    "where",
    "while",
    "with",
    "yield"
}

/// What an identifier-shaped word is, when it is not an identifier: a token
/// of its own — a keyword, or `_` — or a word reserved but unused in v0.3 and
/// rejected by the lexer so that later versions can claim it without breaking
/// source compatibility.
#[derive(Clone, Copy)]
enum Word {
    Kind(TokenKind),
    Reserved,
}

/// A word of at most eight bytes as one integer: its bytes little-endian,
/// zero above the last. An identifier byte is never zero, so two words have
/// the same key exactly when they are the same word.
const fn word_key(word: &[u8]) -> u64 {
    let mut key = 0u64;
    let mut shift = 0u32;
    let mut rest = word;
    while let [b, tail @ ..] = rest {
        key |= (*b as u64).wrapping_shl(shift);
        shift = shift.wrapping_add(8);
        rest = tail;
    }
    key
}

/// The multiplier of the hash that puts every key in [`WORDS`] in a slot of
/// its own. Found by search, among multipliers of two nonzero sixteen-bit
/// halves, which take two instructions to load rather than four;
/// [`WORD_TABLE`] refuses to build, at compile time, if a new word collides,
/// and then a new multiplier is needed.
const WORD_HASH: u64 = 0x380e_0000_1bf9_0000;
const WORD_BITS: u32 = 7;
const WORD_SLOTS: usize = 1usize.wrapping_shl(WORD_BITS);

/// The top [`WORD_BITS`] bits of the hash, so always a slot of the table.
const fn word_slot(key: u64) -> usize {
    key.wrapping_mul(WORD_HASH)
        .wrapping_shr(u64::BITS.wrapping_sub(WORD_BITS)) as usize
}

/// [`WORDS`], addressed by [`word_slot`]. A slot holds its word's key, so a
/// lookup is one multiply, one load and one comparison, against what used to
/// be a `match` on a `&str` that rustc lowered to calls to `memcmp`.
///
/// Each slot is filled with the word whose hash names it. [`word_slot`] names
/// only slots the table has, so every word is in it.
const WORD_TABLE: [(u64, Option<Word>); WORD_SLOTS] = {
    let mut table = [(0u64, None); WORD_SLOTS];
    let mut slot = 0usize;
    let mut slots = table.as_mut_slice();
    while let [entry, tail @ ..] = slots {
        let mut rest = WORDS;
        while let [(word, kind), more @ ..] = rest {
            assert!(word.len() <= 8, "a word longer than a key holds");
            let key = word_key(word);
            if word_slot(key) == slot {
                assert!(
                    entry.1.is_none(),
                    "two words share a slot: find a new WORD_HASH"
                );
                *entry = (key, Some(*kind));
            }
            rest = more;
        }
        slot = slot.wrapping_add(1);
        slots = tail;
    }
    table
};

impl Word {
    /// What the identifier-shaped run of `len` bytes at `start` is, or `None`
    /// for an ordinary identifier. `key` is the run as [`scan_word`] read it:
    /// its first eight bytes, zero above the last.
    fn of(src: &[u8], start: usize, len: usize, key: u64) -> Option<Word> {
        if len > 8 {
            return match len {
                9 if key == word_key(b"invarian")
                    && src.get(start.wrapping_add(8)) == Some(&b't') =>
                {
                    Some(Word::Kind(TokenKind::KeywordInvariant))
                }
                10 if key == word_key(b"refineme")
                    && src.get(start.wrapping_add(8)..start.wrapping_add(10)) == Some(b"nt") =>
                {
                    Some(Word::Kind(TokenKind::KeywordRefinement))
                }
                10 if key == word_key(b"terminat")
                    && src.get(start.wrapping_add(8)..start.wrapping_add(10)) == Some(b"es") =>
                {
                    Some(Word::Kind(TokenKind::KeywordTerminates))
                }
                11 if key == word_key(b"unreacha")
                    && src.get(start.wrapping_add(8)..start.wrapping_add(11)) == Some(b"ble") =>
                {
                    Some(Word::Reserved)
                }
                _ => None,
            };
        }
        match WORD_TABLE.get(word_slot(key)) {
            Some(&(k, found)) if k == key => found,
            _ => None,
        }
    }
}

/// One token, decoded.
///
/// This is a *view* on [`Tokens`], not what the buffer holds: a token is
/// stored as a byte in the kind column, a span in the location column and at
/// most one index in the payload column, and [`Tokens::token`] puts one of
/// these back together on demand. Every reader of it is cold — a diagnostic
/// that spells the token it found, the formatter's shape check, the lexer's own
/// tests — and the parser, which is not, reads the kind column directly.
#[derive(Clone, PartialEq, Debug)]
pub enum Token<'a> {
    /// Borrowed from the source rather than copied out of it. An identifier is
    /// about a third of the tokens in a file and its text is exactly the
    /// bytes under the token's span, so a `String` here was one allocation per
    /// identifier — the largest single line of the front end's allocation
    /// budget — buying nothing the source did not already hold.
    Ident(&'a str),
    Keyword(Keyword),
    Punctuation(Punctuation),
    /// The value only. What was *written* — `0xFF` rather than `255` — is the
    /// source under the token's span, which every reader of a token already
    /// has; carrying a second copy of it cost a `String` per literal, and made
    /// every token in the file wide enough to hold one.
    Int(u128),
    Float(f64),
    Str(String),
    Char(char),
    /// `"head${`
    TemplateHead(String),
    /// `}span${`
    TemplateSpan(String),
    /// `}tail"`
    TemplateTail(String),
    Eof,
}

impl Token<'_> {
    /// How this token reads in a message, given the source under its span.
    ///
    /// `raw` is a parameter rather than something the token carries because a
    /// numeric literal has to be quoted as it was spelled — `0xFF` and `255`
    /// are one value and two messages — and the spelling is in the source that
    /// every caller already holds. Every other token either spells itself or
    /// is named by its kind, and ignores it.
    pub fn describe(&self, raw: &str) -> String {
        match self {
            Token::Ident(s) => format!("`{s}`"),
            Token::Keyword(k) => format!("`{}`", k.text()),
            Token::Punctuation(p) => format!("`{}`", p.text()),
            Token::Int(_) | Token::Float(_) => format!("`{raw}`"),
            Token::Str(_) => "a string literal".to_string(),
            Token::Char(_) => "a character literal".to_string(),
            Token::TemplateHead(_) | Token::TemplateSpan(_) | Token::TemplateTail(_) => {
                "an interpolated string".to_string()
            }
            Token::Eof => "end of file".to_string(),
        }
    }
}

/// One ordinary comment: a `//` line, or a whole `/* */` block.
///
/// The blank line above it is part of it. A run of comment lines above one
/// declaration is not necessarily one paragraph — a section heading and the
/// sentence about the declaration under it are two — and a formatter that
/// keeps only the lines glues them together.
#[derive(Clone, Debug)]
pub struct Comment {
    /// Where its text is in the file: a `//` line without its trailing
    /// blanks, or the whole of a `/* */`. Read it with [`Comment::text`].
    pub at: Location,
    /// Whether a blank line sat immediately above this comment.
    pub blank_before: bool,
    /// The column its first character was written at, so a formatter can move
    /// the whole of a `/* … */` and keep the shape inside it.
    pub column: u32,
    /// Where its first character was written, so a formatter can tell a
    /// comment written at the end of a line from one written on a line of its
    /// own. The two are different things — the first is about the code beside
    /// it — and the trivia table alone cannot say which this is, because it is
    /// keyed by the token *after* the comment.
    pub offset: u32,
}

impl Comment {
    /// The comment's text, out of the source it was lexed from.
    pub fn text<'s>(&self, src: &'s str) -> &'s str {
        src.get(self.at.start as usize..self.at.end as usize)
            .unwrap_or("")
    }
}

/// What was written above one token: its documentation, the comments above
/// it, and the blank lines around them.
///
/// This is a side table on [`Lexed`] rather than five fields on a token
/// because almost no token has any of it — a run of comments belongs to a
/// declaration, not to the hundreds of tokens inside one — and carrying the
/// fields on the token made every token in the file pay for it. Entries are
/// keyed by token index and pushed in source order, so the table is sorted.
///
/// A token with nothing above it has no entry at all, which is what makes
/// "empty" unrepresentable: `detached` says nothing when there is no run, and
/// `docs_blank` says nothing when there is no documentation.
#[derive(Clone, Debug, Default)]
pub struct Trivia {
    /// Doc comment lines (`///`) immediately preceding this token, as a run
    /// of [`Lexed::docs`].
    pub docs: Docs,
    /// Whether a blank line sat above the doc-comment run. It matters only
    /// when ordinary comments came first: a section heading, a blank line, and
    /// then the declaration's own documentation are three things, not one.
    pub docs_blank: bool,
    /// Ordinary comments immediately preceding, kept so the formatter can put
    /// them back where they were.
    pub comments: Vec<Comment>,
    /// Whether a blank line separated this token's trivia — its comments and
    /// doc lines, or the token itself when it has none — from whatever was
    /// written before. The formatter preserves paragraph breaks between
    /// declarations; the breaks *inside* a comment run are on the comments.
    pub blank_before: bool,
    /// Whether a blank line separated the comment run *below* from this token.
    /// `false` when there is no run, where the question does not arise.
    ///
    /// This is here rather than left to the formatter because the formatter
    /// used to re-derive it by scanning the source backwards, which made two
    /// independent answers to "is there a blank line here" — this one, counted
    /// while lexing, and that one — that could disagree about the same gap.
    pub detached: bool,
}

/// The token buffer: one twelve-byte record per token, and sparse side tables.
///
/// A token used to be a forty-eight-byte record — a tagged union wide enough
/// for a `u128` beside a `Span` — and the buffer is the largest thing the
/// front end builds, written once by the lexer and read once by the parser.
/// The value of a literal — which fewer than one token in ten has — is an
/// index into a table beside the records rather than a hole in every token
/// that is not one, and an identifier is not in the buffer at all, because
/// its text is the source under its own span.
///
/// After that the buffer was three columns, a kind, a span and a payload,
/// thirteen bytes a token. One record is smaller, because the payload fits in
/// the three bytes of padding beside the kind, and it is one store per token
/// rather than three: the lexer's write side was an eighth of its time. The
/// parser reads a kind and then, on `bump`, the span beside it, so the two
/// sharing a cache line costs it nothing.
///
/// Nothing in a record owns anything, so dropping the buffer is a handful of
/// `free`s rather than a walk over every token asking whether it holds a
/// `String`. The width is pinned here rather than left to whatever a new field
/// happens to cost. A field that is empty on almost every token belongs in a
/// side table keyed by token index, not in the record.
pub struct Tokens<'a> {
    src: &'a str,
    file: FileId,
    records: Vec<Record>,
    /// Payloads too wide for a record's three bytes, by token index,
    /// ascending: an index past sixteen million entries, which a file of that
    /// many literals would need. Searched, and empty in every file anybody
    /// has written.
    wide: Vec<(u32, u32)>,
    ints: Vec<u128>,
    floats: Vec<f64>,
    /// Cooked text — the contents of a string literal or template segment
    /// with an escape in it — end to end, one allocation for the file rather
    /// than one per literal.
    cooked: String,
    /// Where each literal's text is, as [`text_of`] reads it.
    strs: Vec<(u32, u32)>,
    /// The string tokens whose closing `"` was never written, ascending.
    ///
    /// Such a token holds whatever was left on the line rather than what
    /// somebody wrote, so the parser refuses to read a construct out of it —
    /// see [`Tokens::is_unterminated`]. A file has none of these or one, so
    /// this is a list that is searched rather than a set.
    unterminated: Vec<u32>,
}

/// A file's literal tables, as [`Tokens::take_literals`] hands them to the
/// tree. `strs` holds where each string's text is, as [`text_of`] reads it.
pub struct Literals {
    pub ints: Vec<u128>,
    pub floats: Vec<f64>,
    pub cooked: String,
    pub strs: Vec<(u32, u32)>,
}

/// The text of a string literal or template segment at `at`, a range of
/// `src` followed by `cooked`: of the source it was lexed from when it starts
/// inside that, and of the cooked text, `src.len()` further on, when it
/// starts past it. Escapes are what make a string's text differ from its
/// source, so only a string with one is cooked.
pub(crate) fn text_of<'s>(src: &'s str, cooked: &'s str, (start, end): (u32, u32)) -> &'s str {
    let (text, base) = if (start as usize) < src.len() {
        (src, 0)
    } else {
        (cooked, src.len())
    };
    text.get((start as usize).wrapping_sub(base)..(end as usize).wrapping_sub(base))
        .unwrap_or("")
}

/// How a run of string body ended — see [`Lexer::scan_str_body`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum StrEnd {
    /// The closing `"`.
    Quote,
    /// An unescaped `${`, so a template hole follows.
    Hole,
    /// A line break, or the end of the file, with `unterminated-string`
    /// reported. The token holds the rest of the line rather than a literal.
    Unterminated,
}

/// One token as the buffer holds it.
///
/// `pay` is decoded by kind: an index into `ints`, `floats` or `strs`, the
/// scalar value of a character literal, and unread for every other kind. It
/// is three bytes, little-endian, which holds every scalar value and an index
/// up to sixteen million; [`WIDE`] stands for one that does not fit.
///
/// `repr(C)` puts `kind` and `pay` side by side at offset 8, so
/// [`push_record`] writes the two of them as one 32-bit store.
#[derive(Clone, Copy)]
#[repr(C)]
struct Record {
    loc: Location,
    kind: TokenKind,
    pay: [u8; 3],
}

/// The payload that says "look in `Tokens::wide`".
const WIDE: u32 = 0x00ff_ffff;

const _: () = assert!(std::mem::size_of::<TokenKind>() == 1);
const _: () = assert!(std::mem::size_of::<Location>() == 8);
const _: () = assert!(std::mem::size_of::<Record>() == 12);
const _: () = assert!(std::mem::align_of::<Record>() == 4);
const _: () = assert!(std::mem::offset_of!(Record, kind) == 8);
const _: () = assert!(std::mem::offset_of!(Record, pay) == 9);
/// `Token` is a view built on demand and never stored, so its width is a
/// register-allocation question rather than a memory one. It is pinned anyway,
/// because a variant that grew past this would mean somebody had put owned
/// data on a token again.
const _: () = assert!(std::mem::size_of::<Token<'_>>() == 32);

thread_local! {
    /// The record buffer of the last [`Tokens`] this thread dropped, which the
    /// next one lexes into.
    ///
    /// A build lexes a file, parses it and drops its tokens, one file after
    /// another, while the trees it keeps grow. So buffers of its own for each
    /// file were always memory nothing had touched yet, three times the size
    /// of the file: a cache miss for every line of it written, and a page
    /// fault for every page. The one buffer is as large as the largest file this
    /// thread has lexed, up to [`SPARE_BYTES`], and is warm.
    static SPARE: Cell<Vec<Record>> = const { Cell::new(Vec::new()) };
}

/// The most the spare buffer keeps: the records of a 4 MiB file. A larger one
/// is freed, so a long-lived process that once lexed a huge file doesn't hold
/// its buffer for good.
const SPARE_BYTES: usize = 12 << 20;

/// Hands the record buffer to the next file this thread lexes.
impl Drop for Tokens<'_> {
    fn drop(&mut self) {
        let keep = self.records.capacity().saturating_mul(size_of::<Record>()) <= SPARE_BYTES;
        let spare = if keep {
            std::mem::take(&mut self.records)
        } else {
            Vec::new()
        };
        // A thread that is exiting has no spare to keep: the buffer is freed.
        let _ = SPARE.try_with(|slot| slot.set(spare));
    }
}

impl<'a> Tokens<'a> {
    fn new(src: &'a str, file: FileId) -> Tokens<'a> {
        // Buri source runs about four bytes to the token, comments included,
        // so this is the buffer the file needs rather than the first of a dozen
        // doublings — each of which copied everything written so far. The side
        // tables follow the goals workspace: a token in 27 is an integer, one
        // in 64 a string, and a string cooks to 5 bytes.
        let n = src.len().wrapping_div(4).saturating_add(1);
        let mut records = SPARE.try_with(Cell::take).unwrap_or_default();
        // A buffer too small is replaced rather than grown, which would copy
        // all of it for nothing.
        if records.capacity() < n {
            records = Vec::with_capacity(n);
        }
        records.clear();
        Tokens {
            src,
            file,
            records,
            wide: Vec::new(),
            ints: Vec::with_capacity(n / 32),
            floats: Vec::new(),
            // Only a string with an escape in it writes here: see
            // `Lexer::scan_str_body`.
            cooked: String::new(),
            strs: Vec::with_capacity(n / 64),
            unterminated: Vec::new(),
        }
    }

    #[cfg(test)]
    fn push(&mut self, kind: TokenKind, pay: u32, loc: Location) {
        push_paid(&mut self.records, &mut self.wide, kind, pay, loc);
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The kind at `i`, or `Eof` past the end.
    ///
    /// Reading off the end as end-of-file rather than as a missing token is
    /// what lets the parser peek unconditionally; `lex` finishes by pushing an
    /// `Eof` on every path, so in a correct front end the fallback is
    /// unreachable and this is the one place that has to know it.
    pub fn kind(&self, i: usize) -> TokenKind {
        self.records.get(i).map_or(TokenKind::Eof, |r| r.kind)
    }

    /// Whether the token at `i` is a string whose closing `"` is missing.
    ///
    /// The lexer ends such a string at the line break so that the parser
    /// carries on from the next line, which means the token has swallowed
    /// whatever was written after the quote. Nothing read out of it is what
    /// somebody wrote, so the construct around it is abandoned rather than
    /// diagnosed a second time.
    pub fn is_unterminated(&self, i: usize) -> bool {
        u32::try_from(i).is_ok_and(|i| self.unterminated.binary_search(&i).is_ok())
    }

    /// The kind and location of the token at `i`, if there is one.
    pub fn record(&self, i: usize) -> Option<(TokenKind, Location)> {
        self.records.get(i).map(|r| (r.kind, r.loc))
    }

    pub fn loc(&self, i: usize) -> Location {
        self.records.get(i).map(|r| r.loc).unwrap_or_default()
    }

    pub fn span(&self, i: usize) -> Span {
        let l = self.loc(i);
        Span {
            file: self.file,
            start: l.start,
            end: l.end,
        }
    }

    /// The source under the token at `i`: an identifier's text, and a numeric
    /// literal's spelling.
    pub fn text(&self, i: usize) -> &'a str {
        let l = self.loc(i);
        self.src.get(l.start as usize..l.end as usize).unwrap_or("")
    }

    fn pay(&self, i: usize) -> usize {
        // Past the end is `Eof`, as [`Tokens::kind`] reads it, and an `Eof`
        // carries no payload.
        let [a, b, c] = self.records.get(i).map_or([0; 3], |r| r.pay);
        let word = u32::from_le_bytes([a, b, c, 0]);
        if word != WIDE {
            return word as usize;
        }
        let at = i as u32;
        match self.wide.binary_search_by_key(&at, |(t, _)| *t) {
            Ok(k) => self.wide.get(k).map_or(0, |(_, pay)| *pay as usize),
            Err(_) => 0,
        }
    }

    pub fn int(&self, i: usize) -> u128 {
        self.ints.get(self.pay(i)).copied().unwrap_or(0)
    }

    pub fn float(&self, i: usize) -> f64 {
        self.floats.get(self.pay(i)).copied().unwrap_or(0.0)
    }

    /// The literal tables, handed over whole: the tree keeps them as its own,
    /// so a literal is written once, by the lexer, rather than copied into
    /// the tree token by token. A token's [`Tokens::literal`] indexes them.
    /// After this, [`Tokens::int`], [`Tokens::float`] and [`Tokens::str_at`]
    /// read nothing here; the tree answers them.
    pub fn take_literals(&mut self) -> Literals {
        Literals {
            ints: std::mem::take(&mut self.ints),
            floats: std::mem::take(&mut self.floats),
            cooked: std::mem::take(&mut self.cooked),
            strs: std::mem::take(&mut self.strs),
        }
    }

    /// Where the literal at `i` sits in its table: an integer's in `ints`, a
    /// float's in `floats`, and a string's or template piece's in `strs`.
    pub fn literal(&self, i: usize) -> u32 {
        self.pay(i) as u32
    }

    /// The cooked text of a string literal or template segment.
    pub fn str_at(&self, i: usize) -> &str {
        self.strs
            .get(self.pay(i))
            .map_or("", |&at| text_of(self.src, &self.cooked, at))
    }

    pub fn ch(&self, i: usize) -> char {
        char::from_u32(self.pay(i) as u32).unwrap_or('\0')
    }

    /// The token at `i`, decoded. See [`Token`].
    pub fn token(&self, i: usize) -> Token<'a> {
        match self.kind(i) {
            TokenKind::Ident => Token::Ident(self.text(i)),
            TokenKind::Int => Token::Int(self.int(i)),
            TokenKind::Float => Token::Float(self.float(i)),
            TokenKind::Str => Token::Str(self.str_at(i).to_string()),
            TokenKind::Char => Token::Char(self.ch(i)),
            TokenKind::TemplateHead => Token::TemplateHead(self.str_at(i).to_string()),
            TokenKind::TemplateSpan => Token::TemplateSpan(self.str_at(i).to_string()),
            TokenKind::TemplateTail => Token::TemplateTail(self.str_at(i).to_string()),
            TokenKind::Eof => Token::Eof,
            k => match (k.as_keyword(), k.as_punctuation()) {
                (Some(keyword), _) => Token::Keyword(keyword),
                (_, Some(p)) => Token::Punctuation(p),
                _ => Token::Eof,
            },
        }
    }

    /// Every token, decoded, in source order.
    pub fn tokens(&self) -> impl Iterator<Item = Token<'a>> + '_ {
        (0..self.len()).map(|i| self.token(i))
    }

    /// How a message names the token at `i` — see [`Token::describe`].
    pub fn describe(&self, i: usize) -> String {
        self.token(i).describe(self.text(i))
    }
}

pub struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    pos: usize,
    file: FileId,
    tokens: Tokens<'a>,
    trivia: Vec<(u32, Trivia)>,
    errors: Vec<Diagnostic>,
    /// The open interpolation holes, innermost last, each with the number of
    /// `{` opened inside it and not yet closed.
    ///
    /// A `}` resumes template text exactly when the innermost hole has no
    /// brace of its own open; otherwise it closes one of those braces. A brace
    /// outside every hole is nothing this stack needs to know about, so the
    /// common file — whose braces are all outside templates — never touches
    /// it. An unbalanced `}` is a count that is already zero or a stack that
    /// is empty, and neither can make a later `}` mean something else.
    ///
    /// This replaces a stack with an entry per open brace as well as per hole,
    /// which was a push and a pop for every pair of braces in the file. It
    /// keeps that stack's guarantee: there is one structure, so there is
    /// nothing to disagree with.
    holes: Vec<u32>,
    /// Whether anything is waiting to be attached to the next token: a
    /// documentation line, a comment, or a blank line above it.
    ///
    /// It is exactly `docs.len() > pending_docs || !pending_comments.is_empty()
    /// || blank_before`, kept as one byte so that the test [`Lexer::push`]
    /// makes for every token in the file is one load rather than three. Every
    /// site that can make it true goes through [`Lexer::hold_blank`] or pushes
    /// onto a pending list beside a `self.has_trivia = true;`, and
    /// [`Lexer::attach_trivia`] is the only place that clears it.
    has_trivia: bool,
    /// Every `///` line so far, as the location of its text. The ones from
    /// `pending_docs` on are waiting for the next token.
    docs: Vec<Location>,
    pending_docs: u32,
    pending_docs_blank: bool,
    pending_comments: Vec<Comment>,
    module_docs: Vec<(Location, Span)>,
    blank_before: bool,
    detached: bool,
    /// See [`Lexed::code_lines`].
    code_lines: u32,
}

pub struct Lexed<'a> {
    pub tokens: Tokens<'a>,
    /// What was written above a token, keyed by its index in `tokens` and in
    /// ascending order of that index. Only tokens that have something above
    /// them appear.
    pub trivia: Vec<(u32, Trivia)>,
    pub errors: Vec<Diagnostic>,
    /// Every `///` line, as the location of its text — see [`doc_at`]. A
    /// token's [`Trivia::docs`] is a run of these, and the parser hands the
    /// whole list to the tree rather than copying a line out of it.
    pub docs: Vec<Location>,
    /// `//!` lines, as the location of each line's text and the span of the
    /// whole comment, in source order. The parser keeps the ones before the
    /// first item and reports the rest.
    pub module_docs: Vec<(Location, Span)>,
    /// The lines that hold part of a token: blank lines and lines of nothing
    /// but comments don't count. No token spans a line break, so this is the
    /// lines on which a token was read, counted as each line ends.
    pub code_lines: u32,
}

impl<'a> Lexed<'a> {
    /// The text of a doc line.
    pub fn doc(&self, at: Location) -> &'a str {
        self.tokens
            .src
            .get(at.start as usize..at.end as usize)
            .unwrap_or("")
    }

    /// The text of a token's doc lines.
    pub fn doc_lines(&self, d: Docs) -> impl Iterator<Item = &'a str> + '_ {
        let a = d.start as usize;
        let lines = self
            .docs
            .get(a..a.saturating_add(d.len as usize))
            .unwrap_or(&[]);
        lines.iter().map(|at| self.doc(*at))
    }
}

/// What a source file says to the compiler: each token's kind and spelling,
/// whether a line break comes before it, and every `//!` line. Comments,
/// `///` lines and other whitespace are left out, so editing them leaves this
/// unchanged: no program reads a `///` line, only `buri docs`, the language
/// server and `buri lint`, which key their own work. A `//!` line is kept,
/// because one after the first item is a compile error that points into it.
/// Appended to `out`; `false`, with `out` unchanged, when lexing reports an
/// error, since then the bytes matter.
pub fn program_text(text: &str, out: &mut Vec<u8>) -> bool {
    let lexed = lex(text, FileId::NONE);
    if !lexed.errors.is_empty() {
        return false;
    }
    let tokens = &lexed.tokens;
    let src = text.as_bytes();
    // A token's spelling is at most its source; each adds a separator, a kind
    // and usually a one-byte length.
    out.reserve(text.len().saturating_add(tokens.len().saturating_mul(3)));
    let mut module_docs = lexed.module_docs.iter().peekable();
    let records = &tokens.records;
    // The first token after the next `//!` line: the tokens before it need
    // nothing but their own bytes.
    let after = |doc: Option<&&(Location, Span)>| {
        let begins = doc.map_or(u32::MAX, |(_, s)| s.start);
        records.partition_point(|r| r.loc.start < begins)
    };
    let mut next_module_doc = after(module_docs.peek());
    // Tokens are written to a buffer on the stack and moved to `out` a chunk
    // at a time: a write to a local array is a store, where a push re-reads
    // the vector's length and capacity from memory.
    let mut chunk = [0u8; CHUNK];
    let mut at = 0usize;
    let mut previous_end = 0usize;
    let mut i = 0usize;
    while let Some(first) = records.get(i) {
        // A `//!` line is reported when it follows the first item, so where it sits matters.
        let begins = first.loc.start;
        if next_module_doc <= i {
            flush(out, &chunk, at);
            at = 0;
            while let Some((doc, _)) = module_docs.next_if(|(_, span)| span.start <= begins) {
                out.extend_from_slice(format!("\0//!{i}:{}\n", lexed.doc(*doc)).as_bytes());
            }
            next_module_doc = after(module_docs.peek());
        }
        // At least the token at `i`, so the loop moves on.
        let stop = next_module_doc.max(i.saturating_add(1));
        let run = records.get(i..stop.min(records.len())).unwrap_or(&[]);
        let at_start = i == 0;
        for (n, record) in run.iter().enumerate() {
            let (kind, loc) = (record.kind, record.loc);
            let (start, end) = (loc.start as usize, loc.end as usize);
            // The first token and the end of the file have no token on the
            // line before. Most gaps are empty or one space, which a byte
            // comparison settles without a search.
            let gap = src.get(previous_end..start).unwrap_or(&[]);
            let edge = (at_start && n == 0) || kind == TokenKind::Eof;
            let broken = match gap {
                [] => false,
                [only] => *only == b'\n',
                _ => gap.contains(&b'\n'),
            };
            let separator = if edge || broken { b'\n' } else { b' ' };
            previous_end = end;
            if at > CHUNK - ROOM {
                flush(out, &chunk, at);
                at = 0;
            }
            let len = end.saturating_sub(start);
            // Every token starts with its separator and kind, and a token
            // with a spelling goes on with its length, here one byte.
            let head = [separator, kind as u8, len as u8];
            for (to, byte) in chunk.iter_mut().skip(at).zip(head) {
                *to = byte;
            }
            // A keyword or punctuator, every kind after `Eof`, lexes only
            // from its one spelling, so its kind says it all.
            if kind as u8 > TokenKind::Eof as u8 {
                at = at.saturating_add(2);
                continue;
            }
            // A short spelling is copied as a fixed sixteen bytes, of which
            // the next write covers the excess: a pair of moves, not a call
            // to `memcpy`.
            let window = src
                .get(start..start.saturating_add(16))
                .filter(|_| len <= 16);
            let rest = chunk.get_mut(at.saturating_add(3)..at.saturating_add(ROOM));
            if let (Some(window), Some(rest)) = (window, rest) {
                rest.copy_from_slice(window);
                at = at.saturating_add(len).saturating_add(3);
                continue;
            }
            flush(out, &chunk, at);
            at = 0;
            out.extend_from_slice(&[separator, kind as u8]);
            // Length-prefixed, so two token streams can't spell the same bytes.
            let mut len = len;
            while len >= 0x80 {
                out.push((len as u8) | 0x80);
                len >>= 7;
            }
            out.push(len as u8);
            out.extend_from_slice(src.get(start..end).unwrap_or(&[]));
        }
        i = i.saturating_add(run.len());
    }
    flush(out, &chunk, at);
    for (doc, _) in module_docs {
        out.extend_from_slice(format!("\0//!end:{}\n", lexed.doc(*doc)).as_bytes());
    }
    true
}

/// The source without its `//` comments, the text of its `///` lines and
/// trailing blanks: what decides each token and the line and column it starts
/// at. A native program prints some tokens' line and column when it aborts,
/// so this changes when a token moves, and not when a comment, a `///` line's
/// text or the blanks after a line do. `//!` lines and `/* */` comments are
/// kept.
/// Appended to `out`; `false`, with `out` unchanged, when lexing reports an
/// error, since then the bytes matter.
pub fn located_text(text: &str, out: &mut Vec<u8>) -> bool {
    let lexed = lex(text, FileId::NONE);
    lexed.errors.is_empty() && {
        let docs = |d: Docs| {
            let lines = lexed.docs.get(d.start as usize..);
            lines
                .and_then(|rest| rest.get(..d.len as usize))
                .unwrap_or(&[])
        };
        located_of(text, &lexed.trivia, docs, out);
        true
    }
}

/// [`located_text`] of a file that lexed without an error, given what was
/// written above its tokens ([`Lexed::trivia`]) and where the `///` lines of
/// each run are (`docs`).
///
/// Each `//` comment and each `///` line's text is cut, then the blanks left
/// before a cut or a line break. No token spans a line break, so those blanks
/// are never inside one.
pub fn located_of<'d>(
    text: &str,
    trivia: &[(u32, Trivia)],
    docs: impl Fn(Docs) -> &'d [Location],
    out: &mut Vec<u8>,
) {
    let src = text.as_bytes();
    let mut cuts: Vec<(u32, u32)> = Vec::new();
    for (_, run) in trivia {
        // A `///` line's text starts after the marker and at most one space.
        let marker = |at: u32| {
            3u32.wrapping_add(u32::from(
                src.get((at as usize).wrapping_sub(1)) == Some(&b' '),
            ))
        };
        cuts.extend(
            (docs(run.docs).iter()).map(|at| (at.start.saturating_sub(marker(at.start)), at.end)),
        );
        cuts.extend(
            (run.comments.iter())
                .filter(|c| {
                    src.get(c.at.start as usize..)
                        .is_some_and(|rest| rest.starts_with(b"//"))
                })
                .map(|c| (c.at.start, c.at.end)),
        );
    }
    blank_line_ends(src, &mut cuts);
    cuts.sort_unstable();
    out.reserve(src.len());
    let floor = out.len();
    let mut at = 0usize;
    let ends = cuts.iter().map(|&(from, to)| (from as usize, to as usize));
    for (from, to) in ends.chain([(src.len(), src.len())]) {
        out.extend_from_slice(src.get(at..from).unwrap_or(&[]));
        trim_blanks(out, floor);
        at = to;
    }
}

/// An empty cut at each line break a blank comes before, so the copy drops
/// those blanks. The breaks are found sixteen bytes at a time, as [`line_end`]
/// finds them eight at a time; a borrow can mark a lane above a break, so each
/// is checked.
fn blank_line_ends(src: &[u8], cuts: &mut Vec<(u32, u32)>) {
    let mut check = |at: usize| {
        if src.get(at) == Some(&b'\n') && src.get(at.wrapping_sub(1)).is_some_and(|&c| is_blank(c))
        {
            cuts.push((at as u32, at as u32));
        }
    };
    const BREAKS: u128 = u128::from_le_bytes([b'\n'; 16]);
    const ONES: u128 = u128::from_le_bytes([1; 16]);
    const TOPS: u128 = u128::from_le_bytes([0x80; 16]);
    let (words, _) = src.as_chunks::<16>();
    for (word, at) in words.iter().zip((0usize..).step_by(16)) {
        let x = u128::from_le_bytes(*word) ^ BREAKS;
        let mut breaks = x.wrapping_sub(ONES) & !x & TOPS;
        while breaks != 0 {
            check(at.wrapping_add((breaks.trailing_zeros() / 8) as usize));
            breaks &= breaks.wrapping_sub(1);
        }
    }
    (words.len().wrapping_mul(16)..src.len()).for_each(check);
}

/// Whether `c` is a space, a tab or a carriage return.
fn is_blank(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r')
}

/// Drops the blanks `out` ends with, down to `floor`.
fn trim_blanks(out: &mut Vec<u8>, floor: usize) {
    while out.len() > floor && out.last().is_some_and(|&c| is_blank(c)) {
        out.pop();
    }
}

/// [`program_text`]'s stack buffer, and the room a token's write needs in it:
/// a three-byte header and a sixteen-byte window.
const CHUNK: usize = 1024;
const ROOM: usize = 19;

/// Moves what [`program_text`] has buffered to `out`.
fn flush(out: &mut Vec<u8>, chunk: &[u8; CHUNK], at: usize) {
    out.extend_from_slice(chunk.get(..at).unwrap_or(&[]));
}

pub fn lex(text: &str, file: FileId) -> Lexed<'_> {
    let mut l = Lexer {
        src: text.as_bytes(),
        text,
        pos: 0,
        file,
        tokens: Tokens::new(text, file),
        // A file whose every declaration is documented writes a run of
        // comments every couple of hundred bytes, as the goals workspace
        // does: sized for that, not grown to it.
        trivia: Vec::with_capacity(text.len() / 200),
        errors: Vec::new(),
        holes: Vec::new(),
        has_trivia: false,
        // About one `///` line in every 190 bytes, as the goals workspace has.
        docs: Vec::with_capacity(text.len() / 180),
        pending_docs: 0,
        pending_docs_blank: false,
        pending_comments: Vec::new(),
        module_docs: Vec::new(),
        blank_before: false,
        detached: false,
        code_lines: 0,
    };
    l.run();
    Lexed {
        tokens: l.tokens,
        trivia: l.trivia,
        errors: l.errors,
        docs: l.docs,
        module_docs: l.module_docs,
        code_lines: l.code_lines,
    }
}

impl<'a> Lexer<'a> {
    fn peek(&self) -> u8 {
        *self.src.get(self.pos).unwrap_or(&0)
    }

    fn peek_at(&self, n: usize) -> u8 {
        *self.src.get(self.pos.saturating_add(n)).unwrap_or(&0)
    }

    fn bump(&mut self) -> u8 {
        let c = self.peek();
        self.pos = self.pos.saturating_add(1);
        c
    }

    /// The source between two offsets, empty if they do not describe one.
    ///
    /// Every offset here is one the lexer walked to, so in a correct lexer
    /// this is `&self.text[a..b]` — but that spelling panics on the one
    /// arrangement of bytes where the lexer is wrong, and the arrangement in
    /// question is "a character outside ASCII", which is not exotic input. A
    /// total accessor makes the failure a short message instead of a crash,
    /// and there is exactly one of it to reason about.
    fn slice(&self, a: usize, b: usize) -> &'a str {
        self.text.get(a..b).unwrap_or("")
    }

    fn span(&self, start: usize) -> Span {
        Span::new(self.file, start, self.pos)
    }

    /// Every lexical error's wording lives on its page. What follows is
    /// `.bind(…)` for each `{placeholder}` the page names.
    /// Hands the diagnostic back so a caller can add what varies.
    fn templated(&mut self, code: &str, span: Span) -> &mut Diagnostic {
        super::pushed(&mut self.errors, Diagnostic::templated(code, span))
    }

    /// Hand what was written above the next token to the trivia table.
    ///
    /// Almost no token has any of this — a run of comments belongs to a
    /// declaration, not to the hundreds of tokens inside one — so the
    /// arithmetic on five fields lives here rather than in [`Lexer::push`].
    #[cold]
    #[inline(never)]
    fn attach_trivia(&mut self, at: u32) {
        self.trivia.push((
            at,
            Trivia {
                docs: Docs {
                    start: self.pending_docs,
                    len: (self.docs.len() as u32).saturating_sub(self.pending_docs),
                },
                docs_blank: self.pending_docs_blank,
                comments: std::mem::take(&mut self.pending_comments),
                blank_before: self.blank_before,
                detached: self.detached,
            },
        ));
        self.pending_docs = self.docs.len() as u32;
        self.pending_docs_blank = false;
        self.blank_before = false;
        self.detached = false;
        self.has_trivia = false;
    }

    /// Record that a blank line sat above whatever comes next.
    ///
    /// The one way `blank_before` is set, so that it cannot be set without
    /// [`Lexer::has_trivia`] learning about it.
    fn hold_blank(&mut self, blank: bool) {
        self.blank_before = blank;
        self.has_trivia |= blank;
    }

    /// A literal whose value lives in a side table: the token's payload is
    /// the index the value was appended at.
    fn int(&mut self, v: u128) -> (TokenKind, u32) {
        let at = self.tokens.ints.len() as u32;
        self.tokens.ints.push(v);
        (TokenKind::Int, at)
    }

    fn float(&mut self, v: f64) -> (TokenKind, u32) {
        let at = self.tokens.floats.len() as u32;
        self.tokens.floats.push(v);
        (TokenKind::Float, at)
    }

    /// A string token whose text is at `text`, as [`text_of`] reads it.
    fn text(&mut self, kind: TokenKind, text: (u32, u32)) -> (TokenKind, u32) {
        let at = self.tokens.strs.len() as u32;
        self.tokens.strs.push(text);
        (kind, at)
    }

    /// The whole lexer: one `match` per thing read.
    ///
    /// Whitespace, comments and every token start are arms of the same
    /// `match`, so deciding what the next byte begins is one jump per token.
    ///
    /// The cursor is a local rather than `self.pos`, so it stays in a register
    /// through the common arms. An arm that hands off to a method writes it to
    /// `self.pos` first and reads it back after.
    ///
    /// The token buffer is a local too, taken out of `self.tokens` for the
    /// whole run, so its pointer, length and capacity stay in registers. No
    /// method pushes a token: a literal's method hands back its kind and
    /// payload, and the arm pushes it here.
    fn run(&mut self) {
        use TokenKind::*;
        let src = self.src;
        // The line breaks read since the last comment or token, plus `HELD`
        // while `self.has_trivia` is set. Two breaks with nothing between is
        // a blank line, so `gap >= 2` is whether the next token has something
        // to settle before it: one register, and one comparison a token.
        const HELD: usize = !(usize::MAX >> 1);
        let held = |has_trivia: bool| if has_trivia { HELD } else { 0 };
        let blank = |gap: usize| gap & !HELD >= 2;
        let mut gap = held(self.has_trivia);
        let mut pos = self.pos;
        let mut records = std::mem::take(&mut self.tokens.records);
        // The tokens read before the current line began, and the lines before
        // it that held one: a line holds a token when the count has moved by
        // the time it ends. That is one comparison a line, not a search.
        let mut line_began = 0usize;
        let mut code_lines = 0u32;
        macro_rules! line_ended {
            () => {{
                code_lines = code_lines.wrapping_add(u32::from(records.len() != line_began));
                line_began = records.len();
            }};
        }
        // What was written above the token about to be read goes to the
        // trivia table first, keyed by the index the token is about to get.
        macro_rules! settled {
            () => {{
                if gap >= 2 {
                    self.settle(blank(gap), records.len());
                }
                gap = 0;
            }};
        }
        // A literal: its method reads it and hands back its kind and payload,
        // and the token is pushed here.
        macro_rules! literal {
            ($start:ident, $call:expr) => {{
                settled!();
                self.pos = pos;
                let (kind, pay) = $call;
                pos = self.pos;
                let loc = Location {
                    start: $start as u32,
                    end: pos as u32,
                };
                push_paid(&mut records, &mut self.tokens.wide, kind, pay, loc);
                continue;
            }};
        }
        loop {
            let mut c = byte_at(src, pos);
            // One space is what follows most tokens, so it is stepped over
            // here rather than by a trip through the `match`.
            if c == b' ' {
                pos = pos.wrapping_add(1);
                c = byte_at(src, pos);
            }
            let start = pos;
            // Whitespace and comments go round again; every other arm reads
            // one token, and settles what was above it first.
            let kind = match class_of(c) {
                Class::Word => {
                    settled!();
                    let (len, word) = scan_word(src, start);
                    pos = start.wrapping_add(len);
                    let kind = match Word::of(src, start, len, word) {
                        None => Ident,
                        Some(Word::Kind(kind)) => kind,
                        Some(Word::Reserved) => {
                            self.pos = pos;
                            self.reserved(start);
                            Ident
                        }
                    };
                    push_plain(&mut records, kind, start, pos);
                    continue;
                }
                // A run of blanks — an indentation, mostly — is stepped over
                // in a loop of its own rather than one trip round this
                // `match` per byte.
                Class::Blank => {
                    pos = blanks(src, start);
                    continue;
                }
                Class::Newline => {
                    line_ended!();
                    gap = gap.wrapping_add(1);
                    pos = blanks(src, start.wrapping_add(1));
                    continue;
                }
                Class::Slash => match byte_at(src, pos.wrapping_add(1)) {
                    b'/' => {
                        self.pos = pos;
                        self.line_comment(start, blank(gap));
                        pos = self.pos;
                        gap = held(self.has_trivia);
                        continue;
                    }
                    b'*' => {
                        self.pos = pos;
                        // The line the comment opens on ends inside it.
                        if self.block_comment(start, blank(gap)) {
                            line_ended!();
                        }
                        pos = self.pos;
                        gap = held(self.has_trivia);
                        continue;
                    }
                    _ => Slash,
                },
                Class::Nul if start >= src.len() => {
                    if gap >= 2 {
                        self.settle(blank(gap), records.len());
                    }
                    // The last line, which no line break ends.
                    self.code_lines =
                        code_lines.wrapping_add(u32::from(records.len() != line_began));
                    push_plain(&mut records, Eof, start, start);
                    self.tokens.records = records;
                    self.pos = start;
                    return;
                }
                Class::Digit => literal!(start, self.number(start)),
                Class::Quote => literal!(start, self.string_or_template(records.len())),
                Class::Apostrophe => literal!(start, (Char, self.char_literal(start))),
                Class::LBrace => {
                    if let Some(open) = self.holes.last_mut() {
                        *open = open.saturating_add(1);
                    }
                    LBrace
                }
                Class::RBrace => {
                    match self.holes.last_mut() {
                        // The innermost thing open is a hole, so this `}`
                        // resumes template text rather than terminating a
                        // block. The hole stays on the stack until the
                        // template itself ends.
                        Some(0) => {
                            pos = start.wrapping_add(1);
                            literal!(start, self.resume_template(records.len()))
                        }
                        Some(open) => *open = open.saturating_sub(1),
                        // No hole is open. This `}` closes a block, or closes
                        // nothing, which the parser reports where it can say
                        // what was expected instead; either way nothing after
                        // it is mis-lexed.
                        None => {}
                    }
                    RBrace
                }
                Class::One => one_byte(c),
                Class::Colon => pair(src, &mut pos, b':', ColonColon, Colon),
                Class::Dot => pair(src, &mut pos, b'.', DotDot, Dot),
                Class::Equals => match byte_at(src, pos.wrapping_add(1)) {
                    b'>' => wide(&mut pos, FatArrow),
                    b'=' => wide(&mut pos, EqEq),
                    _ => Eq,
                },
                Class::Bang => pair(src, &mut pos, b'=', BangEq, Bang),
                Class::Less => pair(src, &mut pos, b'=', LtEq, Lt),
                // No `>>` token: `Wrapper<Wrapper<Int>>` closes with two `>`.
                Class::Greater => pair(src, &mut pos, b'=', GtEq, Gt),
                Class::Amp => pair(src, &mut pos, b'&', AndAnd, And),
                Class::Pipe => pair(src, &mut pos, b'|', OrOr, Or),
                // `??` is not an operator, and is still one token: read as two
                // `?`s it would be a double `try`, and the parser would report
                // something other than what was written. There is no `?.`
                // token, so `x?.field` is `x` `?` `.` `field`.
                Class::Question => pair(src, &mut pos, b'?', QuestionQuestion, Question),
                Class::Nul | Class::Other => {
                    self.pos = pos;
                    self.unexpected(start);
                    pos = self.pos;
                    continue;
                }
            };
            // A punctuator: one byte, or two where `pair` or `wide` already
            // stepped over the first.
            settled!();
            pos = pos.wrapping_add(1);
            push_plain(&mut records, kind, start, pos);
        }
    }

    /// A word the language reserves, reported where it was written.
    #[cold]
    #[inline(never)]
    fn reserved(&mut self, start: usize) {
        let span = self.span(start);
        let word = self.slice(start, self.pos);
        // Reported where it is first written: every later use is the same
        // mistake. No other error the lexer reports spans a whole word.
        let seen = (self.errors.iter())
            .any(|d| self.slice(d.span.start as usize, d.span.end as usize) == word);
        if seen {
            return;
        }
        self.templated("reserved-word", span)
            .bind("word", word)
            .bind("why", "reserved for a future version of Buri");
    }

    /// A character the grammar has no use for.
    ///
    /// This is where every character outside ASCII arrives — a `×` someone
    /// typed for multiplication, a non-breaking space a word processor left
    /// behind. Those are two, three, or four bytes, so the whole scalar is
    /// taken, which is what makes the message show what was typed and keeps
    /// the next token from starting inside a character. The code point is
    /// spelled out because the two characters most likely to reach here are
    /// invisible.
    #[cold]
    #[inline(never)]
    fn unexpected(&mut self, start: usize) {
        let shown = self.next_char();
        let span = self.span(start);
        self.templated("unexpected-character", span)
            .bind("character", shown.to_string())
            .bind("code_point", format!("{:04X}", shown as u32));
    }

    /// With nothing waiting above the token, a blank line before it is the
    /// token's own; with a run of comments above it, it is the gap between the
    /// run and the token, which is what makes a file header a header rather
    /// than a comment about the first declaration.
    #[cold]
    #[inline(never)]
    fn settle(&mut self, blank: bool, at: usize) {
        if self.run_empty() {
            self.hold_blank(blank);
        } else {
            self.detached = blank;
        }
        // Something is always held here: a run of comments, or the blank line
        // that made the caller's `gap` reach two.
        self.attach_trivia(at as u32);
    }

    /// The column `at` sits at, counting from zero.
    fn column(&self, at: usize) -> u32 {
        let line = self
            .slice(0, at)
            .rfind('\n')
            .map_or(0, |i| i.saturating_add(1));
        self.slice(line, at).chars().count() as u32
    }

    /// Whether a `///` line is waiting for the next token.
    fn docs_pending(&self) -> bool {
        self.docs.len() as u32 > self.pending_docs
    }

    /// Whether nothing of this token's trivia has been read yet, so a blank
    /// line here is the one above the whole run rather than one inside it.
    fn run_empty(&self) -> bool {
        self.pending_comments.is_empty() && !self.docs_pending()
    }

    /// A `//` comment from `start` to the end of its line. `blank` is whether
    /// a blank line sat above it, which is the token's when nothing of the run
    /// has been read yet and the comment's own paragraph break otherwise.
    fn line_comment(&mut self, start: usize, blank: bool) {
        let is_doc = self.peek_at(2) == b'/' && self.peek_at(3) != b'/';
        // `//!` documents the module rather than the declaration that
        // follows, which is the only comment form that attaches upward. It is
        // legal only before the first token; `check` reports one that appears
        // later, where a reader would take it for a `///` typo.
        let is_module_doc = self.peek_at(2) == b'!';
        self.pos = line_end(self.src, self.pos);
        let raw = self.slice(start, self.pos);
        if is_module_doc {
            let span = self.span(start);
            self.module_docs.push((doc_at(start, raw), span));
        } else if is_doc {
            if self.run_empty() {
                self.hold_blank(blank);
            }
            if !self.docs_pending() {
                self.pending_docs_blank = blank;
            }
            self.docs.push(doc_at(start, raw));
            self.has_trivia = true;
        } else {
            if self.run_empty() {
                self.hold_blank(blank);
            }
            let end = start.saturating_add(trimmed_end(raw).len());
            let column = self.column(start);
            self.pending_comments.push(Comment {
                at: Location {
                    start: start as u32,
                    end: end as u32,
                },
                blank_before: blank,
                column,
                offset: start as u32,
            });
            self.has_trivia = true;
        }
    }

    /// A `/* */` comment from `start`, nested ones included. Whether it
    /// spans a line break.
    fn block_comment(&mut self, start: usize, blank: bool) -> bool {
        self.pos = self.pos.saturating_add(2);
        let mut depth = 1usize;
        let mut broken = false;
        while self.pos < self.src.len() && depth > 0 {
            if self.peek() == b'/' && self.peek_at(1) == b'*' {
                depth = depth.saturating_add(1);
                self.pos = self.pos.saturating_add(2);
            } else if self.peek() == b'*' && self.peek_at(1) == b'/' {
                depth = depth.saturating_sub(1);
                self.pos = self.pos.saturating_add(2);
            } else {
                broken |= self.peek() == b'\n';
                self.pos = self.pos.saturating_add(1);
            }
        }
        if depth > 0 {
            let span = self.span(start);
            self.templated("unterminated-comment", span);
        }
        if self.run_empty() {
            self.hold_blank(blank);
        }

        let column = self.column(start);
        self.pending_comments.push(Comment {
            at: Location {
                start: start as u32,
                end: self.pos as u32,
            },
            blank_before: blank,
            column,
            offset: start as u32,
        });
        self.has_trivia = true;
        broken
    }

    fn number(&mut self, start: usize) -> (TokenKind, u32) {
        if let Some((value, end)) = plain_decimal(self.src, start) {
            self.pos = end;
            return self.int(u128::from(value));
        }
        // Radix prefixes. `0x`, `0o`, `0b` are integers only.
        if self.peek() == b'0' && matches!(self.peek_at(1), b'x' | b'X' | b'o' | b'O' | b'b' | b'B')
        {
            let radix_char = self.peek_at(1).to_ascii_lowercase();
            let radix: u32 = match radix_char {
                b'x' => 16,
                b'o' => 8,
                _ => 2,
            };
            self.pos = self.pos.saturating_add(2);
            let digits_start = self.pos;
            while self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                self.pos = self.pos.saturating_add(1);
            }
            let raw = self.slice(start, self.pos);
            let digits = without_underscores(self.slice(digits_start, self.pos));
            if digits.is_empty() {
                let span = self.span(start);
                self.templated("integer-missing-digits", span)
                    .bind("literal", raw);
                return self.int(0);
            }
            return match u128::from_str_radix(&digits, radix) {
                Ok(v) => self.int(v),
                Err(_) => {
                    let span = self.span(start);
                    if digits.chars().all(|c| c.is_digit(radix)) {
                        self.templated("integer-too-wide", span)
                            .bind("literal", raw);
                    } else {
                        self.templated("invalid-integer", span)
                            .bind("literal", raw)
                            .bind("radix", radix.to_string());
                    }
                    self.int(0)
                }
            };
        }

        while self.peek().is_ascii_digit() || self.peek() == b'_' {
            self.pos = self.pos.saturating_add(1);
        }

        // A FLOAT must begin with a digit, and `pair.0` must lex as three
        // tokens, so a `.` only continues the number when a digit follows it.
        let mut is_float = false;
        if self.peek() == b'.' && self.peek_at(1).is_ascii_digit() {
            is_float = true;
            self.pos = self.pos.saturating_add(1);
            while self.peek().is_ascii_digit() || self.peek() == b'_' {
                self.pos = self.pos.saturating_add(1);
            }
        }
        if matches!(self.peek(), b'e' | b'E') {
            let save = self.pos;
            self.pos = self.pos.saturating_add(1);
            if matches!(self.peek(), b'+' | b'-') {
                self.pos = self.pos.saturating_add(1);
            }
            if self.peek().is_ascii_digit() {
                is_float = true;
                while self.peek().is_ascii_digit() || self.peek() == b'_' {
                    self.pos = self.pos.saturating_add(1);
                }
            } else {
                self.pos = save;
            }
        }

        let raw = self.slice(start, self.pos);
        let clean = without_underscores(raw);
        if is_float {
            match clean.parse::<f64>() {
                Ok(v) if v.is_infinite() => {
                    let span = self.span(start);
                    self.templated("float-too-large", span).bind("literal", raw);
                    self.float(0.0)
                }
                Ok(v) => self.float(v),
                Err(_) => {
                    let span = self.span(start);
                    self.templated("invalid-float", span).bind("literal", raw);
                    self.float(0.0)
                }
            }
        } else {
            match clean.parse::<u128>() {
                Ok(v) => self.int(v),
                Err(_) => {
                    let span = self.span(start);
                    self.templated("integer-too-wide", span)
                        .bind("literal", raw);
                    self.int(0)
                }
            }
        }
    }

    /// The four bytes that end a run of ordinary string content. None of them
    /// can appear inside a multi-byte UTF-8 sequence, which is what lets the
    /// run be found by scanning bytes and copied without decoding.
    fn plain_str_byte(c: u8) -> bool {
        !matches!(c, b'"' | b'\\' | b'$' | b'\n')
    }

    /// Scans string body text, stopping at `"`, at an unescaped `${`, or at the
    /// line break that means the closing quote was never written.
    ///
    /// Returns how the run ended and where its text is, as `strs` holds it
    /// (see [`text_of`]). A run with no escape in it, which is most of them,
    /// is its range of the source, so its text is never copied: the copy was
    /// a write of every byte of every string into memory the tree keeps,
    /// which nothing had touched yet. A run with an escape is written onto
    /// the end of the cooked text.
    fn scan_str_body(&mut self) -> (StrEnd, (u32, u32)) {
        let start = self.pos;
        // `chunk` is the start of the run of source not yet copied, and
        // `cooked` where this text starts in the cooked text, once an escape
        // has made it differ from the source.
        let mut chunk = self.pos;
        let mut cooked = None;
        let (end, at) = loop {
            if self.pos >= self.src.len() {
                let span = Span::new(self.file, self.pos, self.pos);
                self.templated("unterminated-string", span);
                break (StrEnd::Unterminated, self.pos);
            }
            match self.peek() {
                b'"' => {
                    self.pos = self.pos.saturating_add(1);
                    break (StrEnd::Quote, self.pos.saturating_sub(1));
                }
                b'$' if self.peek_at(1) == b'{' => {
                    self.pos = self.pos.saturating_add(2);
                    break (StrEnd::Hole, self.pos.saturating_sub(2));
                }
                b'\\' => {
                    cooked.get_or_insert(self.tokens.cooked.len());
                    self.tokens.cooked.push_str(self.slice(chunk, self.pos));
                    let start = self.pos;
                    self.pos = self.pos.saturating_add(1);
                    // A backslash with nothing after it on its line escapes
                    // nothing: the string is open, and the next trip round
                    // says so at the line break or the end of the file.
                    if !self.at_line_end() {
                        if let Some(c) = self.escape(start) {
                            self.tokens.cooked.push(c);
                        }
                    }
                    chunk = self.pos;
                }
                b'\n' => {
                    let span = Span::new(self.file, self.pos, self.pos.saturating_add(1));
                    self.templated("unterminated-string", span);
                    break (StrEnd::Unterminated, self.pos);
                }
                _ => {
                    // A `$` with no `{` after it is content, so the first step
                    // is unconditional: without it this would stop on the same
                    // byte forever.
                    self.pos = plain_str_end(self.src, self.pos.saturating_add(1));
                }
            }
        };
        let (from, to) = match cooked {
            None => (start, at),
            Some(from) => {
                self.tokens.cooked.push_str(self.slice(chunk, at));
                let base = self.src.len();
                (
                    base.saturating_add(from),
                    base.saturating_add(self.tokens.cooked.len()),
                )
            }
        };
        let at = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        (end, (at(from), at(to)))
    }

    fn next_char(&mut self) -> char {
        let ch = self
            .text
            .get(self.pos..)
            .and_then(|s| s.chars().next())
            .unwrap_or('\0');
        self.pos = self.pos.saturating_add(ch.len_utf8());
        ch
    }

    /// Called with `self.pos` just past the backslash.
    fn escape(&mut self, start: usize) -> Option<char> {
        let c = self.bump();
        Some(match c {
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'0' => '\0',
            b'\\' => '\\',
            b'"' => '"',
            b'\'' => '\'',
            b'$' => '$',
            b'u' => {
                if self.peek() != b'{' {
                    let span = self.span(start);
                    self.templated("unbraced-unicode-escape", span);
                    return None;
                }
                self.pos = self.pos.saturating_add(1);
                let ds = self.pos;
                while self.peek().is_ascii_hexdigit() {
                    self.pos = self.pos.saturating_add(1);
                }
                let digits = self.slice(ds, self.pos).to_string();
                if self.peek() != b'}' {
                    let span = self.span(start);
                    self.templated("unterminated-unicode-escape", span);
                    return None;
                }
                self.pos = self.pos.saturating_add(1);
                match u32::from_str_radix(&digits, 16)
                    .ok()
                    .and_then(char::from_u32)
                {
                    Some(c) => c,
                    None => {
                        let span = self.span(start);
                        self.templated("invalid-unicode-escape", span)
                            .bind("digits", digits);
                        return None;
                    }
                }
            }
            _ => {
                // The whole character, so `\é` names `é` rather than its
                // first byte, and the next token starts on a boundary.
                self.pos = start.saturating_add(1);
                let shown = self.next_char().to_string();
                let span = self.span(start);
                self.templated("unknown-escape", span).bind("escape", shown);
                return None;
            }
        })
    }

    /// A string, or a template's head, as token `at`.
    fn string_or_template(&mut self, at: usize) -> (TokenKind, u32) {
        let quote = self.pos;
        self.pos = self.pos.saturating_add(1); // the opening quote
        let from = self.tokens.cooked.len();
        let (end, text) = self.scan_str_body();
        if end == StrEnd::Hole {
            self.holes.push(0);
            self.text(TokenKind::TemplateHead, text)
        } else if end == StrEnd::Unterminated && self.holes.last() == Some(&0) {
            self.quote_ends_the_template(quote, from, at)
        } else {
            self.mark(end, at);
            self.text(TokenKind::Str, text)
        }
    }

    /// `"${name"`: a quote straight inside a hole whose string runs to the
    /// end of its line ends the template instead, and the parser reports the
    /// hole's missing `}`. What reading the string wrote is taken back.
    #[cold]
    #[inline(never)]
    fn quote_ends_the_template(
        &mut self,
        quote: usize,
        from: usize,
        at: usize,
    ) -> (TokenKind, u32) {
        self.tokens.cooked.truncate(from);
        let read = self
            .errors
            .partition_point(|e| (e.span.start as usize) < quote);
        self.errors.truncate(read);
        self.pos = quote;
        self.resume_template(at)
    }

    /// Resumes template text after the `}` that closes a hole, as token `at`.
    fn resume_template(&mut self, at: usize) -> (TokenKind, u32) {
        let (end, text) = self.scan_str_body();
        if end == StrEnd::Hole {
            self.text(TokenKind::TemplateSpan, text)
        } else {
            self.mark(end, at);
            debug_assert_eq!(self.holes.last(), Some(&0));
            self.holes.pop();
            self.text(TokenKind::TemplateTail, text)
        }
    }

    /// Records token `at` as one the parser must not read a construct out
    /// of. Ascending by construction: tokens are read in source order, so
    /// [`Tokens::is_unterminated`] can binary-search.
    fn mark(&mut self, end: StrEnd, at: usize) {
        if end != StrEnd::Unterminated {
            return;
        }
        // A token index fits a `u32` the way a payload index does.
        self.tokens.unterminated.push(at as u32);
    }

    /// Whether `self.pos` is at a line break or the end of the file.
    fn at_line_end(&self) -> bool {
        self.pos >= self.src.len() || self.peek() == b'\n'
    }

    /// A character literal, as its scalar value.
    fn char_literal(&mut self, start: usize) -> u32 {
        self.pos = self.pos.saturating_add(1);
        let escaped = self.peek() == b'\\';
        if escaped {
            self.pos = self.pos.saturating_add(1);
        }
        // A quote with nothing after it on its line is open, and so is one
        // whose backslash has nothing after it to escape.
        if self.at_line_end() {
            let span = self.span(start);
            self.templated("unterminated-character", span);
            return 0;
        }
        let c = if escaped {
            self.escape(self.pos.saturating_sub(1)).unwrap_or('\0')
        } else {
            self.next_char()
        };
        if self.peek() != b'\'' {
            let span = self.span(start);
            self.templated("character-literal-length", span);
            // Recover by skipping to the closing quote if one is nearby.
            while self.pos < self.src.len() && self.peek() != b'\'' && self.peek() != b'\n' {
                self.pos = self.pos.saturating_add(1);
            }
        }
        if self.peek() == b'\'' {
            self.pos = self.pos.saturating_add(1);
        }
        c as u32
    }
}

/// A numeric literal's digits with the group separators taken out.
///
/// Borrowed when there are none, which is nearly every literal written: the
/// copy used to be made whether or not there was anything to take out.
fn without_underscores(s: &str) -> std::borrow::Cow<'_, str> {
    if s.contains('_') {
        std::borrow::Cow::Owned(s.chars().filter(|c| *c != '_').collect())
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// What a byte begins, for [`Lexer::run`]'s dispatch: one load and one jump
/// for every token, where a `match` on the byte tested the letters first and
/// then jumped.
#[derive(Clone, Copy)]
#[repr(u8)]
enum Class {
    Word,
    Blank,
    Newline,
    Slash,
    Nul,
    Digit,
    Quote,
    Apostrophe,
    LBrace,
    RBrace,
    /// A punctuator that is one byte whatever follows: [`one_byte`].
    One,
    Colon,
    Dot,
    Equals,
    Bang,
    Less,
    Greater,
    Amp,
    Pipe,
    Question,
    Other,
}

const CLASSES: [Class; 256] = {
    let mut table = [Class::Other; 256];
    let mut c = 0usize;
    while c < 256 {
        let class = match c as u8 {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => Class::Word,
            b' ' | b'\t' | b'\r' => Class::Blank,
            b'\n' => Class::Newline,
            b'/' => Class::Slash,
            0 => Class::Nul,
            b'0'..=b'9' => Class::Digit,
            b'"' => Class::Quote,
            b'\'' => Class::Apostrophe,
            b'{' => Class::LBrace,
            b'}' => Class::RBrace,
            b'(' | b')' | b'[' | b']' | b',' | b';' | b'@' | b'+' | b'-' | b'*' | b'%' | b'^'
            | b'~' => Class::One,
            b':' => Class::Colon,
            b'.' => Class::Dot,
            b'=' => Class::Equals,
            b'!' => Class::Bang,
            b'<' => Class::Less,
            b'>' => Class::Greater,
            b'&' => Class::Amp,
            b'|' => Class::Pipe,
            b'?' => Class::Question,
            _ => Class::Other,
        };
        if let Some((_, [entry, ..])) = table.split_at_mut_checked(c) {
            *entry = class;
        }
        c = c.wrapping_add(1);
    }
    table
};

#[inline]
fn class_of(c: u8) -> Class {
    CLASSES.get(usize::from(c)).copied().unwrap_or(Class::Other)
}

/// The punctuator a [`Class::One`] byte is: one load, where the `match` the
/// table is built from was a jump table.
#[inline]
fn one_byte(c: u8) -> TokenKind {
    ONE_BYTE
        .get(usize::from(c))
        .copied()
        .unwrap_or(TokenKind::Tilde)
}

const ONE_BYTE: [TokenKind; 256] = {
    use TokenKind::*;
    let mut table = [Tilde; 256];
    let mut c = 0usize;
    while c < 256 {
        let kind = match c as u8 {
            b'(' => LParen,
            b')' => RParen,
            b'[' => LBracket,
            b']' => RBracket,
            b',' => Comma,
            b';' => Semi,
            b'@' => At,
            b'+' => Plus,
            b'-' => Minus,
            b'*' => Star,
            b'%' => Percent,
            b'^' => Caret,
            _ => Tilde,
        };
        if let Some((_, [entry, ..])) = table.split_at_mut_checked(c) {
            *entry = kind;
        }
        c = c.wrapping_add(1);
    }
    table
};

/// Append a token with no payload: a word or a punctuator, nine tokens in ten.
#[inline]
fn push_plain(records: &mut Vec<Record>, kind: TokenKind, start: usize, end: usize) {
    let loc = Location {
        start: start as u32,
        end: end as u32,
    };
    push_record(records, loc, kind, 0);
}

/// Append a token with a payload, putting one too wide for the record in
/// [`Tokens::wide`].
#[inline]
fn push_paid(
    records: &mut Vec<Record>,
    wide: &mut Vec<(u32, u32)>,
    kind: TokenKind,
    pay: u32,
    loc: Location,
) {
    let mut word = pay;
    if pay >= WIDE {
        wide.push((records.len() as u32, pay));
        word = WIDE;
    }
    push_record(records, loc, kind, word);
}

/// `records.push(..)`, written so the lexer's buffer stays in registers.
///
/// `Vec::push` grows the buffer through a call that takes its address, so
/// the compiler keeps the whole `Vec` in memory and reloads its pointer and
/// capacity at every token. Here the buffer only leaves by value, to
/// [`grown`].
#[inline]
fn push_record(records: &mut Vec<Record>, loc: Location, kind: TokenKind, word: u32) {
    loop {
        let len = records.len();
        if let Some(slot) = records.spare_capacity_mut().first_mut() {
            let [a, b, c, _] = word.to_le_bytes();
            // `kind` then `pay`, in memory order: one store rather than four.
            let tail = u32::from_ne_bytes([kind as u8, a, b, c]);
            let at = slot.as_mut_ptr();
            // SAFETY: `at` is the spare slot at `len`, valid for writes of a
            // whole `Record`. `loc` is written as itself. The four bytes from
            // offset 8 are `kind` and `pay` (asserted beside `Record`), and
            // offset 8 of a 4-aligned record is 4-aligned; the first byte is
            // `kind as u8`, a valid `TokenKind`. So the record is initialized,
            // the first `len + 1` are, and `len + 1` is within the capacity,
            // or there would have been no slot.
            unsafe {
                std::ptr::addr_of_mut!((*at).loc).write(loc);
                at.cast::<u8>()
                    .add(std::mem::offset_of!(Record, kind))
                    .cast::<u32>()
                    .write(tail);
                records.set_len(len.wrapping_add(1));
            }
            return;
        }
        *records = grown(std::mem::take(records));
    }
}

/// `records` with room for at least one more.
#[cold]
#[inline(never)]
fn grown(mut records: Vec<Record>) -> Vec<Record> {
    records.reserve(1);
    records
}

/// The byte at `at`, or 0 past the end.
#[inline]
fn byte_at(src: &[u8], at: usize) -> u8 {
    src.get(at).copied().unwrap_or(0)
}

/// A punctuator that is `two` when `next` follows its first byte at `*pos`,
/// with `*pos` stepped onto that second byte, and `one` otherwise.
#[inline]
fn pair(src: &[u8], pos: &mut usize, next: u8, two: TokenKind, one: TokenKind) -> TokenKind {
    if byte_at(src, pos.wrapping_add(1)) == next {
        wide(pos, two)
    } else {
        one
    }
}

/// A two-byte punctuator: step over the first byte, and the caller steps over
/// the second as it would over a one-byte one.
#[inline]
fn wide(pos: &mut usize, kind: TokenKind) -> TokenKind {
    *pos = pos.wrapping_add(1);
    kind
}

/// Eight copies of a byte, one per lane of a `u64`.
const fn lanes(b: u8) -> u64 {
    (b as u64).wrapping_mul(0x0101_0101_0101_0101)
}

const HIGH: u64 = lanes(0x80);

/// How long the word starting at `start` is, and its first eight bytes as
/// one integer, zero above the last: the key [`Word::of`] looks it up by.
/// The byte at `start` begins a word, so it is at least one long.
///
/// Most words are short, so the bytes after the first are tested one at a
/// time against [`IDENT_CONTINUE`], inside the eight-byte load the key comes
/// from.
#[inline]
fn scan_word(src: &[u8], start: usize) -> (usize, u64) {
    let Some(chunk) = src.get(start..).and_then(|rest| rest.first_chunk::<8>()) else {
        return scan_word_at_the_end(src, start);
    };
    let mut len = 1usize;
    while let Some(&c) = chunk.get(len) {
        if !is_ident_continue(c) {
            let key = u64::from_le_bytes(*chunk) & (1u64 << len.wrapping_mul(8)).wrapping_sub(1);
            return (len, key);
        }
        len = len.wrapping_add(1);
    }
    let mut at = start.wrapping_add(8);
    while src.get(at).is_some_and(|c| is_ident_continue(*c)) {
        at = at.wrapping_add(1);
    }
    (at.wrapping_sub(start), u64::from_le_bytes(*chunk))
}

/// [`scan_word`] in the last eight bytes of the file.
#[cold]
fn scan_word_at_the_end(src: &[u8], start: usize) -> (usize, u64) {
    let mut at = start.wrapping_add(1);
    while src.get(at).is_some_and(|c| is_ident_continue(*c)) {
        at = at.wrapping_add(1);
    }
    (
        at.wrapping_sub(start),
        word_key(src.get(start..at).unwrap_or(&[])),
    )
}

/// The integer literal at `start` and where it ends, when it is the common
/// kind: at most nineteen decimal digits, which a `u64` holds, and nothing
/// after them that would make it something else. Read in the one pass that
/// finds its end. `None` sends it to [`Lexer::number`]'s general path.
#[inline]
fn plain_decimal(src: &[u8], start: usize) -> Option<(u64, usize)> {
    let mut value = 0u64;
    let mut at = start;
    while let Some(d) = src.get(at).filter(|c| c.is_ascii_digit()) {
        if at.wrapping_sub(start) == 19 {
            return None;
        }
        value = value
            .wrapping_mul(10)
            .wrapping_add(u64::from(d.wrapping_sub(b'0')));
        at = at.wrapping_add(1);
    }
    // A separator, a fraction, an exponent or a radix prefix: the general path.
    match byte_at(src, at) {
        b'_' | b'.' | b'e' | b'E' | b'x' | b'X' | b'o' | b'O' | b'b' | b'B' => None,
        _ => Some((value, at)),
    }
}

/// Where the run of ordinary string content from `at` ends: at the first
/// `"`, `\`, `$` or line break, eight bytes at a time. None of the four can
/// be part of a longer UTF-8 sequence.
#[inline]
fn plain_str_end(src: &[u8], at: usize) -> usize {
    let mut at = at;
    while let Some(chunk) = src.get(at..).and_then(|rest| rest.first_chunk::<8>()) {
        let w = u64::from_le_bytes(*chunk);
        let stops = (*b"\"\\$\n")
            .map(|b| {
                let x = w ^ lanes(b);
                x.wrapping_sub(lanes(1)) & !x & HIGH
            })
            .iter()
            .fold(0, |all, one| all | one);
        // A borrow only ever marks a lane above a true match, in the same
        // test, so the lowest mark of all four is the first stop.
        if stops != 0 {
            return at.wrapping_add((stops.trailing_zeros() / 8) as usize);
        }
        at = at.wrapping_add(8);
    }
    while src.get(at).is_some_and(|c| Lexer::plain_str_byte(*c)) {
        at = at.wrapping_add(1);
    }
    at
}

/// Where the line that `at` is on ends: the next line break, or the end of
/// the file. Eight bytes at a time; a line break is never part of a longer
/// UTF-8 sequence, so a byte search finds what a `char` search would.
#[inline]
fn line_end(src: &[u8], at: usize) -> usize {
    let mut at = at;
    while let Some(chunk) = src.get(at..).and_then(|rest| rest.first_chunk::<8>()) {
        let x = u64::from_le_bytes(*chunk) ^ lanes(b'\n');
        // The lowest lane that was a line break; a borrow only ever marks a
        // lane above one, so the lowest mark is exact.
        let breaks = x.wrapping_sub(lanes(1)) & !x & HIGH;
        if breaks != 0 {
            return at.wrapping_add((breaks.trailing_zeros() / 8) as usize);
        }
        at = at.wrapping_add(8);
    }
    while src.get(at).is_some_and(|c| *c != b'\n') {
        at = at.wrapping_add(1);
    }
    at
}

/// `s` without its trailing whitespace, as `str::trim_end` gives it. A line
/// almost always ends in an ASCII character that is not a blank, and then
/// there is nothing to decode.
#[inline]
fn trimmed_end(s: &str) -> &str {
    match s.as_bytes().last() {
        Some(&c) if c.is_ascii() && !c.is_ascii_whitespace() && c != 0x0b => s,
        _ => s.trim_end(),
    }
}

/// Where the run of spaces, tabs and carriage returns from `at` ends. Spaces
/// are stepped over eight at a time, since an indentation is mostly them.
#[inline]
fn blanks(src: &[u8], at: usize) -> usize {
    let mut at = at;
    while let Some(chunk) = src.get(at..).and_then(|rest| rest.first_chunk::<8>()) {
        let other = u64::from_le_bytes(*chunk) ^ lanes(b' ');
        if other != 0 {
            at = at.wrapping_add((other.trailing_zeros() / 8) as usize);
            break;
        }
        at = at.wrapping_add(8);
    }
    while matches!(src.get(at), Some(b' ' | b'\t' | b'\r')) {
        at = at.wrapping_add(1);
    }
    at
}

/// Which bytes continue a word: a letter, a digit, or `_`. One load per byte
/// of every identifier in the file, against the three range tests and an
/// equality a predicate makes. Which bytes *start* one is an arm of
/// [`Lexer::run`]'s `match`.
const IDENT_CONTINUE: [bool; 256] = {
    let mut table = [false; 256];
    let mut c = 0usize;
    while c < 256 {
        let b = c as u8;
        if let Some((_, [entry, ..])) = table.split_at_mut_checked(c) {
            *entry = b == b'_' || b.is_ascii_alphanumeric();
        }
        c = c.wrapping_add(1);
    }
    table
};

fn is_ident_continue(c: u8) -> bool {
    IDENT_CONTINUE.get(usize::from(c)).copied().unwrap_or(false)
}

#[cfg(test)]
mod keyword_tests {
    use super::Keyword;

    /// `ALL` must list every variant. `text` matches exhaustively, so the
    /// compiler catches a missing variant there; this catches a variant that
    /// exists but was left out of `ALL`.
    #[test]
    fn all_lists_every_keyword() {
        let mut texts: Vec<&str> = Keyword::ALL.iter().map(|k| k.text()).collect();
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), Keyword::ALL.len(), "`ALL` repeats a keyword");
        // `self` and `Self` differ only in case, so the count is the guard.
        assert_eq!(
            Keyword::ALL.len(),
            34,
            "a keyword was added without updating `ALL`"
        );
    }

    /// The lexer finds a keyword through its own table, [`super::WORDS`], so
    /// each keyword has to be in it and lex to its own kind.
    #[test]
    fn every_keyword_lexes_as_itself() {
        // Alone, and with enough after it that the key is read eight bytes at
        // a time; and one letter longer, which is an identifier.
        for k in Keyword::ALL {
            for text in [k.text().to_string(), format!("{} padding", k.text())] {
                let l = super::lex(&text, crate::diagnostics::FileId(0));
                assert_eq!(l.tokens.kind(0), super::TokenKind::of_keyword(*k), "{text}");
            }
            let longer = format!("{}x padding", k.text());
            let l = super::lex(&longer, crate::diagnostics::FileId(0));
            assert_eq!(l.tokens.kind(0), super::TokenKind::Ident, "{longer}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lines of code the lexer counts are the lines its tokens touch, as
    /// a search of each token's lines finds them: comments over several
    /// lines, a last line with no line break, and a text with no token.
    #[test]
    fn code_lines_are_the_lines_a_token_touches() {
        let searched = |text: &str| {
            let l = lex(text, FileId(0));
            let starts: Vec<usize> = std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            let line_of = |at: usize| starts.partition_point(|&s| s <= at) - 1;
            let mut code = vec![false; starts.len()];
            for i in 0..l.tokens.len() {
                let at = l.tokens.loc(i);
                if at.start < at.end {
                    code[line_of(at.start as usize)..=line_of(at.end as usize - 1)].fill(true);
                }
            }
            (l.code_lines as usize, code.iter().filter(|&&c| c).count())
        };
        for text in [
            "",
            "\n\n",
            "let a = 1\n\n// note\nlet s = \"x\"\n  \nb\n",
            "a /* one\ntwo */ b\nc",
            "/* one\ntwo */\n/* three */ d\n",
            "a /* one */ b /* two\n\n*/\n",
            "a /* /* nested\n */ still\n */ b\r\nc\r\n",
            "let s = \"open\nx\n",
            "/// doc\nfn f() {}\n//! late\n",
        ] {
            let (counted, wanted) = searched(text);
            assert_eq!(counted, wanted, "{text:?}");
        }
    }

    /// `punctuation` reported the byte it had bumped past, and every character
    /// outside ASCII is more than one byte — so a stray `×`, an emoji, or a
    /// non-breaking space out of a word processor panicked the lexer on a
    /// `String` index that was not a character boundary. The message names the
    /// code point because the two most likely to arrive are invisible.
    #[test]
    fn a_character_outside_ascii_is_one_diagnostic_naming_it() {
        for (text, wanted) in [
            ("5 × 3", "`×` (U+00D7)"),
            ("🙂", "`🙂` (U+1F642)"),
            ("a\u{a0}b", "(U+00A0)"),
            ("\u{0}", "(U+0000)"),
            ("\u{200f}", "(U+200F)"),
        ] {
            let l = lex(text, FileId(0));
            let messages: Vec<&str> = l.errors.iter().map(|e| e.message.as_str()).collect();
            assert!(
                messages.iter().any(|m| m.contains(wanted)),
                "lexing {text:?} said {messages:?}, not {wanted}"
            );
        }
    }

    /// Every offset the lexer slices at has to be one it walked to. A file made
    /// only of characters it does not recognise is where that stopped being
    /// true.
    #[test]
    fn a_file_of_nothing_but_unrecognised_characters_lexes() {
        let text = "×÷≠🙂\u{a0}\u{200f}—“”";
        let l = lex(text, FileId(0));
        assert_eq!(l.errors.len(), text.chars().count(), "one per character");
        assert_eq!(l.tokens.tokens().last(), Some(Token::Eof));
    }

    fn tokens(src: &str) -> Vec<Token<'_>> {
        let l = lex(src, FileId(0));
        assert!(l.errors.is_empty(), "unexpected errors: {:?}", l.errors);
        l.tokens.tokens().collect()
    }

    /// A payload too wide for a record's three bytes goes to the side table
    /// and comes back whole, and its neighbours are not disturbed.
    #[test]
    fn a_payload_past_three_bytes_comes_back_whole() {
        let mut t = Tokens::new("", FileId(0));
        let at = Location { start: 0, end: 0 };
        t.push(TokenKind::Int, 7, at);
        t.push(TokenKind::Int, super::WIDE, at);
        t.push(TokenKind::Int, u32::MAX, at);
        t.push(TokenKind::Char, 0x1F642, at);
        assert_eq!(
            [t.pay(0), t.pay(1), t.pay(2)],
            [7, super::WIDE as usize, u32::MAX as usize]
        );
        assert_eq!(t.ch(3), '🙂');
    }

    #[test]
    fn tuple_access_is_three_tokens() {
        // `pair.0` must not lex as IDENT FLOAT — this is why a float literal
        // has to begin with a digit.
        assert_eq!(
            tokens("pair.0"),
            vec![
                Token::Ident("pair"),
                Token::Punctuation(Punctuation::Dot),
                Token::Int(0),
                Token::Eof
            ]
        );
    }

    #[test]
    fn nested_generics_close_with_two_gt() {
        let t = tokens("Foo<Bar<Int>>");
        let shifted = [
            Token::Punctuation(Punctuation::Gt),
            Token::Punctuation(Punctuation::Gt),
        ];
        assert_eq!(t[t.len() - 3..t.len() - 1], shifted);
    }

    #[test]
    fn the_known_wart_still_lexes_as_documented() {
        // `Foo<Bar<Int>>= x` lexes `>` `>=`. Documented in grammar.ebnf.
        let t = tokens("Foo<Bar<Int>>= x");
        assert!(t.contains(&Token::Punctuation(Punctuation::GtEq)));
    }

    #[test]
    fn block_comments_nest() {
        assert_eq!(
            tokens("/* a /* b */ c */ x"),
            vec![Token::Ident("x"), Token::Eof]
        );
    }

    #[test]
    fn template_holes_track_brace_depth() {
        // The `}` closing the block inside the hole must not end the template.
        let t = tokens(r#""a${ { let x = 1; x } }b""#);
        assert_eq!(t[0], Token::TemplateHead("a".into()));
        assert_eq!(t[t.len() - 2], Token::TemplateTail("b".into()));
    }

    /// A `}` that closes nothing used to clamp a counter with `saturating_sub`,
    /// leaving the counter and the stack of open interpolations describing two
    /// different nestings. There is no counter now — the depth is the stack's
    /// length — so an unbalanced `}` is a `pop` that finds nothing, and the
    /// template after it still lexes as a template.
    #[test]
    fn an_unbalanced_brace_does_not_derail_a_later_template() {
        let t = tokens(r#"} { let s = "a${x}b"; }"#);
        assert!(
            t.contains(&Token::TemplateHead("a".into())),
            "the template head was swallowed: {t:?}"
        );
        assert!(
            t.contains(&Token::TemplateTail("b".into())),
            "the template never ended: {t:?}"
        );
        assert_eq!(t.last(), Some(&Token::Eof));
    }

    #[test]
    fn multiple_holes() {
        let t = tokens(r#""${a}m${b}s""#);
        assert_eq!(t[0], Token::TemplateHead("".into()));
        assert_eq!(t[2], Token::TemplateSpan("m".into()));
        assert_eq!(t[4], Token::TemplateTail("s".into()));
    }

    #[test]
    fn escaped_dollar_is_not_a_hole() {
        assert_eq!(
            tokens(r#""\$19.05""#),
            vec![Token::Str("$19.05".into()), Token::Eof]
        );
    }

    #[test]
    fn radix_and_separators() {
        assert_eq!(tokens("0xFF"), vec![Token::Int(255), Token::Eof]);
        assert_eq!(tokens("0o755"), vec![Token::Int(0o755), Token::Eof]);
        assert_eq!(
            tokens("0b1010_0110"),
            vec![Token::Int(0b1010_0110), Token::Eof]
        );
        assert_eq!(tokens("1_000_000"), vec![Token::Int(1_000_000), Token::Eof]);
    }

    #[test]
    fn floats_need_a_leading_digit() {
        assert_eq!(tokens("1.0e-9"), vec![Token::Float(1.0e-9), Token::Eof]);
        assert_eq!(tokens("6.02e23"), vec![Token::Float(6.02e23), Token::Eof]);
    }

    #[test]
    fn reserved_words_are_rejected() {
        let l = lex("let while = 1;", FileId(0));
        assert!(l.errors.iter().any(|e| e.message.contains("reserved")));
    }

    #[test]
    fn underscore_is_its_own_token() {
        assert_eq!(
            tokens("_"),
            vec![Token::Punctuation(Punctuation::Underscore), Token::Eof]
        );
        assert_eq!(tokens("_x"), vec![Token::Ident("_x"), Token::Eof]);
    }

    #[test]
    fn no_question_dot_token() {
        assert_eq!(
            tokens("x?.f"),
            vec![
                Token::Ident("x"),
                Token::Punctuation(Punctuation::Question),
                Token::Punctuation(Punctuation::Dot),
                Token::Ident("f"),
                Token::Eof
            ]
        );
    }

    /// `program_text` the plain way: one token at a time, every byte pushed.
    fn spelled_one_token_at_a_time(text: &str) -> Vec<u8> {
        let lexed = lex(text, FileId::NONE);
        let (tokens, src) = (&lexed.tokens, text.as_bytes());
        let mut out = Vec::new();
        let mut module_docs = lexed.module_docs.iter().peekable();
        let mut previous_end = 0usize;
        for i in 0..tokens.len() {
            let (kind, loc) = (tokens.kind(i), tokens.loc(i));
            let (start, end) = (loc.start as usize, loc.end as usize);
            while let Some((at, _)) = module_docs.next_if(|(_, span)| span.start <= loc.start) {
                out.extend_from_slice(format!("\0//!{i}:{}\n", lexed.doc(*at)).as_bytes());
            }
            let gap = src.get(previous_end..start).unwrap_or(&[]);
            let broken = i == 0 || kind == TokenKind::Eof || gap.contains(&b'\n');
            out.extend_from_slice(&[if broken { b'\n' } else { b' ' }, kind as u8]);
            previous_end = end;
            if kind as u8 > TokenKind::Eof as u8 {
                continue;
            }
            let spelling = src.get(start..end).unwrap_or(&[]);
            let mut len = spelling.len();
            while len >= 0x80 {
                out.push((len as u8) | 0x80);
                len >>= 7;
            }
            out.push(len as u8);
            out.extend_from_slice(spelling);
        }
        for (at, _) in module_docs {
            out.extend_from_slice(format!("\0//!end:{}\n", lexed.doc(*at)).as_bytes());
        }
        out
    }

    /// `program_text` buffers its writes and copies short spellings in fixed
    /// windows, so it is checked against the plain spelling on the cases
    /// where those differ: spellings of 16 bytes and either side, of 128
    /// bytes and more, a short one ending the file, more than one buffer's
    /// worth, doc lines, and `//!` lines before and after the first item.
    #[test]
    fn program_text_spells_what_one_token_at_a_time_spells() {
        let long = "x".repeat(200);
        let many = "let a = b + c\n".repeat(200);
        let cases = [
            String::new(),
            "x".to_string(),
            "abcdefghijklmnop q abcdefghijklmnopq abcdefghijklmno".to_string(),
            format!("let {long} = \"{long}\"\nlet y = {long}"),
            "//! Module.\n\n/// Doc.\n/// More.\nlet a = 1\n//! Late.\nlet b = 2 // note\n"
                .to_string(),
            format!("/// Doc.\nfn f() {{\n{many}}}\n//! After."),
            format!("{many}\n\n   a\t b  \n\n"),
        ];
        for text in &cases {
            let mut out = vec![7];
            assert!(program_text(text, &mut out), "{text:?} lexes");
            let mut wanted = vec![7];
            wanted.extend(spelled_one_token_at_a_time(text));
            assert_eq!(out, wanted, "{text:?}");
        }
    }

    /// A token's kind, spelling, line and column.
    type Located<'a> = (TokenKind, &'a str, usize, usize);

    /// Each token's kind, spelling, line and column, and each `//!` line. The
    /// end of the file is left out: what follows the last token on its line
    /// moves it, and nothing a program does names it.
    fn located_tokens(text: &str) -> (Vec<Located<'_>>, Vec<&str>) {
        let lexed = lex(text, FileId::NONE);
        assert!(lexed.errors.is_empty(), "{text:?} lexes");
        let tokens = (0..lexed.tokens.len())
            .filter(|&i| lexed.tokens.kind(i) != TokenKind::Eof)
            .map(|i| {
                let start = lexed.tokens.loc(i).start as usize;
                let before = text.get(..start).unwrap_or("");
                let line = before.matches('\n').count();
                let column = before.rsplit('\n').next().map_or(0, str::len);
                (lexed.tokens.kind(i), lexed.tokens.text(i), line, column)
            })
            .collect();
        let docs = (lexed.module_docs.iter())
            .map(|(at, _)| lexed.doc(*at))
            .collect();
        (tokens, docs)
    }

    /// `located_text` leaves out only what no token, no token's line and
    /// column, and no `//!` line depends on: what it keeps lexes to the same
    /// of each. Comment edits leave it alone; a token that moves changes it.
    #[test]
    fn located_text_keeps_every_token_where_it_was() {
        let located = |text: &str| {
            let mut out = Vec::new();
            assert!(located_text(text, &mut out), "{text:?} lexes");
            String::from_utf8(out).unwrap()
        };
        let cases = [
            "",
            "x",
            "//! Module.\n\n/// Doc.\nlet a = 1 // note   \n//! Late.\nlet b = 2\t \n",
            "let s = \"// not a comment\" // one\nlet t = \"${u // v\n}\"\n",
            "/* a\n   b */ x /* c */ y   \r\n  z // end",
            "fn f() {\n    // inside\n    1 + /* mid */ 2   \n}\n\n\n   ",
            "let c = ' '\nlet d = '/'// e\n////// many\n",
        ];
        for text in cases {
            let kept = located(text);
            assert_eq!(
                located_tokens(&kept),
                located_tokens(text),
                "{text:?} as {kept:?}"
            );
        }
        let base = "/// Doc.\nfn f(): Int {\n    1 + 2\n}\n";
        for edited in [
            "/// Another doc, and longer.\nfn f(): Int {\n    1 + 2\n}\n",
            "// Plain.\nfn f(): Int { // here\n    1 + 2   \n}\n",
        ] {
            assert_eq!(located(edited), located(base), "{edited:?}");
        }
        for moved in [
            "/// Doc.\nfn f(): Int {\n     1 + 2\n}\n",
            "/// Doc.\n\nfn f(): Int {\n    1 + 2\n}\n",
            "/// Doc.\nfn f(): Int {\n    1 /* x */ + 2\n}\n",
            "//! Doc.\nfn f(): Int {\n    1 + 2\n}\n",
        ] {
            assert_ne!(located(moved), located(base), "{moved:?}");
        }
    }
}

/// Where a doc line's text is: what [`doc_body`] keeps of the comment `raw`,
/// written at `start`, as a location rather than a copy.
fn doc_at(start: usize, raw: &str) -> Location {
    let after = raw.get(3..).unwrap_or("");
    let body = after.strip_prefix(' ').unwrap_or(after);
    let from = start.saturating_add(raw.len().saturating_sub(body.len()));
    let to = from.saturating_add(trimmed_end(body).len());
    Location {
        start: from as u32,
        end: to as u32,
    }
}

/// The text of a `///` or `//!` line, after the marker.
///
/// One leading space is the separator between the marker and the prose and
/// comes off; everything after that is content. Trimming further would be
/// wrong: a fenced code block inside a doc comment is indented relative to the
/// fence, and `trim()` — which this used to do — flattened it, so an example
/// with a nested block came out unparseable.
pub fn doc_body(after_marker: &str) -> String {
    let s = after_marker.strip_prefix(' ').unwrap_or(after_marker);
    s.trim_end().to_string()
}
