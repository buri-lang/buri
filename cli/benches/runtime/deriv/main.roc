# deriv from Roc's benchmarks (Koka's deriv): differentiate x^x ten times,
# simplifying each step, and print each derivative's node count.

Expr := [Val(I64), Var(Str), Add(Expr, Expr), Mul(Expr, Expr), Pow(Expr, Expr), Ln(Expr)]

pown : I64, I64 -> I64
pown = |a, n|
	match n {
		0 => 1
		1 => a
		_ => {
			b = pown(a, n // 2)
			b * b * (if n % 2 == 0 1 else a)
		}
	}

add : Expr, Expr -> Expr
add = |a, b|
	match (a, b) {
		(Val(n), Val(m)) => Val(n + m)
		(Val(0), f) => f
		(f, Val(0)) => f
		(f, Val(n)) => add(Val(n), f)
		(Val(n), Add(Val(m), f)) => add(Val(n + m), f)
		(f, Add(Val(n), g)) => add(Val(n), add(f, g))
		(Add(f, g), h) => add(f, add(g, h))
		(f, g) => Add(f, g)
	}

mul : Expr, Expr -> Expr
mul = |a, b|
	match (a, b) {
		(Val(n), Val(m)) => Val(n * m)
		(Val(0), _) => Val(0)
		(_, Val(0)) => Val(0)
		(Val(1), f) => f
		(f, Val(1)) => f
		(f, Val(n)) => mul(Val(n), f)
		(Val(n), Mul(Val(m), f)) => mul(Val(n * m), f)
		(f, Mul(Val(n), g)) => mul(Val(n), mul(f, g))
		(Mul(f, g), h) => mul(f, mul(g, h))
		(f, g) => Mul(f, g)
	}

pow : Expr, Expr -> Expr
pow = |a, b|
	match (a, b) {
		(Val(m), Val(n)) => Val(pown(m, n))
		(_, Val(0)) => Val(1)
		(f, Val(1)) => f
		(Val(0), _) => Val(0)
		(f, g) => Pow(f, g)
	}

ln : Expr -> Expr
ln = |f|
	match f {
		Val(1) => Val(0)
		_ => Ln(f)
	}

d : Str, Expr -> Expr
d = |x, expr|
	match expr {
		Val(_) => Val(0)
		Var(y) => if x == y Val(1) else Val(0)
		Add(f, g) => add(d(x, f), d(x, g))
		Mul(f, g) => add(mul(f, d(x, g)), mul(g, d(x, f)))
		Pow(f, g) => mul(pow(f, g), add(mul(mul(g, d(x, f)), pow(f, Val(-1))), mul(ln(f), d(x, g))))
		Ln(f) => mul(d(x, f), pow(f, Val(-1)))
	}

count : Expr -> I64
count = |expr|
	match expr {
		Val(_) => 1
		Var(_) => 1
		Add(f, g) => count(f) + count(g)
		Mul(f, g) => count(f) + count(g)
		Pow(f, g) => count(f) + count(g)
		Ln(f) => count(f)
	}

main! = |args| {
	zero = (args.len() // 1000).to_i64_wrap()
	x : Expr
	x = Var("x")
	var $f = pow(x, add(x, Val(zero)))
	for i in 0.I64.until(10) {
		$f = d("x", $f)
		echo!("${(i + 1).to_str()} count: ${count($f).to_str()}\n")
	}
	Ok({})
}
