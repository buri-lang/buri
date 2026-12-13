const std = @import("std");

fn a(i: usize, j: usize) f64 {
    return 1.0 / @as(f64, @floatFromInt((i + j) * (i + j + 1) / 2 + i + 1));
}

fn mulAv(v: []const f64, av: []f64) void {
    for (av, 0..) |*out, i| {
        var s: f64 = 0;
        for (v, 0..) |x, j| s += a(i, j) * x;
        out.* = s;
    }
}

fn mulAtv(v: []const f64, atv: []f64) void {
    for (atv, 0..) |*out, i| {
        var s: f64 = 0;
        for (v, 0..) |x, j| s += a(j, i) * x;
        out.* = s;
    }
}

fn mulAtav(v: []const f64, out: []f64, tmp: []f64) void {
    mulAv(v, tmp);
    mulAtv(tmp, out);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = 3000;
    const u = try gpa.alloc(f64, n);
    defer gpa.free(u);
    const v = try gpa.alloc(f64, n);
    defer gpa.free(v);
    const tmp = try gpa.alloc(f64, n);
    defer gpa.free(tmp);
    @memset(u, 1);
    for (0..10) |_| {
        mulAtav(u, v, tmp);
        mulAtav(v, u, tmp);
    }
    var vbv: f64 = 0;
    var vv: f64 = 0;
    for (0..n) |i| {
        vbv += u[i] * v[i];
        vv += v[i] * v[i];
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d:.9}\n", .{@sqrt(vbv / vv)});
    try fw.interface.flush();
}
