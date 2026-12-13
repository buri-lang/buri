// rbtree_ck from Roc's benchmarks (Koka's rbtree-ck): insert n keys into a
// persistent red-black tree, keeping every 5th version alive, then count
// the true values in the final tree.
const std = @import("std");

const Color = enum { red, black };
const Node = struct { color: Color, l: Tree, k: i64, v: bool, r: Tree };
const Tree = ?*const Node;

// Versions share nodes, so every node lives in one arena.
var arena: std.mem.Allocator = undefined;

fn mk(color: Color, l: Tree, k: i64, v: bool, r: Tree) !*const Node {
    const p = try arena.create(Node);
    p.* = .{ .color = color, .l = l, .k = k, .v = v, .r = r };
    return p;
}

fn isRed(t: Tree) bool {
    return if (t) |n| n.color == .red else false;
}

fn balance1(kv: i64, vv: bool, t: Tree, n: *const Node) !*const Node {
    if (isRed(n.l)) {
        const l = n.l.?;
        return mk(.red, try mk(.black, l.l, l.k, l.v, l.r), n.k, n.v, try mk(.black, n.r, kv, vv, t));
    }
    if (isRed(n.r)) {
        const r = n.r.?;
        return mk(.red, try mk(.black, n.l, n.k, n.v, r.l), r.k, r.v, try mk(.black, r.r, kv, vv, t));
    }
    return mk(.black, try mk(.red, n.l, n.k, n.v, n.r), kv, vv, t);
}

fn balance2(t: Tree, kv: i64, vv: bool, n: *const Node) !*const Node {
    if (isRed(n.l)) {
        const l = n.l.?;
        return mk(.red, try mk(.black, t, kv, vv, l.l), l.k, l.v, try mk(.black, l.r, n.k, n.v, n.r));
    }
    if (isRed(n.r)) {
        const r = n.r.?;
        return mk(.red, try mk(.black, t, kv, vv, n.l), n.k, n.v, try mk(.black, r.l, r.k, r.v, r.r));
    }
    return mk(.black, t, kv, vv, try mk(.red, n.l, n.k, n.v, n.r));
}

fn ins(t: Tree, kx: i64, vx: bool) error{OutOfMemory}!*const Node {
    const n = t orelse return mk(.red, null, kx, vx, null);
    const a = n.l;
    const b = n.r;
    const ky = n.k;
    const vy = n.v;
    if (n.color == .red) {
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

fn insert(t: Tree, k: i64, v: bool) !*const Node {
    const r = try ins(t, k, v);
    if (isRed(t)) return mk(.black, r.l, r.k, r.v, r.r);
    return r;
}

fn foldCount(t0: Tree, acc0: i64) i64 {
    var t = t0;
    var acc = acc0;
    while (t) |n| : (t = n.r) {
        acc = foldCount(n.l, acc) + @intFromBool(n.v);
    }
    return acc;
}

pub fn main(init: std.process.Init) !void {
    var state = std.heap.ArenaAllocator.init(init.gpa);
    defer state.deinit();
    arena = state.allocator();
    const total: i64 = 1000000;
    const freq = 5;
    var m: Tree = null;
    var versions: std.ArrayList(Tree) = .empty;
    var n: i64 = total;
    while (n > 0) : (n -= 1) {
        const m1 = try insert(m, n, @rem(n, 10) == 0);
        if (@rem(n, freq) == 0) try versions.append(arena, m1);
        m = m1;
    }
    try versions.append(arena, m);
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{foldCount(versions.items[versions.items.len - 1], 0)});
    try fw.interface.flush();
}
