package main

import "fmt"

func main() {
	xs := make([]int64, 20000)
	for i := range xs {
		xs[i] = int64(i)
	}
	var acc int64
	for k := int64(500); k > 0; k-- {
		var s int64
		for _, x := range xs {
			y := x*3 + k
			if y%2 == 0 {
				s += y/2 + 1
			}
		}
		acc = (acc + s) % 1000000007
	}
	fmt.Println(acc)
}
