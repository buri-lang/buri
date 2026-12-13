const SOURCE: &str = "let total = 0;\nlet i = 1;\nwhile (i < 300000) {\n  let x = i;\n  let steps = 0;\n  while (x != 1) {\n    if (x % 2 == 0) { x = x / 2; } else { x = 3 * x + 1; }\n    steps = steps + 1;\n  }\n  total = total + steps;\n  i = i + 1;\n}\nprint total;\nlet count = 0;\nlet n = 2;\nwhile (n < 40000) {\n  let d = 2;\n  let prime = 1;\n  while (d * d <= n && prime) {\n    if (n % d == 0) { prime = 0; }\n    d = d + 1;\n  }\n  count = count + prime;\n  n = n + 1;\n}\nprint count;\nprint -(total - count) * 2 + (7 > 3 || 0);\n";

#[derive(Clone, Copy, PartialEq)]
enum Tok<'a> {
    Num(i64),
    Ident(&'a str),
    Punct(&'a str),
    Eof,
}

fn lex(src: &str) -> Vec<Tok<'_>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i == b.len() {
            out.push(Tok::Eof);
            return out;
        }
        let start = i;
        if b[i].is_ascii_digit() {
            let mut v = 0i64;
            while i < b.len() && b[i].is_ascii_digit() {
                v = v * 10 + (b[i] - b'0') as i64;
                i += 1;
            }
            out.push(Tok::Num(v));
        } else if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(&src[start..i]));
        } else {
            let two = ["==", "!=", "<=", ">=", "&&", "||"];
            i += if i + 1 < b.len() && two.contains(&&src[i..i + 2]) { 2 } else { 1 };
            out.push(Tok::Punct(&src[start..i]));
        }
    }
}

#[derive(Clone, Copy)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

enum Expr {
    Num(i64),
    Var(usize),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
}

enum Stmt {
    Assign(usize, Expr),
    While(Expr, Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Print(Expr),
}

const LEVELS: [&[(&str, Op)]; 6] = [
    &[("||", Op::Or)],
    &[("&&", Op::And)],
    &[("==", Op::Eq), ("!=", Op::Ne)],
    &[("<", Op::Lt), ("<=", Op::Le), (">", Op::Gt), (">=", Op::Ge)],
    &[("+", Op::Add), ("-", Op::Sub)],
    &[("*", Op::Mul), ("/", Op::Div), ("%", Op::Mod)],
];

struct Parser<'a> {
    toks: Vec<Tok<'a>>,
    pos: usize,
    names: Vec<&'a str>,
}

