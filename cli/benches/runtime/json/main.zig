const std = @import("std");
const Allocator = std.mem.Allocator;
const List = std.ArrayList(u8);

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const objects = 200000;
const rounds = 5;

fn genString(gpa: Allocator, b: *List) !void {
    try b.append(gpa, '"');
    const n = 2 + @rem(nextRand(), 10);
    var i: i64 = 0;
    while (i < n) : (i += 1) {
        const r = @rem(nextRand(), 40);
        switch (r) {
            0 => try b.appendSlice(gpa, "\\\""),
            1 => try b.appendSlice(gpa, "\\\\"),
            2 => try b.appendSlice(gpa, "\\n"),
            3 => try b.appendSlice(gpa, "\\t"),
            4...7 => try b.append(gpa, ' '),
            else => try b.append(gpa, @intCast('a' + @rem(nextRand(), 26))),
        }
    }
    try b.append(gpa, '"');
}

fn genObject(gpa: Allocator, b: *List, id: i64) !void {
    try b.print(gpa, "{{\"id\":{d},\"name\":", .{id});
    try genString(gpa, b);
    try b.appendSlice(gpa, ",\"tags\":[");
    const k = @rem(nextRand(), 4);
    var i: i64 = 0;
    while (i < k) : (i += 1) {
        if (i > 0) try b.append(gpa, ',');
        try genString(gpa, b);
    }
    try b.print(gpa, "],\"score\":{d}", .{@rem(nextRand(), 2000001) - 1000000});
    try b.appendSlice(gpa, if (@rem(nextRand(), 2) != 0) ",\"active\":true" else ",\"active\":false");
    try b.appendSlice(gpa, ",\"meta\":");
    if (@rem(nextRand(), 3) == 0) {
        try b.appendSlice(gpa, "null");
    } else {
        try b.print(gpa, "{{\"x\":{d},\"y\":[", .{@rem(nextRand(), 1000)});
        const m = 1 + @rem(nextRand(), 5);
        var j: i64 = 0;
        while (j < m) : (j += 1) {
            if (j > 0) try b.append(gpa, ',');
            try b.print(gpa, "{d}", .{@rem(nextRand(), 100000) - 50000});
        }
        try b.appendSlice(gpa, "]}");
    }
    try b.append(gpa, '}');
}

const Member = struct { key: []u8, value: Value };
const Value = union(enum) {
    null,
    bool: bool,
    int: i64,
    str: []u8,
    arr: []Value,
    obj: []Member,
};

const Parser = struct {
    s: []const u8,
    p: usize = 0,
    a: Allocator,

    fn skipWs(ps: *Parser) void {
        while (ps.p < ps.s.len and (ps.s[ps.p] == ' ' or ps.s[ps.p] == '\n' or ps.s[ps.p] == '\t' or ps.s[ps.p] == '\r')) ps.p += 1;
    }
    fn string(ps: *Parser) ![]u8 {
        ps.p += 1;
        var out: List = .empty;
        while (true) {
            var c = ps.s[ps.p];
            ps.p += 1;
            if (c == '"') break;
            if (c == '\\') {
                const e = ps.s[ps.p];
                ps.p += 1;
                c = switch (e) {
                    'n' => '\n',
                    't' => '\t',
                    else => e,
                };
            }
            try out.append(ps.a, c);
        }
        return out.toOwnedSlice(ps.a);
    }
    fn value(ps: *Parser) anyerror!Value {
        ps.skipWs();
        const c = ps.s[ps.p];
        switch (c) {
            '{' => {
                ps.p += 1;
                var members: std.ArrayList(Member) = .empty;
                ps.skipWs();
                if (ps.s[ps.p] == '}') {
                    ps.p += 1;
                    return .{ .obj = &.{} };
                }
                while (true) {
                    ps.skipWs();
                    const key = try ps.string();
                    ps.skipWs();
                    ps.p += 1;
                    const v = try ps.value();
                    try members.append(ps.a, .{ .key = key, .value = v });
                    ps.skipWs();
                    ps.p += 1;
                    if (ps.s[ps.p - 1] == '}') return .{ .obj = try members.toOwnedSlice(ps.a) };
                }
            },
            '[' => {
                ps.p += 1;
                var items: std.ArrayList(Value) = .empty;
                ps.skipWs();
                if (ps.s[ps.p] == ']') {
                    ps.p += 1;
                    return .{ .arr = &.{} };
                }
                while (true) {
                    try items.append(ps.a, try ps.value());
                    ps.skipWs();
                    ps.p += 1;
                    if (ps.s[ps.p - 1] == ']') return .{ .arr = try items.toOwnedSlice(ps.a) };
                }
            },
            '"' => return .{ .str = try ps.string() },
            't' => {
                ps.p += 4;
                return .{ .bool = true };
            },
            'f' => {
                ps.p += 5;
                return .{ .bool = false };
            },
            'n' => {
                ps.p += 4;
                return .null;
            },
            else => {
                const neg = c == '-';
                if (neg) ps.p += 1;
                var x: i64 = 0;
                while (ps.p < ps.s.len and ps.s[ps.p] >= '0' and ps.s[ps.p] <= '9') : (ps.p += 1) x = x * 10 + (ps.s[ps.p] - '0');
                return .{ .int = if (neg) -x else x };
            },
        }
    }
};

