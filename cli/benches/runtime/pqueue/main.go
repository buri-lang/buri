package main

import (
	"container/heap"
	"fmt"
)

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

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
	h := &minHeap{}
	for i := 0; i < 1000000; i++ {
		heap.Push(h, nextRand()%1000000000)
	}
	var check int64
	for i := 0; i < 6000000; i++ {
		p := heap.Pop(h).(int64)
		check = (check*31 + p) % 1000000007
		heap.Push(h, p+nextRand()%100000)
		if i%3 == 0 {
			heap.Push(h, p+nextRand()%1000000)
		} else if i%3 == 1 {
			check = (check + heap.Pop(h).(int64)) % 1000000007
		}
	}
	var last int64
	for h.Len() > 0 {
		last = heap.Pop(h).(int64)
	}
	fmt.Println(check, last)
}
