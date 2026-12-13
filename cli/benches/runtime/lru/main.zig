const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const CAP = 100000;

const Lru = struct {
    keys: []i64,
    vals: []i64,
    prev: []i32,
    next: []i32,
    head: i32 = -1,
    tail: i32 = -1,
    used: usize = 0,

    fn unlink(self: *Lru, e: i32) void {
        const p = self.prev[@intCast(e)];
        const n = self.next[@intCast(e)];
        if (p >= 0) self.next[@intCast(p)] = n else self.head = n;
        if (n >= 0) self.prev[@intCast(n)] = p else self.tail = p;
    }
    fn pushFront(self: *Lru, e: i32) void {
        self.prev[@intCast(e)] = -1;
        self.next[@intCast(e)] = self.head;
        if (self.head >= 0) self.prev[@intCast(self.head)] = e else self.tail = e;
        self.head = e;
    }
};

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var map: std.AutoHashMap(i64, i32) = .init(gpa);
    defer map.deinit();
    var l = Lru{
        .keys = try gpa.alloc(i64, CAP),
        .vals = try gpa.alloc(i64, CAP),
        .prev = try gpa.alloc(i32, CAP),
        .next = try gpa.alloc(i32, CAP),
    };
    defer {
        gpa.free(l.keys);
        gpa.free(l.vals);
        gpa.free(l.prev);
        gpa.free(l.next);
    }
    var hits: i64 = 0;
    var misses: i64 = 0;
    var check: i64 = 0;
    for (0..6000000) |_| {
        const key = @rem(nextRand(), 200000);
        if (map.get(key)) |e| {
            const ei: usize = @intCast(e);
            hits += 1;
            check = @rem(check + l.vals[ei], 1000000007);
            l.vals[ei] += 1;
            l.unlink(e);
            l.pushFront(e);
        } else {
            misses += 1;
            var e: i32 = undefined;
            if (l.used < CAP) {
                e = @intCast(l.used);
                l.used += 1;
            } else {
                e = l.tail;
                l.unlink(e);
                _ = map.remove(l.keys[@intCast(e)]);
            }
            l.keys[@intCast(e)] = key;
            l.vals[@intCast(e)] = @rem(key, 1000);
            l.pushFront(e);
            try map.put(key, e);
        }
    }
    var order: i64 = 0;
    var n: usize = 0;
    var e = l.head;
    while (e >= 0 and n < 1000) : (n += 1) {
        order = @rem(order * 31 + l.keys[@intCast(e)], 1000000007);
        e = l.next[@intCast(e)];
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d} {d}\n", .{ hits, misses, check, order });
    try fw.interface.flush();
}
