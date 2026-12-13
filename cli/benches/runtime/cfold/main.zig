// cfold from Roc's benchmarks (Koka's cfold): build an expression tree,
// reassociate and constant-fold it, and evaluate both versions.
const std = @import("std");

const Tag = enum { add, mul, val, var_ };

const Expr = struct {
    tag: Tag,
    v: i64 = 0,
    l: *const Expr = undefined,
    r: *const Expr = undefined,
};

// Nodes are shared between trees, so they live in an arena reset once per round.
var arena: std.mem.Allocator = undefined;

fn node(e: Expr) !*const Expr {
    const p = try arena.create(Expr);
    p.* = e;
    return p;
}

fn mkExpr(n: i64, v: i64) !*const Expr {
    if (n == 0) return if (v == 0) node(.{ .tag = .var_, .v = 1 }) else node(.{ .tag = .val, .v = v });
    return node(.{ .tag = .add, .l = try mkExpr(n - 1, v + 1), .r = try mkExpr(n - 1, @max(v - 1, 0)) });
}

fn appendOp(t: Tag, e1: *const Expr, e2: *const Expr) !*const Expr {
    if (e1.tag == t) return node(.{ .tag = t, .l = e1.l, .r = try appendOp(t, e1.r, e2) });
    return node(.{ .tag = t, .l = e1, .r = e2 });
}

fn eval(e: *const Expr) i64 {
    return switch (e.tag) {
        .var_ => 0,
        .val => e.v,
        .add => eval(e.l) + eval(e.r),
        .mul => eval(e.l) * eval(e.r),
    };
}

fn reassoc(e: *const Expr) !*const Expr {
    return switch (e.tag) {
        .add, .mul => appendOp(e.tag, try reassoc(e.l), try reassoc(e.r)),
        else => e,
    };
}

fn combine(t: Tag, a: i64, b: i64) i64 {
    return if (t == .add) a + b else a * b;
}

fn constFolding(e: *const Expr) !*const Expr {
    if (e.tag != .add and e.tag != .mul) return e;
    const x1 = try constFolding(e.l);
    const x2 = try constFolding(e.r);
    const t = e.tag;
    if (x1.tag == .val) {
        const a = x1.v;
        if (x2.tag == .val) return node(.{ .tag = .val, .v = combine(t, a, x2.v) });
        if (x2.tag == t and x2.l.tag == .val)
            return node(.{ .tag = t, .l = try node(.{ .tag = .val, .v = combine(t, a, x2.l.v) }), .r = x2.r });
        if (x2.tag == t and x2.r.tag == .val)
            return node(.{ .tag = t, .l = try node(.{ .tag = .val, .v = combine(t, a, x2.r.v) }), .r = x2.l });
    }
    return node(.{ .tag = t, .l = x1, .r = x2 });
}

pub fn main(init: std.process.Init) !void {
    var state = std.heap.ArenaAllocator.init(init.gpa);
    defer state.deinit();
    arena = state.allocator();
    const n = 16;
    const rounds = 200;
    var unoptimized: i64 = 0;
    var optimized: i64 = 0;
    for (0..rounds) |_| {
        const e = try mkExpr(n, 1);
        unoptimized = eval(e);
        optimized = eval(try constFolding(try reassoc(e)));
        _ = state.reset(.retain_capacity);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} & {d}\n", .{ unoptimized, optimized });
    try fw.interface.flush();
}
