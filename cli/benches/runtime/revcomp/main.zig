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

const Buf = std.ArrayList(u8);

fn repeatFasta(gpa: std.mem.Allocator, out: *Buf, header: []const u8, s: []const u8, n0: usize) !void {
    try out.appendSlice(gpa, header);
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
        try out.appendSlice(gpa, line[0 .. m + 1]);
        n -= m;
    }
}

fn randomFasta(gpa: std.mem.Allocator, out: *Buf, rng: *Rng, header: []const u8, f: []const Freq, n0: usize) !void {
    try out.appendSlice(gpa, header);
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
        try out.appendSlice(gpa, line[0 .. m + 1]);
        n -= m;
    }
}

/// Reverse-complements every sequence of a fasta text, re-wrapped at 60.
fn revcomp(gpa: std.mem.Allocator, input: []const u8, comp: *const [256]u8) !Buf {
    var out: Buf = .empty;
    var seq: Buf = .empty;
    defer seq.deinit(gpa);
    var i: usize = 0;
    while (i < input.len) {
        const h = i;
        while (input[i] != '\n') i += 1;
        i += 1;
        try out.appendSlice(gpa, input[h..i]);
        const start = i;
        while (i < input.len and input[i] != '>') i += 1;
        seq.clearRetainingCapacity();
        var j = i;
        while (j > start) {
            j -= 1;
            const c = input[j];
            if (c != '\n') try seq.append(gpa, comp[c]);
        }
        var k: usize = 0;
        while (k < seq.items.len) : (k += WIDTH) {
            const m = @min(seq.items.len - k, WIDTH);
            try out.appendSlice(gpa, seq.items[k .. k + m]);
            try out.append(gpa, '\n');
        }
    }
    return out;
}

fn hash(b: []const u8) u32 {
    var h: u32 = 0;
    for (b) |c| h = h *% 31 +% c;
    return h;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;
    var comp: [256]u8 = undefined;
    for (&comp, 0..) |*c, i| c.* = @intCast(i);
    const from = "ACGTUMRWSYKVHDBN";
    const to = "TGCAAKYWSRMBDHVN";
    for (from, to) |f, t| {
        comp[f] = t;
        comp[f - 'A' + 'a'] = t;
    }
    const n: usize = 5000000;
    var text: Buf = .empty;
    var rng: Rng = .{};
    try repeatFasta(gpa, &text, ">ONE Homo sapiens alu\n", ALU, 2 * n);
    try randomFasta(gpa, &text, &rng, ">TWO IUB ambiguity codes\n", &IUB, 3 * n);
    try randomFasta(gpa, &text, &rng, ">THREE Homo sapiens frequency\n", &HOMO, 5 * n);
    try out.print("input {d} bytes, hash {d}\n", .{ text.items.len, hash(text.items) });
    for (1..5) |pass| {
        const next = try revcomp(gpa, text.items, &comp);
        text.deinit(gpa);
        text = next;
        try out.print("pass {d}: {d} bytes, hash {d}\n", .{ pass, text.items.len, hash(text.items) });
    }
    text.deinit(gpa);
    try out.flush();
}
