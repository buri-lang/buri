// rbtree, Koka's rbtree benchmark as Roc's rbtree-ck writes its insert:
// insert 4,200,000 keys into a functional red-black tree, then count the
// true values. The tree is never shared, so a node taken apart goes on a
// free list and the next node built reuses it (what Perceus reuse does).
const std = @import("std");

const Color = enum { red, black };
const Node = struct { color: Color, l: ?*Node, k: i64, v: bool, r: ?*Node };

var gpa: std.mem.Allocator = undefined;
var free_list: ?*Node = null;

fn consume(t: *Node) void {
    t.l = free_list;
    free_list = t;
}

fn mk(color: Color, l: ?*Node, k: i64, v: bool, r: ?*Node) !*Node {
    const t = if (free_list) |f| blk: {
        free_list = f.l;
        break :blk f;
    } else try gpa.create(Node);
    t.* = .{ .color = color, .l = l, .k = k, .v = v, .r = r };
    return t;
}

fn isRed(t: ?*Node) bool {
    return if (t) |n| n.color == .red else false;
}

fn balance1(kv: i64, vv: bool, t: ?*Node, tree2: *Node) !*Node {
    const l = tree2.l;
    const r = tree2.r;
    const k2 = tree2.k;
    const v2 = tree2.v;
    consume(tree2);
    if (isRed(l)) {
        const x = l.?;
        const xl = x.l;
        const xr = x.r;
        const xk = x.k;
        const xv = x.v;
        consume(x);
        return mk(.red, try mk(.black, xl, xk, xv, xr), k2, v2, try mk(.black, r, kv, vv, t));
    }
    if (isRed(r)) {
        const x = r.?;
        const xl = x.l;
        const xr = x.r;
        const xk = x.k;
        const xv = x.v;
        consume(x);
        return mk(.red, try mk(.black, l, k2, v2, xl), xk, xv, try mk(.black, xr, kv, vv, t));
    }
    return mk(.black, try mk(.red, l, k2, v2, r), kv, vv, t);
}

fn balance2(t: ?*Node, kv: i64, vv: bool, tree2: *Node) !*Node {
    const l = tree2.l;
    const r = tree2.r;
    const k2 = tree2.k;
    const v2 = tree2.v;
    consume(tree2);
    if (isRed(l)) {
        const x = l.?;
        const xl = x.l;
        const xr = x.r;
        const xk = x.k;
        const xv = x.v;
        consume(x);
        return mk(.red, try mk(.black, t, kv, vv, xl), xk, xv, try mk(.black, xr, k2, v2, r));
    }
    if (isRed(r)) {
        const x = r.?;
        const xl = x.l;
        const xr = x.r;
        const xk = x.k;
        const xv = x.v;
        consume(x);
        return mk(.red, try mk(.black, t, kv, vv, l), k2, v2, try mk(.black, xl, xk, xv, xr));
    }
    return mk(.black, t, kv, vv, try mk(.red, l, k2, v2, r));
}

fn ins(t: ?*Node, kx: i64, vx: bool) error{OutOfMemory}!*Node {
    const n = t orelse return mk(.red, null, kx, vx, null);
    const a = n.l;
    const b = n.r;
    const ky = n.k;
    const vy = n.v;
    const color = n.color;
    consume(n);
    if (color == .red) {
        if (kx < ky) return mk(.red, try ins(a, kx, vx), ky, vy, b);
        return mk(.red, a, ky, vy, try ins(b, kx, vx));
    }
    if (kx < ky) {
        if (isRed(a)) return balance1(ky, vy, b, try ins(a, kx, vx));
        return mk(.black, try ins(a, kx, vx), ky, vy, b);
    }
    if (ky < kx) {
        if (isRed(b)) return balance2(a, ky, vy, try ins(b, kx, vx));
        return mk(.black, a, ky, vy, try ins(b, kx, vx));
    }
    return mk(.black, a, kx, vx, b);
}

fn insert(t: ?*Node, k: i64, v: bool) !*Node {
    const red = isRed(t);
    const r = try ins(t, k, v);
    if (red) r.color = .black; // set_black on a node nothing else holds
    return r;
}

fn foldCount(t0: ?*Node, acc0: i64) i64 {
    var t = t0;
    var acc = acc0;
    while (t) |n| : (t = n.r) acc = foldCount(n.l, acc) + @intFromBool(n.v);
    return acc;
}

pub fn main(init: std.process.Init) !void {
    gpa = init.gpa;
    const total: i64 = 4200000;
    var m: ?*Node = null;
    var n: i64 = total;
    while (n > 0) : (n -= 1) m = try insert(m, n, @rem(n, 10) == 0);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{foldCount(m, 0)});
    try fw.interface.flush();
}
