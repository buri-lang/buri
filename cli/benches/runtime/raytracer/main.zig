const std = @import("std");

const Vec = struct {
    x: f64,
    y: f64,
    z: f64,
    fn add(a: Vec, b: Vec) Vec {
        return .{ .x = a.x + b.x, .y = a.y + b.y, .z = a.z + b.z };
    }
    fn sub(a: Vec, b: Vec) Vec {
        return .{ .x = a.x - b.x, .y = a.y - b.y, .z = a.z - b.z };
    }
    fn scale(a: Vec, s: f64) Vec {
        return .{ .x = a.x * s, .y = a.y * s, .z = a.z * s };
    }
    fn dot(a: Vec, b: Vec) f64 {
        return a.x * b.x + a.y * b.y + a.z * b.z;
    }
    fn norm(a: Vec) Vec {
        return a.scale(1.0 / @sqrt(a.dot(a)));
    }
};

fn v(x: f64, y: f64, z: f64) Vec {
    return .{ .x = x, .y = y, .z = z };
}

const Sphere = struct { center: Vec, radius: f64, color: Vec, refl: f64 };

const LIGHT = Vec{ .x = -20, .y = 30, .z = -25 };

const Rng = struct {
    seed: i64 = 42,
    fn next(self: *Rng) f64 {
        self.seed = @rem(self.seed * 48271, 2147483647);
        return @as(f64, @floatFromInt(self.seed)) / 2147483647.0;
    }
};

fn intersect(s: *const Sphere, o: Vec, d: Vec) f64 {
    const oc = o.sub(s.center);
    const b = oc.dot(d);
    const c = oc.dot(oc) - s.radius * s.radius;
    const disc = b * b - c;
    if (disc < 0) return -1;
    const sq = @sqrt(disc);
    var t = -b - sq;
    if (t < 1e-4) t = -b + sq;
    return if (t < 1e-4) -1 else t;
}

fn trace(spheres: []const Sphere, o: Vec, d: Vec, depth: u32) Vec {
    var best: f64 = 1e30;
    var hit: ?*const Sphere = null;
    for (spheres) |*s| {
        const t = intersect(s, o, d);
        if (t > 0 and t < best) {
            best = t;
            hit = s;
        }
    }
    const s = hit orelse return v(0.6, 0.7, 0.9).scale(0.5 + 0.5 * d.y);
    const p = o.add(d.scale(best));
    const n = p.sub(s.center).norm();
    const tl = LIGHT.sub(p);
    const dist = @sqrt(tl.dot(tl));
    const l = tl.scale(1.0 / dist);
    var diff = @max(n.dot(l), 0);
    if (diff > 0) {
        for (spheres) |*q| {
            const t = intersect(q, p, l);
            if (t > 0 and t < dist) {
                diff = 0;
                break;
            }
        }
    }
    var col = s.color.scale(0.1 + 0.9 * diff);
    if (depth < 3 and s.refl > 0) {
        const r = d.sub(n.scale(2 * d.dot(n)));
        col = col.scale(1 - s.refl).add(trace(spheres, p, r, depth + 1).scale(s.refl));
    }
    return col;
}

pub fn main(init: std.process.Init) !void {
    var rng: Rng = .{};
    var spheres: [41]Sphere = undefined;
    spheres[0] = .{ .center = v(0, -1000, 0), .radius = 1000, .color = v(0.5, 0.5, 0.5), .refl = 0.1 };
    for (spheres[1..]) |*sp| {
        const r = 0.3 + 0.7 * rng.next();
        const x = -10 + 20 * rng.next();
        const z = -5 + 20 * rng.next();
        const cr = rng.next();
        const cg = rng.next();
        const cb = rng.next();
        const refl = 0.5 * rng.next();
        sp.* = .{ .center = v(x, r, z), .radius = r, .color = v(cr, cg, cb), .refl = refl };
    }
    const w: usize = 800;
    const h: usize = 600;
    const ss: usize = 2;
    const wf: f64 = @floatFromInt(w);
    const hf: f64 = @floatFromInt(h);
    const eye = v(0, 2, -10);
    var sum = v(0, 0, 0);
    for (0..h * ss) |y| {
        for (0..w * ss) |x| {
            const px = ((@as(f64, @floatFromInt(x)) + 0.5) / @as(f64, @floatFromInt(w * ss)) * 2 - 1) * 0.7 * wf / hf;
            const py = (1 - (@as(f64, @floatFromInt(y)) + 0.5) / @as(f64, @floatFromInt(h * ss)) * 2) * 0.7;
            const c = trace(&spheres, eye, v(px, py - 0.1, 1).norm(), 0);
            sum = sum.add(v(std.math.clamp(c.x, 0, 1), std.math.clamp(c.y, 0, 1), std.math.clamp(c.z, 0, 1)));
        }
    }
    const n: f64 = @floatFromInt(w * h * ss * ss);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d:.4} {d:.4} {d:.4}\n", .{ sum.x / n, sum.y / n, sum.z / n });
    try fw.interface.flush();
}
