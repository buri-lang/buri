const std = @import("std");

const source = "let total = 0;\nlet i = 1;\nwhile (i < 300000) {\n  let x = i;\n  let steps = 0;\n  while (x != 1) {\n    if (x % 2 == 0) { x = x / 2; } else { x = 3 * x + 1; }\n    steps = steps + 1;\n  }\n  total = total + steps;\n  i = i + 1;\n}\nprint total;\nlet count = 0;\nlet n = 2;\nwhile (n < 40000) {\n  let d = 2;\n  let prime = 1;\n  while (d * d <= n && prime) {\n    if (n % d == 0) { prime = 0; }\n    d = d + 1;\n  }\n  count = count + prime;\n  n = n + 1;\n}\nprint count;\nprint -(total - count) * 2 + (7 > 3 || 0);\n";

const Tok = union(enum) { num: i64, ident: []const u8, punct: []const u8, eof };

fn lex(gpa: std.mem.Allocator, src: []const u8) !std.ArrayList(Tok) {
    var out: std.ArrayList(Tok) = .empty;
    var i: usize = 0;
    while (true) {
        while (i < src.len and std.ascii.isWhitespace(src[i])) i += 1;
        if (i == src.len) {
            try out.append(gpa, .eof);
            return out;
        }
        const start = i;
        if (std.ascii.isDigit(src[i])) {
            var v: i64 = 0;
            while (i < src.len and std.ascii.isDigit(src[i])) : (i += 1) v = v * 10 + (src[i] - '0');
            try out.append(gpa, .{ .num = v });
        } else if (std.ascii.isAlphabetic(src[i]) or src[i] == '_') {
            while (i < src.len and (std.ascii.isAlphanumeric(src[i]) or src[i] == '_')) i += 1;
            try out.append(gpa, .{ .ident = src[start..i] });
        } else {
            i += 1;
            if (i < src.len) {
                const two = [_][]const u8{ "==", "!=", "<=", ">=", "&&", "||" };
                for (two) |t| {
                    if (std.mem.eql(u8, src[start .. i + 1], t)) {
                        i += 1;
                        break;
                    }
                }
            }
            try out.append(gpa, .{ .punct = src[start..i] });
        }
    }
}

const Op = enum { add, sub, mul, div, mod, lt, le, gt, ge, eq, ne, @"and", @"or" };

const Expr = union(enum) {
    num: i64,
    variable: usize,
    neg: *Expr,
    bin: struct { op: Op, l: *Expr, r: *Expr },
};

const Stmt = union(enum) {
    assign: struct { slot: usize, e: *Expr },
    @"while": struct { cond: *Expr, body: []Stmt },
    @"if": struct { cond: *Expr, then: []Stmt, other: []Stmt },
    print: *Expr,
};

const OpSpec = struct { text: []const u8, op: Op };
const levels = [_][]const OpSpec{
    &.{.{ .text = "||", .op = .@"or" }},
    &.{.{ .text = "&&", .op = .@"and" }},
    &.{ .{ .text = "==", .op = .eq }, .{ .text = "!=", .op = .ne } },
    &.{ .{ .text = "<", .op = .lt }, .{ .text = "<=", .op = .le }, .{ .text = ">", .op = .gt }, .{ .text = ">=", .op = .ge } },
    &.{ .{ .text = "+", .op = .add }, .{ .text = "-", .op = .sub } },
    &.{ .{ .text = "*", .op = .mul }, .{ .text = "/", .op = .div }, .{ .text = "%", .op = .mod } },
};

