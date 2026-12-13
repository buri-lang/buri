package main

import (
	"fmt"
	"slices"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

func main() {
	n := 4000000
	a := make([]int64, n)
	for i := range a {
		a[i] = nextRand() % 1000000000
	}
	slices.Sort(a)
	var check int64
	for i := 0; i < n; i += 997 {
		check = (check*31 + a[i]) % 1000000007
	}
	m := 1000000
	s := make([]string, m)
	for i := range s {
		b := make([]byte, 6+nextRand()%10)
		for j := range b {
			b[j] = byte('a' + nextRand()%26)
		}
		s[i] = string(b)
	}
	slices.Sort(s)
	for i := 0; i < m; i += 997 {
		check = (check*31 + int64(s[i][0])*7 + int64(len(s[i]))) % 1000000007
	}
	fmt.Println(a[0], a[n-1], s[0], s[m/2], check)
}
