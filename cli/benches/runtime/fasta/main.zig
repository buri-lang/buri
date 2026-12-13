const std = @import("std");

const IM: i64 = 139968;
const IA: i64 = 3877;
const IC: i64 = 29573;
const WIDTH = 60;

const ALU = "GGCCGGGCGCGGTGGCTCACGCCTGTAATCCCAGCACTTTGGGAGGCCGAGGCGGGCGGATCACCTGAGGTCAGGAGTTCGAGACCAGCCTGGCCAACATGG" ++
    "TGAAACCCCGTCTCTACTAAAAATACAAAAATTAGCCGGGCGTGGTGGCGCGCGCCTGTAATCCCAGCTACTCGGGAGGCTGAGGCAGGAGAATCGCTTGAA" ++
    "CCCGGGAGGCGGAGGTTGCAGTGAGCCGAGATCGCGCCACTGCACTCCAGCCTGGGCGACAGAGCGAGACTCCGTCTCAAAAA";

const Freq = struct { c: u8, p: f64 };
const IUB = [_]Freq{
    .{ .c = 'a', .p = 0.27 }, .{ .c = 'c', .p = 0.12 }, .{ .c = 'g', .p = 0.12 }, .{ .c = 't', .p = 0.27 },
    .{ .c = 'B', .p = 0.02 }, .{ .c = 'D', .p = 0.02 }, .{ .c = 'H', .p = 0.02 }, .{ .c = 'K', .p = 0.02 },
    .{ .c = 'M', .p = 0.02 }, .{ .c = 'N', .p = 0.02 }, .{ .c = 'R', .p = 0.02 }, .{ .c = 'S', .p = 0.02 },
    .{ .c = 'V', .p = 0.02 }, .{ .c = 'W', .p = 0.02 }, .{ .c = 'Y', .p = 0.02 },
};
const HOMO = [_]Freq{
    .{ .c = 'a', .p = 0.3029549426680 }, .{ .c = 'c', .p = 0.1979883004921 },
    .{ .c = 'g', .p = 0.1975473066391 }, .{ .c = 't', .p = 0.3015094502008 },
};

const Rng = struct {
    last: i64 = 42,
    fn next(self: *Rng, max: f64) f64 {
        self.last = @rem(self.last * IA + IC, IM);
        return max * @as(f64, @floatFromInt(self.last)) / @as(f64, @floatFromInt(IM));
    }
};

/// The output sink: a buffer that is hashed whenever it fills.
const Sink = struct {
    buf: [65536]u8 = undefined,
    len: usize = 0,
    hash: u32 = 0,
    total: u64 = 0,
    fn flush(self: *Sink) void {
        for (self.buf[0..self.len]) |b| self.hash = self.hash *% 31 +% b;
        self.total += self.len;
        self.len = 0;
    }
    fn put(self: *Sink, s: []const u8) void {
        if (self.len + s.len > self.buf.len) self.flush();
        @memcpy(self.buf[self.len .. self.len + s.len], s);
        self.len += s.len;
    }
};

fn repeatFasta(out: *Sink, header: []const u8, s: []const u8, n0: usize) void {
    out.put(header);
    var n = n0;
    var pos: usize = 0;
    var line: [WIDTH + 1]u8 = undefined;
    while (n > 0) {
        const m = @min(n, WIDTH);
        for (line[0..m]) |*c| {
            c.* = s[pos];
            pos += 1;
            if (pos == s.len) pos = 0;
        }
        line[m] = '\n';
        out.put(line[0 .. m + 1]);
        n -= m;
    }
}

fn randomFasta(out: *Sink, rng: *Rng, header: []const u8, f: []const Freq, n0: usize) void {
    out.put(header);
    var cp: [16]f64 = undefined;
    var cum: f64 = 0;
    for (f, 0..) |x, i| {
        cum += x.p;
        cp[i] = cum;
    }
    var n = n0;
    var line: [WIDTH + 1]u8 = undefined;
    while (n > 0) {
        const m = @min(n, WIDTH);
        for (line[0..m]) |*c| {
            const r = rng.next(1.0);
            var j: usize = 0;
            while (j < f.len - 1 and r >= cp[j]) j += 1;
            c.* = f[j].c;
        }
        line[m] = '\n';
        out.put(line[0 .. m + 1]);
        n -= m;
    }
}

pub fn main(init: std.process.Init) !void {
    const n: usize = 10000000;
    var sink: Sink = .{};
    var rng: Rng = .{};
    repeatFasta(&sink, ">ONE Homo sapiens alu\n", ALU, 2 * n);
    randomFasta(&sink, &rng, ">TWO IUB ambiguity codes\n", &IUB, 3 * n);
    randomFasta(&sink, &rng, ">THREE Homo sapiens frequency\n", &HOMO, 5 * n);
    sink.flush();
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("{d} bytes, hash {d}\n", .{ sink.total, sink.hash });
    try fw.interface.flush();
}
