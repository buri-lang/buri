# matmul: multiply two generated 260x260 integer matrices and sum the result
# modulo 1e9+7.

main! = |args| {
	n = 260 + (args.len() // 1000).to_i64_wrap()
	var $a = List.with_capacity((n * n).to_u64_wrap())
	var $b = List.with_capacity((n * n).to_u64_wrap())
	for x in 0.I64.until(n * n) {
		$a = $a.append(x % 97)
		$b = $b.append(x * 7 % 89)
	}
	a = $a
	b = $b
	var $acc = 0.I64
	for i in 0.I64.until(n) {
		for j in 0.I64.until(n) {
			var $c = 0.I64
			for k in 0.I64.until(n) {
				$c = $c + (a.get((i * n + k).to_u64_wrap()) ?? 0) * (b.get((k * n + j).to_u64_wrap()) ?? 0)
			}
			$acc = ($acc + $c) % 1000000007
		}
	}
	echo!("${$acc.to_str()}\n")
	Ok({})
}
