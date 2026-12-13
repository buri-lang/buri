const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

/// Bottom-up merge sort, ping-ponging between the slice and one buffer.
fn mergeSort(a: []i64, tmp: []i64) void {
    const n = a.len;
    var src = a;
    var dst = tmp;
    var width: usize = 1;
    while (width < n) : (width *= 2) {
        var lo: usize = 0;
        while (lo < n) : (lo += 2 * width) {
            const mid = @min(lo + width, n);
            const hi = @min(lo + 2 * width, n);
            var i = lo;
            var j = mid;
            var k = lo;
            while (i < mid and j < hi) : (k += 1) {
                if (src[j] < src[i]) {
                    dst[k] = src[j];
                    j += 1;
                } else {
                    dst[k] = src[i];
                    i += 1;
                }
            }
            @memcpy(dst[k .. k + mid - i], src[i..mid]);
            k += mid - i;
            @memcpy(dst[k .. k + hi - j], src[j..hi]);
        }
        const t = src;
        src = dst;
        dst = t;
    }
    if (src.ptr != a.ptr) @memcpy(a, src);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    const n: usize = 3000000;
    const a = try gpa.alloc(i64, n);
    defer gpa.free(a);
    const tmp = try gpa.alloc(i64, n);
    defer gpa.free(tmp);
    var check: i64 = 0;
    for (0..3) |_| {
        for (a) |*x| x.* = @rem(nextRand(), 1000000000);
        mergeSort(a, tmp);
        var sorted: i64 = 1;
        for (1..n) |i| {
            if (a[i - 1] > a[i]) sorted = 0;
        }
        var i: usize = 0;
        while (i < n) : (i += 1000) check = @rem(check * 31 + a[i], 1000000007);
        check = @rem(check + sorted, 1000000007);
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} {d} {d}\n", .{ a[0], a[n / 2], check });
    try fw.interface.flush();
}
