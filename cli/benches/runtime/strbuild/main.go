package main

import (
	"fmt"
	"strings"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const lines = 2000000

func main() {
	var sb strings.Builder
	for i := int64(0); i < lines; i++ {
		r := nextRand()
		parity := "even"
		if r%2 != 0 {
			parity = "odd"
		}
		fmt.Fprintf(&sb, "row %d: key%d -> %d (%s)\n", i, r%1000, r, parity)
	}
	s := sb.String()
	t := strings.ReplaceAll(s, " -> ", " => ")
	u := strings.ReplaceAll(t, "(even)", "[EVEN]")
	h := uint64(14695981039346656037)
	var n int64
	for i := 0; i < len(u); i++ {
		h ^= uint64(u[i])
		h *= 1099511628211
		if u[i] == '\n' {
			n++
		}
	}
	fmt.Printf("%d %d %d lines %d hash %d\n", len(s), len(t), len(u), n, h)
}
