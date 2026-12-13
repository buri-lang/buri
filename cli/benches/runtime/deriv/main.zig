// deriv from Roc's benchmarks (Koka's deriv): repeatedly differentiate
// x^x symbolically, simplifying as the tree is built, and count its nodes.
const std = @import("std");

const Tag = enum { val, var_, add, mul, pow, ln };

const Expr = struct {
    tag: Tag,
    n: i64 = 0,
    name: []const u8 = "",
    l: *const Expr = undefined,
    r: *const Expr = undefined,
};
const E = *const Expr;

// Subtrees are shared, so every node lives in one arena.
var arena: std.mem.Allocator = undefined;

fn mk(e: Expr) error{OutOfMemory}!E {
    const p = try arena.create(Expr);
    p.* = e;
    return p;
}
fn val(n: i64) !E {
    return mk(.{ .tag = .val, .n = n });
}
fn bin(t: Tag, l: E, r: E) !E {
    return mk(.{ .tag = t, .l = l, .r = r });
}
fn isVal(e: E, n: i64) bool {
    return e.tag == .val and e.n == n;
}

fn pown(a: i64, n: i64) i64 {
    if (n == 0) return 1;
    if (n == 1) return a;
    const b = pown(a, @divTrunc(n, 2));
    return b * b * (if (@rem(n, 2) == 0) 1 else a);
}

fn add(a: E, b: E) !E {
    if (a.tag == .val and b.tag == .val) return val(a.n + b.n);
    if (isVal(a, 0)) return b;
    if (isVal(b, 0)) return a;
    if (b.tag == .val) return add(b, a);
    if (a.tag == .val and b.tag == .add and b.l.tag == .val) return add(try val(a.n + b.l.n), b.r);
    if (b.tag == .add and b.l.tag == .val) return add(b.l, try add(a, b.r));
    if (a.tag == .add) return add(a.l, try add(a.r, b));
    return bin(.add, a, b);
}

fn mul(a: E, b: E) !E {
    if (a.tag == .val and b.tag == .val) return val(a.n * b.n);
    if (isVal(a, 0) or isVal(b, 0)) return val(0);
    if (isVal(a, 1)) return b;
    if (isVal(b, 1)) return a;
    if (b.tag == .val) return mul(b, a);
    if (a.tag == .val and b.tag == .mul and b.l.tag == .val) return mul(try val(a.n * b.l.n), b.r);
    if (b.tag == .mul and b.l.tag == .val) return mul(b.l, try mul(a, b.r));
    if (a.tag == .mul) return mul(a.l, try mul(a.r, b));
    return bin(.mul, a, b);
}

fn pow(a: E, b: E) !E {
    if (a.tag == .val and b.tag == .val) return val(pown(a.n, b.n));
    if (isVal(b, 0)) return val(1);
    if (isVal(b, 1)) return a;
    if (isVal(a, 0)) return val(0);
    return bin(.pow, a, b);
}

fn ln(f: E) !E {
    if (isVal(f, 1)) return val(0);
    return mk(.{ .tag = .ln, .l = f });
}

fn d(x: []const u8, e: E) error{OutOfMemory}!E {
    return switch (e.tag) {
        .val => val(0),
        .var_ => val(if (std.mem.eql(u8, x, e.name)) 1 else 0),
        .add => add(try d(x, e.l), try d(x, e.r)),
        .mul => add(try mul(e.l, try d(x, e.r)), try mul(e.r, try d(x, e.l))),
        .pow => blk: {
            const f = e.l;
            const g = e.r;
            break :blk mul(try pow(f, g), try add(
                try mul(try mul(g, try d(x, f)), try pow(f, try val(-1))),
                try mul(try ln(f), try d(x, g)),
            ));
        },
        .ln => mul(try d(x, e.l), try pow(e.l, try val(-1))),
    };
}

fn count(e: E) i64 {
    return switch (e.tag) {
        .val, .var_ => 1,
        .ln => count(e.l),
        else => count(e.l) + count(e.r),
    };
}

pub fn main(init: std.process.Init) !void {
    var state = std.heap.ArenaAllocator.init(init.gpa);
    defer state.deinit();
    arena = state.allocator();
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    const n = 10;
    const x = try mk(.{ .tag = .var_, .name = "x" });
    var f = try pow(x, x);
    for (0..n) |i| {
        f = try d("x", f);
        try out.print("{d} count: {d}\n", .{ i + 1, count(f) });
    }
    try out.flush();
}
