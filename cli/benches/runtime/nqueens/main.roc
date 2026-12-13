# nqueens from Roc's benchmarks (Koka's nqueens): count 13-queens solutions
# with cons lists of queen positions that share tails between solutions.

ConsList(a) := [Nil, Cons(a, ConsList(a))]

queens : I64 -> I64
queens = |n| length(find_solutions(n, n))

find_solutions : I64, I64 -> ConsList(ConsList(I64))
find_solutions = |n, k|
	if k <= 0
		Cons(Nil, Nil)
	else
		extend(n, Nil, find_solutions(n, k - 1))

extend : I64, ConsList(ConsList(I64)), ConsList(ConsList(I64)) -> ConsList(ConsList(I64))
extend = |n, acc, solutions|
	match solutions {
		Nil => acc
		Cons(soln, rest) => extend(n, append_safe(n, soln, acc), rest)
	}

append_safe : I64, ConsList(I64), ConsList(ConsList(I64)) -> ConsList(ConsList(I64))
append_safe = |k, soln, solns|
	if k <= 0
		solns
	else if safe(k, 1, soln)
		append_safe(k - 1, soln, Cons(Cons(k, soln), solns))
	else
		append_safe(k - 1, soln, solns)

safe : I64, I64, ConsList(I64) -> Bool
safe = |queen, diagonal, xs|
	match xs {
		Nil => True
		Cons(q, t) =>
			if queen != q and queen != q + diagonal and queen != q - diagonal
				safe(queen, diagonal + 1, t)
			else
				False
	}

length : ConsList(a) -> I64
length = |xs| length_help(xs, 0)

length_help : ConsList(a), I64 -> I64
length_help = |xs, acc|
	match xs {
		Cons(_, rest) => length_help(rest, 1 + acc)
		Nil => acc
	}

main! = |args| {
	n = 13 + (args.len() // 1000).to_i64_wrap()
	echo!("${queens(n).to_str()}\n")
	Ok({})
}
