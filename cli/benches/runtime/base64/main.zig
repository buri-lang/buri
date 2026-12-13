// base64 from Roc's benchmarks: Roc's encoder (three bytes to a 24-bit word
// to four characters, padding with '=') and decoder, run as Roc's test does
// on "Hello World", then on a 1,000,000-byte generated buffer 200 times;
// the checksum covers the last round's encoded text.
const std = @import("std");

const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const Buf = std.ArrayList(u8);

fn bitsToChars(gpa: std.mem.Allocator, out: *Buf, bits: u32, missing: u32) !void {
    try out.append(gpa, alphabet[bits >> 18]);
    try out.append(gpa, alphabet[(bits >> 12) & 63]);
    try out.append(gpa, if (missing >= 2) '=' else alphabet[(bits >> 6) & 63]);
    try out.append(gpa, if (missing >= 1) '=' else alphabet[bits & 63]);
}

fn encode(gpa: std.mem.Allocator, b: []const u8) !Buf {
    var out: Buf = .empty;
    var i: usize = 0;
    while (b.len - i >= 3) : (i += 3)
        try bitsToChars(gpa, &out, @as(u32, b[i]) << 16 | @as(u32, b[i + 1]) << 8 | b[i + 2], 0);
    switch (b.len - i) {
        2 => try bitsToChars(gpa, &out, @as(u32, b[i]) << 16 | @as(u32, b[i + 1]) << 8, 1),
        1 => try bitsToChars(gpa, &out, @as(u32, b[i]) << 16, 2),
        else => {},
    }
    return out;
}

fn charBits(c: u8) u32 {
    return switch (c) {
        'A'...'Z' => c - 'A',
        'a'...'z' => @as(u32, c - 'a') + 26,
        '0'...'9' => @as(u32, c - '0') + 52,
        '+' => 62,
        '/' => 63,
        else => 0,
    };
}

fn decode(gpa: std.mem.Allocator, s: []const u8) !Buf {
    var out: Buf = .empty;
    var i: usize = 0;
    while (i + 4 <= s.len) : (i += 4) {
        const bits = charBits(s[i]) << 18 | charBits(s[i + 1]) << 12 | charBits(s[i + 2]) << 6 | charBits(s[i + 3]);
        try out.append(gpa, @truncate(bits >> 16));
        if (s[i + 2] != '=') try out.append(gpa, @truncate(bits >> 8));
        if (s[i + 3] != '=') try out.append(gpa, @truncate(bits));
    }
    return out;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var buf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    const out = &fw.interface;

    var e = try encode(gpa, "Hello World");
    defer e.deinit(gpa);
    var d = try decode(gpa, e.items);
    defer d.deinit(gpa);
    try out.print("encoded: {s}\ndecoded: {s}\n", .{ e.items, d.items });

    const n: usize = 1000000;
    const input = try gpa.alloc(u8, n);
    defer gpa.free(input);
    var seed: i64 = 42;
    for (input) |*x| {
        seed = @rem(seed * 48271, 2147483647);
        x.* = @intCast(seed & 255);
    }
    var a: u32 = 1;
    var b: u32 = 0;
    var encoded_len: usize = 0;
    var same = true;
    for (0..200) |round| {
        const part = input[0 .. n - round];
        var enc = try encode(gpa, part);
        defer enc.deinit(gpa);
        var dec = try decode(gpa, enc.items);
        defer dec.deinit(gpa);
        same = same and std.mem.eql(u8, dec.items, part);
        encoded_len += enc.items.len;
        if (round == 199) for (enc.items) |c| {
            a = (a + c) % 65521;
            b = (b + a) % 65521;
        };
    }
    try out.print("encoded bytes: {d}\nchecksum: {d}\nround trip: {s}\n", .{ encoded_len, b << 16 | a, if (same) "ok" else "FAILED" });
    try out.flush();
}
