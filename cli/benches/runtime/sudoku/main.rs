const PUZZLES: [&str; 8] = [
    "8..........36......7..9.2...5...7.......457.....1...3...1....68..85...1..9....4..",
    "4.....8.5.3..........7......2.....6.....8.4......1.......6.3.7.5..2.....1.4......",
    "52...6.........7.13...........4..8..6......5...........418.........3..2...87.....",
    "6.....8.3.4.7.................5.4.7.3..2.....1.6.......2.....5.....8.6......1....",
    "48.3............71.2.......7.5....6....2..8.............1.76...3.....4......5....",
    "....14....3....2...7..........9...3.6.1.............8.2.....1.4....5.6.....7.8...",
    ".......39.....1..5..3.5.8....8.9...6.7...2..1..4.......9.8..5..2....6..4..7......",
    "1....7.9..3..2...8..96..5....53..9...1..8...26....4...3......1..4......7..7...3..",
];

/// Bitmask backtracking; always branches on the empty square with fewest candidates.
struct Board {
    grid: [i32; 81],
    rows: [i32; 9],
    cols: [i32; 9],
    boxes: [i32; 9],
    nodes: i64,
}

fn popcount9(mut x: i32) -> i32 {
    let mut c = 0;
    while x != 0 {
        x &= x - 1;
        c += 1;
    }
    c
}

fn solve(b: &mut Board) -> bool {
    b.nodes += 1;
    let (mut best, mut best_count, mut best_mask) = (usize::MAX, 10, 0);
    for i in 0..81 {
        if b.grid[i] != 0 {
            continue;
        }
        let (r, c) = (i / 9, i % 9);
        let x = (r / 3) * 3 + c / 3;
        let mask = !(b.rows[r] | b.cols[c] | b.boxes[x]) & 0x1FF;
        let count = popcount9(mask);
        if count < best_count {
            best = i;
            best_count = count;
            best_mask = mask;
            if count <= 1 {
                break;
            }
        }
    }
    if best == usize::MAX {
        return true;
    }
    if best_count == 0 {
        return false;
    }
    let (r, c) = (best / 9, best % 9);
    let x = (r / 3) * 3 + c / 3;
    for d in 0..9 {
        let bit = 1 << d;
        if best_mask & bit == 0 {
            continue;
        }
        b.grid[best] = d + 1;
        b.rows[r] |= bit;
        b.cols[c] |= bit;
        b.boxes[x] |= bit;
        if solve(b) {
            return true;
        }
        b.rows[r] &= !bit;
        b.cols[c] &= !bit;
        b.boxes[x] &= !bit;
    }
    b.grid[best] = 0;
    false
}

fn main() {
    let mut check = 0i64;
    for round in 0..60 {
        for p in PUZZLES {
            let mut b = Board { grid: [0; 81], rows: [0; 9], cols: [0; 9], boxes: [0; 9], nodes: 0 };
            for (i, ch) in p.bytes().enumerate() {
                if (b'1'..=b'9').contains(&ch) {
                    let d = (ch - b'1') as i32;
                    let (r, c) = (i / 9, i % 9);
                    b.grid[i] = d + 1;
                    b.rows[r] |= 1 << d;
                    b.cols[c] |= 1 << d;
                    b.boxes[(r / 3) * 3 + c / 3] |= 1 << d;
                }
            }
            let ok = solve(&mut b);
            let mut h = 0i64;
            for &g in &b.grid {
                h = (h * 10 + g as i64) % 1_000_000_007;
            }
            check = (check * 31 + h + b.nodes) % 1_000_000_007;
            if round == 0 {
                let first: String = b.grid[..9].iter().map(|d| d.to_string()).collect();
                println!("{} {} {}", ok as i32, b.nodes, first);
            }
        }
    }
    println!("{}", check);
}
