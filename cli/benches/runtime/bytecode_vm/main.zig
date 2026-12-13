const std = @import("std");

const Opcode = enum(i64) { halt, push, load, store, add, sub, mul, mod, lt, jmp, jz, call, ret, _ };

// fib(32), recursive: main at 0, fib at 6
const fib_code = [_]i64{ 1, 32, 11, 6, 1, 0, 2, 0, 1, 2, 8, 10, 16, 2, 0, 12, 2, 0, 1, 1, 5, 11, 6, 1, 2, 0, 1, 2, 5, 11, 6, 1, 4, 12 };
// sum of i*i % 7 for i below 30,000,000
const loop_code = [_]i64{ 1, 0, 1, 0, 2, 0, 1, 30000000, 8, 10, 33, 2, 1, 2, 0, 2, 0, 6, 1, 7, 7, 4, 3, 1, 2, 0, 1, 1, 4, 3, 0, 9, 4, 2, 1, 0 };

const Frame = struct { ret: usize, fp: usize };

fn run(gpa: std.mem.Allocator, code: []const i64) !i64 {
    const stack = try gpa.alloc(i64, 65536);
    defer gpa.free(stack);
    const frames = try gpa.alloc(Frame, 65536);
    defer gpa.free(frames);
    var sp: usize = 0;
    var fp: usize = 0;
    var pc: usize = 0;
    var nframes: usize = 0;
    while (true) {
        switch (@as(Opcode, @enumFromInt(code[pc]))) {
            .halt => return stack[sp - 1],
            .push => {
                stack[sp] = code[pc + 1];
                sp += 1;
                pc += 2;
            },
            .load => {
                stack[sp] = stack[fp + @as(usize, @intCast(code[pc + 1]))];
                sp += 1;
                pc += 2;
            },
            .store => {
                sp -= 1;
                stack[fp + @as(usize, @intCast(code[pc + 1]))] = stack[sp];
                pc += 2;
            },
            .add => {
                sp -= 1;
                stack[sp - 1] += stack[sp];
                pc += 1;
            },
            .sub => {
                sp -= 1;
                stack[sp - 1] -= stack[sp];
                pc += 1;
            },
            .mul => {
                sp -= 1;
                stack[sp - 1] *= stack[sp];
                pc += 1;
            },
            .mod => {
                sp -= 1;
                stack[sp - 1] = @rem(stack[sp - 1], stack[sp]);
                pc += 1;
            },
            .lt => {
                sp -= 1;
                stack[sp - 1] = @intFromBool(stack[sp - 1] < stack[sp]);
                pc += 1;
            },
            .jmp => pc = @intCast(code[pc + 1]),
            .jz => {
                sp -= 1;
                pc = if (stack[sp] == 0) @intCast(code[pc + 1]) else pc + 2;
            },
            .call => {
                frames[nframes] = .{ .ret = pc + 3, .fp = fp };
                nframes += 1;
                fp = sp - @as(usize, @intCast(code[pc + 2]));
                pc = @intCast(code[pc + 1]);
            },
            .ret => {
                const v = stack[sp - 1];
                sp = fp;
                nframes -= 1;
                pc = frames[nframes].ret;
                fp = frames[nframes].fp;
                stack[sp] = v;
                sp += 1;
            },
            _ => unreachable,
        }
    }
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var obuf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &obuf);
    try fw.interface.print("{d}\n", .{try run(gpa, &fib_code)});
    try fw.interface.print("{d}\n", .{try run(gpa, &loop_code)});
    try fw.interface.flush();
}