impl<'a> Parser<'a> {
    fn is(&self, text: &str) -> bool {
        matches!(self.toks[self.pos], Tok::Ident(s) | Tok::Punct(s) if s == text)
    }
    fn expect(&mut self, text: &str) {
        assert!(self.is(text), "expected {text}");
        self.pos += 1;
    }
    fn slot_of(&mut self, name: &'a str) -> usize {
        match self.names.iter().position(|&n| n == name) {
            Some(i) => i,
            None => {
                self.names.push(name);
                self.names.len() - 1
            }
        }
    }
    fn primary(&mut self) -> Expr {
        match self.toks[self.pos] {
            Tok::Num(v) => {
                self.pos += 1;
                Expr::Num(v)
            }
            Tok::Ident(name) => {
                self.pos += 1;
                Expr::Var(self.slot_of(name))
            }
            _ => {
                self.expect("(");
                let e = self.expr();
                self.expect(")");
                e
            }
        }
    }
    fn unary(&mut self) -> Expr {
        if self.is("-") {
            self.pos += 1;
            Expr::Neg(Box::new(self.unary()))
        } else {
            self.primary()
        }
    }
    fn binary(&mut self, level: usize) -> Expr {
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut l = self.binary(level + 1);
        loop {
            let Some(&(_, op)) = LEVELS[level].iter().find(|(t, _)| self.is(t)) else {
                return l;
            };
            self.pos += 1;
            l = Expr::Bin(op, Box::new(l), Box::new(self.binary(level + 1)));
        }
    }
    fn expr(&mut self) -> Expr {
        self.binary(0)
    }
    fn block_until(&mut self, end: Option<&str>) -> Vec<Stmt> {
        let mut out = Vec::new();
        while !match end {
            Some(e) => self.is(e),
            None => self.toks[self.pos] == Tok::Eof,
        } {
            out.push(self.stmt());
        }
        out
    }
    fn block(&mut self) -> Vec<Stmt> {
        self.expect("{");
        let b = self.block_until(Some("}"));
        self.expect("}");
        b
    }
    fn stmt(&mut self) -> Stmt {
        if self.is("let") {
            self.pos += 1;
        }
        if self.is("while") {
            self.pos += 1;
            self.expect("(");
            let c = self.expr();
            self.expect(")");
            Stmt::While(c, self.block())
        } else if self.is("if") {
            self.pos += 1;
            self.expect("(");
            let c = self.expr();
            self.expect(")");
            let then = self.block();
            let other = if self.is("else") {
                self.pos += 1;
                self.block()
            } else {
                Vec::new()
            };
            Stmt::If(c, then, other)
        } else if self.is("print") {
            self.pos += 1;
            let e = self.expr();
            self.expect(";");
            Stmt::Print(e)
        } else {
            let Tok::Ident(name) = self.toks[self.pos] else { panic!("expected a name") };
            self.pos += 1;
            let slot = self.slot_of(name);
            self.expect("=");
            let e = self.expr();
            self.expect(";");
            Stmt::Assign(slot, e)
        }
    }
}

struct Interp {
    env: Vec<i64>,
    out: String,
}

impl Interp {
    fn eval(&self, e: &Expr) -> i64 {
        match e {
            Expr::Num(v) => *v,
            Expr::Var(s) => self.env[*s],
            Expr::Neg(x) => -self.eval(x),
            Expr::Bin(Op::And, l, r) => (self.eval(l) != 0 && self.eval(r) != 0) as i64,
            Expr::Bin(Op::Or, l, r) => (self.eval(l) != 0 || self.eval(r) != 0) as i64,
            Expr::Bin(op, l, r) => {
                let (a, b) = (self.eval(l), self.eval(r));
                match op {
                    Op::Add => a + b,
                    Op::Sub => a - b,
                    Op::Mul => a * b,
                    Op::Div => a / b,
                    Op::Mod => a % b,
                    Op::Lt => (a < b) as i64,
                    Op::Le => (a <= b) as i64,
                    Op::Gt => (a > b) as i64,
                    Op::Ge => (a >= b) as i64,
                    Op::Eq => (a == b) as i64,
                    Op::Ne => (a != b) as i64,
                    Op::And | Op::Or => unreachable!(),
                }
            }
        }
    }
    fn exec_block(&mut self, b: &[Stmt]) {
        for s in b {
            self.exec(s);
        }
    }
    fn exec(&mut self, s: &Stmt) {
        match s {
            Stmt::Assign(slot, e) => self.env[*slot] = self.eval(e),
            Stmt::While(c, body) => {
                while self.eval(c) != 0 {
                    self.exec_block(body);
                }
            }
            Stmt::If(c, then, other) => {
                if self.eval(c) != 0 {
                    self.exec_block(then)
                } else {
                    self.exec_block(other)
                }
            }
            Stmt::Print(e) => {
                let v = self.eval(e);
                self.out.push_str(&format!("{v}\n"));
            }
        }
    }
}

fn main() {
    let mut p = Parser { toks: lex(SOURCE), pos: 0, names: Vec::new() };
    let program = p.block_until(None);
    let mut it = Interp { env: vec![0; p.names.len()], out: String::new() };
    it.exec_block(&program);
    print!("{}", it.out);
}
