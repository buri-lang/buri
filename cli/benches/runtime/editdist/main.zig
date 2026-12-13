const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

fn randomDna(s: []u8) []u8 {
    const len: usize = @intCast(5000 + @rem(nextRand(), 2000));
    for (s[0..len]) |*c| c.* = "acgt"[@intCast(@rem(nextRand(), 4))];
    return s[0..len];
}

/// Levenshtein distance with two rolling rows.
fn distance(a: []const u8, b: []const u8, prev0: []i32, cur0: []i32) i32 {
    var prev = prev0;
    var cur = cur0;
    const m = b.len;
    for (0..m + 1) |j| prev[j] = @intCast(j);
    for (1..a.len + 1) |i| {
        cur[0] = @intCast(i);
        for (1..m + 1) |j| {
            var best = prev[j - 1] + @intFromBool(a[i - 1] != b[j - 1]);
            if (prev[j] + 1 < best) best = prev[j] + 1;
            if (cur[j - 1] + 1 < best) best = cur[j - 1] + 1;
            cur[j] = best;
        }
        const t = prev;
        prev = cur;
        cur = t;
    }
    return prev[m];
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const abuf = try gpa.alloc(u8, 7000);
    defer gpa.free(abuf);
    const bbuf = try gpa.alloc(u8, 7000);
    defer gpa.free(bbuf);
    const prev = try gpa.alloc(i32, 7001);
    defer gpa.free(prev);
    const cur = try gpa.alloc(i32, 7001);
    defer gpa.free(cur);
    var buf: [1024]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    var total: i64 = 0;
    for (0..10) |round| {
        const a = randomDna(abuf);
        const b = randomDna(bbuf);
        const d = distance(a, b, prev, cur);
        total += d;
        if (round < 3) try out.print("{d} {d} {d}\n", .{ a.len, b.len, d });
    }
    try out.print("{d}\n", .{total});
    try out.flush();
}
