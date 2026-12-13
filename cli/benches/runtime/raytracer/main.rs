use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

fn v(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3 { x, y, z }
}

impl Add for Vec3 {
    type Output = Vec3;
    fn add(self, b: Vec3) -> Vec3 {
        v(self.x + b.x, self.y + b.y, self.z + b.z)
    }
}

impl Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, b: Vec3) -> Vec3 {
        v(self.x - b.x, self.y - b.y, self.z - b.z)
    }
}

impl Mul<f64> for Vec3 {
    type Output = Vec3;
    fn mul(self, s: f64) -> Vec3 {
        v(self.x * s, self.y * s, self.z * s)
    }
}

impl Vec3 {
    fn dot(self, b: Vec3) -> f64 {
        self.x * b.x + self.y * b.y + self.z * b.z
    }
    fn norm(self) -> Vec3 {
        self * (1.0 / self.dot(self).sqrt())
    }
}

struct Sphere {
    center: Vec3,
    radius: f64,
    color: Vec3,
    refl: f64,
}

const LIGHT: Vec3 = Vec3 { x: -20.0, y: 30.0, z: -25.0 };

struct Rng {
    seed: i64,
}

impl Rng {
    fn next(&mut self) -> f64 {
        self.seed = self.seed * 48271 % 2147483647;
        self.seed as f64 / 2147483647.0
    }
}

fn intersect(s: &Sphere, o: Vec3, d: Vec3) -> f64 {
    let oc = o - s.center;
    let b = oc.dot(d);
    let c = oc.dot(oc) - s.radius * s.radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return -1.0;
    }
    let sq = disc.sqrt();
    let mut t = -b - sq;
    if t < 1e-4 {
        t = -b + sq;
    }
    if t < 1e-4 {
        -1.0
    } else {
        t
    }
}

fn trace(spheres: &[Sphere], o: Vec3, d: Vec3, depth: u32) -> Vec3 {
    let mut best = 1e30;
    let mut hit = None;
    for s in spheres {
        let t = intersect(s, o, d);
        if t > 0.0 && t < best {
            best = t;
            hit = Some(s);
        }
    }
    let Some(s) = hit else {
        return v(0.6, 0.7, 0.9) * (0.5 + 0.5 * d.y);
    };
    let p = o + d * best;
    let n = (p - s.center).norm();
    let tl = LIGHT - p;
    let dist = tl.dot(tl).sqrt();
    let l = tl * (1.0 / dist);
    let mut diff = n.dot(l).max(0.0);
    if diff > 0.0 && spheres.iter().any(|q| {
        let t = intersect(q, p, l);
        t > 0.0 && t < dist
    }) {
        diff = 0.0;
    }
    let mut col = s.color * (0.1 + 0.9 * diff);
    if depth < 3 && s.refl > 0.0 {
        let r = d - n * (2.0 * d.dot(n));
        col = col * (1.0 - s.refl) + trace(spheres, p, r, depth + 1) * s.refl;
    }
    col
}

fn main() {
    let mut rng = Rng { seed: 42 };
    let mut spheres = vec![Sphere { center: v(0.0, -1000.0, 0.0), radius: 1000.0, color: v(0.5, 0.5, 0.5), refl: 0.1 }];
    for _ in 1..41 {
        let r = 0.3 + 0.7 * rng.next();
        let x = -10.0 + 20.0 * rng.next();
        let z = -5.0 + 20.0 * rng.next();
        let color = v(rng.next(), rng.next(), rng.next());
        let refl = 0.5 * rng.next();
        spheres.push(Sphere { center: v(x, r, z), radius: r, color, refl });
    }
    let (w, h, ss) = (800, 600, 2);
    let eye = v(0.0, 2.0, -10.0);
    let mut sum = v(0.0, 0.0, 0.0);
    for y in 0..h * ss {
        for x in 0..w * ss {
            let px = ((x as f64 + 0.5) / (w * ss) as f64 * 2.0 - 1.0) * 0.7 * w as f64 / h as f64;
            let py = (1.0 - (y as f64 + 0.5) / (h * ss) as f64 * 2.0) * 0.7;
            let c = trace(&spheres, eye, v(px, py - 0.1, 1.0).norm(), 0);
            sum = sum + v(c.x.clamp(0.0, 1.0), c.y.clamp(0.0, 1.0), c.z.clamp(0.0, 1.0));
        }
    }
    let n = (w * h * ss * ss) as f64;
    println!("{:.4} {:.4} {:.4}", sum.x / n, sum.y / n, sum.z / n);
}
