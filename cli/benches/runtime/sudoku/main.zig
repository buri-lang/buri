const std = @import("std");

const PUZZLES = [_][]const u8{
    "8..........36......7..9.2...5...7.......457.....1...3...1....68..85...1..9....4..",
    "4.....8.5.3..........7......2.....6.....8.4......1.......6.3.7.5..2.....1.4......",
    "52...6.........7.13...........4..8..6......5...........418.........3..2...87.....",
    "6.....8.3.4.7.................5.4.7.3..2.....1.6.......2.....5.....8.6......1....",
    "48.3............71.2.......7.5....6....2..8.............1.76...3.....4......5....",
    "....14....3....2...7..........9...3.6.1.............8.2.....1.4....5.6.....7.8...",
    ".......39.....1..5..3.5.8....8.9...6.7...2..1..4.......9.8..5..2....6..4..7......",
    "1....7.9..3..2...8..96..5....53..9...1..8...26....4...3......1..4......7..7...3..",
};

/// Bitmask backtracking; always branches on the empty square with fewest candidates.
const Board = struct {
    grid: [81]i32 = @splat(0),
    rows: [9]i32 = @splat(0),
    cols: [9]i32 = @splat(0),
    boxes: [9]i32 = @splat(0),
    nodes: i64 = 0,
};

fn popcount9(x0: i32) i32 {
    var x = x0;
    var c: i32 = 0;
    while (x != 0) {
        x &= x - 1;
        c += 1;
    }
    return c;
}

fn solve(b: *Board) bool {
    b.nodes += 1;
    var best: ?usize = null;
    var best_count: i32 = 10;
    var best_mask: i32 = 0;
    for (0..81) |i| {
        if (b.grid[i] != 0) continue;
        const r = i / 9;
        const c = i % 9;
        const x = (r / 3) * 3 + c / 3;
        const mask = ~(b.rows[r] | b.cols[c] | b.boxes[x]) & 0x1FF;
        const count = popcount9(mask);
        if (count < best_count) {
            best = i;
            best_count = count;
            best_mask = mask;
            if (count <= 1) break;
        }
    }
    const at = best orelse return true;
    if (best_count == 0) return false;
    const r = at / 9;
    const c = at % 9;
    const x = (r / 3) * 3 + c / 3;
    for (0..9) |d| {
        const bit = @as(i32, 1) << @intCast(d);
        if (best_mask & bit == 0) continue;
        b.grid[at] = @as(i32, @intCast(d)) + 1;
        b.rows[r] |= bit;
        b.cols[c] |= bit;
        b.boxes[x] |= bit;
        if (solve(b)) return true;
        b.rows[r] &= ~bit;
        b.cols[c] &= ~bit;
        b.boxes[x] &= ~bit;
    }
    b.grid[at] = 0;
    return false;
}

pub fn main(init: std.process.Init) !void {
    var buf: [1024]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    var check: i64 = 0;
    for (0..60) |round| {
        for (PUZZLES) |p| {
            var b = Board{};
            for (p, 0..) |ch, i| {
                if (ch >= '1' and ch <= '9') {
                    const d: u5 = @intCast(ch - '1');
                    const r = i / 9;
                    const c = i % 9;
                    b.grid[i] = @as(i32, d) + 1;
                    b.rows[r] |= @as(i32, 1) << d;
                    b.cols[c] |= @as(i32, 1) << d;
                    b.boxes[(r / 3) * 3 + c / 3] |= @as(i32, 1) << d;
                }
            }
            const ok = solve(&b);
            var h: i64 = 0;
            for (b.grid) |g| h = @rem(h * 10 + g, 1000000007);
            check = @rem(check * 31 + h + b.nodes, 1000000007);
            if (round == 0) {
                try out.print("{d} {d} ", .{ @intFromBool(ok), b.nodes });
                for (b.grid[0..9]) |g| try out.print("{d}", .{g});
                try out.print("\n", .{});
            }
        }
    }
    try out.print("{d}\n", .{check});
    try out.flush();
}
