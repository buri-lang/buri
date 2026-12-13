const std = @import("std");

const W: usize = 1024;
const H: usize = 1024;

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var cur = try gpa.alloc(u8, W * H);
    defer gpa.free(cur);
    var next = try gpa.alloc(u8, W * H);
    defer gpa.free(next);
    var seed: i64 = 42;
    for (cur) |*c| {
        seed = @rem(seed * 48271, 2147483647);
        c.* = @intFromBool(@rem(seed, 10) < 3);
    }
    for (0..300) |_| {
        for (0..H) |y| {
            const ym = (y + H - 1) % H;
            const yp = (y + 1) % H;
            for (0..W) |x| {
                const xm = (x + W - 1) % W;
                const xp = (x + 1) % W;
                const n = cur[ym * W + xm] + cur[ym * W + x] + cur[ym * W + xp] + cur[y * W + xm] +
                    cur[y * W + xp] + cur[yp * W + xm] + cur[yp * W + x] + cur[yp * W + xp];
                next[y * W + x] = @intFromBool(n == 3 or (n == 2 and cur[y * W + x] == 1));
            }
        }
        std.mem.swap([]u8, &cur, &next);
    }
    var alive: i64 = 0;
    var hash: i64 = 0;
    for (cur) |c| {
        alive += c;
        hash = @rem(hash * 31 + c, 1000000007);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} alive, hash {d}\n", .{ alive, hash });
    try fw.interface.flush();
}
