const std = @import("std");

const IM: i64 = 139968;
const IA: i64 = 3877;
const IC: i64 = 29573;

const Rng = struct {
    last: i64 = 42,
    fn next(self: *Rng, max: f64) f64 {
        self.last = @rem(self.last * IA + IC, IM);
        return max * @as(f64, @floatFromInt(self.last)) / @as(f64, @floatFromInt(IM));
    }
};

/// Generates the fasta ">THREE" sequence for n, uppercased: the RNG first
/// advances past the 3n draws of the ">TWO" section.
fn generate(gpa: std.mem.Allocator, n: usize) ![]u8 {
    const sym = "ACGT";
    const p = [4]f64{ 0.3029549426680, 0.1979883004921, 0.1975473066391, 0.3015094502008 };
    var cp: [4]f64 = undefined;
    var cum: f64 = 0;
    for (p, 0..) |x, i| {
        cum += x;
        cp[i] = cum;
    }
    var rng: Rng = .{};
    for (0..3 * n) |_| _ = rng.next(1.0);
    const s = try gpa.alloc(u8, 5 * n);
    for (s) |*c| {
        const r = rng.next(1.0);
        var j: usize = 0;
        while (j < 3 and r >= cp[j]) j += 1;
        c.* = sym[j];
    }
    return s;
}

fn code(c: u8) u64 {
    return switch (c) {
        'A' => 0,
        'C' => 1,
        'G' => 2,
        else => 3,
    };
}

const Map = std.AutoHashMap(u64, u32);

fn count(gpa: std.mem.Allocator, s: []const u8, k: usize) !Map {
    var m = Map.init(gpa);
    const mask: u64 = if (k == 32) ~@as(u64, 0) else (@as(u64, 1) << @intCast(2 * k)) - 1;
    var key: u64 = 0;
    for (s, 0..) |c, i| {
        key = ((key << 2) | code(c)) & mask;
        if (i + 1 >= k) {
            const e = try m.getOrPut(key);
            if (!e.found_existing) e.value_ptr.* = 0;
            e.value_ptr.* += 1;
        }
    }
    return m;
}

const Item = struct { key: u64, count: u32 };

fn byCount(_: void, a: Item, b: Item) bool {
    if (a.count != b.count) return a.count > b.count;
    return a.key < b.key;
}

fn frequencies(gpa: std.mem.Allocator, out: *std.Io.Writer, s: []const u8, k: usize) !void {
    var m = try count(gpa, s, k);
    defer m.deinit();
    var items: std.ArrayList(Item) = .empty;
    defer items.deinit(gpa);
    var it = m.iterator();
    while (it.next()) |e| try items.append(gpa, .{ .key = e.key_ptr.*, .count = e.value_ptr.* });
    std.mem.sort(Item, items.items, {}, byCount);
    const total: f64 = @floatFromInt(s.len - k + 1);
    for (items.items) |item| {
        var name: [32]u8 = undefined;
        for (0..k) |j| name[j] = "ACGT"[@intCast((item.key >> @intCast(2 * (k - 1 - j))) & 3)];
        try out.print("{s} {d:.3}\n", .{ name[0..k], 100.0 * @as(f64, @floatFromInt(item.count)) / total });
    }
    try out.print("\n", .{});
}

fn specific(gpa: std.mem.Allocator, out: *std.Io.Writer, s: []const u8, pattern: []const u8) !void {
    var m = try count(gpa, s, pattern.len);
    defer m.deinit();
    var key: u64 = 0;
    for (pattern) |c| key = (key << 2) | code(c);
    try out.print("{d}\t{s}\n", .{ m.get(key) orelse 0, pattern });
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    const s = try generate(gpa, 2500000);
    defer gpa.free(s);
    try frequencies(gpa, out, s, 1);
    try frequencies(gpa, out, s, 2);
    for ([_][]const u8{ "GGT", "GGTA", "GGTATT", "GGTATTTTAATT", "GGTATTTTAATTTATAGT" }) |p| try specific(gpa, out, s, p);
    try out.flush();
}
