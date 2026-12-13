struct Node {
    children: Option<(Box<Node>, Box<Node>)>,
}

fn make(depth: i32) -> Box<Node> {
    if depth > 0 {
        Box::new(Node { children: Some((make(depth - 1), make(depth - 1))) })
    } else {
        Box::new(Node { children: None })
    }
}

fn check(n: &Node) -> i64 {
    match &n.children {
        Some((l, r)) => 1 + check(l) + check(r),
        None => 1,
    }
}

fn main() {
    let n = 18;
    let min_depth = 4;
    let max_depth = n;
    let stretch = max_depth + 1;
    let t = make(stretch);
    println!("stretch tree of depth {}\t check: {}", stretch, check(&t));
    drop(t);
    let long_lived = make(max_depth);
    let mut d = min_depth;
    while d <= max_depth {
        let iterations: i64 = 1 << (max_depth - d + min_depth);
        let mut sum = 0;
        for _ in 0..iterations {
            let x = make(d);
            sum += check(&x);
        }
        println!("{}\t trees of depth {}\t check: {}", iterations, d, sum);
        d += 2;
    }
    println!("long lived tree of depth {}\t check: {}", max_depth, check(&long_lived));
}
