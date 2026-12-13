const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const W: i64 = 2000;
const H: i64 = 2000;

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = @intCast(W * H);
    const wall = try gpa.alloc(bool, n);
    defer gpa.free(wall);
    for (wall) |*c| c.* = @rem(nextRand(), 100) < 30;
    const dist = try gpa.alloc(i32, n);
    defer gpa.free(dist);
    const queue = try gpa.alloc(i32, n);
    defer gpa.free(queue);
    const dirs = [4][2]i64{ .{ 1, 0 }, .{ -1, 0 }, .{ 0, 1 }, .{ 0, -1 } };
    var buf: [1024]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    var check: i64 = 0;
    for (0..12) |round| {
        const start: usize = @intCast(@rem(nextRand(), W * H));
        wall[start] = false;
        @memset(dist, -1);
        var head: usize = 0;
        var tail: usize = 0;
        dist[start] = 0;
        queue[tail] = @intCast(start);
        tail += 1;
        var reached: i64 = 0;
        var total: i64 = 0;
        var far: i64 = 0;
        while (head < tail) {
            const at: i64 = queue[head];
            head += 1;
            const x = @rem(at, W);
            const y = @divTrunc(at, W);
            const d = dist[@intCast(at)];
            reached += 1;
            total += d;
            far = @max(far, d);
            for (dirs) |dir| {
                const nx = x + dir[0];
                const ny = y + dir[1];
                if (nx < 0 or nx >= W or ny < 0 or ny >= H) continue;
                const nb: usize = @intCast(ny * W + nx);
                if (wall[nb] or dist[nb] >= 0) continue;
                dist[nb] = d + 1;
                queue[tail] = @intCast(nb);
                tail += 1;
            }
        }
        check = @rem(check * 31 + reached * 7 + total + far, 1000000007);
        if (round == 0) try out.print("{d} {d} {d}\n", .{ reached, total, far });
    }
    try out.print("{d}\n", .{check});
    try out.flush();
}
