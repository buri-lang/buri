const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const Node = struct { child: [26]i32 = @splat(0), prefix: i32 = 0, ends: i32 = 0 };

fn randomWord(w: *[16]u8) usize {
    const len: usize = 3 + @as(usize, @intCast(@rem(nextRand(), 8)));
    for (w[0..len]) |*c| c.* = 'a' + @as(u8, @intCast(@rem(nextRand(), 7)));
    return len;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var nodes: std.ArrayList(Node) = .empty;
    defer nodes.deinit(gpa);
    try nodes.append(gpa, .{});
    var w: [16]u8 = undefined;
    for (0..400000) |_| {
        const len = randomWord(&w);
        var at: usize = 0;
        nodes.items[at].prefix += 1;
        for (w[0..len]) |ch| {
            const c = ch - 'a';
            if (nodes.items[at].child[c] == 0) {
                try nodes.append(gpa, .{});
                nodes.items[at].child[c] = @intCast(nodes.items.len - 1);
            }
            at = @intCast(nodes.items[at].child[c]);
            nodes.items[at].prefix += 1;
        }
        nodes.items[at].ends += 1;
    }
    var prefix_total: i64 = 0;
    var found: i64 = 0;
    for (0..4000000) |i| {
        var len = randomWord(&w);
        const exact = i % 2 == 0;
        if (!exact) len = 1 + len / 2;
        var at: ?usize = 0;
        for (w[0..len]) |ch| {
            const a = at orelse break;
            const n = nodes.items[a].child[ch - 'a'];
            at = if (n != 0) @intCast(n) else null;
        }
        const a = at orelse continue;
        if (exact) found += nodes.items[a].ends else prefix_total += nodes.items[a].prefix;
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d}\n", .{ nodes.items.len, found, prefix_total });
    try fw.interface.flush();
}