const Parser = struct {
    a: std.mem.Allocator,
    toks: []const Tok,
    pos: usize = 0,
    names: std.ArrayList([]const u8) = .empty,

    fn is(p: *Parser, text: []const u8) bool {
        return switch (p.toks[p.pos]) {
            .ident, .punct => |s| std.mem.eql(u8, s, text),
            else => false,
        };
    }
    fn expect(p: *Parser, text: []const u8) !void {
        if (!p.is(text)) return error.Syntax;
        p.pos += 1;
    }
    fn slotOf(p: *Parser, name: []const u8) !usize {
        for (p.names.items, 0..) |n, i| if (std.mem.eql(u8, n, name)) return i;
        try p.names.append(p.a, name);
        return p.names.items.len - 1;
    }
    fn new(p: *Parser, e: Expr) !*Expr {
        const ptr = try p.a.create(Expr);
        ptr.* = e;
        return ptr;
    }
    fn primary(p: *Parser) anyerror!*Expr {
        switch (p.toks[p.pos]) {
            .num => |v| {
                p.pos += 1;
                return p.new(.{ .num = v });
            },
            .ident => |name| {
                p.pos += 1;
                return p.new(.{ .variable = try p.slotOf(name) });
            },
            else => {
                try p.expect("(");
                const e = try p.expr();
                try p.expect(")");
                return e;
            },
        }
    }
    fn unary(p: *Parser) anyerror!*Expr {
        if (p.is("-")) {
            p.pos += 1;
            return p.new(.{ .neg = try p.unary() });
        }
        return p.primary();
    }
    fn binary(p: *Parser, level: usize) anyerror!*Expr {
        if (level == levels.len) return p.unary();
        var l = try p.binary(level + 1);
        outer: while (true) {
            for (levels[level]) |spec| {
                if (p.is(spec.text)) {
                    p.pos += 1;
                    l = try p.new(.{ .bin = .{ .op = spec.op, .l = l, .r = try p.binary(level + 1) } });
                    continue :outer;
                }
            }
            return l;
        }
    }
    fn expr(p: *Parser) anyerror!*Expr {
        return p.binary(0);
    }
    fn blockUntil(p: *Parser, end: ?[]const u8) anyerror![]Stmt {
        var out: std.ArrayList(Stmt) = .empty;
        while (true) {
            const done = if (end) |e| p.is(e) else p.toks[p.pos] == .eof;
            if (done) break;
            try out.append(p.a, try p.stmt());
        }
        return out.toOwnedSlice(p.a);
    }
    fn block(p: *Parser) anyerror![]Stmt {
        try p.expect("{");
        const b = try p.blockUntil("}");
        try p.expect("}");
        return b;
    }
    fn stmt(p: *Parser) anyerror!Stmt {
        if (p.is("let")) p.pos += 1;
        if (p.is("while")) {
            p.pos += 1;
            try p.expect("(");
            const c = try p.expr();
            try p.expect(")");
            return .{ .@"while" = .{ .cond = c, .body = try p.block() } };
        } else if (p.is("if")) {
            p.pos += 1;
            try p.expect("(");
            const c = try p.expr();
            try p.expect(")");
            const then = try p.block();
            var other: []Stmt = &.{};
            if (p.is("else")) {
                p.pos += 1;
                other = try p.block();
            }
            return .{ .@"if" = .{ .cond = c, .then = then, .other = other } };
        } else if (p.is("print")) {
            p.pos += 1;
            const e = try p.expr();
            try p.expect(";");
            return .{ .print = e };
        } else {
            const slot = try p.slotOf(p.toks[p.pos].ident);
            p.pos += 1;
            try p.expect("=");
            const e = try p.expr();
            try p.expect(";");
            return .{ .assign = .{ .slot = slot, .e = e } };
        }
    }
};

const Interp = struct {
    env: []i64,
    out: *std.ArrayList(u8),
    gpa: std.mem.Allocator,

    fn eval(it: *Interp, e: *const Expr) i64 {
        return switch (e.*) {
            .num => |v| v,
            .variable => |s| it.env[s],
            .neg => |x| -it.eval(x),
            .bin => |b| switch (b.op) {
                .@"and" => @intFromBool(it.eval(b.l) != 0 and it.eval(b.r) != 0),
                .@"or" => @intFromBool(it.eval(b.l) != 0 or it.eval(b.r) != 0),
                else => blk: {
                    const x = it.eval(b.l);
                    const y = it.eval(b.r);
                    break :blk switch (b.op) {
                        .add => x + y,
                        .sub => x - y,
                        .mul => x * y,
                        .div => @divTrunc(x, y),
                        .mod => @rem(x, y),
                        .lt => @intFromBool(x < y),
                        .le => @intFromBool(x <= y),
                        .gt => @intFromBool(x > y),
                        .ge => @intFromBool(x >= y),
                        .eq => @intFromBool(x == y),
                        .ne => @intFromBool(x != y),
                        .@"and", .@"or" => unreachable,
                    };
                },
            },
        };
    }
    fn execBlock(it: *Interp, b: []const Stmt) anyerror!void {
        for (b) |*s| try it.exec(s);
    }
    fn exec(it: *Interp, s: *const Stmt) anyerror!void {
        switch (s.*) {
            .assign => |a| it.env[a.slot] = it.eval(a.e),
            .@"while" => |w| while (it.eval(w.cond) != 0) try it.execBlock(w.body),
            .@"if" => |f| if (it.eval(f.cond) != 0) try it.execBlock(f.then) else try it.execBlock(f.other),
            .print => |e| try it.out.print(it.gpa, "{d}\n", .{it.eval(e)}),
        }
    }
};

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var arena: std.heap.ArenaAllocator = .init(gpa);
    defer arena.deinit();
    var toks = try lex(gpa, source);
    defer toks.deinit(gpa);
    var p: Parser = .{ .a = arena.allocator(), .toks = toks.items };
    const program = try p.blockUntil(null);
    const env = try gpa.alloc(i64, p.names.items.len);
    defer gpa.free(env);
    @memset(env, 0);
    var out: std.ArrayList(u8) = .empty;
    defer out.deinit(gpa);
    var it: Interp = .{ .env = env, .out = &out, .gpa = gpa };
    try it.execBlock(program);
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.writeAll(out.items);
    try fw.interface.flush();
}
