// rbtree_ck from Roc's benchmarks (Koka's rbtree-ck): insert n keys into a
// persistent red-black tree, keeping every 5th version alive, then count
// the true values in the final tree.
package main

import "fmt"

const (
	Red = iota
	Black
)

type Node struct {
	color int
	v     bool
	k     int64
	l, r  *Node
}

func mk(color int, l *Node, k int64, v bool, r *Node) *Node {
	return &Node{color: color, l: l, k: k, v: v, r: r}
}

func isRed(t *Node) bool { return t != nil && t.color == Red }

func balance1(kv int64, vv bool, t, tree2 *Node) *Node {
	l, r := tree2.l, tree2.r
	if isRed(l) {
		return mk(Red, mk(Black, l.l, l.k, l.v, l.r), tree2.k, tree2.v, mk(Black, r, kv, vv, t))
	}
	if isRed(r) {
		return mk(Red, mk(Black, l, tree2.k, tree2.v, r.l), r.k, r.v, mk(Black, r.r, kv, vv, t))
	}
	return mk(Black, mk(Red, l, tree2.k, tree2.v, r), kv, vv, t)
}

func balance2(t *Node, kv int64, vv bool, tree2 *Node) *Node {
	l, r := tree2.l, tree2.r
	if isRed(l) {
		return mk(Red, mk(Black, t, kv, vv, l.l), l.k, l.v, mk(Black, l.r, tree2.k, tree2.v, r))
	}
	if isRed(r) {
		return mk(Red, mk(Black, t, kv, vv, l), tree2.k, tree2.v, mk(Black, r.l, r.k, r.v, r.r))
	}
	return mk(Black, t, kv, vv, mk(Red, l, tree2.k, tree2.v, r))
}

func ins(t *Node, kx int64, vx bool) *Node {
	if t == nil {
		return mk(Red, nil, kx, vx, nil)
	}
	a, ky, vy, b := t.l, t.k, t.v, t.r
	if t.color == Red {
		if kx < ky {
			return mk(Red, ins(a, kx, vx), ky, vy, b)
		}
		return mk(Red, a, ky, vy, ins(b, kx, vx))
	}
	if kx < ky {
		if isRed(a) {
			return balance1(ky, vy, b, ins(a, kx, vx))
		}
		return mk(Black, ins(a, kx, vx), ky, vy, b)
	}
	if ky < kx {
		if isRed(b) {
			return balance2(a, ky, vy, ins(b, kx, vx))
		}
		return mk(Black, a, ky, vy, ins(b, kx, vx))
	}
	return mk(Black, a, kx, vx, b)
}

func insert(t *Node, k int64, v bool) *Node {
	r := ins(t, k, v)
	if isRed(t) {
		return mk(Black, r.l, r.k, r.v, r.r)
	}
	return r
}

func foldCount(t *Node, acc int64) int64 {
	for t != nil {
		acc = foldCount(t.l, acc)
		if t.v {
			acc++
		}
		t = t.r
	}
	return acc
}

func main() {
	const total, freq = 1000000, 5
	var m *Node
	var versions []*Node
	for n := int64(total); n > 0; n-- {
		m1 := insert(m, n, n%10 == 0)
		if n%freq == 0 {
			versions = append(versions, m1)
		}
		m = m1
	}
	versions = append(versions, m)
	fmt.Println(foldCount(versions[len(versions)-1], 0))
}
