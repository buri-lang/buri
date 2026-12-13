const std = @import("std");
const Allocator = std.mem.Allocator;

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const tokens = 10000000;
const keywords = [_][]const u8{ "if", "else", "while", "for", "return", "let", "fn" };
const ops = [_][]const u8{ "==", "!=", "<=", ">=", "&&", "||", "->", "+=", "-=", "+", "-", "*", "/", "%", "=", "<", ">", "!", "&", "|", "(", ")", "{", "}", "[", "]", ";", ",", "." };

const Kind = enum(u8) { ident, keyword, int, string, comment, op };
const Token = struct { kind: Kind, start: u32, len: u32 };

fn word(gpa: Allocator, b: *std.ArrayList(u8)) !void {
    const n = 1 + @rem(nextRand(), 8);
    var i: i64 = 0;
    while (i < n) : (i += 1) try b.append(gpa, @intCast('a' + @rem(nextRand(), 26)));
}

fn isAlpha(c: u8) bool {
    return std.ascii.isAlphabetic(c) or c == '_';
}

fn tokenize(gpa: Allocator, s: []const u8) !std.ArrayList(Token) {
    const n = s.len;
    var toks: std.ArrayList(Token) = .empty;
    var i: usize = 0;
    while (i < n) {
        const c = s[i];
        if (c == ' ' or c == '\n' or c == '\t') {
            i += 1;
            continue;
        }
        const start = i;
        var kind: Kind = undefined;
        if (isAlpha(c)) {
            while (i < n and (isAlpha(s[i]) or std.ascii.isDigit(s[i]))) i += 1;
            kind = .ident;
            for (keywords) |k| {
                if (std.mem.eql(u8, k, s[start..i])) kind = .keyword;
            }
        } else if (std.ascii.isDigit(c)) {
            while (i < n and std.ascii.isDigit(s[i])) i += 1;
            kind = .int;
        } else if (c == '"') {
            i += 1;
            while (s[i] != '"') i += if (s[i] == '\\') 2 else 1;
            i += 1;
            kind = .string;
        } else if (c == '/' and i + 1 < n and s[i + 1] == '/') {
            while (i < n and s[i] != '\n') i += 1;
            kind = .comment;
        } else {
            kind = .op;
            i += 1;
            if (i < n) {
                const d = s[i];
                if ((d == '=' and (c == '=' or c == '!' or c == '<' or c == '>' or c == '+' or c == '-')) or
                    (c == '&' and d == '&') or (c == '|' and d == '|') or (c == '-' and d == '>')) i += 1;
            }
        }
        try toks.append(gpa, .{ .kind = kind, .start = @intCast(start), .len = @intCast(i - start) });
    }
    return toks;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var src: std.ArrayList(u8) = .empty;
    defer src.deinit(gpa);
    for (0..tokens) |_| {
        const r = @rem(nextRand(), 100);
        if (r < 30) {
            const n = 1 + @rem(nextRand(), 10);
            try src.append(gpa, @intCast('a' + @rem(nextRand(), 26)));
            var i: i64 = 1;
            while (i < n) : (i += 1) {
                const c = @rem(nextRand(), 38);
                try src.append(gpa, if (c < 26) @intCast('a' + c) else if (c < 36) @intCast('0' + c - 26) else '_');
            }
        } else if (r < 40) {
            try src.appendSlice(gpa, keywords[@intCast(@rem(nextRand(), 7))]);
        } else if (r < 55) {
            try src.print(gpa, "{d}", .{@rem(nextRand(), 100000)});
        } else if (r < 60) {
            try src.append(gpa, '"');
            try word(gpa, &src);
            if (@rem(nextRand(), 4) == 0) try src.appendSlice(gpa, "\\\"");
            try src.append(gpa, ' ');
            try word(gpa, &src);
            try src.append(gpa, '"');
        } else if (r < 62) {
            try src.appendSlice(gpa, "// ");
            try word(gpa, &src);
            try src.append(gpa, ' ');
            try word(gpa, &src);
            try src.append(gpa, '\n');
        } else {
            try src.appendSlice(gpa, ops[@intCast(@rem(nextRand(), 29))]);
        }
        try src.append(gpa, if (@rem(nextRand(), 10) == 0) '\n' else ' ');
    }

    const s = src.items;
    var toks = try tokenize(gpa, s);
    defer toks.deinit(gpa);
    var counts: [6]i64 = @splat(0);
    var int_sum: i64 = 0;
    var ident_bytes: i64 = 0;
    var two_char_ops: i64 = 0;
    for (toks.items) |t| {
        counts[@intFromEnum(t.kind)] += 1;
        switch (t.kind) {
            .int => {
                var v: i64 = 0;
                for (s[t.start .. t.start + t.len]) |d| v = v * 10 + (d - '0');
                int_sum += v;
            },
            .ident => ident_bytes += t.len,
            .op => if (t.len == 2) {
                two_char_ops += 1;
            },
            else => {},
        }
    }
    var obuf: [1024]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    const out = &fw.interface;
    try out.print("bytes {d} tokens {d}\n", .{ s.len, toks.items.len });
    const names = [_][]const u8{ "ident", "keyword", "int", "string", "comment", "op" };
    for (names, counts) |name, c| try out.print("{s} {d}\n", .{ name, c });
    try out.print("int_sum {d} ident_bytes {d} two_char_ops {d}\n", .{ int_sum, ident_bytes, two_char_ops });
    try out.flush();
}
