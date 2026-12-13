const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

fn lessThan(_: void, a: i64, b: i64) std.math.Order {
    return std.math.order(a, b);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var h: std.PriorityQueue(i64, void, lessThan) = .empty;
    defer h.deinit(gpa);
    for (0..1000000) |_| try h.push(gpa, @rem(nextRand(), 1000000000));
    var check: i64 = 0;
    for (0..6000000) |i| {
        const p = h.pop().?;
        check = @rem(check * 31 + p, 1000000007);
        try h.push(gpa, p + @rem(nextRand(), 100000));
        if (i % 3 == 0) {
            try h.push(gpa, p + @rem(nextRand(), 1000000));
        } else if (i % 3 == 1) {
            check = @rem(check + h.pop().?, 1000000007);
        }
    }
    var last: i64 = 0;
    while (h.pop()) |v| last = v;
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d}\n", .{ check, last });
    try fw.interface.flush();
}
