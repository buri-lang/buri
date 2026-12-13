package main

import "fmt"

func main() {
	n := 260
	a := make([]int64, n*n)
	b := make([]int64, n*n)
	for x := 0; x < n*n; x++ {
		a[x] = int64(x % 97)
		b[x] = int64(x * 7 % 89)
	}
	var acc int64
	for i := 0; i < n; i++ {
		for j := 0; j < n; j++ {
			var c int64
			for k := 0; k < n; k++ {
				c += a[i*n+k] * b[k*n+j]
			}
			acc = (acc + c) % 1000000007
		}
	}
	fmt.Println(acc)
}
