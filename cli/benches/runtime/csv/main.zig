const std = @import("std");

var seed: i64 = 42;
fn nextRand() i64 {
    seed = @rem(seed * 48271, 2147483647);
    return seed;
}

const rows = 1500000;
const categories = [_][]const u8{ "books", "games", "garden", "kitchen", "music", "office", "sports", "toys" };

fn word(gpa: std.mem.Allocator, s: *std.ArrayList(u8)) !void {
    const n = 3 + @rem(nextRand(), 6);
    var i: i64 = 0;
    while (i < n) : (i += 1) try s.append(gpa, @intCast('a' + @rem(nextRand(), 26)));
}

fn digits(b: []const u8) i64 {
    var v: i64 = 0;
    for (b) |c| {
        if (c != '.') v = v * 10 + (c - '0');
    }
    return v;
}

fn lessThan(_: void, a: []const u8, b: []const u8) bool {
    return std.mem.lessThan(u8, a, b);
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var text: std.ArrayList(u8) = .empty;
    defer text.deinit(gpa);
    try text.appendSlice(gpa, "id,name,amount,price,category,comment\n");
    var r: i64 = 0;
    while (r < rows) : (r += 1) {
        try text.print(gpa, "{d},", .{r});
        if (@rem(nextRand(), 5) == 0) {
            try text.append(gpa, '"');
            try word(gpa, &text);
            try text.appendSlice(gpa, ", ");
            try word(gpa, &text);
            try text.append(gpa, '"');
        } else try word(gpa, &text);
        const amount = @rem(nextRand(), 200001) - 100000;
        const price = @rem(nextRand(), 100000);
        try text.print(gpa, ",{d},{d}.{d:0>2},", .{ amount, @divTrunc(price, 100), @as(u64, @intCast(@rem(price, 100))) });
        try text.appendSlice(gpa, categories[@intCast(@rem(nextRand(), 8))]);
        try text.append(gpa, ',');
        if (@rem(nextRand(), 4) == 0) {
            try text.appendSlice(gpa, "\"say \"\"");
            try word(gpa, &text);
            try text.appendSlice(gpa, "\"\" ok\"");
        } else try word(gpa, &text);
        try text.append(gpa, '\n');
    }

    // Parse one row at a time into a byte buffer plus field end offsets.
    const t = text.items;
    var row: std.ArrayList(u8) = .empty;
    defer row.deinit(gpa);
    var ends: std.ArrayList(usize) = .empty;
    defer ends.deinit(gpa);
    var nrows: i64 = 0;
    var amount_sum: i64 = 0;
    var cents_sum: i64 = 0;
    var quoted: i64 = 0;
    var text_bytes: i64 = 0;
    var cats: std.StringHashMap(i64) = .init(gpa);
    defer {
        var ki = cats.keyIterator();
        while (ki.next()) |k| gpa.free(k.*);
        cats.deinit();
    }
    var i: usize = 0;
    var header = true;
    while (i < t.len) {
        row.clearRetainingCapacity();
        ends.clearRetainingCapacity();
        while (true) {
            if (t[i] == '"') {
                quoted += 1;
                i += 1;
                while (true) {
                    if (t[i] == '"') {
                        if (t[i + 1] == '"') {
                            try row.append(gpa, '"');
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        try row.append(gpa, t[i]);
                        i += 1;
                    }
                }
            } else {
                const s = i;
                while (t[i] != ',' and t[i] != '\n') i += 1;
                try row.appendSlice(gpa, t[s..i]);
            }
            try ends.append(gpa, row.items.len);
            i += 1;
            if (t[i - 1] == '\n') break;
        }
        if (header) {
            header = false;
            continue;
        }
        nrows += 1;
        const e = ends.items;
        const amount = row.items[e[1]..e[2]];
        if (amount.len > 0 and amount[0] == '-') amount_sum -= digits(amount[1..]) else amount_sum += digits(amount);
        cents_sum += digits(row.items[e[2]..e[3]]);
        const cat = row.items[e[3]..e[4]];
        if (cats.getPtr(cat)) |c| {
            c.* += 1;
        } else try cats.put(try gpa.dupe(u8, cat), 1);
        text_bytes += @intCast(e[1] - e[0] + e[5] - e[4]);
    }
    var obuf: [4096]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    const out = &fw.interface;
    try out.print("rows {d} amount {d} cents {d} quoted {d} text {d}\n", .{ nrows, amount_sum, cents_sum, quoted, text_bytes });
    var keys: std.ArrayList([]const u8) = .empty;
    defer keys.deinit(gpa);
    var ki = cats.keyIterator();
    while (ki.next()) |k| try keys.append(gpa, k.*);
    std.mem.sort([]const u8, keys.items, {}, lessThan);
    for (keys.items) |k| try out.print("{s} {d}\n", .{ k, cats.get(k).? });
    try out.flush();
}
