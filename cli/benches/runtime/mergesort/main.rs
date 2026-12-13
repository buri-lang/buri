struct Rng(i64);
impl Rng {
    fn next(&mut self) -> i64 {
        self.0 = self.0 * 48271 % 2147483647;
        self.0
    }
}

/// Bottom-up merge sort, ping-ponging between the slice and one buffer.
fn merge_sort(a: &mut [i64], tmp: &mut [i64]) {
    let n = a.len();
    let mut in_a = true;
    let mut width = 1;
    while width < n {
        {
            let (src, dst): (&[i64], &mut [i64]) = if in_a { (&*a, &mut *tmp) } else { (&*tmp, &mut *a) };
            let mut lo = 0;
            while lo < n {
                let mid = (lo + width).min(n);
                let hi = (lo + 2 * width).min(n);
                let (mut i, mut j, mut k) = (lo, mid, lo);
                while i < mid && j < hi {
                    if src[j] < src[i] {
                        dst[k] = src[j];
                        j += 1;
                    } else {
                        dst[k] = src[i];
                        i += 1;
                    }
                    k += 1;
                }
                dst[k..k + mid - i].copy_from_slice(&src[i..mid]);
                k += mid - i;
                dst[k..k + hi - j].copy_from_slice(&src[j..hi]);
                lo += 2 * width;
            }
        }
        in_a = !in_a;
        width *= 2;
    }
    if !in_a {
        a.copy_from_slice(tmp);
    }
}

fn main() {
    let mut rng = Rng(42);
    let n = 3_000_000;
    let mut a = vec![0i64; n];
    let mut tmp = vec![0i64; n];
    let mut check = 0i64;
    for _ in 0..3 {
        for x in a.iter_mut() {
            *x = rng.next() % 1_000_000_000;
        }
        merge_sort(&mut a, &mut tmp);
        let sorted = a.windows(2).all(|w| w[0] <= w[1]) as i64;
        for i in (0..n).step_by(1000) {
            check = (check * 31 + a[i]) % 1_000_000_007;
        }
        check = (check + sorted) % 1_000_000_007;
    }
    println!("{} {} {}", a[0], a[n / 2], check);
}
