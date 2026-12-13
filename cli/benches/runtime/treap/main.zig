const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const Node = struct { key: i64, val: i64, pri: i64, l: ?*Node = null, r: ?*Node = null };

fn split(t: ?*Node, key: i64, l: *?*Node, r: *?*Node) void {
    const n = t orelse {
        l.* = null;
        r.* = null;
        return;
    };
    if (n.key < key) {
        split(n.r, key, &n.r, r);
        l.* = n;
    } else {
        split(n.l, key, l, &n.l);
        r.* = n;
    }
}

fn merge(l: ?*Node, r: ?*Node) ?*Node {
    const a = l orelse return r;
    const b = r orelse return l;
    if (a.pri > b.pri) {
        a.r = merge(a.r, b);
        return a;
    }
    b.l = merge(a, b.l);
    return b;
}

fn insert(t: ?*Node, n: *Node) *Node {
    const cur = t orelse return n;
    if (n.pri > cur.pri) {
        split(cur, n.key, &n.l, &n.r);
        return n;
    }
    if (n.key < cur.key) cur.l = insert(cur.l, n) else cur.r = insert(cur.r, n);
    return cur;
}

fn erase(gpa: std.mem.Allocator, t: ?*Node, key: i64, found: *bool) ?*Node {
    const cur = t orelse return null;
    if (cur.key == key) {
        const m = merge(cur.l, cur.r);
        gpa.destroy(cur);
        found.* = true;
        return m;
    }
    if (key < cur.key) cur.l = erase(gpa, cur.l, key, found) else cur.r = erase(gpa, cur.r, key, found);
    return cur;
}

fn find(t: ?*Node, key: i64) ?*Node {
    var cur = t;
    while (cur) |n| {
        if (n.key == key) return n;
        cur = if (key < n.key) n.l else n.r;
    }
    return null;
}

fn walk(t: ?*Node, h: *i64, n: *i64) void {
    const node = t orelse return;
    walk(node.l, h, n);
    h.* = @rem(h.* * 31 + node.key + node.val, 1000000007);
    n.* += 1;
    walk(node.r, h, n);
}

fn destroy(gpa: std.mem.Allocator, t: ?*Node) void {
    const node = t orelse return;
    destroy(gpa, node.l);
    destroy(gpa, node.r);
    gpa.destroy(node);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var root: ?*Node = null;
    for (0..1000000) |_| {
        const key = @rem(nextRand(), 4000000);
        const pri = nextRand();
        if (find(root, key)) |f| {
            f.val += 1;
            continue;
        }
        const n = try gpa.create(Node);
        n.* = .{ .key = key, .val = 1, .pri = pri };
        root = insert(root, n);
    }
    var hits: i64 = 0;
    var sum: i64 = 0;
    for (0..1000000) |_| {
        if (find(root, @rem(nextRand(), 4000000))) |f| {
            hits += 1;
            sum += f.val;
        }
    }
    var removed: i64 = 0;
    for (0..500000) |_| {
        var found = false;
        root = erase(gpa, root, @rem(nextRand(), 4000000), &found);
        if (found) removed += 1;
    }
    var h: i64 = 0;
    var n: i64 = 0;
    walk(root, &h, &n);
    destroy(gpa, root);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d} {d} {d}\n", .{ hits, sum, removed, n, h });
    try fw.interface.flush();
}
