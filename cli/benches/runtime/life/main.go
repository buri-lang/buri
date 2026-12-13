package main

import "fmt"

const (
	W = 1024
	H = 1024
)

func main() {
	cur := make([]uint8, W*H)
	next := make([]uint8, W*H)
	seed := int64(42)
	for i := range cur {
		seed = seed * 48271 % 2147483647
		if seed%10 < 3 {
			cur[i] = 1
		}
	}
	for gen := 0; gen < 300; gen++ {
		for y := 0; y < H; y++ {
			ym, yp := (y+H-1)%H, (y+1)%H
			for x := 0; x < W; x++ {
				xm, xp := (x+W-1)%W, (x+1)%W
				n := cur[ym*W+xm] + cur[ym*W+x] + cur[ym*W+xp] + cur[y*W+xm] +
					cur[y*W+xp] + cur[yp*W+xm] + cur[yp*W+x] + cur[yp*W+xp]
				if n == 3 || (n == 2 && cur[y*W+x] == 1) {
					next[y*W+x] = 1
				} else {
					next[y*W+x] = 0
				}
			}
		}
		cur, next = next, cur
	}
	var alive, hash int64
	for _, c := range cur {
		alive += int64(c)
		hash = (hash*31 + int64(c)) % 1000000007
	}
	fmt.Printf("%d alive, hash %d\n", alive, hash)
}
