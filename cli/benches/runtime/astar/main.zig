// astar from Roc's benchmarks: Roc's A* (an open set sorted by cost with
// Roc's quicksort on every step, a cost map, a came-from map, and a
// reconstructed path for every cost update). Roc runs it on a 4-node graph;
// this runs it on a generated grid with walls so it is long enough to time.
const std = @import("std");

const N: i64 = 200;

const Candidate = struct { cost: f64, position: i64 };

// Roc's Quicksort.sort_by(.cost): Lomuto partition, LT and EQ go left.
fn partition(a: []Candidate, low: usize, high: usize) usize {
    const pivot = a[high].cost;
    var i = low;
    var j = low;
    while (j < high) : (j += 1) {
        if (a[j].cost <= pivot) {
            std.mem.swap(Candidate, &a[i], &a[j]);
            i += 1;
        }
    }
    std.mem.swap(Candidate, &a[i], &a[high]);
    return i;
}

fn quicksort(a: []Candidate, low: i64, high: i64) void {
    if (low < high) {
        const p: i64 = @intCast(partition(a, @intCast(low), @intCast(high)));
        quicksort(a, low, p - 1);
        quicksort(a, p + 1, high);
    }
}

fn heuristic(p: i64, goal: i64) f64 {
    const dx = @abs(@rem(p, N) - @rem(goal, N));
    const dy = @abs(@divTrunc(p, N) - @divTrunc(goal, N));
    return @floatFromInt(dx + dy);
}

fn neighbours(wall: []const bool, p: i64, out: *[4]i64) usize {
    const x = @rem(p, N);
    const y = @divTrunc(p, N);
    var n: usize = 0;
    if (y > 0 and !wall[@intCast(p - N)]) {
        out[n] = p - N;
        n += 1;
    }
    if (y < N - 1 and !wall[@intCast(p + N)]) {
        out[n] = p + N;
        n += 1;
    }
    if (x > 0 and !wall[@intCast(p - 1)]) {
        out[n] = p - 1;
        n += 1;
    }
    if (x < N - 1 and !wall[@intCast(p + 1)]) {
        out[n] = p + 1;
        n += 1;
    }
    return n;
}

fn pathLength(came_from: *const std.AutoHashMap(i64, i64), goal: i64) i64 {
    var len: i64 = 0;
    var at = came_from.get(goal);
    while (at) |p| {
        len += 1;
        at = came_from.get(p);
    }
    return len;
}

pub fn main(init: std.process.Init) !void {
    const gpa = init.gpa;
    var seed: i64 = 42;
    const wall = try gpa.alloc(bool, @intCast(N * N));
    defer gpa.free(wall);
    for (wall) |*w| {
        seed = @rem(seed * 48271, 2147483647);
        w.* = @rem(seed, 100) < 25;
    }
    const start: i64 = 0;
    const goal: i64 = N * N - 1;
    for ([_]i64{ start, start + 1, start + N, goal, goal - 1, goal - N }) |p| wall[@intCast(p)] = false;

    var costs = std.AutoHashMap(i64, f64).init(gpa);
    defer costs.deinit();
    var came_from = std.AutoHashMap(i64, i64).init(gpa);
    defer came_from.deinit();
    var evaluated = std.AutoHashMap(i64, void).init(gpa);
    defer evaluated.deinit();
    var open: std.ArrayList(i64) = .empty;
    defer open.deinit(gpa);
    var candidates: std.ArrayList(Candidate) = .empty;
    defer candidates.deinit(gpa);
    try open.append(gpa, start);
    try costs.put(start, 0);
    var steps: i64 = 0;
    var found: i64 = -1;
    while (open.items.len > 0) {
        candidates.clearRetainingCapacity();
        for (open.items) |p| {
            if (costs.get(p)) |c| try candidates.append(gpa, .{ .cost = c + heuristic(p, goal), .position = p });
        }
        if (candidates.items.len == 0) break;
        quicksort(candidates.items, 0, @as(i64, @intCast(candidates.items.len)) - 1);
        const current = candidates.items[0].position;
        steps += 1;
        if (current == goal) {
            found = pathLength(&came_from, goal);
            break;
        }
        const at = std.mem.indexOfScalar(i64, open.items, current).?;
        _ = open.swapRemove(at);
        try evaluated.put(current, {});
        var next: [4]i64 = undefined;
        const nn = neighbours(wall, current, &next);
        for (next[0..nn]) |nb| {
            if (evaluated.contains(nb)) continue;
            if (std.mem.indexOfScalar(i64, open.items, nb) == null) try open.append(gpa, nb);
            // update_cost: the distance is the length of the path through current.
            const old_from = try came_from.fetchPut(nb, current);
            const distance: f64 = @floatFromInt(pathLength(&came_from, nb));
            const prev = costs.get(nb);
            if (prev != null and !(distance < prev.?)) {
                if (old_from) |f| try came_from.put(nb, f.value);
            } else {
                try costs.put(nb, distance);
            }
        }
    }
    var buf: [256]u8 = undefined;
    var fw: std.Io.File.Writer = .init(.stdout(), init.io, &buf);
    try fw.interface.print("steps: {d}\npath length: {d}\n", .{ steps, found });
    try fw.interface.flush();
}
