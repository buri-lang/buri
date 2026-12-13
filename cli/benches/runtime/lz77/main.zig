const std = @import("std");

const INPUT: usize = 16 * 1024 * 1024;
const HASH_BITS = 15;
const WINDOW: usize = 65535;
const MIN_MATCH: usize = 4;
const MAX_MATCH: usize = 258;
const CHAIN: usize = 16;

var seed: i64 = 42;

fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

fn putVarint(gpa: std.mem.Allocator, out: *std.ArrayList(u8), value: usize) !void {
    var v = value;
    while (v >= 0x80) {
        try out.append(gpa, @truncate(v | 0x80));
        v >>= 7;
    }
    try out.append(gpa, @truncate(v));
}

fn hash4(p: []const u8) usize {
    const v = std.mem.readInt(u32, p[0..4], .little);
    return @intCast((v *% 2654435761) >> (32 - HASH_BITS));
}

fn compress(gpa: std.mem.Allocator, in: []const u8) ![]u8 {
    const n = in.len;
    const head = try gpa.alloc(i32, 1 << HASH_BITS);
    defer gpa.free(head);
    @memset(head, -1);
    const prev = try gpa.alloc(i32, 65536);
    defer gpa.free(prev);
    @memset(prev, 0);
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    var lit_start: usize = 0;
    while (i < n) {
        var best: usize = 0;
        var best_off: usize = 0;
        if (i + MIN_MATCH <= n) {
            const h = hash4(in[i..]);
            var cand: i64 = head[h];
            const limit = @min(n - i, MAX_MATCH);
            var depth: usize = 0;
            while (depth < CHAIN and cand >= 0 and i - @as(usize, @intCast(cand)) <= WINDOW) : (depth += 1) {
                const c: usize = @intCast(cand);
                var len: usize = 0;
                while (len < limit and in[c + len] == in[i + len]) len += 1;
                if (len > best) {
                    best = len;
                    best_off = i - c;
                }
                const next: i64 = prev[c & 0xFFFF];
                if (next >= cand) break;
                cand = next;
            }
        }
        if (best >= MIN_MATCH) {
            try putVarint(gpa, &out, i - lit_start);
            try out.appendSlice(gpa, in[lit_start..i]);
            try putVarint(gpa, &out, best);
            try out.append(gpa, @truncate(best_off));
            try out.append(gpa, @truncate(best_off >> 8));
            const end = i + best;
            while (i < end) : (i += 1) {
                if (i + MIN_MATCH <= n) {
                    const h = hash4(in[i..]);
                    prev[i & 0xFFFF] = head[h];
                    head[h] = @intCast(i);
                }
            }
            lit_start = i;
        } else {
            if (i + MIN_MATCH <= n) {
                const h = hash4(in[i..]);
                prev[i & 0xFFFF] = head[h];
                head[h] = @intCast(i);
            }
            i += 1;
        }
    }
    try putVarint(gpa, &out, n - lit_start);
    try out.appendSlice(gpa, in[lit_start..]);
    try putVarint(gpa, &out, 0);
    return out.toOwnedSlice(gpa);
}

fn getVarint(p: []const u8, pos: *usize) usize {
    var v: usize = 0;
    var shift: u6 = 0;
    while (true) {
        const b = p[pos.*];
        pos.* += 1;
        v |= @as(usize, b & 0x7F) << shift;
        if (b < 0x80) return v;
        shift += 7;
    }
}

fn decompress(gpa: std.mem.Allocator, c: []const u8) ![]u8 {
    var out: std.ArrayList(u8) = .empty;
    var pos: usize = 0;
    while (true) {
        const lits = getVarint(c, &pos);
        try out.appendSlice(gpa, c[pos .. pos + lits]);
        pos += lits;
        const len = getVarint(c, &pos);
        if (len == 0) return out.toOwnedSlice(gpa);
        const off = @as(usize, c[pos]) | @as(usize, c[pos + 1]) << 8;
        pos += 2;
        const from = out.items.len - off;
        var k: usize = 0;
        while (k < len) : (k += 1) {
            try out.append(gpa, out.items[from + k]);
        }
    }
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var vocab: [200][8]u8 = undefined;
    var vlen: [200]usize = undefined;
    for (0..200) |w| {
        vlen[w] = @intCast(3 + @rem(nextRand(), 6));
        for (0..vlen[w]) |j| vocab[w][j] = @intCast('a' + @rem(nextRand(), 26));
    }
    var in: std.ArrayList(u8) = .empty;
    defer in.deinit(gpa);
    while (in.items.len < INPUT) {
        if (@rem(nextRand(), 50) == 0) {
            const k = 1 + @rem(nextRand(), 8);
            var j: i64 = 0;
            while (j < k) : (j += 1) try in.append(gpa, @intCast(@rem(nextRand(), 256)));
        } else {
            const w: usize = @intCast(@rem(nextRand(), 200));
            try in.appendSlice(gpa, vocab[w][0..vlen[w]]);
            try in.append(gpa, if (@rem(nextRand(), 10) == 0) '\n' else ' ');
        }
    }
    in.shrinkRetainingCapacity(INPUT);

    var h: u64 = 14695981039346656037;
    var total: usize = 0;
    var ok = true;
    for (0..3) |round| {
        in.items[round * 1000003] ^= 0x55;
        const c = try compress(gpa, in.items);
        defer gpa.free(c);
        const d = try decompress(gpa, c);
        defer gpa.free(d);
        ok = ok and std.mem.eql(u8, d, in.items);
        for (c) |b| {
            h ^= b;
            h *%= 1099511628211;
        }
        total += c.len;
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("input {d} compressed {d} hash {d} roundtrip {s}\n", .{ in.items.len, total, h, if (ok) "ok" else "MISMATCH" });
    try fw.interface.flush();
}
