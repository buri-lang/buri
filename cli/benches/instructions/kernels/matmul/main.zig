const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = 260;
    const a = try gpa.alloc(i64, n * n);
    defer gpa.free(a);
    const b = try gpa.alloc(i64, n * n);
    defer gpa.free(b);
    for (0..n * n) |x| {
        const xi: i64 = @intCast(x);
        a[x] = @rem(xi, 97);
        b[x] = @rem(xi * 7, 89);
    }
    var acc: i64 = 0;
    for (0..n) |i| {
        for (0..n) |j| {
            var c: i64 = 0;
            for (0..n) |k| c += a[i * n + k] * b[k * n + j];
            acc = @rem(acc + c, 1000000007);
        }
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{acc});
    try fw.interface.flush();
}
