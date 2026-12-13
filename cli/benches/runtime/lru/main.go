package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

const capacity = 100000

type lru struct {
	keys, vals []int64
	prev, next []int32
	head, tail int32
}

func (l *lru) unlink(e int32) {
	p, n := l.prev[e], l.next[e]
	if p >= 0 {
		l.next[p] = n
	} else {
		l.head = n
	}
	if n >= 0 {
		l.prev[n] = p
	} else {
		l.tail = p
	}
}

func (l *lru) pushFront(e int32) {
	l.prev[e] = -1
	l.next[e] = l.head
	if l.head >= 0 {
		l.prev[l.head] = e
	} else {
		l.tail = e
	}
	l.head = e
}

func main() {
	m := make(map[int64]int32)
	l := &lru{keys: make([]int64, 0, capacity), vals: make([]int64, 0, capacity),
		prev: make([]int32, capacity), next: make([]int32, capacity), head: -1, tail: -1}
	var hits, misses, check int64
	for i := 0; i < 6000000; i++ {
		key := nextRand() % 200000
		if e, ok := m[key]; ok {
			hits++
			check = (check + l.vals[e]) % 1000000007
			l.vals[e]++
			l.unlink(e)
			l.pushFront(e)
		} else {
			misses++
			var e int32
			if len(l.keys) < capacity {
				l.keys = append(l.keys, key)
				l.vals = append(l.vals, key%1000)
				e = int32(len(l.keys) - 1)
			} else {
				e = l.tail
				l.unlink(e)
				delete(m, l.keys[e])
				l.keys[e] = key
				l.vals[e] = key % 1000
			}
			l.pushFront(e)
			m[key] = e
		}
	}
	var order int64
	e := l.head
	for n := 0; e >= 0 && n < 1000; n++ {
		order = (order*31 + l.keys[e]) % 1000000007
		e = l.next[e]
	}
	fmt.Println(hits, misses, check, order)
}
