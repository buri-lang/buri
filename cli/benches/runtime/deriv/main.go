// deriv from Roc's benchmarks (Koka's deriv): repeatedly differentiate
// x^x symbolically, simplifying as the tree is built, and count its nodes.
package main

import (
	"bufio"
	"fmt"
	"os"
)

const (
	Val = iota
	Var
	Add
	Mul
	Pow
	Ln
)

type Expr struct {
	tag  int
	n    int64
	name string
	l, r *Expr
}

func val(n int64) *Expr          { return &Expr{tag: Val, n: n} }
func bin(t int, l, r *Expr) *Expr { return &Expr{tag: t, l: l, r: r} }
func isVal(e *Expr, n int64) bool { return e.tag == Val && e.n == n }

func pown(a, n int64) int64 {
	switch n {
	case 0:
		return 1
	case 1:
		return a
	}
	b := pown(a, n/2)
	if n%2 == 0 {
		return b * b
	}
	return b * b * a
}

func add(a, b *Expr) *Expr {
	switch {
	case a.tag == Val && b.tag == Val:
		return val(a.n + b.n)
	case isVal(a, 0):
		return b
	case isVal(b, 0):
		return a
	case b.tag == Val:
		return add(b, a)
	case a.tag == Val && b.tag == Add && b.l.tag == Val:
		return add(val(a.n+b.l.n), b.r)
	case b.tag == Add && b.l.tag == Val:
		return add(b.l, add(a, b.r))
	case a.tag == Add:
		return add(a.l, add(a.r, b))
	}
	return bin(Add, a, b)
}

func mul(a, b *Expr) *Expr {
	switch {
	case a.tag == Val && b.tag == Val:
		return val(a.n * b.n)
	case isVal(a, 0), isVal(b, 0):
		return val(0)
	case isVal(a, 1):
		return b
	case isVal(b, 1):
		return a
	case b.tag == Val:
		return mul(b, a)
	case a.tag == Val && b.tag == Mul && b.l.tag == Val:
		return mul(val(a.n*b.l.n), b.r)
	case b.tag == Mul && b.l.tag == Val:
		return mul(b.l, mul(a, b.r))
	case a.tag == Mul:
		return mul(a.l, mul(a.r, b))
	}
	return bin(Mul, a, b)
}

func pow(a, b *Expr) *Expr {
	switch {
	case a.tag == Val && b.tag == Val:
		return val(pown(a.n, b.n))
	case isVal(b, 0):
		return val(1)
	case isVal(b, 1):
		return a
	case isVal(a, 0):
		return val(0)
	}
	return bin(Pow, a, b)
}

func ln(f *Expr) *Expr {
	if isVal(f, 1) {
		return val(0)
	}
	return bin(Ln, f, nil)
}

func d(x string, e *Expr) *Expr {
	switch e.tag {
	case Val:
		return val(0)
	case Var:
		if x == e.name {
			return val(1)
		}
		return val(0)
	case Add:
		return add(d(x, e.l), d(x, e.r))
	case Mul:
		return add(mul(e.l, d(x, e.r)), mul(e.r, d(x, e.l)))
	case Pow:
		f, g := e.l, e.r
		return mul(pow(f, g), add(mul(mul(g, d(x, f)), pow(f, val(-1))), mul(ln(f), d(x, g))))
	}
	return mul(d(x, e.l), pow(e.l, val(-1)))
}

func count(e *Expr) int64 {
	switch e.tag {
	case Val, Var:
		return 1
	case Ln:
		return count(e.l)
	}
	return count(e.l) + count(e.r)
}

func main() {
	out := bufio.NewWriter(os.Stdout)
	defer out.Flush()
	const n = 10
	x := &Expr{tag: Var, name: "x"}
	f := pow(x, x)
	for i := 0; i < n; i++ {
		f = d("x", f)
		fmt.Fprintf(out, "%d count: %d\n", i+1, count(f))
	}
}
