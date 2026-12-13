const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

fn strLess(_: void, a: []u8, b: []u8) bool {
    return std.mem.lessThan(u8, a, b);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = 4000000;
    const a = try gpa.alloc(i64, n);
    defer gpa.free(a);
    for (a) |*x| x.* = @rem(nextRand(), 1000000000);
    std.mem.sortUnstable(i64, a, {}, std.sort.asc(i64));
    var check: i64 = 0;
    var i: usize = 0;
    while (i < n) : (i += 997) check = @rem(check * 31 + a[i], 1000000007);

    const m: usize = 1000000;
    const s = try gpa.alloc([]u8, m);
    defer gpa.free(s);
    for (s) |*str| {
        const len: usize = @intCast(6 + @rem(nextRand(), 10));
        str.* = try gpa.alloc(u8, len);
        for (str.*) |*c| c.* = 'a' + @as(u8, @intCast(@rem(nextRand(), 26)));
    }
    defer for (s) |str| gpa.free(str);
    std.mem.sortUnstable([]u8, s, {}, strLess);
    i = 0;
    while (i < m) : (i += 997) check = @rem(check * 31 + @as(i64, s[i][0]) * 7 + @as(i64, @intCast(s[i].len)), 1000000007);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {s} {s} {d}\n", .{ a[0], a[n - 1], s[0], s[m / 2], check });
    try fw.interface.flush();
}
