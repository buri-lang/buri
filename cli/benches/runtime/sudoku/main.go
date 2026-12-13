package main

import (
	"bufio"
	"fmt"
	"os"
)

var puzzles = []string{
	"8..........36......7..9.2...5...7.......457.....1...3...1....68..85...1..9....4..",
	"4.....8.5.3..........7......2.....6.....8.4......1.......6.3.7.5..2.....1.4......",
	"52...6.........7.13...........4..8..6......5...........418.........3..2...87.....",
	"6.....8.3.4.7.................5.4.7.3..2.....1.6.......2.....5.....8.6......1....",
	"48.3............71.2.......7.5....6....2..8.............1.76...3.....4......5....",
	"....14....3....2...7..........9...3.6.1.............8.2.....1.4....5.6.....7.8...",
	".......39.....1..5..3.5.8....8.9...6.7...2..1..4.......9.8..5..2....6..4..7......",
	"1....7.9..3..2...8..96..5....53..9...1..8...26....4...3......1..4......7..7...3..",
}

// board is solved by bitmask backtracking that always branches on the empty
// square with the fewest candidates.
type board struct {
	grid               [81]int32
	rows, cols, boxes  [9]int32
	nodes              int64
}

func popcount9(x int32) int32 {
	var c int32
	for x != 0 {
		x &= x - 1
		c++
	}
	return c
}

func solve(b *board) bool {
	b.nodes++
	best, bestCount, bestMask := -1, int32(10), int32(0)
	for i := 0; i < 81; i++ {
		if b.grid[i] != 0 {
			continue
		}
		r, c := i/9, i%9
		x := (r/3)*3 + c/3
		mask := ^(b.rows[r] | b.cols[c] | b.boxes[x]) & 0x1FF
		count := popcount9(mask)
		if count < bestCount {
			best, bestCount, bestMask = i, count, mask
			if count <= 1 {
				break
			}
		}
	}
	if best < 0 {
		return true
	}
	if bestCount == 0 {
		return false
	}
	r, c := best/9, best%9
	x := (r/3)*3 + c/3
	for d := 0; d < 9; d++ {
		bit := int32(1) << d
		if bestMask&bit == 0 {
			continue
		}
		b.grid[best] = int32(d + 1)
		b.rows[r] |= bit
		b.cols[c] |= bit
		b.boxes[x] |= bit
		if solve(b) {
			return true
		}
		b.rows[r] &^= bit
		b.cols[c] &^= bit
		b.boxes[x] &^= bit
	}
	b.grid[best] = 0
	return false
}

func main() {
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	var check int64
	for round := 0; round < 60; round++ {
		for _, p := range puzzles {
			var b board
			for i := 0; i < 81; i++ {
				ch := p[i]
				if ch >= '1' && ch <= '9' {
					d := int32(ch - '1')
					r, c := i/9, i%9
					b.grid[i] = d + 1
					b.rows[r] |= 1 << d
					b.cols[c] |= 1 << d
					b.boxes[(r/3)*3+c/3] |= 1 << d
				}
			}
			ok := solve(&b)
			var h int64
			for _, g := range b.grid {
				h = (h*10 + int64(g)) % 1000000007
			}
			check = (check*31 + h + b.nodes) % 1000000007
			if round == 0 {
				okInt := 0
				if ok {
					okInt = 1
				}
				fmt.Fprintf(out, "%d %d ", okInt, b.nodes)
				for _, g := range b.grid[:9] {
					fmt.Fprintf(out, "%d", g)
				}
				fmt.Fprintln(out)
			}
		}
	}
	fmt.Fprintln(out, check)
}
