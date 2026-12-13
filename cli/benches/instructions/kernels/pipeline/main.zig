const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const xs = try gpa.alloc(i64, 20000);
    defer gpa.free(xs);
    for (xs, 0..) |*x, i| x.* = @intCast(i);
    var acc: i64 = 0;
    var k: i64 = 500;
    while (k > 0) : (k -= 1) {
        var s: i64 = 0;
        for (xs) |x| {
            const y = x * 3 + k;
            if (@rem(y, 2) == 0) s += @divTrunc(y, 2) + 1;
        }
        acc = @rem(acc + s, 1000000007);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{acc});
    try fw.interface.flush();
}
