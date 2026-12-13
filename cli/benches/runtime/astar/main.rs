// astar from Roc's benchmarks: Roc's A* (an open set sorted by cost with
// Roc's quicksort on every step, a cost map, a came-from map, and a
// reconstructed path for every cost update). Roc runs it on a 4-node graph;
// this runs it on a generated grid with walls so it is long enough to time.
use std::collections::{HashMap, HashSet};

const N: i64 = 200;

#[derive(Clone, Copy)]
struct Candidate {
    cost: f64,
    position: i64,
}

// Roc's Quicksort.sort_by(.cost): Lomuto partition, LT and EQ go left.
fn partition(a: &mut [Candidate], low: usize, high: usize) -> usize {
    let pivot = a[high].cost;
    let mut i = low;
    for j in low..high {
        if a[j].cost <= pivot {
            a.swap(i, j);
            i += 1;
        }
    }
    a.swap(i, high);
    i
}

fn quicksort(a: &mut [Candidate], low: i64, high: i64) {
    if low < high {
        let p = partition(a, low as usize, high as usize) as i64;
        quicksort(a, low, p - 1);
        quicksort(a, p + 1, high);
    }
}

fn heuristic(p: i64, goal: i64) -> f64 {
    ((p % N - goal % N).abs() + (p / N - goal / N).abs()) as f64
}

fn neighbours(wall: &[bool], p: i64) -> Vec<i64> {
    let (x, y) = (p % N, p / N);
    let mut out = Vec::with_capacity(4);
    if y > 0 && !wall[(p - N) as usize] {
        out.push(p - N);
    }
    if y < N - 1 && !wall[(p + N) as usize] {
        out.push(p + N);
    }
    if x > 0 && !wall[(p - 1) as usize] {
        out.push(p - 1);
    }
    if x < N - 1 && !wall[(p + 1) as usize] {
        out.push(p + 1);
    }
    out
}

fn path_length(came_from: &HashMap<i64, i64>, goal: i64) -> i64 {
    let mut len = 0;
    let mut at = came_from.get(&goal);
    while let Some(&p) = at {
        len += 1;
        at = came_from.get(&p);
    }
    len
}

fn main() {
    let mut seed: i64 = 42;
    let mut wall = vec![false; (N * N) as usize];
    for w in wall.iter_mut() {
        seed = seed * 48271 % 2147483647;
        *w = seed % 100 < 25;
    }
    let (start, goal) = (0, N * N - 1);
    for p in [start, start + 1, start + N, goal, goal - 1, goal - N] {
        wall[p as usize] = false;
    }

    let mut costs: HashMap<i64, f64> = HashMap::new();
    let mut came_from: HashMap<i64, i64> = HashMap::new();
    let mut evaluated: HashSet<i64> = HashSet::new();
    let mut open: Vec<i64> = vec![start];
    let mut candidates: Vec<Candidate> = Vec::new();
    costs.insert(start, 0.0);
    let (mut steps, mut found) = (0i64, -1i64);
    while !open.is_empty() {
        candidates.clear();
        for &p in &open {
            if let Some(&c) = costs.get(&p) {
                candidates.push(Candidate { cost: c + heuristic(p, goal), position: p });
            }
        }
        if candidates.is_empty() {
            break;
        }
        let last = candidates.len() as i64 - 1;
        quicksort(&mut candidates, 0, last);
        let current = candidates[0].position;
        steps += 1;
        if current == goal {
            found = path_length(&came_from, goal);
            break;
        }
        let at = open.iter().position(|&p| p == current).unwrap();
        open.swap_remove(at);
        evaluated.insert(current);
        for nb in neighbours(&wall, current) {
            if evaluated.contains(&nb) {
                continue;
            }
            if !open.contains(&nb) {
                open.push(nb);
            }
            // update_cost: the distance is the length of the path through current.
            let old_from = came_from.insert(nb, current);
            let distance = path_length(&came_from, nb) as f64;
            match costs.get(&nb) {
                Some(&prev) if !(distance < prev) => {
                    if let Some(f) = old_from {
                        came_from.insert(nb, f);
                    }
                }
                _ => {
                    costs.insert(nb, distance);
                }
            }
        }
    }
    println!("steps: {}\npath length: {}", steps, found);
}
