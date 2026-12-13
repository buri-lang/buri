// rbtree_del from Roc's benchmarks (Koka's rbtree-del): insert keys into a
// functional red-black tree, deleting an earlier key every 4th step, then
// count the true values. Each step builds new nodes and leaves the old ones
// to the GC.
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

func setColor(t *Node, color int) *Node {
	if t == nil {
		return t
	}
	return mk(color, t.l, t.k, t.v, t.r)
}

func balanceLeft(l *Node, k int64, v bool, r *Node) *Node {
	if l == nil {
		return nil
	}
	if isRed(l.l) {
		x := l.l
		return mk(Red, mk(Black, x.l, x.k, x.v, x.r), l.k, l.v, mk(Black, l.r, k, v, r))
	}
	if isRed(l.r) {
		x := l.r
		return mk(Red, mk(Black, l.l, l.k, l.v, x.l), x.k, x.v, mk(Black, x.r, k, v, r))
	}
	return mk(Black, mk(Red, l.l, l.k, l.v, l.r), k, v, r)
}

func balanceRight(l *Node, k int64, v bool, r *Node) *Node {
	if r == nil {
		return nil
	}
	if isRed(r.l) {
		x := r.l
		return mk(Red, mk(Black, l, k, v, x.l), x.k, x.v, mk(Black, x.r, r.k, r.v, r.r))
	}
	if isRed(r.r) {
		x := r.r
		return mk(Red, mk(Black, l, k, v, r.l), r.k, r.v, mk(Black, x.l, x.k, x.v, x.r))
	}
	return mk(Black, l, k, v, mk(Red, r.l, r.k, r.v, r.r))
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
			return balanceLeft(ins(a, kx, vx), ky, vy, b)
		}
		return mk(Black, ins(a, kx, vx), ky, vy, b)
	}
	if kx > ky {
		if isRed(b) {
			return balanceRight(a, ky, vy, ins(b, kx, vx))
		}
		return mk(Black, a, ky, vy, ins(b, kx, vx))
	}
	return mk(Black, a, kx, vx, b)
}

func insert(t *Node, k int64, v bool) *Node {
	if isRed(t) {
		return setColor(ins(t, k, v), Black)
	}
	return ins(t, k, v)
}

func makeBlack(t *Node) (*Node, bool) {
	if isRed(t) {
		return setColor(t, Black), false
	}
	return t, true
}

func rebalanceLeft(c int, l *Node, k int64, v bool, r *Node) (*Node, bool) {
	if l != nil && l.color == Black {
		return balanceLeft(setColor(l, Red), k, v, r), c == Black
	}
	if l != nil {
		return mk(Black, l.l, l.k, l.v, balanceLeft(setColor(l.r, Red), k, v, r)), false
	}
	panic("unreachable")
}

func rebalanceRight(c int, l *Node, k int64, v bool, r *Node) (*Node, bool) {
	if r != nil && r.color == Black {
		return balanceRight(l, k, v, setColor(r, Red)), c == Black
	}
	if r != nil {
		return mk(Black, balanceRight(l, k, v, setColor(r.l, Red)), r.k, r.v, r.r), false
	}
	panic("unreachable")
}

func delMin(t *Node) (*Node, bool, int64, bool) {
	if t == nil {
		return nil, false, 0, false
	}
	c, l, k, v, r := t.color, t.l, t.k, t.v, t.r
	if l == nil {
		if c == Black {
			if r == nil {
				return nil, true, k, v
			}
			return setColor(r, Black), false, k, v
		}
		return r, false, k, v
	}
	lx, f, kx, vx := delMin(l)
	if f {
		d, df := rebalanceRight(c, lx, k, v, r)
		return d, df, kx, vx
	}
	return mk(c, lx, k, v, r), false, kx, vx
}

func del(t *Node, k int64) (*Node, bool) {
	if t == nil {
		return nil, false
	}
	cx, lx, kx, vx, rx := t.color, t.l, t.k, t.v, t.r
	if k < kx {
		ly, f := del(lx, k)
		if f {
			return rebalanceRight(cx, ly, kx, vx, rx)
		}
		return mk(cx, ly, kx, vx, rx), false
	}
	if k > kx {
		ry, f := del(rx, k)
		if f {
			return rebalanceLeft(cx, lx, kx, vx, ry)
		}
		return mk(cx, lx, kx, vx, ry), false
	}
	if rx == nil {
		if cx == Black {
			return makeBlack(lx)
		}
		return lx, false
	}
	ry, f, ky, vy := delMin(rx)
	if f {
		return rebalanceLeft(cx, lx, ky, vy, ry)
	}
	return mk(cx, lx, ky, vy, ry), false
}

func delete(t *Node, k int64) *Node {
	d, _ := del(t, k)
	return setColor(d, Black)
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
	const total = 4200000
	var m *Node
	for n := int64(total); n > 0; n-- {
		n1 := n - 1
		t1 := insert(m, n, n%10 == 0)
		if n%4 == 0 {
			m = delete(t1, n1+(total-n1)/5)
		} else {
			m = t1
		}
	}
	fmt.Println(foldCount(m, 0))
}
