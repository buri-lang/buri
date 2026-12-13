const std = @import("std");

pub fn main(init: std.process.Init) !void {
    const n: usize = 11;
    var perm: [16]usize = undefined;
    var perm1: [16]usize = undefined;
    var count: [16]usize = undefined;
    var maxflips: i64 = 0;
    var checksum: i64 = 0;
    var permcount: i64 = 0;
    for (0..n) |i| perm1[i] = i;
    var r = n;
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    while (true) {
        while (r != 1) : (r -= 1) count[r - 1] = r;
        @memcpy(perm[0..n], perm1[0..n]);
        var flips: i64 = 0;
        while (perm[0] != 0) {
            std.mem.reverse(usize, perm[0 .. perm[0] + 1]);
            flips += 1;
        }
        maxflips = @max(maxflips, flips);
        checksum += if (@rem(permcount, 2) == 0) flips else -flips;
        while (true) {
            if (r == n) {
                try out.print("{d}\nPfannkuchen({d}) = {d}\n", .{ checksum, n, maxflips });
                try out.flush();
                return;
            }
            const p0 = perm1[0];
            for (0..r) |i| perm1[i] = perm1[i + 1];
            perm1[r] = p0;
            count[r] -= 1;
            if (count[r] > 0) break;
            r += 1;
        }
        permcount += 1;
    }
}
