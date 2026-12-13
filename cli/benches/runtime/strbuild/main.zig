const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const lines = 2000000;

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var s: std.ArrayList(u8) = .empty;
    defer s.deinit(gpa);
    var i: i64 = 0;
    while (i < lines) : (i += 1) {
        const r = nextRand();
        try s.print(gpa, "row {d}: key{d} -> {d} ({s})\n", .{ i, @rem(r, 1000), r, if (@rem(r, 2) != 0) "odd" else "even" });
    }
    const t = try std.mem.replaceOwned(u8, gpa, s.items, " -> ", " => ");
    defer gpa.free(t);
    const u = try std.mem.replaceOwned(u8, gpa, t, "(even)", "[EVEN]");
    defer gpa.free(u);
    var h: u64 = 14695981039346656037;
    var n: i64 = 0;
    for (u) |b| {
        h ^= b;
        h *%= 1099511628211;
        n += @intFromBool(b == '\n');
    }
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.print("{d} {d} {d} lines {d} hash {d}\n", .{ s.items.len, t.len, u.len, n, h });
    try fw.interface.flush();
}
