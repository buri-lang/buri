const std = @import("std");

const Node = struct { left: ?*Node, right: ?*Node };

fn make(gpa: std.mem.Allocator, depth: i32) !*Node {
    const n = try gpa.create(Node);
    if (depth > 0) {
        n.* = .{ .left = try make(gpa, depth - 1), .right = try make(gpa, depth - 1) };
    } else {
        n.* = .{ .left = null, .right = null };
    }
    return n;
}

fn check(n: *const Node) i64 {
    if (n.left) |l| return 1 + check(l) + check(n.right.?);
    return 1;
}

fn destroy(gpa: std.mem.Allocator, n: *Node) void {
    if (n.left) |l| {
        destroy(gpa, l);
        destroy(gpa, n.right.?);
    }
    gpa.destroy(n);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    const n: i32 = 18;
    const min_depth: i32 = 4;
    const max_depth = n;
    const stretch = max_depth + 1;
    const t = try make(gpa, stretch);
    try out.print("stretch tree of depth {d}\t check: {d}\n", .{ stretch, check(t) });
    destroy(gpa, t);
    const long_lived = try make(gpa, max_depth);
    var d = min_depth;
    while (d <= max_depth) : (d += 2) {
        const iterations = @as(i64, 1) << @intCast(max_depth - d + min_depth);
        var sum: i64 = 0;
        var i: i64 = 0;
        while (i < iterations) : (i += 1) {
            const x = try make(gpa, d);
            sum += check(x);
            destroy(gpa, x);
        }
        try out.print("{d}\t trees of depth {d}\t check: {d}\n", .{ iterations, d, sum });
    }
    try out.print("long lived tree of depth {d}\t check: {d}\n", .{ max_depth, check(long_lived) });
    destroy(gpa, long_lived);
    try out.flush();
}
