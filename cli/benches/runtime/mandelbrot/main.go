package main

import (
	"fmt"
	"math/bits"
)

func main() {
	n := 4000
	rowBytes := (n + 7) / 8
	data := make([]byte, rowBytes*n)
	for y := 0; y < n; y++ {
		ci := 2.0*float64(y)/float64(n) - 1.0
		for x := 0; x < n; x++ {
			cr := 2.0*float64(x)/float64(n) - 1.5
			var zr, zi, tr, ti float64
			for i := 0; i < 50 && tr+ti <= 4.0; i++ {
				zi = 2.0*zr*zi + ci
				zr = tr - ti + cr
				tr = zr * zr
				ti = zi * zi
			}
			if tr+ti <= 4.0 {
				data[y*rowBytes+x/8] |= byte(0x80 >> uint(x%8))
			}
		}
	}
	var hash, ones int64
	for _, b := range data {
		hash = (hash*31 + int64(b)) % 1000000007
		ones += int64(bits.OnesCount8(b))
	}
	fmt.Printf("P4 %d %d\n%d %d\n", n, n, ones, hash)
}
