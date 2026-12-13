const std = @import("std");

fn isPrime(n: i64) bool {
    var d: i64 = 3;
    while (d * d <= n) : (d += 2) {
        if (@rem(n, d) == 0) return false;
    }
    return true;
}

pub fn main(init: std.process.Init) !void {
    var found: i64 = 1;
    var n: i64 = 3;
    while (n < 2000000) : (n += 2) {
        if (isPrime(n)) found += 1;
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d}\n", .{found});
    try fw.interface.flush();
}
