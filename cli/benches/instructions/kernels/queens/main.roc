# queens: count 12-queens solutions with a backtracking search.

ok : List(I64), I64, I64 -> Bool
ok = |placed, row, col| {
	var $i = 0
	while $i < row {
		c = placed.get($i.to_u64_wrap()) ?? 0
		d = row - $i
		if c == col or c - col == d or col - c == d {
			return False
		}
		$i = $i + 1
	}
	True
}

solve : List(I64), I64, I64 -> (I64, List(I64))
solve = |placed, row, n|
	if row == n {
		(1, placed)
	} else {
		var $found = 0
		var $placed = placed
		for col in 0.I64.until(n) {
			if ok($placed, row, col) {
				(f, p) = solve($placed.set(row.to_u64_wrap(), col) ?? [], row + 1, n)
				$found = $found + f
				$placed = p
			}
		}
		($found, $placed)
	}

main! = |args| {
	n = 12 + (args.len() // 1000).to_i64_wrap()
	(found, _) = solve(List.repeat(0, n.to_u64_wrap()), 0, n)
	echo!("${found.to_str()}\n")
	Ok({})
}
