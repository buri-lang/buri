package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

func main() {
	m := make(map[int64]int64)
	for i := 0; i < 4000000; i++ {
		m[nextRand()%1000000]++
	}
	afterInsert := len(m)
	var sum, hits int64
	for i := 0; i < 4000000; i++ {
		if v, ok := m[nextRand()%2000000]; ok {
			sum += v
			hits++
		}
	}
	var removed int64
	for k := int64(0); k < 1000000; k += 3 {
		if _, ok := m[k]; ok {
			delete(m, k)
			removed++
		}
	}
	var rest int64
	for k := int64(0); k < 1000000; k++ {
		if v, ok := m[k]; ok {
			rest += v * (k % 7)
		}
	}
	fmt.Println(afterInsert, hits, sum, removed, len(m), rest)
}
