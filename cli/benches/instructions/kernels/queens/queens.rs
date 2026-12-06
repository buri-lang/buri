fn solve(placed: &mut Vec<i64>, n: i64) -> i64 {
    let row = placed.len() as i64;
    if row == n {
        return 1;
    }
    let mut found = 0;
    for col in 0..n {
        let safe = placed.iter().enumerate().all(|(i, &c)| {
            let d = row - i as i64;
            c != col && c - col != d && col - c != d
        });
        if safe {
            placed.push(col);
            found += solve(placed, n);
            placed.pop();
        }
    }
    found
}

fn main() {
    println!("{}", solve(&mut Vec::with_capacity(12), 12));
}
