const std = @import("std");

fn solve(placed: *std.ArrayList(i64), gpa: std.mem.Allocator, n: i64) !i64 {
    const row: i64 = @intCast(placed.items.len);
    if (row == n) return 1;
    var found: i64 = 0;
    var col: i64 = 0;
    while (col < n) : (col += 1) {
        var safe = true;
        for (placed.items, 0..) |c, i| {
            const d = row - @as(i64, @intCast(i));
            if (c == col or c - col == d or col - c == d) {
                safe = false;
                break;
            }
        }
        if (safe) {
            try placed.append(gpa, col);
            found += try solve(placed, gpa, n);
            _ = placed.pop();
        }
    }
    return found;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var placed: std.ArrayList(i64) = try .initCapacity(gpa, 12);
    defer placed.deinit(gpa);
    const found = try solve(&placed, gpa, 12);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{found});
    try fw.interface.flush();
}
