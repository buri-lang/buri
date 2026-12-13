# cfold from Roc's benchmarks (Koka's cfold): build an expression tree,
# reassociate and constant-fold it, and evaluate both versions; n = 16, 200 rounds.

Expr := [
	Add(Expr, Expr),
	Mul(Expr, Expr),
	Val(I64),
	Var(I64),
]

mk_expr : I64, I64 -> Expr
mk_expr = |n, v|
	if n == 0 {
		if v == 0 Var(1) else Val(v)
	} else {
		Add(mk_expr(n - 1, v + 1), mk_expr(n - 1, max(v - 1, 0)))
	}

max : I64, I64 -> I64
max = |a, b| if a > b a else b

append_add : Expr, Expr -> Expr
append_add = |e1, e2|
	match e1 {
		Add(a1, a2) => Add(a1, append_add(a2, e2))
		_ => Add(e1, e2)
	}

append_mul : Expr, Expr -> Expr
append_mul = |e1, e2|
	match e1 {
		Mul(a1, a2) => Mul(a1, append_mul(a2, e2))
		_ => Mul(e1, e2)
	}

eval : Expr -> I64
eval = |e|
	match e {
		Var(_) => 0
		Val(v) => v
		Add(l, r) => eval(l) + eval(r)
		Mul(l, r) => eval(l) * eval(r)
	}

reassoc : Expr -> Expr
reassoc = |e|
	match e {
		Add(e1, e2) => {
			x1 = reassoc(e1)
			x2 = reassoc(e2)
			append_add(x1, x2)
		}
		Mul(e1, e2) => {
			x1 = reassoc(e1)
			x2 = reassoc(e2)
			append_mul(x1, x2)
		}
		_ => e
	}

const_folding : Expr -> Expr
const_folding = |e|
	match e {
		Add(e1, e2) => {
			x1 = const_folding(e1)
			x2 = const_folding(e2)
			match x1 {
				Val(a) =>
					match x2 {
						Val(b) => Val(a + b)
						Add(Val(b), x) | Add(x, Val(b)) => Add(Val(a + b), x)
						_ => Add(x1, x2)
					}
				_ => Add(x1, x2)
			}
		}
		Mul(e1, e2) => {
			x1 = const_folding(e1)
			x2 = const_folding(e2)
			match x1 {
				Val(a) =>
					match x2 {
						Val(b) => Val(a * b)
						Mul(Val(b), x) | Mul(x, Val(b)) => Mul(Val(a * b), x)
						_ => Mul(x1, x2)
					}
				_ => Mul(x1, x2)
			}
		}
		_ => e
	}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	var $unoptimized = 0
	var $optimized = 0
	for _ in 0.I64.until(200) {
		e = mk_expr(16 + zero, 1)
		$unoptimized = eval(e)
		$optimized = eval(const_folding(reassoc(e)))
	}
	echo!("${$unoptimized.to_str()} & ${$optimized.to_str()}\n")
	Ok({})
}
