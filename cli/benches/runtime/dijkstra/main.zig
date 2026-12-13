const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const V = 1000000;
const DEG = 5;
const SHIFT = 21; // heap entries pack (dist << SHIFT) | node

fn lessThan(_: void, a: i64, b: i64) std.math.Order {
    return std.math.order(a, b);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const to = try gpa.alloc(i32, V * DEG);
    defer gpa.free(to);
    const w = try gpa.alloc(i32, V * DEG);
    defer gpa.free(w);
    for (to, w) |*t, *wt| {
        t.* = @intCast(@rem(nextRand(), V));
        wt.* = @intCast(1 + @rem(nextRand(), 1000));
    }
    const dist = try gpa.alloc(i64, V);
    defer gpa.free(dist);
    var h: std.PriorityQueue(i64, void, lessThan) = .empty;
    defer h.deinit(gpa);
    var buf: [1024]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    const max = std.math.maxInt(i64);
    var check: i64 = 0;
    for (0..3) |src| {
        @memset(dist, max);
        const s = src * 333333;
        dist[s] = 0;
        try h.push(gpa, @intCast(s));
        while (h.pop()) |top| {
            const d = top >> SHIFT;
            const u: usize = @intCast(top & ((1 << SHIFT) - 1));
            if (d > dist[u]) continue;
            for (u * DEG..(u + 1) * DEG) |e| {
                const nd = d + w[e];
                const v: usize = @intCast(to[e]);
                if (nd < dist[v]) {
                    dist[v] = nd;
                    try h.push(gpa, (nd << SHIFT) | @as(i64, @intCast(v)));
                }
            }
        }
        var reached: i64 = 0;
        var total: i64 = 0;
        var far: i64 = 0;
        for (dist) |d| {
            if (d != max) {
                reached += 1;
                total += d;
                far = @max(far, d);
            }
        }
        try out.print("{d} {d} {d}\n", .{ reached, total, far });
        check = @rem(check * 31 + total, 1000000007);
    }
    try out.print("{d}\n", .{check});
    try out.flush();
}
