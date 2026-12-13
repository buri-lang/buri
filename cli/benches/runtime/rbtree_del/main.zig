// rbtree_del from Roc's benchmarks (Koka's rbtree-del): insert keys into a
// functional red-black tree, deleting an earlier key every 4th step, then
// count the true values. The tree is never shared, so a node taken apart
// goes on a free list and the next node built reuses it (Perceus reuse).
const std = @import("std");

const Color = enum { red, black };
const Node = struct { color: Color, l: ?*Node, k: i64, v: bool, r: ?*Node };
const Fields = struct { c: Color, l: ?*Node, k: i64, v: bool, r: ?*Node };
const Del = struct { t: ?*Node, f: bool };
const DelMin = struct { d: Del, k: i64, v: bool };
const E = error{OutOfMemory};

var gpa: std.mem.Allocator = undefined;
var free_list: ?*Node = null;

// Taking a node apart: copy its fields out, then hand the cell back.
fn take(n: *Node) Fields {
    const f: Fields = .{ .c = n.color, .l = n.l, .k = n.k, .v = n.v, .r = n.r };
    n.l = free_list;
    free_list = n;
    return f;
}

fn mk(color: Color, l: ?*Node, k: i64, v: bool, r: ?*Node) E!*Node {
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

fn setColor(t: ?*Node, color: Color) E!?*Node {
    const n = t orelse return null;
    const x = take(n);
    return try mk(color, x.l, x.k, x.v, x.r);
}

fn balanceLeft(l: ?*Node, k: i64, v: bool, r: ?*Node) E!?*Node {
    const n = take(l orelse return null);
    if (isRed(n.l)) {
        const x = take(n.l.?);
        return try mk(.red, try mk(.black, x.l, x.k, x.v, x.r), n.k, n.v, try mk(.black, n.r, k, v, r));
    }
    if (isRed(n.r)) {
        const x = take(n.r.?);
        return try mk(.red, try mk(.black, n.l, n.k, n.v, x.l), x.k, x.v, try mk(.black, x.r, k, v, r));
    }
    return try mk(.black, try mk(.red, n.l, n.k, n.v, n.r), k, v, r);
}

fn balanceRight(l: ?*Node, k: i64, v: bool, r: ?*Node) E!?*Node {
    const n = take(r orelse return null);
    if (isRed(n.l)) {
        const x = take(n.l.?);
        return try mk(.red, try mk(.black, l, k, v, x.l), x.k, x.v, try mk(.black, x.r, n.k, n.v, n.r));
    }
    if (isRed(n.r)) {
        const x = take(n.r.?);
        return try mk(.red, try mk(.black, l, k, v, n.l), n.k, n.v, try mk(.black, x.l, x.k, x.v, x.r));
    }
    return try mk(.black, l, k, v, try mk(.red, n.l, n.k, n.v, n.r));
}

fn ins(t: ?*Node, kx: i64, vx: bool) E!?*Node {
    const n = take(t orelse return try mk(.red, null, kx, vx, null));
    if (n.c == .red) {
        if (kx < n.k) return try mk(.red, try ins(n.l, kx, vx), n.k, n.v, n.r);
        return try mk(.red, n.l, n.k, n.v, try ins(n.r, kx, vx));
    }
    if (kx < n.k) {
        if (isRed(n.l)) return balanceLeft(try ins(n.l, kx, vx), n.k, n.v, n.r);
        return try mk(.black, try ins(n.l, kx, vx), n.k, n.v, n.r);
    }
    if (kx > n.k) {
        if (isRed(n.r)) return balanceRight(n.l, n.k, n.v, try ins(n.r, kx, vx));
        return try mk(.black, n.l, n.k, n.v, try ins(n.r, kx, vx));
    }
    return try mk(.black, n.l, kx, vx, n.r);
}

fn insert(t: ?*Node, k: i64, v: bool) E!?*Node {
    if (isRed(t)) return setColor(try ins(t, k, v), .black);
    return ins(t, k, v);
}

fn makeBlack(t: ?*Node) E!Del {
    if (isRed(t)) return .{ .t = try setColor(t, .black), .f = false };
    return .{ .t = t, .f = true };
}

fn rebalanceLeft(c: Color, l: ?*Node, k: i64, v: bool, r: ?*Node) E!Del {
    const n = l orelse unreachable;
    if (n.color == .black) return .{ .t = try balanceLeft(try setColor(n, .red), k, v, r), .f = c == .black };
    const x = take(n);
    return .{ .t = try mk(.black, x.l, x.k, x.v, try balanceLeft(try setColor(x.r, .red), k, v, r)), .f = false };
}

fn rebalanceRight(c: Color, l: ?*Node, k: i64, v: bool, r: ?*Node) E!Del {
    const n = r orelse unreachable;
    if (n.color == .black) return .{ .t = try balanceRight(l, k, v, try setColor(n, .red)), .f = c == .black };
    const x = take(n);
    return .{ .t = try mk(.black, try balanceRight(l, k, v, try setColor(x.l, .red)), x.k, x.v, x.r), .f = false };
}

fn delMin(t: ?*Node) E!DelMin {
    const n = take(t orelse return .{ .d = .{ .t = null, .f = false }, .k = 0, .v = false });
    if (n.l == null) {
        const d: Del = if (n.c == .black)
            (if (n.r == null) .{ .t = null, .f = true } else .{ .t = try setColor(n.r, .black), .f = false })
        else
            .{ .t = n.r, .f = false };
        return .{ .d = d, .k = n.k, .v = n.v };
    }
    const x = try delMin(n.l);
    const d = if (x.d.f) try rebalanceRight(n.c, x.d.t, n.k, n.v, n.r) else Del{ .t = try mk(n.c, x.d.t, n.k, n.v, n.r), .f = false };
    return .{ .d = d, .k = x.k, .v = x.v };
}

fn del(t: ?*Node, k: i64) E!Del {
    const n = take(t orelse return .{ .t = null, .f = false });
    if (k < n.k) {
        const d = try del(n.l, k);
        if (d.f) return rebalanceRight(n.c, d.t, n.k, n.v, n.r);
        return .{ .t = try mk(n.c, d.t, n.k, n.v, n.r), .f = false };
    }
    if (k > n.k) {
        const d = try del(n.r, k);
        if (d.f) return rebalanceLeft(n.c, n.l, n.k, n.v, d.t);
        return .{ .t = try mk(n.c, n.l, n.k, n.v, d.t), .f = false };
    }
    if (n.r == null) {
        if (n.c == .black) return makeBlack(n.l);
        return .{ .t = n.l, .f = false };
    }
    const m = try delMin(n.r);
    if (m.d.f) return rebalanceLeft(n.c, n.l, m.k, m.v, m.d.t);
    return .{ .t = try mk(n.c, n.l, m.k, m.v, m.d.t), .f = false };
}

fn delete(t: ?*Node, k: i64) E!?*Node {
    return setColor((try del(t, k)).t, .black);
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
    while (n > 0) : (n -= 1) {
        const n1 = n - 1;
        const t1 = try insert(m, n, @rem(n, 10) == 0);
        m = if (@rem(n, 4) == 0) try delete(t1, n1 + @divTrunc(total - n1, 5)) else t1;
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{foldCount(m, 0)});
    try fw.interface.flush();
}
