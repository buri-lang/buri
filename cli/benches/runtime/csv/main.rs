use std::collections::HashMap;
use std::fmt::Write;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const ROWS: i64 = 1_500_000;
const CATEGORIES: [&str; 8] = ["books", "games", "garden", "kitchen", "music", "office", "sports", "toys"];

fn word(rng: &mut Rng, s: &mut String) {
    let n = 3 + rng.next() % 6;
    for _ in 0..n {
        s.push((b'a' + (rng.next() % 26) as u8) as char);
    }
}

fn digits(b: &[u8]) -> i64 {
    b.iter().filter(|&&c| c != b'.').fold(0, |v, &c| v * 10 + (c - b'0') as i64)
}

fn main() {
    let mut rng = Rng(42);
    let mut text = String::from("id,name,amount,price,category,comment\n");
    for r in 0..ROWS {
        write!(text, "{r},").unwrap();
        if rng.next() % 5 == 0 {
            text.push('"');
            word(&mut rng, &mut text);
            text.push_str(", ");
            word(&mut rng, &mut text);
            text.push('"');
        } else {
            word(&mut rng, &mut text);
        }
        let amount = rng.next() % 200001 - 100000;
        let price = rng.next() % 100000;
        write!(text, ",{},{}.{:02},", amount, price / 100, price % 100).unwrap();
        text.push_str(CATEGORIES[(rng.next() % 8) as usize]);
        text.push(',');
        if rng.next() % 4 == 0 {
            text.push_str("\"say \"\"");
            word(&mut rng, &mut text);
            text.push_str("\"\" ok\"");
        } else {
            word(&mut rng, &mut text);
        }
        text.push('\n');
    }

    // Parse one row at a time into a byte buffer plus field end offsets.
    let t = text.as_bytes();
    let mut row: Vec<u8> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    let (mut rows, mut amount_sum, mut cents_sum, mut quoted, mut text_bytes) = (0i64, 0i64, 0i64, 0i64, 0i64);
    let mut categories: HashMap<Vec<u8>, i64> = HashMap::new();
    let mut i = 0;
    let mut header = true;
    while i < t.len() {
        row.clear();
        ends.clear();
        loop {
            if t[i] == b'"' {
                quoted += 1;
                i += 1;
                loop {
                    if t[i] == b'"' {
                        if t[i + 1] == b'"' {
                            row.push(b'"');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        row.push(t[i]);
                        i += 1;
                    }
                }
            } else {
                let s = i;
                while t[i] != b',' && t[i] != b'\n' {
                    i += 1;
                }
                row.extend_from_slice(&t[s..i]);
            }
            ends.push(row.len());
            i += 1;
            if t[i - 1] == b'\n' {
                break;
            }
        }
        if header {
            header = false;
            continue;
        }
        rows += 1;
        let amount = &row[ends[1]..ends[2]];
        amount_sum += match amount.first() {
            Some(b'-') => -digits(&amount[1..]),
            _ => digits(amount),
        };
        cents_sum += digits(&row[ends[2]..ends[3]]);
        let cat = &row[ends[3]..ends[4]];
        match categories.get_mut(cat) {
            Some(c) => *c += 1,
            None => {
                categories.insert(cat.to_vec(), 1);
            }
        }
        text_bytes += (ends[1] - ends[0] + ends[5] - ends[4]) as i64;
    }
    println!("rows {rows} amount {amount_sum} cents {cents_sum} quoted {quoted} text {text_bytes}");
    let mut cats: Vec<_> = categories.into_iter().collect();
    cats.sort();
    for (k, c) in cats {
        println!("{} {}", String::from_utf8(k).unwrap(), c);
    }
}
