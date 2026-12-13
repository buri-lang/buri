const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var s: std.ArrayList(u8) = .empty;
    defer s.deinit(gpa);
    for (0..3000000) |_| try s.appendSlice(gpa, "ab");
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{s.items.len});
    try fw.interface.flush();
}
