const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var s: std.ArrayList(u8) = .empty;
    defer s.deinit(gpa);
    var digits: [24]u8 = undefined;
    var i: i64 = 0;
    while (i < 1000000) : (i += 1) {
        const d = try std.fmt.bufPrint(&digits, "{d}", .{i});
        try s.appendSlice(gpa, d);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{s.items.len});
    try fw.interface.flush();
}
