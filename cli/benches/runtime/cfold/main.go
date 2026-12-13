// cfold from Roc's benchmarks (Koka's cfold): build an expression tree,
// reassociate and constant-fold it, and evaluate both versions.
package main

import "fmt"

const (
	Add = iota
	Mul
	Val
	Var
)

type Expr struct {
	tag  int
	v    int64
	l, r *Expr
}

func mkExpr(n, v int64) *Expr {
	if n == 0 {
		if v == 0 {
			return &Expr{tag: Var, v: 1}
		}
		return &Expr{tag: Val, v: v}
	}
	return &Expr{tag: Add, l: mkExpr(n-1, v+1), r: mkExpr(n-1, max(v-1, 0))}
}

func appendAdd(e1, e2 *Expr) *Expr {
	if e1.tag == Add {
		return &Expr{tag: Add, l: e1.l, r: appendAdd(e1.r, e2)}
	}
	return &Expr{tag: Add, l: e1, r: e2}
}

func appendMul(e1, e2 *Expr) *Expr {
	if e1.tag == Mul {
		return &Expr{tag: Mul, l: e1.l, r: appendMul(e1.r, e2)}
	}
	return &Expr{tag: Mul, l: e1, r: e2}
}

func eval(e *Expr) int64 {
	switch e.tag {
	case Var:
		return 0
	case Val:
		return e.v
	case Add:
		return eval(e.l) + eval(e.r)
	default:
		return eval(e.l) * eval(e.r)
	}
}

func reassoc(e *Expr) *Expr {
	switch e.tag {
	case Add:
		return appendAdd(reassoc(e.l), reassoc(e.r))
	case Mul:
		return appendMul(reassoc(e.l), reassoc(e.r))
	}
	return e
}

func combine(t int, a, b int64) int64 {
	if t == Add {
		return a + b
	}
	return a * b
}

func constFolding(e *Expr) *Expr {
	if e.tag != Add && e.tag != Mul {
		return e
	}
	x1, x2 := constFolding(e.l), constFolding(e.r)
	t := e.tag
	if x1.tag == Val {
		a := x1.v
		if x2.tag == Val {
			return &Expr{tag: Val, v: combine(t, a, x2.v)}
		}
		if x2.tag == t && x2.l.tag == Val {
			return &Expr{tag: t, l: &Expr{tag: Val, v: combine(t, a, x2.l.v)}, r: x2.r}
		}
		if x2.tag == t && x2.r.tag == Val {
			return &Expr{tag: t, l: &Expr{tag: Val, v: combine(t, a, x2.r.v)}, r: x2.l}
		}
	}
	return &Expr{tag: t, l: x1, r: x2}
}

func main() {
	const n, rounds = 16, 200
	var unoptimized, optimized int64
	for i := 0; i < rounds; i++ {
		e := mkExpr(n, 1)
		unoptimized = eval(e)
		optimized = eval(constFolding(reassoc(e)))
	}
	fmt.Printf("%d & %d\n", unoptimized, optimized)
}
