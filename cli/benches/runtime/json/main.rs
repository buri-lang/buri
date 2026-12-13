use std::fmt::Write;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const OBJECTS: i64 = 200_000;
const ROUNDS: usize = 5;

fn gen_string(rng: &mut Rng, b: &mut String) {
    b.push('"');
    let n = 2 + rng.next() % 10;
    for _ in 0..n {
        match rng.next() % 40 {
            0 => b.push_str("\\\""),
            1 => b.push_str("\\\\"),
            2 => b.push_str("\\n"),
            3 => b.push_str("\\t"),
            4..=7 => b.push(' '),
            _ => b.push((b'a' + (rng.next() % 26) as u8) as char),
        }
    }
    b.push('"');
}

fn gen_object(rng: &mut Rng, b: &mut String, id: i64) {
    write!(b, "{{\"id\":{id},\"name\":").unwrap();
    gen_string(rng, b);
    b.push_str(",\"tags\":[");
    let k = rng.next() % 4;
    for i in 0..k {
        if i > 0 {
            b.push(',');
        }
        gen_string(rng, b);
    }
    write!(b, "],\"score\":{}", rng.next() % 2000001 - 1000000).unwrap();
    b.push_str(if rng.next() % 2 != 0 { ",\"active\":true" } else { ",\"active\":false" });
    b.push_str(",\"meta\":");
    if rng.next() % 3 == 0 {
        b.push_str("null");
    } else {
        write!(b, "{{\"x\":{},\"y\":[", rng.next() % 1000).unwrap();
        let m = 1 + rng.next() % 5;
        for i in 0..m {
            if i > 0 {
                b.push(',');
            }
            write!(b, "{}", rng.next() % 100000 - 50000).unwrap();
        }
        b.push_str("]}");
    }
    b.push('}');
}

enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

struct Parser<'a> {
    s: &'a [u8],
    p: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while matches!(self.s.get(self.p), Some(b' ' | b'\n' | b'\t' | b'\r')) {
            self.p += 1;
        }
    }
    fn string(&mut self) -> String {
        self.p += 1;
        let mut out = Vec::new();
        loop {
            let c = self.s[self.p];
            self.p += 1;
            match c {
                b'"' => break,
                b'\\' => {
                    let e = self.s[self.p];
                    self.p += 1;
                    out.push(match e {
                        b'n' => b'\n',
                        b't' => b'\t',
                        _ => e,
                    });
                }
                _ => out.push(c),
            }
        }
        String::from_utf8(out).unwrap()
    }
    fn value(&mut self) -> Value {
        self.skip_ws();
        match self.s[self.p] {
            b'{' => {
                self.p += 1;
                let mut members = Vec::new();
                self.skip_ws();
                if self.s[self.p] == b'}' {
                    self.p += 1;
                    return Value::Obj(members);
                }
                loop {
                    self.skip_ws();
                    let key = self.string();
                    self.skip_ws();
                    self.p += 1;
                    let v = self.value();
                    members.push((key, v));
                    self.skip_ws();
                    self.p += 1;
                    if self.s[self.p - 1] == b'}' {
                        return Value::Obj(members);
                    }
                }
            }
            b'[' => {
                self.p += 1;
                let mut items = Vec::new();
                self.skip_ws();
                if self.s[self.p] == b']' {
                    self.p += 1;
                    return Value::Arr(items);
                }
                loop {
                    items.push(self.value());
                    self.skip_ws();
                    self.p += 1;
                    if self.s[self.p - 1] == b']' {
                        return Value::Arr(items);
                    }
                }
            }
            b'"' => Value::Str(self.string()),
            b't' => {
                self.p += 4;
                Value::Bool(true)
            }
            b'f' => {
                self.p += 5;
                Value::Bool(false)
            }
            b'n' => {
                self.p += 4;
                Value::Null
            }
            c => {
                let neg = c == b'-';
                if neg {
                    self.p += 1;
                }
                let mut x = 0i64;
                while let Some(d @ b'0'..=b'9') = self.s.get(self.p) {
                    x = x * 10 + (d - b'0') as i64;
                    self.p += 1;
                }
                Value::Int(if neg { -x } else { x })
            }
        }
    }
}

#[derive(Default)]
struct Stats {
    values: i64,
    ints: i64,
    string_bytes: i64,
}

fn write_string(b: &mut String, s: &str) {
    b.push('"');
    for c in s.chars() {
        match c {
            '"' => b.push_str("\\\""),
            '\\' => b.push_str("\\\\"),
            '\n' => b.push_str("\\n"),
            '\t' => b.push_str("\\t"),
            _ => b.push(c),
        }
    }
    b.push('"');
}

fn serialize(b: &mut String, v: &Value, st: &mut Stats) {
    st.values += 1;
    match v {
        Value::Null => b.push_str("null"),
        Value::Bool(x) => b.push_str(if *x { "true" } else { "false" }),
        Value::Int(i) => {
            st.ints += i;
            write!(b, "{i}").unwrap();
        }
        Value::Str(s) => {
            st.string_bytes += s.len() as i64;
            write_string(b, s);
        }
        Value::Arr(items) => {
            b.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    b.push(',');
                }
                serialize(b, item, st);
            }
            b.push(']');
        }
        Value::Obj(members) => {
            b.push('{');
            for (i, (k, item)) in members.iter().enumerate() {
                if i > 0 {
                    b.push(',');
                }
                st.string_bytes += k.len() as i64;
                write_string(b, k);
                b.push(':');
                serialize(b, item, st);
            }
            b.push('}');
        }
    }
}

fn main() {
    let mut rng = Rng(42);
    let mut doc = String::from("[");
    for i in 0..OBJECTS {
        if i > 0 {
            doc.push(',');
        }
        gen_object(&mut rng, &mut doc, i);
    }
    doc.push(']');

    let mut st = Stats::default();
    let mut ok = true;
    let mut outlen = 0;
    for _ in 0..ROUNDS {
        let root = Parser { s: doc.as_bytes(), p: 0 }.value();
        let mut out = String::new();
        serialize(&mut out, &root, &mut st);
        ok = ok && out == doc;
        outlen = out.len();
    }
    println!(
        "bytes {} values {} ints {} string_bytes {} roundtrip {}",
        outlen,
        st.values,
        st.ints,
        st.string_bytes,
        if ok { "ok" } else { "MISMATCH" }
    );
}
