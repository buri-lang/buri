const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const N = 4000000;

const Dsu = struct {
    parent: []i32,
    size: []i32,

    fn find(self: *Dsu, start: usize) usize {
        var x = start;
        while (@as(usize, @intCast(self.parent[x])) != x) {
            const gp = self.parent[@intCast(self.parent[x])];
            self.parent[x] = gp;
            x = @intCast(gp);
        }
        return x;
    }
    fn unite(self: *Dsu, a0: usize, b0: usize) bool {
        var a = self.find(a0);
        var b = self.find(b0);
        if (a == b) return false;
        if (self.size[a] < self.size[b]) std.mem.swap(usize, &a, &b);
        self.parent[b] = @intCast(a);
        self.size[a] += self.size[b];
        return true;
    }
};

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var d = Dsu{ .parent = try gpa.alloc(i32, N), .size = try gpa.alloc(i32, N) };
    defer gpa.free(d.parent);
    defer gpa.free(d.size);
    for (d.parent, d.size, 0..) |*p, *s, i| {
        p.* = @intCast(i);
        s.* = 1;
    }
    var components: i64 = N;
    var same: i64 = 0;
    var check: i64 = 0;
    for (0..4) |_| {
        for (0..1000000) |_| {
            const a: usize = @intCast(@rem(nextRand(), N));
            const b: usize = @intCast(@rem(nextRand(), N));
            if (d.unite(a, b)) components -= 1;
        }
        for (0..2000000) |_| {
            const a: usize = @intCast(@rem(nextRand(), N));
            const b: usize = @intCast(@rem(nextRand(), N));
            if (d.find(a) == d.find(b)) same += 1;
        }
        check = @rem(check * 31 + components, 1000000007);
    }
    var largest: i32 = 0;
    for (0..N) |i| {
        if (@as(usize, @intCast(d.parent[i])) == i and d.size[i] > largest) largest = d.size[i];
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d} {d}\n", .{ components, same, largest, check });
    try fw.interface.flush();
}
