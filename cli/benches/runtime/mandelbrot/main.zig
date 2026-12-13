const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = 4000;
    const row_bytes = (n + 7) / 8;
    const bits = try gpa.alloc(u8, row_bytes * n);
    defer gpa.free(bits);
    @memset(bits, 0);
    const nf: f64 = @floatFromInt(n);
    for (0..n) |y| {
        const ci = 2.0 * @as(f64, @floatFromInt(y)) / nf - 1.0;
        for (0..n) |x| {
            const cr = 2.0 * @as(f64, @floatFromInt(x)) / nf - 1.5;
            var zr: f64 = 0;
            var zi: f64 = 0;
            var tr: f64 = 0;
            var ti: f64 = 0;
            var i: usize = 0;
            while (i < 50 and tr + ti <= 4.0) : (i += 1) {
                zi = 2.0 * zr * zi + ci;
                zr = tr - ti + cr;
                tr = zr * zr;
                ti = zi * zi;
            }
            if (tr + ti <= 4.0) bits[y * row_bytes + x / 8] |= @as(u8, 0x80) >> @intCast(x % 8);
        }
    }
    var hash: i64 = 0;
    var ones: i64 = 0;
    for (bits) |b| {
        hash = @rem(hash * 31 + b, 1000000007);
        ones += @popCount(b);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("P4 {d} {d}\n{d} {d}\n", .{ n, n, ones, hash });
    try fw.interface.flush();
}
