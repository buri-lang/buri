// nqueens from Roc's benchmarks (Koka's nqueens): build every solution as a
// cons list of queen positions, sharing tails between solutions.
const std = @import("std");

const Row = struct { q: i64, next: ?*const Row };
const Sol = struct { row: ?*const Row, next: ?*const Sol };

fn safe(queen: i64, diagonal0: i64, xs0: ?*const Row) bool {
    var diagonal = diagonal0;
    var xs = xs0;
    while (xs) |x| : (xs = x.next) {
        const q = x.q;
        if (!(queen != q and queen != q + diagonal and queen != q - diagonal)) return false;
        diagonal += 1;
    }
    return true;
}

fn appendSafe(a: std.mem.Allocator, k0: i64, soln: ?*const Row, solns0: ?*const Sol) !?*const Sol {
    var k = k0;
    var solns = solns0;
    while (k > 0) : (k -= 1) {
        if (safe(k, 1, soln)) {
            const r = try a.create(Row);
            r.* = .{ .q = k, .next = soln };
            const s = try a.create(Sol);
            s.* = .{ .row = r, .next = solns };
            solns = s;
        }
    }
    return solns;
}

fn extend(a: std.mem.Allocator, n: i64, acc0: ?*const Sol, solutions0: ?*const Sol) !?*const Sol {
    var acc = acc0;
    var solutions = solutions0;
    while (solutions) |s| : (solutions = s.next) acc = try appendSafe(a, n, s.row, acc);
    return acc;
}

fn findSolutions(a: std.mem.Allocator, n: i64, k: i64) !?*const Sol {
    if (k <= 0) {
        const s = try a.create(Sol);
        s.* = .{ .row = null, .next = null };
        return s;
    }
    return extend(a, n, null, try findSolutions(a, n, k - 1));
}

pub fn main(init: std.process.Init) !void {
    // Solutions share their tails, so cells live in one arena.
    var state = std.heap.ArenaAllocator.init(init.gpa);
    defer state.deinit();
    const n = 13;
    var length: i64 = 0;
    var s = try findSolutions(state.allocator(), n, n);
    while (s) |x| : (s = x.next) length += 1;
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{length});
    try fw.interface.flush();
}