const Stats = struct { values: i64 = 0, ints: i64 = 0, string_bytes: i64 = 0 };

fn writeString(gpa: Allocator, b: *List, s: []const u8) !void {
    try b.append(gpa, '"');
    for (s) |c| {
        switch (c) {
            '"' => try b.appendSlice(gpa, "\\\""),
            '\\' => try b.appendSlice(gpa, "\\\\"),
            '\n' => try b.appendSlice(gpa, "\\n"),
            '\t' => try b.appendSlice(gpa, "\\t"),
            else => try b.append(gpa, c),
        }
    }
    try b.append(gpa, '"');
}

fn serialize(gpa: Allocator, b: *List, v: *const Value, st: *Stats) !void {
    st.values += 1;
    switch (v.*) {
        .null => try b.appendSlice(gpa, "null"),
        .bool => |x| try b.appendSlice(gpa, if (x) "true" else "false"),
        .int => |i| {
            st.ints += i;
            try b.print(gpa, "{d}", .{i});
        },
        .str => |s| {
            st.string_bytes += @intCast(s.len);
            try writeString(gpa, b, s);
        },
        .arr => |items| {
            try b.append(gpa, '[');
            for (items, 0..) |*item, i| {
                if (i > 0) try b.append(gpa, ',');
                try serialize(gpa, b, item, st);
            }
            try b.append(gpa, ']');
        },
        .obj => |members| {
            try b.append(gpa, '{');
            for (members, 0..) |*m, i| {
                if (i > 0) try b.append(gpa, ',');
                st.string_bytes += @intCast(m.key.len);
                try writeString(gpa, b, m.key);
                try b.append(gpa, ':');
                try serialize(gpa, b, &m.value, st);
            }
            try b.append(gpa, '}');
        },
    }
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var doc: List = .empty;
    defer doc.deinit(gpa);
    try doc.append(gpa, '[');
    var i: i64 = 0;
    while (i < objects) : (i += 1) {
        if (i > 0) try doc.append(gpa, ',');
        try genObject(gpa, &doc, i);
    }
    try doc.append(gpa, ']');

    var st: Stats = .{};
    var ok = true;
    var outlen: usize = 0;
    for (0..rounds) |_| {
        var arena: std.heap.ArenaAllocator = .init(gpa);
        defer arena.deinit();
        var ps: Parser = .{ .s = doc.items, .a = arena.allocator() };
        const root = try ps.value();
        var out: List = .empty;
        defer out.deinit(gpa);
        try serialize(gpa, &out, &root, &st);
        ok = ok and std.mem.eql(u8, out.items, doc.items);
        outlen = out.items.len;
    }
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.print("bytes {d} values {d} ints {d} string_bytes {d} roundtrip {s}\n", .{ outlen, st.values, st.ints, st.string_bytes, if (ok) "ok" else "MISMATCH" });
    try fw.interface.flush();
}
