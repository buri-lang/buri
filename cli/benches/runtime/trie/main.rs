struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

#[derive(Clone, Default)]
struct Node {
    child: [i32; 26],
    prefix: i32,
    ends: i32,
}

fn random_word(rng: &mut Rng, w: &mut [u8; 16]) -> usize {
    let len = 3 + (rng.next() % 8) as usize;
    for c in w.iter_mut().take(len) {
        *c = b'a' + (rng.next() % 7) as u8;
    }
    len
}

fn main() {
    let mut rng = Rng(42);
    let mut nodes: Vec<Node> = vec![Node::default()];
    let mut w = [0u8; 16];
    for _ in 0..400_000 {
        let len = random_word(&mut rng, &mut w);
        let mut at = 0usize;
        nodes[at].prefix += 1;
        for &ch in &w[..len] {
            let c = (ch - b'a') as usize;
            if nodes[at].child[c] == 0 {
                nodes.push(Node::default());
                let n = (nodes.len() - 1) as i32;
                nodes[at].child[c] = n;
            }
            at = nodes[at].child[c] as usize;
            nodes[at].prefix += 1;
        }
        nodes[at].ends += 1;
    }
    let (mut prefix_total, mut found) = (0i64, 0i64);
    for i in 0..4_000_000 {
        let mut len = random_word(&mut rng, &mut w);
        let exact = i % 2 == 0;
        if !exact {
            len = 1 + len / 2;
        }
        let mut at = Some(0usize);
        for &ch in &w[..len] {
            let Some(a) = at else { break };
            let n = nodes[a].child[(ch - b'a') as usize];
            at = if n != 0 { Some(n as usize) } else { None };
        }
        let Some(a) = at else { continue };
        if exact {
            found += nodes[a].ends as i64;
        } else {
            prefix_total += nodes[a].prefix as i64;
        }
    }
    println!("{} {} {}", nodes.len(), found, prefix_total);
}
