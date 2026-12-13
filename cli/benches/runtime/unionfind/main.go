package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const N = 4000000

type dsu struct {
	parent, size []int32
}

func (d *dsu) find(x int32) int32 {
	for d.parent[x] != x {
		d.parent[x] = d.parent[d.parent[x]]
		x = d.parent[x]
	}
	return x
}

func (d *dsu) unite(a, b int32) bool {
	a, b = d.find(a), d.find(b)
	if a == b {
		return false
	}
	if d.size[a] < d.size[b] {
		a, b = b, a
	}
	d.parent[b] = a
	d.size[a] += d.size[b]
	return true
}

func main() {
	d := &dsu{parent: make([]int32, N), size: make([]int32, N)}
	for i := range d.parent {
		d.parent[i] = int32(i)
		d.size[i] = 1
	}
	var components, same, check int64 = N, 0, 0
	for round := 0; round < 4; round++ {
		for i := 0; i < 1000000; i++ {
			a, b := int32(nextRand()%N), int32(nextRand()%N)
			if d.unite(a, b) {
				components--
			}
		}
		for i := 0; i < 2000000; i++ {
			a, b := int32(nextRand()%N), int32(nextRand()%N)
			if d.find(a) == d.find(b) {
				same++
			}
		}
		check = (check*31 + components) % 1000000007
	}
	var largest int32
	for i := int32(0); i < N; i++ {
		if d.parent[i] == i && d.size[i] > largest {
			largest = d.size[i]
		}
	}
	fmt.Println(components, same, largest, check)
}
