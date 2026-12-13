const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const vocab_size = 5000;
const words = 8000000;

const Entry = struct { word: []const u8, count: i64 };

fn byCount(_: void, a: Entry, b: Entry) bool {
    if (a.count != b.count) return a.count > b.count;
    return std.mem.lessThan(u8, a.word, b.word);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var vocab: [vocab_size][]u8 = undefined;
    for (&vocab) |*v| {
        const n: usize = @intCast(2 + @rem(nextRand(), 9));
        v.* = try gpa.alloc(u8, n);
        for (v.*) |*c| c.* = @intCast('a' + @rem(nextRand(), 26));
    }
    defer for (vocab) |v| gpa.free(v);
    var text: std.ArrayList(u8) = try .initCapacity(gpa, words * 12);
    defer text.deinit(gpa);
    for (0..words) |_| {
        const idx: usize = @intCast(@rem(nextRand(), @rem(nextRand(), vocab_size) + 1));
        try text.appendSlice(gpa, vocab[idx]);
        try text.append(gpa, if (@rem(nextRand(), 12) == 0) '\n' else ' ');
    }

    var counts: std.StringHashMap(i64) = .init(gpa);
    defer counts.deinit();
    var total: i64 = 0;
    var it = std.mem.tokenizeAny(u8, text.items, " \n");
    while (it.next()) |word| {
        const gop = try counts.getOrPut(word);
        if (!gop.found_existing) gop.value_ptr.* = 0;
        gop.value_ptr.* += 1;
        total += 1;
    }

    var all: std.ArrayList(Entry) = try .initCapacity(gpa, counts.count());
    defer all.deinit(gpa);
    var ci = counts.iterator();
    while (ci.next()) |e| all.appendAssumeCapacity(.{ .word = e.key_ptr.*, .count = e.value_ptr.* });
    std.mem.sort(Entry, all.items, {}, byCount);

    var obuf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    const out = &fw.interface;
    try out.print("{d} words, {d} distinct\n", .{ total, all.items.len });
    for (all.items[0..10]) |e| try out.print("{s} {d}\n", .{ e.word, e.count });
    try out.flush();
}
