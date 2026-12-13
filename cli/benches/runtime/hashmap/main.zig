const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var m: std.AutoHashMap(i64, i64) = .init(gpa);
    defer m.deinit();
    for (0..4000000) |_| {
        const k = @rem(nextRand(), 1000000);
        const e = try m.getOrPut(k);
        if (!e.found_existing) e.value_ptr.* = 0;
        e.value_ptr.* += 1;
    }
    const after_insert = m.count();
    var sum: i64 = 0;
    var hits: i64 = 0;
    for (0..4000000) |_| {
        const k = @rem(nextRand(), 2000000);
        if (m.get(k)) |v| {
            sum += v;
            hits += 1;
        }
    }
    var removed: i64 = 0;
    var k: i64 = 0;
    while (k < 1000000) : (k += 3) {
        if (m.remove(k)) removed += 1;
    }
    var rest: i64 = 0;
    k = 0;
    while (k < 1000000) : (k += 1) {
        if (m.get(k)) |v| rest += v * @rem(k, 7);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d} {d} {d} {d}\n", .{ after_insert, hits, sum, removed, m.count(), rest });
    try fw.interface.flush();
}
