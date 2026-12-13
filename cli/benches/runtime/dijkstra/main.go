package main

import (
	"container/heap"
	"fmt"
	"math"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const (
	V     = 1000000
	DEG   = 5
	SHIFT = 21 // heap entries pack (dist << SHIFT) | node
)

type minHeap []int64

func (h minHeap) Len() int           { return len(h) }
func (h minHeap) Less(i, j int) bool { return h[i] < h[j] }
func (h minHeap) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *minHeap) Push(x any)        { *h = append(*h, x.(int64)) }
func (h *minHeap) Pop() any {
	old := *h
	v := old[len(old)-1]
	*h = old[:len(old)-1]
	return v
}

func main() {
	to := make([]int32, V*DEG)
	w := make([]int32, V*DEG)
	for e := range to {
		to[e] = int32(nextRand() % V)
		w[e] = int32(1 + nextRand()%1000)
	}
	dist := make([]int64, V)
	h := &minHeap{}
	var check int64
	for src := 0; src < 3; src++ {
		for i := range dist {
			dist[i] = math.MaxInt64
		}
		s := src * 333333
		dist[s] = 0
		heap.Push(h, int64(s))
		for h.Len() > 0 {
			top := heap.Pop(h).(int64)
			d, u := top>>SHIFT, int(top&(1<<SHIFT-1))
			if d > dist[u] {
				continue
			}
			for e := u * DEG; e < (u+1)*DEG; e++ {
				nd := d + int64(w[e])
				v := to[e]
				if nd < dist[v] {
					dist[v] = nd
					heap.Push(h, nd<<SHIFT|int64(v))
				}
			}
		}
		var reached, total, far int64
		for _, d := range dist {
			if d != math.MaxInt64 {
				reached++
				total += d
				far = max(far, d)
			}
		}
		fmt.Println(reached, total, far)
		check = (check*31 + total) % 1000000007
	}
	fmt.Println(check)
}
