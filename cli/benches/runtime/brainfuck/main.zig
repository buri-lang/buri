const std = @import("std");

// kostya/benchmarks bf/bench.b
const source = ">++[<+++++++++++++>-]<[[>+>+<<-]>[<+>-]++++++++[>++++++++<-]>.[-]<<>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[>++++++++++[-]<-]<-]<-]<-]<-]<-]<-]++++++++++.";

const Op = union(enum) {
    add: u8,
    move: isize,
    open: usize,
    close: usize,
    out,
};

fn compile(gpa: std.mem.Allocator, src: []const u8) !std.ArrayList(Op) {
    var ops: std.ArrayList(Op) = .empty;
    var stack: std.ArrayList(usize) = .empty;
    defer stack.deinit(gpa);
    for (src) |c| {
        switch (c) {
            '+', '-' => {
                const d: u8 = if (c == '+') 1 else 255;
                if (ops.items.len > 0 and ops.items[ops.items.len - 1] == .add) {
                    ops.items[ops.items.len - 1].add +%= d;
                } else try ops.append(gpa, .{ .add = d });
            },
            '>', '<' => {
                const d: isize = if (c == '>') 1 else -1;
                if (ops.items.len > 0 and ops.items[ops.items.len - 1] == .move) {
                    ops.items[ops.items.len - 1].move += d;
                } else try ops.append(gpa, .{ .move = d });
            },
            '[' => {
                try stack.append(gpa, ops.items.len);
                try ops.append(gpa, .{ .open = 0 });
            },
            ']' => {
                const open = stack.pop().?;
                ops.items[open] = .{ .open = ops.items.len };
                try ops.append(gpa, .{ .close = open });
            },
            '.' => try ops.append(gpa, .out),
            else => {},
        }
    }
    return ops;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var ops = try compile(gpa, source);
    defer ops.deinit(gpa);
    var tape: [30000]u8 = @splat(0);
    var out: std.ArrayList(u8) = .empty;
    defer out.deinit(gpa);
    var ptr: usize = 0;
    var pc: usize = 0;
    while (pc < ops.items.len) : (pc += 1) {
        switch (ops.items[pc]) {
            .add => |n| tape[ptr] +%= n,
            .move => |d| ptr = @intCast(@as(isize, @intCast(ptr)) + d),
            .open => |t| if (tape[ptr] == 0) {
                pc = t;
            },
            .close => |t| if (tape[ptr] != 0) {
                pc = t;
            },
            .out => try out.append(gpa, tape[ptr]),
        }
    }
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.writeAll(out.items);
    try fw.interface.flush();
}
