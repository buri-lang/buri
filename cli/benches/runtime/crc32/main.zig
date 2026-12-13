const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

fn makeTable() [256]u32 {
    var table: [256]u32 = undefined;
    for (0..256) |n| {
        var c: u32 = @intCast(n);
        for (0..8) |_| c = if (c & 1 != 0) 0xEDB88320 ^ (c >> 1) else c >> 1;
        table[n] = c;
    }
    return table;
}

fn crc32(table: *const [256]u32, buf: []const u8) u32 {
    var c: u32 = 0xFFFFFFFF;
    for (buf) |b| c = table[(c ^ b) & 0xFF] ^ (c >> 8);
    return c ^ 0xFFFFFFFF;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const len = 16 * 1024 * 1024;
    const buf = try gpa.alloc(u8, len);
    defer gpa.free(buf);
    for (buf) |*b| b.* = @intCast(nextRand() & 0xFF);
    const table = makeTable();
    var acc: u32 = 0;
    for (0..25) |pass| {
        buf[pass * 7919] ^= 1;
        const c = crc32(&table, buf);
        acc = (acc ^ c) *% 16777619;
    }
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.print("{d} {d}\n", .{ crc32(&table, buf), acc });
    try fw.interface.flush();
}
