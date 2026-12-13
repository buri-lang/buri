package main

import "fmt"

var seed int64 = 42

func nextRand() int64 {
	seed = seed * 48271 % 2147483647
	return seed
}

type Node struct {
	key, val, pri int64
	l, r          *Node
}

func split(t *Node, key int64) (*Node, *Node) {
	if t == nil {
		return nil, nil
	}
	if t.key < key {
		l, r := split(t.r, key)
		t.r = l
		return t, r
	}
	l, r := split(t.l, key)
	t.l = r
	return l, t
}

func merge(l, r *Node) *Node {
	if l == nil {
		return r
	}
	if r == nil {
		return l
	}
	if l.pri > r.pri {
		l.r = merge(l.r, r)
		return l
	}
	r.l = merge(l, r.l)
	return r
}

func insert(t, n *Node) *Node {
	if t == nil {
		return n
	}
	if n.pri > t.pri {
		n.l, n.r = split(t, n.key)
		return n
	}
	if n.key < t.key {
		t.l = insert(t.l, n)
	} else {
		t.r = insert(t.r, n)
	}
	return t
}

func erase(t *Node, key int64, found *bool) *Node {
	if t == nil {
		return nil
	}
	if t.key == key {
		*found = true
		return merge(t.l, t.r)
	}
	if key < t.key {
		t.l = erase(t.l, key, found)
	} else {
		t.r = erase(t.r, key, found)
	}
	return t
}

func find(t *Node, key int64) *Node {
	for t != nil && t.key != key {
		if key < t.key {
			t = t.l
		} else {
			t = t.r
		}
	}
	return t
}

func walk(t *Node, h, n *int64) {
	if t == nil {
		return
	}
	walk(t.l, h, n)
	*h = (*h*31 + t.key + t.val) % 1000000007
	*n++
	walk(t.r, h, n)
}

func main() {
	var root *Node
	for i := 0; i < 1000000; i++ {
		key := nextRand() % 4000000
		pri := nextRand()
		if f := find(root, key); f != nil {
			f.val++
			continue
		}
		root = insert(root, &Node{key: key, val: 1, pri: pri})
	}
	var hits, sum int64
	for i := 0; i < 1000000; i++ {
		if f := find(root, nextRand()%4000000); f != nil {
			hits++
			sum += f.val
		}
	}
	var removed int64
	for i := 0; i < 500000; i++ {
		found := false
		root = erase(root, nextRand()%4000000, &found)
		if found {
			removed++
		}
	}
	var h, n int64
	walk(root, &h, &n)
	fmt.Println(hits, sum, removed, n, h)
}
