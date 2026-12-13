use std::fmt::Write;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const TOKENS: i64 = 10_000_000;
const KEYWORDS: [&str; 7] = ["if", "else", "while", "for", "return", "let", "fn"];
const OPS: [&str; 29] = [
    "==", "!=", "<=", ">=", "&&", "||", "->", "+=", "-=", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "(",
    ")", "{", "}", "[", "]", ";", ",", ".",
];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Ident,
    Keyword,
    Int,
    Str,
    Comment,
    Op,
}
const KIND_NAMES: [&str; 6] = ["ident", "keyword", "int", "string", "comment", "op"];

struct Token {
    kind: Kind,
    start: u32,
    len: u32,
}

fn word(rng: &mut Rng, s: &mut String) {
    let n = 1 + rng.next() % 8;
    for _ in 0..n {
        s.push((b'a' + (rng.next() % 26) as u8) as char);
    }
}

fn is_alpha(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn tokenize(s: &[u8]) -> Vec<Token> {
    let n = s.len();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < n {
        let c = s[i];
        if c == b' ' || c == b'\n' || c == b'\t' {
            i += 1;
            continue;
        }
        let start = i;
        let kind = if is_alpha(c) {
            while i < n && (is_alpha(s[i]) || s[i].is_ascii_digit()) {
                i += 1;
            }
            if KEYWORDS.iter().any(|k| k.as_bytes() == &s[start..i]) { Kind::Keyword } else { Kind::Ident }
        } else if c.is_ascii_digit() {
            while i < n && s[i].is_ascii_digit() {
                i += 1;
            }
            Kind::Int
        } else if c == b'"' {
            i += 1;
            while s[i] != b'"' {
                i += if s[i] == b'\\' { 2 } else { 1 };
            }
            i += 1;
            Kind::Str
        } else if c == b'/' && i + 1 < n && s[i + 1] == b'/' {
            while i < n && s[i] != b'\n' {
                i += 1;
            }
            Kind::Comment
        } else {
            i += 1;
            if i < n {
                let d = s[i];
                if (d == b'=' && matches!(c, b'=' | b'!' | b'<' | b'>' | b'+' | b'-'))
                    || (c == b'&' && d == b'&')
                    || (c == b'|' && d == b'|')
                    || (c == b'-' && d == b'>')
                {
                    i += 1;
                }
            }
            Kind::Op
        };
        toks.push(Token { kind, start: start as u32, len: (i - start) as u32 });
    }
    toks
}

fn main() {
    let mut rng = Rng(42);
    let mut src = String::new();
    for _ in 0..TOKENS {
        let r = rng.next() % 100;
        if r < 30 {
            let n = 1 + rng.next() % 10;
            src.push((b'a' + (rng.next() % 26) as u8) as char);
            for _ in 1..n {
                let c = rng.next() % 38;
                src.push(if c < 26 {
                    (b'a' + c as u8) as char
                } else if c < 36 {
                    (b'0' + (c - 26) as u8) as char
                } else {
                    '_'
                });
            }
        } else if r < 40 {
            src.push_str(KEYWORDS[(rng.next() % 7) as usize]);
        } else if r < 55 {
            write!(src, "{}", rng.next() % 100000).unwrap();
        } else if r < 60 {
            src.push('"');
            word(&mut rng, &mut src);
            if rng.next() % 4 == 0 {
                src.push_str("\\\"");
            }
            src.push(' ');
            word(&mut rng, &mut src);
            src.push('"');
        } else if r < 62 {
            src.push_str("// ");
            word(&mut rng, &mut src);
            src.push(' ');
            word(&mut rng, &mut src);
            src.push('\n');
        } else {
            src.push_str(OPS[(rng.next() % 29) as usize]);
        }
        src.push(if rng.next() % 10 == 0 { '\n' } else { ' ' });
    }

    let s = src.as_bytes();
    let toks = tokenize(s);
    let mut counts = [0i64; 6];
    let (mut int_sum, mut ident_bytes, mut two_char_ops) = (0i64, 0i64, 0i64);
    for t in &toks {
        counts[t.kind as usize] += 1;
        match t.kind {
            Kind::Int => {
                int_sum += s[t.start as usize..(t.start + t.len) as usize]
                    .iter()
                    .fold(0i64, |v, &d| v * 10 + (d - b'0') as i64)
            }
            Kind::Ident => ident_bytes += t.len as i64,
            Kind::Op if t.len == 2 => two_char_ops += 1,
            _ => {}
        }
    }
    println!("bytes {} tokens {}", s.len(), toks.len());
    for (name, c) in KIND_NAMES.iter().zip(counts) {
        println!("{name} {c}");
    }
    println!("int_sum {int_sum} ident_bytes {ident_bytes} two_char_ops {two_char_ops}");
}
