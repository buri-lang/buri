use std::collections::HashMap;

struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

const VOCAB: i64 = 5000;
const WORDS: usize = 8_000_000;

fn main() {
    let mut rng = Rng(42);
    let vocab: Vec<String> = (0..VOCAB)
        .map(|_| {
            let n = 2 + rng.next() % 9;
            (0..n).map(|_| (b'a' + (rng.next() % 26) as u8) as char).collect()
        })
        .collect();
    let mut text = String::with_capacity(WORDS * 12);
    for _ in 0..WORDS {
        let idx = rng.next() % (rng.next() % VOCAB + 1);
        text.push_str(&vocab[idx as usize]);
        text.push(if rng.next() % 12 == 0 { '\n' } else { ' ' });
    }

    let mut counts: HashMap<&str, i64> = HashMap::new();
    let mut total = 0i64;
    for word in text.split([' ', '\n']).filter(|w| !w.is_empty()) {
        *counts.entry(word).or_insert(0) += 1;
        total += 1;
    }

    let mut all: Vec<(&str, i64)> = counts.into_iter().collect();
    all.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    println!("{} words, {} distinct", total, all.len());
    for (w, c) in &all[..10] {
        println!("{w} {c}");
    }
}
