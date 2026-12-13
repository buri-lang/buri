const std = @import("std");

/// Rabinowitz-Wagon spigot: n digits of pi with plain i64 arithmetic.
pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: i64 = 10000;
    const len: usize = @intCast(@divTrunc(n * 10, 3) + 1);
    const a = try gpa.alloc(i64, len);
    defer gpa.free(a);
    @memset(a, 2);
    var digits: std.ArrayList(u8) = .empty;
    defer digits.deinit(gpa);
    var nines: usize = 0;
    var predigit: i64 = 0;
    var j: i64 = 1;
    while (j <= n) : (j += 1) {
        var q: i64 = 0;
        var i: usize = len;
        while (i > 0) : (i -= 1) {
            const x = 10 * a[i - 1] + q * @as(i64, @intCast(i));
            const d = 2 * @as(i64, @intCast(i)) - 1;
            a[i - 1] = @rem(x, d);
            q = @divTrunc(x, d);
        }
        a[0] = @rem(q, 10);
        q = @divTrunc(q, 10);
        if (q == 9) {
            nines += 1;
        } else if (q == 10) {
            try digits.append(gpa, '0' + @as(u8, @intCast(predigit + 1)));
            try digits.appendNTimes(gpa, '0', nines);
            predigit = 0;
            nines = 0;
        } else {
            if (j > 1) try digits.append(gpa, '0' + @as(u8, @intCast(predigit)));
            predigit = q;
            try digits.appendNTimes(gpa, '9', nines);
            nines = 0;
        }
    }
    try digits.append(gpa, '0' + @as(u8, @intCast(predigit)));
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    var k: usize = 0;
    while (k < digits.items.len) : (k += 10) {
        const m = @min(digits.items.len - k, 10);
        try out.writeAll(digits.items[k .. k + m]);
        for (m..10) |_| try out.writeAll(" ");
        try out.print("\t:{d}\n", .{k + m});
    }
    try out.flush();
}
