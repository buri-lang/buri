package main

import "fmt"

func solve(placed []int64, n int64) int64 {
	row := int64(len(placed))
	if row == n {
		return 1
	}
	var found int64
	for col := int64(0); col < n; col++ {
		safe := true
		for i, c := range placed {
			d := row - int64(i)
			if c == col || c-col == d || col-c == d {
				safe = false
				break
			}
		}
		if safe {
			found += solve(append(placed, col), n)
		}
	}
	return found
}

func main() {
	fmt.Println(solve(make([]int64, 0, 12), 12))
}
